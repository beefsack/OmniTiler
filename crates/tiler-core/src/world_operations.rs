//! World operation bridge: typed command execution and settlement.
//!
//! Split from [`crate::world_commands`]: same `impl WorldEngine` ownership,
//! only relocated for source size. Owns the typed operation routes through
//! [`crate::world_layout::WorldLayout`], directional pairs, drag sources, and
//! transfer/focus settlement. Transition entry points stay on the engine; this
//! module only extends its `impl`.

use crate::world_transaction::WorldTransaction;
use std::collections::{BTreeMap, BTreeSet};

use crate::boundary::CoreCommand;
use crate::bounds::is_opaque_id;
use crate::contract::{REVISION_EXHAUSTED_KIND, REVISION_EXHAUSTED_MESSAGE};
use crate::directional::{
    Axis, Direction, OutputId, SameAxisMove, WindowId, WindowSubject, WorkspaceId,
};
use crate::geometry::Rect;
use crate::seed::EngineWindow;
use crate::session::{DomainKey, OutputDomain, RefusalKind};
use crate::world_attempts::PropertyAttempt;
use crate::world_engine::{
    KIND_DIRECTION, KIND_MIGRATION, KIND_OPERATION, KIND_SCOPE_HELD, KIND_SEND_TARGET,
    KIND_SEND_WINDOW, MSG_DIRECTION, MSG_MIGRATION_TOPOLOGY, MSG_MIGRATION_TOPOLOGY_UNREADABLE,
    MSG_OPERATION, MSG_SCOPE_HELD, MSG_SEND_TARGET, MSG_SEND_WINDOW, RetainedTransfer, WorldEngine,
};
use crate::world_layout::{
    FreshDomainFailure, LayoutFailure, LocalOperationContext, LocalOperationFailure,
    PairMoveOutcome, PairOperationContext, PairOperationFailure, RetainedReconcileFailure,
};
use crate::world_report::{
    CommandResult, FocusDirectionalSubject, OneShotEffect, TransferKind, TransferTarget,
    WorldCommand,
};
use crate::world_settlement_state::MAX_MEMBER_PREDECESSORS;

use crate::world_commands::CommandApplied;

/// Source-first pair geometry and combined shielded observation for one
/// directional pair operation.
type PairOperationInputs = (
    OutputDomain,
    OutputDomain,
    i32,
    i32,
    WindowId,
    Vec<EngineWindow>,
    Vec<WindowId>,
);

