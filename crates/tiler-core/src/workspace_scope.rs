//! Pure workspace scope/order/history/ring/assignment/swap policy.
//!
//! Shared owner-facing policy for the three workspace modes
//! (`per-output-local` default, `global-unique`, `shared`). Local and
//! global-unique keep per-output history/rings and scoped numbering;
//! global-unique additionally swaps a target that is visible on another
//! output instead of duplicating the selection; shared keeps one history
//! and one ring across all outputs.
//!
//! Every function here is pure: mapping rebuilds return fresh assignment
//! plans, history observations record completed transitions, and swap,
//! selection, send and migration resolvers return plans. Adapters own all
//! runtime effects (native reads/writes, creation, removal, focus). This
//! mirrors the KDE `WorkspaceNativeAdapter` seams (`selectPrevious` /
//! `selectPreviousShared`, `selectRelative` / `selectRelativeShared`,
//! `rebuildGlobalMapping` / `rebuildLocalMapping`, `scopedRingIds`,
//! `swapGlobalIfVisibleElsewhere`, `recordHistoryObservations` /
//! `observeSharedHistory`) without any host coupling.
//!
//! Invariants (REQ-WS-08/11, R-WS-08/11/15/16/17):
//! - Record every successful observed workspace change regardless of
//!   producer (commands, native switches, verified send-follow, hotplug).
//!   Same-workspace activation and output focus alone never record.
//! - A surviving workspace, even empty, stays a valid previous target.
//!   A removed, moved, or out-of-scope id clears the previous entry;
//!   toggle is a no-op until the next recorded change. No ordinal
//!   reinterpretation or recreation.
//! - A disconnected output's history is discarded with the output;
//!   reconnect selection never consults or restores history (reconnect
//!   only re-primes baselines, so later changes record anew).
//! - The ring is every existing scoped id in order, including the
//!   trailing empty and ordinals beyond 9; first/last wrap. Selection
//!   itself creates nothing; the trailing path reuses or reports creation.
//! - Trailing lifecycle reuses [`crate::workspace::plan_trailing`] over
//!   scoped facts (see [`scoped_trailing_facts`]); the global live-count
//!   floor stays an adapter-side gate next to the scoped plan.

use std::collections::{BTreeMap, BTreeSet};

use crate::workspace::{self, WorkspaceFacts};

/// Workspace scope mode token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkspaceMode {
    /// Independent per-output workspace sets (default).
    PerOutputLocal,
    /// Distinct per-output sets with cross-output visible-elsewhere swap.
    GlobalUnique,
    /// One workspace set shown across all outputs.
    Shared,
}

/// Default scope: per-output-local sets.
pub const DEFAULT_WORKSPACE_MODE: WorkspaceMode = WorkspaceMode::PerOutputLocal;

/// Canonical mode tokens, in stable order.
pub const WORKSPACE_MODE_TOKENS: [&str; 3] = ["per-output-local", "global-unique", "shared"];

/// Parse a mode token; unknown values fall back to the default.
#[must_use]
pub fn parse_workspace_mode(value: &str) -> WorkspaceMode {
    match value {
        "global-unique" => WorkspaceMode::GlobalUnique,
        "shared" => WorkspaceMode::Shared,
        _ => WorkspaceMode::PerOutputLocal,
    }
}

/// Canonical token for a mode.
#[must_use]
pub fn mode_token(mode: WorkspaceMode) -> &'static str {
    match mode {
        WorkspaceMode::PerOutputLocal => "per-output-local",
        WorkspaceMode::GlobalUnique => "global-unique",
        WorkspaceMode::Shared => "shared",
    }
}

/// Pure topology inputs for a mapping rebuild.
///
/// `assignments` maps stable output keys to their scoped workspace ids in
/// order. Entries for removed outputs are retained (filtered to live) so a
/// later displacement pass can move them as a unit; pruning empty
/// removed-output entries is an adapter-side responsibility until the
/// displacement lifetime is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedTopology {
    /// Live output keys in deterministic order.
    pub outputs: Vec<String>,
    /// Live backing ids in native order.
    pub live_order: Vec<String>,
    /// Scoped assignments per output key (ignored for shared).
    pub assignments: BTreeMap<String, Vec<String>>,
    /// Preferred adoption key for unassigned live ids; falls back to the
    /// first live output when absent or not live.
    pub primary: Option<String>,
}

/// Result of a pure mapping rebuild: the retained assignment plus the live
/// ids adopted onto the primary (the adapter marks those managed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappingRebuild {
    pub mapping: BTreeMap<String, Vec<String>>,
    pub adopted: Vec<String>,
}

fn rebuild_scoped(topology: &ScopedTopology) -> MappingRebuild {
    let live: BTreeSet<&str> = topology.live_order.iter().map(String::as_str).collect();
    let mut outputs: Vec<&str> = Vec::new();
    for key in &topology.outputs {
        if !outputs.contains(&key.as_str()) {
            outputs.push(key.as_str());
        }
    }
    let mut mapping: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (key, ids) in &topology.assignments {
        let kept: Vec<String> = ids
            .iter()
            .filter(|id| live.contains(id.as_str()))
            .cloned()
            .collect();
        mapping.insert(key.clone(), kept);
    }
    let primary = topology
        .primary
        .as_deref()
        .filter(|key| outputs.contains(key))
        .or_else(|| outputs.first().copied());
    let mut adopted = Vec::new();
    if let Some(primary) = primary {
        let assigned: BTreeSet<String> = mapping
            .values()
            .flat_map(|ids| ids.iter().cloned())
            .collect();
        let entry = mapping.entry(primary.to_owned()).or_default();
        for id in &topology.live_order {
            if !assigned.contains(id) && !entry.iter().any(|kept| kept == id) {
                entry.push(id.clone());
                adopted.push(id.clone());
            }
        }
    }
    MappingRebuild { mapping, adopted }
}

