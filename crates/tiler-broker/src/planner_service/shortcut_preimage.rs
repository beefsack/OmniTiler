//! GNOME-only lifecycle shortcut operations: the
//! `RestoreShortcutPreimage` route and the internal fresh-handshake
//! reapply.
//!
//! Frozen v1 scope (settings control plane, Linux D-Bus): GNOME only,
//! additionally requiring the current selected GNOME Shell owner on top
//! of the fail-closed same-UID authentication every planner route runs.
//! KDE answers `UnsupportedOperation` to an authenticated same-UID
//! caller; a GNOME caller that is not the current Shell owner answers
//! `Unauthorized`. All authorization runs before any filesystem access,
//! so a refused caller learns nothing about the ledger on disk.
//!
//! The durable store is the shared safe-Rust
//! `ShortcutPreimageLedger<Vec<String>>` (`crates/tiler-settings/`, GN2)
//! at `$XDG_CONFIG_HOME/omnitiler/gnome-shortcut-preimage.json` (with
//! `$HOME/.config` when `XDG_CONFIG_HOME` is unset or empty), owned by
//! the `tiler_settings::linux_gnome` fenced entries: their path resolver,
//! cross-process lock, allowlisted foreign holders, and conditional
//! restore/reapply sweeps are the only copy. This module adds the
//! broker side: receipt fencing, off-lock dispatch, and the wire
//! mapping. A missing or empty ledger short-circuits in the backend
//! before any store is built or queried (no Shell contact, no foreign
//! probing); externally drifted holders are preserved untouched and
//! stay recorded. Hard backend failures (corrupt or oversized ledger,
//! held lock, host read/write failure) answer the fixed S1
//! `Unavailable` with no detail.
//!
//! Fencing: restore and fresh-handshake reapply are lifecycle shortcut
//! operations from the same Shell owner and can race. Each admitted
//! operation claims its serving receipt order (the armed receive
//! position, or a local admission counter on the unarmed path) in the
//! shared [`ShortcutOpFence`]; admitting a newer operation raises the
//! fence watermark, so the gate handed to the backend (on top of the
//! receipt's own commit-time `still_current` revalidation) refuses an
//! older operation before its next write. A delayed older restore
//! therefore cannot undo a newer reapply, and vice versa, with no wire
//! or world-contract change. Dispatch is serialized on the fence lock
//! and runs on a dedicated worker thread: slow GSettings/ledger I/O
//! never holds the serving or world locks and never blocks the async
//! event loop; the handler only awaits completion.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use tiler_log::{Event, Field, FieldKey, Level};

use crate::broker_log::BrokerLog;
use crate::host::Host;
use crate::serving_auth::ServingAuth;

use super::PlannerEndpoint;
use super::admission::TrustedReceipt;

const OP_RESTORE: &str = "restore-shortcut-preimage";
const OP_REAPPLY: &str = "reapply-shortcut-preimage";

/// Restore-route wire errors. Names follow the v1 S1 mapping, mirroring
/// `CapturePauseError`: every kind lives in the planner error namespace.
/// Descriptions stay `None` so no path or ledger detail ever leaks.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ShortcutPreimageError {
    Unauthorized,
    UnsupportedOperation,
    Unavailable,
}

impl zbus::DBusError for ShortcutPreimageError {
    fn create_reply(
        &self,
        call: &zbus::message::Header<'_>,
    ) -> zbus::Result<zbus::message::Message> {
        let name = self.name();
        zbus::message::Message::error(call, name)?.build(&())
    }

    fn name(&self) -> zbus::names::ErrorName<'_> {
        match self {
            Self::Unauthorized => zbus::names::ErrorName::from_static_str_unchecked(
                "com.omnitiler.Planner1.Unauthorized",
            ),
            Self::UnsupportedOperation => zbus::names::ErrorName::from_static_str_unchecked(
                "com.omnitiler.Planner1.UnsupportedOperation",
            ),
            Self::Unavailable => zbus::names::ErrorName::from_static_str_unchecked(
                "com.omnitiler.Planner1.Unavailable",
            ),
        }
    }

    fn description(&self) -> Option<&str> {
        None
    }
}

