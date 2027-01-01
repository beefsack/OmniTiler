//! World command execution (D2/D3): one fresh command per accepted report.
//!
//! Owns selection/send/migration planning over the logical rings; the
//! [`CoreCommand`] operation bridge lives in [`crate::world_operations`]
//! and staged observation/homing in [`crate::world_observe`]. Transition
//! entry points stay on [`crate::world_engine::WorldEngine`]; this module
//! only extends its `impl`.

use crate::world_transaction::WorldTransaction;
use std::collections::{BTreeMap, BTreeSet};

use crate::boundary::CoreCommand;
use crate::contract::{REVISION_EXHAUSTED_KIND, REVISION_EXHAUSTED_MESSAGE};
use crate::directional::WindowSubject;
use crate::directional::{Direction, OutputId, WindowId, WorkspaceId};
use crate::seed::EngineWindow;
use crate::session::{DomainKey, OutputDomain};
use crate::workspace_scope::{
    PreviousTarget, TrailingSelection, resolve_numbered, resolve_relative_send,
    resolve_relative_step, resolve_trailing,
};
use crate::world_engine::{
    KIND_CREATION_EXHAUSTED, KIND_FOCUS, KIND_IN_FLIGHT, KIND_MIGRATION, KIND_OPERATION,
    KIND_SCOPE_HELD, KIND_SELECT_UNKNOWN, KIND_SEND_TARGET, KIND_SEND_WINDOW, KIND_VIEW_OUTPUT,
    MSG_CREATION_EXHAUSTED, MSG_FOCUS, MSG_IN_FLIGHT, MSG_MIGRATION, MSG_MIGRATION_FLIGHT,
    MSG_MIGRATION_INVENTORY, MSG_MIGRATION_RECIPROCAL, MSG_MIGRATION_RESIDUE, MSG_MIGRATION_SHARED,
    MSG_MIGRATION_SOURCE, MSG_MIGRATION_SOURCE_UNREADABLE, MSG_MIGRATION_TARGET_GEOMETRY,
    MSG_MIGRATION_TARGET_INCOMPLETE, MSG_OPERATION, MSG_SCOPE_HELD, MSG_SELECT_UNKNOWN,
    MSG_SEND_TARGET, MSG_SEND_WINDOW, MSG_VIEW_OUTPUT, RetainedTransfer, SelectionResolution,
    SwapFlight, WorldEngine,
};
use crate::world_layout::{LayoutFailure, WorkspaceMigrationFailure, WorkspaceSwapSide};
use crate::world_report::{
    CommandResult, DetachedDestination, FocusDirectionalSubject, OneShotEffect, SendSource,
    TransferKind, TransferTarget, WorldCommand,
};
use crate::world_settlement_state::SwapPeerRollback;