/// Rebuild the per-output-local assignment: retain filtered lists, adopt
/// unassigned live ids onto the primary. Mirrors `rebuildLocalMapping`.
#[must_use]
pub fn rebuild_local_mapping(topology: &ScopedTopology) -> MappingRebuild {
    rebuild_scoped(topology)
}

/// Rebuild the global-unique assignment: same retention/adoption shape as
/// local (empty removed-output entries are conservatively retained; the
/// adapter prunes them once the displacement lifetime is known). The modes
/// differ in swap selection, not in rebuild. Mirrors
/// `rebuildGlobalMapping` apart from that documented retention difference.
#[must_use]
pub fn rebuild_global_mapping(topology: &ScopedTopology) -> MappingRebuild {
    rebuild_scoped(topology)
}

/// Rebuild the shared order: the live native order itself. Mirrors
/// `rebuildSharedMapping`.
#[must_use]
pub fn rebuild_shared_order(live_order: &[String]) -> Vec<String> {
    live_order.to_vec()
}

/// Startup/adoption ownership claims for local/global-unique scopes: each
/// output owns its shown current unless that native is already owned
/// elsewhere. A shared current stays single-homed under the earliest
/// claimant (callers pass the primary first); every other shower is
/// reported for the conversion pass, which gives it a fresh backing.
/// Only unassigned live ids are ever claimed, so retained post-startup
/// ownership, migration, and displacement are never disturbed.
///
/// Returns the claimed assignment plus the `(output, foreign current)`
/// pairs still needing a fresh backing.
#[allow(clippy::type_complexity)]
#[must_use]
pub fn claim_visible_currents(
    assignments: &BTreeMap<String, Vec<String>>,
    currents_primary_first: &[(String, String)],
    live_order: &[String],
) -> (BTreeMap<String, Vec<String>>, Vec<(String, String)>) {
    let live: BTreeSet<&str> = live_order.iter().map(String::as_str).collect();
    let mut next = assignments.clone();
    let mut converting = Vec::new();
    for (output, current) in currents_primary_first {
        if !live.contains(current.as_str()) {
            continue;
        }
        if next.values().any(|ids| ids.iter().any(|id| id == current)) {
            let own = next
                .get(output)
                .is_some_and(|ids| ids.iter().any(|id| id == current));
            if !own {
                converting.push((output.clone(), current.clone()));
            }
            continue;
        }
        next.entry(output.clone())
            .or_default()
            .push(current.clone());
    }
    (next, converting)
}

/// One disconnected output's preserved workspace unit: the live native
/// ids that belonged to the removed origin plus the surviving output
/// currently hosting them. Session-local only, never restart-persistent.
/// `origin_identity` snapshots the panel identity at displacement; the
/// contention flags snapshot whether a peer shared the tuple/connector
/// then, so a later solo lookalike never reclaims by itself.
/// `owned` is the original-affinity subset of `workspaces`: units this
/// origin displaced itself, excluding riders already owned by earlier
/// displaced origins. `workspaces` keeps the full overlapping hosting
/// set so chained records still track the live host; only `owned`
/// returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplacedEntry {
    /// Live native workspace ids displaced from the origin.
    pub workspaces: Vec<String>,
    /// Original-affinity subset of `workspaces` that returns here.
    pub owned: Vec<String>,
    /// Stable key of the surviving output hosting them.
    pub dest: String,
    /// Disconnect-time panel identity of the origin.
    pub origin_identity: crate::world_report::OutputIdentity,
    /// A peer shared the readable tuple at displacement.
    pub origin_tuple_contested: bool,
    /// A peer shared the proved connector at displacement.
    pub origin_connector_contested: bool,
    /// Workspace shown on the origin at displacement, when known.
    /// Snapshotted from the retained logical view before the origin
    /// was removed; a returning origin shows this workspace again
    /// (when still among its owned units) unless the workspace
    /// holding the focused window returns instead. `None` when the
    /// origin's view was unknown at displacement, and on synthetic
    /// entries that never displaced a live origin.
    pub active_view: Option<String>,
}

/// Last observed native facts for one output: live geometry when
/// observed plus whether it was the active (primary) screen. Retained
/// across reports so a disconnected origin still offers its
/// disconnect-time rect for nearest-survivor placement (never a
/// post-disconnect window frame proxy). Pruned with its displacement
/// record on return, or when the output no longer needs placement.
/// `identity` carries the last live panel identity for physical reconnect
/// matching; held (unreadable) rows record unknown, never stale evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputFacts {
    /// Last live native geometry, when observed.
    pub rect: Option<crate::geometry::Rect>,
    /// Whether it was the active screen when last observed.
    pub primary: bool,
    /// Last live physical panel identity, when observed.
    pub identity: crate::world_report::OutputIdentity,
}

/// One surviving output candidate for displaced-workspace placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurvivorInfo {
    /// Stable output key.
    pub key: String,
    /// Live native geometry when observed, else `None`.
    pub rect: Option<crate::geometry::Rect>,
}

