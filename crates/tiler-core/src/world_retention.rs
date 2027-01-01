//! Host-neutral retained-model lifecycle for one bound connection.
//!
//! A ready session may [`suspend`](WorldEngine::suspend) its in-memory
//! model, [`resume`](WorldEngine::resume) it under a fresh adapter
//! binding into an awaiting-proof phase, and clear the proof only with
//! the first commandless capture; [`reset_session`](WorldEngine::reset_session)
//! drops the session immediately. No host identity, OS branch, or wire
//! spelling lives here: hosts differ only through the fixed capabilities
//! and application identity already bound by the handshake. Source
//! freshness (source sequences, clocks, lease epochs) stays with the
//! caller; this module owns only engine-model continuity, flight
//! retirement, and proof verification against the last verified complete
//! native observation.
//!
//! Ordinary handshakes always start fresh. Suspended and awaiting-proof
//! reports and commands are refused at the admission boundary
//! (`lifecycle-unavailable` for a current binding, `resume-proof-failed`
//! once a well-formed proof has sealed, generation mismatches keep their
//! existing refusal). Syntactically refused and caller-busy proof
//! attempts never consume the proof slot; a well-formed proof whose
//! evidence is unreadable, contradictory, or mismatched seals the slot,
//! after which only a fresh handshake or a reset recovers the engine.

use std::collections::{BTreeMap, BTreeSet};

use crate::connection::{
    ApplicationIdentity, HandshakeRequest, HostCapabilities, NativeSelectorScope,
};
use crate::directional::{OutputId, WindowId};
use crate::ids::{CorrelationId, OwnerId};
use crate::session::DomainKey;
use crate::world_diagnostics::{DiagnosticKind, DiagnosticSink, diag_id, emit_refusal};
use crate::world_engine::{WorldEngine, WorldState};
use crate::world_report::{
    AttemptOutcome, PresentationRowV4, StateProperty, TilingMode, TransferKind, WorldReportV4,
};
use crate::world_settlement_state::AbovePolicy;
use crate::world_state::StateBindingMeta;
use crate::world_transaction::WorldTransaction;

/// Phase-blocked current-binding refusal kind.
pub(crate) const KIND_LIFECYCLE_UNAVAILABLE: &str = "lifecycle-unavailable";
/// Ineligible retained-resume refusal kind.
pub(crate) const KIND_RESUME_UNAVAILABLE: &str = "resume-unavailable";
/// Sealed/failed proof refusal kind.
pub(crate) const KIND_RESUME_PROOF_FAILED: &str = "resume-proof-failed";

const MSG_LIFECYCLE_UNAVAILABLE: &str = "lifecycle operation unavailable in retention phase";
const MSG_RESUME_PROOF_FAILED: &str = "retained resume proof failed";

/// Maximum physical workspace count a resume may declare (grant bound).
pub(crate) const MAX_PHYSICAL_WORKSPACES: u64 = 256;

/// Retained-model phase of one bound connection lifetime.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RetentionPhase {
    /// Bound and serving reports normally (or unbound before handshake).
    #[default]
    Active,
    /// Suspended: model retained, no report or command admitted.
    Suspended,
    /// Rebound under a fresh generation: only the guarded first-capture
    /// proof (after fresh accepted higher-revision settings) may proceed.
    AwaitingProof,
    /// A well-formed proof failed and sealed the slot: only a fresh
    /// handshake or `reset_session` recovers.
    ProofSealed,
}

/// Suspend request: exact retiring binding `(adapter, generation)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuspendRequest {
    pub adapter: String,
    pub generation: String,
}

/// Suspend outcome echoing the accepted (or refused) retiring binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuspendReply {
    pub adapter: String,
    pub generation: String,
    pub suspended: bool,
    pub kind: Option<&'static str>,
}

/// Retained-resume request: the new adapter lifetime, its normalized
/// fixed declarations, and the caller-counted physical workspace count.
/// Prefer [`ResumeRequest::from_handshake`] when the caller already holds
/// a normalized [`HandshakeRequest`] for the new lifetime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeRequest {
    pub adapter: String,
    /// Canonical resume correlation, same typed grammar as the handshake
    /// correlation. Carried for the canonical-form gate only: resume is
    /// not a second handshake and mints no correlation replay.
    pub request: String,
    pub application_identity: ApplicationIdentity,
    pub capabilities: HostCapabilities,
    pub physical_workspace_count: u64,
}

impl ResumeRequest {
    /// Build from a normalized handshake declaration for the new lifetime
    /// plus the physical workspace count.
    #[must_use]
    pub fn from_handshake(handshake: &HandshakeRequest, physical_workspace_count: u64) -> Self {
        Self {
            adapter: handshake.adapter.clone(),
            request: handshake.request.clone(),
            application_identity: handshake.application_identity.clone(),
            capabilities: handshake.capabilities.clone(),
            physical_workspace_count,
        }
    }
}

/// Bounded prepared grant minted before any candidate mutation. Source
/// floors and clocks are caller-owned and are not part of the grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeGrant {
    pub adapter: String,
    pub generation: String,
    pub ready: bool,
    pub settings_rev: u64,
    pub native_roster: Vec<String>,
}

/// Read-only retention query for lease/broker seams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionStatus {
    pub phase: RetentionPhase,
    pub adapter: Option<String>,
    pub generation: String,
    pub ready_latched: bool,
    pub settings_rev: Option<u64>,
    pub proof_settings_fresh: bool,
    /// Last verified complete physical native order, when captured.
    pub native_roster: Option<Vec<String>>,
}

/// Immutable snapshot of the last verified complete observation:
/// per-output native orders, the counted-once physical order, verified
/// native bindings, retained member homes, and workspace provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RetainedSnapshot {
    pub(crate) orders: BTreeMap<OutputId, Vec<String>>,
    pub(crate) physical_order: Vec<String>,
    /// Proved primary output under the primary-only selector scope
    /// (`None` for every other scope): proof requires the same proved
    /// primary before and after lock, except for the approved locked
    /// dock/undock transitions in `verify_proof` (old primary removed
    /// and the new primary was a single-workspace static secondary,
    /// or an added primary over a single-workspace old primary or a
    /// clean `[used, spare]` old primary whose spare collapses on
    /// demotion).
    pub(crate) primary_output: Option<OutputId>,
    /// Frozen trailing-spare evidence per two-row ring (D5.2(i)):
    /// the used/spare pair, whether the spare was positively clean at
    /// freeze time (see `demoted_spare_clean`), and its tiling mode.
    /// Only an added-primary proof whose old primary carries a clean
    /// entry here may demote-collapse; anything else seals.
    pub(crate) spares: BTreeMap<OutputId, RetainedSpare>,
    pub(crate) native_map: BTreeMap<(String, String), String>,
    /// Retained member homes from the world model. Pinned
    /// lifetimes keep any home they already have here; no home is
    /// ever constructed from a pinned fact's native spelling,
    /// which names the active workspace, not a home.
    pub(crate) homes: BTreeMap<WindowId, DomainKey>,
    /// Observed `sticky` fact per retained member in `homes`, from
    /// the snapshot's staged observation. A lifetime absent here has
    /// no recorded entry: it was held (unreadable, so absent from
    /// the staged facts) at the suspend-time rebind or capture, and
    /// the absence alone proves nothing about its pin. On a mutable
    /// roster a recorded entry requires the same readable value
    /// back: a recorded `None` (unreadable) or a flipped pin during
    /// suspension is contradictory evidence, while no entry passes
    /// only on a fresh readable `Some(false)`, which then continues
    /// through the ordinary native ordinal check. An unchanged
    /// surviving static member keeps its baseline rule (`null`
    /// admissible, `true` only with retained semantic sticky
    /// intent); displaced and demoted members use the wider
    /// non-contradiction rule in `verify_proof`.
    pub(crate) sticky: BTreeMap<WindowId, Option<bool>>,
    /// Externally pinned lifetimes with no model home (stable id
    /// -> output), observed at capture. Observed native pin truth
    /// only: never semantic sticky intent. The proof admits these
    /// by exact stable id, exact output and still-pinned; they
    /// never anchor a workspace.
    pub(crate) pinned: BTreeMap<WindowId, OutputId>,
    pub(crate) workspaces: Vec<DomainKey>,
    /// Lifetimes with retained semantic sticky intent (keys of
    /// `world.intent.restored_sticky`), primary-only snapshots only.
    /// Semantic intent supplies the pin value only where the
    /// lock-time pin was masked; a readable recorded pin decides
    /// alone, and an unchanged surviving static member still admits
    /// `sticky: true` only for these.
    pub(crate) semantic_sticky: BTreeSet<WindowId>,
}

