#![forbid(unsafe_code)]

//! Shared standalone-select actuator authority (the latest-world issue
//! boundary).
//!
//! Owned by the runtime ([`crate::runtime_shared::Shared`]): every
//! coherence-proved accepted reply projects its eligible standalone View
//! rows here ([`crate::runtime_thread::refresh_select_claims`]), and only
//! the latest non-held standalone View per output is ever authorized to
//! issue. Authorization decides *freshness at the first irreversible
//! native effect*, never targeting: the exact claim still carries its
//! reply-bound destination, and the native drain keeps its fresh-read
//! safeguards at the effect.
//!
//! One issued slot bounds the live set: a prepared, issued, or
//! terminal-but-unincorporated select blocks every other new standalone
//! issue until its genuine receipt is validly incorporated (the receipt
//! owner acks it) or the prepared slot is abandoned without issue. An
//! already-issued select always finishes and reconciles; a superseded
//! unissued select is dropped with zero synthetic attempts, and an
//! already-current target settles from the reply itself with no call and
//! no fabricated row. Queued sends keep FIFO order and barrier every new
//! standalone effect from reservation through terminal-unincorporated
//! until the send receipt is acked.
//!
//! Lock order is always Shared -> permit -> (nothing else). The native
//! mark upgrades the permit's bound Weak<Shared> and fences current
//! pins, the seal lease, and the send barrier under the Shared lock
//! before the permit-lock acquisition that wins, so a revocation
//! performed under the Shared lock and a first-effect mark linearize
//! exactly: whichever acquires the permit authority lock first wins,
//! with no window in between. Receipt sealing takes the seal lease
//! ([`SelectActuator::seal_outstanding`]) before its build snapshot so
//! no mark can win between seal and the core transition deciding
//! under it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

use tiler_core::directional::OutputId;
use tiler_core::world_report::{NativeCreationAttempt, ViewAttempt};

use crate::runtime_shared::lock_shared;
use crate::runtime_types::{CreationWitness, NativePublication, next_causal_stamp};

/// One authorization's mutable authority state. Guarded by its own mutex
/// (the permit authority lock): revocation and the first-effect mark
/// serialize here, never through a Shared-lock snapshot taken earlier.
struct PermitInner {
    id: u64,
    operation_id: String,
    output: OutputId,
    revoked: bool,
    issued: bool,
    /// Weak back-reference to the owning Shared, bound by the runtime
    /// mint/activation path ([`crate::runtime::RuntimeHandle`]) so the
    /// no-arg [`SelectIssuePermit::mark_issued`] fences against current
    /// pins, the seal lease, and the send barrier under the Shared lock
    /// from any owner thread. `None` only for direct isolated test
    /// construction (`new`), whose mark path is permit-local.
    shared: Option<Weak<Mutex<crate::runtime::Shared>>>,
    /// Seal lease: set by receipt sealing before a report build;
    /// while set (and never issued) no mark can win. Cleared only by
    /// the coherent-reply projection reauthorizing this grant
    /// ([`Self::refresh_pin`]) — never by engine-side sealing itself.
    sealed: bool,
    /// Monotonic microsecond stamp taken inside the winning mark (0
    /// until issued); the native first-effect diagnostic reads it after
    /// the CAS, never before the effect.
    issue_stamp_us: u64,
    /// Observation watermark captured at authorization (refreshed by
    /// every later coherent projection while unissued).
    watermark: u64,
    /// Native-context publication captured at authorization (same
    /// refresh rule as the watermark).
    publication: Option<NativePublication>,
}

/// Cloneable first-effect authority for one authorized standalone
/// select. The main thread attaches it to the next select submit
/// (`SelectController::set_issue_permit`); send routes never carry it.
/// The owner keeps the permit itself through completion, so terminal
/// handling can read [`Self::was_issued`] without a second lookup.
#[derive(Debug, Clone)]
pub struct SelectIssuePermit {
    inner: Arc<Mutex<PermitInner>>,
}

impl SelectIssuePermit {
    /// Mint one authorization. Production mints through the actuator's
    /// projection; the parameters are the exact identity and pins the
    /// at-mark recheck fences against.
    #[must_use]
    pub(crate) fn new(
        id: u64,
        operation_id: String,
        output: OutputId,
        watermark: u64,
        publication: Option<NativePublication>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(PermitInner {
                id,
                operation_id,
                output,
                revoked: false,
                issued: false,
                sealed: false,
                shared: None,
                issue_stamp_us: 0,
                watermark,
                publication,
            })),
        }
    }

    /// Bind the owning Shared (runtime activation only; production
    /// permits are bound before they reach any owner thread).
    pub(crate) fn bind_shared(&self, shared: Weak<Mutex<crate::runtime::Shared>>) {
        self.lock().shared = Some(shared);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PermitInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Stable identity of this authorization instance.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.lock().id
    }

    /// The exact operation this permit authorizes.
    #[must_use]
    pub fn operation_id(&self) -> String {
        self.lock().operation_id.clone()
    }

    /// The exact output this permit authorizes.
    #[must_use]
    pub fn output(&self) -> OutputId {
        self.lock().output.clone()
    }

    /// Observation watermark captured at authorization.
    #[must_use]
    pub fn watermark(&self) -> u64 {
        self.lock().watermark
    }

    /// Native-context publication captured at authorization.
    #[must_use]
    pub fn publication(&self) -> Option<NativePublication> {
        self.lock().publication
    }

    /// Whether this grant is still the latest authority. Revocation
    /// before issue clears it forever; once issued it stays true (the
    /// grant controlled the first effect and the issued job finishes to
    /// reconcile) — see [`Self::was_issued`] for the spent leg.
    #[must_use]
    pub fn authorized(&self) -> bool {
        !self.lock().revoked
    }

    /// Whether the native first effect already linearized under this
    /// permit.
    #[must_use]
    pub fn was_issued(&self) -> bool {
        self.lock().issued
    }

    /// Monotonic microsecond stamp of the winning mark (0 until issued),
    /// taken inside that mark. Diagnostics read it after the effect.
    #[must_use]
    pub fn issue_stamp_us(&self) -> u64 {
        self.lock().issue_stamp_us
    }

    /// Atomically revoke a prepared (never-issued) grant: after this
    /// returns, no mark through any clone can win. An already-issued
    /// grant is untouched (settled fact, finishes and reconciles).
    pub(crate) fn revoke(&self) {
        let mut inner = self.lock();
        if !inner.issued {
            inner.revoked = true;
        }
    }

    pub(crate) fn is_revoked(&self) -> bool {
        self.lock().revoked
    }

    /// Refresh the captured pins and release any seal lease (called by
    /// projection while unissued): reauthorization is the only unseal,
    /// and it happens only at coherent consumption. A concurrent mark
    /// either lands entirely before the refresh (and fences against the
    /// older pins) or after it (newer pins): both are coherent readings,
    /// never a torn mix.
    pub(crate) fn refresh_pin(&self, watermark: u64, publication: Option<NativePublication>) {
        let mut inner = self.lock();
        if !inner.issued {
            inner.watermark = watermark;
            inner.publication = publication;
            inner.sealed = false;
        }
    }

    /// Take the seal lease for this grant (receipt sealing, before a
    /// report build): from here no first-effect mark can win until the
    /// next coherent projection reauthorizes the grant. Idempotent.
    /// The lease spans build -> transact -> coherence proof ->
    /// projection, so a prepared permit can never mark between a seal
    /// snapshot and the core transition that decides under it.
    pub(crate) fn try_seal(&self) -> SealOutcome {
        let mut inner = self.lock();
        if inner.issued {
            return SealOutcome::AlreadyIssued;
        }
        if inner.revoked {
            return SealOutcome::Revoked;
        }
        inner.sealed = true;
        SealOutcome::Sealed
    }

    /// Whether the seal lease currently blocks marking.
    #[must_use]
    pub(crate) fn is_sealed(&self) -> bool {
        let inner = self.lock();
        inner.sealed && !inner.issued
    }

    /// Linearize the first irreversible native effect. Returns true when
    /// this job's effect may proceed: either it wins the mark now, or it
    /// already won it (idempotent for the same issued job, including
    /// after a later revocation attempt, which is a no-op on issued
    /// grants). Production permits upgrade their bound Weak<Shared>
    /// (upgrade failure = false) and fence atomically under the Shared
    /// lock, in Shared -> permit order: current watermark must equal the
    /// captured pin, a captured publication requires the exact current
    /// publication identity (changed publications must be incorporated
    /// first), the seal lease must be free, and no send may barrier
    /// (queued, inflight, or terminal-unincorporated). Every
    /// refusal before issue is retryable deferral, never refusal
    /// evidence. Isolated test permits (no bound Shared) mark on the
    /// permit lock alone (revoked/sealed still fence). The winning mark
    /// stamps [`Self::issue_stamp_us`] inside the winning acquisition,
    /// before any post-effect log.
    pub fn mark_issued(&self) -> bool {
        let shared = {
            let inner = self.lock();
            if inner.issued {
                return true;
            }
            if inner.revoked {
                return false;
            }
            inner.shared.clone()
        };
        let Some(weak) = shared else {
            let mut inner = self.lock();
            if inner.issued {
                return true;
            }
            if inner.revoked || inner.sealed {
                return false;
            }
            inner.issued = true;
            inner.issue_stamp_us = crate::mc_presentation_trace::timing_now_us();
            return true;
        };
        let Some(shared) = weak.upgrade() else {
            return false;
        };
        let guard = lock_shared(&shared);
        // A parked (guard-deferred) permit fences its mark until the
        // explicit host-edge resume releases the descriptor: the slot
        // parking freed must never be marked through a stale owner
        // clone meanwhile. Checked under Shared, so park and mark
        // linearize on the same lock.
        if guard.select_actuator.is_parked_permit(self.id()) {
            return false;
        }
        if guard.select_actuator.send_blocks_selects() {
            return false;
        }
        let watermark = guard.clock.get();
        let publication = guard.native_publication;
        let mut inner = self.lock();
        if inner.issued {
            return true;
        }
        if inner.revoked || inner.sealed || watermark != inner.watermark {
            return false;
        }
        match (inner.publication, publication) {
            (Some(pin), Some(current)) if current == pin => {}
            (Some(_), _) => return false,
            (None, _) => {}
        }
        inner.issued = true;
        inner.issue_stamp_us = crate::mc_presentation_trace::timing_now_us();
        true
    }

    /// Pin-checked mark with caller-supplied current pins, compared
    /// inside the same permit-lock acquisition as the CAS. Test-only:
    /// production effect points use [`Self::mark_issued`] (Weak-fenced,
    /// including the parked fence this bare form cannot take).
    #[cfg(test)]
    pub(crate) fn mark_issued_if_current(
        &self,
        watermark: u64,
        publication: Option<NativePublication>,
    ) -> bool {
        let mut inner = self.lock();
        if inner.issued {
            return true;
        }
        if inner.revoked || inner.sealed || watermark != inner.watermark {
            return false;
        }
        match (inner.publication, publication) {
            (Some(pin), Some(current)) if current == pin => {}
            (Some(_), _) => return false,
            (None, _) => {}
        }
        inner.issued = true;
        inner.issue_stamp_us = crate::mc_presentation_trace::timing_now_us();
        true
    }
}