/// Choose the surviving output that hosts a disconnected output's
/// workspaces (hotplug displacement, local/global-unique only; shared
/// mode never displaces). Mirrors `chooseDisplacedDestination`: no
/// survivors refuses; a single survivor wins directly; disconnect-time
/// removed-output geometry selects the nearest survivor by centre
/// distance (first wins ties; rect-less survivors skip); otherwise the
/// live primary wins, else deterministic survivor order. Never
/// post-disconnect frame geometry as a proxy: callers pass only live
/// survivor rects plus the live primary key, with disconnect-time
/// removed geometry from retained output facts when available. Pure
/// and deterministic; no history tracking.
#[must_use]
pub fn choose_displaced_destination(
    survivors: &[SurvivorInfo],
    primary: Option<&str>,
    removed: Option<crate::geometry::Rect>,
) -> Option<String> {
    if survivors.is_empty() {
        return None;
    }
    if survivors.len() == 1 {
        return survivors.first().map(|only| only.key.clone());
    }
    if let Some(from) = removed {
        let rx = f64::from(from.x) + f64::from(from.w) / 2.0;
        let ry = f64::from(from.y) + f64::from(from.h) / 2.0;
        let mut best: Option<(&str, f64)> = None;
        for candidate in survivors {
            let Some(rect) = candidate.rect else {
                continue;
            };
            let cx = f64::from(rect.x) + f64::from(rect.w) / 2.0;
            let cy = f64::from(rect.y) + f64::from(rect.h) / 2.0;
            let dist = (cx - rx) * (cx - rx) + (cy - ry) * (cy - ry);
            if best.is_none_or(|(_, far)| dist < far) {
                best = Some((candidate.key.as_str(), dist));
            }
        }
        if let Some((key, _)) = best {
            return Some(key.to_owned());
        }
    }
    if let Some(primary) = primary
        && survivors.iter().any(|candidate| candidate.key == primary)
    {
        return Some(primary.to_owned());
    }
    survivors.first().map(|first| first.key.clone())
}

pub(crate) fn tuple_readable(id: &crate::world_report::OutputIdentity) -> bool {
    id.manufacturer
        .as_deref()
        .is_some_and(|value| !value.is_empty())
        && id.model.as_deref().is_some_and(|value| !value.is_empty())
        && id.serial.as_deref().is_some_and(|value| !value.is_empty())
}

pub(crate) fn connector_proved(id: &crate::world_report::OutputIdentity) -> bool {
    id.connector
        .as_deref()
        .is_some_and(|value| !value.is_empty())
}

pub(crate) fn tuples_equal(
    left: &crate::world_report::OutputIdentity,
    right: &crate::world_report::OutputIdentity,
) -> bool {
    left.manufacturer == right.manufacturer
        && left.model == right.model
        && left.serial == right.serial
}

/// Whether two identity snapshots name the same physical panel under
/// the return lanes: readable tuples equal, or proved connectors
/// equal with neither side showing a readable different tuple.
#[must_use]
pub(crate) fn same_physical_panel(
    left: &crate::world_report::OutputIdentity,
    right: &crate::world_report::OutputIdentity,
) -> bool {
    (tuple_readable(left) && tuple_readable(right) && tuples_equal(left, right))
        || (connector_proved(left)
            && connector_proved(right)
            && left.connector == right.connector
            && (!tuple_readable(left) || !tuple_readable(right) || tuples_equal(left, right)))
}

/// Physical reconnect match for one displaced origin, or `None` to hold.
/// A readable tuple matches across changed handles unless contested at
/// displacement or duplicated now; otherwise the connector lane applies
/// for a proved nonempty connector when either side's tuple is
/// unreadable. A readable different tuple on one connector is a
/// different panel and never reclaims. Colliding claims hold.
#[must_use]
pub(crate) fn match_physical_return(
    entry: &DisplacedEntry,
    live: &[(&str, &crate::world_report::OutputIdentity)],
    siblings: &[&crate::world_report::OutputIdentity],
) -> Option<String> {
    let origin = &entry.origin_identity;
    if tuple_readable(origin) && !entry.origin_tuple_contested {
        let mut hits = live
            .iter()
            .filter(|(_, id)| tuple_readable(id) && tuples_equal(origin, id));
        let first = hits.next();
        let unique = hits.next().is_none()
            && !siblings
                .iter()
                .any(|sibling| tuple_readable(sibling) && tuples_equal(origin, sibling));
        if unique && first.is_some() {
            return first.map(|(handle, _)| (*handle).to_owned());
        }
        // Zero hits or duplicated now: connector lane below. A readable
        // live tuple differing from the origin is a different panel, so
        // the lane only admits unreadable-or-equal live tuples.
    }
    if connector_proved(origin) && !entry.origin_connector_contested {
        let mut hits = live.iter().filter(|(_, id)| {
            connector_proved(id)
                && id.connector == origin.connector
                && (!tuple_readable(origin) || !tuple_readable(id) || tuples_equal(origin, id))
        });
        let first = hits.next();
        if hits.next().is_none()
            && !siblings
                .iter()
                .any(|sibling| connector_proved(sibling) && sibling.connector == origin.connector)
        {
            return first.map(|(handle, _)| (*handle).to_owned());
        }
    }
    None
}

/// Disconnect-time contention for a fresh displacement: whether another
/// retained panel shared the origin's readable tuple or proved connector.
/// Scanned from retained facts (live peers just updated, absent peers
/// retained), never from later overwritten rows.
pub(crate) fn snapshot_contention(
    facts: &BTreeMap<String, OutputFacts>,
    origin: &str,
) -> (bool, bool) {
    let Some(identity) = facts.get(origin).map(|record| &record.identity) else {
        return (false, false);
    };
    let tuple = tuple_readable(identity)
        && facts
            .iter()
            .any(|(key, record)| key != origin && tuples_equal(&record.identity, identity));
    let connector = connector_proved(identity)
        && facts.iter().any(|(key, record)| {
            key != origin
                && connector_proved(&record.identity)
                && record.identity.connector == identity.connector
        });
    (tuple, connector)
}