/// Frozen `[used, spare]` evidence for one output's two-row ring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RetainedSpare {
    pub(crate) used: String,
    pub(crate) spare: String,
    pub(crate) clean: bool,
    pub(crate) mode: Option<TilingMode>,
}

/// Freeze trailing-spare evidence over every two-row ring.
fn freeze_spares(world: &WorldState) -> BTreeMap<OutputId, RetainedSpare> {
    let mut spares = BTreeMap::new();
    for (output, ring) in &world.workspace.mapping {
        let [used, spare] = ring.as_slice() else {
            continue;
        };
        let key = DomainKey {
            output: OutputId(output.clone()),
            workspace: crate::directional::WorkspaceId(spare.clone()),
        };
        spares.insert(
            OutputId(output.clone()),
            RetainedSpare {
                used: used.clone(),
                spare: spare.clone(),
                clean: crate::world_native::demoted_spare_clean(world, output, used, spare),
                mode: world.workspace.tiling.get(&key).copied(),
            },
        );
    }
    spares
}

/// Frozen proof slot installed by a successful resume. The snapshot is
/// moved (not cloned) out of `RetentionState::verified` at resume and
/// never mutated afterwards; its `physical_order` IS the granted roster,
/// so no second roster copy exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProofSlot {
    pub(crate) snapshot: RetainedSnapshot,
    /// Last accepted settings revision at resume; proof requires a fresh
    /// accepted revision strictly above this floor.
    pub(crate) settings_floor: u64,
    pub(crate) physical_count: usize,
    pub(crate) settings_fresh: bool,
}

/// Engine-owned retention state, outside transactional world candidates.
#[derive(Debug, Clone, Default)]
pub(crate) struct RetentionState {
    /// Explicit host-neutral retention opt-in. Off by default: ordinary
    /// engines pay no snapshot cost per report. The broker enables it
    /// only for an authenticated GN5 (GNOME lock-lifecycle) successful
    /// handshake; core itself never branches on host identity.
    pub(crate) enabled: bool,
    pub(crate) phase: RetentionPhase,
    pub(crate) verified: Option<RetainedSnapshot>,
    pub(crate) proof: Option<ProofSlot>,
    /// Resume eligibility decided at suspend over the intact bindings,
    /// before deep-work retirement. `false` while suspended means the
    /// hint retired the work but retained resume is unavailable; only a
    /// fresh handshake recovers.
    pub(crate) resume_eligible: bool,
}

fn screens_usable(report: &WorldReportV4) -> bool {
    !report.screens.is_empty()
        && report.screens.iter().all(|screen| {
            screen.complete
                && screen
                    .full_rect
                    .is_some_and(|rect| rect.w > 0 && rect.h > 0)
                && screen
                    .work_area
                    .is_some_and(|rect| rect.w > 0 && rect.h > 0)
        })
}

fn unique_ids(order: &[String]) -> bool {
    let mut seen = BTreeSet::new();
    order.iter().all(|id| seen.insert(id.as_str()))
}

/// Counted-once physical order for one captured observation, when the
/// bound selector scope defines one. Returns `None` for scopes with no
/// single physical roster (per-output selectors): retained resume is
/// offered only where one physical order exists.
fn physical_order(
    caps: &HostCapabilities,
    orders: &BTreeMap<OutputId, Vec<String>>,
    primary_output: Option<&OutputId>,
) -> Option<Vec<String>> {
    match caps.host_owned_selector_scope()? {
        NativeSelectorScope::AllOutputs => {
            let mut orders = orders.values();
            let first = orders.next()?;
            if orders.all(|order| order == first) {
                Some(first.clone())
            } else {
                None
            }
        }
        NativeSelectorScope::PrimaryOnly => {
            if let Some(primary) = primary_output.filter(|out| orders.contains_key(*out)) {
                Some(orders[primary].clone())
            } else if orders.len() == 1 {
                Some(orders.values().next()?.clone())
            } else {
                None
            }
        }
        NativeSelectorScope::PerOutput => None,
    }
}

/// Positively proved primary output of one report under the
/// primary-only selector scope, delegating the authority rule to
/// [`WorldTransaction::primary_only_authority_in_parts`] over the
/// incoming report's lanes (never a previous capture's staged
/// primary), with a held primary row proving nothing. Every
/// ambiguous report (missing, held, or unknown designation across
/// multiple screens) proves no primary. `None` for every other
/// selector scope, where no single output owns native authority.
fn proved_primary_output(caps: &HostCapabilities, report: &WorldReportV4) -> Option<OutputId> {
    if caps.host_owned_selector_scope() != Some(NativeSelectorScope::PrimaryOnly) {
        return None;
    }
    WorldTransaction::primary_only_authority_in_parts(
        &report.screens,
        &report.held_screens,
        report.primary_output.as_ref(),
    )
    .filter(|primary| {
        !report
            .held_screens
            .iter()
            .any(|held| held.output == **primary)
    })
    .cloned()
}

/// Current retained member homes from the world model. Member
/// homing skips `sticky: true` facts, so a member later pinned
/// keeps the home it already had; a raw pinned window never
/// becomes a member and gets no home here. Its retention lives
/// in [`snapshot_pinned`] instead: a pinned fact's native
/// spelling names the host's active workspace for on-all windows,
/// so it must never construct or rewrite a logical home.
fn snapshot_homes(world: &WorldState) -> BTreeMap<WindowId, DomainKey> {
    let mut homes: BTreeMap<WindowId, DomainKey> = BTreeMap::new();
    for window in world.workspace.members.keys() {
        if let Some(home) = world.workspace.core_homing(window) {
            homes.insert(window.clone(), home);
        }
    }
    homes
}

/// Externally pinned lifetimes with no model home: staged
/// `sticky: true` facts outside `homes`, keyed by stable id to
/// their observed output. Excluded/own-process facts and facts
/// naming no output stay out (and read as births at proof,
/// fail-closed). No native spelling is recorded: it is the
/// active-workspace proxy, not home or order evidence.
fn snapshot_pinned(
    world: &WorldState,
    homes: &BTreeMap<WindowId, DomainKey>,
) -> BTreeMap<WindowId, OutputId> {
    let mut pinned: BTreeMap<WindowId, OutputId> = BTreeMap::new();
    for (window, fact) in &world.staged.facts {
        if homes.contains_key(window) || fact.sticky != Some(true) {
            continue;
        }
        if world
            .staged
            .derived
            .get(window)
            .is_some_and(|derived| derived.excluded || derived.own_excluded)
        {
            continue;
        }
        if let Some(output) = fact.output.clone() {
            pinned.insert(window.clone(), output);
        }
    }
    pinned
}

/// Observed `sticky` fact per retained lifetime, from the staged
/// observation behind `homes` (capture report at capture time, the
/// latest staged report at suspend-time rebind).
fn snapshot_sticky(
    world: &WorldState,
    homes: &BTreeMap<WindowId, DomainKey>,
) -> BTreeMap<WindowId, Option<bool>> {
    homes
        .keys()
        .filter_map(|window| {
            world
                .staged
                .facts
                .get(window)
                .map(|fact| (window.clone(), fact.sticky))
        })
        .collect()
}

/// Logical workspace domains of one snapshot (ring order per output):
/// every workspace rebinds by ordinal at proof under the exact
/// granted roster echo, so no per-workspace provenance is retained.
fn snapshot_workspaces(world: &WorldState) -> Vec<DomainKey> {
    let mut workspaces = Vec::new();
    for (output, ring) in &world.workspace.mapping {
        for workspace in ring {
            workspaces.push(DomainKey {
                output: OutputId(output.clone()),
                workspace: crate::directional::WorkspaceId(workspace.clone()),
            });
        }
    }
    workspaces
}