/// One lifecycle shortcut operation kind. Restore is the explicit
/// `RestoreShortcutPreimage` route; reapply is the internal
/// fresh-handshake sweep. Both dispatch through the same fence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ShortcutOpKind {
    Restore,
    Reapply,
}

impl ShortcutOpKind {
    pub(super) const fn op(self) -> &'static str {
        match self {
            Self::Restore => OP_RESTORE,
            Self::Reapply => OP_REAPPLY,
        }
    }
}

/// Why one lifecycle shortcut operation did not complete. Both map to
/// the fixed S1 `Unavailable` on the restore wire; the distinction only
/// drives the fixed diagnostics reason token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ShortcutOpFailure {
    /// A newer lifecycle shortcut operation was admitted after this
    /// one, or the receipt stopped being current, before dispatch
    /// finished: no further writes happened for this operation.
    Superseded,
    /// Backend, ledger, or host failure (corrupt ledger, held lock,
    /// failed GSettings read/write, worker fault).
    Backend,
}

impl ShortcutOpFailure {
    pub(super) const fn reason(self) -> &'static str {
        match self {
            Self::Superseded => "superseded",
            Self::Backend => "unavailable",
        }
    }
}

/// Serving receipt order claimed by one admitted lifecycle shortcut
/// operation. Armed receipts order by their receive position on the
/// serving connection (comparable only within the same authorization
/// cache, as with zbus `Sequence`); unarmed receipts order by a local
/// admission counter. Cross-domain orders never supersede each other:
/// one endpoint lifetime serves one domain, and the dispatch lock plus
/// the receipt's own `still_current` guard fence the rest.
#[derive(Debug, Clone)]
pub(super) enum FenceOrder {
    Armed {
        auth: Arc<ServingAuth>,
        position: zbus::message::Sequence,
    },
    Local(u64),
}

impl FenceOrder {
    /// Strictly newer than `other` within the same order domain.
    pub(super) fn is_newer_than(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Armed {
                    auth: auth_a,
                    position: pos_a,
                },
                Self::Armed {
                    auth: auth_b,
                    position: pos_b,
                },
            ) => Arc::ptr_eq(auth_a, auth_b) && pos_a > pos_b,
            (Self::Local(a), Self::Local(b)) => a > b,
            _ => false,
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Shared fence for lifecycle shortcut operations on one planner
/// serving lifetime. Cloned endpoints share one fence. Admission
/// claims receipt order and raises the watermark; the dispatch lock
/// (acquired by handlers on the shared async mutex, moved into the
/// worker thread) serializes backend sweeps so at most one runs at
/// a time, without spawning a thread per queued call.
#[derive(Debug)]
pub(super) struct ShortcutOpFence {
    /// Serializes backend dispatch. Handlers park on
    /// `lock_arc().await` here (no OS thread per queued call); the
    /// owned guard then moves into the worker thread and is dropped
    /// only after the backend sweep completes, so caller
    /// cancellation never releases serialization while native I/O
    /// is still running.
    dispatch_lock: Arc<async_lock::Mutex<()>>,
    /// Highest admitted order so far: any operation holding an older
    /// order is superseded and its gate refuses further writes.
    latest: Mutex<Option<FenceOrder>>,
    /// Local order source for unarmed receipts.
    local_next: AtomicU64,
    /// Monotonic admission count (tests only). Causal barrier: the
    /// count is published only after the watermark update in
    /// [`Self::admit`], so once a test observes a count, that
    /// operation's watermark is already visible to every later gate
    /// check.
    #[cfg(test)]
    admitted: AtomicU64,
}

impl ShortcutOpFence {
    pub(super) fn new() -> Self {
        Self {
            dispatch_lock: Arc::new(async_lock::Mutex::new(())),
            latest: Mutex::new(None),
            local_next: AtomicU64::new(0),
            #[cfg(test)]
            admitted: AtomicU64::new(0),
        }
    }

