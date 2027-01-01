//! Owned native-settlement substate for [`crate::world_engine::WorldState`].
//!
//! Holds correlated native transfer, float, state, clear, born, creation, and
//! frame evidence, native workspace bindings, visibility/selection evidence,
//! and retained operation/switch outcomes. Logical workspace facts live
//! separately in [`crate::world_workspace_state::WorkspaceState`], and runtime
//! composed maximize lives separately on `WorldState`.

use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId};
use crate::geometry::Rect;
use crate::world_attempts::{ConsumedFrameWatermark, PropertyAttempt};
use crate::world_frames::{FrameBurst, FrameMemory, LearnedMin};
use crate::world_report::{
    AttemptOutcome, NativeCreationAttempt, OperationEvent, OperationKind, StateProperty,
    SwitchEvent, TransferKind, TransferTarget,
};
use crate::world_selection::{RetainedSelection, SelectionScope, SelectionTarget};
use crate::world_state::RetainedStateBinding;

/// Maximum superseded published predecessors retained per in-flight window
/// transfer. Eight exceeds the simultaneous in-flight window moves of the
/// single-flight/synchronous adapters and bounds clone/correlation cost.
/// Overflow still fences A->B->A equality until the latest move is consumed
/// and its immediate call source or arrival is established.
pub(crate) const MAX_MEMBER_PREDECESSORS: usize = 8;

pub(crate) fn push_bounded_member_predecessor<T>(
    predecessors: &mut Vec<T>,
    next: T,
    same_destination: impl Fn(&T, &T) -> bool,
    evidenced: impl Fn(&T) -> bool,
) -> bool {
    if let Some(index) = predecessors
        .iter()
        .position(|held| same_destination(held, &next))
    {
        if !evidenced(&predecessors[index]) || evidenced(&next) {
            predecessors.remove(index);
            predecessors.push(next);
        }
        return false;
    }
    let overflowed = predecessors.len() == MAX_MEMBER_PREDECESSORS;
    if overflowed {
        let evict = predecessors
            .iter()
            .position(|held| !evidenced(held))
            .unwrap_or(0);
        predecessors.remove(evict);
    }
    predecessors.push(next);
    overflowed
}

/// Keep the oldest published operation (which may still owe its receipt)
/// and recent correlations, without fencing on unevidenced publications.
const MAX_VIEW_PREDECESSORS: usize = 8;

#[derive(Debug, Clone)]
pub(crate) struct ViewPredecessor {
    pub(crate) operation_id: String,
    pub(crate) target_workspace: String,
    pub(crate) detached_destination: Option<crate::world_report::DetachedDestination>,
    pub(crate) attempt: Option<PropertyAttempt>,
}

/// A follow that superseded an output's Views, registered at its mint
/// (send, gesture pair drop, or directional move). It outlives its
/// `Window` flight, which may settle before the Desktop current catches
/// up, so the follow can still retire the output's predecessor list.
/// Only ever created at a mint and removed by supersession or proof:
/// settlement never derives or recreates it.
#[derive(Debug, Clone)]
pub(crate) struct ViewFollow {
    pub(crate) operation_id: String,
    pub(crate) target_workspace: String,
    /// Latched only when the follow's own `Window` flight retired on
    /// confirmed arrival (raw post proof or fresh receipt proof).
    pub(crate) arrived: bool,
}

impl ViewPredecessor {
    pub(crate) fn matches(&self, output: &OutputId, attempt: &PropertyAttempt) -> bool {
        attempt.as_view().is_some_and(|view| {
            crate::world_attempts::view_evidence_matches(
                view,
                &self.operation_id,
                output,
                &self.target_workspace,
            )
        })
    }
}

/// At most three retries across distinct recovery edges per lifetime or
/// identical refused roster baseline. A permanently refusing host is not
/// fought indefinitely, and a steady capture never authorizes a retry.
pub(crate) const MAX_LIFETIME_RECOVERY_RETRIES: u8 = 3;