/// Verdict of [`SelectIssuePermit::try_seal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SealOutcome {
    /// Lease taken (idempotently): no mark can win until reauthorized.
    Sealed,
    /// The grant already issued; sealing observes it as issued.
    AlreadyIssued,
    /// The grant was revoked before issue; nothing to lease.
    Revoked,
}

impl std::fmt::Debug for PermitInner {
    // Derived above would format through the Mutex; keep the state
    // legible without holding the lock during formatting.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PermitInner")
            .field("id", &self.id)
            .field("operation_id", &self.operation_id)
            .field("output", &self.output)
            .field("revoked", &self.revoked)
            .field("issued", &self.issued)
            .field("sealed", &self.sealed)
            .field("shared_bound", &self.shared.is_some())
            .field("issue_stamp_us", &self.issue_stamp_us)
            .field("watermark", &self.watermark)
            .field("publication", &self.publication)
            .finish_non_exhaustive()
    }
}

/// The latest authorized standalone select for one output (one entry per
/// output, replaced wholesale by every coherent projection).
#[derive(Debug, Clone)]
pub(crate) struct AuthorizedSelect {
    pub(crate) operation_id: String,
    pub(crate) output: OutputId,
    pub(crate) target_workspace: String,
    pub(crate) command_seq: Option<u64>,
    pub(crate) permit: SelectIssuePermit,
}

/// A genuine terminal receipt: the exact issued completion row plus the
/// adapter causal stamp taken when the completed read was staged. A
/// later publication begun after `acquired` is causally able to prove
/// the receipt's after-image; an earlier-begun one is only a late
/// delivery of a pre-effect read.
#[derive(Debug, Clone)]
struct TerminalReceipt {
    attempt: ViewAttempt,
    acquired: u64,
}

/// The single in-flight select slot: prepared (permit attached, no
/// effect yet), issued (first effect linearized), or terminal (genuine
/// receipt staged, incorporation unproven). One slot for the whole host
/// actuator: independent outputs keep their authorizations, but only one
/// effect advances at a time.
#[derive(Debug, Clone)]
struct ActiveSelect {
    operation_id: String,
    output: OutputId,
    permit: SelectIssuePermit,
    terminal: Option<TerminalReceipt>,
}

/// One guard-deferred select descriptor: the exact claimed descriptor
/// plus the permit identity that prepared it (the parked-mark fence
/// only — eligibility is always re-derived from the current
/// authorization map at resume/refresh, never from stored grant
/// knowledge). Keyed by `output`, latest descriptor wins.
#[derive(Debug, Clone)]
pub(crate) struct ParkedSelect {
    pub(crate) output: OutputId,
    pub(crate) permit_id: u64,
    pub(crate) claim: crate::runtime_types::ClaimedSelect,
}

/// Durable payload of one send's terminal receipt: the exact row the
/// lossy data-lane job would have carried. Staged in the actuator
/// before the inbox attempt so a full lane can never lose the evidence;
/// the receipt seal adopts it into the session held lane (exactly like
/// the creation ingress) and valid incorporation acks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SendTerminalRow {
    /// Called-settle member evidence (setter disposition plus the
    /// genuine pre/post native Space reads around the write), with
    /// the follow-view pin when this send carries one: member and
    /// follow evidence adopt atomically from this single slot or not
    /// at all.
    Member {
        setter: tiler_core::world_report::FrameSetter,
        pre_sid: Option<u64>,
        post_sid: Option<u64>,
        follow: Option<SendFollowPin>,
    },
    /// Proved pre-call display refusal (zero native calls): the exact
    /// window plus its freshly observed native home.
    RefusedBeforeCall {
        window: String,
        post_output: OutputId,
        post_sid: u64,
    },
}

/// Follow-view evidence pinned beside its carrier send's member row:
/// the exact values the legacy follow job carries (Desktop-arm reads,
/// dispatch baseline), staged at the same boundary so a full data lane
/// can never drop follow evidence the member row survives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SendFollowPin {
    pub operation_id: String,
    pub target_output: Option<OutputId>,
    pub pre: Option<crate::runtime_types::SelectPhysical>,
    pub post: Option<crate::runtime_types::SelectPhysical>,
    pub baseline: Option<crate::runtime_types::SelectPhysical>,
}

/// Send-barrier bookkeeping for the shared host actuator. Queued sends
/// stay FIFO in the claim queue; this counts them and tracks the one
/// inflight send plus every terminal send still awaiting valid
/// incorporation, so no new standalone select issues across any of those
/// phases.
#[derive(Debug, Clone, Default)]
struct SendBarrier {
    queued: usize,
    inflight: Option<Option<String>>,
    terminal_ops: BTreeSet<String>,
    terminal_unbound: usize,
    /// Sends reserved across the pending-core acceptance -> queue
    /// handoff: taken before a send dispatch projects (its coherent
    /// refresh unseals prepared selects), released exactly on the
    /// no-claim semantic paths, converted to `queued` by
    /// [`SelectActuator::send_stored`]. Counts in the effect barrier
    /// so no prepared select marks in the handoff window.
    reserved: usize,
    /// Durable terminal row payload awaiting seal adoption/ack
    /// (first-wins, exact-op ack releases).
    carrier: Option<(String, SendTerminalRow, u64)>,
    /// Sends settled Unknown (no receipt row will ever arrive): held
    /// only until a proof-based fresh-facts acknowledgment, never
    /// awaiting an impossible receipt. Each entry carries the causal
    /// stamp of its settle: a carrier publication begun after the
    /// stamp proves fresh facts; an earlier-begun carrier must not ack.
    unknown_ops: VecDeque<(String, u64)>,
}

impl SendBarrier {
    /// A terminal receipt (bound or unbound) still owes incorporation.
    fn terminal_pending(&self) -> bool {
        !self.terminal_ops.is_empty() || self.terminal_unbound > 0
    }