/// Scoped ring ids: every existing scoped id in order, including the
/// trailing empty and ordinals beyond 9. Shared returns the shared order;
/// local/global-unique return the output's assignment. All filtered to
/// live. Selection over the ring creates nothing.
#[must_use]
pub fn scoped_ring_ids(
    mode: WorkspaceMode,
    mapping: &BTreeMap<String, Vec<String>>,
    shared_order: &[String],
    output: &str,
    live_order: &[String],
) -> Vec<String> {
    let live: BTreeSet<&str> = live_order.iter().map(String::as_str).collect();
    if mode == WorkspaceMode::Shared {
        return shared_order
            .iter()
            .filter(|id| live.contains(id.as_str()))
            .cloned()
            .collect();
    }
    mapping
        .get(output)
        .map(|ids| {
            ids.iter()
                .filter(|id| live.contains(id.as_str()))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Resolve a numbered selection (1..=9) to a stable id positionally. `0`
/// takes the trailing path instead and refuses here. Never creates.
#[must_use]
pub fn resolve_numbered(ring: &[String], index: u8) -> Option<String> {
    let pos = workspace::select_existing(ring.len(), index)?;
    ring.get(pos).cloned()
}

/// Resolve an ordinal ring step with first/last wrap. `delta` must be -1
/// (previous) or +1 (next); unknown current ids and empty rings refuse.
/// Never creates.
#[must_use]
pub fn resolve_relative_step(ring: &[String], current: &str, delta: i32) -> Option<String> {
    if delta != -1 && delta != 1 || ring.is_empty() {
        return None;
    }
    let at = ring.iter().position(|id| id == current)?;
    let next = ring[((at as i32 + delta + ring.len() as i32) as usize) % ring.len()].clone();
    Some(next)
}

/// Resolve a relative send target: the same scoped ring as selection,
/// resolved once before transfer. Filling a resolved trailing empty is an
/// ordinary transfer; lifecycle supplies the next spare afterwards.
#[must_use]
pub fn resolve_relative_send(ring: &[String], current: &str, delta: i32) -> Option<String> {
    resolve_relative_step(ring, current, delta)
}

/// Trailing selection outcome: reuse the live trailing empty, or create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrailingSelection {
    Reuse(String),
    Create,
}

/// Resolve the trailing path: reuse the literal last scoped id when it is
/// unoccupied, else report creation. Idempotent while already on the
/// trailing empty (returns `Reuse` of that same id).
///
/// Precondition: `ring` is a live-filtered scoped ring (the output of
/// [`scoped_ring_ids`]). Liveness is established by the caller; every id
/// in the ring is treated as a live reuse candidate by definition.
#[must_use]
pub fn resolve_trailing(ring: &[String], occupied: &BTreeSet<String>) -> TrailingSelection {
    if let Some(last) = ring.last()
        && !occupied.contains(last)
    {
        return TrailingSelection::Reuse(last.clone());
    }
    TrailingSelection::Create
}

/// Previous-toggle resolution for one scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviousTarget {
    /// No recorded change yet, or the entry was invalidated: no-op until
    /// the next recorded change. Never recreates or reinterprets ordinals.
    NoHistory,
    /// The remembered id is the current view: already there, no effect.
    AlreadyThere(String),
    /// Select the remembered stable id.
    Select(String),
}

/// Read-only previous-view decision: the retained target plus whether a
/// retained entry is stale, i.e. present but outside the consulted scope so
/// the decision is [`PreviousTarget::NoHistory`] only because of it. The
/// mutating resolvers clear exactly a stale entry; read-only previews must
/// not, and report the same target either way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousDecision {
    pub target: PreviousTarget,
    /// A retained entry exists but is out of scope (`target` is then
    /// always [`PreviousTarget::NoHistory`]).
    pub stale: bool,
}

/// Scoped previous-view history: per-output entries for local/global-unique
/// plus one shared entry. Baselines prime without recording; only completed
/// observed changes record.
///
/// Two pairs track the toggle: the observed pair (`previous`/`baseline`,
/// shared twins) records only proved completed transitions, while the
/// logical pair (`logical_previous`, shared twin) rotates at accepted
/// command execution. The logical current is deliberately not stored here:
/// the retained logical view (`workspace.views`) is that current, read by
/// callers when resolving, so history carries only the departing logical
/// id. The pairs diverge while a select is unissued or unconfirmed and
/// converge on proved arrival, external selection, or genuine refusal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopeHistory {
    previous: BTreeMap<String, String>,
    baseline: BTreeMap<String, String>,
    shared_previous: Option<String>,
    shared_baseline: Option<String>,
    logical_previous: BTreeMap<String, String>,
    shared_logical_previous: Option<String>,
}

/// One recorded observation: the output whose view changed, its new
/// previous, and the new current.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedChange {
    pub output: String,
    pub previous: String,
    pub current: String,
}

/// One live output view for batch observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveView {
    /// Currently observed workspace id on the output.
    pub current: String,
    /// The recording output's scoped live ids (ring scope).
    pub scope: Vec<String>,
}

impl ScopeHistory {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Previously recorded id for one output, if any.
    #[must_use]
    pub fn previous(&self, output: &str) -> Option<String> {
        self.previous.get(output).cloned()
    }

    /// Whether any recorded history names this workspace for this
    /// output: the per-output observed (`previous`/`baseline`) and
    /// logical pairs are keyed by output, so the workspace must match
    /// the value stored under `output`; the shared twins name it
    /// directly. Provenance for retained-resume pristine checks: any
    /// naming history makes an otherwise empty workspace stateful.
    #[must_use]
    pub(crate) fn names_workspace(&self, output: &str, workspace: &str) -> bool {
        self.previous
            .get(output)
            .is_some_and(|value| value == workspace)
            || self
                .baseline
                .get(output)
                .is_some_and(|value| value == workspace)
            || self
                .logical_previous
                .get(output)
                .is_some_and(|value| value == workspace)
            || self.shared_previous.as_deref() == Some(workspace)
            || self.shared_baseline.as_deref() == Some(workspace)
            || self.shared_logical_previous.as_deref() == Some(workspace)
    }

    /// Observation baseline for one output, if primed.
    #[must_use]
    pub fn baseline(&self, output: &str) -> Option<String> {
        self.baseline.get(output).cloned()
    }

