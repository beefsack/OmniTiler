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
use crate::contract::{REVISION_EXHAUSTED_KIND, REVISION_EXHAUSTED_MESSAGE};
use crate::directional::{Direction, OutputId, SameAxisMove, WindowId, WindowSubject, WorkspaceId};
use crate::seed::EngineWindow;
use crate::session::{DomainKey, OutputDomain, RefusalKind};
use crate::world_commands::CommandApplied;
use crate::world_engine::{
    KIND_MIGRATION, KIND_OPERATION, KIND_SCOPE_HELD, KIND_SEND_TARGET, KIND_SEND_WINDOW,
    MSG_MIGRATION_TOPOLOGY, MSG_MIGRATION_TOPOLOGY_UNREADABLE, MSG_OPERATION, MSG_SCOPE_HELD,
    MSG_SEND_TARGET, MSG_SEND_WINDOW, WorldEngine,
};
use crate::world_layout::{LayoutFailure, LocalOperationFailure, PairOperationFailure};
use crate::world_report::{
    CommandResult, FocusDirectionalSubject, OneShotEffect, TransferKind, WorldCommand,
};

mod directional;
mod local;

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
    /// Transient-root subject: a strict known-modal dialog's root, the
    /// window itself otherwise, `None` on a broken chain (refuse).
    pub(crate) fn transient_subject(&self, window: &WindowId) -> Option<WindowId> {
        match self.transient_root(window) {
            crate::world_members::TransientRoot::Root(root) => Some(root),
            crate::world_members::TransientRoot::NotTransient => Some(window.clone()),
            crate::world_members::TransientRoot::Broken => None,
        }
    }

    /// Directional subject: the transient root when the host attaches
    /// modal dialogs, the window itself otherwise. A broken chain
    /// resolves to `None` only when attached; without attachment the
    /// dialog is an ordinary float, as before the redirect existed.
    /// Hidden-subject rules stay at the call sites, which differ.
    pub(crate) fn directional_subject(&self, window: &WindowId) -> Option<WindowId> {
        if self.connection.attached_modal_dialogs() {
            self.transient_subject(window)
        } else {
            Some(window.clone())
        }
    }

    fn directional_focus(
        &self,
        observed: WindowId,
        subject: &WindowId,
    ) -> Result<WindowId, CommandApplied> {
        if self.connection.attached_modal_dialogs() {
            self.modal_subject_focus(&observed, subject)
        } else {
            Ok(observed)
        }
    }

    /// The root represents its dialog in tile navigation and tile recency.
    /// A newer batch focus must win over the staged dialog.
    pub(crate) fn modal_subject_focus(
        &self,
        observed: &WindowId,
        subject: &WindowId,
    ) -> Result<WindowId, CommandApplied> {
        if observed == subject {
            return Ok(observed.clone());
        }
        let global;
        let candidate = if observed.0.is_empty() {
            global = WindowId(self.world.staged.observation.focused_global.clone());
            &global
        } else {
            observed
        };
        let roots_to_subject = matches!(
            self.transient_root(candidate),
            crate::world_members::TransientRoot::Root(root) if &root == subject
        );
        if !roots_to_subject {
            return Ok(observed.clone());
        }
        if !self.world.focus.batch_command_focus.is_empty()
            && !self
                .world
                .focus
                .logical_focus_cursor
                .as_ref()
                .is_some_and(|focus| {
                    focus == candidate
                        || focus == subject
                        || matches!(
                            self.transient_root(focus),
                            crate::world_members::TransientRoot::Root(root) if &root == subject
                        )
                })
        {
            return Err(CommandApplied::Rejected {
                kind: RefusalKind::FocusMismatch.as_str(),
                message: RefusalKind::FocusMismatch.message(),
            });
        }
        Ok(subject.clone())
    }

    // Remembering the root as a tile must not count as moving focus to it.
    fn reconcile_modal_root_batch_base(&mut self, root: &WindowId) {
        if self.world.focus.batch_command_focus.contains(root) {
            return;
        }
        for (key, base) in &mut self.world.focus.batch_base_focus {
            if base.as_ref() != Some(root)
                && self
                    .world
                    .layout
                    .focus_leaf(key)
                    .and_then(|leaf| self.world.layout.window_for_leaf(key, leaf))
                    .as_ref()
                    == Some(root)
            {
                *base = Some(root.clone());
            }
        }
    }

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
        // A fresh transfer's layout carrier is already at its destination,
        // even while native focus still names it on the source display.
        self.world
            .settlement
            .retained
            .iter()
            .find_map(|flight| match &flight.target.kind {
                TransferKind::Window(window)
                    if flight.fresh_placement
                        && flight.target.target_output == domain.output
                        && flight.target.target_workspace == domain.workspace.0
                        && self.world.staged.observation.focused_global == window.0 =>
                {
                    Some(window.clone())
                }
                _ => None,
            })
            .unwrap_or_else(|| staged_focus.clone())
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

    /// Typed operation route: dispatches cross-output directional moves
    /// through the core-topology-derived pair (strict unique-reciprocal,
    /// never carried adjacency, never silently local) and every other live
    /// operation locally against [`crate::world_layout::WorldLayout`] directly.
    /// Anything unresolvable refuses without mutation, never silently degrades.
    pub(crate) fn execute_operation(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        command: &CoreCommand,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        match command {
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
            CoreCommand::Move { .. }
            | CoreCommand::Resize { .. }
            | CoreCommand::ToggleFloat { .. }
            | CoreCommand::ToggleOrientation { .. } => {
                self.run_local_operation(command_seq, command, by_id, held_scopes)
            }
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
        // Modal dialog acts as its root; broken chain refuses stale.
        let Some(resolved) = self.directional_subject(window) else {
            self.world.command_result = Some(CommandResult::Directional {
                outcome: DirectionalOutcome::FocusFloatRefusedStale,
                target: Some(window.clone()),
                rect: None,
                cause: Some("unknown-window".to_owned()),
            });
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
        };
        let modal_swapped = resolved != *window;
        let window = &resolved;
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
        // Directional focus only: native-pinned tiles (sticky, not
        // floating) run the tiled legs below; OmniTiler-pinned floats
        // already carry floating=true. Move treats sticky as a float subject.
        let float_subject = source_row.floating;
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
        if let Some(target_output) = &cross_target {
            // An ordinary tiled subject whose local neighbour exists
            // stays local even when the next display's shown workspace
            // is unreadable or held: try the local leg first there and
            // fall through to the pair refusal when it does not apply.
            if !fullscreen_subject
                && !maximized_subject
                && !float_subject
                && self.directional_pair_unresolvable(
                    &source_key,
                    direction,
                    target_output,
                    held_scopes,
                )
            {
                let local = self.run_local_focus_typed(command_seq, window, direction, held_scopes);
                if matches!(local, CommandApplied::Effect(_)) {
                    if modal_swapped {
                        self.reconcile_modal_root_batch_base(window);
                    }
                    return local;
                }
            }
            // The cross path carries the float origin exactly when the
            // subject floats (only fullscreen/maximized floats reach here;
            // the lattice above returns for every other float).
            let applied = self.run_pair_focus_typed(
                command_seq,
                window,
                direction,
                float_subject,
                by_id,
                held_scopes,
            );
            if modal_swapped && matches!(applied, CommandApplied::Effect(_)) {
                self.reconcile_modal_root_batch_base(window);
            }
            return applied;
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
        let applied = self.run_local_focus_typed(command_seq, window, direction, held_scopes);
        if modal_swapped && matches!(applied, CommandApplied::Effect(_)) {
            self.reconcile_modal_root_batch_base(window);
        }
        applied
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
        // Hidden or broken-chain dialog refuses stale; commanded kept
        // for the focus effect. The hidden refusal is part of the
        // redirect, so it applies only when dialogs are attached.
        let commanded = window.clone();
        let resolved = if self.connection.attached_modal_dialogs() && self.staged_hidden(window) {
            None
        } else {
            self.directional_subject(window)
        };
        let Some(resolved) = resolved else {
            self.world.command_result = Some(CommandResult::Directional {
                outcome: DirectionalOutcome::MoveFloatRefusedStale,
                target: Some(commanded),
                rect: None,
                cause: Some("unknown-window".to_owned()),
            });
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
        };
        let window = &resolved;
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
        // Move treats sticky as a float subject.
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
            // A move that stays local (a neighbouring tile in the
            // direction) must not be refused because the next
            // display's shown workspace is unreadable or held: try
            // the local leg first there and fall through to the pair
            // refusal when it does not apply.
            let local =
                if self.directional_pair_unresolvable(&source_key, direction, &target, held_scopes)
                {
                    let local = self.run_local_move_typed(
                        command_seq,
                        window,
                        direction,
                        same_axis,
                        held_scopes,
                    );
                    matches!(local, CommandApplied::NoEffect).then_some(local)
                } else {
                    None
                };
            match local {
                Some(applied) => applied,
                None => self.run_pair_move_typed(
                    command_seq,
                    window,
                    direction,
                    true,
                    same_axis,
                    Some(&target),
                    by_id,
                    held_scopes,
                ),
            }
        } else {
            self.run_local_move_typed(command_seq, window, direction, same_axis, held_scopes)
        };
        if *window != commanded
            && matches!(
                applied,
                CommandApplied::NoEffect | CommandApplied::Effect(_)
            )
        {
            self.reconcile_modal_root_batch_base(window);
        }
        if composed_overlay && matches!(applied, CommandApplied::Rejected { .. }) {
            self.world.runtime.composed_maximized.insert(window.clone());
        }
        match applied {
            CommandApplied::NoEffect => CommandApplied::Effect(OneShotEffect::explicit_focus(
                command_seq,
                commanded,
                self.world.state_revision + 1,
            )),
            CommandApplied::Effect(_)
            | CommandApplied::Rejected { .. }
            | CommandApplied::RedundantDetached(_) => applied,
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
        focus_target: Option<&WindowId>,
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
            focus_target,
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
            CoreCommand::Move { window, .. } => Some(window.clone()),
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
            } => None,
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

pub(crate) fn fresh_state_command(command: &WorldCommand) -> bool {
    matches!(
        command,
        WorldCommand::ToggleMaximize { .. }
            | WorldCommand::SetSticky { .. }
            | WorldCommand::ToggleSticky { .. }
            | WorldCommand::SetFullscreen { .. }
            | WorldCommand::ToggleFullscreen { .. }
            | WorldCommand::Operation(CoreCommand::ToggleFloat { .. })
    )
}

/// The window lifetime a world command names, if any.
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
            CoreCommand::Move { window, .. } => Some(window.clone()),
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
            } => None,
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
        | WorldCommand::SelectWorkspace { .. }
        | WorldCommand::SelectDetached { .. }
        | WorldCommand::SelectNumbered { .. }
        | WorldCommand::SelectRelative { .. }
        | WorldCommand::SelectPrevious { .. }
        | WorldCommand::SelectTrailing { .. }
        | WorldCommand::MigrateWorkspace { .. }
        | WorldCommand::MigrateDirectional { .. }
        | WorldCommand::SetWorkspaceTiling { .. }
        | WorldCommand::ToggleWorkspaceTiling { .. }
        | WorldCommand::ToggleActiveWorkspaceTiling => None,
    }
}