    /// Effect barrier for new standalone selects (binding v4): ANY
    /// queued, reserved, inflight, terminal-unincorporated, or
    /// unknown-unacked send blocks standalone issuance — including an
    /// already-prepared permit's mark.
    fn blocks_select_effects(&self) -> bool {
        self.reserved > 0
            || self.queued > 0
            || self.inflight.is_some()
            || self.terminal_pending()
            || !self.unknown_ops.is_empty()
    }

    /// An older send still owns the effect lane: the next queued send
    /// may claim only when this is false. (The candidate's own queued
    /// leg never counts against itself.)
    fn older_send_pending(&self) -> bool {
        self.reserved > 0
            || self.inflight.is_some()
            || self.terminal_pending()
            || !self.unknown_ops.is_empty()
    }

    fn note_unknown(&mut self, operation: &str) {
        if self
            .inflight
            .as_ref()
            .is_some_and(|inflight| inflight.as_deref() == Some(operation))
        {
            self.inflight = None;
        }
        if !self.unknown_ops.iter().any(|(op, _)| op == operation) {
            if self.unknown_ops.len() >= 8 {
                self.unknown_ops.pop_front();
            }
            self.unknown_ops
                .push_back((operation.to_owned(), next_causal_stamp()));
        }
    }

    fn note_terminal(&mut self, operation: Option<&str>) {
        if let Some(operation) = operation {
            self.unknown_ops.retain(|(op, _)| op != operation);
        }
        if self
            .inflight
            .as_ref()
            .is_some_and(|inflight| inflight.as_deref() == operation)
        {
            self.inflight = None;
        }
        match operation {
            Some(operation) if !operation.is_empty() => {
                self.terminal_ops.insert(operation.to_owned());
            }
            _ => self.terminal_unbound = self.terminal_unbound.saturating_add(1),
        }
    }
}

/// The actuator state owned by [`crate::runtime_shared::Shared`].
#[derive(Debug, Default)]
pub struct SelectActuator {
    next_permit_id: u64,
    authorized: BTreeMap<String, AuthorizedSelect>,
    active: Option<ActiveSelect>,
    /// Guard-deferred descriptors (parked before their native effect):
    /// outside the claim queue, so the drain scan never sees them and
    /// no publication wakes for them; only the explicit host-edge
    /// resume releases them back to the queue front. Park order is
    /// preserved; one entry per output (latest park replaces).
    parked: VecDeque<ParkedSelect>,
    /// Retained core Views discarded locally cannot restore an old grant.
    discarded_views: BTreeMap<String, String>,
    /// Fences a command that started dispatch before the session boundary
    /// but did not store its admitted claim until after the boundary.
    discard_epoch: u64,
    /// Terminal receipt staged with no matching active slot (defensive:
    /// the issued path always holds the slot, so this only retains a
    /// genuine row whose slot accounting raced a teardown — still owed
    /// to the core, still blocking, still ackable, never dropped).
    orphan_terminal: Option<TerminalReceipt>,
    send: SendBarrier,
    /// Durable creation owner-ingress: one genuine
    /// `(NativeCreationAttempt, CreationWitness)` row staged by the
    /// owner thread, adopted into the session held lane at seal and
    /// released only by exact-row acknowledgment after coherent
    /// incorporation. First-wins: a differing staged row is never
    /// silently overwritten.
    creation_ingress: Option<(NativeCreationAttempt, CreationWitness)>,
}

