//! Internal synchronous report-transaction context borrowing immutable
//! connection/policy state and prior published transfer evidence over a
//! mutable candidate [`crate::world_engine::WorldState`].

use std::collections::BTreeMap;

use crate::directional::{OutputId, WindowId};
use crate::session::DomainKey;
use crate::world_connection_state::WorldConnectionState;
use crate::world_diagnostics::{
    DiagnosticKind, DiagnosticSink, diag_id, emit_trace, format_bounded_failed, reborrow_sink,
    trace_enabled,
};
use crate::world_engine::WorldState;
use crate::world_report::{
    OperationEvent, OperationKind, SwitchEvent, TilingMode, TransferTargetV4, WorldReplyV4,
};
use crate::world_selection::PendingSelection;

/// Provisional state owned by exactly one report transaction.
///
/// These carriers are populated and drained inside the same accepted run's
/// transaction: command dispatch stages a selection for publication to freeze,
/// settlement defers minimized slots to forget, and outcome pruning buffers
/// trace-only dropped rows until the candidate passes every outbound gate.
/// They are never persisted on [`WorldState`](crate::world_engine::WorldState)
/// or `SettlementState`, so an empty transaction pays no heap allocation and
/// no scratch can survive into the next reply.
#[derive(Debug, Clone, Default)]
pub(crate) struct TransactionScratch {
    pub(crate) pending_forget: Vec<(DomainKey, WindowId)>,
    pub(crate) fresh_crossings: BTreeMap<WindowId, DomainKey>,
    pub(crate) fresh_command_windows: std::collections::BTreeSet<WindowId>,
    pub(crate) fresh_state_windows: std::collections::BTreeSet<WindowId>,
    pub(crate) placed_births: std::collections::BTreeSet<WindowId>,
    pub(crate) pending_selection: Option<PendingSelection>,
    pub(crate) active_focus_destination: Option<(u64, WindowId, DomainKey)>,
    /// A workspace click latched its display active this run; the same
    /// run's genuine-focus latch (staged before the click) must not
    /// overwrite it. Per-run scratch: the next report latches genuine
    /// focus normally again.
    pub(crate) click_output_latched: bool,
    /// Command whose provisional selection was pruned before its focus could publish.
    pub(crate) pruned_selection_command: Option<u64>,
    /// Windows whose pending focus an accepted send without follow
    /// cancelled this run (User 2026-12-25). The batch success tail
    /// consumes the list per command to drop their not-yet-drained
    /// same-batch focus effects; refusal rollback restores it with the
    /// pre-command image, so a refused send records nothing.
    pub(crate) send_cancelled_focus: Vec<WindowId>,
    /// A keyboard selection this batch landed on an empty workspace:
    /// no window is focused until a later focus effect supersedes it.
    /// Per-run scratch only; the next report seeds normally.
    pub(crate) empty_selection_focus_decision: bool,
    pub(crate) pending_policy_selections: Vec<PendingSelection>,
    /// Retention-widened return view flights minted this report: the
    /// settlement hold for same-report policy flights applies only to
    /// these (see `settle_retained_views`); displacement flights settle
    /// exactly as before the widening.
    pub(crate) return_policy_view_ops: Vec<String>,
    pub(crate) staged_dropped_operations: BTreeMap<(WindowId, OperationKind), OperationEvent>,
    pub(crate) staged_dropped_switches: BTreeMap<OutputId, SwitchEvent>,
    pub(crate) release_unrelated_roster_frames: bool,
    pub(crate) primary_only_role_changed: bool,
    /// Static native pairs first bound (or rebound) by this report.
    pub(crate) static_bindings_changed: Vec<OutputId>,
    /// GN4: `(output, logical)` pairs a non-sticky fact places a
    /// window on, captured pre-prune so the occupancy fence
    /// survives binding deletion. Incoherent pairs (fact native
    /// absent from the order) hold the prune.
    pub(crate) gn4_occupied: std::collections::BTreeSet<(String, String)>,
    /// GN4: `(output, logical)` pairs the dynamic-roster prune
    /// actually removed this capture. Transfer, selection, and
    /// pending-focus retirement key off this set so work naming a
    /// pruned row never publishes.
    pub(crate) gn4_pruned: std::collections::BTreeSet<(String, String)>,
    /// Swap parent operations whose migration leg rolled back this
    /// report. The rollback is the only event that retires the swap's
    /// parent View flight: recorded here so the View retires whether
    /// it was already settled into `keep` (removed by the rollback)
    /// or is processed later in the same pass (dropped on this
    /// record), with no dependence on retained-vector order. Arrival
    /// records nothing: the view-proof lane owns View retirement.
    pub(crate) swap_rollbacks: std::collections::BTreeSet<String>,
    /// Retained views at this pass's migration-settlement entry,
    /// before any leg's rollback writes its restore or fallback
    /// view. Swap rollback guards read this snapshot: an
    /// intermediate fallback written by a sibling leg in the same
    /// pass is settlement's own doing, never a newer selection
    /// owning the output.
    pub(crate) swap_guard_views: std::collections::BTreeMap<String, String>,
    /// Fallback views published by swap legs rolling back this
    /// pass, keyed by (parent swap operation, peer leg's source
    /// output). Applied to the still-live peer flights when the
    /// pass's retained list is reassembled, so a later report's
    /// guard reads the stamp on the flight itself.
    pub(crate) swap_peer_fallbacks: std::collections::BTreeMap<(String, String), String>,
}