/// Typed identity of one GlobalUnique swap migration leg: the
/// swap's parent operation (whose `View` flight a rollback may
/// revoke), the parent `View`'s target output and workspace, and
/// the peer workspace swapped into this flight's source output.
/// Rollback guards compare the retained view each output shows
/// now with the view this swap committed there (this leg's target
/// workspace on the target output, the peer workspace on the
/// source output): a different shown view is a still-valid newer
/// selection, while the committed view itself proves nothing
/// newer stands, however the output got back to it. Ordinary
/// transfers carry no swap fact; settlement never derives swap
/// identity from operation-id spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SwapFlight {
    pub(crate) parent_op: String,
    pub(crate) parent_target_output: OutputId,
    pub(crate) parent_target_workspace: String,
    pub(crate) peer_workspace: String,
    /// View the peer leg's rollback published on this leg's source
    /// output while this leg was still in flight (an earlier
    /// report). That exact view is settlement's own fallback,
    /// never a newer selection owning the output. Stamped onto
    /// this flight by the peer rollback; `None` until then.
    pub(crate) peer_rollback_view_on_source: Option<String>,
    pub(crate) peer_rollback: SwapPeerRollback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SwapPeerRollback {
    OwnFlight,
    /// The sole leg restores its empty peer to this original ring index.
    Empty(Option<usize>),
    /// A later committed move owns the peer, even if it has returned here.
    Superseded,
}

/// Retained transfer plus the source homing needed for shielding and
/// settlement. The reply projects only the [`TransferTarget`]. Policy
/// transfers (hotplug displacement/return member moves) share the exact
/// settlement/shielding path as command transfers; their target rows may
/// name live-but-not-yet-observed homings, which hold when unresolvable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RetainedTransfer {
    pub(crate) target: TransferTarget,
    /// Explicit original command correlation for the v4 transfer lane
    /// (`TransferTargetV4.command_seq`): `Some` from command constructors
    /// (continuation children inherit the originating sequence even when a
    /// later report carries a different sequence), `None` on policy,
    /// commandless, and gesture work. Never inferred from operation-id
    /// spelling at projection time.
    pub(crate) command_seq: Option<u64>,
    /// True for hotplug policy member moves; false for command transfers.
    pub(crate) policy: bool,
    pub(crate) fresh_placement: bool,
    pub(crate) source_output: OutputId,
    pub(crate) source_workspace: String,
    /// Outstanding whole-workspace migration members: the relocated member
    /// set awaiting arrival at the target homing. Empty for every other
    /// transfer kind.
    pub(crate) members: Vec<WindowId>,
    /// Expected source-refill logical view for a Migration, stored at commit
    /// so settlement survives early refill-child settlement.
    pub(crate) migration_refill: Option<String>,
    /// Explicit parent operation id for a migration refill child (`View`
    /// transfer), correlated in core without parsing token spelling.
    pub(crate) migration_parent_op: Option<String>,
    /// True when a Migration committed with zero members (originally empty).
    pub(crate) migration_initial_empty: bool,
    /// Source ring index of the migrated id at commit, for refusal
    /// rollback position restore (never wraps; clamped on reinsert).
    pub(crate) migration_source_index: Option<usize>,
    /// Core views at commit for refusal rollback reconciliation.
    pub(crate) migration_source_view: Option<String>,
    pub(crate) migration_target_view: Option<String>,
    /// Latched terminal migration outcome (proven refusal or external
    /// supersession) retained under the operation identity after its raw
    /// attempt row is acknowledged.
    pub(crate) migration_terminal: Option<AttemptOutcome>,
    /// Issuing selection revision for a native-free migration binding
    /// (`pending.rev` at commit, `None` on the legacy host-owned route).
    pub(crate) migration_selection_rev: Option<u64>,
    /// Latest exact-correlated canonical membership evidence staged BEFORE any
    /// readability hold (window transfer) or per-member map (migration parent).
    pub(crate) pending_member: Option<PropertyAttempt>,
    /// Superseded published window-transfer correlations plus canonical
    /// evidence, never native authority.
    pub(crate) member_predecessors: Vec<(TransferTarget, Option<PropertyAttempt>)>,
    /// Latched when [`MAX_MEMBER_PREDECESSORS`] evicts a predecessor whose
    /// execution is still unknown: the A->B->A fence must outlive the bounded
    /// list until the latest transfer is consumed.
    pub(crate) predecessor_overflowed: bool,
    /// Per-member latest canonical evidence for a migration parent, keyed by
    /// member window.
    pub(crate) pending_members: BTreeMap<WindowId, PropertyAttempt>,
    /// Latest exact-correlated canonical view evidence for the owning phase.
    pub(crate) pending_view: Option<PropertyAttempt>,
    /// Frozen detached destination of one eligible standalone explicit
    /// selection view flight: the exact target surface plus the intended
    /// member the adapter was granted. `None` on every other flight
    /// (policy, swap, refill, follow, migration, capability-false host).
    pub(crate) detached_destination: Option<crate::world_report::DetachedDestination>,
    /// Typed GlobalUnique swap identity: `Some` only on swap
    /// migration legs. The swap's parent `View` flight carries
    /// `None` here; only these legs name it.
    pub(crate) swap: Option<SwapFlight>,
}