impl SelectActuator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Seal every outstanding grant (active slot plus all authorized
    /// entries): receipt sealing takes this lease before its build
    /// snapshot, covering prepared-but-not-yet-active permits too.
    /// Each mark checks the lease inside the permit lock, so seal and
    /// mark linearize exactly — no Shared lock spans the build.
    pub(crate) fn seal_outstanding(&mut self) {
        if let Some(active) = &self.active {
            active.permit.try_seal();
        }
        for entry in self.authorized.values() {
            entry.permit.try_seal();
        }
    }

    fn fresh_permit(
        &mut self,
        operation_id: &str,
        output: &OutputId,
        watermark: u64,
        publication: Option<NativePublication>,
    ) -> SelectIssuePermit {
        self.next_permit_id = self.next_permit_id.saturating_add(1);
        SelectIssuePermit::new(
            self.next_permit_id,
            operation_id.to_owned(),
            output.clone(),
            watermark,
            publication,
        )
    }

    /// Project one coherent reply's eligible standalone rows: `latest`
    /// holds at most one `(output, operation, workspace, command_seq)`
    /// per output. Outputs absent from `latest` lose their authorization
    /// (commandless/held/settled revoke, atomic against a concurrent
    /// mark); a surviving same-operation entry keeps its permit identity
    /// and only refreshes pins, so a job already prepared under it is
    /// never revoked by a redundant republication.
    pub(crate) fn project_outputs(
        &mut self,
        latest: &[(OutputId, String, String, Option<u64>)],
        watermark: u64,
        publication: Option<NativePublication>,
    ) {
        let latest_outputs: BTreeSet<&str> = latest
            .iter()
            .map(|(output, _, _, _)| output.0.as_str())
            .collect();
        self.authorized.retain(|output, entry| {
            if latest_outputs.contains(output.as_str()) {
                true
            } else {
                entry.permit.revoke();
                false
            }
        });
        for (output, operation_id, workspace, command_seq) in latest {
            if let Some(discarded) = self.discarded_views.get(&output.0) {
                if discarded == operation_id {
                    continue;
                }
                self.discarded_views.remove(&output.0);
            }
            self.install_authorized(
                output.clone(),
                operation_id.clone(),
                workspace.clone(),
                *command_seq,
                watermark,
                publication,
            );
        }
    }

    /// Install (or refresh) one output's authorization and return its
    /// permit. A still-valid same-operation grant keeps its identity;
    /// anything else atomically revokes the predecessor first.
    pub(crate) fn install_authorized(
        &mut self,
        output: OutputId,
        operation_id: String,
        target_workspace: String,
        command_seq: Option<u64>,
        watermark: u64,
        publication: Option<NativePublication>,
    ) -> SelectIssuePermit {
        let key = output.0.clone();
        if let Some(existing) = self.authorized.get_mut(&key)
            && existing.operation_id == operation_id
            && !existing.permit.is_revoked()
        {
            existing.target_workspace = target_workspace;
            existing.command_seq = command_seq;
            existing.permit.refresh_pin(watermark, publication);
            return existing.permit.clone();
        }
        if let Some(previous) = self.authorized.remove(&key) {
            previous.permit.revoke();
        }
        let permit = self.fresh_permit(&operation_id, &output, watermark, publication);
        self.authorized.insert(
            key,
            AuthorizedSelect {
                operation_id,
                output,
                target_workspace,
                command_seq,
                permit: permit.clone(),
            },
        );
        permit
    }

    /// The authorized entry for an exact `(operation, output)` pair.
    #[must_use]
    pub(crate) fn authorized_for(
        &self,
        operation_id: &str,
        output: &str,
    ) -> Option<&AuthorizedSelect> {
        self.authorized
            .get(output)
            .filter(|entry| entry.operation_id == operation_id)
    }

    /// Whether any grant currently stands for `output` (any operation).
    #[must_use]
    pub(crate) fn output_has_grant(&self, output: &str) -> bool {
        self.authorized.contains_key(output)
    }

    /// Whether `operation` is still the latest authorized grant for
    /// `output` with an unrevoked permit. The completion-side focus gate
    /// reads this: an issued permit's `authorized()` stays true after
    /// issue, so only the actuator can prove the completion is not
    /// obsolete.
    #[must_use]
    pub(crate) fn is_latest(&self, operation_id: &str, output: &OutputId) -> bool {
        self.authorized_for(operation_id, &output.0)
            .is_some_and(|entry| !entry.permit.is_revoked())
    }

    /// Whether the single issued slot is occupied (prepared, issued, or
    /// terminal-unincorporated), or an orphan receipt still owes the
    /// core.
    #[must_use]
    pub(crate) fn slot_busy(&self) -> bool {
        self.active.is_some() || self.orphan_terminal.is_some()
    }

    /// Hand out the permit for one claimed select: the exact authorized
    /// latest grant for its output, only with the send barrier clear and
    /// the single slot free (or already holding this prepared grant).
    /// Sends and unbound/superseded claims get `None`, never a guess.
    pub(crate) fn issue_permit_for(
        &mut self,
        claim: &crate::runtime_types::ClaimedSelect,
    ) -> Option<SelectIssuePermit> {
        if matches!(
            claim.action,
            crate::runtime_types::InputSemanticAction::WorkspaceSend { .. }
        ) {
            return None;
        }
        let operation_id = claim.operation_id.as_deref()?;
        let entry = match claim.select_target_output.as_deref() {
            Some(output) => self.authorized_for(operation_id, output)?,
            None => self
                .authorized
                .values()
                .find(|entry| entry.operation_id == operation_id)?,
        };
        if entry.permit.is_revoked() || entry.permit.was_issued() {
            return None;
        }
        if self.send.blocks_select_effects() {
            return None;
        }
        let permit = entry.permit.clone();
        let output = entry.output.clone();
        match &self.active {
            None => {
                if self.orphan_terminal.is_some() {
                    return None;
                }
                self.active = Some(ActiveSelect {
                    operation_id: operation_id.to_owned(),
                    output,
                    permit: permit.clone(),
                    terminal: None,
                });
                Some(permit)
            }
            Some(active)
                if active.operation_id == operation_id
                    && active.output == entry.output
                    && active.permit.id() == permit.id()
                    && active.terminal.is_none()
                    && !active.permit.was_issued() =>
            {
                Some(permit)
            }
            _ => None,
        }
    }

    /// Whether the claim's latest grant can act NOW: authorized, lease
    /// free, and pins still current (watermark equal; captured
    /// publication exactly the current one). Sealed or pin-stale grants
    /// skip the claim scan (retained awaiting the next coherent
    /// projection) so drain/requeue cycles can never spin.
    #[must_use]
    pub(crate) fn claim_grant_actionable(
        &self,
        claim: &crate::runtime_types::ClaimedSelect,
        watermark: u64,
        publication: Option<NativePublication>,
    ) -> bool {
        let Some(operation_id) = claim.operation_id.as_deref() else {
            return false;
        };
        let entry = match claim.select_target_output.as_deref() {
            Some(output) => self.authorized_for(operation_id, output),
            None => self
                .authorized
                .values()
                .find(|entry| entry.operation_id == operation_id),
        };
        let Some(entry) = entry else {
            return false;
        };
        let permit = &entry.permit;
        !permit.is_revoked()
            && !permit.was_issued()
            && !permit.is_sealed()
            && permit.watermark() == watermark
            && match permit.publication() {
                Some(pin) => publication == Some(pin),
                None => true,
            }
    }

    /// Whether a queued claim is the currently authorized latest grant
    /// for its output (exact row routing: the claim's bound output, or
    /// its operation when planless, must name the authorized entry).
    #[must_use]
    pub(crate) fn claim_is_authorized(&self, claim: &crate::runtime_types::ClaimedSelect) -> bool {
        let Some(operation_id) = claim.operation_id.as_deref() else {
            return false;
        };
        match claim.select_target_output.as_deref() {
            Some(output) => self
                .authorized_for(operation_id, output)
                .is_some_and(|entry| !entry.permit.is_revoked() && !entry.permit.was_issued()),
            None => self
                .authorized
                .values()
                .any(|entry| entry.operation_id == operation_id),
        }
    }

    /// Stage the exact terminal receipt of an issued select (the drain
    /// owner's genuine completion row, taken with its causal acquisition
    /// stamp here). First staging wins; a duplicate never overwrites the
    /// genuine row. A receipt with no matching active slot is retained
    /// as the orphan so it is owed, blocking, and ackable — never
    /// silently dropped.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn stage_terminal_view_receipt(&mut self, attempt: ViewAttempt) {
        let acquired = next_causal_stamp();
        let receipt = TerminalReceipt { attempt, acquired };
        match &mut self.active {
            Some(active)
                if active.operation_id == receipt.attempt.operation_id
                    && active.output == receipt.attempt.target_output =>
            {
                if active.terminal.is_none() {
                    active.terminal = Some(receipt);
                }
            }
            _ => {
                if self.orphan_terminal.is_none() {
                    self.orphan_terminal = Some(receipt);
                }
            }
        }
    }

    /// The staged terminal receipt row still owed to the core, if any.
    #[must_use]
    pub fn terminal_view_receipt(&self) -> Option<&ViewAttempt> {
        match &self.active {
            Some(active) => active
                .terminal
                .as_ref()
                .map(|receipt| &receipt.attempt)
                .or_else(|| self.orphan_terminal.as_ref().map(|r| &r.attempt)),
            None => self.orphan_terminal.as_ref().map(|r| &r.attempt),
        }
    }

    /// The output whose selector must currently publish unknown, if any.
    ///
    /// Known exactly when the issued output's terminal receipt is both
    /// staged and *carried* by this build (`carrying` is that exact row)
    /// and the dispatch publication was begun after the receipt's causal
    /// acquisition stamp — a read that began earlier can only be a late
    /// delivery of a pre-effect snapshot, however fresh its delivery.
    /// Prepared-but-never-issued slots mask nothing; issued slots mask
    /// until that covering publication carries the receipt.
    #[must_use]
    pub fn masked_select_output(
        &self,
        publication: Option<NativePublication>,
        carrying: Option<&ViewAttempt>,
    ) -> Option<&OutputId> {
        if let Some(active) = &self.active {
            if active.terminal.is_none() && !active.permit.was_issued() {
                return None;
            }
            let covered = active.terminal.as_ref().is_some_and(|receipt| {
                carrying == Some(&receipt.attempt)
                    && publication.is_some_and(|pin| pin.begun > receipt.acquired)
            });
            return if covered { None } else { Some(&active.output) };
        }
        let receipt = self.orphan_terminal.as_ref()?;
        let covered = carrying == Some(&receipt.attempt)
            && publication.is_some_and(|pin| pin.begun > receipt.acquired);
        if covered {
            None
        } else {
            Some(&receipt.attempt.target_output)
        }
    }

    /// Valid incorporation of the exact terminal receipt proven by the
    /// receipt owner: release the slot (and the matching authorization
    /// entry, which the next projection rebuilds only if core still
    /// retains the View non-held). A differing row acks nothing.
    pub fn acknowledge_select(&mut self, attempt: &ViewAttempt) {
        let active_matches = self.active.as_ref().is_some_and(|active| {
            active.operation_id == attempt.operation_id
                && active.output == attempt.target_output
                && active
                    .terminal
                    .as_ref()
                    .is_some_and(|receipt| &receipt.attempt == attempt)
        });
        if active_matches {
            self.active = None;
        }
        let orphan_matches = self
            .orphan_terminal
            .as_ref()
            .is_some_and(|receipt| &receipt.attempt == attempt);
        if orphan_matches {
            self.orphan_terminal = None;
        }
        if active_matches
            && self
                .authorized_for(&attempt.operation_id, &attempt.target_output.0)
                .is_some()
        {
            self.authorized.remove(&attempt.target_output.0);
        }
    }

    /// Valid incorporation of one send's terminal receipt: clears its
    /// barrier leg (and the inflight leg when the ack matches it). The
    /// empty operation acks one unbound terminal.
    pub fn acknowledge_send(&mut self, operation: &str) {
        if operation.is_empty() {
            self.send.terminal_unbound = self.send.terminal_unbound.saturating_sub(1);
            if self.send.inflight.as_ref().is_some_and(|op| op.is_none()) {
                self.send.inflight = None;
            }
            return;
        }
        self.send.terminal_ops.remove(operation);
        if self
            .send
            .carrier
            .as_ref()
            .is_some_and(|(op, _, _)| op == operation)
        {
            self.send.carrier = None;
        }
        self.send.unknown_ops.retain(|(op, _)| op != operation);
        if self
            .send
            .inflight
            .as_ref()
            .is_some_and(|op| op.as_deref() == Some(operation))
        {
            self.send.inflight = None;
        }
    }

    /// Abandon one prepared slot without any attempt row: the permit was
    /// superseded/canceled or proved exact-current without issuing, so
    /// the completion stages nothing. Revokes the grant, frees the slot,
    /// and drops the matching authorization entry. Returns whether this
    /// permit held the prepared slot. An issued permit is never
    /// abandonable (its receipt path owns it).
    /// Stage one owner creation receipt durably. Returns true when the
    /// slot was empty and the row stored; false when a row already
    /// stands (same attempt keeps its first witness, a differing
    /// attempt never overwrites) — the genuine row already in the slot
    /// remains the one owed to the core.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn stage_creation_receipt(
        &mut self,
        attempt: NativeCreationAttempt,
        witness: CreationWitness,
    ) -> bool {
        if self.creation_ingress.is_some() {
            return false;
        }
        self.creation_ingress = Some((attempt, witness));
        true
    }

    /// The staged creation row awaiting adoption/acknowledgment, if any.
    #[must_use]
    pub(crate) fn creation_receipt(&self) -> Option<&(NativeCreationAttempt, CreationWitness)> {
        self.creation_ingress.as_ref()
    }

    /// Release the creation slot on exact-row match (post-incorporation
    /// acknowledgment); a differing row is untouched.
    pub(crate) fn acknowledge_creation(&mut self, attempt: &NativeCreationAttempt) -> bool {
        let matches = self
            .creation_ingress
            .as_ref()
            .is_some_and(|(staged, _)| staged == attempt);
        if matches {
            self.creation_ingress = None;
        }
        matches
    }

    /// Release a prepared slot for temporary deferral WITHOUT revoking
    /// the grant: the still-latest entry stays (sealed, so no mark can
    /// win) until the next coherent projection refreshes its pins. The
    /// freed slot lets the barrier send claim ahead; the tile requeues
    /// the descriptor, which rebinds only from that next truthful
    /// projection. Returns false when the grant is no longer the latest
    /// for its output (the abandon path owns that case instead).
    pub(crate) fn release_prepared_permit_sealed(&mut self, permit: &SelectIssuePermit) -> bool {
        if permit.was_issued() || permit.is_revoked() {
            return false;
        }
        let output = permit.output();
        let still_latest = self
            .authorized
            .get(&output.0)
            .is_some_and(|entry| entry.permit.id() == permit.id());
        if !still_latest {
            return false;
        }
        permit.try_seal();
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.permit.id() == permit.id() && active.terminal.is_none())
        {
            self.active = None;
        }
        true
    }

    /// True when any reserved/queued/inflight/terminal/unknown send
    /// barriers any new standalone select effect (the mark fence, the
    /// claim scan, and permit issuance share this predicate).
    #[must_use]
    pub(crate) fn send_blocks_selects(&self) -> bool {
        self.send.blocks_select_effects()
    }

    /// True when the next queued send may not claim: an active select
    /// (prepared, issued, or terminal-unreconciled) or an older send
    /// (inflight, terminal-unincorporated, unknown-unacked) owns the
    /// shared FIFO effect lane ahead of it.
    #[must_use]
    pub(crate) fn send_claim_blocked(&self) -> bool {
        self.active.is_some() || self.orphan_terminal.is_some() || self.send.older_send_pending()
    }

    /// True while an issued select (never a merely prepared grant) or
    /// its unincorporated terminal receipt holds the shared selector:
    /// the tile keeps the last coherent pager paint and disarms stale
    /// input for exactly this span.
    #[must_use]
    pub(crate) fn select_pager_held(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.permit.was_issued())
            || self.orphan_terminal.is_some()
    }

    /// True when reconciliation is owed through a fresh publication:
    /// an issued select terminal staged (active or orphan) awaiting
    /// adoption/ack, a staged creation row awaiting adoption/ack, or a
    /// send barrier (terminal receipt or unknown proof) awaiting
    /// incorporation.
    #[must_use]
    pub(crate) fn has_reconciliation_pending(&self) -> bool {
        let issued_terminal = self
            .active
            .as_ref()
            .is_some_and(|active| active.permit.was_issued() && active.terminal.is_some())
            || self.orphan_terminal.is_some();
        issued_terminal
            || self.creation_ingress.is_some()
            || self.send.terminal_pending()
            || !self.send.unknown_ops.is_empty()
    }

    /// Retire an issued permit whose native side proved the exact
    /// current state (no-call completion): clear the prepared slot and
    /// drop the authorization entry *without* revoking the issued
    /// permit and *without* requeueing — a fresh read settles the core,
    /// and if current later differs reconciliation rebinds through a
    /// new claim/grant. Distinct from abandon (unissued fence refusal,
    /// retryable via requeued descriptor).
    pub(crate) fn retire_permit_no_call(&mut self, permit: &SelectIssuePermit) -> bool {
        let mut cleared = false;
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.permit.id() == permit.id())
        {
            self.active = None;
            cleared = true;
        }
        let output = permit.output();
        if self
            .authorized
            .get(&output.0)
            .is_some_and(|entry| entry.permit.id() == permit.id())
        {
            self.authorized.remove(&output.0);
            cleared = true;
        }
        cleared
    }

    pub(crate) fn abandon_permit(&mut self, permit: &SelectIssuePermit) -> bool {
        if permit.was_issued() {
            return false;
        }
        let mut cleared = false;
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.permit.id() == permit.id() && active.terminal.is_none())
        {
            self.active = None;
            cleared = true;
        }
        permit.revoke();
        let output = permit.output();
        if self
            .authorized
            .get(&output.0)
            .is_some_and(|entry| entry.permit.id() == permit.id())
        {
            self.authorized.remove(&output.0);
            cleared = true;
        }
        cleared
    }

    /// Park one claimed select descriptor whose native effect never
    /// ran (guard block: Secure Input / unreadable topology, or an
    /// owner preflight failure before the selector effect): frees the
    /// prepared slot with no receipt, no wake, and no grant revocation
    /// beyond the creation-only case below. The descriptor leaves the
    /// claim queue's reach until the explicit resume; a same-op
    /// republication only refreshes it (see `refresh_select_claims`).
    ///
    /// Acceptance is structural, never stored grant knowledge: the
    /// permit must be the exact active slot's permit for the claim's
    /// operation, with no terminal receipt staged. An unissued permit
    /// parks when no different grant stands for its output — a
    /// projection that revoked it under a held View (entry gone, slot
    /// retained) still parks, and the next refresh rebinds or prunes
    /// the descriptor; a superseding grant for the output refuses. A
    /// lock discard removes the unissued active slot (and every
    /// authorization entry), so a completion landing after discard
    /// finds no matching slot/entry and cannot repark. An issued
    /// permit parks only as a creation-only completion (the caller
    /// promises no selector effect ran; a staged terminal receipt
    /// refuses): its authorization entry must still name this exact
    /// permit, and parking drops that entry so the spent grant can
    /// never authorize again — a fresh coherent projection mints a
    /// new permit if the View still stands. The creation receipt
    /// ingress is independent and untouched either way.
    pub(crate) fn park_claim(
        &mut self,
        mut claim: crate::runtime_types::ClaimedSelect,
        permit: &SelectIssuePermit,
    ) -> bool {
        if matches!(
            claim.action,
            crate::runtime_types::InputSemanticAction::WorkspaceSend { .. }
        ) {
            return false;
        }
        let Some(operation_id) = claim.operation_id.as_deref() else {
            return false;
        };
        if operation_id.is_empty() {
            return false;
        }
        let Some(active) = &self.active else {
            return false;
        };
        if active.permit.id() != permit.id()
            || active.operation_id != operation_id
            || active.terminal.is_some()
        {
            return false;
        }
        let output = active.output.clone();
        if permit.was_issued() {
            let still_current = self
                .authorized
                .get(&output.0)
                .is_some_and(|entry| entry.permit.id() == permit.id());
            if !still_current {
                return false;
            }
            self.authorized.remove(&output.0);
        } else {
            let superseded = self
                .authorized
                .get(&output.0)
                .is_some_and(|entry| entry.permit.id() != permit.id());
            if superseded {
                return false;
            }
        }
        self.active = None;
        self.parked.retain(|parked| {
            parked.output != output && parked.claim.operation_id.as_deref() != Some(operation_id)
        });
        claim.select_guarded_since.get_or_insert_with(Instant::now);
        self.parked.push_back(ParkedSelect {
            output,
            permit_id: permit.id(),
            claim,
        });
        true
    }

    /// Whether `permit_id` currently fences marks as parked.
    #[must_use]
    pub(crate) fn is_parked_permit(&self, permit_id: u64) -> bool {
        self.parked
            .iter()
            .any(|parked| parked.permit_id == permit_id)
    }

    #[must_use]
    pub(crate) fn has_parked(&self) -> bool {
        !self.parked.is_empty()
    }

    /// Retain parked descriptors in place (coherent-refresh
    /// binding/pruning): `keep` sees each descriptor mutably and
    /// returning false drops it. No drain/rebuild per reply.
    pub(crate) fn retain_parked_claims(
        &mut self,
        mut keep: impl FnMut(&mut crate::runtime_types::ClaimedSelect) -> bool,
    ) {
        self.parked.retain_mut(|parked| keep(&mut parked.claim));
    }

    /// Take every parked descriptor out (host-edge resume only; the
    /// per-reply refresh retains in place above).
    pub(crate) fn take_parked(&mut self) -> VecDeque<ParkedSelect> {
        std::mem::take(&mut self.parked)
    }

    pub(crate) fn discard_epoch(&self) -> u64 {
        self.discard_epoch
    }

    /// Whether any discarded view fence names this operation.
    pub(crate) fn operation_is_discarded(&self, operation: &str) -> bool {
        self.discarded_views.values().any(|op| op == operation)
    }

    pub(crate) fn claim_is_discarded(&self, claim: &crate::runtime_types::ClaimedSelect) -> bool {
        let Some(operation) = claim.operation_id.as_deref() else {
            return false;
        };
        if let Some(output) = claim.select_target_output.as_deref() {
            self.discarded_views
                .get(output)
                .is_some_and(|op| op == operation)
        } else {
            self.discarded_views.values().any(|op| op == operation)
        }
    }

    /// Fence a discarded standalone claim and revoke its exact grant.
    /// Never disturb a different grant on the same output.
    pub(crate) fn discard_claim(&mut self, mut claim: crate::runtime_types::ClaimedSelect) {
        let Some(operation) = claim.operation_id.take() else {
            return;
        };
        let output = claim.select_target_output.take().or_else(|| {
            self.authorized
                .values()
                .find(|entry| entry.operation_id == operation)
                .map(|entry| entry.output.0.clone())
        });
        if let Some(output) = output {
            self.discard_view(output, operation);
        }
    }

    fn discard_view(&mut self, output: String, operation: String) {
        if let Some(entry) = self.authorized.get(&output) {
            if entry.operation_id != operation {
                return;
            }
            entry.permit.revoke();
            self.authorized.remove(&output);
            self.discarded_views.insert(output, operation);
        } else {
            // A stale descriptor cannot replace the output's discarded grant.
            self.discarded_views.entry(output).or_insert(operation);
        }
    }

    /// Fence every parked/authorized View and revoke prepared permits.
    /// An issued slot and its terminal-receipt obligation are untouched.
    pub(crate) fn discard_pending_authority(&mut self) -> bool {
        self.discard_epoch += 1;
        let mut discarded = self.has_parked() || !self.authorized.is_empty();
        for parked in self.take_parked() {
            if let Some(operation) = parked.claim.operation_id {
                self.discard_view(parked.output.0, operation);
            }
        }
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.terminal.is_none() && !active.permit.was_issued())
            && let Some(active) = self.active.take()
        {
            active.permit.revoke();
            self.discard_view(active.output.0, active.operation_id);
            discarded = true;
        }
        for (output, entry) in std::mem::take(&mut self.authorized) {
            entry.permit.revoke();
            self.discarded_views.insert(output, entry.operation_id);
        }
        discarded
    }

    /// A legacy unissued-refusal report for `operation` frees its
    /// prepared slot (the genuine refusal row carries the settlement;
    /// the authorization entry stays for the next projection to grade).
    /// Issued slots are untouched (their receipt owns the slot).
    pub(crate) fn note_unissued_select_report(&mut self, operation_id: &str) {
        if self.active.as_ref().is_some_and(|active| {
            active.operation_id == operation_id
                && active.terminal.is_none()
                && !active.permit.was_issued()
        }) {
            self.active = None;
        }
    }

    /// Queue-side send transitions (see [`SendBarrier`]).
    /// Reserve the effect lane for one send entering core dispatch
    /// (before its coherent projection can unseal prepared selects).
    pub(crate) fn send_reserve(&mut self) {
        self.send.reserved = self.send.reserved.saturating_add(1);
    }

    /// Release one reservation on a no-claim path (semantic/no-op
    /// dispatch stored nothing).
    pub(crate) fn send_release_reservation(&mut self) {
        self.send.reserved = self.send.reserved.saturating_sub(1);
    }

    pub(crate) fn send_stored(&mut self) {
        // A dispatch-reserved send converts its reservation into the
        // queued leg; an unreserved store (tests, direct paths) simply
        // joins the queue count.
        self.send.reserved = self.send.reserved.saturating_sub(1);
        self.send.queued = self.send.queued.saturating_add(1);
    }

    pub(crate) fn send_claimed(&mut self, operation: Option<String>) {
        self.send.queued = self.send.queued.saturating_sub(1);
        self.send.inflight = Some(operation);
    }

    pub(crate) fn send_discarded(&mut self, operations: &[Option<String>]) {
        // Dropped queued sends never execute and owe no receipt: leave
        // the barrier entirely (fresh observation settles the facts),
        // never strand a terminal leg awaiting an impossible ack.
        self.send.queued = self.send.queued.saturating_sub(operations.len());
        for operation in operations {
            if self
                .send
                .inflight
                .as_ref()
                .is_some_and(|inflight| inflight == operation)
            {
                self.send.inflight = None;
            }
        }
    }

    /// Settle one send Unknown (no carrier row exists): barrier held
    /// by proof-based fresh-facts acknowledgment only.
    pub(crate) fn send_unknown(&mut self, operation: &str) {
        self.send.note_unknown(operation);
    }

    /// Release every unknown send proven settled by fresh facts: a
    /// carrier publication begun strictly after the settle stamp
    /// causally postdates the unknown outcome, so its incorporated
    /// facts may ack. `None` (or an earlier/equal-begun publication)
    /// releases nothing. Returns true when anything released.
    #[must_use]
    pub(crate) fn acknowledge_unknown_sends_proven_by(
        &mut self,
        publication: Option<NativePublication>,
    ) -> bool {
        let Some(publication) = publication else {
            return false;
        };
        let before = self.send.unknown_ops.len();
        self.send
            .unknown_ops
            .retain(|(_, stamp)| publication.begun <= *stamp);
        self.send.unknown_ops.len() != before
    }

    pub(crate) fn send_terminal(&mut self, operation: Option<&str>, row: Option<SendTerminalRow>) {
        self.send.note_terminal(operation);
        // Retain the exact payload durably (first-wins): the data-lane
        // job is only a nudge from here; seal adoption + ack own it.
        if let (Some(operation), Some(row)) = (operation, row)
            && !operation.is_empty()
            && self.send.carrier.is_none()
        {
            self.send.carrier = Some((operation.to_owned(), row, next_causal_stamp()));
        }
    }

    /// The retained send terminal row awaiting adoption/ack, if any.
    #[must_use]
    pub(crate) fn send_terminal_receipt(&self) -> Option<(&str, &SendTerminalRow)> {
        self.send
            .carrier
            .as_ref()
            .map(|(operation, row, _)| (operation.as_str(), row))
    }

    /// A new capture, not late delivery of a pre-terminal capture, may
    /// reconcile the send before another standalone switch starts.
    pub(crate) fn send_receipt_covered(
        &self,
        operation_id: &str,
        publication: Option<NativePublication>,
    ) -> bool {
        self.send
            .carrier
            .as_ref()
            .is_some_and(|(operation, _, acquired)| {
                operation == operation_id && publication.is_some_and(|pin| pin.begun > *acquired)
            })
    }

    /// Test seed: install an authorization directly (no reply, no
    /// barrier). Tests asserting consumer outcomes seed grants exactly
    /// where production projection would.
    #[cfg(test)]
    pub(crate) fn authorize_for_test(&mut self, output: &str, operation_id: &str) {
        self.install_authorized(
            OutputId(output.to_owned()),
            operation_id.to_owned(),
            String::new(),
            None,
            0,
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime_types::InputSemanticAction;

    fn attempt(operation: &str, output: &str) -> ViewAttempt {
        ViewAttempt {
            operation_id: operation.to_owned(),
            target_output: OutputId(output.to_owned()),
            target_workspace: "ws-2".to_owned(),
            disposition: tiler_core::world_report::FrameSetter::Accepted,
            pre: None,
            post: None,
            baseline: None,
            attempt_ms: 0,
            post_member: None,
        }
    }

    fn claim(operation: &str, output: &str) -> crate::runtime_types::ClaimedSelect {
        let mut claim =
            crate::runtime_types::ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect {
                index: 2,
            });
        claim.operation_id = Some(operation.to_owned());
        claim.select_target_output = Some(output.to_owned());
        claim
    }

    #[test]
    fn mark_and_revoke_linearize_exactly_once() {
        let mut actuator = SelectActuator::new();
        let permit = actuator.install_authorized(
            OutputId("out-a".to_owned()),
            "op-1".to_owned(),
            "ws-2".to_owned(),
            Some(1),
            7,
            None,
        );
        assert!(permit.authorized());
        assert!(!permit.was_issued());
        assert_eq!(permit.issue_stamp_us(), 0);
        // Revocation before issue wins forever, through every clone.
        let revoked_clone = permit.clone();
        permit.revoke();
        assert!(!revoked_clone.authorized());
        assert!(!revoked_clone.mark_issued());
        assert!(!revoked_clone.was_issued());

        // A fresh grant issues idempotently; later revocation is a no-op
        // on the spent grant.
        let permit = actuator.install_authorized(
            OutputId("out-a".to_owned()),
            "op-2".to_owned(),
            "ws-2".to_owned(),
            Some(2),
            7,
            None,
        );
        assert!(permit.mark_issued());
        assert!(permit.was_issued());
        // The stamp is the trace clock's µs reading (0 while the trace is
        // disabled, per `mc_presentation_trace` convention); issuance
        // proof is `was_issued`, taken in the same acquisition.
        assert!(permit.mark_issued(), "same issued job idempotent");
        permit.revoke();
        assert!(permit.authorized(), "issued grant stays authorized");
        assert!(permit.mark_issued());
    }

    #[test]
    fn fenced_mark_rechecks_current_pins_atomically() {
        let mut actuator = SelectActuator::new();
        let pin = NativePublication::begun_at(5);
        let permit = actuator.install_authorized(
            OutputId("out-a".to_owned()),
            "op-1".to_owned(),
            "ws-2".to_owned(),
            Some(1),
            9,
            Some(pin),
        );
        assert!(
            !permit.mark_issued_if_current(8, Some(pin)),
            "stale watermark"
        );
        assert!(
            !permit.mark_issued_if_current(9, None),
            "missing publication fences"
        );
        assert!(
            !permit.mark_issued_if_current(9, Some(NativePublication::begun_at(6))),
            "changed publication identity fences until incorporated"
        );
        assert!(
            permit.mark_issued_if_current(9, Some(pin)),
            "exact current pins pass"
        );
        assert!(permit.was_issued());
    }

    #[test]
    fn seal_lease_blocks_mark_until_projection_reauthorizes() {
        let mut actuator = SelectActuator::new();
        let permit = actuator.install_authorized(
            OutputId("out-a".to_owned()),
            "op-1".to_owned(),
            "ws-2".to_owned(),
            Some(1),
            3,
            None,
        );
        actuator.seal_outstanding();
        assert!(permit.is_sealed());
        assert!(!permit.mark_issued(), "sealed grant cannot mark");
        assert!(!permit.was_issued());
        assert_eq!(permit.try_seal(), SealOutcome::Sealed, "idempotent");
        // Coherent reprojection of the same operation reauthorizes.
        actuator.project_outputs(
            &[(
                OutputId("out-a".to_owned()),
                "op-1".to_owned(),
                "ws-2".to_owned(),
                Some(1),
            )],
            4,
            None,
        );
        assert!(!permit.is_sealed());
        assert!(permit.mark_issued(), "reauthorized grant marks");
        assert_eq!(permit.try_seal(), SealOutcome::AlreadyIssued);
    }

    #[test]
    fn unknown_send_blocks_until_proof_ack_and_creation_slot_first_wins() {
        let mut actuator = SelectActuator::new();
        actuator.send_unknown("send-1");
        assert!(actuator.send_blocks_selects());
        assert!(actuator.send_claim_blocked());
        assert!(actuator.has_reconciliation_pending());
        actuator.acknowledge_send("send-1");
        assert!(!actuator.send_blocks_selects());
        assert!(!actuator.has_reconciliation_pending());

        let attempt = NativeCreationAttempt {
            operation_id: "op-1".to_owned(),
            logical_workspace: "ws-2".to_owned(),
            target_output: OutputId("out-a".to_owned()),
            setter: tiler_core::world_report::FrameSetter::Accepted,
            order_before: vec!["space-1".to_owned()],
            order_after: vec!["space-1".to_owned(), "space-2".to_owned()],
            created_native: Some("space-2".to_owned()),
            attempt_ms: 1,
        };
        let witness = CreationWitness {
            acquired: 7,
            supplied: None,
        };
        assert!(actuator.stage_creation_receipt(attempt.clone(), witness));
        assert!(actuator.has_reconciliation_pending());
        let mut differing = attempt.clone();
        differing.operation_id = "op-2".to_owned();
        assert!(
            !actuator.stage_creation_receipt(differing.clone(), witness),
            "differing row never overwrites the staged genuine row"
        );
        assert_eq!(
            actuator.creation_receipt().map(|(row, _)| row),
            Some(&attempt)
        );
        assert!(!actuator.acknowledge_creation(&differing));
        assert!(actuator.acknowledge_creation(&attempt));
        assert!(actuator.creation_receipt().is_none());
        assert!(!actuator.has_reconciliation_pending());
    }

    #[test]
    fn projection_revokes_absent_and_held_outputs_independently() {
        let mut actuator = SelectActuator::new();
        let a = actuator.install_authorized(
            OutputId("out-a".to_owned()),
            "op-a".to_owned(),
            "ws-2".to_owned(),
            Some(1),
            1,
            None,
        );
        let b = actuator.install_authorized(
            OutputId("out-b".to_owned()),
            "op-b".to_owned(),
            "ws-3".to_owned(),
            Some(2),
            1,
            None,
        );
        // A commandless reply for out-a only (out-b absent entirely):
        // both lose authority, each by its own output's absence.
        actuator.project_outputs(&[], 2, None);
        assert!(!a.authorized() && !a.mark_issued());
        assert!(!b.authorized() && !b.mark_issued());
        assert!(actuator.authorized_for("op-a", "out-a").is_none());
        assert!(actuator.authorized_for("op-b", "out-b").is_none());

        // Reprojection of the surviving same operation keeps permit
        // identity (no spurious revocation of a prepared grant).
        let permit = actuator.install_authorized(
            OutputId("out-a".to_owned()),
            "op-a".to_owned(),
            "ws-2".to_owned(),
            Some(1),
            3,
            None,
        );
        actuator.project_outputs(
            &[(
                OutputId("out-a".to_owned()),
                "op-a".to_owned(),
                "ws-2".to_owned(),
                Some(1),
            )],
            4,
            None,
        );
        assert!(permit.authorized(), "same-op reprojection keeps the grant");
        assert_eq!(permit.watermark(), 4, "pins refresh on reprojection");
        assert!(actuator.is_latest("op-a", &OutputId("out-a".to_owned())));
        assert!(!actuator.is_latest("op-a", &OutputId("out-b".to_owned())));
    }

    #[test]
    fn send_barrier_blocks_issue_until_terminal_ack() {
        let mut actuator = SelectActuator::new();
        actuator.authorize_for_test("out-a", "op-1");
        let select_claim = claim("op-1", "out-a");
        assert!(
            actuator.issue_permit_for(&select_claim).is_some(),
            "clear barrier issues"
        );
        // Free the prepared slot so barrier phases are observable alone.
        let permit = actuator.issue_permit_for(&select_claim).expect("same slot");
        assert!(actuator.abandon_permit(&permit));
        actuator.authorize_for_test("out-a", "op-1");

        actuator.send_stored();
        assert!(
            actuator.issue_permit_for(&select_claim).is_none(),
            "binding v4: any queued send barriers permits"
        );
        actuator.send_claimed(Some("send-1".to_owned()));
        assert!(
            actuator.issue_permit_for(&select_claim).is_none(),
            "inflight send barriers"
        );
        actuator.send_terminal(
            Some("send-1"),
            Some(SendTerminalRow::Member {
                setter: tiler_core::world_report::FrameSetter::Accepted,
                pre_sid: Some(1),
                post_sid: Some(2),
                follow: None,
            }),
        );
        assert_eq!(
            actuator.send_terminal_receipt(),
            Some((
                "send-1",
                &SendTerminalRow::Member {
                    setter: tiler_core::world_report::FrameSetter::Accepted,
                    pre_sid: Some(1),
                    post_sid: Some(2),
                    follow: None,
                }
            )),
            "terminal payload retained durably before any inbox nudge"
        );
        assert!(
            actuator.issue_permit_for(&select_claim).is_none(),
            "terminal-unincorporated send barriers"
        );
        actuator.acknowledge_send("send-other");
        assert!(
            actuator.issue_permit_for(&select_claim).is_none(),
            "foreign ack clears nothing"
        );
        actuator.acknowledge_send("send-1");
        assert!(
            actuator.send_terminal_receipt().is_none(),
            "exact ack releases the carrier"
        );
        assert!(
            actuator.issue_permit_for(&select_claim).is_some(),
            "exact ack releases the barrier"
        );
    }

    #[test]
    fn single_slot_terminal_receipt_masks_until_covering_publication_carries() {
        let mut actuator = SelectActuator::new();
        actuator.authorize_for_test("out-a", "op-1");
        actuator.authorize_for_test("out-b", "op-2");
        let permit = actuator
            .issue_permit_for(&claim("op-1", "out-a"))
            .expect("first issue");
        assert!(
            actuator.issue_permit_for(&claim("op-2", "out-b")).is_none(),
            "single actuator: second output waits for the slot"
        );
        assert!(
            actuator.masked_select_output(None, None).is_none(),
            "prepared"
        );
        assert!(permit.mark_issued());
        assert_eq!(
            actuator.masked_select_output(None, None),
            Some(&OutputId("out-a".to_owned())),
            "issued masks its exact output"
        );
        let row = attempt("op-1", "out-a");
        actuator.stage_terminal_view_receipt(row.clone());
        assert_eq!(actuator.terminal_view_receipt(), Some(&row));
        // Carried but begun before the receipt's acquisition: still masked.
        assert_eq!(
            actuator.masked_select_output(Some(NativePublication::begun_at(0)), Some(&row)),
            Some(&OutputId("out-a".to_owned()))
        );
        // Not carried (a different row rides this build): still masked.
        assert_eq!(
            actuator.masked_select_output(
                Some(NativePublication::begun_at(u64::MAX)),
                Some(&attempt("op-x", "out-a")),
            ),
            Some(&OutputId("out-a".to_owned()))
        );
        // Carried + begun after acquisition: exactly this output unmasks.
        assert!(
            actuator
                .masked_select_output(Some(NativePublication::begun_at(u64::MAX)), Some(&row))
                .is_none()
        );
        // Terminal slot still blocks new issue until ack.
        assert!(actuator.issue_permit_for(&claim("op-2", "out-b")).is_none());
        actuator.acknowledge_select(&row);
        assert!(actuator.terminal_view_receipt().is_none());
        assert!(actuator.masked_select_output(None, None).is_none());
        assert!(
            actuator.issue_permit_for(&claim("op-2", "out-b")).is_some(),
            "ack frees the slot for the surviving sibling grant"
        );
    }

    #[test]
    fn abandon_clears_prepared_slot_with_zero_attempts() {
        let mut actuator = SelectActuator::new();
        actuator.authorize_for_test("out-a", "op-1");
        let permit = actuator
            .issue_permit_for(&claim("op-1", "out-a"))
            .expect("issued grant");
        assert!(actuator.abandon_permit(&permit));
        assert!(!permit.authorized(), "abandoned grant revoked");
        assert!(!permit.mark_issued(), "abandoned grant can never issue");
        assert!(!permit.was_issued());
        assert!(
            actuator.authorized_for("op-1", "out-a").is_none(),
            "authorization entry dropped with the abandon"
        );
        // A *different* prepared grant abandons only its own slot.
        actuator.authorize_for_test("out-a", "op-2");
        let permit2 = actuator
            .issue_permit_for(&claim("op-2", "out-a"))
            .expect("second grant");
        let foreign = SelectIssuePermit::new(
            999,
            "op-2".to_owned(),
            OutputId("out-a".to_owned()),
            0,
            None,
        );
        assert!(
            !actuator.abandon_permit(&foreign),
            "foreign permit clears nothing"
        );
        assert!(permit2.authorized());
        assert!(actuator.abandon_permit(&permit2));
    }

    #[test]
    fn park_unissued_survives_held_revocation_and_refuses_repark() {
        // Held race: a coherent held reply revokes the prepared grant
        // (entry gone) but retains the active slot. The owner's
        // preflight-failed completion still parks the descriptor —
        // no duplicate grant knowledge is stored; the next refresh
        // rebinds or prunes it. A second park finds no active slot.
        let mut actuator = SelectActuator::new();
        actuator.authorize_for_test("out-a", "op-1");
        let permit = actuator
            .issue_permit_for(&claim("op-1", "out-a"))
            .expect("prepared grant");
        actuator.project_outputs(&[], 1, None);
        assert!(!permit.authorized() && !permit.was_issued());
        assert!(
            actuator.park_claim(claim("op-1", "out-a"), &permit),
            "held-revoked active descriptor parks"
        );
        assert!(actuator.has_parked());
        assert!(!actuator.slot_busy(), "park frees the prepared slot");
        assert!(
            !actuator.park_claim(claim("op-1", "out-a"), &permit),
            "second park from the same completion refuses: no active slot"
        );
        // A live reprojection mints a different permit; the old clone
        // can never reauthorize through it.
        let fresh = actuator.install_authorized(
            OutputId("out-a".to_owned()),
            "op-1".to_owned(),
            "ws-2".to_owned(),
            Some(1),
            2,
            None,
        );
        assert_ne!(fresh.id(), permit.id());
    }

    #[test]
    fn park_refuses_superseded_grant_and_staged_terminal() {
        let mut actuator = SelectActuator::new();
        actuator.authorize_for_test("out-a", "op-1");
        let permit = actuator
            .issue_permit_for(&claim("op-1", "out-a"))
            .expect("prepared grant");
        // A different grant now stands for the output: the old
        // descriptor is superseded and must not park.
        actuator.install_authorized(
            OutputId("out-a".to_owned()),
            "op-2".to_owned(),
            "ws-2".to_owned(),
            Some(2),
            1,
            None,
        );
        assert!(
            !actuator.park_claim(claim("op-1", "out-a"), &permit),
            "superseded descriptor refuses"
        );
        assert!(!actuator.has_parked());

        // A genuine issued terminal receipt staged: parking would
        // lose the mask/receipt obligation, so it refuses.
        let mut actuator = SelectActuator::new();
        actuator.authorize_for_test("out-a", "op-1");
        let permit = actuator
            .issue_permit_for(&claim("op-1", "out-a"))
            .expect("prepared grant");
        assert!(permit.mark_issued());
        actuator.stage_terminal_view_receipt(attempt("op-1", "out-a"));
        assert!(
            !actuator.park_claim(claim("op-1", "out-a"), &permit),
            "terminal-staged issued slot refuses"
        );
        assert!(!actuator.has_parked());
        assert_eq!(
            actuator.masked_select_output(None, None),
            Some(&OutputId("out-a".to_owned())),
            "genuine issued mask undisturbed"
        );
    }

    #[test]
    fn park_creation_only_issued_drops_grant_and_mask_creation_stays() {
        // Native permit marks Add creation as the first effect, so a
        // completed job can be was_issued with no selector effect
        // (caller promises none ran). Parking it drops the spent
        // grant and frees the mask/slot; the genuine creation receipt
        // already staged is independent and stays owed.
        let mut actuator = SelectActuator::new();
        actuator.authorize_for_test("out-a", "op-1");
        let permit = actuator
            .issue_permit_for(&claim("op-1", "out-a"))
            .expect("prepared grant");
        assert!(permit.mark_issued(), "creation leg marked first effect");
        let creation = NativeCreationAttempt {
            operation_id: "op-native-1".to_owned(),
            logical_workspace: "ws-2".to_owned(),
            target_output: OutputId("out-a".to_owned()),
            setter: tiler_core::world_report::FrameSetter::Accepted,
            order_before: vec!["space-1".to_owned()],
            order_after: vec!["space-1".to_owned(), "space-2".to_owned()],
            created_native: Some("space-2".to_owned()),
            attempt_ms: 1,
        };
        let witness = CreationWitness {
            acquired: 7,
            supplied: None,
        };
        assert!(actuator.stage_creation_receipt(creation.clone(), witness));
        assert_eq!(
            actuator.masked_select_output(None, None),
            Some(&OutputId("out-a".to_owned())),
            "issued (creation-only) masks until parked"
        );
        assert!(actuator.park_claim(claim("op-1", "out-a"), &permit));
        assert!(
            actuator.masked_select_output(None, None).is_none(),
            "park releases the active mask"
        );
        assert!(
            actuator.authorized_for("op-1", "out-a").is_none(),
            "spent issued grant dropped: cannot authorize again"
        );
        assert_eq!(
            actuator.creation_receipt().map(|(row, _)| row),
            Some(&creation),
            "creation receipt remains independently owed"
        );
        // Fresh coherent projection mints a different permit.
        let fresh = actuator.install_authorized(
            OutputId("out-a".to_owned()),
            "op-1".to_owned(),
            "ws-2".to_owned(),
            Some(1),
            9,
            None,
        );
        assert_ne!(fresh.id(), permit.id());
    }
}