    /// Receipt order for one newly authorized operation: the armed
    /// serving position when the receipt carries one, else the next
    /// local admission ticket.
    pub(super) fn order_for(&self, receipt: &TrustedReceipt) -> FenceOrder {
        match receipt.serving_position() {
            Some((auth, position)) => FenceOrder::Armed { auth, position },
            None => FenceOrder::Local(self.local_next.fetch_add(1, Ordering::SeqCst)),
        }
    }

    /// Admit one operation at `order`: record it as the watermark
    /// when it is strictly newer than every order admitted so far.
    /// An operation admitted late with an older serving position
    /// therefore never lowers the watermark and is refused by its
    /// own gate before dispatch.
    pub(super) fn admit(&self, order: &FenceOrder) {
        {
            let mut latest = lock(&self.latest);
            let replace = match &*latest {
                None => true,
                Some(current) => order.is_newer_than(current),
            };
            if replace {
                *latest = Some(order.clone());
            }
        }
        // Publish the test admission count only after the watermark
        // update above, so observing the count causally implies the
        // watermark is visible (see the field doc).
        #[cfg(test)]
        self.admitted.fetch_add(1, Ordering::SeqCst);
    }

    /// Whether `order` is still admissible: no strictly newer
    /// operation has been admitted after it. Checked by the gate on
    /// the worker thread, including while the backend waits on the
    /// ledger lock or on `gsettings` subprocesses.
    pub(super) fn still_admissible(&self, order: &FenceOrder) -> bool {
        let latest = lock(&self.latest);
        match &*latest {
            None => true,
            Some(current) => !current.is_newer_than(order),
        }
    }

    /// Number of operations admitted so far (tests synchronize on
    /// this causal barrier, never on durations).
    #[cfg(test)]
    pub(super) fn admitted_count(&self) -> u64 {
        self.admitted.load(Ordering::SeqCst)
    }
}

/// Backend dispatch for one fenced operation. Production resolves the
/// system-default foreign store inside `tiler-settings`; the gate runs
/// under the ledger lock and before each native write there. The test
/// override replaces the whole dispatch so broker fencing decisions
/// are provable without host state.
fn dispatch_shortcut_op(
    endpoint: &PlannerEndpoint,
    kind: ShortcutOpKind,
    path: &Path,
    gate: &dyn Fn() -> bool,
) -> Result<(), ShortcutOpFailure> {
    #[cfg(not(test))]
    let _ = endpoint;
    #[cfg(test)]
    if let Some(override_backend) = endpoint.shortcut_backend_override() {
        return override_backend(kind, path, gate);
    }
    match kind {
        ShortcutOpKind::Restore => {
            tiler_settings::linux_gnome::restore_shortcuts_at_fenced(path, gate)
                .map(|_| ())
                .map_err(|_| ShortcutOpFailure::Backend)
        }
        ShortcutOpKind::Reapply => {
            tiler_settings::linux_gnome::reapply_shortcuts_at_fenced(path, gate)
                .map(|_| ())
                .map_err(|_| ShortcutOpFailure::Backend)
        }
    }
}

/// One admitted lifecycle shortcut operation: its fence order and
/// the combined gate (receipt currency plus fence admissibility)
/// handed to the backend and re-checked before dispatch and before
/// each native write.
pub(super) struct AdmittedShortcutOp {
    gate: Arc<dyn Fn() -> bool + Send + Sync>,
    /// The actual backend fence order claimed at admission; the
    /// replay overlay install is watermark-ordered by it.
    order: FenceOrder,
}

/// Claim backend receipt order for one operation. Synchronous by
/// design: the caller runs this before its first await or spawn,
/// so fence order is exactly handler observation order and a
/// successor admitted later provably supersedes this operation.
/// Returns the operation plus a receipt-currency validator for
/// terminal reporting after dispatch.
pub(super) fn admit_shortcut_op(
    endpoint: &PlannerEndpoint,
    receipt: TrustedReceipt,
) -> (AdmittedShortcutOp, Arc<dyn Fn() -> bool + Send + Sync>) {
    let fence = Arc::clone(&endpoint.shortcut_fence);
    let order = fence.order_for(&receipt);
    fence.admit(&order);
    let receipt_gate = receipt.into_validator();
    let gate: Arc<dyn Fn() -> bool + Send + Sync> = {
        let fence = Arc::clone(&fence);
        let order = order.clone();
        let receipt_gate = Arc::clone(&receipt_gate);
        Arc::new(move || receipt_gate() && fence.still_admissible(&order))
    };
    let validator: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || receipt_gate());
    (
        AdmittedShortcutOp {
            gate,
            order: order.clone(),
        },
        validator,
    )
}