    /// Record one successfully observed view change. Only completed
    /// transitions call this (verified selects, native switches, verified
    /// send-follow arrivals, hotplug): never attempted setters,
    /// same-workspace activation, or output focus alone. Unknown current
    /// ids never record. Returns true exactly when this call records a new
    /// transition (a valid previous now exists).
    ///
    /// Eager validated observation contract: when the previous baseline
    /// has left the scope, the previous entry clears eagerly as part of
    /// the same observation instead of surviving until a later validation
    /// pass; the final history matches validate-after-record.
    pub fn observe(&mut self, output: &str, current: &str, scope: &[String]) -> bool {
        if !scope.iter().any(|id| id == current) {
            self.validate_output(output, scope);
            return false;
        }
        match self.baseline.get(output).cloned() {
            None => {
                self.baseline.insert(output.to_owned(), current.to_owned());
                self.validate_output(output, scope);
                false
            }
            Some(base) if base == current => {
                self.validate_output(output, scope);
                false
            }
            Some(base) => {
                if scope.iter().any(|id| id == &base) {
                    self.previous.insert(output.to_owned(), base);
                } else {
                    self.previous.remove(output);
                }
                self.baseline.insert(output.to_owned(), current.to_owned());
                self.validate_output(output, scope);
                self.previous.contains_key(output)
            }
        }
    }

    /// Observe all live outputs at once: records actual view changes,
    /// ignores unchanged views, and discards histories (previous plus
    /// baseline) for outputs absent from the live set. Outputs with an
    /// unknown current record nothing.
    pub fn observe_all(&mut self, live: &BTreeMap<String, LiveView>) -> Vec<RecordedChange> {
        let mut recorded = Vec::new();
        for (output, view) in live {
            if self.observe(output, &view.current, &view.scope)
                && let Some(previous) = self.previous.get(output).cloned()
            {
                recorded.push(RecordedChange {
                    output: output.clone(),
                    previous,
                    current: view.current.clone(),
                });
            }
        }
        let live_keys: BTreeSet<&str> = live.keys().map(String::as_str).collect();
        for key in self
            .previous
            .keys()
            .chain(self.baseline.keys())
            .chain(self.logical_previous.keys())
            .cloned()
            .collect::<Vec<_>>()
        {
            if !live_keys.contains(key.as_str()) {
                self.previous.remove(&key);
                self.baseline.remove(&key);
                self.logical_previous.remove(&key);
            }
        }
        recorded
    }

    /// Resolve the previous-view toggle target with validation: a removed
    /// or out-of-scope id clears and reports [`PreviousTarget::NoHistory`].
    /// A surviving empty id stays valid. One decision tree:
    /// [`Self::peek_previous_for`] decides, this clears exactly its stale
    /// entry.
    pub fn resolve_previous_for(
        &mut self,
        output: &str,
        scope: &[String],
        current: &str,
    ) -> PreviousTarget {
        let decision = self.peek_previous_for(output, scope, current);
        if decision.stale {
            self.previous.remove(output);
        }
        decision.target
    }

    /// Read-only twin of [`Self::resolve_previous_for`] for command target
    /// resolution: the same decision, but a removed or out-of-scope id
    /// reports [`PreviousTarget::NoHistory`] while the retained entry stays
    /// for the mutating dispatch to clear. A stale entry can never change a
    /// decision before then, so previews and dispatch resolve identically
    /// without a preview mutating history.
    #[must_use]
    pub fn peek_previous_for(
        &self,
        output: &str,
        scope: &[String],
        current: &str,
    ) -> PreviousDecision {
        let Some(id) = self.previous.get(output) else {
            return PreviousDecision {
                target: PreviousTarget::NoHistory,
                stale: false,
            };
        };
        if !scope.iter().any(|kept| kept == id) {
            return PreviousDecision {
                target: PreviousTarget::NoHistory,
                stale: true,
            };
        }
        let target = if id == current {
            PreviousTarget::AlreadyThere(id.clone())
        } else {
            PreviousTarget::Select(id.clone())
        };
        PreviousDecision {
            target,
            stale: false,
        }
    }

    /// Prime a baseline without recording (output creation, enable, or
    /// reconnect return). Reconnect selection never consults history; it
    /// only re-primes, so later changes record anew.
    pub fn prime(&mut self, output: &str, current: &str) {
        self.baseline.insert(output.to_owned(), current.to_owned());
    }

    /// Discard one output's history (disconnect handling), both pairs:
    /// observed previous/baseline and logical previous. The one shared
    /// pair is untouched: a surviving sibling keeps the shared history.
    /// Never consulted for reconnect selection.
    pub fn discard_output(&mut self, output: &str) {
        self.previous.remove(output);
        self.baseline.remove(output);
        self.logical_previous.remove(output);
    }

    /// Outputs with any retained history entry (observed previous,
    /// baseline, or logical previous).
    #[must_use]
    pub fn history_outputs(&self) -> Vec<String> {
        let mut outputs: BTreeSet<String> = BTreeSet::new();
        outputs.extend(self.previous.keys().cloned());
        outputs.extend(self.baseline.keys().cloned());
        outputs.extend(self.logical_previous.keys().cloned());
        outputs.into_iter().collect()
    }

    /// Record one successfully observed shared change over the full shared
    /// order. Same record/no-op/invalidate rules as [`Self::observe`].
    pub fn observe_shared(&mut self, live: &[String], current: &str) -> bool {
        if !live.iter().any(|id| id == current) {
            self.validate_shared(live);
            return false;
        }
        match self.shared_baseline.clone() {
            None => {
                self.shared_baseline = Some(current.to_owned());
                self.validate_shared(live);
                false
            }
            Some(base) if base == current => {
                self.validate_shared(live);
                false
            }
            Some(base) => {
                if live.iter().any(|id| id == &base) {
                    self.shared_previous = Some(base);
                } else {
                    self.shared_previous = None;
                }
                self.shared_baseline = Some(current.to_owned());
                self.validate_shared(live);
                self.shared_previous.is_some()
            }
        }
    }