impl WorldTransaction<'_> {
    /// Effective operation focus for one internal command: the session's
    /// post-previous-command focus when a prior batch command established
    /// it (a session value change since the batch baseline snapshot, or
    /// actual in-batch command provenance even when the value matches the
    /// baseline) and it resolves to a window homed in `domain`, else the
    /// staged (native capture) focus unchanged. Batch commands share one
    /// native capture, so later commands must not restage stale native
    /// focus - but unchanged native lag also never overrides the session:
    /// only actual in-batch command focus counts, never mere retained
    /// state. Raw native facts are never rewritten, only the carried
    /// event focus. A genuine empty staged focus keeps its no-focus
    /// meaning unless a prior batch command set a valid focus after it;
    /// retained pre-batch session state (including MRU fallback) never
    /// promotes itself over the staged capture here.
    pub(crate) fn effective_operation_focus(
        &self,
        domain: &DomainKey,
        staged_focus: &WindowId,
    ) -> WindowId {
        // Command-scoped implicit subject authority: the currently executing
        // implicit command resolved its subject from the preserved core slot
        // before dispatch, so the operation event carries that subject even
        // when the staged native focus lags unchanged behind it. Only the
        // `WorldCommand::Implicit` arm sets this, and only for its own
        // dispatch, so explicit seams keep their native gates unchanged.
        // Guarded to the homed live subject: a subject that is empty or not
        // homed in this domain falls through to the session logic below.
        if let Some(subject) = self.world.focus.implicit_event_focus.clone()
            && !subject.0.is_empty()
            && self.world.staged.homing.get(&subject).as_ref() == Some(&domain)
        {
            return subject;
        }
        if let Some(focus_leaf) = self.world.layout.focus_leaf(domain) {
            let current = self
                .world
                .layout
                .window_for_leaf(domain, focus_leaf)
                .filter(|window| self.world.staged.homing.get(window).as_ref() == Some(&domain));
            // Batch-only baseline: only an entry snapped for the active
            // batch counts. No entry means no active batch, so fall back
            // to the staged capture - never treat a missing entry as a
            // None baseline, which would promote stale retained session
            // focus over fresh observations outside the batch loop.
            if let Some(base) = self.world.focus.batch_base_focus.get(domain) {
                if let Some(window) = current.as_ref()
                    && Some(window) != base.as_ref()
                {
                    return window.clone();
                }
                // Same-as-baseline still counts when an actual batch command
                // established it: an explicit in-batch Focus at the
                // already-focused sole member changes no session value, but
                // the live focus is still post-prior core state. Genuine
                // empty never marks (empty records fail closed), and
                // outside-batch retained focus has no baseline entry, so
                // both still fall back to the staged capture unchanged.
                if let Some(window) = current.as_ref()
                    && self.world.focus.batch_command_focus.contains(window)
                {
                    return window.clone();
                }
            }
        }
        staged_focus.clone()
    }

    /// Snapshot the current per-domain session focus as the batch
    /// baseline: one entry per live session, resolved to its focused
    /// window when homed in that same domain. Taken once per capture
    /// after observation incorporation and before the first batch
    /// command, so [`WorldEngine::effective_operation_focus`] can tell a
    /// prior batch command's focus apart from retained pre-batch state.
    pub(crate) fn snapshot_batch_focus_baseline(&mut self) {
        let mut base: BTreeMap<DomainKey, Option<WindowId>> = BTreeMap::new();
        // Provenance starts empty every capture: only commands in THIS
        // batch may mark, never admission or a previous run.
        self.world.focus.batch_command_focus.clear();
        for key in self.world.layout.domain_keys() {
            let resolved = self
                .world
                .layout
                .focus_leaf(&key)
                .and_then(|focus_leaf| self.world.layout.window_for_leaf(&key, focus_leaf))
                .filter(|window| self.world.staged.homing.get(window).as_ref() == Some(&&key));
            base.insert(key, resolved);
        }
        self.world.focus.batch_base_focus = base;
    }

    /// Typed operation route: dispatches explicit sends, migrations, domain
    /// releases, cross-output directional/drag pair operations, and local
    /// layout operations directly against [`crate::world_layout::WorldLayout`].
    /// Send operations retain a window transfer like [`WorldCommand::Send`];
    /// directional focus emits one at-most-once effect; read-only queries
    /// reconcile only. Cross-output move/focus carry the core-topology-derived
    /// directional pair (strict unique-reciprocal, never carried adjacency,
    /// never silently local); cross-output drag sources carry the source-first
    /// pair with combined rows; directional migration resolves through the
    /// world migration path; domain release drops the retained domain. Anything
    /// unresolvable refuses without mutation, never silently degrades.
    pub(crate) fn execute_operation(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        command: &CoreCommand,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        match command {
            CoreCommand::SendToWorkspace {
                window,
                target_output,
                target_workspace,
                follow,
            } => self.start_send(
                issue,
                command_seq,
                window,
                target_output,
                &target_workspace.0,
                *follow,
                by_id,
                held_scopes,
            ),
            CoreCommand::SendToOutput {
                window,
                target_output,
                target_workspace,
                follow,
            } => self.start_output_send(
                issue,
                command_seq,
                window,
                target_output,
                &target_workspace.0,
                *follow,
                by_id,
                held_scopes,
            ),
            CoreCommand::MigrateWorkspace { direction } => {
                self.operation_migration(issue, command_seq, *direction, by_id, held_scopes)
            }
            CoreCommand::ReleaseDomain => {
                self.operation_release(command_seq, command, by_id, held_scopes)
            }
            CoreCommand::Move {
                window,
                direction,
                cross_output_transfer,
                ..
            } if *cross_output_transfer => self.operation_directional(
                issue,
                command_seq,
                command,
                window,
                *direction,
                None,
                by_id,
                held_scopes,
            ),
            CoreCommand::Focus {
                window,
                direction,
                cross_output_transfer,
                ..
            } if *cross_output_transfer => self.operation_directional(
                issue,
                command_seq,
                command,
                window,
                *direction,
                None,
                by_id,
                held_scopes,
            ),
            CoreCommand::DragDrop { source, .. } | CoreCommand::DragPreview { source, .. }
                if source.is_some() =>
            {
                self.operation_drag(issue, command_seq, command, by_id, held_scopes)
            }
            CoreCommand::Reconcile
            | CoreCommand::UpdateGaps
            | CoreCommand::Move { .. }
            | CoreCommand::Focus { .. }
            | CoreCommand::Resize { .. }
            | CoreCommand::PointerResize { .. }
            | CoreCommand::ToggleFloat { .. }
            | CoreCommand::ToggleOrientation { .. }
            | CoreCommand::DragDrop { .. }
            | CoreCommand::DragPreview { .. } => {
                self.run_local_operation(command_seq, command, by_id, held_scopes)
            }
        }
    }

    /// Cross-output directional move/focus through the core-derived pair.
    /// Moves resolve the target through the windowed FULL selector
    /// (centre/span/left-top with reciprocal existence) unless the caller
    /// pins a dispatch-selected target, which validates against fresh
    /// topology without re-ranking the mover frame; focus keeps the
    /// strict unique-reciprocal map. The source is the window's homing
    /// domain; the target resolves to the same workspace preferred, else
    /// the target output's current view, else the first readable domain
    /// there. No resolvable target or no readable target refuses without
    /// mutation: a cross-output request never silently runs as a local
    /// move/focus. Unreadable topology refuses.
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
            CoreCommand::Focus { float_subject, .. } => {
                if pinned_target.is_some() {
                    return CommandApplied::Rejected {
                        kind: KIND_OPERATION,
                        message: MSG_OPERATION,
                    };
                }
                self.run_pair_focus_typed(
                    command_seq,
                    &window_id,
                    direction,
                    *float_subject,
                    by_id,
                    held_scopes,
                )
            }
            _ => CommandApplied::Rejected {
                kind: KIND_OPERATION,
                message: MSG_OPERATION,
            },
        }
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
    fn run_pair_focus_typed(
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
    fn run_pair_move_typed(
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
                });
                self.note_command(command_seq);
                CommandApplied::NoEffect
            }
            Err(err) => reject_pair_operation_failure(err),
        }
    }

    /// Direction-only focus (core-owned topology): strict parity with the
    /// extracted KDE map. Ordinary tiled subjects cross left/right via the
    /// strict unique-reciprocal target from retained FULL rects; fullscreen
    /// and maximized subjects cross in all four directions. A strict target
    /// runs the cross-output pair, returning its result directly including
    /// refusal (held/unreadable/inset-invalid targets refuse; no silent
    /// local fallback, preserving target/safety fences). Up/down from
    /// ordinary tiled subjects and missing/ambiguous/partial/edgeless
    /// topology run the local single-domain focus. No adapter target or
    /// `crossOutput` is read; the core decides.
    ///
    /// World-owned stage-5 lattice runs first: sticky subjects route in
    /// the displayed view, automatic floats and floating workspaces refuse,
    /// fullscreen and maximized origins skip the lattice and cross (or
    /// retain), and other float origins resolve candidates and targets in
    /// core (miss retains, hit emits the explicit focus effect). Tiled
    /// subjects fall through to the pair/local path unchanged.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn focus_directional(
        &mut self,
        _issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        window: &FocusDirectionalSubject,
        direction: Direction,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        use crate::world_directional::{
            DirectionalOutcome, DirectionalVerdict, early_verdict, effective_domain,
            float_focus_candidates, select_float_focus_target,
        };
        let window = match window {
            FocusDirectionalSubject::NoFocus => {
                return self.focus_directional_no_focus(command_seq, direction, held_scopes, by_id);
            }
            FocusDirectionalSubject::Window(window) => window,
            FocusDirectionalSubject::CurrentFocus => {
                unreachable!("current-focus FocusDirectional resolves before dispatch")
            }
        };
        // Hidden subjects never navigate: a staged minimized/host-hidden
        // source refuses with the existing stale vocabulary, like an
        // unknown window (no new kind, no wire change).
        if self.staged_hidden(window) {
            self.world.command_result = Some(CommandResult::Directional {
                outcome: DirectionalOutcome::FocusFloatRefusedStale,
                target: Some(window.clone()),
                rect: None,
                cause: Some("unknown-window".to_owned()),
            });
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
        }
        let Some(source_row) = by_id.get(window) else {
            self.world.command_result = Some(CommandResult::Directional {
                outcome: DirectionalOutcome::FocusFloatRefusedStale,
                target: Some(window.clone()),
                rect: None,
                cause: Some("unknown-window".to_owned()),
            });
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
        };
        let Some(home) = self.world.staged.homing.get(window).cloned() else {
            self.world.command_result = Some(CommandResult::Directional {
                outcome: DirectionalOutcome::FocusFloatRefusedStale,
                target: Some(window.clone()),
                rect: None,
                cause: Some("unknown-window".to_owned()),
            });
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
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
        let view = self.effective_view(&home.output);
        let effective = effective_domain(&home, source_row.sticky, view.as_deref());
        let tiling = self.logical_tiling(&effective.output.0, &effective.workspace.0);
        if let Some(early) = early_verdict(source_row, tiling, false) {
            debug_assert!(!matches!(early, DirectionalVerdict::NeedClear { .. }));
            if let DirectionalVerdict::Refused { outcome, cause } = early {
                self.world.command_result = Some(CommandResult::Directional {
                    outcome,
                    target: None,
                    rect: None,
                    cause,
                });
                self.note_command(command_seq);
                return CommandApplied::NoEffect;
            }
        }
        // R-MAX-02: a fullscreen subject skips the float/sticky lattice
        // below: same-output float siblings never win. Fullscreen floats
        // fall through to the adjacent-output cross leg (float-origin);
        // without one they retain with no staging, like a lattice miss.
        // Tiled subjects fall through unchanged.
        let fullscreen_subject = source_row.fullscreen;
        // Nov 1 rule: a maximized float/sticky subject (native fact or
        // core-composed overlay bit) skips same-output siblings like the
        // native tiled overlay. Maximized float/sticky subjects fall
        // through to the adjacent-output cross leg below across all four
        // directions; without an adjacent output they retain with no
        // staging, like a lattice miss. Ordinary (non-maximized) floats
        // keep the lattice. Native caps/maximize=true is unaffected: the
        // bit is only ever set on the composed route.
        let composed_overlay = !self
            .connection
            .capabilities()
            .is_some_and(|caps| caps.maximize)
            && self.world.runtime.composed_maximized.contains(window);
        let maximized_subject = !fullscreen_subject && (source_row.maximized || composed_overlay);
        let float_subject = source_row.floating || source_row.sticky;
        if float_subject && !fullscreen_subject && !maximized_subject {
            let mut staged: Vec<EngineWindow> = Vec::new();
            for domain in &self.world.staged.domains {
                staged.extend(domain.windows.iter().cloned());
            }
            let candidates = float_focus_candidates(
                &staged,
                &self.world.staged.homing,
                window,
                &effective.output,
                &effective.workspace.0,
            );
            let Some(target) = select_float_focus_target(
                source_row.rect.x,
                source_row.rect.y,
                direction.as_wire_str(),
                &candidates,
            ) else {
                self.world.command_result = Some(CommandResult::Directional {
                    outcome: DirectionalOutcome::FocusFloatRetained,
                    target: None,
                    rect: None,
                    cause: Some("no-target".to_owned()),
                });
                self.note_command(command_seq);
                return CommandApplied::NoEffect;
            };
            self.world.command_result = Some(CommandResult::Directional {
                outcome: DirectionalOutcome::FocusFloatApplied,
                target: Some(target.clone()),
                rect: None,
                cause: None,
            });
            self.note_command(command_seq);
            let _ = self.record_command_focus(&target, held_scopes);
            return CommandApplied::Effect(OneShotEffect::explicit_focus(
                command_seq,
                target,
                self.world.state_revision + 1,
            ));
        }
        // Focus policy: ordinary tiled subjects only cross left/right
        // (up/down run local, so a vertical strict edge never diverts
        // focus), while fullscreen and maximized (non-fullscreen) subjects
        // cross in all four directions. When a strict target exists, run
        // the cross pair and return its result directly (including
        // refusal): old KDE crossForDirection was true for strict adjacency
        // irrespective of held/unreadable targets and the cross operation
        // refused. No silent relabel as local success.
        let cross_target = (fullscreen_subject
            || maximized_subject
            || matches!(direction, Direction::Left | Direction::Right))
        .then(|| self.core_topology_target(&source_key.output, direction))
        .flatten();
        if composed_overlay && !fullscreen_subject {
            // Composed maximized subject (tiled or float/sticky): same-output
            // siblings never win, so the local leg is bypassed entirely across
            // all four directions. With an adjacent output, float/sticky
            // subjects select the target domain's remembered leaf while tiled
            // subjects use the shared entry-edge ranking (memory-aware, like
            // the session cross leg), applied as a best-effort explicit focus
            // effect with the canonical slot advanced; the session commits
            // nothing, so no native or Engine mutation rides along. Without an
            // adjacent output or eligible target, float/sticky subjects retain
            // with FocusFloatRetained (no-target) and tiled subjects refuse
            // with the unchanged session vocabulary. Safety/arrival/hold gates
            // above are unchanged, and no native clear is minted.
            let Some(target_output) = cross_target else {
                if float_subject {
                    self.world.command_result = Some(CommandResult::Directional {
                        outcome: DirectionalOutcome::FocusFloatRetained,
                        target: None,
                        rect: None,
                        cause: Some("no-target".to_owned()),
                    });
                    self.note_command(command_seq);
                    return CommandApplied::NoEffect;
                }
                return CommandApplied::Rejected {
                    kind: RefusalKind::Unchanged.as_str(),
                    message: RefusalKind::Unchanged.message(),
                };
            };
            let Some(source_staged) = self
                .world
                .staged
                .domains
                .iter()
                .find(|d| d.readable && d.key == source_key)
            else {
                return CommandApplied::Rejected {
                    kind: KIND_OPERATION,
                    message: MSG_OPERATION,
                };
            };
            let Some(((_, _), (_, target_key), _, _)) = self.directional_pair_for_target(
                &source_key,
                source_staged,
                direction,
                &target_output,
                held_scopes,
            ) else {
                return CommandApplied::Rejected {
                    kind: KIND_OPERATION,
                    message: MSG_OPERATION,
                };
            };
            let selected = if self.world.layout.contains_domain(&target_key) {
                let leaf = if float_subject {
                    self.world.layout.remembered_leaf(&target_key)
                } else {
                    crate::geometry::inset_bounds(source_staged.bounds, source_staged.outer_gap)
                        .ok()
                        .and_then(|usable| {
                            let source_perp = match direction {
                                Direction::Left | Direction::Right => {
                                    (usable.y, usable.y.checked_add(usable.h)?)
                                }
                                Direction::Up | Direction::Down => {
                                    (usable.x, usable.x.checked_add(usable.w)?)
                                }
                            };
                            self.world.layout.select_cross_output_edge_target(
                                &target_key,
                                direction,
                                source_perp,
                            )
                        })
                };
                leaf.and_then(|leaf| self.world.layout.window_for_leaf(&target_key, &leaf))
            } else {
                None
            }
            .filter(|window| self.world.staged.homing.get(window).as_ref() == Some(&&target_key))
            .filter(|window| by_id.get(window).is_some_and(|row| !row.floating))
            .filter(|window| !self.world.is_exception_window_any(window));
            let Some(target_window) = selected else {
                if float_subject {
                    self.world.command_result = Some(CommandResult::Directional {
                        outcome: DirectionalOutcome::FocusFloatRetained,
                        target: None,
                        rect: None,
                        cause: Some("no-target".to_owned()),
                    });
                    self.note_command(command_seq);
                    return CommandApplied::NoEffect;
                }
                return CommandApplied::Rejected {
                    kind: RefusalKind::Unchanged.as_str(),
                    message: RefusalKind::Unchanged.message(),
                };
            };
            self.note_command(command_seq);
            let _ = self.record_command_focus(&target_window, held_scopes);
            return CommandApplied::Effect(OneShotEffect::explicit_focus(
                command_seq,
                target_window,
                self.world.state_revision + 1,
            ));
        }
        if cross_target.is_some() {
            // The cross path carries the float origin exactly when the
            // subject floats (only fullscreen/maximized floats reach here;
            // the lattice above returns for every other float).
            return self.run_pair_focus_typed(
                command_seq,
                window,
                direction,
                float_subject,
                by_id,
                held_scopes,
            );
        }
        // A fullscreen or maximized float with no adjacent output retains
        // with no staging, like a lattice miss. Tiled subjects (fullscreen,
        // maximized or not) run the local leg unchanged: the Session
        // overlay rule refuses there, non-overlay plans.
        if (fullscreen_subject || maximized_subject) && float_subject {
            self.world.command_result = Some(CommandResult::Directional {
                outcome: DirectionalOutcome::FocusFloatRetained,
                target: None,
                rect: None,
                cause: Some("no-target".to_owned()),
            });
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
        }
        self.run_local_focus_typed(command_seq, window, direction, held_scopes)
    }

    /// Direction-only focus with no focused window (empty window): start
    /// from the current workspace/output (neutral action context), cross
    /// to the strict adjacent output, and focus its shared entry-edge
    /// selection (edge-touching tiled candidates in canonical projected
    /// allocation, most-recently-focused candidate first, else largest
    /// perpendicular overlap with the source usable-area span, else DFS
    /// child order). Otherwise a no-op; never selects a current-workspace
    /// window. All four directions may cross. Record an eligible target
    /// for subsequent commands; native focus converges through the effect.
    /// Floating workspaces stop navigation like the subject path;
    /// eligibility reuses the existing selection, and held scopes refuse.
    pub(crate) fn focus_directional_no_focus(
        &mut self,
        command_seq: u64,
        direction: Direction,
        held_scopes: &BTreeSet<DomainKey>,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
    ) -> CommandApplied {
        // A contradictory observed focus fails closed: the adapter claimed
        // no focused window while the report carries one.
        if !self.world.staged.observation.focused_global.is_empty() {
            return self.note_unfocused_retained(command_seq, "focus-present");
        }
        let Some(source_output) = self.resolve_action_output(
            &crate::world_engine::RawRouting::from_staged(&self.world.staged),
        ) else {
            return self.note_unfocused_retained(command_seq, "no-source");
        };
        let Some(source_view) = self.effective_view(&source_output) else {
            return self.note_unfocused_retained(command_seq, "no-source");
        };
        let source_key = DomainKey {
            output: source_output.clone(),
            workspace: WorkspaceId(source_view),
        };
        if held_scopes.contains(&source_key) {
            return CommandApplied::Rejected {
                kind: KIND_SCOPE_HELD,
                message: MSG_SCOPE_HELD,
            };
        }
        // Floating workspaces stop directional navigation like the subject
        // path: same outcome vocabulary, no crossing.
        if !matches!(
            self.logical_tiling(&source_key.output.0, &source_key.workspace.0),
            crate::world_report::TilingMode::Tiled
        ) {
            self.world.command_result = Some(CommandResult::Directional {
                outcome:
                    crate::world_directional::DirectionalOutcome::FocusRefusedWorkspaceFloating,
                target: None,
                rect: None,
                cause: None,
            });
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
        }
        let Some(target_output) = self.core_topology_target(&source_output, direction) else {
            return self.note_unfocused_retained(command_seq, "no-adjacent-output");
        };
        let Some(source_staged) = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.readable && d.key == source_key)
        else {
            return CommandApplied::Rejected {
                kind: KIND_OPERATION,
                message: MSG_OPERATION,
            };
        };
        let Some(((_, _), (_, target_key), _, _)) = self.directional_pair_for_target(
            &source_key,
            source_staged,
            direction,
            &target_output,
            held_scopes,
        ) else {
            return CommandApplied::Rejected {
                kind: KIND_OPERATION,
                message: MSG_OPERATION,
            };
        };
        let selected = if self.world.layout.contains_domain(&target_key) {
            // No focused subject exists, so the perpendicular span is
            // the source output usable area (canonical staged bounds,
            // never an observed native frame).
            crate::geometry::inset_bounds(source_staged.bounds, source_staged.outer_gap)
                .ok()
                .and_then(|usable| {
                    let source_perp = match direction {
                        Direction::Left | Direction::Right => {
                            (usable.y, usable.y.checked_add(usable.h)?)
                        }
                        Direction::Up | Direction::Down => {
                            (usable.x, usable.x.checked_add(usable.w)?)
                        }
                    };
                    let leaf = self.world.layout.select_cross_output_edge_target(
                        &target_key,
                        direction,
                        source_perp,
                    )?;
                    self.world.layout.window_for_leaf(&target_key, &leaf)
                })
        } else {
            None
        }
        .filter(|window| self.world.staged.homing.get(window).as_ref() == Some(&&target_key))
        .filter(|window| by_id.get(window).is_some_and(|row| !row.floating));
        let Some(target_window) = selected else {
            return self.note_unfocused_retained(command_seq, "no-target");
        };
        self.note_command(command_seq);
        // Same best-effort command-time memory as every other focus lane:
        // the windowless origin has no subject, but this chosen cross-output
        // target is the post-command focus. Recording it before the effect
        // lets a later same-batch `CurrentFocus` press resolve from the
        // target instead of refusing `focus-unknown` against the shared
        // native capture, and restores the destination domain's remembered
        // focus/MRU. A fail-closed skip leaves the accepted effect unchanged.
        let _ = self.record_command_focus(&target_window, held_scopes);
        CommandApplied::Effect(OneShotEffect::explicit_focus(
            command_seq,
            target_window,
            self.world.state_revision + 1,
        ))
    }

    /// Record a no-focus directional no-op under the shared directional
    /// vocabulary without mutation or actuation.
    fn note_unfocused_retained(&mut self, command_seq: u64, cause: &str) -> CommandApplied {
        self.world.command_result = Some(CommandResult::Directional {
            outcome: crate::world_directional::DirectionalOutcome::FocusUnfocusedRetained,
            target: None,
            rect: None,
            cause: Some(cause.to_owned()),
        });
        self.note_command(command_seq);
        CommandApplied::NoEffect
    }

    /// Direction-only move (core-owned topology): windowed selection. All
    /// four directions rank FULL edge-touch candidates by mover-centre
    /// projection, then span overlap, then left/top, with reciprocal edge
    /// existence (reverse uniqueness not required). A selected target runs
    /// the cross pair, returning its result directly including refusal.
    /// Unreadable topology refuses; no candidate (or missing reverse
    /// touch) runs local R1-R3. No adapter target or `crossOutput` is
    /// read; the core decides.
    ///
    /// World-owned stage-5 lattice runs first with the same order as
    /// focus: automatic/floating-workspace/fullscreen refusals, then
    /// maximize need-clear (the adapter clears once and continues from
    /// fresh observation), then float half-snap authorization in core.
    /// Tiled subjects fall through to the pair/local path unchanged.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn move_directional(
        &mut self,
        _issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        window: &WindowId,
        direction: Direction,
        same_axis: SameAxisMove,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        use crate::world_directional::{
            DirectionalOutcome, DirectionalVerdict, early_verdict, effective_domain,
            float_half_snap_rect, half_snap_constraints_ok,
        };
        let Some(source_row) = by_id.get(window) else {
            self.world.command_result = Some(CommandResult::Directional {
                outcome: DirectionalOutcome::MoveFloatRefusedStale,
                target: Some(window.clone()),
                rect: None,
                cause: Some("unknown-window".to_owned()),
            });
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
        };
        let Some(staged_home) = self.world.staged.homing.get(window).cloned() else {
            self.world.command_result = Some(CommandResult::Directional {
                outcome: DirectionalOutcome::MoveFloatRefusedStale,
                target: Some(window.clone()),
                rect: None,
                cause: Some("unknown-window".to_owned()),
            });
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
        };
        let home = if self
            .world
            .settlement
            .retained
            .iter()
            .any(|r| matches!(&r.target.kind, TransferKind::Window(w) if w == window))
        {
            DomainKey {
                output: source_row.output.clone(),
                workspace: source_row.workspace.clone(),
            }
        } else {
            staged_home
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
        let view = self.effective_view(&home.output);
        let effective = effective_domain(&home, source_row.sticky, view.as_deref());
        let tiling = self.logical_tiling(&effective.output.0, &effective.workspace.0);
        // No half-snap on unreadable hints, before any clear kickoff.
        if (source_row.floating || source_row.sticky)
            && self
                .world
                .staged
                .facts
                .get(window)
                .is_none_or(|fact| fact.hints.is_none())
        {
            self.world.command_result = Some(CommandResult::Directional {
                outcome: DirectionalOutcome::MoveFloatRefusedConstraints,
                target: None,
                rect: None,
                cause: None,
            });
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
        }
        match early_verdict(source_row, tiling, true) {
            Some(DirectionalVerdict::Refused { outcome, cause }) => {
                self.world.command_result = Some(CommandResult::Directional {
                    outcome,
                    target: None,
                    rect: None,
                    cause,
                });
                self.note_command(command_seq);
                return CommandApplied::NoEffect;
            }
            Some(DirectionalVerdict::NeedClear { window }) => {
                // Fresh need: bind the original intent under the stable
                // originating operation identity and publish a one-shot
                // automatic `maximized: false` state desire (see publish). The
                // adapter dispatches the native clear at most once and reports
                // a correlated `StateAttempt`; the commandless settlement
                // resumes the original intent under this same identity on
                // proof. Never a second command or child id. The newer
                // intent supersedes any outstanding same-window float
                // placement (mirroring float-mint replacement), so the
                // reply never co-publishes a stale placement with the new
                // clear.
                let operation_id = format!("op-{command_seq}");
                let revision = self.world.state_revision + 1;
                self.world
                    .settlement
                    .retained_floats
                    .retain(|held| held.window != window);
                let previous = self.world.settlement.retained_states.insert(
                    (
                        window.clone(),
                        crate::world_report::StateProperty::Maximized,
                    ),
                    crate::world_state::RetainedStateBinding {
                        target: crate::world_state::RetainedStateTarget {
                            window: window.clone(),
                            property: crate::world_report::StateProperty::Maximized,
                            value: false,
                            revision,
                        },
                        pending: None,
                        spent: false,
                        disposition: crate::world_report::AttemptOutcome::Unattempted,
                        issued_obs: self.world.staged.observation.observation_seq,
                        meta: crate::world_state::StateBindingMeta::Clear(
                            crate::world_state::ClearProvenance::Directional(
                                crate::world_state::DirectionalClearMeta {
                                    operation_id,
                                    command_seq,
                                    direction: direction.as_wire_str().to_owned(),
                                    home: home.clone(),
                                    view: view.clone(),
                                    focus: self.world.staged.observation.focused_global.clone(),
                                    float_route: source_row.floating || source_row.sticky,
                                    same_axis,
                                    ambiguous: false,
                                },
                            ),
                        ),
                    },
                );
                self.retire_superseded_born_clear(&window, previous);
                self.world.command_result = Some(CommandResult::Directional {
                    outcome: DirectionalOutcome::NeedClear,
                    target: Some(window),
                    rect: None,
                    cause: None,
                });
                self.note_command(command_seq);
                return CommandApplied::NoEffect;
            }
            None => {}
        }
        // Core-composed maximize overlay (world-owned bit, no native
        // state): ordinary move policy runs on the unmaximized base, so the
        // bit clears locally with no native clear or readback once the
        // float half-snap geometry (or tiled routing target) resolves.
        // Unavailable-authority preflights (unknown screen/work area,
        // unscalable or invalid geometry, hard topology refusals) retain
        // the bit with no token and no deferred clear; a resolved half
        // completes the local clear before the dependent constraints
        // result, which restores the base through the one-shot lane on
        // refusal. Directional no-op outcomes keep the clear like a bound
        // native NeedClear, and a hard tiled refusal below restores it.
        let composed_overlay = !self
            .connection
            .capabilities()
            .is_some_and(|caps| caps.maximize)
            && self.world.runtime.composed_maximized.contains(window);
        if source_row.floating || source_row.sticky {
            // Float and sticky half-snaps share the uniform retained
            // float-placement lane: the stable `frame_operation` token is
            // the only write authority, so ordinary unsolicited sticky
            // frame writes stay prohibited elsewhere (the tiled lane never
            // writes sticky frames).
            let Some(screen) = self
                .world
                .staged
                .screens
                .iter()
                .find(|s| s.output == effective.output)
            else {
                self.world.command_result = Some(CommandResult::Directional {
                    outcome: DirectionalOutcome::MoveFloatRefusedUnknownOutput,
                    target: None,
                    rect: None,
                    cause: None,
                });
                self.note_command(command_seq);
                return CommandApplied::NoEffect;
            };
            let Some(work) = screen.work_area else {
                self.world.command_result = Some(CommandResult::Directional {
                    outcome: DirectionalOutcome::MoveFloatRefusedUnknownOutput,
                    target: None,
                    rect: None,
                    cause: None,
                });
                self.note_command(command_seq);
                return CommandApplied::NoEffect;
            };
            let Some(gap) = WorldEngine::scale_once(self.connection.gap_setting(), screen.scale)
            else {
                // Unscalable geometry refuses without mutation, never a
                // clamped gap.
                self.world.command_result = Some(CommandResult::Directional {
                    outcome: DirectionalOutcome::MoveFloatRefusedInvalidGeometry,
                    target: None,
                    rect: None,
                    cause: None,
                });
                self.note_command(command_seq);
                return CommandApplied::NoEffect;
            };
            let Some(half) = float_half_snap_rect(work, gap, direction.as_wire_str()) else {
                self.world.command_result = Some(CommandResult::Directional {
                    outcome: DirectionalOutcome::MoveFloatRefusedInvalidGeometry,
                    target: None,
                    rect: None,
                    cause: None,
                });
                self.note_command(command_seq);
                return CommandApplied::NoEffect;
            };
            // Geometry resolved: the local clear completes before the
            // dependent ordinary constraints result.
            if composed_overlay {
                self.world.runtime.composed_maximized.remove(window);
            }
            if !half_snap_constraints_ok(half, source_row.hints) {
                self.world.command_result = Some(CommandResult::Directional {
                    outcome: DirectionalOutcome::MoveFloatRefusedConstraints,
                    target: None,
                    rect: None,
                    cause: None,
                });
                self.note_command(command_seq);
                if composed_overlay {
                    // Native parity: the overlay already cleared above like
                    // a completed native clear, so the refusal returns to
                    // the retained session base through the existing
                    // one-shot placement lane (never a bare echo).
                    if let Some(base) = self.world.layout.exception_float_geometry(&home, window) {
                        let operation_id = format!("op-{command_seq}");
                        self.world
                            .settlement
                            .retained_floats
                            .retain(|held| held.window != *window);
                        self.world.settlement.retained_floats.push(
                            crate::world_engine::RetainedFloat {
                                operation_id,
                                command_seq,
                                window: window.clone(),
                                target: base,
                                source: Some(source_row.rect),
                                output: effective.output.clone(),
                                workspace: effective.workspace.0.clone(),
                                pending: None,
                            },
                        );
                    } else {
                        // No base to restore: fail closed with the bit kept.
                        self.world.runtime.composed_maximized.insert(window.clone());
                    }
                }
                return CommandApplied::NoEffect;
            }
            self.world.command_result = Some(CommandResult::Directional {
                outcome: DirectionalOutcome::MoveFloatApplied,
                target: Some(window.clone()),
                rect: Some(half),
                cause: None,
            });
            self.note_command(command_seq);
            // Retain the explicit one-shot placement under the stable
            // command identity so the uniform float lane (not a bespoke
            // adapter write) actuates it at most once: the reply rect names
            // the authorized desire, and only native observation confirms it
            // (proven applied). One shot per command, never a continuous
            // fight: settlement drops or supersedes the target like any
            // explicit float placement.
            let operation_id = format!("op-{command_seq}");
            self.world
                .settlement
                .retained_floats
                .retain(|held| held.window != *window);
            self.world
                .settlement
                .retained_floats
                .push(crate::world_engine::RetainedFloat {
                    operation_id,
                    command_seq,
                    window: window.clone(),
                    target: half,
                    source: Some(source_row.rect),
                    output: effective.output.clone(),
                    workspace: effective.workspace.0.clone(),
                    pending: None,
                });
            return CommandApplied::NoEffect;
        }
        // Windowed selection: unreadable refuses, no candidate runs local.
        // The dispatch-selected target is pinned through the validated
        // reciprocal pair (no re-ranking of any relocated mover within
        // this report): fresh topology only validates forward/reverse
        // touch, never re-ranks the mover frame. Tiled routing resolves
        // now: the local clear completes before ordinary tiled policy,
        // with the existing restores below.
        if composed_overlay {
            self.world.runtime.composed_maximized.remove(window);
        }
        let pinned =
            match self.window_topology_target(&source_key.output, direction, &source_row.rect) {
                Err(_) => {
                    if composed_overlay {
                        self.world.runtime.composed_maximized.insert(window.clone());
                    }
                    return CommandApplied::Rejected {
                        kind: KIND_OPERATION,
                        message: MSG_OPERATION,
                    };
                }
                Ok(None) => None,
                Ok(Some(target)) => Some(target),
            };
        // Tiled directional moves keep focus on the mover through one spent
        // core effect (same at-most-once lane as directional focus): the
        // adapter only verifies the foreground for its snap chain and never
        // actuates a second time. Refusals pass through untouched.
        let applied = if let Some(target) = pinned {
            self.run_pair_move_typed(
                command_seq,
                window,
                direction,
                true,
                same_axis,
                Some(&target),
                by_id,
                held_scopes,
            )
        } else {
            self.run_local_move_typed(command_seq, window, direction, same_axis, held_scopes)
        };
        if composed_overlay && matches!(applied, CommandApplied::Rejected { .. }) {
            self.world.runtime.composed_maximized.insert(window.clone());
        }
        match applied {
            CommandApplied::NoEffect => CommandApplied::Effect(OneShotEffect::explicit_focus(
                command_seq,
                window.clone(),
                self.world.state_revision + 1,
            )),
            CommandApplied::Effect(_) | CommandApplied::Rejected { .. } => applied,
        }
    }

    /// Direction-only window send (core-owned topology): resolve the
    /// windowed target output plus its current native view, then run the
    /// cross-output send path. No adapter endpoint is read. Unreadable
    /// topology, no candidate, or missing reverse touch refuses without
    /// mutation.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn send_directional(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        window: &WindowId,
        direction: Direction,
        follow: bool,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let Some(source_row) = by_id.get(window) else {
            return CommandApplied::Rejected {
                kind: KIND_SEND_WINDOW,
                message: MSG_SEND_WINDOW,
            };
        };
        let target_output =
            match self.window_topology_target(&source_row.output, direction, &source_row.rect) {
                Ok(Some(target)) => target,
                _ => {
                    return CommandApplied::Rejected {
                        kind: KIND_SEND_TARGET,
                        message: MSG_SEND_TARGET,
                    };
                }
            };
        let Some(current) = self.effective_view(&target_output) else {
            return CommandApplied::Rejected {
                kind: KIND_SEND_TARGET,
                message: MSG_SEND_TARGET,
            };
        };
        if current.is_empty() {
            return CommandApplied::Rejected {
                kind: KIND_SEND_TARGET,
                message: MSG_SEND_TARGET,
            };
        }
        self.start_output_send(
            issue,
            command_seq,
            window,
            &target_output,
            &current,
            follow,
            by_id,
            held_scopes,
        )
    }

    /// Direction-only whole-workspace migration (core-owned topology):
    /// resolve the largest-shared-edge target from the explicit source
    /// output, then run the world migration path. The adapter reports
    /// source identity only. Unreadable topology, no candidate, or missing
    /// reverse touch refuses without mutation; no wrap.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn migrate_directional(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        source_output: &OutputId,
        workspace: &str,
        direction: Direction,
        _by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let target_output = match self.migration_topology_target(source_output, direction) {
            Ok(Some(target)) => target,
            Err(_) => {
                return CommandApplied::Rejected {
                    kind: KIND_MIGRATION,
                    message: MSG_MIGRATION_TOPOLOGY_UNREADABLE,
                };
            }
            Ok(None) => {
                return CommandApplied::Rejected {
                    kind: KIND_MIGRATION,
                    message: MSG_MIGRATION_TOPOLOGY,
                };
            }
        };
        self.start_migration(
            issue,
            command_seq,
            source_output,
            &target_output,
            workspace,
            held_scopes,
        )
    }

    /// Cross-output drag preview/drop through the source-first pair. The
    /// pointer domain (resolved from the carried pointer, never the mover
    /// homing: native reassignment has not happened yet) is the drop
    /// target; `source` names the capture domain the mover leaves. The pair
    /// carries both validated domains with the combined shielded rows,
    /// exactly like the engine's pair transaction; pointer-inside-source
    /// keeps the legacy singleton route below.
    pub(crate) fn operation_drag(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        command: &CoreCommand,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let (x, y, source) = match command {
            CoreCommand::DragDrop { x, y, source, .. }
            | CoreCommand::DragPreview { x, y, source, .. } => (*x, *y, source.clone()),
            _ => {
                return CommandApplied::Rejected {
                    kind: KIND_OPERATION,
                    message: MSG_OPERATION,
                };
            }
        };
        // Pointer-target destination first: the mover still homes the
        // source, so window homing can never resolve the destination.
        let pointer_found = match source {
            Some(_) => self.drag_pointer_domain_staged(x, y, held_scopes),
            None => None,
        };
        if let Some((domain_key, domain_report)) = pointer_found {
            let Some(source_key) = source else {
                return CommandApplied::Rejected {
                    kind: KIND_OPERATION,
                    message: MSG_OPERATION,
                };
            };
            if source_key == domain_key {
                return self.run_local_operation(command_seq, command, by_id, held_scopes);
            }
            return self.operation_drag_pair(
                issue,
                command_seq,
                command,
                &source_key,
                &domain_key,
                &domain_report,
                by_id,
                held_scopes,
            );
        }
        // No pointer domain (source `None`, or pointer outside every
        // readable scope with a source): the legacy singleton route, which
        // refuses resolve-outside through the engine verdict below.
        let (domain_key, domain_report) = match self.operation_domain_staged(command, held_scopes) {
            Some(found) => found,
            None => {
                return CommandApplied::Rejected {
                    kind: KIND_OPERATION,
                    message: MSG_OPERATION,
                };
            }
        };
        let Some(source_key) = source else {
            return self.run_local_operation(command_seq, command, by_id, held_scopes);
        };
        if source_key == domain_key {
            return self.run_local_operation(command_seq, command, by_id, held_scopes);
        }
        self.operation_drag_pair(
            issue,
            command_seq,
            command,
            &source_key,
            &domain_key,
            &domain_report,
            by_id,
            held_scopes,
        )
    }

    /// Source-first pair transaction for a validated cross-output drag: the
    /// pointer domain is the destination, `source_key` the capture domain
    /// the mover leaves. Combined shielded rows ride source-first, exactly
    /// like the engine's pair transaction.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn operation_drag_pair(
        &mut self,
        _issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        command: &CoreCommand,
        source_key: &DomainKey,
        domain_key: &DomainKey,
        domain_report: &crate::world_engine::StagedDomain,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let _ = by_id;
        let (window, x, y, hover_prior, is_drop) = match command {
            CoreCommand::DragDrop {
                window,
                x,
                y,
                hover_prior,
                ..
            } => (window, *x, *y, hover_prior.as_ref(), true),
            CoreCommand::DragPreview {
                window,
                x,
                y,
                hover_prior,
                ..
            } => (window, *x, *y, hover_prior.as_ref(), false),
            _ => {
                return CommandApplied::Rejected {
                    kind: KIND_OPERATION,
                    message: MSG_OPERATION,
                };
            }
        };
        let source_key = source_key.clone();
        let domain_key = domain_key.clone();
        let Some(source_report) = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.readable && d.key == source_key)
        else {
            return CommandApplied::Rejected {
                kind: KIND_SCOPE_HELD,
                message: MSG_SCOPE_HELD,
            };
        };
        if held_scopes.contains(&source_key) {
            return CommandApplied::Rejected {
                kind: KIND_SCOPE_HELD,
                message: MSG_SCOPE_HELD,
            };
        }
        let mut combined = self.shielded_windows(&source_key, &source_report.windows);
        combined.extend(self.shielded_windows(&domain_key, &domain_report.windows));
        let source_output_domain = OutputDomain {
            id: source_key.output.clone(),
            workspace: source_key.workspace.clone(),
            bounds: source_report.bounds,
            gap: source_report.gap,
            adjacent: BTreeMap::new(),
        };
        let domain_output_domain = OutputDomain {
            id: domain_key.output.clone(),
            workspace: domain_key.workspace.clone(),
            bounds: domain_report.bounds,
            gap: domain_report.gap,
            adjacent: BTreeMap::new(),
        };
        let (Some(inset_source), Some(inset_target)) = (
            crate::world_engine::inset_world_domain(&source_output_domain, source_report.outer_gap),
            crate::world_engine::inset_world_domain(&domain_output_domain, domain_report.outer_gap),
        ) else {
            return CommandApplied::Rejected {
                kind: KIND_SCOPE_HELD,
                message: MSG_SCOPE_HELD,
            };
        };
        if !is_opaque_id(&window.0) {
            return CommandApplied::Rejected {
                kind: "drag-drop-window-invalid",
                message: OPAQUE_ID_MESSAGE,
            };
        }
        let mover = window.clone();
        let ctx = PairOperationContext {
            source_domain: &inset_source,
            target_domain: &inset_target,
            source_outer_gap: source_report.outer_gap,
            target_outer_gap: Some(domain_report.outer_gap),
            observed_focus: &domain_report.focused,
            observed: &combined,
            closed: &domain_report.closed,
        };
        if is_drop {
            match self.world.layout.run_pair_drag_drop(
                &ctx,
                domain_report.resize,
                &mover,
                x,
                y,
                hover_prior,
            ) {
                Ok(_) => {
                    self.world.command_result = None;
                    self.note_command(command_seq);
                    self.world.settlement.retained.push(RetainedTransfer {
                        target: TransferTarget {
                            operation_id: format!("op-{command_seq}"),
                            kind: TransferKind::Window(mover),
                            target_output: domain_key.output,
                            target_workspace: domain_key.workspace.0,
                            follow: false,
                            held: false,
                        },
                        policy: false,
                        command_seq: Some(command_seq),
                        source_output: source_key.output,
                        source_workspace: source_key.workspace.0,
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
                    });
                    CommandApplied::NoEffect
                }
                Err(err) => reject_pair_operation_failure(err),
            }
        } else {
            match self.world.layout.run_pair_drag_preview(
                &ctx,
                domain_report.resize,
                &mover,
                x,
                y,
                hover_prior,
            ) {
                Ok(_) => {
                    self.world.command_result = None;
                    self.note_command(command_seq);
                    CommandApplied::NoEffect
                }
                Err(err) => reject_pair_operation_failure(err),
            }
        }
    }

    /// Directional whole-workspace migration through the world path: the
    /// operation domain supplies the source scope and the retained
    /// core-owned FULL topology supplies the largest-shared-edge target
    /// (reciprocal existence, never carried adjacency), reusing the same
    /// scope policy as the explicit migration command. Refuses without
    /// mutation when the direction has no resolvable target or the scope
    /// policy refuses.
    pub(crate) fn operation_migration(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        direction: Direction,
        _by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let (domain_key, _) =
            match self.operation_domain_staged(&CoreCommand::Reconcile, held_scopes) {
                Some(found) => found,
                None => {
                    return CommandApplied::Rejected {
                        kind: KIND_OPERATION,
                        message: MSG_OPERATION,
                    };
                }
            };
        let target_output = match self.migration_topology_target(&domain_key.output, direction) {
            Ok(Some(target)) => target,
            _ => {
                return CommandApplied::Rejected {
                    kind: KIND_OPERATION,
                    message: MSG_OPERATION,
                };
            }
        };
        self.start_migration(
            issue,
            command_seq,
            &domain_key.output,
            &target_output,
            &domain_key.workspace.0,
            held_scopes,
        )
    }

    /// Domain release: drop the retained session for the operation domain.
    /// The adapter explicitly retired this scope; the next publish carries
    /// no retained rows for it. Never touches other sessions, flights, or
    /// ordering beyond consuming the command sequence.
    pub(crate) fn operation_release(
        &mut self,
        command_seq: u64,
        command: &CoreCommand,
        _by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let (domain_key, _) = match self.operation_domain_staged(command, held_scopes) {
            Some(found) => found,
            None => {
                return CommandApplied::Rejected {
                    kind: KIND_OPERATION,
                    message: MSG_OPERATION,
                };
            }
        };
        self.world.layout.drop_domain(&domain_key);
        self.note_command(command_seq);
        CommandApplied::NoEffect
    }

    /// Typed local operation route: homing (or first readable) domain, no
    /// directional pair. Shared by local move/focus, read-only queries,
    /// resizes, float toggles, and local/singleton drag preview/drop.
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
            CoreCommand::DragPreview {
                window,
                x,
                y,
                hover_prior,
                source,
            } => {
                if !is_opaque_id(&window.0) {
                    CommandApplied::Rejected {
                        kind: "drag-drop-window-invalid",
                        message: OPAQUE_ID_MESSAGE,
                    }
                } else {
                    let focused_window =
                        self.effective_operation_focus(&domain_key, &domain_report.focused);
                    let windows = self.shielded_windows(&domain_key, &domain_report.windows);
                    self.world.command_result = None;
                    match self.world.layout.run_local_drag_preview_with_source(
                        &inset,
                        domain_report.outer_gap,
                        domain_report.resize,
                        window,
                        &focused_window,
                        &windows,
                        *x,
                        *y,
                        hover_prior.as_ref(),
                        source.as_ref(),
                    ) {
                        Ok(_) => {
                            self.note_command(command_seq);
                            CommandApplied::NoEffect
                        }
                        Err(err) => reject_layout_failure(err),
                    }
                }
            }
            CoreCommand::DragDrop {
                window,
                x,
                y,
                hover_prior,
                source,
            } => match self.converge_local_observation(&domain_key, &domain_report) {
                Err(rejected) => rejected,
                Ok((focused_window, windows, _)) => {
                    if !is_opaque_id(&window.0) {
                        CommandApplied::Rejected {
                            kind: "drag-drop-window-invalid",
                            message: OPAQUE_ID_MESSAGE,
                        }
                    } else {
                        match self.world.layout.run_local_drag_drop_with_source(
                            &inset,
                            domain_report.outer_gap,
                            domain_report.resize,
                            window,
                            &focused_window,
                            &windows,
                            *x,
                            *y,
                            hover_prior.as_ref(),
                            source.as_ref(),
                        ) {
                            Ok(_) => {
                                self.note_command(command_seq);
                                CommandApplied::NoEffect
                            }
                            Err(err) => reject_layout_failure(err),
                        }
                    }
                }
            },
            CoreCommand::Reconcile => {
                let windows = self.shielded_windows(&domain_key, &domain_report.windows);
                let disjoint = !windows.is_empty()
                    && self.world.layout.contains_domain(&domain_key)
                    && !windows.iter().any(|w| {
                        self.world.layout.is_tiled_window(&domain_key, &w.window)
                            || self.world.layout.is_exception(&domain_key, &w.window)
                            || self.world.layout.has_minimized_slot(&domain_key, &w.window)
                    });
                if disjoint {
                    self.world.layout.drop_domain(&domain_key);
                }
                match self.converge_local_observation(&domain_key, &domain_report) {
                    Err(rejected) => rejected,
                    Ok((focused_window, windows, _)) => match self.world.layout.reconcile_retained(
                        &domain_key,
                        inset.bounds,
                        inset.gap,
                        domain_report.outer_gap,
                        &focused_window,
                        &windows,
                        &domain_report.closed,
                    ) {
                        Ok(Some(_)) => {
                            self.note_command(command_seq);
                            CommandApplied::NoEffect
                        }
                        Ok(None) => match self.world.layout.reconcile_fresh(
                            &inset,
                            domain_report.outer_gap,
                            &focused_window,
                            &windows,
                        ) {
                            Ok(_) => {
                                self.note_command(command_seq);
                                CommandApplied::NoEffect
                            }
                            Err(err) => reject_fresh_domain_failure(err),
                        },
                        Err(err) => reject_retained_reconcile_failure(err),
                    },
                }
            }
            CoreCommand::UpdateGaps => {
                match self.converge_local_observation(&domain_key, &domain_report) {
                    Err(rejected) => rejected,
                    Ok((focused_window, windows, _)) => {
                        match self.world.layout.update_domain_gaps(
                            &domain_key,
                            inset.bounds,
                            inset.gap,
                            domain_report.outer_gap,
                            &focused_window,
                            &windows,
                        ) {
                            Ok(_) => {
                                self.note_command(command_seq);
                                CommandApplied::NoEffect
                            }
                            Err(err) => reject_layout_failure(err),
                        }
                    }
                }
            }
            _ => {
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
                            CoreCommand::Focus {
                                window, direction, ..
                            } => {
                                if !is_opaque_id(&window.0) {
                                    CommandApplied::Rejected {
                                        kind: "focus-window-invalid",
                                        message: OPAQUE_ID_MESSAGE,
                                    }
                                } else {
                                    self.run_local_focus_with_ctx(
                                        command_seq,
                                        &ctx,
                                        window,
                                        *direction,
                                        held_scopes,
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
                            CoreCommand::PointerResize {
                                window,
                                direction,
                                boundary,
                                second,
                            } => {
                                if !is_opaque_id(&window.0) {
                                    CommandApplied::Rejected {
                                        kind: "pointer-resize-window-invalid",
                                        message: OPAQUE_ID_MESSAGE,
                                    }
                                } else {
                                    let subject = window;
                                    match second {
                                        None => match self.world.layout.run_pointer_resize(
                                            &ctx, subject, *direction, *boundary,
                                        ) {
                                            Ok(_) => {
                                                self.note_command(command_seq);
                                                CommandApplied::NoEffect
                                            }
                                            Err(err) => reject_local_operation_failure(err),
                                        },
                                        Some((parsed, second_boundary)) => {
                                            if Axis::for_direction(*direction)
                                                == Axis::for_direction(*parsed)
                                            {
                                                CommandApplied::Rejected {
                                                    kind: KIND_DIRECTION,
                                                    message: MSG_DIRECTION,
                                                }
                                            } else {
                                                match self.world.layout.run_pointer_resize_corner(
                                                    &ctx,
                                                    subject,
                                                    *direction,
                                                    *boundary,
                                                    *parsed,
                                                    *second_boundary,
                                                ) {
                                                    Ok(_) => {
                                                        self.note_command(command_seq);
                                                        CommandApplied::NoEffect
                                                    }
                                                    Err(err) => reject_local_operation_failure(err),
                                                }
                                            }
                                        }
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

    fn retain_latest_window_transfer(&mut self, mut next: RetainedTransfer) {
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

    fn run_local_focus_typed(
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

    fn run_local_move_typed(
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

    /// Pointer-target staged domain for a drag preview/drop: the active
    /// (visible), readable, non-held staged domain whose work area contains
    /// the pointer. The mover still homes the source, so homing the window
    /// would resolve the source, never the destination. `None` refuses
    /// without mutation (pointer outside every visible readable scope:
    /// resolve-outside, or active scope held/unreadable).
    pub(crate) fn drag_pointer_domain_staged(
        &self,
        x: i32,
        y: i32,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Option<(DomainKey, crate::world_engine::StagedDomain)> {
        self.world
            .staged
            .domains
            .iter()
            .filter(|d| {
                d.readable
                    && !held_scopes.contains(&d.key)
                    && self.effective_view(&d.key.output).as_deref()
                        == Some(d.key.workspace.0.as_str())
            })
            .find(|d| {
                let bounds = d.bounds;
                let (x, y) = (i64::from(x), i64::from(y));
                let (left, top) = (i64::from(bounds.x), i64::from(bounds.y));
                x >= left
                    && x < left + i64::from(bounds.w)
                    && y >= top
                    && y < top + i64::from(bounds.h)
            })
            .map(|d| (d.key.clone(), d.clone()))
    }

    /// Observation envelope for one operation command: the staged domain
    /// of its subject window when the window homes to one, else the first
    /// readable non-held staged domain. `None` selects the operation
    /// refusal without mutation.
    pub(crate) fn operation_domain_staged(
        &self,
        command: &CoreCommand,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Option<(DomainKey, crate::world_engine::StagedDomain)> {
        let is_move = matches!(command, CoreCommand::Move { .. });
        let window = match command {
            CoreCommand::Move { window, .. }
            | CoreCommand::Focus { window, .. }
            | CoreCommand::PointerResize { window, .. }
            | CoreCommand::DragDrop { window, .. }
            | CoreCommand::DragPreview { window, .. } => Some(window.clone()),
            CoreCommand::Resize {
                window: WindowSubject::Window(window),
                ..
            }
            | CoreCommand::ToggleFloat {
                window: WindowSubject::Window(window),
                ..
            }
            | CoreCommand::ToggleOrientation {
                window: WindowSubject::Window(window),
            } => Some(window.clone()),
            CoreCommand::Resize {
                window: WindowSubject::CurrentFocus,
                ..
            }
            | CoreCommand::ToggleFloat {
                window: WindowSubject::CurrentFocus,
                ..
            }
            | CoreCommand::ToggleOrientation {
                window: WindowSubject::CurrentFocus,
            }
            | CoreCommand::Reconcile
            | CoreCommand::UpdateGaps
            | CoreCommand::SendToWorkspace { .. }
            | CoreCommand::SendToOutput { .. }
            | CoreCommand::MigrateWorkspace { .. }
            | CoreCommand::ReleaseDomain => None,
        };
        self.operation_domain_staged_for(window.as_ref(), is_move, held_scopes)
    }

    fn operation_domain_staged_for(
        &self,
        window: Option<&WindowId>,
        is_move: bool,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Option<(DomainKey, crate::world_engine::StagedDomain)> {
        if let Some(window) = window {
            let preferred = if is_move {
                self.world
                    .settlement
                    .retained
                    .iter()
                    .find_map(|r| match &r.target.kind {
                        TransferKind::Window(w) if w == window => Some(DomainKey {
                            output: r.target.target_output.clone(),
                            workspace: crate::directional::WorkspaceId(
                                r.target.target_workspace.clone(),
                            ),
                        }),
                        _ => None,
                    })
            } else {
                None
            };
            let key = preferred
                .or_else(|| self.staged_homing(window))
                .filter(|key| !held_scopes.contains(key));
            if let Some(key) = key
                && let Some(domain) = self
                    .world
                    .staged
                    .domains
                    .iter()
                    .find(|d| d.readable && d.key == key)
            {
                return Some((key, domain.clone()));
            }
        }
        self.world
            .staged
            .domains
            .iter()
            .filter(|d| d.readable && !held_scopes.contains(&d.key))
            .map(|d| (d.key.clone(), d.clone()))
            .next()
    }
}

const OPAQUE_ID_MESSAGE: &str = "opaque id is invalid";
const OBSERVATION_MESSAGE: &str = "observation does not cover the known window set";

fn reject_retained_reconcile_failure(err: RetainedReconcileFailure) -> CommandApplied {
    match err {
        RetainedReconcileFailure::Layout(err) => reject_layout_failure(err),
        RetainedReconcileFailure::InnerGapMismatch => CommandApplied::Rejected {
            kind: "domain-mismatch",
            message: "domain inner gap does not match retained state",
        },
        RetainedReconcileFailure::OuterGapMismatch => CommandApplied::Rejected {
            kind: "domain-mismatch",
            message: "domain outer gap does not match retained state",
        },
    }
}

fn reject_fresh_domain_failure(err: FreshDomainFailure) -> CommandApplied {
    match err {
        FreshDomainFailure::Layout(err) => reject_layout_failure(err),
        FreshDomainFailure::SeedFailed => CommandApplied::Rejected {
            kind: "seed-failed",
            message: OBSERVATION_MESSAGE,
        },
        FreshDomainFailure::AmbiguousPlacement => CommandApplied::Rejected {
            kind: "missing-seed-order",
            message: OBSERVATION_MESSAGE,
        },
    }
}

fn reject_layout_failure(err: LayoutFailure) -> CommandApplied {
    match err {
        LayoutFailure::Semantics(kind) => CommandApplied::Rejected {
            kind: kind.as_str(),
            message: kind.message(),
        },
        LayoutFailure::RevisionLimit { .. } => CommandApplied::Rejected {
            kind: REVISION_EXHAUSTED_KIND,
            message: REVISION_EXHAUSTED_MESSAGE,
        },
    }
}

fn reject_local_operation_failure(err: LocalOperationFailure) -> CommandApplied {
    match err {
        LocalOperationFailure::Layout(err) => reject_layout_failure(err),
        LocalOperationFailure::AmbiguousPlacement => CommandApplied::Rejected {
            kind: "missing-seed-order",
            message: OBSERVATION_MESSAGE,
        },
        LocalOperationFailure::SeedFailed => CommandApplied::Rejected {
            kind: "seed-failed",
            message: OBSERVATION_MESSAGE,
        },
    }
}

fn reject_pair_operation_failure(err: PairOperationFailure) -> CommandApplied {
    match err {
        PairOperationFailure::Assembly(failure) => CommandApplied::Rejected {
            kind: failure.as_str(),
            message: OBSERVATION_MESSAGE,
        },
        PairOperationFailure::Layout(err) => reject_layout_failure(err),
        PairOperationFailure::SeedFailed => CommandApplied::Rejected {
            kind: "seed-failed",
            message: OBSERVATION_MESSAGE,
        },
    }
}

/// Parse a validated direction token to the engine axis. The report gate
/// already restricts the vocabulary; `None` refuses without mutation.
pub(crate) fn parse_direction_token(direction: &str) -> Option<Direction> {
    match direction {
        "left" => Some(Direction::Left),
        "right" => Some(Direction::Right),
        "up" => Some(Direction::Up),
        "down" => Some(Direction::Down),
        _ => None,
    }
}

/// The window lifetime a world command names, if any. Used only to
/// supersede a pending directional maximize-clear binding: any same-window
/// new intent drops the old binding and re-evaluates fresh, never
/// consuming it.
pub(crate) fn command_window(command: &WorldCommand) -> Option<WindowId> {
    match command {
        WorldCommand::Focus {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::FocusDirectional {
            window: FocusDirectionalSubject::Window(window),
            ..
        }
        | WorldCommand::MoveDirectional {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::SendDirectional {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::Send {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::SendRelative {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::SendNumbered {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::ToggleMaximize {
            window: WindowSubject::Window(window),
        }
        | WorldCommand::SetSticky {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::ToggleSticky {
            window: WindowSubject::Window(window),
        }
        | WorldCommand::SetFullscreen {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::ToggleFullscreen {
            window: WindowSubject::Window(window),
        } => Some(window.clone()),
        WorldCommand::Operation(command) => match command {
            CoreCommand::Move { window, .. }
            | CoreCommand::Focus { window, .. }
            | CoreCommand::PointerResize { window, .. }
            | CoreCommand::DragDrop { window, .. }
            | CoreCommand::DragPreview { window, .. }
            | CoreCommand::SendToWorkspace { window, .. }
            | CoreCommand::SendToOutput { window, .. } => Some(window.clone()),
            CoreCommand::Resize {
                window: WindowSubject::Window(window),
                ..
            }
            | CoreCommand::ToggleFloat {
                window: WindowSubject::Window(window),
                ..
            }
            | CoreCommand::ToggleOrientation {
                window: WindowSubject::Window(window),
            } => Some(window.clone()),
            CoreCommand::Resize {
                window: WindowSubject::CurrentFocus,
                ..
            }
            | CoreCommand::ToggleFloat {
                window: WindowSubject::CurrentFocus,
                ..
            }
            | CoreCommand::ToggleOrientation {
                window: WindowSubject::CurrentFocus,
            }
            | CoreCommand::Reconcile
            | CoreCommand::UpdateGaps
            | CoreCommand::ReleaseDomain
            | CoreCommand::MigrateWorkspace { .. } => None,
        },
        WorldCommand::Focus {
            window: WindowSubject::CurrentFocus,
            ..
        }
        | WorldCommand::FocusDirectional {
            window: FocusDirectionalSubject::CurrentFocus | FocusDirectionalSubject::NoFocus,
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
        }
        | WorldCommand::SwitchView { .. }
        | WorldCommand::SelectWorkspace { .. }
        | WorldCommand::SelectNumbered { .. }
        | WorldCommand::SelectRelative { .. }
        | WorldCommand::SelectPrevious { .. }
        | WorldCommand::SelectTrailing { .. }
        | WorldCommand::MigrateWorkspace { .. }
        | WorldCommand::MigrateDirectional { .. }
        | WorldCommand::SetWorkspaceTiling { .. }
        | WorldCommand::ToggleWorkspaceTiling { .. } => None,
    }
}