/// Run one admitted lifecycle shortcut operation off the async
/// event loop: park on the shared dispatch lock (no thread per
/// queued call), re-check the gate, and only then spawn the single
/// worker thread that runs the backend sweep; the owned dispatch
/// guard moves into that thread and drops only after the sweep
/// completes, so cancelling the awaiting caller never releases
/// serialization while native I/O is still running.
pub(super) async fn run_admitted_shortcut_op(
    endpoint: &PlannerEndpoint,
    admitted: AdmittedShortcutOp,
    kind: ShortcutOpKind,
    path: PathBuf,
) -> Result<(), ShortcutOpFailure> {
    let fence = &endpoint.shortcut_fence;
    let gate = admitted.gate;
    // Park on the shared dispatch lock without holding a thread:
    // queued calls wait here in async order. A future cancelled
    // while parked drops the acquire future and holds nothing.
    let dispatch_guard = fence.dispatch_lock.clone().lock_arc().await;
    if !gate() {
        // Superseded (or ownership revoked) before dispatch: zero
        // writes, backend never entered, no thread spawned.
        return Err(ShortcutOpFailure::Superseded);
    }
    // Test seam: simulate a worker-thread spawn failure so the
    // terminal path is provable without exhausting real threads.
    #[cfg(test)]
    let spawn_failed = endpoint.take_shortcut_worker_spawn_failure_for_test();
    #[cfg(not(test))]
    let spawn_failed = false;
    if spawn_failed {
        return Err(ShortcutOpFailure::Backend);
    }
    let result_slot: Arc<Mutex<Option<Result<(), ShortcutOpFailure>>>> = Arc::new(Mutex::new(None));
    let done = Arc::new(async_lock::Semaphore::new(0));
    let worker_endpoint = endpoint.clone();
    let worker_slot = Arc::clone(&result_slot);
    let worker_done = Arc::clone(&done);
    let worker_gate = Arc::clone(&gate);
    let spawned = std::thread::Builder::new()
        .name("planner-shortcut-op".to_owned())
        .spawn(move || {
            // The owned dispatch guard lives until after the sweep:
            // dropping it here (not in the handler) keeps backend
            // serialization intact even if the awaiting handler
            // future was cancelled meanwhile.
            let _dispatch_guard = dispatch_guard;
            // A panicking backend must still release the awaiting
            // handler: catch, record the fixed backend failure, and
            // always signal completion.
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                dispatch_shortcut_op(&worker_endpoint, kind, &path, worker_gate.as_ref())
            }));
            let outcome = outcome.unwrap_or(Err(ShortcutOpFailure::Backend));
            *lock(&worker_slot) = Some(outcome);
            drop(_dispatch_guard);
            worker_done.add_permits(1);
        });
    if spawned.is_err() {
        // The guard moved into the closure above is dropped with it
        // on spawn failure, releasing dispatch for the next call.
        return Err(ShortcutOpFailure::Backend);
    }
    let _permit = done.acquire().await;
    match lock(&result_slot)
        .take()
        .unwrap_or(Err(ShortcutOpFailure::Backend))
    {
        // A gate flip mid-sweep surfaces from the backend as its
        // ownership-refused failure; the fixed reason here is
        // supersession, not a backend fault.
        Err(_) if !gate() => Err(ShortcutOpFailure::Superseded),
        outcome => outcome,
    }
}

/// Admit and run one lifecycle shortcut operation off the async event
/// loop (the restore route): admission runs inline in the handler
/// so receipt order is the fence order, then dispatch proceeds as
/// [`run_admitted_shortcut_op`].
pub(super) async fn run_lifecycle_shortcut_op(
    endpoint: &PlannerEndpoint,
    kind: ShortcutOpKind,
    receipt: TrustedReceipt,
    path: PathBuf,
) -> Result<(), ShortcutOpFailure> {
    let (admitted, _validator) = admit_shortcut_op(endpoint, receipt);
    run_admitted_shortcut_op(endpoint, admitted, kind, path).await
}

