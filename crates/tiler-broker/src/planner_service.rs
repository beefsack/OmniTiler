//! Planner service boundary: retained world/intent D-Bus service.
//!
//! Contract identity: service `com.omnitiler.Planner`, object
//! `/com/omnitiler/Planner`, interface `com.omnitiler.Planner1`,
//! methods `DiscoverWorld`, `DescribeWorld`, `QueueWorldCommand`,
//! `TakeCommandResult`, `ReadWorldPresentation`, `ReadFloatIntent`,
//! `WriteFloatIntent`, `ReadNativePreimage`, and `WriteNativePreimage`,
//! plus the Linux settings control plane. The capture-pause methods
//! manage a single fail-open recording lease and send the GNOME adapter
//! `CapturePauseChanged(b)` on transitions. The world capture route
//! carries the sole broker; query/command routes share its backend.
//!
//! Boundary rules: no tray coupling, no autostart, no native window
//! mutation. Besides bus-daemon identity, owner and namespace queries,
//! diagnostics may read `ShellVersion` from the selected GNOME Shell
//! owner. Runtime opaque intent and native window preimages are
//! separate from the durable GNOME shortcut ledger. Bounded single-flight
//! endpoint handling via independent world-capture, intent, and preimage
//! non-queuing async locks (the query/command routes are short broker
//! critical sections under the backend mutex and never take the capture
//! lock, so they stay responsive during a capture flight; the intent and
//! preimage slots persist to different files and never exclude each other,
//! so back-to-back seed reads admit together). Name acquisition uses `DoNotQueue`;
//! name loss is terminal.
//!
//! Authorization runs behind an ordered receive barrier when the service is
//! attached through the armed serving path: one unfiltered message stream on
//! the serving connection observes `NameOwnerChanged` signals and incoming
//! requests in socket receive order, and every handler waits until the
//! stream has processed everything received before its own request. Only
//! then may it consult the per-connection cache. Cache authorization is
//! enabled only for request positions at or after the receive position of our
//! first authenticated own-owner `NameOwnerChanged`; a method sent to the
//! unique name before that boundary is refused even if its barrier is polled
//! later. A warmed request makes no authorization-daemon round trips: the
//! bus id, selected-owner history, and caller UID all come from the ordered
//! cache (the private-daemon monitor test verifies zero
//! `GetId`/`GetNameOwner`/`GetConnectionUnixUser` calls after warmup). The
//! immutable bus id is fetched once and a failed fetch is retried; caller
//! UIDs are cached per unique name with a fixed bound and evicted on
//! disconnect; the selected trusted-compositor owner is a receive-ordered
//! signal history resolved at the request's own position (a baseline captured
//! before publication, or a live fetch whose reply position is recorded).
//! Unknown owner state fails closed instead of borrowing a newer owner, and a
//! selected-owner transition observed after a request revokes the historical
//! owner: that request fails closed rather than being authorized from a stale
//! cache view. Endpoints not armed by the serving path cache nothing and keep
//! doing live queries.
//!
//! Capture/discovery calls authorize fail-closed: the
//! caller unique name's Unix UID must equal the Planner geteuid AND the
//! caller must be the selected trusted-compositor unique owner as of the
//! request's receive position with no later transition observed (single live
//! sender). The
//! query/command routes authorize same-UID only (independent role):
//! presenting, queueing, and collecting never actuate. WorldWake signals
//! (`WorldWake(gen, rev, kind)`) wake the actuator after queued commands and
//! subscribers after accepted captures; both are best-effort.
//!
//! Rust returns domain rejections in-band; the active compositor adapter
//! journals the bounded command and rejection lines after it receives each
//! reply.

mod admission;
mod capture_pause;
mod diagnostics;
mod interface;
mod serving;
mod shortcut_preimage;

pub use serving::run;

use std::sync::Arc;

use crate::broker_log::BrokerLog;
use crate::float_intent_store::FloatIntentStore;
use crate::host::Host;
use crate::native_preimage_store::NativePreimageStore;
use crate::serving_auth::ServingAuth;
use crate::world_service::WorldService;