    /// Resolve the shared previous-view toggle with validation. One decision
    /// tree: [`Self::peek_shared_for`] decides, this clears exactly its stale
    /// entry.
    pub fn resolve_shared_for(&mut self, live: &[String], current: &str) -> PreviousTarget {
        let decision = self.peek_shared_for(live, current);
        if decision.stale {
            self.shared_previous = None;
        }
        decision.target
    }

    /// Read-only twin of [`Self::resolve_shared_for`] for command target
    /// resolution: the same decision, but an id outside the live order
    /// reports [`PreviousTarget::NoHistory`] while the retained entry stays
    /// for the mutating dispatch to clear.
    #[must_use]
    pub fn peek_shared_for(&self, live: &[String], current: &str) -> PreviousDecision {
        let Some(id) = self.shared_previous.as_ref() else {
            return PreviousDecision {
                target: PreviousTarget::NoHistory,
                stale: false,
            };
        };
        if !live.iter().any(|kept| kept == id) {
            return PreviousDecision {
                target: PreviousTarget::NoHistory,
                stale: true,
            };
        }
        let target = if id == current {
            PreviousTarget::AlreadyThere(id.clone())
        } else {
            PreviousTarget::Select(id.clone())
        };
        PreviousDecision {
            target,
            stale: false,
        }
    }

    /// Prime the shared baseline without recording.
    pub fn prime_shared(&mut self, current: &str) {
        self.shared_baseline = Some(current.to_owned());
    }

    /// Previously recorded shared id, if any.
    #[must_use]
    pub fn shared_previous(&self) -> Option<String> {
        self.shared_previous.clone()
    }

    /// Record one accepted logical change at command execution: the
    /// departing logical id becomes the toggle's previous, immediately,
    /// without waiting for any native application or later observation.
    /// The caller moves the retained logical view to `target` as the
    /// other half of the same accepted change; this history stores no
    /// logical current. A departing id outside the consulted scope (or a
    /// same-id no-op) never retains: the entry clears instead, matching
    /// the observed pairs' out-of-scope pruning.
    pub fn record_logical_change(
        &mut self,
        output: &str,
        departing: &str,
        target: &str,
        scope: &[String],
    ) {
        if departing == target || !scope.iter().any(|id| id == departing) {
            self.logical_previous.remove(output);
            return;
        }
        self.logical_previous
            .insert(output.to_owned(), departing.to_owned());
    }

    /// Shared twin of [`Self::record_logical_change`] over the unified
    /// order: one canonical logical previous for every live output.
    pub fn record_shared_logical_change(&mut self, departing: &str, target: &str, live: &[String]) {
        if departing == target || !live.iter().any(|id| id == departing) {
            self.shared_logical_previous = None;
            return;
        }
        self.shared_logical_previous = Some(departing.to_owned());
    }

    /// Previously recorded departing logical id for one output, if any.
    #[must_use]
    pub fn logical_previous(&self, output: &str) -> Option<String> {
        self.logical_previous.get(output).cloned()
    }

    /// Previously recorded departing shared logical id, if any.
    #[must_use]
    pub fn shared_logical_previous(&self) -> Option<String> {
        self.shared_logical_previous.clone()
    }

    /// Read-only logical previous decision, the twin of
    /// [`Self::peek_previous_for`] over the logical pair: same scope
    /// validation and stale reporting, resolved against the caller's
    /// logical current (the retained logical view), never the observed
    /// baseline or a native echo.
    #[must_use]
    pub fn peek_logical_previous_for(
        &self,
        output: &str,
        scope: &[String],
        logical_current: &str,
    ) -> PreviousDecision {
        let Some(id) = self.logical_previous.get(output) else {
            return PreviousDecision {
                target: PreviousTarget::NoHistory,
                stale: false,
            };
        };
        if !scope.iter().any(|kept| kept == id) {
            return PreviousDecision {
                target: PreviousTarget::NoHistory,
                stale: true,
            };
        }
        let target = if id == logical_current {
            PreviousTarget::AlreadyThere(id.clone())
        } else {
            PreviousTarget::Select(id.clone())
        };
        PreviousDecision {
            target,
            stale: false,
        }
    }

    /// Read-only shared logical decision, the twin of
    /// [`Self::peek_shared_for`] over the shared logical pair.
    #[must_use]
    pub fn peek_shared_logical_for(
        &self,
        live: &[String],
        logical_current: &str,
    ) -> PreviousDecision {
        let Some(id) = self.shared_logical_previous.as_ref() else {
            return PreviousDecision {
                target: PreviousTarget::NoHistory,
                stale: false,
            };
        };
        if !live.iter().any(|kept| kept == id) {
            return PreviousDecision {
                target: PreviousTarget::NoHistory,
                stale: true,
            };
        }
        let target = if id == logical_current {
            PreviousTarget::AlreadyThere(id.clone())
        } else {
            PreviousTarget::Select(id.clone())
        };
        PreviousDecision {
            target,
            stale: false,
        }
    }

    /// Resolve the logical toggle with validation: clears exactly a stale
    /// entry the read-only peek reported.
    pub fn resolve_logical_previous_for(
        &mut self,
        output: &str,
        scope: &[String],
        logical_current: &str,
    ) -> PreviousTarget {
        let decision = self.peek_logical_previous_for(output, scope, logical_current);
        if decision.stale {
            self.logical_previous.remove(output);
        }
        decision.target
    }

    /// Shared twin of [`Self::resolve_logical_previous_for`].
    pub fn resolve_shared_logical_for(
        &mut self,
        live: &[String],
        logical_current: &str,
    ) -> PreviousTarget {
        let decision = self.peek_shared_logical_for(live, logical_current);
        if decision.stale {
            self.shared_logical_previous = None;
        }
        decision.target
    }