fn log_shortcut_rejection(log: &BrokerLog, op: &'static str, reason: &'static str) {
    log.log(
        Level::Warn,
        Event::WorldCall,
        &[
            Field::text(FieldKey::Op, op),
            Field::text(FieldKey::Outcome, "rejected"),
            Field::text(FieldKey::Reason, reason),
        ],
    );
}

/// `RestoreShortcutPreimage` handler body behind the D-Bus method.
///
/// Order is the security contract: serving-connection loss, then
/// fail-closed same-UID authentication, then the GNOME host gate, then
/// current selected Shell ownership (the wire error for a non-owner is
/// `Unauthorized`), and only then the ledger file. A KDE host answers
/// `UnsupportedOperation` to an authenticated same-UID caller without
/// touching the filesystem.
pub(super) async fn handle_restore_shortcut_preimage(
    endpoint: &PlannerEndpoint,
    header: &zbus::message::Header<'_>,
    connection: &zbus::Connection,
) -> Result<(), ShortcutPreimageError> {
    if connection.is_closed() {
        log_shortcut_rejection(&endpoint.log, OP_RESTORE, "connection-closed");
        return Err(ShortcutPreimageError::Unavailable);
    }
    let Some(sender) = endpoint.authorize_caller(connection, header).await else {
        log_shortcut_rejection(&endpoint.log, OP_RESTORE, "unauthorized");
        return Err(ShortcutPreimageError::Unauthorized);
    };
    if endpoint.world.host() != Host::Gnome {
        log_shortcut_rejection(&endpoint.log, OP_RESTORE, "unsupported-operation");
        return Err(ShortcutPreimageError::UnsupportedOperation);
    }
    let receipt = match endpoint
        .authorize_trusted_receipt(connection, header, &sender)
        .await
    {
        Ok((_namespace, receipt)) => receipt,
        Err(reason) => {
            log_shortcut_rejection(&endpoint.log, OP_RESTORE, reason);
            return Err(if reason == "not-compositor-owner" {
                ShortcutPreimageError::Unauthorized
            } else {
                ShortcutPreimageError::Unavailable
            });
        }
    };
    let Some(path) = &endpoint.shortcut_preimage_path else {
        log_shortcut_rejection(&endpoint.log, OP_RESTORE, "unavailable");
        return Err(ShortcutPreimageError::Unavailable);
    };
    let path = path.clone();
    match run_lifecycle_shortcut_op(endpoint, ShortcutOpKind::Restore, receipt, path).await {
        Ok(()) => Ok(()),
        Err(failure) => {
            log_shortcut_rejection(
                &endpoint.log,
                ShortcutOpKind::Restore.op(),
                failure.reason(),
            );
            Err(ShortcutPreimageError::Unavailable)
        }
    }
}