impl WorldTransaction<'_> {
    fn global_swap_plan(
        &self,
        output: &OutputId,
        workspace: &WorkspaceId,
    ) -> Option<crate::workspace_scope::SwapPlan> {
        let current = self
            .world
            .staged
            .screens
            .iter()
            .filter_map(|screen| {
                self.logical_command_view(&screen.output)
                    .map(|view| (screen.output.0.clone(), view))
            })
            .collect();
        crate::workspace_scope::plan_global_swap(&current, &output.0, &workspace.0)
    }

    pub(crate) fn retire_fresh_workspace_transfers(
        &mut self,
        command: &WorldCommand,
        migration_source: Option<&(OutputId, String)>,
        held_scopes: &mut BTreeSet<DomainKey>,
    ) -> bool {
        if !self
            .world
            .settlement
            .retained
            .iter()
            .any(|flight| flight.fresh_placement)
        {
            return true;
        }
        let (first, second) = match command {
            WorldCommand::MigrateWorkspace {
                source_output,
                workspace,
                ..
            } => ((source_output.clone(), workspace.0.clone()), None),
            WorldCommand::MigrateDirectional { .. } => {
                let Some(source) = migration_source else {
                    return true;
                };
                (source.clone(), None)
            }
            WorldCommand::SelectWorkspace { output, workspace }
                if self.connection.workspace_mode_setting()
                    == crate::workspace_scope::WorkspaceMode::GlobalUnique =>
            {
                let Some(plan) = self.global_swap_plan(output, workspace) else {
                    return true;
                };
                (
                    (OutputId(plan.active_output), plan.active_current),
                    Some((OutputId(plan.other_output), plan.target)),
                )
            }
            _ => return true,
        };
        let overlaps = |output: &OutputId, workspace: &str| {
            (&first.0 == output && first.1 == workspace)
                || second
                    .as_ref()
                    .is_some_and(|(out, ws)| out == output && ws == workspace)
        };
        let mut retire = BTreeMap::new();
        for flight in &self.world.settlement.retained {
            let TransferKind::Window(window) = &flight.target.kind else {
                continue;
            };
            if !flight.fresh_placement
                || !(overlaps(&flight.source_output, &flight.source_workspace)
                    || overlaps(
                        &flight.target.target_output,
                        &flight.target.target_workspace,
                    ))
            {
                continue;
            }
            if !self.world.staged.observation.inventory_complete
                || self.is_held_window(window)
                || self.derived_for(window).hold
            {
                return false;
            }
            let Some(home) = self.fresh_physical_home(window) else {
                return false;
            };
            if self.screen_complete(&home.output) != Some(true) {
                return false;
            }
            let prior = DomainKey {
                output: flight.target.target_output.clone(),
                workspace: WorkspaceId(flight.target.target_workspace.clone()),
            };
            retire.insert(window.clone(), (prior, home));
        }
        if retire.is_empty() {
            return true;
        }
        self.world.settlement.retained.retain(|flight| {
            !flight.fresh_placement
                || !matches!(&flight.target.kind, TransferKind::Window(window) if retire.contains_key(window))
        });
        let mut changed = BTreeMap::<DomainKey, Vec<WindowId>>::new();
        for (window, (prior, home)) in retire {
            self.commit_send_member(&window, &home);
            if prior != home {
                changed.entry(home).or_default();
                changed.entry(prior).or_default().push(window);
            }
        }
        self.build_staged_domains();
        for mut domain in self
            .world
            .staged
            .domains
            .iter()
            .filter(|domain| domain.readable && changed.contains_key(&domain.key))
            .cloned()
            .collect::<Vec<_>>()
        {
            if !self.world.floating_scopes.contains(&domain.key) {
                domain
                    .closed
                    .append(changed.get_mut(&domain.key).expect("affected domain"));
                self.sweep_domain(&domain, held_scopes);
            }
        }
        true
    }

    /// Execute one fresh command after the sweep. Returns the emitted
    /// one-shot effect, if any. Every accepted command advances the
    /// monotonic command high-watermark; commandless reports never move it.
    /// Staged carriers back the planning index; logical rings and views
    /// authorize every target. `frozen_send_source` carries the implicit
    /// send source resolved from pre-observation retained homing in
    /// [`run_accepted_v4_batched`](crate::world_engine::WorldEngine::run_accepted_v4_batched)
    /// before staging (`None` unless the report carries an implicit send
    /// that resolved, or an implicit send that did not resolve): the
    /// command below must use it verbatim and never re-resolve, so
    /// first-tick admissions and rehomed movers keep the retired
    /// adapter contract exactly.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn execute_command(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        command: &WorldCommand,
        held_scopes: &BTreeSet<DomainKey>,
        frozen_send_source: Option<OutputId>,
        frozen_migration_source: Option<(OutputId, String)>,
    ) -> CommandApplied {
        let (resolved_focus, dispatched) = self.resolve_command_subject(command);
        self.execute_resolved_command(
            issue,
            command_seq,
            dispatched.as_ref(),
            resolved_focus,
            command.is_current_focus(),
            held_scopes,
            frozen_send_source,
            frozen_migration_source,
        )
    }

    /// Execute one already-resolved command without re-resolving
    /// `execution_subject` or rebuilding the command. `resolved_focus`
    /// carries the pre-execution resolved window only when the original
    /// command carried `CurrentFocus`; `from_current_focus` preserves the
    /// settled-native maximize focus-gate bypass only for execution-time
    /// maximize requests. A directional `CurrentFocus` authoritatively
    /// resolved to `NoFocus` is the only carry-less subject allowed to
    /// execute.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn execute_resolved_command(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        command: &WorldCommand,
        resolved_focus: Option<WindowId>,
        from_current_focus: bool,
        held_scopes: &BTreeSet<DomainKey>,
        frozen_send_source: Option<OutputId>,
        frozen_migration_source: Option<(OutputId, String)>,
    ) -> CommandApplied {
        if from_current_focus
            && resolved_focus.is_none()
            && !matches!(
                command,
                WorldCommand::FocusDirectional {
                    window: FocusDirectionalSubject::NoFocus,
                    ..
                }
            )
        {
            return CommandApplied::Rejected {
                kind: KIND_FOCUS,
                message: MSG_FOCUS,
            };
        }
        // Staged carrier index for command planning: homed Engine
        // carriers keyed by lifetime. Owned locally so planning borrows
        // nothing from `self`.
        let directional_move = matches!(
            command,
            WorldCommand::MoveDirectional { .. }
                | WorldCommand::Operation(CoreCommand::Move { .. })
        );
        let fresh_mover = crate::world_operations::command_window(command).is_some_and(|window| {
            self.world.settlement.retained.iter().any(|flight| {
                flight.fresh_placement
                    && matches!(
                        &flight.target.kind,
                        TransferKind::Window(mover) if mover == &window
                    )
            })
        });
        let mut owned: Vec<EngineWindow> = Vec::new();
        for domain in &self.world.staged.domains {
            if directional_move || fresh_mover {
                owned.extend(self.shielded_windows(&domain.key, &domain.windows));
            } else {
                owned.extend(domain.windows.iter().cloned());
            }
        }
        let mut by_id: BTreeMap<&WindowId, &EngineWindow> = BTreeMap::new();
        for window in &owned {
            by_id.insert(&window.window, window);
        }
        // Capture-boundary subject authority: the execution-time subject is
        // core state for every queued command in the batch, even when the
        // staged native focus lags unchanged behind the preserved slot.
        // Carry the resolved subject as command-scoped proof so
        // `effective_operation_focus` puts it into the operation event instead
        // of the lagging capture. Explicit seams never set this; restored
        // after dispatch (and by refusal rollback), so it never leaks.
        let source_output = match command {
            WorldCommand::FocusDirectional {
                window: FocusDirectionalSubject::Window(window),
                ..
            } => self
                .world
                .staged
                .homing
                .get(window)
                .map(|home| home.output.clone()),
            WorldCommand::FocusDirectional {
                window: FocusDirectionalSubject::NoFocus,
                ..
            } => self.resolve_action_output(&crate::world_engine::RawRouting::from_staged(
                &self.world.staged,
            )),
            _ => self
                .execution_subject()
                .and_then(|window| self.core_homing(&window))
                .map(|home| home.output),
        };
        let previous =
            resolved_focus.map(|window| self.world.focus.implicit_event_focus.replace(window));
        let applied = self.dispatch_resolved_command(
            issue,
            command_seq,
            command,
            from_current_focus,
            &by_id,
            held_scopes,
            frozen_send_source,
            frozen_migration_source,
        );
        if let Some(prev) = previous {
            self.world.focus.implicit_event_focus = prev;
        }
        if let CommandApplied::Effect(effect) = &applied {
            let scratch = self.scratch.active_focus_destination.take();
            let focus = &self.world.focus;
            let pending = focus.pending_focus.as_ref().and_then(|pending| {
                Some((pending.window_id()?, pending.active_destination.as_ref()?))
            });
            let arrival = focus
                .pending_active_candidate
                .as_ref()
                .map(|slot| (&slot.window, &slot.destination));
            let previous = scratch
                .as_ref()
                .map(|(_, window, home)| (window, home))
                .or(pending)
                .or(arrival);
            let transfer = self.world.settlement.retained.iter().find(|retained| {
                retained.command_seq == Some(command_seq)
                    && (retained.target.follow || retained.target.kind == TransferKind::Migration)
            });
            let destination = if let Some(retained) = transfer {
                Some(DomainKey {
                    output: retained.target.target_output.clone(),
                    workspace: WorkspaceId(retained.target.target_workspace.clone()),
                })
            } else {
                previous
                    .filter(|(window, _)| **window == effect.target)
                    .map(|(_, home)| home.clone())
                    .or_else(|| self.core_homing(&effect.target))
                    .or_else(|| self.world.staged.homing.get(&effect.target).cloned())
            };
            let source = transfer
                .map(|retained| &retained.source_output)
                .or(source_output.as_ref());
            self.scratch.active_focus_destination = destination
                .filter(|home| {
                    self.world
                        .focus
                        .active_output
                        .as_ref()
                        .is_some_and(|active| *active != home.output)
                        && (source.is_some_and(|source| *source != home.output)
                            || previous.is_some_and(|(_, previous)| previous.output == home.output))
                })
                .map(|home| (command_seq, effect.target.clone(), home));
            self.world.focus.pending_active_candidate = None;
        } else if self
            .scratch
            .pending_selection
            .as_ref()
            .is_some_and(|pending| pending.command_seq == Some(command_seq))
        {
            self.world.focus.pending_active_candidate = None;
            if let Some(pending) = &mut self.world.focus.pending_focus {
                pending.active_destination = None;
            }
        }
        applied
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_resolved_command(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        command: &WorldCommand,
        from_current_focus: bool,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
        frozen_send_source: Option<OutputId>,
        frozen_migration_source: Option<(OutputId, String)>,
    ) -> CommandApplied {
        match command {
            WorldCommand::Focus {
                window: WindowSubject::Window(window),
            } => {
                let suppression_owned = self
                    .world
                    .staged
                    .facts
                    .get(window)
                    .is_some_and(|fact| fact.visibility.suppression_owned == Some(true));
                // A minimized owned-suppression window stages in the
                // minimized lane, outside the domain index and layout
                // leaves the `known` probes above consult; its retained
                // homing makes it known for the owned-suppression lane.
                let known = by_id.contains_key(window)
                    || self.world.layout.is_tiled_window_any(window)
                    || self.world.layout.is_exception_window_any(window)
                    || (suppression_owned
                        && (self.staged_homing(window).is_some()
                            || self.core_homing(window).is_some()));
                if !known {
                    return CommandApplied::Rejected {
                        kind: KIND_FOCUS,
                        message: MSG_FOCUS,
                    };
                }
                // Owned-suppression focus (contract amendment
                // 2026-12-24, general for non-host-owned hosts): a
                // window whose suppression we own on a non-current home
                // selects its workspace first, then takes focus under
                // the selection authorization. A known-minimised
                // window refuses there with nothing changed
                // (User 2026-12-25): core cannot yet ask a host to
                // unminimise, so it must not select the workspace and
                // leave the window minimised. Unknown minimised state
                // keeps this lane; once the host reports the window
                // unminimised, the same command selects and focuses.
                if known
                    && !self.connection.host_owned_workspace_domains()
                    && suppression_owned
                    && !self.is_held_window(window)
                    && let Some(home) = self
                        .staged_homing(window)
                        .or_else(|| self.core_homing(window))
                    && !held_scopes.contains(&home)
                    && self.known_workspace(&home.output, &home.workspace.0)
                    && self.logical_command_view(&home.output).as_deref()
                        != Some(home.workspace.0.as_str())
                {
                    return self.focus_owned_suppressed(command_seq, window, &home, held_scopes);
                }
                // Hidden targets never take focus: a staged
                // minimized/host-hidden target refuses with the existing
                // focus vocabulary before the retained-membership
                // fallback below can authorize it. Per-window staged
                // truth only, never a report-wide inventory verdict;
                // minimized restoration rides its own lane.
                if self.staged_hidden(window) {
                    return CommandApplied::Rejected {
                        kind: KIND_FOCUS,
                        message: MSG_FOCUS,
                    };
                }
                self.note_command(command_seq);
                // Level scoped path, fenced fallthrough: the owned-
                // suppression lane above bails when the target home is
                // a held scope, so a broken owner chain never reaches
                // the freeze-time guard there. For a still-hidden
                // (suppression-owned, not visible) target with no
                // proven modal root, publishing the direct ungated
                // focus below would ask the host to focus it before
                // it is shown. The command is consumed without
                // recording focus; intact chains, shown targets and
                // legacy hosts are unchanged.
                if self.connection.level_triggered_visibility()
                    && suppression_owned
                    && self
                        .world
                        .staged
                        .facts
                        .get(window)
                        .is_some_and(|fact| fact.visibility.visible != Some(true))
                    && self.scoped_modal_root(window).is_none()
                {
                    return CommandApplied::NoEffect;
                }
                // Best-effort memory: a fail-closed skip leaves stale memory
                // with the accepted effect unchanged.
                let _ = self.record_command_focus(window, held_scopes);
                CommandApplied::Effect(OneShotEffect::explicit_focus(
                    command_seq,
                    window.clone(),
                    self.world.state_revision + 1,
                ))
            }
            WorldCommand::Send {
                window: WindowSubject::Window(window),
                target_output,
                target_workspace,
                follow,
            } => {
                let commanded = (*window).clone();
                let Some(window) = self.send_subject(window) else {
                    return CommandApplied::Rejected {
                        kind: KIND_SEND_WINDOW,
                        message: MSG_SEND_WINDOW,
                    };
                };
                self.start_send(
                    issue,
                    command_seq,
                    &window,
                    target_output,
                    &target_workspace.0,
                    *follow,
                    Some(&commanded),
                    by_id,
                    held_scopes,
                )
            }
            WorldCommand::SelectWorkspace { output, workspace } => {
                // Global-unique visible-elsewhere swap: selecting a target
                // visible on another output exchanges the two views instead
                // of duplicating the selection, with scoped numbering kept.
                if self.connection.workspace_mode_setting()
                    == crate::workspace_scope::WorkspaceMode::GlobalUnique
                {
                    // Plan from the logical command views, matching the
                    // departing views the history rotation below reads:
                    // a prior select still awaiting its native echo must
                    // swap the logical current, not the stale echo.
                    if let Some(plan) = self.global_swap_plan(output, workspace) {
                        // Nonempty swap must move complete logical units:
                        // Engine sessions rekey to the moved outputs (tree,
                        // order/shares, focus, floats, minimized slots ride
                        // the relocate), tiling/floating scopes follow the
                        // ids, and retained migration flights keep delayed
                        // members homed at the source with Controlled
                        // desire at the target until arrival. Empty swaps
                        // keep the mapping/views/history-only path.
                        let out_a = OutputId(plan.active_output.clone());
                        let out_b = OutputId(plan.other_output.clone());
                        let src_a = DomainKey {
                            output: out_a.clone(),
                            workspace: crate::directional::WorkspaceId(plan.active_current.clone()),
                        };
                        let tgt_a = DomainKey {
                            output: out_b.clone(),
                            workspace: crate::directional::WorkspaceId(plan.active_current.clone()),
                        };
                        let src_b = DomainKey {
                            output: out_b.clone(),
                            workspace: crate::directional::WorkspaceId(plan.target.clone()),
                        };
                        let tgt_b = DomainKey {
                            output: out_a.clone(),
                            workspace: crate::directional::WorkspaceId(plan.target.clone()),
                        };
                        let mut members_a = Self::swap_source_members(self, &src_a);
                        let mut members_b = Self::swap_source_members(self, &src_b);
                        // Unknown sticky never partially swaps: a source
                        // member without proven sticky state refuses with
                        // the migration vocabulary and no mutation.
                        if Self::swap_source_unknown_sticky(self, &src_a)
                            || Self::swap_source_unknown_sticky(self, &src_b)
                        {
                            return CommandApplied::Rejected {
                                kind: KIND_MIGRATION,
                                message: MSG_MIGRATION,
                            };
                        }
                        let has_domain_a = self.world.layout.contains_domain(&src_a);
                        let has_domain_b = self.world.layout.contains_domain(&src_b);
                        if !has_domain_a
                            && !has_domain_b
                            && members_a.is_empty()
                            && members_b.is_empty()
                            && !self.world.settlement.retained.iter().any(|flight| {
                                flight.target.kind == TransferKind::Migration
                                    && [&src_a, &src_b].iter().any(|source| {
                                        flight.target.target_output == source.output
                                            && flight.target.target_workspace == source.workspace.0
                                    })
                            })
                        {
                            let next = crate::workspace_scope::apply_swap_assignments(
                                &self.world.workspace.mapping,
                                &plan,
                            );
                            // Capture departing logical views before the
                            // mapping swap: afterwards they are out of
                            // ring and the fallback would misname them.
                            let departing_active = self.logical_command_view(&out_a);
                            let departing_other = self.logical_command_view(&out_b);
                            self.supersede_empty_swap_peer(&src_a);
                            self.supersede_empty_swap_peer(&src_b);
                            self.world.workspace.mapping = next;
                            // Execution-time logical rotation on both
                            // outputs, against the post-swap rings: each
                            // departing id left its output's scope, so
                            // both logical previous entries clear instead
                            // of surviving stale. Observed history is
                            // untouched here; it changes only on native
                            // proof at the next report.
                            self.world
                                .workspace
                                .views
                                .insert(plan.active_output.clone(), plan.target.clone());
                            self.world
                                .workspace
                                .views
                                .insert(plan.other_output.clone(), plan.active_current.clone());
                            for (out, departing, target) in [
                                (
                                    &plan.active_output,
                                    departing_active.as_deref(),
                                    plan.target.as_str(),
                                ),
                                (
                                    &plan.other_output,
                                    departing_other.as_deref(),
                                    plan.active_current.as_str(),
                                ),
                            ] {
                                if let Some(departing) = departing {
                                    let ring = self
                                        .world
                                        .workspace
                                        .mapping
                                        .get(out)
                                        .cloned()
                                        .unwrap_or_default();
                                    self.world
                                        .workspace
                                        .history
                                        .record_logical_change(out, departing, target, &ring);
                                }
                            }
                            self.note_command(command_seq);
                            // The swap replaced both outputs' views: their
                            // guards are stale (exact return only, never a
                            // detached plan).
                            self.replace_detached_cursor_guards(&[out_a, out_b], false);
                            return self.retain_view(
                                command_seq,
                                output,
                                &workspace.0,
                                held_scopes,
                                by_id,
                            );
                        }
                        // Safety fences for the stateful move: complete
                        // inventory, live screens, no held scopes on any
                        // touched key. Refusals reuse the migration
                        // vocabulary and leave all state untouched.
                        let held_touched = [&src_a, &tgt_a, &src_b, &tgt_b]
                            .iter()
                            .any(|key| held_scopes.contains(*key));
                        let screens_complete = self.screen_complete(&out_a) == Some(true)
                            && self.screen_complete(&out_b) == Some(true);
                        if !self.world.staged.observation.inventory_complete
                            || !screens_complete
                            || held_touched
                        {
                            return CommandApplied::Rejected {
                                kind: KIND_MIGRATION,
                                message: MSG_MIGRATION,
                            };
                        }
                        if self.world.layout.contains_domain(&tgt_a)
                            || self.world.layout.contains_domain(&tgt_b)
                        {
                            return CommandApplied::Rejected {
                                kind: KIND_MIGRATION,
                                message: MSG_MIGRATION,
                            };
                        }
                        // Target geometry from the staged screens (inset
                        // work areas, matching the migration commit).
                        let target_geo = |out: &OutputId| {
                            self.world
                                .staged
                                .screens
                                .iter()
                                .find(|screen| screen.output == *out)
                                .and_then(|screen| {
                                    let area = screen.work_area?;
                                    let outer_gap = WorldEngine::scale_once(
                                        self.connection.outer_gap_setting(),
                                        screen.scale,
                                    )?;
                                    let inset =
                                        crate::geometry::inset_bounds(area, outer_gap).ok()?;
                                    let gap = WorldEngine::scale_once(
                                        self.connection.gap_setting(),
                                        screen.scale,
                                    )?;
                                    Some((inset, gap, outer_gap))
                                })
                        };
                        let Some((bounds_a, gap_a, outer_a)) = target_geo(&out_b) else {
                            return CommandApplied::Rejected {
                                kind: KIND_MIGRATION,
                                message: MSG_MIGRATION,
                            };
                        };
                        let Some((bounds_b, gap_b, outer_b)) = target_geo(&out_a) else {
                            return CommandApplied::Rejected {
                                kind: KIND_MIGRATION,
                                message: MSG_MIGRATION,
                            };
                        };
                        // Composed sticky authority, not the raw native
                        // fact: on hosts without native sticky support the
                        // fact is null and only core's retained intent
                        // proves the all-desktop lifetime.
                        let sticky_windows: BTreeSet<WindowId> = self
                            .world
                            .staged
                            .facts
                            .keys()
                            .filter(|window| self.derived_for(window).sticky)
                            .cloned()
                            .collect();
                        let side_a = WorkspaceSwapSide {
                            source: src_a.clone(),
                            target: tgt_a.clone(),
                            bounds: bounds_a,
                            gap: gap_a,
                            outer_gap: outer_a,
                        };
                        let side_b = WorkspaceSwapSide {
                            source: src_b.clone(),
                            target: tgt_b.clone(),
                            bounds: bounds_b,
                            gap: gap_b,
                            outer_gap: outer_b,
                        };
                        // R-WS-09 for the requested output: the destination
                        // workspace's remembered leaf lives in its pre-move
                        // source layout; the post-commit staged lookup
                        // misses on the stale observation and the pre-moved
                        // views gate changed false, so capture before swap.
                        let swap_focus =
                            self.remembered_view_focus(&src_b, held_scopes, by_id, true);
                        if self
                            .world
                            .layout
                            .swap_workspaces(&side_a, &side_b, &sticky_windows)
                            .is_err()
                        {
                            return CommandApplied::Rejected {
                                kind: KIND_MIGRATION,
                                message: MSG_MIGRATION,
                            };
                        }
                        // Commit mapping/views/history: execution-time
                        // logical rotation on both outputs against the
                        // post-swap rings (each departing id left its
                        // scope, so both logical previous entries
                        // clear). Observed history changes only on
                        // native proof at the next report.
                        let next = crate::workspace_scope::apply_swap_assignments(
                            &self.world.workspace.mapping,
                            &plan,
                        );
                        let departing_active = self.logical_command_view(&out_a);
                        let departing_other = self.logical_command_view(&out_b);
                        // Rollback state for both flights, captured
                        // before the swap: a refused swap restores each
                        // unit at its ring index with both retained
                        // views, exactly like an ordinary migration.
                        let prev_view_a = self.world.workspace.views.get(&out_a.0).cloned();
                        let prev_view_b = self.world.workspace.views.get(&out_b.0).cloned();
                        let index_a =
                            self.world.workspace.mapping.get(&out_a.0).and_then(|ring| {
                                ring.iter().position(|id| id == &plan.active_current)
                            });
                        let index_b = self
                            .world
                            .workspace
                            .mapping
                            .get(&out_b.0)
                            .and_then(|ring| ring.iter().position(|id| id == &plan.target));
                        let swap_parent = format!("op-{command_seq}");
                        let op_a = format!("{swap_parent}-swap-a");
                        let op_b = format!("{swap_parent}-swap-b");
                        self.supersede_migration(&src_a, &tgt_a.output, &op_a, &mut members_a);
                        self.supersede_migration(&src_b, &tgt_b.output, &op_b, &mut members_b);
                        members_b.retain(|member| members_a.binary_search(member).is_err());
                        let swap_leg_a = !members_a.is_empty();
                        let swap_leg_b = !members_b.is_empty();
                        self.world.workspace.mapping = next;
                        self.world
                            .workspace
                            .views
                            .insert(plan.active_output.clone(), plan.target.clone());
                        self.world
                            .workspace
                            .views
                            .insert(plan.other_output.clone(), plan.active_current.clone());
                        for (out, departing, target) in [
                            (
                                &plan.active_output,
                                departing_active.as_deref(),
                                plan.target.as_str(),
                            ),
                            (
                                &plan.other_output,
                                departing_other.as_deref(),
                                plan.active_current.as_str(),
                            ),
                        ] {
                            if let Some(departing) = departing {
                                let ring = self
                                    .world
                                    .workspace
                                    .mapping
                                    .get(out)
                                    .cloned()
                                    .unwrap_or_default();
                                self.world
                                    .workspace
                                    .history
                                    .record_logical_change(out, departing, target, &ring);
                            }
                        }
                        // Tiling modes and floating scopes follow the ids.
                        let mode_a = self.world.workspace.tiling.remove(&src_a);
                        let mode_b = self.world.workspace.tiling.remove(&src_b);
                        if let Some(mode) = mode_a {
                            self.world.workspace.tiling.insert(tgt_a.clone(), mode);
                        }
                        if let Some(mode) = mode_b {
                            self.world.workspace.tiling.insert(tgt_b.clone(), mode);
                        }
                        for (src, tgt) in [(&src_a, &tgt_a), (&src_b, &tgt_b)] {
                            if self.world.floating_scopes.remove(src) {
                                self.world.floating_scopes.insert(tgt.clone());
                            }
                        }
                        // Single-owner membership follows both logical ids.
                        self.rekey_members(&src_a.workspace.0, &src_a.output.0, &tgt_a.output.0);
                        self.rekey_members(&src_b.workspace.0, &src_b.output.0, &tgt_b.output.0);
                        // Retained actuation flights for nonempty sides:
                        // delayed members home at the source by raw screen
                        // (existing migration homing) with Controlled
                        // desire at the target; unchanged reports hold
                        // without flap, arrival plus view echoes settle.
                        if !members_a.is_empty() {
                            self.world.settlement.retained.push(RetainedTransfer {
                                target: TransferTarget {
                                    operation_id: op_a,
                                    kind: TransferKind::Migration,
                                    target_output: tgt_a.output.clone(),
                                    target_workspace: tgt_a.workspace.0.clone(),
                                    follow: false,
                                    held: false,
                                },
                                policy: false,
                                fresh_placement: false,
                                command_seq: Some(command_seq),
                                source_output: src_a.output.clone(),
                                source_workspace: src_a.workspace.0.clone(),
                                members: members_a,
                                migration_refill: None,
                                migration_parent_op: None,
                                migration_initial_empty: false,
                                migration_source_index: index_a,
                                migration_source_view: prev_view_a.clone(),
                                migration_target_view: prev_view_b.clone(),
                                migration_terminal: None,
                                migration_selection_rev: None,
                                pending_member: None,
                                member_predecessors: Vec::new(),
                                predecessor_overflowed: false,
                                pending_members: BTreeMap::new(),
                                pending_view: None,
                                detached_destination: None,
                                swap: Some(SwapFlight {
                                    parent_op: swap_parent.clone(),
                                    parent_target_output: out_a.clone(),
                                    parent_target_workspace: plan.target.clone(),
                                    peer_workspace: plan.target.clone(),
                                    peer_rollback_view_on_source: None,
                                    peer_rollback: if swap_leg_b {
                                        SwapPeerRollback::OwnFlight
                                    } else {
                                        SwapPeerRollback::Empty(index_b)
                                    },
                                }),
                            });
                        }
                        if !members_b.is_empty() {
                            self.world.settlement.retained.push(RetainedTransfer {
                                target: TransferTarget {
                                    operation_id: op_b,
                                    kind: TransferKind::Migration,
                                    target_output: tgt_b.output.clone(),
                                    target_workspace: tgt_b.workspace.0.clone(),
                                    follow: false,
                                    held: false,
                                },
                                policy: false,
                                fresh_placement: false,
                                command_seq: Some(command_seq),
                                source_output: src_b.output.clone(),
                                source_workspace: src_b.workspace.0.clone(),
                                members: members_b,
                                migration_refill: None,
                                migration_parent_op: None,
                                migration_initial_empty: false,
                                migration_source_index: index_b,
                                migration_source_view: prev_view_b,
                                migration_target_view: prev_view_a,
                                migration_terminal: None,
                                migration_selection_rev: None,
                                pending_member: None,
                                member_predecessors: Vec::new(),
                                predecessor_overflowed: false,
                                pending_members: BTreeMap::new(),
                                pending_view: None,
                                detached_destination: None,
                                swap: Some(SwapFlight {
                                    parent_op: swap_parent.clone(),
                                    parent_target_output: out_a.clone(),
                                    parent_target_workspace: plan.target.clone(),
                                    peer_workspace: plan.active_current.clone(),
                                    peer_rollback_view_on_source: None,
                                    peer_rollback: if swap_leg_a {
                                        SwapPeerRollback::OwnFlight
                                    } else {
                                        SwapPeerRollback::Empty(index_a)
                                    },
                                }),
                            });
                        }
                        self.note_command(command_seq);
                        // The swap replaced both outputs' views: their
                        // guards are stale (exact return only, never a
                        // detached plan).
                        self.replace_detached_cursor_guards(&[out_a, out_b], false);
                        let applied =
                            self.retain_view(command_seq, output, &workspace.0, held_scopes, by_id);
                        // retain_view pushed the view flight for the active
                        // output; the views above already moved. Its
                        // post-commit lookup misses the stale staged domain
                        // and gates changed false, so the pre-move capture
                        // above carries the approved R-WS-09 intent.
                        return match applied {
                            CommandApplied::NoEffect => match swap_focus {
                                Some(window) => {
                                    // Same best-effort contract as the direct lane.
                                    let _ = self.record_command_focus(&window, held_scopes);
                                    CommandApplied::Effect(OneShotEffect::explicit_focus(
                                        command_seq,
                                        window,
                                        self.world.state_revision + 1,
                                    ))
                                }
                                None => CommandApplied::NoEffect,
                            },
                            other => other,
                        };
                    }
                }
                self.retain_workspace_click_view(
                    command_seq,
                    output,
                    &workspace.0,
                    held_scopes,
                    by_id,
                )
            }
            WorldCommand::SelectDetached {
                surface,
                rendered_generation,
                rendered_revision,
                rendered_observation_seq,
            } => self.select_detached(
                command_seq,
                surface,
                rendered_generation,
                *rendered_revision,
                *rendered_observation_seq,
                held_scopes,
            ),
            WorldCommand::SelectNumbered { .. } => {
                match self.resolve_positional_selection(command) {
                    SelectionTarget::Existing { output, workspace } => self.retain_explicit_view(
                        command_seq,
                        &output,
                        &workspace,
                        held_scopes,
                        by_id,
                    ),
                    _ => CommandApplied::Rejected {
                        kind: KIND_SELECT_UNKNOWN,
                        message: MSG_SELECT_UNKNOWN,
                    },
                }
            }
            WorldCommand::SelectRelative { output, delta } => {
                // Shared-native-roster next slot: the one mutating positional
                // precedence. Only this dispatch runs it, only for this
                // capability combination, and it runs first: the output and
                // current view are read once, and an existing padding slot is
                // entered without building the fallback ring at all. A failed
                // mint falls through to the same ordinary relative resolution
                // preview uses.
                let padding = if *delta == 1 && self.connection.shared_roster_slots() {
                    let ctx = crate::world_engine::RawRouting::from_staged(&self.world.staged);
                    self.resolve_selection_output(&ctx, output.as_ref())
                        .and_then(|resolved| {
                            let current = self.logical_command_view(&resolved).unwrap_or_default();
                            self.materialize_next_shared_slot(&resolved, &current)
                                .map(|target| (resolved, target))
                        })
                } else {
                    None
                };
                if let Some((resolved, target)) = padding {
                    return self.retain_selection_view(
                        command_seq,
                        &resolved,
                        &target,
                        held_scopes,
                        by_id,
                    );
                }
                match self.resolve_positional_selection(command) {
                    SelectionTarget::Existing { output, workspace } => self.retain_selection_view(
                        command_seq,
                        &output,
                        &workspace,
                        held_scopes,
                        by_id,
                    ),
                    _ => CommandApplied::Rejected {
                        kind: KIND_SELECT_UNKNOWN,
                        message: MSG_SELECT_UNKNOWN,
                    },
                }
            }
            WorldCommand::SelectPrevious { .. } => {
                match self.resolve_positional_selection(command) {
                    // Previous already naming the shown workspace is an
                    // unchanged positional select like any other: it takes
                    // the same view-selection path (and click route at the
                    // gate) as an existing target, never a bypass.
                    SelectionTarget::Existing { output, workspace }
                    | SelectionTarget::AlreadyThere { output, workspace } => self
                        .retain_selection_view(
                            command_seq,
                            &output,
                            &workspace,
                            held_scopes,
                            by_id,
                        ),
                    // No-op until the next recorded change: reconcile only,
                    // never retain or emit. A stale retained entry is cleared
                    // exactly here, on execution, never in a preview.
                    SelectionTarget::NoEffect {
                        output,
                        stale_previous,
                    } => {
                        if self.primary_only_static_output(&output.0) {
                            return CommandApplied::Rejected {
                                kind: KIND_VIEW_OUTPUT,
                                message: MSG_VIEW_OUTPUT,
                            };
                        }
                        if stale_previous {
                            self.forget_stale_previous(&output);
                        }
                        self.note_command(command_seq);
                        CommandApplied::NoEffect
                    }
                    _ => CommandApplied::Rejected {
                        kind: KIND_SELECT_UNKNOWN,
                        message: MSG_SELECT_UNKNOWN,
                    },
                }
            }
            WorldCommand::SelectTrailing { .. } => {
                match self.resolve_positional_selection(command) {
                    SelectionTarget::Existing { output, workspace } => self.retain_selection_view(
                        command_seq,
                        &output,
                        &workspace,
                        held_scopes,
                        by_id,
                    ),
                    SelectionTarget::TrailingCreate { output } => {
                        if self.primary_only_static_output(&output.0) {
                            return CommandApplied::Rejected {
                                kind: KIND_VIEW_OUTPUT,
                                message: MSG_VIEW_OUTPUT,
                            };
                        }
                        // Trailing workspaces exist immediately in the
                        // logical contract: mint, then select.
                        let created = self
                            .create_trailing_workspace(&output, self.connection.default_tiled());
                        let Some(logical) = created else {
                            return CommandApplied::Rejected {
                                kind: KIND_CREATION_EXHAUSTED,
                                message: MSG_CREATION_EXHAUSTED,
                            };
                        };
                        self.retain_selection_view(
                            command_seq,
                            &output,
                            &logical,
                            held_scopes,
                            by_id,
                        )
                    }
                    _ => CommandApplied::Rejected {
                        kind: KIND_SELECT_UNKNOWN,
                        message: MSG_SELECT_UNKNOWN,
                    },
                }
            }
            WorldCommand::SendRelative {
                window: WindowSubject::Window(window),
                source,
                delta,
                follow,
            } => {
                let commanded = (*window).clone();
                let Some(window) = self.send_subject(window) else {
                    return CommandApplied::Rejected {
                        kind: KIND_SEND_WINDOW,
                        message: MSG_SEND_WINDOW,
                    };
                };
                let Some(source_row) = by_id.get(&window) else {
                    return CommandApplied::Rejected {
                        kind: KIND_SEND_WINDOW,
                        message: MSG_SEND_WINDOW,
                    };
                };
                let current = source_row.workspace.0.clone();
                // Implicit sources arrive frozen from pre-observation
                // retained homing (see `run_accepted_v4`); explicit outputs
                // pass through unchanged. An unfrozen implicit source
                // refuses here: nothing was invented, so there is no
                // source scope to resolve a ring over.
                let source = match source {
                    SendSource::Explicit(output) => output.clone(),
                    SendSource::HomeThenAction => {
                        let Some(resolved) = frozen_send_source.clone() else {
                            return CommandApplied::Rejected {
                                kind: KIND_SEND_WINDOW,
                                message: MSG_SEND_WINDOW,
                            };
                        };
                        resolved
                    }
                };
                let ring = self.send_ring(
                    &crate::world_engine::RawRouting::from_staged(&self.world.staged),
                    &source_row.output,
                );
                let Some(target_workspace) = resolve_relative_send(&ring, &current, *delta) else {
                    return CommandApplied::Rejected {
                        kind: KIND_SEND_TARGET,
                        message: MSG_SEND_TARGET,
                    };
                };
                self.start_send(
                    issue,
                    command_seq,
                    &window,
                    &source,
                    &target_workspace,
                    *follow,
                    Some(&commanded),
                    by_id,
                    held_scopes,
                )
            }
            WorldCommand::SendNumbered {
                window: WindowSubject::Window(window),
                source,
                index,
                follow,
            } => {
                let commanded = (*window).clone();
                let Some(window) = self.send_subject(window) else {
                    return CommandApplied::Rejected {
                        kind: KIND_SEND_WINDOW,
                        message: MSG_SEND_WINDOW,
                    };
                };
                // D5.2(e) clarification (User 2026-12-21): for 0.1, only
                // implicit CurrentFocus/HomeThenAction numbered follow sends
                // (1..=9) from a proved static secondary to an existing
                // primary target use the cross-output path here.
                if from_current_focus
                    && *follow
                    && matches!(source, SendSource::HomeThenAction)
                    && let Some(frozen) = frozen_send_source.as_ref()
                    && let Some((primary, target)) =
                        self.implicit_primary_numbered_follow_target(&window, frozen, *index, by_id)
                {
                    return self.start_output_send(
                        issue,
                        command_seq,
                        &window,
                        &primary,
                        &target,
                        *follow,
                        Some(&commanded),
                        by_id,
                        held_scopes,
                    );
                }
                let output = match source {
                    SendSource::Explicit(output) => output.clone(),
                    SendSource::HomeThenAction => {
                        let Some(resolved) = frozen_send_source.clone() else {
                            return CommandApplied::Rejected {
                                kind: KIND_SEND_WINDOW,
                                message: MSG_SEND_WINDOW,
                            };
                        };
                        resolved
                    }
                };
                self.start_numbered_send(
                    issue,
                    command_seq,
                    &window,
                    &output,
                    *index,
                    *follow,
                    Some(&commanded),
                    by_id,
                    held_scopes,
                )
            }
            WorldCommand::SetWorkspaceTiling {
                output,
                workspace,
                tiled,
            } => self.set_workspace_tiling(command_seq, output, &workspace.0, *tiled),
            WorldCommand::ToggleWorkspaceTiling { output, workspace } => {
                self.toggle_workspace_tiling(command_seq, output, &workspace.0)
            }
            WorldCommand::ToggleActiveWorkspaceTiling => {
                self.toggle_active_workspace_tiling(command_seq, held_scopes)
            }
            WorldCommand::MigrateWorkspace {
                source_output,
                target_output,
                workspace,
            } => self.start_migration(
                issue,
                command_seq,
                source_output,
                target_output,
                &workspace.0,
                held_scopes,
            ),
            WorldCommand::FocusDirectional { window, direction } => {
                self.focus_directional(issue, command_seq, window, *direction, by_id, held_scopes)
            }
            WorldCommand::MoveDirectional {
                window: WindowSubject::Window(window),
                direction,
                same_axis,
            } => self.move_directional(
                issue,
                command_seq,
                window,
                *direction,
                *same_axis,
                by_id,
                held_scopes,
            ),
            WorldCommand::SendDirectional {
                window: WindowSubject::Window(window),
                direction,
                follow,
            } => {
                let commanded = (*window).clone();
                let Some(window) = self.send_subject(window) else {
                    return CommandApplied::Rejected {
                        kind: KIND_SEND_WINDOW,
                        message: MSG_SEND_WINDOW,
                    };
                };
                self.send_directional(
                    issue,
                    command_seq,
                    &window,
                    *direction,
                    *follow,
                    Some(&commanded),
                    by_id,
                    held_scopes,
                )
            }
            WorldCommand::MigrateDirectional { direction } => {
                // Direction-only commands resolve no output: the frozen
                // pre-observation source (output plus its retained view)
                // applies verbatim, or the command refuses when the frozen
                // source is unknown. Same-report view settlement or
                // bootstrap must never retarget the current intent; the
                // strict topology target and all gates below run on staged
                // state unchanged.
                let Some((source, view)) = frozen_migration_source.clone() else {
                    return CommandApplied::Rejected {
                        kind: KIND_MIGRATION,
                        message: MSG_MIGRATION_SOURCE,
                    };
                };
                self.migrate_directional(
                    issue,
                    command_seq,
                    &source,
                    &view,
                    *direction,
                    by_id,
                    held_scopes,
                )
            }
            WorldCommand::ToggleMaximize {
                window: WindowSubject::Window(window),
            } => self.toggle_maximize_inner(command_seq, window, held_scopes, !from_current_focus),
            WorldCommand::SetSticky {
                window: WindowSubject::Window(window),
                value,
            } => self.execute_sticky_command(command_seq, window, Some(*value), held_scopes),
            WorldCommand::ToggleSticky {
                window: WindowSubject::Window(window),
            } => self.execute_sticky_command(command_seq, window, None, held_scopes),
            WorldCommand::SetFullscreen {
                window: WindowSubject::Window(window),
                value,
            } => self.execute_fullscreen_command(command_seq, window, Some(*value), held_scopes),
            WorldCommand::ToggleFullscreen {
                window: WindowSubject::Window(window),
            } => self.execute_fullscreen_command(command_seq, window, None, held_scopes),
            WorldCommand::Operation(command) => {
                self.execute_operation(issue, command_seq, command, by_id, held_scopes)
            }
            WorldCommand::Focus {
                window: WindowSubject::CurrentFocus,
                ..
            }
            | WorldCommand::Send {
                window: WindowSubject::CurrentFocus,
                ..
            }
            | WorldCommand::SendRelative {
                window: WindowSubject::CurrentFocus,
                ..
            }
            | WorldCommand::SendNumbered {
                window: WindowSubject::CurrentFocus,
                ..
            }
            | WorldCommand::MoveDirectional {
                window: WindowSubject::CurrentFocus,
                ..
            }
            | WorldCommand::SendDirectional {
                window: WindowSubject::CurrentFocus,
                ..
            }
            | WorldCommand::ToggleMaximize {
                window: WindowSubject::CurrentFocus,
            }
            | WorldCommand::SetSticky {
                window: WindowSubject::CurrentFocus,
                ..
            }
            | WorldCommand::ToggleSticky {
                window: WindowSubject::CurrentFocus,
            }
            | WorldCommand::SetFullscreen {
                window: WindowSubject::CurrentFocus,
                ..
            }
            | WorldCommand::ToggleFullscreen {
                window: WindowSubject::CurrentFocus,
            } => unreachable!("current-focus commands resolve before dispatch"),
        }
    }

    /// Maximize toggle: the focused subject only, over staged homing
    /// outside held scopes, with no retained transfer for the window. The
    /// [`crate::session::Session`] decision flips the maximized flag
    /// (fullscreen always maximizes with a fullscreen clear); the
    /// retained targets authorize the native transition while the result
    /// describes intent and the snapshot retains base membership. Never
    /// mutates topology. The composed route keeps the descriptive result only.
    /// Explicit commands check settled native focus; current-focus commands
    /// already carry proof from the execution cursor.
    pub(crate) fn toggle_maximize_inner(
        &mut self,
        command_seq: u64,
        window: &WindowId,
        held_scopes: &BTreeSet<DomainKey>,
        check_focus: bool,
    ) -> CommandApplied {
        if check_focus && self.world.staged.observation.focused_global != window.0 {
            return CommandApplied::Rejected {
                kind: KIND_FOCUS,
                message: MSG_FOCUS,
            };
        }
        let Some(home) = self.world.staged.homing.get(window).cloned() else {
            return CommandApplied::Rejected {
                kind: KIND_FOCUS,
                message: MSG_FOCUS,
            };
        };
        if held_scopes.contains(&home) {
            return CommandApplied::Rejected {
                kind: KIND_SCOPE_HELD,
                message: MSG_SCOPE_HELD,
            };
        }
        if !self
            .world
            .staged
            .domains
            .iter()
            .any(|domain| domain.readable && domain.key == home)
        {
            return CommandApplied::Rejected {
                kind: KIND_OPERATION,
                message: MSG_OPERATION,
            };
        }
        let Some(fact) = self.world.staged.facts.get(window) else {
            return CommandApplied::Rejected {
                kind: KIND_FOCUS,
                message: MSG_FOCUS,
            };
        };
        if self
            .world
            .settlement
            .retained
            .iter()
            .any(|transfer| matches!(&transfer.target.kind, TransferKind::Window(w) if w == window))
        {
            return CommandApplied::Rejected {
                kind: KIND_IN_FLIGHT,
                message: MSG_IN_FLIGHT,
            };
        }
        if !self
            .connection
            .capabilities()
            .is_some_and(|caps| caps.maximize)
        {
            // Core-composed route: a lifetime-local owned bit selects the
            // work-area frame under the existing per-row frame lane.
            return self.execute_composed_maximize(command_seq, window, home);
        }
        // Native route: safety refusals precede unknown mapping; unreadable
        // needed state consumes a typed StateUnknown rejection.
        if self.is_held_window(window)
            || fact.minimized == Some(true)
            || self.is_excluded_window(window)
        {
            return CommandApplied::Rejected {
                kind: KIND_OPERATION,
                message: MSG_OPERATION,
            };
        }
        let derived = self.derived_for(window);
        if derived.own_excluded || derived.excluded || derived.hidden {
            return CommandApplied::Rejected {
                kind: KIND_OPERATION,
                message: MSG_OPERATION,
            };
        }
        let (Some(fullscreen), Some(maximized)) = (fact.fullscreen, fact.maximized) else {
            self.world.command_result = Some(CommandResult::Rejected {
                kind: crate::world_report::CommandRejectKind::StateUnknown,
            });
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
        };
        let exitable = fact.fullscreen_exitable;
        self.execute_native_maximize(command_seq, window, home, fullscreen, maximized, exitable)
    }
}