/// Capture the verified snapshot from one accepted report and its
/// post-run world, when the observation is complete and coherent.
/// Returns `None` (leaving any prior snapshot untouched) otherwise.
fn capture_snapshot(
    report: &WorldReportV4,
    world: &WorldState,
    caps: &HostCapabilities,
) -> Option<RetainedSnapshot> {
    if !caps.host_owned
        || !report.inventory_complete
        || !report.held_native.is_empty()
        || !report.held_screens.is_empty()
        || !screens_usable(report)
        || report.native.len() != report.screens.len()
    {
        return None;
    }
    let screen_outputs: BTreeSet<&OutputId> =
        report.screens.iter().map(|screen| &screen.output).collect();
    let mut orders: BTreeMap<OutputId, Vec<String>> = BTreeMap::new();
    for row in &report.native {
        if !screen_outputs.contains(&row.output)
            || orders.contains_key(&row.output)
            || !unique_ids(&row.native_order)
        {
            return None;
        }
        orders.insert(row.output.clone(), row.native_order.clone());
    }
    if orders.len() != screen_outputs.len() {
        return None;
    }
    // Under the primary-only scope only a report that positively
    // proves its primary (designated valid screen, or the sole-screen
    // fallback) may anchor a later proof: an undesignated multi-output
    // capture could not tell a static secondary from a former primary
    // after a role change across suspension.
    let primary_output = proved_primary_output(caps, report);
    if caps.host_owned_selector_scope() == Some(NativeSelectorScope::PrimaryOnly)
        && primary_output.is_none()
    {
        return None;
    }
    let physical = physical_order(caps, &orders, report.primary_output.as_ref())?;
    // Retained bindings must name natives inside the verified orders, and
    // every retained home must resolve to a verified binding; otherwise
    // this observation cannot anchor a later proof. Map keys are
    // `(output, native id) -> logical id`.
    let native_map = world.settlement.native_map.clone();
    for (output, native) in native_map.keys() {
        let order = orders.get(&OutputId(output.clone()))?;
        if !order.iter().any(|id| id == native) {
            return None;
        }
    }
    let homes = snapshot_homes(world);
    // Indexed `(output, logical) -> native` resolution for home checks.
    let bound_native: BTreeMap<(&str, &str), &String> = native_map
        .iter()
        .map(|((out, native), logical)| ((out.as_str(), logical.as_str()), native))
        .collect();
    for home in homes.values() {
        bound_native.get(&(home.output.0.as_str(), home.workspace.0.as_str()))?;
    }
    let workspaces = snapshot_workspaces(world);
    let sticky = snapshot_sticky(world, &homes);
    let pinned = snapshot_pinned(world, &homes);
    let semantic_sticky = if primary_output.is_some() {
        world.intent.restored_sticky.keys().cloned().collect()
    } else {
        BTreeSet::new()
    };
    Some(RetainedSnapshot {
        orders,
        physical_order: physical,
        primary_output,
        spares: freeze_spares(world),
        native_map,
        homes,
        sticky,
        pinned,
        workspaces,
        semantic_sticky,
    })
}

/// Rebind the verified snapshot's model-bound fields (homes, native
/// bindings, workspace domains) to the world immediately before
/// retirement, against the verified per-output orders. Reports since
/// the last complete capture may have advanced the model while leaving
/// the frozen projection stale (partial or incoherent admitted reports
/// never recapture): suspend proves against the ACTUAL pre-suspend
/// retained model. Binds only on full success — every current binding must
/// resolve inside the verified orders and every current home through
/// the current indexed bindings — otherwise the caller refuses the
/// hint without mutation. Indexed O(n log n), suspend-time only: no
/// durable model copy rides hot reports.
fn rebind_snapshot_to_world(snapshot: &mut RetainedSnapshot, world: &WorldState) -> bool {
    // Primary-only snapshots prove against the latest accepted
    // staged capture, not the capture that froze the snapshot:
    // incomplete or ambiguous reports since then never recapture
    // (the verified projection still names the older proved
    // primary), so a held, unproved, or changed latest staged
    // authority fails this rebind and denies retained resume even
    // when bindings and homes did not drift.
    if snapshot.primary_output.is_some() {
        let staged = &world.staged;
        let latest = WorldTransaction::primary_only_authority_in_parts(
            &staged.screens,
            &staged.held_screens,
            staged.observation.primary_output.as_ref(),
        )
        .filter(|primary| {
            !staged
                .held_screens
                .iter()
                .any(|held| held.output == **primary)
        });
        if latest != snapshot.primary_output.as_ref() {
            return false;
        }
    }
    let mut verified_native: BTreeSet<(&str, &str)> = BTreeSet::new();
    for (output, order) in &snapshot.orders {
        for native in order {
            verified_native.insert((output.0.as_str(), native.as_str()));
        }
    }
    let native_map = world.settlement.native_map.clone();
    for (output, native) in native_map.keys() {
        if !verified_native.contains(&(output.as_str(), native.as_str())) {
            return false;
        }
    }
    let bound_native: BTreeMap<(&str, &str), &String> = native_map
        .iter()
        .map(|((out, native), logical)| ((out.as_str(), logical.as_str()), native))
        .collect();
    let homes = snapshot_homes(world);
    for home in homes.values() {
        if !bound_native.contains_key(&(home.output.0.as_str(), home.workspace.0.as_str())) {
            return false;
        }
    }
    let workspaces = snapshot_workspaces(world);
    let sticky = snapshot_sticky(world, &homes);
    let pinned = snapshot_pinned(world, &homes);
    snapshot.spares = freeze_spares(world);
    snapshot.native_map = native_map;
    snapshot.homes = homes;
    snapshot.sticky = sticky;
    snapshot.pinned = pinned;
    snapshot.workspaces = workspaces;
    snapshot.semantic_sticky = if snapshot.primary_output.is_some() {
        world.intent.restored_sticky.keys().cloned().collect()
    } else {
        BTreeSet::new()
    };
    true
}

fn binding_terminal(binding: &crate::world_state::RetainedStateBinding) -> bool {
    binding.spent
        && matches!(
            binding.disposition,
            AttemptOutcome::Applied | AttemptOutcome::RefusedProven
        )
}

/// Resume eligibility over the pre-retirement world. `Some(policy)` when
/// every outstanding write is settled or cleanly retireable; the policy
/// map carries proven Above ownership/latch detached from retired
/// targets. Any ambiguous pending acquire/release, unfinished sticky
/// follow-up, pending paired leg, unresolved selection visibility, or
/// migration flight refuses fail-closed (fresh handshake rederives).
fn retention_eligibility(world: &WorldState) -> Option<BTreeMap<WindowId, AbovePolicy>> {
    let mut policy: BTreeMap<WindowId, AbovePolicy> = BTreeMap::new();
    for ((window, property), binding) in &world.settlement.retained_states {
        let terminal = binding_terminal(binding);
        match &binding.meta {
            StateBindingMeta::Above(meta) => {
                if *property != StateProperty::Above || !terminal {
                    return None;
                }
                // Settled Above policy only: proven ownership (applied
                // true, unlatched) or the external-clear latch. Refused
                // acquires/releases carry neither; ordinary fact-driven
                // lanes re-derive them after the proof.
                let owned = binding.target.value
                    && binding.disposition == AttemptOutcome::Applied
                    && !meta.latched;
                if owned || meta.latched {
                    policy.insert(
                        window.clone(),
                        AbovePolicy {
                            home: meta.home.clone(),
                            owned,
                            latched: meta.latched,
                        },
                    );
                }
            }
            StateBindingMeta::Sticky(meta) => {
                if !terminal || !meta.followup_done {
                    return None;
                }
            }
            StateBindingMeta::Fullscreen(_) | StateBindingMeta::Maximize(_) => {
                // Either leg of a paired fullscreen-exit/maximize-entry
                // still pending refuses here: the pair publishes under
                // one command identity, so a non-terminal maximize leg
                // with `clear_fullscreen` is non-terminal by this check.
                if !terminal {
                    return None;
                }
            }
            StateBindingMeta::Clear(_) => {
                if !terminal {
                    return None;
                }
            }
            StateBindingMeta::Unattributed => {}
        }
    }
    for transfer in &world.settlement.retained {
        // Non-follow Window transfers retire: the proof re-verifies the
        // member home against fresh native facts, so an optimistic
        // committed home never passes unconfirmed. View and migration
        // flights cannot establish their settled view/home without the
        // retired flight. A follow flight also moved the retained view
        // (and may carry no retained-selection binding, e.g. a floating
        // boundary send), so its optimistic selection is unverified and
        // must never slip across suspend.
        if !matches!(transfer.target.kind, TransferKind::Window(_)) || transfer.target.follow {
            return None;
        }
    }
    if world
        .settlement
        .retained_creations
        .iter()
        .any(|creation| creation.ambiguous)
    {
        return None;
    }
    let roster = &world.settlement.shared_roster;
    if roster.has_pending() && !roster.has_settled() {
        return None;
    }
    if !world.settlement.selection_targets.is_empty()
        || !world.settlement.view_predecessors.is_empty()
        || !world.settlement.view_follows.is_empty()
    {
        return None;
    }
    for selection in world.settlement.retained_selection.values() {
        if selection
            .view_targets
            .values()
            .any(|target| target.is_pending())
            || selection
                .switch_members
                .iter()
                .any(|member| !selection.switch_evidence.contains_key(&member.window))
        {
            return None;
        }
    }
    Some(policy)
}

fn normalized_capabilities(caps: &HostCapabilities) -> HostCapabilities {
    let mut normalized = caps.clone();
    normalized.unavailable_facts.sort();
    normalized.unavailable_facts.dedup();
    normalized
}