pub const SERVICE: &str = "com.omnitiler.Planner";
pub const OBJECT: &str = "/com/omnitiler/Planner";
pub const INTERFACE: &str = "com.omnitiler.Planner1";
/// Best-effort wake signal: `WorldWake(gen, rev, kind)` with kind
/// `presentation-updated` (accepted capture, subscribers re-read) or
/// `command-queued` (new queued command, actuator sends a fresh capture).
pub const WORLD_WAKE_SIGNAL: &str = "WorldWake";
/// Pure same-UID decision. Accepts iff `caller_uid` is present and equals
/// `expected_uid`; missing or differing UIDs reject fail-closed.
#[must_use]
pub fn caller_uid_authorized(caller_uid: Option<u32>, expected_uid: u32) -> bool {
    matches!(caller_uid, Some(uid) if uid == expected_uid)
}

// No nested-compositor manifest binding, nested mode, manifest parsing,
// forensics, or ambient environment authority in this service.

#[derive(Debug, zbus::DBusError, PartialEq, Eq)]
#[zbus(prefix = "com.omnitiler.Planner1")]
pub enum PlannerError {
    Unauthorized,
    Unavailable(String),
    InvalidReply(String),
}

#[cfg(test)]
#[derive(Debug)]
struct TestQueueAuthGate {
    entered_tx: std::sync::mpsc::Sender<()>,
    release_lock: Arc<async_lock::Mutex<()>>,
    result_tx: Option<std::sync::mpsc::Sender<String>>,
}

#[cfg(test)]
#[derive(Debug)]
struct TestDiscoveryCommitGate {
    match_substr: String,
    entered_tx: std::sync::mpsc::Sender<()>,
    release_lock: Arc<async_lock::Mutex<()>>,
}

/// Test-only replay-install barrier: parks the next fresh-handshake
/// reapply after backend admission (receipt order claimed) and
/// before the capture-pause overlay install, so a regression can
/// deterministically interleave a successor handshake in between.
#[cfg(test)]
#[derive(Debug)]
struct TestReplayInstallGate {
    entered_tx: std::sync::mpsc::Sender<()>,
    release_lock: Arc<async_lock::Mutex<()>>,
}

/// Test-only lifecycle shortcut backend: replaces the whole
/// `tiler-settings` dispatch so broker fencing decisions (restore vs
/// fresh-handshake reapply admission order, gate verdicts, bootstrap
/// ordering) are provable without host GSettings state. Production
/// dispatch never consults it.
#[cfg(test)]
type ShortcutBackendFn = Arc<
    dyn Fn(
            shortcut_preimage::ShortcutOpKind,
            &std::path::Path,
            &dyn Fn() -> bool,
        ) -> Result<(), shortcut_preimage::ShortcutOpFailure>
        + Send
        + Sync,
>;

#[cfg(test)]
struct TestShortcutBackend(ShortcutBackendFn);

#[cfg(test)]
impl std::fmt::Debug for TestShortcutBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TestShortcutBackend(..)")
    }
}