impl WorldTransaction<'_> {
    /// Whether one window's sticky state blocks a whole-workspace move
    /// (swap or migration): a missing staged fact, or a null sticky fact
    /// without the shared secondary proof, refuses. Reported sticky
    /// and proven non-sticky never block (sticky stays, non-sticky
    /// moves). Semantic sticky intent does not lift this gate, as
    /// before: it only excludes the window from the movers through
    /// `derived_for(...).sticky` once the gate passes (for example on
    /// a proved secondary, where the null fact is allowed through).
    /// The secondary allowance additionally requires a non-host-owned
    /// host with native sticky support and proofs against the fact's
    /// current reported output in the staged capture, never a retained
    /// homing latch. Without native sticky support a null fact is the
    /// ordinary composed value, so nothing blocks here.
    pub(crate) fn unknown_sticky_blocks(engine: &WorldTransaction<'_>, window: &WindowId) -> bool {
        if !engine.native_sticky_supported() {
            return false;
        }
        let Some(fact) = engine.world.staged.facts.get(window) else {
            return true;
        };
        if fact.sticky.is_some() {
            return false;
        }
        let capabilities = engine.connection.capabilities();
        let secondary_allowed = capabilities
            .is_some_and(|caps| !caps.host_owned && caps.native_sticky)
            && crate::world_classification::sticky_null_unobservable_on_secondary(
                capabilities,
                &engine.world.staged.screens,
                &engine.world.staged.held_screens,
                engine.world.staged.observation.primary_output.as_ref(),
                fact.output.as_ref(),
            );
        !secondary_allowed
    }

    /// Retained member set for one global-unique swap side: the single-owner
    /// core membership homed at the source (tiled, float, minimized alike;
    /// floating scopes carry no session) plus staged facts homed there.
    pub(crate) fn swap_source_unknown_sticky(
        engine: &WorldTransaction<'_>,
        source: &DomainKey,
    ) -> bool {
        // Without native sticky support, `None` is the ordinary composed
        // value (the adapter has no sticky fact to read), so no member can
        // be unknown-sticky. The unresolved-fact hold applies only where
        // the host exposes the property and the read is genuinely missing.
        if !engine.native_sticky_supported() {
            return false;
        }
        // Unknown sticky (see `unknown_sticky_blocks`) must reject
        // actions requiring proven non-sticky, never silently swap a
        // partial subset. Proven sticky stays out; proven non-sticky
        // moves; a null fact on a proved secondary moves too.
        let mut candidates: Vec<WindowId> = Vec::new();
        for (window, state) in &engine.world.workspace.members {
            if state.home == *source {
                candidates.push(window.clone());
            }
        }
        for domain in &engine.world.staged.domains {
            if domain.key != *source {
                continue;
            }
            for window in &domain.windows {
                candidates.push(window.window.clone());
            }
            candidates.extend(domain.minimized.iter().cloned());
        }
        candidates.sort();
        candidates.dedup();
        candidates
            .iter()
            .any(|window| Self::unknown_sticky_blocks(engine, window))
    }

    /// Composed sticky windows stay out: they are all-desktop lifetimes,
    /// whether the host reports the native fact or core retains the intent
    /// (`derived_for(...).sticky`), never swapped member state. Sorted and
    /// deduplicated for deterministic settlement.
    pub(crate) fn swap_source_members(
        engine: &WorldTransaction<'_>,
        source: &DomainKey,
    ) -> Vec<WindowId> {
        let mut members: Vec<WindowId> = Vec::new();
        for (window, state) in &engine.world.workspace.members {
            if state.home == *source
                && engine.world.staged.homing.get(window).is_none_or(|home| {
                    home == source || !engine.known_workspace(&home.output, &home.workspace.0)
                })
            {
                members.push(window.clone());
            }
        }
        for domain in &engine.world.staged.domains {
            if domain.key != *source {
                continue;
            }
            for window in &domain.windows {
                members.push(window.window.clone());
            }
            members.extend(domain.minimized.iter().cloned());
        }
        members.retain(|window| !engine.derived_for(window).sticky);
        members.sort();
        members.dedup();
        members
    }

    /// Whether the bound host exposes a native sticky fact. Without it,
    /// `sticky: None` is the ordinary composed value rather than an
    /// unresolved read.
    fn native_sticky_supported(&self) -> bool {
        self.connection
            .capabilities()
            .is_some_and(|capabilities| capabilities.native_sticky)
    }

    /// Whole-workspace migration through the logical rings plus the
    /// retained layout rekey (R-WS-12): refusal reasons stay in the fixed
    /// vocabulary with no native writes. The moved logical workspace keeps
    /// its id, tree, order/shares, remembered focus and tiling mode; only
    /// its owning screen changes. The layout owns the transactional
    /// tree/order/gaps/float-overlay relocation (D8 carry included); this
    /// path only scopes, retains, and reports. Scope planning runs before
    /// the layout commit so a scope refusal never leaves a committed rekey;
    /// a layout refusal leaves scope, flights, and ordering exactly as before.
    /// The commit is immediately authoritative: the target scope publishes
    /// Controlled membership desire before any arrival, and unchanged
    /// reports never flap the source. Member arrival, target view, and
    /// source refill settle independently through the retained flight.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_migration(
        &mut self,
        _issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        source_output: &OutputId,
        target_output: &OutputId,
        workspace: &str,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        // Shared mode refuses whole-workspace migration with a reason
        // before any writes and no native settings mutation.
        if self.connection.workspace_mode_setting() == crate::workspace_scope::WorkspaceMode::Shared
        {
            return CommandApplied::Rejected {
                kind: KIND_MIGRATION,
                message: MSG_MIGRATION_SHARED,
            };
        }
        // A static primary-only secondary keeps one stable workspace and
        // authorizes no native create/delete/view: a migration naming one
        // as source or target refuses before any mutation instead of
        // refilling or appending on the secondary.
        if self.primary_only_static_output(&source_output.0)
            || self.primary_only_static_output(&target_output.0)
        {
            return CommandApplied::Rejected {
                kind: KIND_MIGRATION,
                message: MSG_MIGRATION,
            };
        }
        // Partial inventory fences: members and views must prove fully.
        if !self.world.staged.observation.inventory_complete {
            return CommandApplied::Rejected {
                kind: KIND_MIGRATION,
                message: MSG_MIGRATION_INVENTORY,
            };
        }
        let source_key = DomainKey {
            output: source_output.clone(),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        };
        let target_key = DomainKey {
            output: target_output.clone(),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        };
        // Logical homing prerequisites: the workspace lives in the source
        // ring, both screens are live and complete, and neither key is
        // held. Floating sources carry below by sessionless core-owned
        // membership remap (no retained session, no tree to relocate),
        // so only genuinely held scopes refuse here.
        let homed_source = self
            .world
            .workspace
            .mapping
            .get(&source_output.0)
            .is_some_and(|ring| ring.iter().any(|id| id == workspace));
        if !homed_source {
            return CommandApplied::Rejected {
                kind: KIND_MIGRATION,
                message: MSG_MIGRATION_SOURCE,
            };
        }
        let source_staged = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.key == source_key);
        let source_readable = source_staged.is_some_and(|d| d.readable);
        let target_complete = self.screen_complete(target_output) == Some(true);
        if !source_readable {
            return CommandApplied::Rejected {
                kind: KIND_MIGRATION,
                message: MSG_MIGRATION_SOURCE_UNREADABLE,
            };
        }
        if !target_complete {
            return CommandApplied::Rejected {
                kind: KIND_MIGRATION,
                message: MSG_MIGRATION_TARGET_INCOMPLETE,
            };
        }
        if held_scopes.contains(&source_key) || held_scopes.contains(&target_key) {
            return CommandApplied::Rejected {
                kind: KIND_SCOPE_HELD,
                message: MSG_SCOPE_HELD,
            };
        }
        // One flight per source workspace: a retained migration still
        // awaiting arrival fences a second commit.
        if self.world.settlement.retained.iter().any(|r| {
            matches!(&r.target.kind, TransferKind::Migration)
                && r.source_output == *source_output
                && r.source_workspace == workspace
        }) {
            return CommandApplied::Rejected {
                kind: KIND_MIGRATION,
                message: MSG_MIGRATION_FLIGHT,
            };
        }
        // The superseded leg's own members may still be on the destination
        // of a return move. Only foreign residents make that target occupied.
        let superseded = self.world.settlement.retained.iter().find(|flight| {
            flight.target.kind == TransferKind::Migration
                && flight.target.target_output == *source_output
                && flight.target.target_workspace == workspace
        });
        if self.world.staged.homing.iter().any(|(window, key)| {
            key == &target_key && superseded.is_none_or(|flight| !flight.members.contains(window))
        }) {
            return CommandApplied::Rejected {
                kind: KIND_MIGRATION,
                message: MSG_MIGRATION_RESIDUE,
            };
        }
        let Some((direction, direction_token)) =
            self.reciprocal_direction_for(source_output, target_output)
        else {
            return CommandApplied::Rejected {
                kind: KIND_MIGRATION,
                message: MSG_MIGRATION_RECIPROCAL,
            };
        };
        let _ = direction;
        // Target scope geometry: the target screen's work area with its
        // own gaps. Inset exhaustion refuses with no mutation.
        let target_screen = self
            .world
            .staged
            .screens
            .iter()
            .find(|screen| screen.output == *target_output);
        let Some((work_area, gap, outer_gap)) = target_screen.and_then(|screen| {
            Some((
                screen.work_area,
                WorldEngine::scale_once(self.connection.gap_setting(), screen.scale)?,
                WorldEngine::scale_once(self.connection.outer_gap_setting(), screen.scale)?,
            ))
        }) else {
            return CommandApplied::Rejected {
                kind: KIND_MIGRATION,
                message: MSG_MIGRATION_TARGET_GEOMETRY,
            };
        };
        let Some(work_area) = work_area else {
            return CommandApplied::Rejected {
                kind: KIND_MIGRATION,
                message: MSG_MIGRATION_TARGET_GEOMETRY,
            };
        };
        let projected = match crate::geometry::inset_bounds(work_area, outer_gap) {
            Ok(projected) => projected,
            Err(_) => {
                return CommandApplied::Rejected {
                    kind: KIND_MIGRATION,
                    message: MSG_MIGRATION_TARGET_GEOMETRY,
                };
            }
        };
        let target_domain = OutputDomain {
            id: target_output.clone(),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
            bounds: projected,
            gap,
            adjacent: BTreeMap::new(),
        };
        if !target_domain.validate() {
            return CommandApplied::Rejected {
                kind: KIND_MIGRATION,
                message: MSG_MIGRATION_TARGET_GEOMETRY,
            };
        }
        // Unknown sticky never partially migrates: a source member
        // without proven sticky state refuses with no mutation, even on
        // the tiled session path below.
        if Self::swap_source_unknown_sticky(self, &source_key) {
            return CommandApplied::Rejected {
                kind: KIND_MIGRATION,
                message: MSG_MIGRATION,
            };
        }
        let source_staged = source_staged.expect("readable source staged");
        let staged_output = OutputDomain {
            id: source_key.output.clone(),
            workspace: source_key.workspace.clone(),
            bounds: source_staged.bounds,
            gap: source_staged.gap,
            adjacent: BTreeMap::new(),
        };
        let Some(inset_source) =
            crate::world_engine::inset_world_domain(&staged_output, source_staged.outer_gap)
        else {
            return CommandApplied::Rejected {
                kind: KIND_SCOPE_HELD,
                message: MSG_SCOPE_HELD,
            };
        };
        // Floating sources carry by sessionless core-owned membership
        // remap: the workspace holds no retained session (the sweep skips
        // floating scopes), so there is no tree to relocate and no fake
        // session is built. Members ride core membership plus staged
        // homing with stable identities (sticky stays physical, via the
        // shared collector), and the authoritative mapping/refill/
        // retained-transfer commit below runs unchanged. No focus or
        // frame writes either way.
        if self.world.floating_scopes.contains(&source_key) {
            let members = Self::swap_source_members(self, &source_key);
            let floats = members
                .iter()
                .filter(|window| {
                    self.derived_for(window).floating
                        || self
                            .world
                            .workspace
                            .members
                            .get(*window)
                            .is_some_and(|state| state.floating)
                })
                .count();
            return self.commit_migration(
                command_seq,
                source_output,
                target_output,
                workspace,
                direction_token,
                members,
                floats,
                held_scopes,
            );
        }
        let observed = self.shielded_windows(&source_key, &source_staged.windows);
        match self.world.layout.migrate_workspace(
            &inset_source,
            source_staged.outer_gap,
            &source_staged.focused,
            &observed,
            &target_domain,
        ) {
            Ok(outcome) => {
                // Full relocated member set from the committed target slot
                // (tiled links plus carried float exceptions) with stable
                // window identities, plus non-sticky hidden-lane lifetimes
                // (minimized or host-hidden) homed at the source: the
                // adapter actuates each member exactly once under the
                // stable transfer identity below, with truthful partial
                // attempt reporting. Raw facts stay distinct; the derived
                // lane decides hidden and composed sticky.
                let mut members = outcome.members;
                for (window, homed) in &self.world.staged.homing {
                    let derived = self.derived_for(window);
                    if homed == &source_key
                        && !members.iter().any(|member| member == window)
                        && derived.hidden
                        && !derived.sticky
                    {
                        members.push(window.clone());
                    }
                }
                members.sort();
                self.commit_migration(
                    command_seq,
                    source_output,
                    target_output,
                    workspace,
                    direction_token,
                    members,
                    outcome.floats,
                    held_scopes,
                )
            }
            Err(err) => reject_workspace_migration_failure(err),
        }
    }

    /// Authoritative migration commit shared by the tiled (layout-relocated)
    /// and floating (core-membership-only) paths: migration
    /// provenance, the logical-id ring move with its tiling mode, both
    /// view updates, source refill (or a fresh trailing), the retained
    /// refill-view plus migration transfers, and the single-owner
    /// membership rekey. No focus or frame writes: settlement proves
    /// arrival through member homing plus both views.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn commit_migration(
        &mut self,
        command_seq: u64,
        source_output: &OutputId,
        target_output: &OutputId,
        workspace: &str,
        direction_token: &str,
        mut members: Vec<WindowId>,
        floats: usize,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let source_key = DomainKey {
            output: source_output.clone(),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        };
        let target_key = DomainKey {
            output: target_output.clone(),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        };
        let operation_id = format!("op-{command_seq}");
        self.supersede_migration(&source_key, target_output, &operation_id, &mut members);
        self.world.command_result = Some(CommandResult::Migration {
            direction: match direction_token {
                "left" => Direction::Left,
                "right" => Direction::Right,
                "up" => Direction::Up,
                _ => Direction::Down,
            },
            source: source_key.clone(),
            target: target_key.clone(),
            members: members.clone(),
            floats,
        });
        // Native-free selection route: without host-owned domains, the
        // migration binds one frozen selection covering both outputs
        // (target plus the actual source view) instead of the refill
        // View child plus logical echo gates. Only host-owned migrations
        // keep the legacy refill-child path.
        let selection_route = !self.connection.host_owned_workspace_domains();
        // Authoritative ring move: the logical id changes screens,
        // landing after the target's current view (append when the
        // target view is unknown). Tiling mode follows the id.
        let source_index = self
            .world
            .workspace
            .mapping
            .get(&source_output.0)
            .and_then(|ring| ring.iter().position(|id| id == workspace));
        let prev_source_view = self.world.workspace.views.get(&source_output.0).cloned();
        let prev_target_view = self.world.workspace.views.get(&target_output.0).cloned();
        if let Some(ring) = self.world.workspace.mapping.get_mut(&source_output.0) {
            ring.retain(|id| id != workspace);
        }
        let anchor_view = self.effective_view(target_output);
        let insert_at = anchor_view
            .clone()
            .and_then(|view| {
                self.world
                    .workspace
                    .mapping
                    .get(&target_output.0)
                    .and_then(|ring| ring.iter().position(|id| id == &view))
                    .map(|pos| pos + 1)
            })
            .unwrap_or_else(|| {
                self.world
                    .workspace
                    .mapping
                    .get(&target_output.0)
                    .map(Vec::len)
                    .unwrap_or(0)
            });
        {
            let ring = self
                .world
                .workspace
                .mapping
                .entry(target_output.0.clone())
                .or_default();
            let at = insert_at.min(ring.len());
            ring.insert(at, workspace.to_owned());
        }
        self.carry_tiling(workspace, &source_output.0, &target_output.0);
        // Floating scope follows the id exactly like the tiling mode
        // above (mirroring the global-swap commit): without this the
        // commit reply publishes the floating target as a tiled scope
        // until the next report recomputes it, stalling the flight
        // mid-actuation and dropping arrived members from the rows.
        if self.world.floating_scopes.remove(&DomainKey {
            output: source_output.clone(),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        }) {
            self.world.floating_scopes.insert(DomainKey {
                output: target_output.clone(),
                workspace: crate::directional::WorkspaceId(workspace.to_owned()),
            });
        }
        self.world
            .workspace
            .views
            .insert(target_output.0.clone(), workspace.to_owned());
        // The emptied source shows the refill (or a fresh trailing
        // when nothing remains); views always name a ring member.
        let refill = self.logical_source_refill(source_output, workspace);
        if self
            .world
            .workspace
            .mapping
            .get(&source_output.0)
            .is_some_and(Vec::is_empty)
        {
            self.create_trailing_workspace(source_output, self.connection.default_tiled());
        }
        let source_view = refill.clone().unwrap_or_else(|| {
            self.world
                .workspace
                .mapping
                .get(&source_output.0)
                .and_then(|ring| ring.first().cloned())
                .unwrap_or_default()
        });
        if !source_view.is_empty() {
            self.world
                .workspace
                .views
                .insert(source_output.0.clone(), source_view.clone());
        }
        // D9: previous ids leaving the source scope clear in both history
        // pairs. The refill above already read the pre-move remembered
        // entry; from here the migrated id is out of the source scope and
        // must never resolve as a toggle target there. Shared mode keeps
        // both entries while the id lives in the unified order.
        if self.connection.workspace_mode_setting() == crate::workspace_scope::WorkspaceMode::Shared
        {
            let live = self
                .world
                .workspace
                .mapping
                .get(&target_output.0)
                .cloned()
                .unwrap_or_default();
            self.world
                .workspace
                .history
                .clear_shared_previous_id_leaving_scope(workspace, &live);
        } else {
            self.world
                .workspace
                .history
                .clear_previous_ids_leaving_scope(&source_output.0, workspace);
        }
        // The actual source view is frozen here (before any retained
        // settlement reads it): the selection pending below carries it
        // and settlement never recomputes it per report.
        let pending_selection = if selection_route || self.connection.shared_roster_slots() {
            let mut affected = vec![source_output.clone(), target_output.clone()];
            affected.sort();
            affected.dedup();
            // Both actually chosen selected workspaces: the migrated
            // target plus the source view now shown (the refill, or the
            // fresh trailing when the source emptied), regardless of the
            // refill Option.
            let mut selected = vec![target_key.clone()];
            if !source_view.is_empty() {
                selected.push(DomainKey {
                    output: source_output.clone(),
                    workspace: crate::directional::WorkspaceId(source_view.clone()),
                });
            }
            // The source's old view leaves with the workspace: no
            // departing grant there, so in-flight members never take a
            // dangling hide. The target's replaced view hides its
            // stayers exactly like an ordinary selection.
            let departing: Vec<DomainKey> = prev_target_view
                .clone()
                .filter(|view| view != workspace)
                .map(|view| DomainKey {
                    output: target_output.clone(),
                    workspace: crate::directional::WorkspaceId(view),
                })
                .into_iter()
                .collect();
            // D6: only the moved active client refocuses, resolved from
            // the already-carried foreground state when it names a member
            // with a grantable arrival subject; empty, sticky-active (not
            // a member), and minimized/ineligible subjects resolve to no
            // focus with no fallback member. Never invents activation.
            let focus = {
                let foreground = self.world.staged.observation.focused_global.clone();
                let candidate = WindowId(foreground);
                if !candidate.0.is_empty()
                    && members.contains(&candidate)
                    && (if selection_route {
                        self.selection_route_eligible(&candidate, &target_key, held_scopes)
                    } else {
                        self.host_selection_route_eligible(&candidate, &source_key, held_scopes)
                    })
                {
                    Some(candidate)
                } else {
                    None
                }
            };
            let rev = self.world.state_revision + 1;
            Some(crate::world_selection::PendingSelection {
                command_seq: Some(command_seq),
                parent_op: format!("op-{command_seq}"),
                focus: focus.clone(),
                focus_home: target_key.clone(),
                selected,
                departing,
                affected_outputs: affected,
                rev,
                obs: self.world.staged.observation.observation_seq,
                follow_mover: false,
                scoped_pick: false,
                view_plan: BTreeMap::new(),
            })
        } else {
            None
        };
        self.note_command(command_seq);
        if let Some(pending) = pending_selection.clone() {
            // Latest intent wins on both outputs: supersede retained
            // selection authorization and prune stale View flights
            // (no paired refill child rides this route).
            self.prune_selection_for_outputs(&pending.affected_outputs);
            self.supersede_views_on(&pending.affected_outputs);
            self.scratch.pending_selection = Some(pending);
        }
        // R-WS-12 source-refill actuation: retain the core-chosen
        // refill view on the source output so the adapter shows it
        // from the core result (retained views win in plan_outputs
        // and actuate through the shared view path). An emptied
        // source (no refill) shows its fresh trailing instead. The
        // native-free selection route owns both views through the
        // frozen binding instead and mints no refill child.
        if !selection_route && let Some(refill) = refill.clone() {
            self.supersede_views_on(std::slice::from_ref(source_output));
            self.world.settlement.retained.push(RetainedTransfer {
                target: TransferTarget {
                    operation_id: format!("op-{command_seq}-refill"),
                    kind: TransferKind::View,
                    target_output: source_output.clone(),
                    target_workspace: refill,
                    follow: false,
                    held: false,
                },
                policy: false,
                fresh_placement: false,
                command_seq: Some(command_seq),
                source_output: source_output.clone(),
                source_workspace: workspace.to_owned(),
                members: Vec::new(),
                migration_refill: None,
                migration_parent_op: Some(format!("op-{command_seq}")),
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
        let initial_empty = members.is_empty();
        let selection_rev = pending_selection.as_ref().map(|pending| pending.rev);
        // Zero-member native-free migrations carry no membership to await,
        // so they retain no Migration flight at all: the logical move is
        // already committed above and any visibility obligations ride the
        // frozen selection binding (which may still pend on a refill
        // stayer). Retaining an empty parent would force a meaningless
        // next-report wake just to retire it. Native-owned empty
        // migrations still retain the parent for their view-proof path.
        // The migration's view proof on the target output replaces any
        // earlier follow there.
        self.world.settlement.view_follows.remove(target_output);
        if !(selection_route && initial_empty) {
            self.world.settlement.retained.push(RetainedTransfer {
                target: TransferTarget {
                    operation_id,
                    kind: TransferKind::Migration,
                    target_output: target_output.clone(),
                    target_workspace: workspace.to_owned(),
                    follow: false,
                    held: false,
                },
                policy: false,
                fresh_placement: false,
                command_seq: Some(command_seq),
                source_output: source_output.clone(),
                source_workspace: workspace.to_owned(),
                members,
                migration_refill: refill,
                migration_parent_op: None,
                migration_initial_empty: initial_empty,
                migration_source_index: source_index,
                migration_source_view: prev_source_view,
                migration_target_view: prev_target_view,
                migration_terminal: None,
                migration_selection_rev: selection_rev,
                pending_member: None,
                member_predecessors: Vec::new(),
                predecessor_overflowed: false,
                pending_members: BTreeMap::new(),
                pending_view: None,
                detached_destination: None,
                swap: None,
            });
        }
        if pending_selection.is_none()
            && self
                .world
                .focus
                .active_output
                .as_ref()
                .is_some_and(|active| active != target_output)
            && let Some(flight) = self.world.settlement.retained.last()
            && flight.command_seq == Some(command_seq)
            && flight.target.kind == TransferKind::Migration
            && self.world.staged.observation.foreground_known
            && let Some(window) = flight
                .members
                .iter()
                .find(|member| member.0 == self.world.staged.observation.focused_global)
        {
            self.scratch.active_focus_destination = None;
            if let Some(pending) = &mut self.world.focus.pending_focus {
                pending.active_destination = None;
            }
            self.world.focus.pending_active_candidate =
                Some(crate::world_focus_state::PendingActiveCandidate {
                    window: window.clone(),
                    destination: DomainKey {
                        output: target_output.clone(),
                        workspace: WorkspaceId(workspace.to_owned()),
                    },
                    command_seq,
                });
        }
        // Single-owner membership follows the logical id: every
        // member homed at the source rekeys to the target.
        self.rekey_members(workspace, &source_output.0, &target_output.0);
        // The native-free selection route carries the follow-style
        // arrival grant: the focus effect waits until the destination
        // is shown, and the frozen binding owns both views through
        // the existing selection completion. Focusless (empty, or no
        // eligible focus) binds the same frozen scope with no effect.
        if let Some(pending) = pending_selection
            && let Some(focus) = pending.focus.clone()
        {
            let _ = self.record_command_focus(&focus, held_scopes);
            let mut effect = OneShotEffect::explicit_focus(command_seq, focus, pending.rev);
            effect.await_shown = true;
            return CommandApplied::Effect(effect);
        }
        CommandApplied::NoEffect
    }

    /// Read-only resolution of one positional select command's exact target:
    /// the sole owner of what `SelectNumbered`, `SelectRelative`,
    /// `SelectPrevious`, and `SelectTrailing` resolve to, consumed by both
    /// dispatch and [`WorldEngine::preview_selection`]. It never mutates the
    /// world: the trailing mint and the shared-native-roster padding mint stay
    /// on the mutating dispatch side, and both history lanes resolve through
    /// their read-only peeks, so a preview cannot clear retained history. A
    /// stale previous entry is carried as data; only dispatch clears it.
    /// Explicit `SelectWorkspace` never reaches here: it is already exact and
    /// keeps its own global-swap dispatch lane.
    pub(crate) fn resolve_positional_selection(&self, command: &WorldCommand) -> SelectionTarget {
        let ctx = crate::world_engine::RawRouting::from_staged(&self.world.staged);
        match command {
            WorldCommand::SelectNumbered { output, index } => {
                let Some(resolved) = self.resolve_selection_output(&ctx, output.as_ref()) else {
                    return SelectionTarget::Unknown { output: None };
                };
                match self
                    .resolve_selection_ring(&ctx, &resolved)
                    .and_then(|ring| resolve_numbered(&ring, *index))
                {
                    Some(workspace) => SelectionTarget::Existing {
                        output: resolved,
                        workspace,
                    },
                    None => SelectionTarget::Unknown {
                        output: Some(resolved),
                    },
                }
            }
            WorldCommand::SelectRelative { output, delta } => {
                let Some(resolved) = self.resolve_selection_output(&ctx, output.as_ref()) else {
                    return SelectionTarget::Unknown { output: None };
                };
                let current = self.logical_command_view(&resolved).unwrap_or_default();
                match self
                    .resolve_selection_ring(&ctx, &resolved)
                    .and_then(|ring| resolve_relative_step(&ring, &current, *delta))
                {
                    Some(workspace) => SelectionTarget::Existing {
                        output: resolved,
                        workspace,
                    },
                    None => SelectionTarget::Unknown {
                        output: Some(resolved),
                    },
                }
            }
            WorldCommand::SelectPrevious { output } => {
                let Some(resolved) = self.resolve_selection_output(&ctx, output.as_ref()) else {
                    return SelectionTarget::Unknown { output: None };
                };
                // Shared mode walks the one shared logical history over the
                // unified order; scoped modes use the per-output logical
                // entry. Resolution runs against the logical command view
                // and its execution-time toggle, so Previous never waits
                // for a native write to land. Both reads are read-only; the
                // stale bit is what dispatch later clears.
                let live: Vec<String> = self.selection_ring(&ctx, &resolved);
                let current = self.logical_command_view(&resolved).unwrap_or_default();
                let decision = if self.connection.workspace_mode_setting()
                    == crate::workspace_scope::WorkspaceMode::Shared
                {
                    self.world
                        .workspace
                        .history
                        .peek_shared_logical_for(&live, &current)
                } else {
                    self.world.workspace.history.peek_logical_previous_for(
                        &resolved.0,
                        &live,
                        &current,
                    )
                };
                match decision.target {
                    PreviousTarget::Select(workspace) => SelectionTarget::Existing {
                        output: resolved,
                        workspace,
                    },
                    PreviousTarget::AlreadyThere(workspace) => SelectionTarget::AlreadyThere {
                        output: resolved,
                        workspace,
                    },
                    PreviousTarget::NoHistory => SelectionTarget::NoEffect {
                        output: resolved,
                        stale_previous: decision.stale,
                    },
                }
            }
            WorldCommand::SelectTrailing { output } => {
                let Some(resolved) = self.resolve_selection_output(&ctx, output.as_ref()) else {
                    return SelectionTarget::Unknown { output: None };
                };
                let ring = self.selection_ring(&ctx, &resolved);
                let occupied = self.ring_occupied(&resolved);
                // GN4: a native dynamic roster never mints an unbacked
                // trailing row and never reuses one (the bootstrap
                // fallback on an incomplete initial report); preview
                // and dispatch both refuse those shapes as unknown (a
                // static secondary keeps its view-output refusal
                // downstream).
                if self.native_dynamic_trailing_unbacked(&ring, &occupied, &resolved.0) {
                    return SelectionTarget::Unknown {
                        output: Some(resolved),
                    };
                }
                match resolve_trailing(&ring, &occupied) {
                    TrailingSelection::Reuse(workspace) => SelectionTarget::Existing {
                        output: resolved,
                        workspace,
                    },
                    TrailingSelection::Create => {
                        SelectionTarget::TrailingCreate { output: resolved }
                    }
                }
            }
            _ => SelectionTarget::Unsupported,
        }
    }

    /// Dispatch-only companion to read-only previous resolution: drop the
    /// retained logical entry that resolution reported stale (outside the
    /// consulted scope), exactly as the mutating history resolvers did
    /// before. Previews never call this, so a stale entry survives a preview
    /// and is cleared on execution. The observed pair validates on its own
    /// observation paths and is untouched here.
    pub(crate) fn forget_stale_previous(&mut self, output: &OutputId) {
        if self.connection.workspace_mode_setting() == crate::workspace_scope::WorkspaceMode::Shared
        {
            self.world
                .workspace
                .history
                .forget_shared_logical_previous();
        } else {
            self.world
                .workspace
                .history
                .forget_logical_previous(&output.0);
        }
    }
}

/// Internal read-only select target: the dispatch-facing twin of
/// [`SelectionResolution`]. It additionally carries the dispatch-only history
/// staleness bit, which never crosses the adapter preview boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SelectionTarget {
    Existing {
        output: OutputId,
        workspace: String,
    },
    TrailingCreate {
        output: OutputId,
    },
    /// `stale_previous` marks a retained previous entry outside the
    /// consulted scope: dispatch clears exactly that entry, previews report
    /// plain no-effect.
    NoEffect {
        output: OutputId,
        stale_previous: bool,
    },
    /// Previous already names the shown workspace: dispatch runs the
    /// unchanged cross-display focus route (same output stays a no-op),
    /// previews report the shown workspace as the existing target.
    AlreadyThere {
        output: OutputId,
        workspace: String,
    },
    Unknown {
        output: Option<OutputId>,
    },
    Unsupported,
}

