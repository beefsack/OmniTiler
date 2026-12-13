//! Typed local operation routes: homing-domain local moves, resizes, and
//! float toggles, plus the transfer/float retention settlement they own,
//! split from [`crate::world_operations`] for source size. Same inherent
//! `impl` ownership as the parent module; operation paths unchanged.

use std::collections::{BTreeMap, BTreeSet};

use super::{OPAQUE_ID_MESSAGE, reject_layout_failure, reject_local_operation_failure};
use crate::boundary::CoreCommand;
use crate::bounds::is_opaque_id;
use crate::directional::{Direction, SameAxisMove, WindowId, WindowSubject};
use crate::geometry::Rect;
use crate::seed::EngineWindow;
use crate::session::{DomainKey, OutputDomain, RefusalKind};
use crate::world_attempts::PropertyAttempt;
use crate::world_commands::CommandApplied;
use crate::world_engine::{
    KIND_DIRECTION, KIND_OPERATION, KIND_SCOPE_HELD, MSG_DIRECTION, MSG_OPERATION, MSG_SCOPE_HELD,
    RetainedTransfer,
};
use crate::world_layout::LocalOperationContext;
use crate::world_report::{CommandResult, OneShotEffect, TransferKind, TransferTarget};
use crate::world_settlement_state::{
    MAX_MEMBER_PREDECESSORS, ViewPredecessor, push_view_predecessor,
};
use crate::world_transaction::WorldTransaction;