impl TransactionScratch {
    /// Emit and clear trace-only Q2 dropped outcome diagnostics at actual
    /// final publication/adoption, correlated to the final published reply's
    /// `(gen, req, rev, obs)` (zero cost when `sink` is absent or disabled;
    /// the staged buffers are still drained).
    pub(crate) fn emit_staged_dropped_settlement_trace(
        &mut self,
        mut sink: Option<&mut dyn DiagnosticSink>,
        reply: &WorldReplyV4,
    ) {
        if !trace_enabled(reborrow_sink(&mut sink)) {
            self.staged_dropped_operations.clear();
            self.staged_dropped_switches.clear();
            return;
        }
        let gen_str = diag_id(&reply.core_generation);
        let req_str = diag_id(&reply.request_id);
        let rev = reply.state_revision;
        let obs = reply.based_on_observation_seq;
        for event in self.staged_dropped_operations.values() {
            emit_trace(
                reborrow_sink(&mut sink),
                DiagnosticKind::SettlementTrace,
                &format!(
                    "omnitiler:core:trace ev=operation-settled-dropped gen={} req={} rev={} obs={} win={} kind={} op={} outcome={} cause={}",
                    gen_str,
                    req_str,
                    rev,
                    obs,
                    diag_id(&event.window.0),
                    event.kind.as_str(),
                    diag_id(&event.operation_id),
                    event.outcome.as_str(),
                    event.cause.as_deref().map_or("-", diag_id),
                ),
            );
        }
        for event in self.staged_dropped_switches.values() {
            let (failed_shown, omitted) = format_bounded_failed(&event.failed);
            if omitted > 0 {
                emit_trace(
                    reborrow_sink(&mut sink),
                    DiagnosticKind::SettlementTrace,
                    &format!(
                        "omnitiler:core:trace ev=switch-settled-dropped gen={} req={} rev={} obs={} out={} op={} outcome={} focus={} fallback={} failed={} failedOmitted={}",
                        gen_str,
                        req_str,
                        rev,
                        obs,
                        diag_id(&event.output.0),
                        diag_id(&event.operation_id),
                        event.outcome.as_str(),
                        event.focus.as_str(),
                        event.fallback,
                        failed_shown,
                        omitted,
                    ),
                );
            } else {
                emit_trace(
                    reborrow_sink(&mut sink),
                    DiagnosticKind::SettlementTrace,
                    &format!(
                        "omnitiler:core:trace ev=switch-settled-dropped gen={} req={} rev={} obs={} out={} op={} outcome={} focus={} fallback={} failed={}",
                        gen_str,
                        req_str,
                        rev,
                        obs,
                        diag_id(&event.output.0),
                        diag_id(&event.operation_id),
                        event.outcome.as_str(),
                        event.focus.as_str(),
                        event.fallback,
                        failed_shown,
                    ),
                );
            }
        }
        self.staged_dropped_operations.clear();
        self.staged_dropped_switches.clear();
    }
}

/// Synchronous execution context for one admitted report or staged census.
/// Borrows immutable connection/policy and prior published transfer evidence;
/// mutates only the candidate [`WorldState`] and its own
/// [`TransactionScratch`].
pub(crate) struct WorldTransaction<'a> {
    pub(crate) connection: &'a WorldConnectionState,
    pub(crate) prev_reply_transfers: &'a [TransferTargetV4],
    pub(crate) world: &'a mut WorldState,
    pub(crate) scratch: TransactionScratch,
    /// Optional per-run diagnostic sink (see
    /// [`crate::world_diagnostics`]); `None` pays zero diagnostic cost.
    pub(crate) diagnostics: Option<&'a mut dyn DiagnosticSink>,
}

impl<'a> WorldTransaction<'a> {
    /// Each transaction owns an empty scratch: nested sticky candidates
    /// stage a separate provisional state and never inherit or publish the
    /// outer transaction's carriers.
    #[must_use]
    pub(crate) fn new(
        connection: &'a WorldConnectionState,
        prev_reply_transfers: &'a [TransferTargetV4],
        world: &'a mut WorldState,
    ) -> Self {
        Self::new_with_diagnostics(connection, prev_reply_transfers, world, None)
    }

    /// Transaction carrying the run's diagnostic sink; trace helpers gate
    /// formatting on it, so a `None` or disabled sink pays zero cost.
    #[must_use]
    pub(crate) fn new_with_diagnostics(
        connection: &'a WorldConnectionState,
        prev_reply_transfers: &'a [TransferTargetV4],
        world: &'a mut WorldState,
        diagnostics: Option<&'a mut dyn DiagnosticSink>,
    ) -> Self {
        Self {
            connection,
            prev_reply_transfers,
            world,
            scratch: TransactionScratch::default(),
            diagnostics,
        }
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.connection.initial_settings_accepted && self.world.ready_latched
    }

    pub(crate) fn logical_outputs(&self) -> Vec<String> {
        self.world.logical_outputs()
    }

    pub(crate) fn logical_ring(&self, output: &str) -> Vec<String> {
        self.world.logical_ring(output)
    }

    pub(crate) fn logical_view(&self, output: &str) -> Option<String> {
        self.world.logical_view(output)
    }

    pub(crate) fn logical_tiling(&self, output: &str, workspace: &str) -> TilingMode {
        self.world.logical_tiling(output, workspace)
    }

    pub(crate) fn logical_members(&self, output: &str, workspace: &str) -> Vec<WindowId> {
        self.world.logical_members(output, workspace)
    }

    pub(crate) fn adapter_homing(&self, window: &WindowId) -> Option<(String, String)> {
        self.world.adapter_homing(window)
    }
}