/// Internal fresh-handshake reapply, started from `DiscoverWorld`
/// after the handshake commit: claims the backend receipt order
/// synchronously (before any await or spawn), installs the replay
/// pause overlay and unicasts the initial `true` bootstrap to the
/// exact joining owner, then returns so the normal handshake reply
/// goes back without awaiting the sweep. The sweep itself runs as
/// a detached task on the serving connection's executor through
/// the same serialized worker dispatch and receipt/fence gate; at
/// every terminal outcome (success, refusal, backend failure,
/// worker panic, spawn failure) it finishes the installed token
/// and - while the receipt is still current - unicasts the actual
/// Settings-lease state to the exact owner. Runs only for an
/// accepted fresh GNOME handshake (never a resume grant or lock
/// arm). Returns whether the replay branch handled the bootstrap
/// (the caller then skips the plain lease-state bootstrap).
pub(super) async fn begin_reapply_after_handshake(
    endpoint: &PlannerEndpoint,
    receipt: TrustedReceipt,
    connection: &zbus::Connection,
    caller: &str,
) -> bool {
    let Some(path) = endpoint.shortcut_preimage_path.clone() else {
        return false;
    };
    // Synchronous receipt-order claim before the first await: a
    // successor handshake (or restore) admitted after this point
    // provably supersedes this sweep's backend gate.
    let (admitted, validator) = admit_shortcut_op(endpoint, receipt);
    // Test-only barrier: park after admission, before overlay
    // install, so a successor can interleave deterministically.
    #[cfg(test)]
    endpoint.park_at_replay_install_gate_for_test().await;
    let token = match endpoint
        .capture_pause
        .begin_replay(connection, caller, &admitted.order, &*validator)
        .await
    {
        super::capture_pause::ReplayInstall::Installed(token) => Some(token),
        super::capture_pause::ReplayInstall::Superseded => None,
        super::capture_pause::ReplayInstall::Revoked => {
            // Receipt went stale before install: nothing was
            // sent and no sweep spawns; the plain bootstrap is
            // still skipped by the caller (never an unpaused
            // fallback for a superseded install).
            return true;
        }
        super::capture_pause::ReplayInstall::SendFailed => {
            // Best-effort like the former bootstrap: a send
            // failure on this socket also prevents the correlated
            // reply, and any overlay was rolled back inside
            // `begin_replay`.
            endpoint.log.log(
                tiler_log::Level::Warn,
                tiler_log::Event::BrokerFault,
                &[
                    tiler_log::Field::text(tiler_log::FieldKey::Op, "discover-world"),
                    tiler_log::Field::text(
                        tiler_log::FieldKey::Reason,
                        "capture-pause-bootstrap-failed",
                    ),
                ],
            );
            return true;
        }
    };
    let worker = endpoint.clone();
    let capture = Arc::clone(&endpoint.capture_pause);
    let connection = connection.clone();
    let owner = caller.to_owned();
    // zbus 5.19 exposes no public weak connection handle, so the
    // detached task holds a strong clone for the sweep's lifetime
    // only; it cannot outlive the terminal finish below.
    let executor = connection.executor().clone();
    executor
        .spawn(
            async move {
                if let Err(failure) =
                    run_admitted_shortcut_op(&worker, admitted, ShortcutOpKind::Reapply, path).await
                {
                    log_shortcut_rejection(
                        &worker.log,
                        ShortcutOpKind::Reapply.op(),
                        failure.reason(),
                    );
                }
                // Release only this token's overlay (a superseded
                // install has none and sends nothing), reporting
                // the lease state only if the receipt is still
                // current when the emission lock is acquired
                // inside `finish_replay`.
                if let Some(token) = token {
                    capture
                        .finish_replay(token, &connection, &owner, &*validator)
                        .await;
                }
            },
            "shortcut-reapply",
        )
        .detach();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fence() -> ShortcutOpFence {
        ShortcutOpFence::new()
    }

    #[test]
    fn fence_local_orders_supersede_by_admission_value() {
        let fence = fence();
        let first = FenceOrder::Local(1);
        let second = FenceOrder::Local(2);
        fence.admit(&first);
        assert!(fence.still_admissible(&first));
        fence.admit(&second);
        assert!(
            !fence.still_admissible(&first),
            "a newer admitted order must fence the older one"
        );
        assert!(fence.still_admissible(&second));
        // A delayed older admission never lowers the watermark.
        fence.admit(&first);
        assert!(
            !fence.still_admissible(&first),
            "late older admission must stay superseded"
        );
        assert!(fence.still_admissible(&second));
        assert_eq!(fence.admitted_count(), 3);
    }

    #[test]
    fn fence_local_order_comparison_is_strict() {
        let local = FenceOrder::Local(9);
        assert!(local.is_newer_than(&FenceOrder::Local(3)));
        assert!(!local.is_newer_than(&FenceOrder::Local(9)));
        assert!(!FenceOrder::Local(3).is_newer_than(&local));
    }

    #[test]
    fn fence_unadmitted_and_current_orders_are_admissible() {
        let fence = fence();
        let order = FenceOrder::Local(0);
        assert!(fence.still_admissible(&order), "empty fence admits");
        fence.admit(&order);
        assert!(
            fence.still_admissible(&order),
            "newest admitted order admits"
        );
    }
}
