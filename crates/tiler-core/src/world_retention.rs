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

/// One logical workspace as captured in the verified snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RetainedWorkspace {
    pub(crate) domain: DomainKey,
    /// Pristine empties (no member at capture, not the selected view,
    /// default tiling, no write-affecting history) rebind by ordinal;
    /// anything else needs a surviving live anchor at proof time.
    pub(crate) pristine: bool,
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
    /// primary before and after lock, so a role change across
    /// suspension fails closed instead of reinterpreting a former
    /// primary's rings through the new designation.
    pub(crate) primary_output: Option<OutputId>,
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
    /// through the ordinary native ordinal check. The static
    /// secondary path keeps its own rule (`null` admissible, `true`
    /// only with retained semantic sticky intent).
    pub(crate) sticky: BTreeMap<WindowId, Option<bool>>,
    /// Externally pinned lifetimes with no model home (stable id
    /// -> output), observed at capture. Observed native pin truth
    /// only: never semantic sticky intent. The proof admits these
    /// by exact stable id, exact output and still-pinned; they
    /// never anchor a workspace.
    pub(crate) pinned: BTreeMap<WindowId, OutputId>,
    pub(crate) workspaces: Vec<RetainedWorkspace>,
    /// Lifetimes with retained semantic sticky intent (keys of
    /// `world.intent.restored_sticky`), primary-only snapshots only.
    /// The proof admits `sticky: true` on a static secondary only for
    /// these, not for every natively always-sticky surface.
    pub(crate) semantic_sticky: BTreeSet<WindowId>,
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

/// Per-workspace provenance for one snapshot: pristine empties (no home,
/// not the selected view, configured default tiling, no write-affecting
/// history). An absent tiling entry means tiled, so pristine compares
/// the effective mode against the connection's configured default.
fn snapshot_workspaces(
    world: &WorldState,
    homes: &BTreeMap<WindowId, DomainKey>,
    default_tiled: bool,
) -> Vec<RetainedWorkspace> {
    let home_domains: BTreeSet<&DomainKey> = homes.values().collect();
    let default_mode = if default_tiled {
        TilingMode::Tiled
    } else {
        TilingMode::Floating
    };
    let mut workspaces = Vec::new();
    for (output, ring) in &world.workspace.mapping {
        for workspace in ring {
            let domain = DomainKey {
                output: OutputId(output.clone()),
                workspace: crate::directional::WorkspaceId(workspace.clone()),
            };
            let effective_mode = world
                .workspace
                .tiling
                .get(&domain)
                .copied()
                .unwrap_or(TilingMode::Tiled);
            let pristine = !home_domains.contains(&domain)
                && world.workspace.views.get(output) != Some(workspace)
                && effective_mode == default_mode
                && !world.workspace.history.names_workspace(output, workspace);
            workspaces.push(RetainedWorkspace { domain, pristine });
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
    default_tiled: bool,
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
    let workspaces = snapshot_workspaces(world, &homes, default_tiled);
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
        native_map,
        homes,
        sticky,
        pinned,
        workspaces,
        semantic_sticky,
    })
}