#[derive(Clone, Debug)]
pub struct PlannerEndpoint {
    /// World boundary: retained [`WorldService`] backend (fresh core
    /// generation at construction, poison replacement under a new one).
    /// Cloned endpoints share one backend.
    /// Single-flight admission uses the service's own non-queuing lock.
    world: WorldService,
    intent_store: Option<FloatIntentStore>,
    preimage_store: Option<NativePreimageStore>,
    /// Separate intent single-flight: intent I/O (including bus credential
    /// and namespace queries) never holds the world lock, so an overlapping
    /// settled-intent call cannot make `DescribeWorld` go busy. Concurrent
    /// intent calls fail fast as busy on this mutex instead of queueing.
    intent_lock: Arc<async_lock::Mutex<()>>,
    /// Separate preimage single-flight: the native-preimage slot uses its
    /// own non-queuing mutex, independent of the opaque-intent mutex and the
    /// world lock. The two slots persist to different files with different
    /// temp prefixes through atomic replace, so they need no cross-store
    /// exclusion; back-to-back seed reads (intent plus preimage) admit
    /// together instead of the second surfacing busy.
    preimage_lock: Arc<async_lock::Mutex<()>>,
    /// Single fail-open capture-pause lease shared with the serving
    /// drainer (disconnect release) and per-arm expiry sleepers.
    /// Cloned endpoints share one lease.
    capture_pause: Arc<capture_pause::CapturePause>,
    shortcut_preimage_path: Option<std::path::PathBuf>,
    /// Receipt-order fence shared by the restore route and the
    /// fresh-handshake reapply: admission order, watermark, and the
    /// dispatch lock live on the worker thread, never on handlers.
    /// Cloned endpoints share one fence.
    shortcut_fence: Arc<shortcut_preimage::ShortcutOpFence>,
    #[cfg(test)]
    shortcut_backend: Arc<std::sync::Mutex<Option<Arc<TestShortcutBackend>>>>,
    /// Test seam: fail the next shortcut worker-thread spawn once,
    /// so spawn-failure terminal handling is provable without
    /// exhausting real threads. Production never sets it.
    #[cfg(test)]
    shortcut_worker_spawn_failure: Arc<std::sync::atomic::AtomicBool>,
    /// Per-serving-connection ordered authorization cache. Remains `None`
    /// for endpoints attached directly to an object server (tests and other
    /// local seams): those cache nothing and query the bus live. The armed
    /// serving path sets it before publishing the planner object or name,
    /// and every use is additionally bound to the exact serving connection
    /// (bus server GUID plus its unique name), so a cloned endpoint rebound
    /// to another connection falls back to live queries.
    serving_auth: Option<Arc<ServingAuth>>,
    /// Per-serving structured log. Disabled for endpoints built outside an
    /// owning serving session, so direct object-server seams touch no files.
    log: BrokerLog,
    #[cfg(test)]
    queue_auth_gate: Arc<std::sync::Mutex<Option<Arc<TestQueueAuthGate>>>>,
    #[cfg(test)]
    queue_auth_calls: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    discovery_commit_gate: Arc<std::sync::Mutex<Option<Arc<TestDiscoveryCommitGate>>>>,
    #[cfg(test)]
    replay_install_gate: Arc<std::sync::Mutex<Option<Arc<TestReplayInstallGate>>>>,
}

impl PlannerEndpoint {
    #[must_use]
    pub fn new() -> Self {
        Self::with_host(Host::default())
    }

    /// Production constructor for the selected host: runtime intent and
    /// preimage stores, host-gated world backend.
    #[must_use]
    pub fn with_host(host: Host) -> Self {
        Self::with_stores(
            host,
            FloatIntentStore::from_runtime_dir(),
            NativePreimageStore::from_runtime_dir_for_host(host),
            if host == Host::Gnome {
                tiler_settings::linux_gnome::gnome_shortcut_preimage_path()
            } else {
                None
            },
        )
    }