impl WorldEngine {
    /// Explicitly opt this engine lifetime into retained-model capture.
    /// Host-neutral: the caller (broker) invokes it only after an
    /// authenticated GN5 successful handshake for a lock-lifecycle
    /// host; every other lifetime leaves it off and pays no per-report
    /// retention cost. Idempotent. A fresh handshake or
    /// [`reset_session`](Self::reset_session) clears the opt-in with the
    /// rest of the retention state, so each authenticated lifetime opts
    /// in again.
    pub fn enable_retention(&mut self) {
        self.retention.enabled = true;
    }

    /// Whether this lifetime opted into retention capture.
    #[must_use]
    pub fn retention_enabled(&self) -> bool {
        self.retention.enabled
    }

    /// Resume eligibility as decided at suspend. Meaningful while
    /// suspended or awaiting proof: `false` means the authenticated
    /// hint still retired deep work, but retained resume refuses.
    #[must_use]
    pub fn retention_resume_eligible(&self) -> bool {
        self.retention.resume_eligible
    }

    /// Current retention phase.
    #[must_use]
    pub fn retention_phase(&self) -> RetentionPhase {
        self.retention.phase
    }

    /// Retention query for lease/broker seams.
    #[must_use]
    pub fn retention_status(&self) -> RetentionStatus {
        RetentionStatus {
            phase: self.retention.phase,
            adapter: self.connection.adapter.clone(),
            generation: self.connection.core_generation_str.clone(),
            ready_latched: self.world.ready_latched,
            settings_rev: self.connection.settings.revision(),
            proof_settings_fresh: self
                .retention
                .proof
                .as_ref()
                .is_some_and(|proof| proof.settings_fresh),
            native_roster: self
                .retention
                .verified
                .as_ref()
                .or_else(|| self.retention.proof.as_ref().map(|proof| &proof.snapshot))
                .map(|snapshot| snapshot.physical_order.clone()),
        }
    }