/// Rebind the verified snapshot's model-bound fields (homes, native
/// bindings, workspace provenance) to the world immediately before
/// retirement, against the verified per-output orders. Reports since
/// the last complete capture may have advanced the model while leaving
/// the frozen projection stale (partial or incoherent admitted reports
/// never recapture), and a stale pristine flag must never anchor a
/// proof: suspend proves against the ACTUAL pre-suspend retained
/// model. Binds only on full success — every current binding must
/// resolve inside the verified orders and every current home through
/// the current indexed bindings — otherwise the caller refuses the
/// hint without mutation. Indexed O(n log n), suspend-time only: no
/// durable model copy rides hot reports.
fn rebind_snapshot_to_world(
    snapshot: &mut RetainedSnapshot,
    world: &WorldState,
    default_tiled: bool,
) -> bool {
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
    let workspaces = snapshot_workspaces(world, &homes, default_tiled);
    let sticky = snapshot_sticky(world, &homes);
    let pinned = snapshot_pinned(world, &homes);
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
        // complete capture may have drifted homes/pristine state, and a
        // stale projection must never anchor a proof. A missing or
        // unresolvable projection denies only retained resume: the hint
        // still suspends and retires below (GN5-7/GN5-10).
        let policy = retention_eligibility(&self.world);
        let default_tiled = self.connection.default_tiled();
        let usable_projection =
            self.retention.verified.as_mut().is_some_and(|verified| {
                rebind_snapshot_to_world(verified, &self.world, default_tiled)
            });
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
        let default_tiled = self.connection.default_tiled();
        if let Some(snapshot) = capture_snapshot(report, &self.world, caps, default_tiled) {
            self.retention.verified = Some(snapshot);
        }
    }

    pub(crate) fn retention_complete_proof(&mut self) {
        self.retention.phase = RetentionPhase::Active;
        self.retention.proof = None;
    }

    /// Admission gate for suspended / awaiting-proof / sealed phases,
    /// called after envelope and syntax gates and before replay. On
    /// `Ok(true)` the first capture verified: the caller stages the
    /// ordinary commandless transition and completes the proof on
    /// adoption. Verified tokens are the granted wire tokens reused at
    /// the same ordinals (exact echo, independently rechecked in
    /// `verify_proof`) — there is no remint translation to apply, so
    /// success is a plain marker, not a map rebuild. A well-formed
    /// failed proof seals the slot as a side effect; caller-busy and
    /// syntactically refused attempts never reach here.
    pub(crate) fn retention_gate(
        &mut self,
        effective: &WorldReportV4,
        has_commands: bool,
    ) -> Result<bool, (&'static str, &'static str)> {
        let unavailable = (KIND_LIFECYCLE_UNAVAILABLE, MSG_LIFECYCLE_UNAVAILABLE);
        let failed = (KIND_RESUME_PROOF_FAILED, MSG_RESUME_PROOF_FAILED);
        match self.retention.phase {
            RetentionPhase::Active => Ok(false),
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
                if self.verify_proof(effective).is_ok() {
                    Ok(true)
                } else {
                    self.retention.phase = RetentionPhase::ProofSealed;
                    self.retention.proof = None;
                    Err(failed)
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
    /// births, and an anchor (or pristine emptiness) for every retained
    /// workspace. The ordinary `native_workspace` fact lane plus the
    /// reported native orders express the whole proof; a fact that
    /// cannot name its native workspace is unreadable evidence and
    /// fails closed here rather than through any new lane. On a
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
    /// Primary-only exception (GN5 static-secondary proof): the same
    /// proved primary must hold across lock, and a proved static
    /// secondary whose retained ring is its single static workspace
    /// proves members by exact stable ID plus output identity only.
    /// The secondary's reported native order and each member's native
    /// workspace spelling there are the primary's active-workspace
    /// proxy, never home proof, so both are ignored as identity (a
    /// multi-workspace native row on that output still contradicts
    /// the static shape and fails closed). `sticky: null` there is
    /// the ordinary unobservable pin and is admissible; `sticky:
    /// true` for a member without retained semantic sticky intent
    /// contradicts the retained home. An empty such secondary (no
    /// retained homes at capture) rebinds by output identity with no
    /// live anchor. A non-primary output whose retained ring is not
    /// the single static workspace (a former primary) fails closed:
    /// output identity alone cannot prove which logical workspace
    /// holds a window there.
    fn verify_proof(&self, report: &WorldReportV4) -> Result<(), ()> {
        let proof = self.retention.proof.as_ref().ok_or(())?;
        let snapshot = &proof.snapshot;
        if !report.inventory_complete
            || report.gesture_barrier
            || report.gesture.is_some()
            || !report.held_screens.is_empty()
            || !report.held_windows.is_empty()
            || !report.held_native.is_empty()
            || !report.held_attempts.is_empty()
            || !report.frames.is_empty()
            || !report.member_attempts.is_empty()
            || !report.view_attempts.is_empty()
            || !report.creation_attempts.is_empty()
            || !report.state_attempts.is_empty()
            || !report.visibility_attempts.is_empty()
            || !report.focus_feedback.is_empty()
            // Old-binding feedback/delivery lanes never belong to a
            // proof: a spent warp retires only a live pending warp, a
            // focus interval adjudicates close-focus/cut floats, and
            // intent records ingest into the intent model. Retirement
            // cleared their authorities at suspend, so any presence here
            // is contradictory evidence and seals rather than consuming.
            || report.warp_spent.is_some()
            || report.focus_changes.is_some()
            || !report.intent_records.is_empty()
            || matches!(report.presentation, PresentationRowV4::Held(_))
            || !screens_usable(report)
        {
            return Err(());
        }
        let caps = self.connection.capabilities.as_ref().ok_or(())?;
        let screen_outputs: BTreeSet<&OutputId> =
            report.screens.iter().map(|screen| &screen.output).collect();
        if screen_outputs.len() != snapshot.orders.len()
            || !screen_outputs
                .iter()
                .all(|out| snapshot.orders.contains_key(*out))
        {
            return Err(());
        }
        // Same proved primary across lock (primary-only only): any
        // primary change, or an undesignated/held primary on the
        // proof capture, fails closed to a fresh handshake.
        let primary_only =
            caps.host_owned_selector_scope() == Some(NativeSelectorScope::PrimaryOnly);
        if primary_only
            && proved_primary_output(caps, report).as_ref() != snapshot.primary_output.as_ref()
        {
            return Err(());
        }
        // Proved single-workspace static secondaries: every
        // non-primary output whose retained ring is exactly its one
        // static workspace. A non-primary output with any other ring
        // length (a former primary under D5.2(i)) can never prove by
        // output identity and fails closed here.
        let mut static_secondaries: BTreeSet<&OutputId> = BTreeSet::new();
        if primary_only {
            for output in snapshot.orders.keys() {
                if snapshot.primary_output.as_ref() == Some(output) {
                    continue;
                }
                let ring_len = snapshot
                    .workspaces
                    .iter()
                    .filter(|workspace| &workspace.domain.output == output)
                    .count();
                if ring_len != 1 {
                    return Err(());
                }
                static_secondaries.insert(output);
            }
        }
        let mut fresh_orders: BTreeMap<OutputId, Vec<String>> = BTreeMap::new();
        for row in &report.native {
            if !screen_outputs.contains(&row.output)
                || fresh_orders.contains_key(&row.output)
                || !unique_ids(&row.native_order)
            {
                return Err(());
            }
            fresh_orders.insert(row.output.clone(), row.native_order.clone());
        }
        if fresh_orders.len() != snapshot.orders.len() {
            return Err(());
        }
        // Exact granted echo, independently rechecked: the fresh physical
        // order must reproduce the granted roster verbatim (count and
        // order), and each per-output order must echo its retained order.
        // Equal lengths, or a positional zip over arbitrary reminted ids,
        // never establish identity: count equality does not establish
        // workspace identity, and a reordered equal-count roster seals.
        let fresh_physical =
            physical_order(caps, &fresh_orders, report.primary_output.as_ref()).ok_or(())?;
        if fresh_physical != snapshot.physical_order || fresh_physical.len() != proof.physical_count
        {
            return Err(());
        }
        for (output, retained_order) in &snapshot.orders {
            if static_secondaries.contains(output) {
                // Never proof by the secondary's proxy roster: its
                // fresh order is the primary's active-workspace
                // projection (occupancy-derived, possibly empty), so
                // only the static shape itself is checked - more
                // than one distinct native row contradicts a single
                // static workspace.
                if fresh_orders
                    .get(output)
                    .is_some_and(|fresh| fresh.len() > 1)
                {
                    return Err(());
                }
                continue;
            }
            if fresh_orders.get(output) != Some(retained_order) {
                return Err(());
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
                return Err(());
            }
            expected_native.insert((output.as_str(), logical.as_str()), native.as_str());
        }
        // Bounded index over the fresh facts: stable live ids only.
        let mut facts: BTreeMap<&WindowId, &crate::world_report::WindowFact> = BTreeMap::new();
        for fact in &report.windows {
            if facts.insert(&fact.window, fact).is_some() {
                return Err(());
            }
        }
        let closed: BTreeSet<&WindowId> = report.closed.iter().collect();
        let mut anchored: BTreeSet<DomainKey> = BTreeSet::new();
        for (window, home) in &snapshot.homes {
            if closed.contains(window) {
                continue;
            }
            // A surviving retained member missing from a complete
            // inventory is contradictory evidence, never an inference.
            let fact = facts.get(window).ok_or(())?;
            if fact.output.as_ref() != Some(&home.output) {
                return Err(());
            }
            if static_secondaries.contains(&home.output) {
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
                let fresh_native = fact.native_workspace.as_deref().ok_or(())?;
                if !fresh_orders
                    .get(&home.output)
                    .is_some_and(|order| order.iter().any(|native| native == fresh_native))
                {
                    return Err(());
                }
                if fact.sticky == Some(true) && !snapshot.semantic_sticky.contains(window) {
                    return Err(());
                }
                anchored.insert(home.clone());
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
                            return Err(());
                        }
                        if expected_sticky {
                            // Pinned at capture and still pinned: the model
                            // home above is preserved as-is, but the fact's
                            // native spelling is the active-workspace proxy,
                            // never home evidence, so it is not compared or
                            // ordinally rechecked here. It must still be
                            // readable (unreadable native evidence fails
                            // closed), and a pin never anchors its home
                            // workspace: only an ordinary member can.
                            if fact.native_workspace.as_deref().is_none() {
                                return Err(());
                            }
                            continue;
                        }
                    }
                    Some(None) => return Err(()),
                    None => {
                        if fact.sticky != Some(false) {
                            return Err(());
                        }
                    }
                }
            }
            let fresh_native = fact.native_workspace.as_deref().ok_or(())?;
            // Indexed expected-native resolution, then an independent
            // ordinal recheck: the fact must name the expected granted
            // token, sitting at the retained ordinal in the fresh order.
            // A pristine workspace without a live anchor needs no fact;
            // its handle replacement uses the provisional inherited wire
            // token at its ordinal, already echoed exactly above.
            let expected = expected_native
                .get(&(home.output.0.as_str(), home.workspace.0.as_str()))
                .copied()
                .ok_or(())?;
            let retained_position = retained_ordinal
                .get(&(home.output.0.as_str(), expected))
                .copied()
                .ok_or(())?;
            if fresh_native != expected {
                return Err(());
            }
            let fresh_position = fresh_ordinal
                .get(&(home.output.0.as_str(), fresh_native))
                .copied()
                .ok_or(())?;
            if fresh_position != retained_position {
                return Err(());
            }
            anchored.insert(home.clone());
        }
        // Externally pinned lifetimes with no model home prove by
        // exact stable id (the map key, missing above), exact output
        // and still-pinned only. Their native spelling is the
        // active-workspace proxy: readable-token required, value
        // never home evidence. They never anchor a workspace, so a
        // protected workspace held only by a pin stays unanchored
        // and fails below.
        for (window, output) in &snapshot.pinned {
            if closed.contains(window) {
                continue;
            }
            let fact = facts.get(window).ok_or(())?;
            if fact.output.as_ref() != Some(output) || fact.sticky != Some(true) {
                return Err(());
            }
            if fact.native_workspace.as_deref().is_none() {
                return Err(());
            }
        }
        // Births during suspension cannot be homed from retained truth.
        for window in facts.keys() {
            if !snapshot.homes.contains_key(*window) && !snapshot.pinned.contains_key(*window) {
                return Err(());
            }
        }
        // Outputs carrying a retained home at capture: an empty
        // static secondary is exactly one carrying none.
        let home_outputs: BTreeSet<&OutputId> =
            snapshot.homes.values().map(|home| &home.output).collect();
        for retained in &snapshot.workspaces {
            if anchored.contains(&retained.domain) || retained.pristine {
                continue;
            }
            // An empty single-workspace static secondary (the sole
            // workspace is its selected view, so it is never
            // `pristine`, and no live window can anchor it) rebinds
            // by output identity alone. A secondary that held
            // members at capture and lost them all proves nothing by
            // identity: its workspace stays unanchored and fails.
            let empty_static = static_secondaries.contains(&retained.domain.output)
                && !home_outputs.contains(&retained.domain.output);
            if !empty_static {
                return Err(());
            }
        }
        // Exact echo verified: the fresh tokens ARE the granted wire
        // tokens reused at their ordinals, so retained bindings name
        // them verbatim and no translation/rebuild is owed on adoption.
        Ok(())
    }
}