impl WorldTransaction<'_> {
    /// Typed local operation route: homing (or first readable) domain, no
    /// directional pair. Shared by local moves, resizes, and float toggles.
    pub(crate) fn run_local_operation(
        &mut self,
        command_seq: u64,
        command: &CoreCommand,
        _by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        // No convergence on unreadable hints; the carrier `none`
        // never decides admission.
        if let CoreCommand::ToggleFloat {
            window: WindowSubject::Window(window),
            ..
        } = command
            && self
                .world
                .staged
                .facts
                .get(window)
                .is_some_and(|fact| fact.hints.is_none())
        {
            return CommandApplied::Rejected {
                kind: KIND_OPERATION,
                message: MSG_OPERATION,
            };
        }
        // Sticky-subject ToggleFloat: a subject with usable sticky
        // restore authority (committed prior provenance or a
        // non-conflicted pending whole sticky-bearing record) clears
        // sticky and tiles through the composed sticky transition, which
        // converges transactionally instead of partially transitioning
        // (tiling the exception, then resurrecting sticky on the next
        // report). Native sticky subjects clear through the native
        // hold path; unsupported keeps refusing here.
        // Block-only or conflicted subjects confer no usable restore
        // authority, so their ordinary commands still run while
        // publication stays blocked. Existing native sticky refusals in
        // the session lane are unchanged.
        if let CoreCommand::ToggleFloat {
            window: WindowSubject::Window(window),
            ..
        } = command
        {
            let window_id = window.clone();
            let usable_pending = self
                .world
                .intent
                .pending_intent
                .get(&window_id)
                .is_some_and(|data| {
                    data.sticky_prior.is_some()
                        && !self.world.intent.intent_conflicts.contains(&window_id)
                });
            let native_sticky_subject = self.sticky_route()
                == crate::world_sticky::StickyRoute::Native
                && self.sticky_current(&window_id) == Some(true);
            if self.world.intent.restored_sticky.contains_key(&window_id)
                || usable_pending
                || native_sticky_subject
            {
                // Composed sticky subjects clear sticky and tile through
                // the sticky transition; native sticky subjects clear
                // through the native hold path; unsupported keeps
                // refusing here instead of partially transitioning.
                if self.sticky_route() != crate::world_sticky::StickyRoute::Unsupported {
                    return self.execute_sticky_toggle_float(command_seq, &window_id, held_scopes);
                }
                return CommandApplied::Rejected {
                    kind: KIND_OPERATION,
                    message: MSG_OPERATION,
                };
            }
        }
        // B9 intentional unfloat on the composed route
        // (`caps.maximize == false`): the world-owned bit clears locally
        // only after every refusal preflight below passes, with no
        // observe-clear wait. A tiled subject with the bit refuses like
        // native maximized (`not-tiled`); any refusal below retains a set
        // bit, so safety/fullscreen/arrival/hints gates stay unchanged.
        // The actual removal runs after the inset gate; a rejected finish
        // below still restores it.
        let mut composed_should_clear = false;
        if let CoreCommand::ToggleFloat {
            window: WindowSubject::Window(window),
            ..
        } = command
            && !self
                .connection
                .capabilities()
                .is_some_and(|caps| caps.maximize)
            && self.world.runtime.composed_maximized.contains(window)
        {
            let subject = window.clone();
            if self.world.is_exception_window_any(&subject) {
                composed_should_clear = true;
            } else if self.world.is_tiled_window_any(&subject) {
                return CommandApplied::Rejected {
                    kind: RefusalKind::NotTiled.as_str(),
                    message: RefusalKind::NotTiled.message(),
                };
            }
        }
        let (domain_key, domain_report) = match self.operation_domain_staged(command, held_scopes) {
            Some(found) => found,
            None => {
                return CommandApplied::Rejected {
                    kind: KIND_OPERATION,
                    message: MSG_OPERATION,
                };
            }
        };
        let staged_output = OutputDomain {
            id: domain_key.output.clone(),
            workspace: domain_key.workspace.clone(),
            bounds: domain_report.bounds,
            gap: domain_report.gap,
            adjacent: BTreeMap::new(),
        };
        let Some(inset) =
            crate::world_engine::inset_world_domain(&staged_output, domain_report.outer_gap)
        else {
            return CommandApplied::Rejected {
                kind: KIND_SCOPE_HELD,
                message: MSG_SCOPE_HELD,
            };
        };
        let mut composed_cleared = false;
        if composed_should_clear
            && let CoreCommand::ToggleFloat {
                window: WindowSubject::Window(window),
                ..
            } = command
        {
            composed_cleared = self.world.runtime.composed_maximized.remove(window);
        }
        let applied = match command {
            CoreCommand::Move { .. }
            | CoreCommand::Resize { .. }
            | CoreCommand::ToggleFloat { .. }
            | CoreCommand::ToggleOrientation { .. } => {
                match self.converge_local_observation(&domain_key, &domain_report) {
                    Err(rejected) => rejected,
                    Ok((focused_window, windows, preconverged)) => {
                        let ctx = LocalOperationContext {
                            domain: &inset,
                            outer_gap: domain_report.outer_gap,
                            resize: domain_report.resize,
                            observed_focus: &focused_window,
                            observed: &windows,
                            preconverged,
                        };
                        match command {
                            CoreCommand::ToggleFloat {
                                window: WindowSubject::Window(window),
                                float_rect,
                            } => self.run_local_toggle_float_with_ctx(
                                command_seq,
                                &domain_key,
                                &ctx,
                                window,
                                *float_rect,
                            ),
                            CoreCommand::ToggleOrientation {
                                window: WindowSubject::Window(window),
                            } => {
                                if !is_opaque_id(&window.0) {
                                    CommandApplied::Rejected {
                                        kind: "toggle-orient-window-invalid",
                                        message: OPAQUE_ID_MESSAGE,
                                    }
                                } else {
                                    match self.world.layout.run_toggle_orientation(&ctx, window) {
                                        Ok(_) => {
                                            self.note_command(command_seq);
                                            CommandApplied::NoEffect
                                        }
                                        Err(err) => reject_local_operation_failure(err),
                                    }
                                }
                            }
                            CoreCommand::Move {
                                window,
                                direction,
                                same_axis_move,
                                ..
                            } => {
                                if !is_opaque_id(&window.0) {
                                    CommandApplied::Rejected {
                                        kind: "move-window-invalid",
                                        message: OPAQUE_ID_MESSAGE,
                                    }
                                } else {
                                    self.run_local_move_with_ctx(
                                        command_seq,
                                        &ctx,
                                        window,
                                        *direction,
                                        *same_axis_move,
                                    )
                                }
                            }
                            CoreCommand::Resize {
                                window: WindowSubject::Window(window),
                                direction,
                                mode,
                                press_index,
                            } => {
                                if !is_opaque_id(&window.0) {
                                    CommandApplied::Rejected {
                                        kind: "resize-window-invalid",
                                        message: OPAQUE_ID_MESSAGE,
                                    }
                                } else if let Some(parsed_mode) = mode.as_resize_mode() {
                                    match self.world.layout.run_keyboard_resize(
                                        &ctx,
                                        window,
                                        *direction,
                                        parsed_mode,
                                        *press_index,
                                    ) {
                                        Ok(_) => {
                                            self.note_command(command_seq);
                                            CommandApplied::NoEffect
                                        }
                                        Err(err) => reject_local_operation_failure(err),
                                    }
                                } else {
                                    CommandApplied::Rejected {
                                        kind: KIND_DIRECTION,
                                        message: MSG_DIRECTION,
                                    }
                                }
                            }
                            _ => CommandApplied::Rejected {
                                kind: KIND_OPERATION,
                                message: MSG_OPERATION,
                            },
                        }
                    }
                }
            }
        };
        if composed_cleared
            && matches!(applied, CommandApplied::Rejected { .. })
            && let CoreCommand::ToggleFloat {
                window: WindowSubject::Window(window),
                ..
            } = command
        {
            self.world.runtime.composed_maximized.insert(window.clone());
        }
        applied
    }

    pub(super) fn retain_latest_window_transfer(&mut self, mut next: RetainedTransfer) {
        // Retain the latest window transfer: older same-window entries
        // are retired into `member_predecessors` so skipped same-batch
        // publications add no predecessor, while published predecessors
        // retain raw correlation until latest consumption. The predecessor
        // set is pruned of proven non-executing rows, target-deduplicated,
        // and hard-capped.
        let TransferKind::Window(window) = next.target.kind.clone() else {
            self.world.settlement.retained.push(next);
            return;
        };
        let observed_source = self.staged_homing(&window);
        let mut retained = std::mem::take(&mut self.world.settlement.retained);
        for mut old in retained.extract_if(
            ..,
            |old| matches!(&old.target.kind, TransferKind::Window(w) if w == &window),
        ) {
            // Settlement source is the observation-derived baseline, not the superseded logical home.
            if let Some(key) = &observed_source {
                next.source_output = key.output.clone();
                next.source_workspace = key.workspace.0.clone();
            }
            if next.member_predecessors.is_empty() {
                std::mem::swap(&mut next.member_predecessors, &mut old.member_predecessors);
            } else {
                next.member_predecessors
                    .append(&mut old.member_predecessors);
            }
            next.predecessor_overflowed |= old.predecessor_overflowed;
            self.prune_non_executing_predecessors(&mut next.member_predecessors);
            let published = self
                .prev_reply_transfers
                .iter()
                .any(|transfer| transfer.operation_id == old.target.operation_id);
            let attempt = old.pending_member;
            if (attempt.is_some() || published)
                && !attempt.as_ref().is_some_and(|attempt| {
                    self.predecessor_proven_non_executing(
                        &old.target,
                        attempt,
                        self.connection.host_owned_workspace_domains(),
                    )
                })
            {
                next.predecessor_overflowed |= Self::push_member_predecessor(
                    &mut next.member_predecessors,
                    old.target,
                    attempt,
                );
            }
        }
        retained.push(next);
        self.world.settlement.retained = retained;
    }

    /// Target-keyed destination retention for one published predecessor.
    /// The newer published row for the same `(output, workspace)` replaces an older row
    /// without possibly-executed evidence; evidence is never lost to a newer
    /// unevidenced row. A distinct target past [`MAX_MEMBER_PREDECESSORS`]
    /// evicts the oldest row without evidence, else index 0, and latches the
    /// overflow fence because the evicted execution is no longer tracked.
    /// Returns whether the overflow latch must be set.
    fn push_member_predecessor(
        predecessors: &mut Vec<(TransferTarget, Option<PropertyAttempt>)>,
        target: TransferTarget,
        attempt: Option<PropertyAttempt>,
    ) -> bool {
        if let Some(index) = predecessors.iter().position(|(held, _)| {
            held.target_output == target.target_output
                && held.target_workspace == target.target_workspace
        }) {
            if predecessors[index].1.is_none() || attempt.is_some() {
                predecessors.remove(index);
                predecessors.push((target, attempt));
            }
            return false;
        }
        let mut overflowed = false;
        while predecessors.len() >= MAX_MEMBER_PREDECESSORS {
            let evict = predecessors
                .iter()
                .position(|(_, attempt)| attempt.is_none())
                .unwrap_or(0);
            predecessors.remove(evict);
            overflowed = true;
        }
        predecessors.push((target, attempt));
        overflowed
    }

    /// Absorb every superseded view flight on `next`'s output into
    /// `next` as bounded predecessors and remove those flights. Only a
    /// flight that was actually published (carried by the previous
    /// reply) or already carries correlated evidence retires into a
    /// predecessor: a same-batch unpublished view leaves no predecessor
    /// and can never fence its successor. Older predecessors transfer
    /// first so the exact-identity cap evicts oldest-first, and the
    /// overflow latch is sticky across the transfer. Proven refusals
    /// are NOT pruned here: their attempt must survive to settlement,
    /// where a complete proof rebases the physical baseline before the
    /// predecessor is consumed.
    pub(crate) fn absorb_superseded_view_predecessors(&mut self, next: &mut RetainedTransfer) {
        let output = next.target.target_output.clone();
        let mut retained = std::mem::take(&mut self.world.settlement.retained);
        for mut old in retained.extract_if(.., |old| {
            matches!(&old.target.kind, TransferKind::View) && old.target.target_output == output
        }) {
            for predecessor in std::mem::take(&mut old.view_predecessors) {
                next.view_predecessor_overflowed |=
                    push_view_predecessor(&mut next.view_predecessors, predecessor);
            }
            next.view_predecessor_overflowed |= old.view_predecessor_overflowed;
            let published = self
                .prev_reply_transfers
                .iter()
                .any(|transfer| transfer.operation_id == old.target.operation_id);
            if published || old.pending_view.is_some() {
                let predecessor = ViewPredecessor {
                    target: old.target,
                    detached_destination: old.detached_destination.take(),
                    attempt: old.pending_view.take(),
                };
                next.view_predecessor_overflowed |=
                    push_view_predecessor(&mut next.view_predecessors, predecessor);
            }
        }
        self.world.settlement.retained = retained;
    }

    fn settle_float_retention(
        &mut self,
        command_seq: u64,
        domain_key: &DomainKey,
        windows: &[EngineWindow],
        window: WindowId,
        rect: Option<Rect>,
        no_space: bool,
    ) {
        match rect {
            Some(target) => {
                let source = windows
                    .iter()
                    .find(|entry| entry.window == window)
                    .map(|entry| entry.rect);
                let (output, workspace) = windows
                    .iter()
                    .find(|entry| entry.window == window)
                    .map(|entry| (entry.output.clone(), entry.workspace.0.clone()))
                    .unwrap_or_else(|| (domain_key.output.clone(), domain_key.workspace.0.clone()));
                self.world
                    .settlement
                    .retained_floats
                    .retain(|held| held.window != window);
                self.reset_frame_burst(&window);
                self.world
                    .settlement
                    .retained_floats
                    .push(crate::world_engine::RetainedFloat {
                        operation_id: format!("op-{command_seq}"),
                        command_seq,
                        window,
                        target,
                        source,
                        output,
                        workspace,
                        pending: None,
                    });
            }
            None => {
                if !no_space {
                    self.world
                        .settlement
                        .retained_floats
                        .retain(|held| held.window != window);
                    self.reset_frame_burst(&window);
                }
            }
        }
    }

    fn prepare_local_domain_and_inset(
        &self,
        window: Option<&WindowId>,
        is_move: bool,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Result<(DomainKey, crate::world_engine::StagedDomain, OutputDomain), CommandApplied> {
        let (domain_key, domain_report) = self
            .operation_domain_staged_for(window, is_move, held_scopes)
            .ok_or(CommandApplied::Rejected {
                kind: KIND_OPERATION,
                message: MSG_OPERATION,
            })?;
        let staged_output = OutputDomain {
            id: domain_key.output.clone(),
            workspace: domain_key.workspace.clone(),
            bounds: domain_report.bounds,
            gap: domain_report.gap,
            adjacent: BTreeMap::new(),
        };
        let Some(inset) =
            crate::world_engine::inset_world_domain(&staged_output, domain_report.outer_gap)
        else {
            return Err(CommandApplied::Rejected {
                kind: KIND_SCOPE_HELD,
                message: MSG_SCOPE_HELD,
            });
        };
        Ok((domain_key, domain_report, inset))
    }

    fn converge_local_observation_with(
        &mut self,
        domain_key: &DomainKey,
        domain_report: &crate::world_engine::StagedDomain,
        focused_window: WindowId,
        closed_windows: &[WindowId],
    ) -> Result<(WindowId, Vec<EngineWindow>, bool), CommandApplied> {
        let windows = self.shielded_windows(domain_key, &domain_report.windows);
        self.world.command_result = None;
        let preconverged = match self.world.layout.converge_retained_observation(
            domain_key,
            &windows,
            &focused_window,
            closed_windows,
        ) {
            Ok(convergence) => convergence.is_some(),
            Err(err) => return Err(reject_layout_failure(err)),
        };
        Ok((focused_window, windows, preconverged))
    }

    fn converge_local_observation(
        &mut self,
        domain_key: &DomainKey,
        domain_report: &crate::world_engine::StagedDomain,
    ) -> Result<(WindowId, Vec<EngineWindow>, bool), CommandApplied> {
        let focused_window = self.effective_operation_focus(domain_key, &domain_report.focused);
        self.converge_local_observation_with(
            domain_key,
            domain_report,
            focused_window,
            &domain_report.closed,
        )
    }

    fn run_local_toggle_float_with_ctx(
        &mut self,
        command_seq: u64,
        domain_key: &DomainKey,
        ctx: &LocalOperationContext<'_>,
        subject: &WindowId,
        float_rect: Option<Rect>,
    ) -> CommandApplied {
        match self.world.layout.run_toggle_float(ctx, subject, float_rect) {
            Ok(outcome) => {
                let no_space = outcome.float_window.is_some() && outcome.float_rect.is_none();
                let window = outcome.float_window.unwrap_or_else(|| subject.clone());
                let rect = outcome.float_rect;
                self.world.command_result = Some(CommandResult::Float {
                    window: window.clone(),
                    rect,
                    no_space,
                });
                self.settle_float_retention(
                    command_seq,
                    domain_key,
                    ctx.observed,
                    window,
                    rect,
                    no_space,
                );
                self.note_command(command_seq);
                CommandApplied::NoEffect
            }
            Err(err) => reject_local_operation_failure(err),
        }
    }

    pub(crate) fn run_sticky_unfloat_typed(
        &mut self,
        command_seq: u64,
        domain_key: &DomainKey,
        domain_report: &crate::world_engine::StagedDomain,
        inset: &OutputDomain,
        window: &WindowId,
    ) -> CommandApplied {
        let closed_windows = self.closed_for_domain(domain_report);
        let (focused_window, windows, preconverged) = match self.converge_local_observation_with(
            domain_key,
            domain_report,
            domain_report.focused.clone(),
            &closed_windows,
        ) {
            Ok(found) => found,
            Err(rejected) => return rejected,
        };
        let ctx = LocalOperationContext {
            domain: inset,
            outer_gap: domain_report.outer_gap,
            resize: domain_report.resize,
            observed_focus: &focused_window,
            observed: &windows,
            preconverged,
        };
        self.run_local_toggle_float_with_ctx(command_seq, domain_key, &ctx, window, None)
    }

    fn run_local_focus_with_ctx(
        &mut self,
        command_seq: u64,
        ctx: &LocalOperationContext<'_>,
        window: &WindowId,
        direction: Direction,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        if !is_opaque_id(&window.0) {
            return CommandApplied::Rejected {
                kind: "focus-window-invalid",
                message: OPAQUE_ID_MESSAGE,
            };
        }
        match self.world.layout.run_local_focus(ctx, window, direction) {
            Ok(outcome) => {
                self.note_command(command_seq);
                let _ = self.record_command_focus(&outcome.to_window, held_scopes);
                CommandApplied::Effect(OneShotEffect::explicit_focus(
                    command_seq,
                    outcome.to_window,
                    self.world.state_revision + 1,
                ))
            }
            Err(err) => reject_local_operation_failure(err),
        }
    }

    fn run_local_move_with_ctx(
        &mut self,
        command_seq: u64,
        ctx: &LocalOperationContext<'_>,
        window: &WindowId,
        direction: Direction,
        same_axis_move: SameAxisMove,
    ) -> CommandApplied {
        if !is_opaque_id(&window.0) {
            return CommandApplied::Rejected {
                kind: "move-window-invalid",
                message: OPAQUE_ID_MESSAGE,
            };
        }
        match self
            .world
            .layout
            .run_local_move(ctx, window, direction, same_axis_move)
        {
            Ok(_) => {
                self.note_command(command_seq);
                CommandApplied::NoEffect
            }
            Err(err) => reject_local_operation_failure(err),
        }
    }

    pub(super) fn run_local_focus_typed(
        &mut self,
        command_seq: u64,
        window: &WindowId,
        direction: Direction,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let (domain_key, domain_report, inset) =
            match self.prepare_local_domain_and_inset(Some(window), false, held_scopes) {
                Ok(found) => found,
                Err(rejected) => return rejected,
            };
        let (focused_window, windows, preconverged) =
            match self.converge_local_observation(&domain_key, &domain_report) {
                Ok(found) => found,
                Err(rejected) => return rejected,
            };
        let ctx = LocalOperationContext {
            domain: &inset,
            outer_gap: domain_report.outer_gap,
            resize: domain_report.resize,
            observed_focus: &focused_window,
            observed: &windows,
            preconverged,
        };
        self.run_local_focus_with_ctx(command_seq, &ctx, window, direction, held_scopes)
    }

    pub(super) fn run_local_move_typed(
        &mut self,
        command_seq: u64,
        window: &WindowId,
        direction: Direction,
        same_axis_move: SameAxisMove,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let (domain_key, domain_report, inset) =
            match self.prepare_local_domain_and_inset(Some(window), true, held_scopes) {
                Ok(found) => found,
                Err(rejected) => return rejected,
            };
        let (focused_window, windows, preconverged) =
            match self.converge_local_observation(&domain_key, &domain_report) {
                Ok(found) => found,
                Err(rejected) => return rejected,
            };
        let ctx = LocalOperationContext {
            domain: &inset,
            outer_gap: domain_report.outer_gap,
            resize: domain_report.resize,
            observed_focus: &focused_window,
            observed: &windows,
            preconverged,
        };
        self.run_local_move_with_ctx(command_seq, &ctx, window, direction, same_axis_move)
    }
}