impl RetainedTransfer {
    pub(crate) fn fresh(
        operation_id: String,
        window: WindowId,
        source: crate::session::DomainKey,
        target: crate::session::DomainKey,
    ) -> Self {
        Self {
            target: TransferTarget {
                operation_id,
                kind: TransferKind::Window(window),
                target_output: target.output,
                target_workspace: target.workspace.0,
                follow: false,
                held: false,
            },
            policy: false,
            fresh_placement: true,
            command_seq: None,
            source_output: source.output,
            source_workspace: source.workspace.0,
            members: Vec::new(),
            migration_refill: None,
            migration_parent_op: None,
            migration_initial_empty: false,
            migration_source_index: None,
            migration_source_view: None,
            migration_target_view: None,
            migration_terminal: None,
            migration_selection_rev: None,
            pending_member: None,
            member_predecessors: Vec::new(),
            predecessor_overflowed: false,
            pending_members: BTreeMap::new(),
            pending_view: None,
            detached_destination: None,
            swap: None,
        }
    }
}

/// Retained explicit float-placement target: one outstanding authorized
/// frame per window, keyed by the stable command operation identity
/// (`op-<cmdSeq>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RetainedFloat {
    pub(crate) operation_id: String,
    pub(crate) command_seq: u64,
    pub(crate) window: WindowId,
    pub(crate) target: Rect,
    pub(crate) source: Option<Rect>,
    pub(crate) output: OutputId,
    pub(crate) workspace: String,
    pub(crate) pending: Option<PropertyAttempt>,
}

/// Retained host-owned native creation: one outstanding core-owned
/// authorization for the adapter to create exactly one native desktop for
/// one logical workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RetainedNativeCreation {
    pub(crate) operation_id: String,
    pub(crate) logical_workspace: String,
    pub(crate) target_output: OutputId,
    pub(crate) order_before: Vec<String>,
    pub(crate) minted_ms: u64,
    pub(crate) pending: Option<NativeCreationAttempt>,
    pub(crate) ambiguous: bool,
}

/// Settled Above ownership/latch policy retained across a lifecycle
/// rebind, detached from any retired target, stamp, or receipt. Written
/// only by lifecycle retirement from terminal bindings. Ordinary
/// reconciliation consults it as real policy: owned entries latch on an
/// external clear (never an unasked reacquire), mint a fresh false
/// release when the window tiles or its scope suspends, and are consumed
/// by that mint; latched entries block reacquisition until the native
/// preowned-above reset. Entries drop when the lifetime leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AbovePolicy {
    pub(crate) home: crate::session::DomainKey,
    pub(crate) owned: bool,
    pub(crate) latched: bool,
}

/// Physical history only for workspaces moved again before membership settled.
#[derive(Debug, Clone, Default)]
pub(crate) struct MigrationLineage {
    pub(crate) baselines: BTreeMap<WindowId, OutputId>,
    pub(crate) predecessors: BTreeMap<WindowId, Vec<(String, OutputId, MigrationPredecessor)>>,
    pub(crate) former_sources: BTreeSet<OutputId>,
}

#[derive(Debug, Clone)]
pub(crate) enum MigrationPredecessor {
    Published,
    Called,
    Landed(OutputId),
}