impl From<SelectionTarget> for SelectionResolution {
    fn from(target: SelectionTarget) -> Self {
        match target {
            SelectionTarget::Existing { output, workspace } => {
                SelectionResolution::Existing { output, workspace }
            }
            SelectionTarget::TrailingCreate { output } => {
                SelectionResolution::TrailingCreate { output }
            }
            SelectionTarget::NoEffect { output, .. } => SelectionResolution::NoEffect { output },
            SelectionTarget::AlreadyThere { output, workspace } => {
                SelectionResolution::Existing { output, workspace }
            }
            SelectionTarget::Unknown { output } => SelectionResolution::Unknown { output },
            SelectionTarget::Unsupported => SelectionResolution::Unsupported,
        }
    }
}

impl WorldEngine {
    /// Read-only preview of the exact target a select command resolves to
    /// under the current retained world and settings, before any dispatch.
    /// Shares [`WorldTransaction::resolve_positional_selection`] with
    /// dispatch, so a preview and the dispatch that follows it on unchanged
    /// state cannot disagree, and never runs a command: no trailing mint, no
    /// shared-native-roster padding mint, no history clear, no view flight.
    ///
    /// An explicit `SelectWorkspace` previews its named output and workspace
    /// provisionally: the caller still admits against the actual dispatch and
    /// reply. The shared-native-roster relative `+1` lane reports
    /// [`SelectionResolution::Unsupported`] because dispatch may mint a
    /// padding slot first, and non-select commands report it too.
    #[must_use]
    pub fn preview_selection(&mut self, command: &WorldCommand) -> SelectionResolution {
        if matches!(command, WorldCommand::SelectRelative { delta: 1, .. })
            && self.connection.shared_roster_slots()
        {
            return SelectionResolution::Unsupported;
        }
        let prev_transfers = self
            .replay
            .as_ref()
            .map(|replay| replay.reply.transfers.as_slice())
            .unwrap_or(&[]);
        let tx = WorldTransaction::new(&self.connection, prev_transfers, &mut self.world);
        match command {
            WorldCommand::SelectWorkspace { output, workspace } => SelectionResolution::Existing {
                output: output.clone(),
                workspace: workspace.0.clone(),
            },
            _ => tx.resolve_positional_selection(command).into(),
        }
    }
}