    /// Drop one output's retained logical previous entry (dispatch
    /// clearing a stale entry read-only resolution already reported;
    /// observed pair untouched).
    pub(crate) fn forget_logical_previous(&mut self, output: &str) {
        self.logical_previous.remove(output);
    }

    /// Drop the shared retained logical previous entry (dispatch clearing
    /// a stale entry; observed shared pair untouched).
    pub(crate) fn forget_shared_logical_previous(&mut self) {
        self.shared_logical_previous = None;
    }

    /// Reconcile the logical toggle from reconciled observed history:
    /// logical previous becomes the observed previous, validated against
    /// the consulted scope (absent or out-of-scope clears). Never rotates:
    /// an unchanged observed source restores the same observed previous.
    ///
    /// Settlement seam, called only on proof: a proved external selection
    /// (after the observed change recorded and the retained logical view
    /// moved to the observed current) and a genuine refusal of the latest
    /// selection (after the unchanged source was restored/recorded).
    /// Predecessor arrival/refusal and latest confirmation never call
    /// this: they record observed history only and the logical pair
    /// stands as executed.
    pub fn reconcile_logical_from_observed(&mut self, output: &str, scope: &[String]) {
        match self.previous.get(output).cloned() {
            Some(prev) if scope.iter().any(|id| id == &prev) => {
                self.logical_previous.insert(output.to_owned(), prev);
            }
            _ => {
                self.logical_previous.remove(output);
            }
        }
    }

    /// Shared twin of [`Self::reconcile_logical_from_observed`]: the one
    /// canonical logical previous reconciles once from the shared
    /// observed previous, never once per sibling output.
    pub fn reconcile_shared_logical_from_observed(&mut self, live: &[String]) {
        self.shared_logical_previous = match self.shared_previous.clone() {
            Some(prev) if live.iter().any(|id| id == &prev) => Some(prev),
            _ => None,
        };
    }

    /// D9: clear previous ids leaving one output's scope (migration moves
    /// the id to another scope), in both pairs. Only entries naming the
    /// leaving id drop; a sibling output's history is untouched.
    pub fn clear_previous_ids_leaving_scope(&mut self, output: &str, leaving: &str) {
        if self
            .previous
            .get(output)
            .is_some_and(|prev| prev == leaving)
        {
            self.previous.remove(output);
        }
        if self
            .logical_previous
            .get(output)
            .is_some_and(|prev| prev == leaving)
        {
            self.logical_previous.remove(output);
        }
    }

    /// Shared D9: clear shared previous ids that have left the unified
    /// order, in both pairs. An id still live in the shared order keeps
    /// both entries.
    pub fn clear_shared_previous_id_leaving_scope(&mut self, leaving: &str, live: &[String]) {
        if live.iter().any(|id| id == leaving) {
            return;
        }
        if self.shared_previous.as_deref() == Some(leaving) {
            self.shared_previous = None;
        }
        if self.shared_logical_previous.as_deref() == Some(leaving) {
            self.shared_logical_previous = None;
        }
    }

    fn validate_output(&mut self, output: &str, scope: &[String]) {
        if let Some(prev) = self.previous.get(output).cloned()
            && !scope.iter().any(|id| id == &prev)
        {
            self.previous.remove(output);
        }
        if let Some(prev) = self.logical_previous.get(output).cloned()
            && !scope.iter().any(|id| id == &prev)
        {
            self.logical_previous.remove(output);
        }
    }

    fn validate_shared(&mut self, live: &[String]) {
        if let Some(prev) = self.shared_previous.clone()
            && !live.iter().any(|id| id == &prev)
        {
            self.shared_previous = None;
        }
        if let Some(prev) = self.shared_logical_previous.clone()
            && !live.iter().any(|id| id == &prev)
        {
            self.shared_logical_previous = None;
        }
    }
}

/// Pure global-unique swap plan: when the selection target is visible on
/// another output, exchange the two views instead of duplicating the
/// selection. Mirrors `swapGlobalIfVisibleElsewhere` (map-only part; the
/// adapter performs the two native writes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwapPlan {
    pub target: String,
    pub active_output: String,
    pub active_current: String,
    pub other_output: String,
}

/// Plan a visible-elsewhere swap. `current_by_output` holds the observed
/// current id per live output key. Returns `None` when no swap applies:
/// unknown active view, already there, or the target is not visible
/// elsewhere.
#[must_use]
pub fn plan_global_swap(
    current_by_output: &BTreeMap<String, String>,
    active_output: &str,
    target: &str,
) -> Option<SwapPlan> {
    let active_current = current_by_output.get(active_output)?.clone();
    if active_current == target {
        return None;
    }
    for (output, current) in current_by_output {
        if output != active_output && current == target {
            return Some(SwapPlan {
                target: target.to_owned(),
                active_output: active_output.to_owned(),
                active_current,
                other_output: output.clone(),
            });
        }
    }
    None
}

/// Apply a [`SwapPlan`] to a scoped assignment: the target moves to the
/// active key's list and the active current moves to the other key's list
/// (both appended at the end, matching the adapter mapping order).
#[must_use]
pub fn apply_swap_assignments(
    mapping: &BTreeMap<String, Vec<String>>,
    plan: &SwapPlan,
) -> BTreeMap<String, Vec<String>> {
    let mut next = mapping.clone();
    for ids in next.values_mut() {
        ids.retain(|id| id != &plan.target && id != &plan.active_current);
    }
    next.entry(plan.active_output.clone())
        .or_default()
        .push(plan.target.clone());
    next.entry(plan.other_output.clone())
        .or_default()
        .push(plan.active_current.clone());
    next
}

/// Source-refill choice for a migration that empties its source scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationRefill {
    /// Keep the last remaining scoped id (default).
    LastRemaining,
    /// Keep the snapshotted per-output previous id when it survives among
    /// the remaining scope, else the last remaining.
    MostRecentlyUsed,
}