    /// Suspend the bound ready session for retained resume. Requires the
    /// exact current `(adapter, generation)` binding, retention opt-in,
    /// and latched readiness (a pre-ready session refuses). A captured
    /// verified snapshot is NOT required to suspend: readiness is the
    /// suspend gate, while a missing/unusable projection only denies
    /// retained resume.
    ///
    /// Deep work retires HERE, at the authenticated hint: resume
    /// eligibility is evaluated first over the intact bindings, the
    /// verified projection is rebound to the actual pre-suspend model,
    /// then every flight, target, correlation, and presentational
    /// authority is cleared without native writes, retaining only the
    /// settled inventory (verified snapshot, settings, settled Above
    /// policy). A hint carrying ambiguous flight — or no usable
    /// projection at all (missing verified order, or current bindings
    /// that no longer resolve against it) — still suspends and
    /// retires; it records resume ineligibility
    /// ([`retention_resume_eligible`](Self::retention_resume_eligible)
    /// reads `false`) so a later resume refuses fail-closed and only a
    /// fresh handshake recovers, with no old authority left usable.
    pub fn suspend(&mut self, request: &SuspendRequest) -> SuspendReply {
        let reply = |suspended: bool, kind: Option<&'static str>| SuspendReply {
            adapter: request.adapter.clone(),
            generation: request.generation.clone(),
            suspended,
            kind,
        };
        if self.connection.adapter.as_deref() != Some(request.adapter.as_str())
            || self.connection.core_generation_str != request.generation
        {
            return reply(false, Some(crate::world_engine::KIND_GENERATION));
        }
        if !self.retention.enabled
            || self.retention.phase != RetentionPhase::Active
            || !self.world.ready_latched
        {
            return reply(false, Some(KIND_LIFECYCLE_UNAVAILABLE));
        }
        // Eligibility over the intact bindings, then bind the frozen
        // projection to the actual pre-suspend model (see
        // `rebind_snapshot_to_world`): admitted reports since the last
        // complete capture may have drifted homes/workspace state, and a
        // stale projection must never anchor a proof. A missing or
        // unresolvable projection denies only retained resume: the hint
        // still suspends and retires below (GN5-7/GN5-10).
        let policy = retention_eligibility(&self.world);
        let usable_projection = self
            .retention
            .verified
            .as_mut()
            .is_some_and(|verified| rebind_snapshot_to_world(verified, &self.world));
        self.retention.resume_eligible = usable_projection && policy.is_some();
        self.retention_retire(policy.unwrap_or_default());
        self.retention.phase = RetentionPhase::Suspended;
        reply(true, None)
    }

    /// Retained resume under a fresh adapter binding.
    ///
    /// Every fallible check runs first; the bounded grant is passed to
    /// `prepare` before ANY mutation of `self` (prepare sees the grant
    /// alone), and a `prepare` error leaves the suspended session
    /// exactly unchanged. Only then are fields updated in place — no
    /// whole-engine candidate clone, and no fallible step remains after
    /// prepare. An ineligible request returns
    /// `Err(KIND_RESUME_UNAVAILABLE)` inside the `Ok`, also without
    /// mutation.
    pub fn try_resume<T, E>(
        &mut self,
        request: &ResumeRequest,
        prepare: impl FnOnce(&ResumeGrant) -> Result<T, E>,
    ) -> Result<Result<T, &'static str>, E> {
        let refuse = || Ok::<Result<T, &'static str>, E>(Err(KIND_RESUME_UNAVAILABLE));
        // Deep work already retired at suspend; resume eligibility was
        // decided there over the intact bindings and frozen in the flag.
        if self.retention.phase != RetentionPhase::Suspended || !self.retention.resume_eligible {
            return refuse();
        }
        // GN5-2 explicit freshness: the resume adapter must be a NEW
        // lifetime (never the suspended binding), and the correlation
        // must be canonical under the same typed grammar as handshake.
        // Both refuse pre-prepare, without mutation.
        if self.connection.adapter.as_deref() == Some(request.adapter.as_str())
            || CorrelationId::parse(&request.request).is_none()
        {
            return refuse();
        }
        let Some(snapshot) = self.retention.verified.as_ref() else {
            return refuse();
        };
        let Some(bound_caps) = self.connection.capabilities.as_ref() else {
            return refuse();
        };
        let Some(bound_identity) = self.connection.application_identity.as_ref() else {
            return refuse();
        };
        // Fixed-declaration gates mirror the handshake gate exactly.
        if !request
            .application_identity
            .support_consistent(&request.capabilities.unavailable_facts)
            || !request.application_identity.grammar_valid()
            || !request.capabilities.detached_fullscreen_view_valid()
            || !request.capabilities.native_dynamic_roster_valid()
            || !request.capabilities.state_neutral_suppression_valid()
            || !request.capabilities.level_triggered_visibility_valid()
        {
            return refuse();
        }
        if normalized_capabilities(&request.capabilities) != normalized_capabilities(bound_caps)
            || request.application_identity != *bound_identity
        {
            return refuse();
        }
        if request.physical_workspace_count == 0
            || request.physical_workspace_count > MAX_PHYSICAL_WORKSPACES
            || request.physical_workspace_count as usize != snapshot.physical_order.len()
        {
            return refuse();
        }
        let Some(settings_floor) = self.connection.settings.revision() else {
            return refuse();
        };
        let Some(owner) = OwnerId::parse(&request.adapter) else {
            return refuse();
        };
        let Some(next_number) = self.connection.connection_number.checked_add(1) else {
            return refuse();
        };
        let Some(generation) =
            crate::world_engine::mint_generation(&self.connection.generation_seed, next_number)
        else {
            return refuse();
        };
        let grant = ResumeGrant {
            adapter: request.adapter.clone(),
            generation: generation.clone(),
            ready: false,
            settings_rev: settings_floor,
            native_roster: snapshot.physical_order.clone(),
        };
        let prepared = prepare(&grant)?;
        // Infallible in-place rebind: every check above already passed.
        self.replay = None;
        self.world.workspace.hidden_fresh_homes.clear();
        self.connection.connection_number = next_number;
        self.connection.core_generation_str = generation;
        self.connection.adapter = Some(request.adapter.clone());
        self.connection.connection_owner = Some(owner);
        self.connection.application_identity = Some(request.application_identity.clone());
        self.connection.capabilities = Some(request.capabilities.clone());
        // Move (never clone) the frozen snapshot into the proof slot;
        // it stays immutable from here on.
        let snapshot = self.retention.verified.take().expect("checked above");
        self.retention.phase = RetentionPhase::AwaitingProof;
        self.retention.proof = Some(ProofSlot {
            snapshot,
            settings_floor,
            physical_count: request.physical_workspace_count as usize,
            settings_fresh: false,
        });
        Ok(Ok(prepared))
    }

    /// Retained resume with an infallible bounded-grant prepare.
    pub fn resume(&mut self, request: &ResumeRequest) -> Result<ResumeGrant, &'static str> {
        self.try_resume(request, |grant| {
            Ok::<_, std::convert::Infallible>(grant.clone())
        })
        .expect("infallible")
    }

    /// Drop the affected in-memory session immediately (selected-owner
    /// loss / reset hint), preserving only the generation seed and the
    /// monotonic mint number so the next handshake mints a fresh
    /// generation. Returns `false` without mutation on mint exhaustion.
    pub fn reset_session(&mut self) -> bool {
        let next_number = if self.connection.adapter.is_none() {
            self.connection.connection_number
        } else {
            match self.connection.connection_number.checked_add(1) {
                Some(number) => number,
                None => return false,
            }
        };
        let Some(generation) =
            crate::world_engine::mint_generation(&self.connection.generation_seed, next_number)
        else {
            return false;
        };
        let Some(mut fresh) = Self::new(&generation) else {
            return false;
        };
        fresh
            .connection
            .generation_seed
            .clone_from(&self.connection.generation_seed);
        fresh.connection.connection_number = next_number;
        *self = fresh;
        true
    }

    /// Field-disposition retirement run at suspend: keep the settled
    /// model, drop every flight, correlation, replay, and
    /// presentational authority. Eligibility was already decided over
    /// the intact bindings; nothing here guesses a home.
    pub(crate) fn retention_retire(&mut self, above_policy: BTreeMap<WindowId, AbovePolicy>) {
        self.replay = None;
        let world = &mut self.world;
        world.prior_context = Default::default();
        world.command_highwater = None;
        world.workspace.displaced_rehomed.clear();
        {
            let settlement = &mut world.settlement;
            settlement.retained.clear();
            settlement.migration_lineages.clear();
            settlement.retained_floats.clear();
            settlement.retained_creations.clear();
            settlement.pending_source_releases.clear();
            settlement.retained_states.clear();
            for (window, policy) in above_policy {
                settlement.above_policy.insert(window, policy);
            }
            settlement.consumed_frames.clear();
            for burst in settlement.frame_bursts.values_mut() {
                // Broken continuity, never a proved quiet interval.
                burst.last_change_ms = 0;
            }
            settlement.retired_natives.clear();
            settlement.shared_roster.retire_flight();
            settlement.last_views.clear();
            settlement.view_predecessors.clear();
            settlement.view_follows.clear();
            settlement.operation_settled.clear();
            settlement.switch_settled.clear();
            settlement.selection_targets.clear();
            settlement.level_targets.clear();
            settlement.level_high_water.clear();
            settlement.retained_selection.clear();
            settlement.selection_scopes.clear();
        }
        {
            let focus = &mut world.focus;
            focus.pending_focus = None;
            focus.pending_warp = None;
            focus.skipped_close_fallback = None;
            focus.last_cursor = None;
            focus.prev_cursor = None;
            focus.last_cursor_hit = None;
            focus.prev_cursor_hit = None;
            focus.fresh_focus = Default::default();
            focus.active_output = None;
            focus.prev_pointer_output = None;
            focus.prev_pointer_point = None;
            focus.pending_active_candidate = None;
            focus.logical_focus_cursor = None;
            focus.detached_cursor_guards.clear();
            focus.batch_base_focus.clear();
            focus.batch_command_focus.clear();
            focus.implicit_event_focus = None;
        }
        world.gesture = crate::world_gesture_state::GestureState::new();
        world.intent.sticky_visible_rev.clear();
        world.presentation = crate::world_presentation_state::PresentationState::new();
        world.floating_scopes.clear();
        world.hold_reasons.clear();
        world.command_result = None;
        world.detached_stamp = None;
        world.detached_witnesses.clear();
        world.detached_sources.clear();
        world.staged = crate::world_staged::StagedReport::default();
        world.layout.set_fresh_cursor(None);
    }

    /// Fresh-settings fence: only a newly accepted transition strictly
    /// above the resume floor releases the proof gate. Idempotent
    /// equal-revision replays and stale/reused refusals never do.
    pub(crate) fn retention_note_settings(&mut self, accepted_transition: bool, revision: u64) {
        if !accepted_transition {
            return;
        }
        if let Some(proof) = &mut self.retention.proof
            && self.retention.phase == RetentionPhase::AwaitingProof
            && revision > proof.settings_floor
        {
            proof.settings_fresh = true;
        }
    }

    /// Capture-or-keep the verified snapshot after an adopted report.
    /// Without the explicit retention opt-in this is a no-op (normal
    /// report cost preserved: no capabilities clone, no snapshot scan).
    pub(crate) fn retention_observe_verified(&mut self, report: &WorldReportV4) {
        if !self.retention.enabled {
            return;
        }
        let Some(caps) = self.connection.capabilities.as_ref() else {
            return;
        };
        if let Some(snapshot) = capture_snapshot(report, &self.world, caps) {
            self.retention.verified = Some(snapshot);
        }
    }

    pub(crate) fn retention_complete_proof(&mut self) {
        self.retention.phase = RetentionPhase::Active;
        self.retention.proof = None;
    }

    /// Admission gate for suspended / awaiting-proof / sealed phases,
    /// called after envelope and syntax gates and before replay. On
    /// `Ok((true, closes))` the first capture verified: the caller
    /// stages the ordinary commandless transition (with `closes`
    /// added as ordinary close rows on its internal effective copy)
    /// and completes the proof on adoption. Verified tokens are the
    /// granted wire tokens reused at the same ordinals (exact echo,
    /// independently rechecked in `verify_proof`) — there is no
    /// remint translation to apply, so success is a plain marker, not
    /// a map rebuild. A well-formed failed proof seals the slot as a
    /// side effect; caller-busy and syntactically refused attempts
    /// never reach here.
    pub(crate) fn retention_gate(
        &mut self,
        effective: &WorldReportV4,
        has_commands: bool,
        mut diagnostics: Option<&mut dyn DiagnosticSink>,
    ) -> Result<(bool, bool, Vec<WindowId>), (&'static str, &'static str)> {
        let unavailable = (KIND_LIFECYCLE_UNAVAILABLE, MSG_LIFECYCLE_UNAVAILABLE);
        let failed = (KIND_RESUME_PROOF_FAILED, MSG_RESUME_PROOF_FAILED);
        match self.retention.phase {
            RetentionPhase::Active => Ok((false, false, Vec::new())),
            RetentionPhase::Suspended => Err(unavailable),
            RetentionPhase::ProofSealed => Err(failed),
            RetentionPhase::AwaitingProof => {
                // Commands and pre-settings captures are caller protocol
                // errors, not proof evidence. The slot stays open.
                if has_commands
                    || !self
                        .retention
                        .proof
                        .as_ref()
                        .is_some_and(|proof| proof.settings_fresh)
                {
                    return Err(unavailable);
                }
                match self.verify_proof(effective) {
                    Ok(()) => {
                        // A verified primary change on this first
                        // capture is a role-change edge even though
                        // suspend retired the staged capture it would
                        // normally be compared against: report it so
                        // the caller holds automatic workspace writes
                        // for this one capture, as for a live change.
                        // `proved_primary_output` is `None` outside the
                        // primary-only scope, matching the snapshot's
                        // `None` there, so this is false off that scope.
                        let caps = self.connection.capabilities.as_ref().expect("bound");
                        let role_changed = self.retention.proof.as_ref().is_some_and(|proof| {
                            proof.snapshot.primary_output != proved_primary_output(caps, effective)
                        });
                        // Proof-verified absent retained lifetimes become
                        // ordinary closes at adoption (the clear close
                        // lane): without this, a lifetime already
                        // minimized at lock would keep its restore slot
                        // and publish a minimized-hold row forever, since
                        // absence alone must never infer closure for
                        // minimized slots or transfers. Held rows are
                        // unknown, not closed, so they stay out.
                        let absent = self
                            .retention
                            .proof
                            .as_ref()
                            .map(|proof| {
                                proof
                                    .snapshot
                                    .homes
                                    .keys()
                                    .chain(proof.snapshot.pinned.keys())
                                    .filter(|id| {
                                        !effective.windows.iter().any(|fact| &fact.window == *id)
                                            && !effective.closed.contains(*id)
                                            && !effective
                                                .held_windows
                                                .iter()
                                                .any(|held| &held.window == *id)
                                    })
                                    .cloned()
                                    .collect()
                            })
                            .unwrap_or_default();
                        Ok((true, role_changed, absent))
                    }
                    Err(reason) => {
                        // Seal first, exactly as before: the proof
                        // outcome never depends on a log sink. Only then
                        // emit the one diagnostic a fresh handshake must
                        // explain: exact closed reason, no window,
                        // native, or output ids. Sealed retries below
                        // never re-log (the slot already sealed here).
                        self.retention.phase = RetentionPhase::ProofSealed;
                        self.retention.proof = None;
                        if diagnostics.is_some() {
                            let line = format!(
                                "omnitiler:resume-proof-refused req={} reqseq={} reason={}",
                                diag_id(&effective.request_id),
                                effective.request_seq,
                                reason,
                            );
                            emit_refusal(
                                diagnostics.take(),
                                DiagnosticKind::ResumeProofRefused,
                                &line,
                            );
                        }
                        Err(failed)
                    }
                }
            }
        }
    }

    /// Verify the first post-resume capture against the frozen snapshot:
    /// coherent complete governed inventory, the exact granted native
    /// roster echoed in count and order (the grant IDs are the
    /// provisional ordinal-rebind wire tokens for the new lifetime),
    /// every surviving retained member at its expected native home
    /// (independent ordinal recheck through built-once indexes), no
    /// births. Every mutable-roster workspace rebinds by ordinal
    /// under the exact granted roster echo - visited, selected,
    /// non-default-mode, history-bearing and pin-only workspaces
    /// included: no live anchor is required for any of them, and a
    /// pin never anchors (nor needs to). Completeness
    /// semantics: the gate at the head of this check requires
    /// `inventory_complete` with no held screens, windows, native
    /// rows or attempts and no feedback lanes, so governed absence
    /// in the proof inventory is a complete departure - a retained
    /// home or pin absent there closed during suspension and goes
    /// through ordinary close on adoption (explicit closes and the
    /// complete-inventory lifetime prune clear its references),
    /// whether or not the adapter also lists it in `closed`. An
    /// incomplete or held absence proves nothing and seals instead.
    /// The ordinary `native_workspace` fact lane plus the
    /// reported native orders express the whole proof; a fact that
    /// cannot name its native workspace is unreadable evidence and
    /// fails closed here rather than through any new lane. (A
    /// lifetime both live and closed in one capture never reaches
    /// here: canonical snapshot validation refuses it first.) On a
    /// mutable roster the observed `sticky` fact must also return
    /// readable and equal to the snapshot's: a pin gained or lost
    /// during suspension, or an unreadable pin, is contradictory
    /// evidence. The one exception is a lifetime with no recorded
    /// `sticky` entry at all (held, hence unstaged, at the last
    /// report before lock): no entry passes only when the fresh
    /// fact is readable and unpinned, and then continues through
    /// the ordinary native ordinal check; a fresh pinned or
    /// unreadable fact still refuses. A lifetime pinned at capture
    /// instead proves by
    /// exact stable id, exact output and still-pinned: its native
    /// spelling names the active workspace for on-all windows, so
    /// it is readable-token-required but never home, ordinal or
    /// anchor evidence, and any existing model home is preserved
    /// verbatim, never constructed or rewritten from that proxy.
    ///
    /// Primary-only exception (GN5 static-secondary proof): a proved
    /// static secondary whose retained ring is its single static
    /// workspace proves members by exact stable ID plus output
    /// identity only. The secondary's reported native order and each
    /// member's native workspace spelling there are the primary's
    /// active-workspace proxy, never home or ordinal proof, so both
    /// are ignored as identity (a multi-workspace native row on that
    /// output still contradicts the static shape and fails closed).
    /// `sticky: null` there is the ordinary unobservable pin and is
    /// admissible; a readable pin fact must not contradict the
    /// lock-time pin. An empty such secondary rebinds by output
    /// identity with no live anchor. A surviving non-primary output
    /// whose retained ring is not the single static workspace (a
    /// former primary) fails closed: output identity alone cannot
    /// prove which logical workspace holds a window there. The one
    /// exception is a locked added-primary dock over a clean frozen
    /// `[used, spare]` old primary (D5.2(i)): homes confined to the
    /// used row plus the exact bound/unbound spare shape let the
    /// same-transaction demotion collapse run before static
    /// adoption, so the ring the proof admits is the singleton the
    /// adoption sees.
    ///
    /// Locked dock/undock: the display set may change with at least
    /// one survivor, and the primary may change only under the
    /// approved transitions checked in `verify_proof`. Windows homed
    /// on a surviving output must still report it; windows homed on
    /// a removed output must land on a live output. Where the
    /// destination has a mutable roster, native workspaces identify
    /// the home: a mutable-roster source must match its retained
    /// token, ordinal and pin, while a masked static source must
    /// report a readable pin matching its recorded/semantic pin and
    /// a readable token named by the destination order (no ordinal:
    /// its lock-time spelling was a proxy). A static destination
    /// demands only a readable token named by its fresh order and a
    /// non-contradictory readable pin, never sticky provenance or an
    /// ordinal. The fresh physical roster must still echo the
    /// granted roster verbatim, and adoption runs the ordinary
    /// disconnect/return rules in the same transaction.
    fn verify_proof(&self, report: &WorldReportV4) -> Result<(), &'static str> {
        let proof = self.retention.proof.as_ref().ok_or("proof-slot-missing")?;
        let snapshot = &proof.snapshot;
        // Coherent-proof head gate, split so the sealing diagnostic
        // names the exact closed reason. Old-binding
        // feedback/delivery lanes never belong to a proof: a spent warp
        // retires only a live pending warp, a focus interval
        // adjudicates close-focus/cut floats, and intent records ingest
        // into the intent model. Retirement cleared their authorities
        // at suspend, so any presence here is contradictory evidence
        // and seals rather than consuming.
        if !report.inventory_complete {
            return Err("incomplete-inventory");
        }
        if report.gesture_barrier || report.gesture.is_some() {
            return Err("gesture-active");
        }
        if !report.held_screens.is_empty()
            || !report.held_windows.is_empty()
            || !report.held_native.is_empty()
            || !report.held_attempts.is_empty()
        {
            return Err("held-evidence");
        }
        if !report.frames.is_empty()
            || !report.member_attempts.is_empty()
            || !report.view_attempts.is_empty()
            || !report.creation_attempts.is_empty()
            || !report.state_attempts.is_empty()
            || !report.visibility_attempts.is_empty()
            || !report.focus_feedback.is_empty()
        {
            return Err("attempt-or-feedback-lanes");
        }
        if report.warp_spent.is_some()
            || report.focus_changes.is_some()
            || !report.intent_records.is_empty()
            || matches!(report.presentation, PresentationRowV4::Held(_))
        {
            return Err("contradictory-feedback-lanes");
        }
        if !screens_usable(report) {
            return Err("screens-unusable");
        }
        let caps = self
            .connection
            .capabilities
            .as_ref()
            .ok_or("capabilities-missing")?;
        let screen_outputs: BTreeSet<&OutputId> =
            report.screens.iter().map(|screen| &screen.output).collect();
        // Locked dock/undock: the display set may change, but at
        // least one display must survive so some retained home or
        // order corroborates the proof (a complete swap proves
        // nothing and fails closed).
        let surviving: BTreeSet<&OutputId> = snapshot
            .orders
            .keys()
            .filter(|out| screen_outputs.contains(*out))
            .collect();
        if surviving.is_empty() {
            return Err("output-set-mismatch");
        }
        let primary_only =
            caps.host_owned_selector_scope() == Some(NativeSelectorScope::PrimaryOnly);
        let ring_len = |output: &OutputId| {
            snapshot
                .workspaces
                .iter()
                .filter(|domain| &domain.output == output)
                .count()
        };
        // Approved primary transitions only (primary-only): the same
        // proved primary, or (old primary removed and the new one
        // was a single-workspace secondary), or (new primary added
        // and the old one has a single workspace or a clean
        // `[used, spare]` ring). An unproved primary always fails
        // closed.
        let mut spare_collapses = false;
        let proved_primary: Option<OutputId> = if primary_only {
            let proved = proved_primary_output(caps, report).ok_or("primary-mismatch")?;
            let old = snapshot.primary_output.as_ref().ok_or("primary-mismatch")?;
            // Only an actual primary change needs the singleton
            // question, and only on the added-primary leg: the old
            // primary's retained native order holds exactly one
            // row bound to exactly one retained domain, every homed
            // window sits on that domain, or the old primary carries
            // frozen clean `[used, spare]` evidence (D5.2(i)) whose
            // spare collapses on demotion in the same transaction:
            // under a dynamic roster exactly two bound native rows
            // matching the logicals by ordinal, otherwise one bound
            // row plus the unbound spare, with homes confined to the
            // used row and the spare at the configured default mode.
            // Snapshot capture already refuses bindings naming
            // natives outside the verified orders, so under a
            // one-row order the exact `(old, native)` binding lookup
            // subsumes any bound-set size check.
            if &proved != old {
                let old_removed = !screen_outputs.contains(old);
                let new_added = !snapshot.orders.contains_key(&proved);
                let new_was_static =
                    snapshot.orders.contains_key(&proved) && ring_len(&proved) == 1;
                let old_singleton = new_added
                    && snapshot
                        .orders
                        .get(old)
                        .and_then(|order| match order.as_slice() {
                            [native] => snapshot
                                .native_map
                                .iter()
                                .find(|((out, bound), _)| out == &old.0 && bound == native)
                                .map(|(_key, logical)| logical),
                            _ => None,
                        })
                        .is_some_and(|logical| {
                            let mut domains = snapshot
                                .workspaces
                                .iter()
                                .filter(|domain| &domain.output == old);
                            domains
                                .next()
                                .is_some_and(|only| &only.workspace.0 == logical)
                                && domains.next().is_none()
                                && snapshot
                                    .homes
                                    .values()
                                    .filter(|home| &home.output == old)
                                    .all(|home| &home.workspace.0 == logical)
                        });
                spare_collapses = new_added
                    && snapshot.spares.get(old).is_some_and(|evidence| {
                        let default_mode = if self.connection.default_tiled() {
                            TilingMode::Tiled
                        } else {
                            TilingMode::Floating
                        };
                        let ring: Vec<&str> = snapshot
                            .workspaces
                            .iter()
                            .filter(|domain| &domain.output == old)
                            .map(|domain| domain.workspace.0.as_str())
                            .collect();
                        let binding_shape = match snapshot.orders.get(old).map(Vec::as_slice) {
                            Some([used_native]) => {
                                snapshot
                                    .native_map
                                    .get(&(old.0.clone(), used_native.clone()))
                                    .is_some_and(|logical| logical == &evidence.used)
                                    && !snapshot.native_map.iter().any(|((out, _), logical)| {
                                        out == &old.0 && logical == &evidence.spare
                                    })
                            }
                            Some([used_native, spare_native]) => {
                                snapshot
                                    .native_map
                                    .get(&(old.0.clone(), used_native.clone()))
                                    .is_some_and(|logical| logical == &evidence.used)
                                    && snapshot
                                        .native_map
                                        .get(&(old.0.clone(), spare_native.clone()))
                                        .is_some_and(|logical| logical == &evidence.spare)
                            }
                            _ => false,
                        };
                        evidence.clean
                            && evidence.mode.is_none_or(|mode| mode == default_mode)
                            && ring.len() == 2
                            && ring[0] == evidence.used
                            && ring[1] == evidence.spare
                            && snapshot
                                .homes
                                .values()
                                .filter(|home| &home.output == old)
                                .all(|home| home.workspace.0 == evidence.used)
                            && binding_shape
                    });
                if !((old_removed && new_was_static) || old_singleton || spare_collapses) {
                    return Err("primary-mismatch");
                }
            }
            // Every surviving non-primary output must be a proved
            // single-workspace static secondary: a multi-workspace
            // ring there can never prove by output identity and
            // fails closed here, except the demoted old primary
            // whose clean spare collapses in this same transaction
            // (verified above) before static adoption runs.
            for output in &surviving {
                if *output != &proved
                    && ring_len(output) != 1
                    && !(*output == old && spare_collapses)
                {
                    return Err("static-secondary-ring");
                }
            }
            Some(proved)
        } else {
            None
        };
        // Mutable-roster output under each scope, before and after
        // the lock side of the proof.
        let old_mutable = |output: &OutputId| match caps.host_owned_selector_scope() {
            Some(NativeSelectorScope::AllOutputs) => true,
            Some(NativeSelectorScope::PrimaryOnly) => {
                snapshot.primary_output.as_ref() == Some(output)
            }
            _ => false,
        };
        let new_mutable = |output: &OutputId| match caps.host_owned_selector_scope() {
            Some(NativeSelectorScope::AllOutputs) => true,
            Some(NativeSelectorScope::PrimaryOnly) => proved_primary.as_ref() == Some(output),
            _ => false,
        };
        let mut fresh_orders: BTreeMap<OutputId, Vec<String>> = BTreeMap::new();
        for row in &report.native {
            if !screen_outputs.contains(&row.output)
                || fresh_orders.contains_key(&row.output)
                || !unique_ids(&row.native_order)
            {
                return Err("native-row-invalid");
            }
            fresh_orders.insert(row.output.clone(), row.native_order.clone());
        }
        if fresh_orders.len() != screen_outputs.len() {
            return Err("native-row-count");
        }
        // Exact granted echo, independently rechecked: the fresh physical
        // order must reproduce the granted roster verbatim (count and
        // order), and each per-output order must echo its retained order.
        // Equal lengths, or a positional zip over arbitrary reminted ids,
        // never establish identity: count equality does not establish
        // workspace identity, and a reordered equal-count roster seals.
        let fresh_physical = physical_order(caps, &fresh_orders, report.primary_output.as_ref())
            .ok_or("roster-unreadable")?;
        if fresh_physical != snapshot.physical_order || fresh_physical.len() != proof.physical_count
        {
            return Err("roster-mismatch");
        }
        for output in &screen_outputs {
            let fresh = fresh_orders.get(*output).ok_or("native-row-count")?;
            if primary_only && !new_mutable(output) {
                // Static destination (surviving or newly added): its
                // fresh order is the primary's active-workspace proxy
                // projection (a singleton naming the primary's shown
                // native row), never roster identity, so only the
                // static shape itself is checked - more than one
                // distinct native row contradicts a single static
                // workspace, including a demoted old primary whose
                // clean spare collapses in this transaction.
                if fresh.len() > 1 {
                    return Err(if snapshot.orders.contains_key(*output) {
                        "static-secondary-roster"
                    } else {
                        "added-static-roster"
                    });
                }
                continue;
            }
            // Mutable destination that existed before the lock under a
            // mutable roster must echo its retained order verbatim. A
            // promoted static survivor's retained row was only a proxy,
            // so the physical echo above is its roster proof instead;
            // an added mutable destination likewise proves through the
            // physical echo.
            if old_mutable(output)
                && let Some(retained_order) = snapshot.orders.get(*output)
                && fresh_orders.get(*output) != Some(retained_order)
            {
                return Err("output-order-mismatch");
            }
        }
        // Built-once indexes (no per-window scans): per-output
        // native -> ordinal for the retained and fresh orders, and
        // `(output, logical) -> expected native` from the verified
        // bindings. Every verified binding must resolve in the retained
        // ordinal index.
        let mut retained_ordinal: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        for (output, order) in &snapshot.orders {
            for (index, native) in order.iter().enumerate() {
                retained_ordinal.insert((output.0.as_str(), native.as_str()), index);
            }
        }
        let mut fresh_ordinal: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        for (output, order) in &fresh_orders {
            for (index, native) in order.iter().enumerate() {
                fresh_ordinal.insert((output.0.as_str(), native.as_str()), index);
            }
        }
        let mut expected_native: BTreeMap<(&str, &str), &str> = BTreeMap::new();
        for ((output, native), logical) in &snapshot.native_map {
            if !retained_ordinal.contains_key(&(output.as_str(), native.as_str())) {
                return Err("retained-binding-unresolvable");
            }
            expected_native.insert((output.as_str(), logical.as_str()), native.as_str());
        }
        // Bounded index over the fresh facts: stable live ids only.
        let mut facts: BTreeMap<&WindowId, &crate::world_report::WindowFact> = BTreeMap::new();
        for fact in &report.windows {
            if facts.insert(&fact.window, fact).is_some() {
                return Err("duplicate-window");
            }
        }
        // Retained lifetimes absent from the coherent complete proof
        // inventory departed during suspension: ordinary close on
        // adoption clears them, and their workspaces rebind by
        // ordinal (mutable roster) or output identity (static
        // secondary) under the exact granted roster echo above.
        for (window, home) in &snapshot.homes {
            let Some(fact) = facts.get(window) else {
                continue;
            };
            // A window homed on a surviving output must still report
            // that output (never drift to an added or other surviving
            // output); a window homed on a removed output must report
            // some live output, where the destination checks below
            // decide what its native workspace and pin must prove.
            if screen_outputs.contains(&home.output) {
                if fact.output.as_ref() != Some(&home.output) {
                    return Err("home-output-mismatch");
                }
            } else if !fact
                .output
                .as_ref()
                .is_some_and(|out| screen_outputs.contains(out))
            {
                return Err("home-output-mismatch");
            }
            let dest: &OutputId = fact.output.as_ref().expect("checked above");
            if !new_mutable(dest) {
                // Output-identity proof only: exact stable ID (the
                // index key, missing above) plus exact output (just
                // checked). The native workspace spelling on a static
                // secondary is the primary's active-workspace proxy
                // and proves nothing about the home, but the fact
                // must still name one readably and agree with this
                // capture's own secondary row (an occupied row naming
                // a different single native contradicts the fact),
                // and `sticky: true` contradicts a member with no
                // retained semantic sticky intent (`sticky: null` is
                // the ordinary unobservable pin there and is
                // admissible).
                let fresh_native = fact
                    .native_workspace
                    .as_deref()
                    .ok_or("native-unreadable")?;
                if !fresh_orders
                    .get(dest)
                    .is_some_and(|order| order.iter().any(|native| native == fresh_native))
                {
                    return Err("static-secondary-native");
                }
                // Static destination: no ordinal is demanded (the
                // spelling is a proxy), and `sticky: null` stays the
                // ordinary unobservable pin. An unchanged surviving
                // static member keeps the baseline rule exactly
                // (`true` only with semantic intent). A displaced or
                // demoted-to-static member is held to its lock-time
                // pin: a readable recorded pin decides alone (a fresh
                // readable value must not contradict it, semantic
                // intent filling only a masked or absent entry), a
                // mutable source with an unreadable lock-time pin
                // proves nothing, and a mutable source with no
                // recorded entry (held before lock) proves only
                // through a fresh readable `false`. A masked static
                // source keeps the wider non-contradiction rule.
                if caps.native_sticky {
                    let semantic = snapshot.semantic_sticky.contains(window);
                    let unchanged_static =
                        screen_outputs.contains(&home.output) && !old_mutable(&home.output);
                    if unchanged_static {
                        if fact.sticky == Some(true) && !semantic {
                            return Err("sticky-mismatch");
                        }
                    } else if old_mutable(&home.output) {
                        match snapshot.sticky.get(window) {
                            Some(&Some(recorded)) => {
                                if let Some(fresh) = fact.sticky
                                    && fresh != recorded
                                {
                                    return Err("sticky-mismatch");
                                }
                            }
                            Some(None) => return Err("sticky-unreadable"),
                            None => {
                                if fact.sticky != Some(false) {
                                    return Err("sticky-mismatch");
                                }
                            }
                        }
                    } else {
                        let expected_true = match snapshot.sticky.get(window) {
                            Some(&Some(recorded)) => recorded,
                            _ => semantic,
                        };
                        match fact.sticky {
                            Some(true) if !expected_true => {
                                return Err("sticky-mismatch");
                            }
                            Some(false) if expected_true => {
                                return Err("sticky-mismatch");
                            }
                            _ => {}
                        }
                    }
                }
                continue;
            }
            if !old_mutable(&home.output) {
                // Masked static source reporting on a mutable
                // destination: the lock-time pin was unobservable, so
                // no ordinal is demanded (the spelling was a proxy),
                // but the pin must now be readable and match the
                // recorded/semantic pin (an ordinary masked member
                // must report `false`). The native token must be
                // readable and named by the destination's fresh order.
                if caps.native_sticky {
                    // A pin readable before the lock decides alone;
                    // semantic intent only supplies the value where
                    // the lock-time pin was masked (recorded `None`)
                    // or absent.
                    let expected_true = match snapshot.sticky.get(window) {
                        Some(&Some(recorded)) => recorded,
                        _ => snapshot.semantic_sticky.contains(window),
                    };
                    if fact.sticky != Some(expected_true) {
                        return Err("sticky-mismatch");
                    }
                }
                let fresh_native = fact
                    .native_workspace
                    .as_deref()
                    .ok_or("native-unreadable")?;
                if !fresh_orders
                    .get(dest)
                    .is_some_and(|order| order.iter().any(|native| native == fresh_native))
                {
                    return Err("home-native-mismatch");
                }
                continue;
            }
            // Mutable-roster pin proof: the observed sticky fact must
            // return readable and unchanged. A pin gained or lost
            // during suspension moves the lifetime across every
            // workspace (or back to one), so the retained home can no
            // longer be proved from this capture; an unreadable pin
            // proves nothing either. Hosts without native sticky
            // support carry no pin fact to compare. The exception is
            // a lifetime with no recorded entry (held, hence
            // unstaged, at the last report before lock): absence
            // proves nothing about the pin, so only a fresh readable
            // unpinned fact passes, and then through the ordinary
            // ordinal check below; pinned or unreadable refuses.
            if caps.native_sticky {
                match snapshot.sticky.get(window) {
                    Some(&Some(expected_sticky)) => {
                        if fact.sticky != Some(expected_sticky) {
                            return Err("sticky-mismatch");
                        }
                        if expected_sticky {
                            // Pinned at capture and still pinned: the model
                            // home above is preserved as-is, but the fact's
                            // native spelling is the active-workspace proxy,
                            // never home evidence, so it is not compared or
                            // ordinally rechecked here. It must still be
                            // readable (unreadable native evidence fails
                            // closed). A pin never anchors its home
                            // workspace, and none is needed: the
                            // workspace rebinds by ordinal regardless.
                            let fresh_native = fact
                                .native_workspace
                                .as_deref()
                                .ok_or("native-unreadable")?;
                            // A pinned member displaced from a removed
                            // output must still name a token present in
                            // its destination's fresh order; a surviving
                            // pinned member keeps the readable-only rule.
                            if !screen_outputs.contains(&home.output)
                                && !fresh_orders.get(dest).is_some_and(|order| {
                                    order.iter().any(|native| native == fresh_native)
                                })
                            {
                                return Err("home-native-mismatch");
                            }
                            continue;
                        }
                    }
                    Some(None) => return Err("sticky-unreadable"),
                    None => {
                        if fact.sticky != Some(false) {
                            return Err("sticky-mismatch");
                        }
                    }
                }
            }
            let fresh_native = fact
                .native_workspace
                .as_deref()
                .ok_or("native-unreadable")?;
            // Indexed expected-native resolution, then an independent
            // ordinal recheck: the fact must name the expected granted
            // token, sitting at the retained ordinal in the fresh order.
            // Workspaces without a surviving fact need none: their
            // handle replacement uses the provisional inherited wire
            // token at its ordinal, already echoed exactly above.
            let expected = expected_native
                .get(&(home.output.0.as_str(), home.workspace.0.as_str()))
                .copied()
                .ok_or("expected-native-missing")?;
            let retained_position = retained_ordinal
                .get(&(home.output.0.as_str(), expected))
                .copied()
                .ok_or("retained-position-missing")?;
            if fresh_native != expected {
                return Err("home-native-mismatch");
            }
            let fresh_position = fresh_ordinal
                .get(&(dest.0.as_str(), fresh_native))
                .copied()
                .ok_or("fresh-position-missing")?;
            if fresh_position != retained_position {
                return Err("fresh-position-mismatch");
            }
        }
        // Externally pinned lifetimes with no model home prove by
        // exact stable id (the map key, missing above), exact output
        // and still-pinned only. Their native spelling is the
        // active-workspace proxy: readable-token required, value
        // never home evidence. They never anchor a workspace, and
        // none is needed for the workspace to rebind by ordinal.
        for (window, output) in &snapshot.pinned {
            let Some(fact) = facts.get(window) else {
                continue;
            };
            // A pin on a surviving output stays on that output; a pin
            // on a removed output must land on a live output.
            if screen_outputs.contains(output) {
                if fact.output.as_ref() != Some(output) {
                    return Err("pinned-mismatch");
                }
            } else if !fact
                .output
                .as_ref()
                .is_some_and(|out| screen_outputs.contains(out))
            {
                return Err("pinned-mismatch");
            }
            let dest: &OutputId = fact.output.as_ref().expect("checked above");
            let fresh_native = fact
                .native_workspace
                .as_deref()
                .ok_or("native-unreadable")?;
            let pinned_survives = screen_outputs.contains(output);
            if !pinned_survives
                && !fresh_orders
                    .get(dest)
                    .is_some_and(|order| order.iter().any(|native| native == fresh_native))
            {
                return Err("pinned-mismatch");
            }
            // Unchanged-role surviving pins keep the baseline rule
            // exactly (still `true`). Only a displaced or role-changed
            // pin uses the destination rule: mutable destinations
            // require `true`; a static destination accepts `null`
            // (masked) or `true`, and a readable `false` is a lost pin.
            let role_unchanged = pinned_survives && old_mutable(output) == new_mutable(dest);
            if role_unchanged || new_mutable(dest) {
                if fact.sticky != Some(true) {
                    return Err("pinned-mismatch");
                }
            } else if fact.sticky == Some(false) {
                return Err("pinned-mismatch");
            }
        }
        // Births during suspension cannot be homed from retained truth.
        for window in facts.keys() {
            if !snapshot.homes.contains_key(*window) && !snapshot.pinned.contains_key(*window) {
                return Err("birth-window");
            }
        }
        // Exact echo verified: the fresh tokens ARE the granted wire
        // tokens reused at their ordinals, so retained bindings name
        // them verbatim and no translation/rebuild is owed on adoption.
        Ok(())
    }
}