#[derive(Debug, Clone)]
pub(crate) struct SettlementState {
    pub(crate) retained: Vec<RetainedTransfer>,
    pub(crate) migration_lineages: BTreeMap<String, MigrationLineage>,
    pub(crate) retained_floats: Vec<RetainedFloat>,
    pub(crate) retained_states: BTreeMap<(WindowId, StateProperty), RetainedStateBinding>,
    /// Settled Above policy surviving lifecycle retirement; empty on
    /// every ordinary (non-retention) path.
    pub(crate) above_policy: BTreeMap<WindowId, AbovePolicy>,
    pub(crate) recovery_epoch: u64,
    /// Only windows that spent an Above recovery attempt need a counter.
    /// Survives replacement of the Above binding, not the window lifetime.
    pub(crate) above_recovery_retries: BTreeMap<WindowId, u8>,
    pub(crate) born_seq: u64,
    pub(crate) born_attempted: BTreeSet<WindowId>,
    pub(crate) born_held_fullscreen: BTreeSet<WindowId>,
    pub(crate) born_floating_first: BTreeSet<WindowId>,
    pub(crate) born_seen_nonfullscreen: BTreeSet<WindowId>,
    pub(crate) born_keep_overlay: BTreeSet<WindowId>,
    pub(crate) frames: BTreeMap<WindowId, FrameMemory>,
    /// Per-window `attempt_id` replay watermark and latest qualifying timed
    /// float self-echo target.
    pub(crate) consumed_frames: BTreeMap<WindowId, ConsumedFrameWatermark>,
    pub(crate) frame_bursts: BTreeMap<WindowId, FrameBurst>,
    pub(crate) learned_mins: BTreeMap<WindowId, LearnedMin>,
    pub(crate) native_creation_seq: u64,
    pub(crate) retained_creations: Vec<RetainedNativeCreation>,
    pub(crate) pending_source_releases: Vec<(String, String)>,
    /// Typed coherent physical view last retained per output, for selector
    /// echo comparison and detached return proof. Detached entries name the
    /// physical surface; native entries name the native desktop (translated
    /// to a logical workspace by consumers when needed).
    pub(crate) last_views: BTreeMap<OutputId, crate::world_report::ViewRef>,
    pub(crate) view_predecessors: BTreeMap<OutputId, Vec<ViewPredecessor>>,
    /// Latest follow per output with a predecessor list; never outlives it.
    pub(crate) view_follows: BTreeMap<OutputId, ViewFollow>,
    pub(crate) native_map: BTreeMap<(String, String), String>,
    pub(crate) retired_natives: BTreeMap<(String, String), String>,
    pub(crate) shared_roster: crate::world_roster::RosterState,
    pub(crate) operation_settled: BTreeMap<(WindowId, OperationKind), OperationEvent>,
    pub(crate) switch_settled: BTreeMap<OutputId, SwitchEvent>,
    pub(crate) selection_targets: BTreeMap<WindowId, SelectionTarget>,
    /// Retained level-triggered visibility authorizations
    /// (`levelTriggeredVisibility` only): one entry per window holding
    /// the home/shown pair last granted and its minting revision, so
    /// repeated publications republish the same revision until the
    /// desired pair changes (ordinary observation revisions never
    /// renew a grant).
    pub(crate) level_targets: BTreeMap<WindowId, SelectionTarget>,
    /// Per-lifetime level revision floor: the last pair stamped into
    /// `level_targets` with its revision, retained across the prunes
    /// that drop `level_targets` entries (homing change, lost output)
    /// so a vacant restamp can never reuse a spent revision for a
    /// different pair or go backwards. Dropped only with the lifetime
    /// (explicit close / retention reset), and deliberately not
    /// consulted by workspace-id collision checks: a stale home here
    /// must not keep a workspace row alive.
    pub(crate) level_high_water: BTreeMap<WindowId, SelectionTarget>,
    pub(crate) retained_selection: BTreeMap<OutputId, RetainedSelection>,
    pub(crate) selection_scopes: BTreeMap<OutputId, SelectionScope>,
}

impl Default for SettlementState {
    fn default() -> Self {
        Self::new()
    }
}

