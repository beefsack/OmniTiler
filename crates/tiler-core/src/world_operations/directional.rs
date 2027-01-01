//! Cross-output directional pair operations: core-topology-derived pair
//! preparation and the typed pair move/focus settlement, split from
//! [`crate::world_operations`] for source size. Same inherent `impl`
//! ownership as the parent module; operation paths unchanged.

use std::collections::{BTreeMap, BTreeSet};

use super::{OPAQUE_ID_MESSAGE, PairOperationInputs, reject_pair_operation_failure};
use crate::boundary::CoreCommand;
use crate::bounds::is_opaque_id;
use crate::directional::{Direction, OutputId, SameAxisMove, WindowId};
use crate::seed::EngineWindow;
use crate::session::{DomainKey, OutputDomain};
use crate::world_commands::CommandApplied;
use crate::world_engine::{
    KIND_OPERATION, KIND_SCOPE_HELD, MSG_OPERATION, MSG_SCOPE_HELD, RetainedTransfer,
};
use crate::world_layout::{PairMoveOutcome, PairOperationContext};
use crate::world_report::{OneShotEffect, TransferKind, TransferTarget};
use crate::world_transaction::WorldTransaction;

impl WorldTransaction<'_> {
    /// Cross-output directional move through the core-derived pair.
    /// Moves resolve the target through the windowed FULL selector
    /// (centre/span/left-top with reciprocal existence) unless the caller
    /// pins a dispatch-selected target, which validates against fresh
    /// topology without re-ranking the mover frame. The source is the
    /// window's homing domain; the target resolves solely to the target
    /// output's current view. No resolvable target or no readable target
    /// refuses without mutation: a cross-output request never silently
    /// runs as a local move. Unreadable topology refuses.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn operation_directional(
        &mut self,
        _issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        command: &CoreCommand,
        window: &WindowId,
        direction: Direction,
        pinned_target: Option<&OutputId>,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let window_id = window.clone();
        let Some(source_row) = by_id.get(&window_id) else {
            return CommandApplied::Rejected {
                kind: KIND_OPERATION,
                message: MSG_OPERATION,
            };
        };
        let source_key = DomainKey {
            output: source_row.output.clone(),
            workspace: source_row.workspace.clone(),
        };
        if held_scopes.contains(&source_key) {
            return CommandApplied::Rejected {
                kind: KIND_SCOPE_HELD,
                message: MSG_SCOPE_HELD,
            };
        }
        match command {
            CoreCommand::Move {
                cross_output_transfer,
                same_axis_move,
                ..
            } => self.run_pair_move_typed(
                command_seq,
                &window_id,
                direction,
                *cross_output_transfer,
                *same_axis_move,
                pinned_target,
                by_id,
                held_scopes,
            ),
            _ => CommandApplied::Rejected {
                kind: KIND_OPERATION,
                message: MSG_OPERATION,
            },
        }
    }

    /// Whether the validated reciprocal pair for `target_output` cannot
    /// be prepared because the target output's shown workspace is
    /// unreadable or held (or the topology pair no longer touches).
    /// Ordinary local directional focus/move check this before taking
    /// the cross pair so a purely local action is not refused by the
    /// next display; when no local leg applies the caller still runs
    /// the pair, which refuses - never a fallback to a hidden
    /// workspace on the target output.
    pub(super) fn directional_pair_unresolvable(
        &self,
        source_key: &DomainKey,
        direction: Direction,
        target_output: &OutputId,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> bool {
        let Some(source) = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.readable && d.key == *source_key)
        else {
            return false;
        };
        self.directional_pair_for_target(source_key, source, direction, target_output, held_scopes)
            .is_none()
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_pair_operation(
        &mut self,
        window: &WindowId,
        direction: Direction,
        is_move: bool,
        pinned_target: Option<&OutputId>,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Result<PairOperationInputs, CommandApplied> {
        let Some(source_row) = by_id.get(window) else {
            return Err(CommandApplied::Rejected {
                kind: KIND_OPERATION,
                message: MSG_OPERATION,
            });
        };
        let source_key = DomainKey {
            output: source_row.output.clone(),
            workspace: source_row.workspace.clone(),
        };
        if held_scopes.contains(&source_key) {
            return Err(CommandApplied::Rejected {
                kind: KIND_SCOPE_HELD,
                message: MSG_SCOPE_HELD,
            });
        }
        let pair = if is_move {
            if let Some(pinned) = pinned_target {
                let Some(source_report) = self
                    .world
                    .staged
                    .domains
                    .iter()
                    .find(|d| d.readable && d.key == source_key)
                else {
                    return Err(CommandApplied::Rejected {
                        kind: KIND_OPERATION,
                        message: MSG_OPERATION,
                    });
                };
                self.directional_pair_for_target(
                    &source_key,
                    source_report,
                    direction,
                    pinned,
                    held_scopes,
                )
            } else {
                match self.directional_pair_for_window(
                    &source_key,
                    direction,
                    &source_row.rect,
                    held_scopes,
                ) {
                    Ok(pair) => pair,
                    Err(_) => {
                        return Err(CommandApplied::Rejected {
                            kind: KIND_OPERATION,
                            message: MSG_OPERATION,
                        });
                    }
                }
            }
        } else {
            self.directional_pair_for(&source_key, direction, held_scopes)
        };
        let Some(((source_domain, source_key), (target_domain, target_key), target_outer, _)) =
            pair
        else {
            return Err(CommandApplied::Rejected {
                kind: KIND_OPERATION,
                message: MSG_OPERATION,
            });
        };
        let Some(source_report) = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.readable && d.key == source_key)
        else {
            return Err(CommandApplied::Rejected {
                kind: KIND_OPERATION,
                message: MSG_OPERATION,
            });
        };
        let Some(target_report) = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.readable && d.key == target_key)
        else {
            return Err(CommandApplied::Rejected {
                kind: KIND_OPERATION,
                message: MSG_OPERATION,
            });
        };
        let mut combined = self.shielded_windows(&source_key, &source_report.windows);
        combined.extend(self.shielded_windows(&target_key, &target_report.windows));
        let mut closed = source_report.closed.clone();
        closed.extend(target_report.closed.clone());
        let source_output_domain = OutputDomain {
            id: source_key.output.clone(),
            workspace: source_key.workspace.clone(),
            bounds: source_report.bounds,
            gap: source_report.gap,
            adjacent: source_domain.adjacent.clone(),
        };
        let target_output_domain = OutputDomain {
            id: target_key.output.clone(),
            workspace: target_key.workspace.clone(),
            bounds: target_report.bounds,
            gap: target_report.gap,
            adjacent: target_domain.adjacent.clone(),
        };
        let (Some(inset_source), Some(inset_target)) = (
            crate::world_engine::inset_world_domain(&source_output_domain, source_report.outer_gap),
            crate::world_engine::inset_world_domain(&target_output_domain, target_outer),
        ) else {
            return Err(CommandApplied::Rejected {
                kind: KIND_SCOPE_HELD,
                message: MSG_SCOPE_HELD,
            });
        };
        let observed_focus = self.effective_operation_focus(&source_key, &source_report.focused);
        let observed_focus = self.directional_focus(observed_focus, window)?;
        Ok((
            inset_source,
            inset_target,
            source_report.outer_gap,
            target_outer,
            observed_focus,
            combined,
            closed,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_pair_focus_typed(
        &mut self,
        command_seq: u64,
        window: &WindowId,
        direction: Direction,
        float_subject: bool,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let (
            inset_source,
            inset_target,
            source_outer_gap,
            target_outer_gap,
            observed_focus,
            combined,
            closed,
        ) = match self.prepare_pair_operation(window, direction, false, None, by_id, held_scopes) {
            Ok(prepared) => prepared,
            Err(rejected) => return rejected,
        };
        if !is_opaque_id(&window.0) {
            return CommandApplied::Rejected {
                kind: "focus-window-invalid",
                message: OPAQUE_ID_MESSAGE,
            };
        }
        let ctx = PairOperationContext {
            source_domain: &inset_source,
            target_domain: &inset_target,
            source_outer_gap,
            target_outer_gap: Some(target_outer_gap),
            observed_focus: &observed_focus,
            observed: &combined,
            closed: &closed,
        };
        match self
            .world
            .layout
            .run_directional_pair_focus(&ctx, window, direction, float_subject)
        {
            Ok(outcome) => {
                self.note_command(command_seq);
                let _ = self.record_command_focus(&outcome.to_window, held_scopes);
                CommandApplied::Effect(OneShotEffect::explicit_focus(
                    command_seq,
                    outcome.to_window,
                    self.world.state_revision + 1,
                ))
            }
            Err(err) => reject_pair_operation_failure(err),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_pair_move_typed(
        &mut self,
        command_seq: u64,
        window: &WindowId,
        direction: Direction,
        cross_output_transfer: bool,
        same_axis_move: SameAxisMove,
        pinned_target: Option<&OutputId>,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let (
            inset_source,
            inset_target,
            source_outer_gap,
            target_outer_gap,
            observed_focus,
            combined,
            closed,
        ) = match self.prepare_pair_operation(
            window,
            direction,
            true,
            pinned_target,
            by_id,
            held_scopes,
        ) {
            Ok(prepared) => prepared,
            Err(rejected) => return rejected,
        };
        if !is_opaque_id(&window.0) {
            return CommandApplied::Rejected {
                kind: "move-window-invalid",
                message: OPAQUE_ID_MESSAGE,
            };
        }
        let ctx = PairOperationContext {
            source_domain: &inset_source,
            target_domain: &inset_target,
            source_outer_gap,
            target_outer_gap: Some(target_outer_gap),
            observed_focus: &observed_focus,
            observed: &combined,
            closed: &closed,
        };
        match self.world.layout.run_directional_pair_move(
            &ctx,
            window,
            direction,
            cross_output_transfer,
            same_axis_move,
        ) {
            Ok(PairMoveOutcome::Moved { cross, .. }) => {
                if let Some(cross) = cross {
                    self.retain_latest_window_transfer(RetainedTransfer {
                        target: TransferTarget {
                            operation_id: format!("op-{command_seq}"),
                            kind: TransferKind::Window(cross.intent_window),
                            target_output: cross.target_output,
                            target_workspace: cross.target_workspace.0,
                            follow: true,
                            held: false,
                        },
                        policy: false,
                        fresh_placement: false,
                        command_seq: Some(command_seq),
                        source_output: cross.source_output,
                        source_workspace: cross.source_workspace.0,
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
                    });
                }
                self.note_command(command_seq);
                CommandApplied::NoEffect
            }
            Ok(PairMoveOutcome::CapacityFloat {
                window,
                source_output,
                source_workspace,
                target_output,
                target_workspace,
                follow,
                ..
            }) => {
                self.retain_latest_window_transfer(RetainedTransfer {
                    target: TransferTarget {
                        operation_id: format!("op-{command_seq}"),
                        kind: TransferKind::Window(window),
                        target_output,
                        target_workspace: target_workspace.0,
                        follow,
                        held: false,
                    },
                    policy: false,
                    fresh_placement: false,
                    command_seq: Some(command_seq),
                    source_output,
                    source_workspace: source_workspace.0,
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
                });
                self.note_command(command_seq);
                CommandApplied::NoEffect
            }
            Err(err) => reject_pair_operation_failure(err),
        }
    }
}