impl From<crate::output_selection::MigrationSourceRefill> for MigrationRefill {
    fn from(value: crate::output_selection::MigrationSourceRefill) -> Self {
        match value {
            crate::output_selection::MigrationSourceRefill::LastRemaining => Self::LastRemaining,
            crate::output_selection::MigrationSourceRefill::MostRecentlyUsed => {
                Self::MostRecentlyUsed
            }
        }
    }
}

/// Pure whole-workspace migration refusal reasons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationRefusal {
    SharedMode,
    UnknownOutput,
    SameOutput,
    UnknownWorkspace,
    OutOfScope,
    DuplicateTarget,
    TargetCurrentUnknown,
}

/// Pure whole-workspace migration inputs: move one live backing id from
/// the source scope to the target scope.
///
/// `live` is the global live id set; `source_current` is the source's live
/// current view when readable (a still-scoped live current is always kept
/// as the refill); `previous_before` is the snapshotted per-output previous
/// id for `MostRecentlyUsed` refill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationRequest {
    pub mode: WorkspaceMode,
    pub live: BTreeSet<String>,
    pub source: String,
    pub target: String,
    pub workspace: String,
    pub target_current: String,
    pub source_current: Option<String>,
    pub previous_before: Option<String>,
    pub refill: MigrationRefill,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationPlan {
    /// Move one live backing id from the source scope to the target scope,
    /// inserted immediately after the target's live current. The target
    /// prior workspace stays listed and hidden. Map-only: native views and
    /// lifecycle converge on the caller.
    pub moved_id: String,
    pub source: String,
    pub target: String,
    pub insert_after: String,
    /// Source refill id, or `None` when the source keeps no workspace
    /// (ordinary trailing lifecycle converges later; nothing recreates).
    pub refill: Option<String>,
    /// Whether a source-scope previous entry naming the moved id must be
    /// invalidated (1.3/1.5 history rule).
    pub invalidate_previous_in_source: bool,
}

/// Plan a whole-workspace migration over scoped assignments.
pub fn plan_migration(
    mapping: &BTreeMap<String, Vec<String>>,
    request: &MigrationRequest,
) -> Result<MigrationPlan, MigrationRefusal> {
    let mode = request.mode;
    let live = &request.live;
    let source = request.source.as_str();
    let target = request.target.as_str();
    let workspace = request.workspace.as_str();
    let target_current = request.target_current.as_str();
    let source_current = request.source_current.as_deref();
    let previous_before = request.previous_before.as_deref();
    let refill = request.refill;
    if mode == WorkspaceMode::Shared {
        return Err(MigrationRefusal::SharedMode);
    }
    if source == target {
        return Err(MigrationRefusal::SameOutput);
    }
    let source_list = mapping.get(source).ok_or(MigrationRefusal::UnknownOutput)?;
    let target_list = mapping.get(target).ok_or(MigrationRefusal::UnknownOutput)?;
    if !live.contains(workspace) {
        return Err(MigrationRefusal::UnknownWorkspace);
    }
    if !source_list.iter().any(|id| id == workspace) {
        return Err(MigrationRefusal::OutOfScope);
    }
    if target_list.iter().any(|id| id == workspace) {
        return Err(MigrationRefusal::DuplicateTarget);
    }
    if target_current == workspace
        || !live.contains(target_current)
        || !target_list.iter().any(|id| id == target_current)
    {
        return Err(MigrationRefusal::TargetCurrentUnknown);
    }
    let ring: Vec<String> = source_list
        .iter()
        .filter(|id| id.as_str() != workspace && live.contains(id.as_str()))
        .cloned()
        .collect();
    let refill_id = match source_current {
        Some(current) if ring.iter().any(|id| id == current) => Some(current.to_owned()),
        _ => match refill {
            MigrationRefill::MostRecentlyUsed => match previous_before {
                Some(prev) if ring.iter().any(|id| id == prev) => Some(prev.to_owned()),
                _ => ring.last().cloned(),
            },
            MigrationRefill::LastRemaining => ring.last().cloned(),
        },
    };
    Ok(MigrationPlan {
        moved_id: workspace.to_owned(),
        source: source.to_owned(),
        target: target.to_owned(),
        insert_after: target_current.to_owned(),
        refill: refill_id,
        invalidate_previous_in_source: previous_before == Some(workspace),
    })
}

/// Apply a [`MigrationPlan`] to a scoped assignment.
#[must_use]
pub fn apply_migration(
    mapping: &BTreeMap<String, Vec<String>>,
    plan: &MigrationPlan,
) -> BTreeMap<String, Vec<String>> {
    let mut next = mapping.clone();
    if let Some(source) = next.get_mut(&plan.source) {
        source.retain(|id| id != &plan.moved_id);
    }
    let target = next.entry(plan.target.clone()).or_default();
    if !target.iter().any(|id| id == &plan.moved_id) {
        match target.iter().position(|id| id == &plan.insert_after) {
            Some(at) => target.insert(at + 1, plan.moved_id.clone()),
            None => target.push(plan.moved_id.clone()),
        }
    }
    next
}

/// Build scoped trailing facts for [`workspace::plan_trailing`] from one
/// scope's ring: empty means unoccupied, visible from the observed view
/// set, retained covers displaced plus transaction-retained ids. Sticky
/// all-desktop windows never occupy a backing id and stay out of
/// `occupied`.
#[must_use]
pub fn scoped_trailing_facts(
    ring: &[String],
    visible: &BTreeSet<String>,
    occupied: &BTreeSet<String>,
    retained: &BTreeSet<String>,
) -> Vec<WorkspaceFacts> {
    ring.iter()
        .map(|id| WorkspaceFacts {
            empty: !occupied.contains(id),
            visible: visible.contains(id),
            occupied: occupied.contains(id),
            retained: retained.contains(id),
        })
        .collect()
}