impl SettlementState {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            retained: Vec::new(),
            migration_lineages: BTreeMap::new(),
            retained_floats: Vec::new(),
            retained_states: BTreeMap::new(),
            above_policy: BTreeMap::new(),
            recovery_epoch: 0,
            above_recovery_retries: BTreeMap::new(),
            born_seq: 0,
            born_attempted: BTreeSet::new(),
            born_held_fullscreen: BTreeSet::new(),
            born_floating_first: BTreeSet::new(),
            born_seen_nonfullscreen: BTreeSet::new(),
            born_keep_overlay: BTreeSet::new(),
            frames: BTreeMap::new(),
            consumed_frames: BTreeMap::new(),
            frame_bursts: BTreeMap::new(),
            learned_mins: BTreeMap::new(),
            native_creation_seq: 0,
            retained_creations: Vec::new(),
            pending_source_releases: Vec::new(),
            last_views: BTreeMap::new(),
            view_predecessors: BTreeMap::new(),
            view_follows: BTreeMap::new(),
            native_map: BTreeMap::new(),
            retired_natives: BTreeMap::new(),
            shared_roster: crate::world_roster::RosterState::default(),
            operation_settled: BTreeMap::new(),
            switch_settled: BTreeMap::new(),
            selection_targets: BTreeMap::new(),
            level_targets: BTreeMap::new(),
            level_high_water: BTreeMap::new(),
            retained_selection: BTreeMap::new(),
            selection_scopes: BTreeMap::new(),
        }
    }

    /// Clear one output's predecessor list and its follow record
    /// together: a follow never outlives its predecessor list, and a
    /// cleared list must not keep a stale follow able to retire a
    /// later list.
    pub(crate) fn clear_view_predecessors(&mut self, output: &OutputId) {
        self.view_predecessors.remove(output);
        self.view_follows.remove(output);
    }

    pub(crate) fn retain_view_predecessor(&mut self, old: RetainedTransfer) {
        let entries = self
            .view_predecessors
            .entry(old.target.target_output)
            .or_default();
        let next = ViewPredecessor {
            operation_id: old.target.operation_id,
            target_workspace: old.target.target_workspace,
            detached_destination: old.detached_destination,
            attempt: old.pending_view,
        };
        if entries.len() == MAX_VIEW_PREDECESSORS {
            // Pin slot zero, prefer dropping an unevidenced operation, and
            // always save the latest identity for its possible late receipt.
            let index = entries[1..]
                .iter()
                .position(|entry| entry.attempt.is_none())
                .map_or(1, |index| index + 1);
            entries.remove(index);
        }
        entries.push(next);
    }

    #[must_use]
    pub(crate) fn retained_transfer_footprint(&self) -> usize {
        let mut total: usize = 0;
        for retained in &self.retained {
            match &retained.target.kind {
                TransferKind::Window(_) => total = total.saturating_add(1),
                TransferKind::Migration => {
                    total = total.saturating_add(retained.members.len());
                }
                TransferKind::View => {}
            }
        }
        total
    }

    #[must_use]
    pub(crate) fn pending_operation_id(
        &self,
        window: &WindowId,
        kind: OperationKind,
    ) -> Option<&str> {
        match kind {
            OperationKind::Clear => self
                .retained_states
                .get(&(window.clone(), StateProperty::Maximized))
                .and_then(|binding| match binding.clear_meta() {
                    Some(crate::world_state::ClearProvenance::Directional(meta)) => {
                        Some(meta.operation_id.as_str())
                    }
                    Some(crate::world_state::ClearProvenance::Born(meta)) => {
                        Some(meta.operation_id.as_str())
                    }
                    None => None,
                }),
            OperationKind::Float => self
                .retained_floats
                .iter()
                .find(|retained| &retained.window == window)
                .map(|retained| retained.operation_id.as_str())
                .or_else(|| {
                    self.retained_states
                        .get(&(window.clone(), StateProperty::Maximized))
                        .and_then(|binding| match binding.clear_meta() {
                            Some(crate::world_state::ClearProvenance::Directional(meta))
                                if meta.float_route =>
                            {
                                Some(meta.operation_id.as_str())
                            }
                            _ => None,
                        })
                }),
        }
    }
}