pub(crate) enum CommandApplied {
    Effect(OneShotEffect),
    NoEffect,
    /// Exact already-current detached no-op: no flight, effect, or focus.
    /// The run maps this to the normal
    /// [`CommandDisposition::RedundantDetached`](crate::world_report::CommandDisposition)
    /// disposition for the command sequence.
    RedundantDetached(DetachedDestination),
    Rejected {
        kind: &'static str,
        message: &'static str,
    },
}

#[cfg(test)]
#[path = "primary_only_authority_tests.rs"]
mod primary_only_authority_tests;

fn reject_workspace_migration_failure(err: WorkspaceMigrationFailure) -> CommandApplied {
    match err {
        WorkspaceMigrationFailure::Layout(LayoutFailure::Semantics(kind)) => {
            CommandApplied::Rejected {
                kind: kind.as_str(),
                message: kind.message(),
            }
        }
        WorkspaceMigrationFailure::Layout(LayoutFailure::RevisionLimit { .. }) => {
            CommandApplied::Rejected {
                kind: REVISION_EXHAUSTED_KIND,
                message: REVISION_EXHAUSTED_MESSAGE,
            }
        }
        WorkspaceMigrationFailure::SameOutput => CommandApplied::Rejected {
            kind: "cross-domain-mismatch",
            message: "command target does not match the target domain",
        },
        WorkspaceMigrationFailure::OverlayPresent => CommandApplied::Rejected {
            kind: "overlay-present",
            message: "workspace contains an unexplained fit-excluded member",
        },
        WorkspaceMigrationFailure::DomainMismatch => CommandApplied::Rejected {
            kind: "domain-mismatch",
            message: "domain outer gap does not match retained state",
        },
    }
}