    fn with_stores(
        host: Host,
        intent_store: Option<FloatIntentStore>,
        preimage_store: Option<NativePreimageStore>,
        shortcut_preimage_path: Option<std::path::PathBuf>,
    ) -> Self {
        Self {
            world: WorldService::with_host(host),
            intent_store,
            preimage_store,
            intent_lock: Arc::new(async_lock::Mutex::new(())),
            preimage_lock: Arc::new(async_lock::Mutex::new(())),
            capture_pause: capture_pause::CapturePause::new(host),
            shortcut_preimage_path,
            shortcut_fence: Arc::new(shortcut_preimage::ShortcutOpFence::new()),
            #[cfg(test)]
            shortcut_backend: Arc::new(std::sync::Mutex::new(None)),
            #[cfg(test)]
            shortcut_worker_spawn_failure: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            serving_auth: None,
            log: BrokerLog::default(),
            #[cfg(test)]
            queue_auth_gate: Arc::new(std::sync::Mutex::new(None)),
            #[cfg(test)]
            queue_auth_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(test)]
            discovery_commit_gate: Arc::new(std::sync::Mutex::new(None)),
            #[cfg(test)]
            replay_install_gate: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Attach the serving lifetime's shared log handle. The production run
    /// path clones the owned session handle here; direct test seams keep the
    /// disabled default.
    #[must_use]
    pub(crate) fn with_log(mut self, log: BrokerLog) -> Self {
        self.world.set_log(log.clone());
        self.log = log;
        self
    }

    #[cfg(test)]
    #[must_use]
    fn with_shortcut_preimage_path(mut self, path: std::path::PathBuf) -> Self {
        self.shortcut_preimage_path = Some(path);
        self
    }

    /// Test-only shortcut backend override (see
    /// [`TestShortcutBackend`]): installed before serving, consulted
    /// on the worker thread in place of the production dispatch.
    #[cfg(test)]
    #[must_use]
    fn with_shortcut_backend_for_test(self, backend: ShortcutBackendFn) -> Self {
        *self
            .shortcut_backend
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(Arc::new(TestShortcutBackend(backend)));
        self
    }

    #[cfg(test)]
    #[must_use]
    fn with_shortcut_worker_spawn_failure_for_test(self) -> Self {
        self.shortcut_worker_spawn_failure
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self
    }

    /// Test seam: arm the one-shot replay-install barrier for the
    /// next fresh-handshake reapply.
    #[cfg(test)]
    fn install_replay_install_gate_for_test(
        &self,
    ) -> (std::sync::mpsc::Receiver<()>, Arc<async_lock::Mutex<()>>) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let release_lock = Arc::new(async_lock::Mutex::new(()));
        *self
            .replay_install_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(Arc::new(TestReplayInstallGate {
                entered_tx,
                release_lock: Arc::clone(&release_lock),
            }));
        (entered_rx, release_lock)
    }

    /// Test seam: park the current handler if the replay-install
    /// barrier is armed (see [`TestReplayInstallGate`]).
    #[cfg(test)]
    async fn park_at_replay_install_gate_for_test(&self) {
        let gate = {
            let mut slot = self
                .replay_install_gate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            slot.take()
        };
        if let Some(gate) = gate {
            let _ = gate.entered_tx.send(());
            let _release = gate.release_lock.lock().await;
        }
    }

    /// Consume the one-shot simulated worker spawn failure.
    #[cfg(test)]
    pub(in crate::planner_service) fn take_shortcut_worker_spawn_failure_for_test(&self) -> bool {
        self.shortcut_worker_spawn_failure
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(in crate::planner_service) fn shortcut_backend_override(
        &self,
    ) -> Option<ShortcutBackendFn> {
        self.shortcut_backend
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map(|backend| Arc::clone(&backend.0))
    }

    /// Test seam: endpoint with the intent store rooted at a private
    /// directory. The world uses the default host.
    #[must_use]
    pub fn with_intent_root(root: std::path::PathBuf) -> Self {
        Self::with_stores(
            Host::default(),
            Some(FloatIntentStore::with_root(root.clone())),
            Some(NativePreimageStore::with_root(root)),
            None,
        )
    }

    /// Test seam: selected host with stores rooted at a private directory.
    #[cfg(test)]
    #[must_use]
    pub fn with_host_and_intent_root(host: Host, root: std::path::PathBuf) -> Self {
        Self::with_stores(
            host,
            Some(FloatIntentStore::with_root(root.clone())),
            Some(NativePreimageStore::with_root_and_host(root, host)),
            None,
        )
    }

    /// Test seam: endpoint without an intent store (missing runtime dir).
    /// Intent and preimage calls degrade or report unavailable without
    /// touching disk. The world uses the default host.
    #[must_use]
    pub fn without_intent_store() -> Self {
        Self::with_stores(Host::default(), None, None, None)
    }
}

impl Default for PlannerEndpoint {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
