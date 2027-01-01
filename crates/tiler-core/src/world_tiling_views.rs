//! Planner-owned tiling and view commands (D2): per-workspace tiling
//! toggles, policy and selection view retention, and scoped rings.
//!
//! Split from [`crate::world_commands`]: this module only extends the
//! [`crate::world_engine::WorldEngine`] `impl`.

use crate::world_transaction::WorldTransaction;
use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId};
use crate::seed::EngineWindow;
use crate::session::DomainKey;
use crate::world_commands::CommandApplied;
use crate::world_engine::{
    KIND_STALE_RENDER, KIND_TILING_TARGET, KIND_VIEW_OUTPUT, KIND_VIEW_TARGET, MSG_STALE_RENDER,
    MSG_TILING_TARGET, MSG_VIEW_OUTPUT, MSG_VIEW_TARGET, RetainedTransfer,
};
use crate::world_report::{DetachedRef, OneShotEffect, TilingMode, TransferKind, TransferTarget};

fn published_view(
    previous: &[crate::world_report::TransferTargetV4],
    view: &RetainedTransfer,
) -> bool {
    previous.iter().any(|row| {
        row.kind == TransferKind::View
            && row.operation_id == view.target.operation_id
            && row.target_output == view.target.target_output
            && row.target_workspace == view.target.target_workspace
    })
}

#[derive(PartialEq, Eq)]
enum ViewIntent {
    Ordinary,
    Selection,
    ExplicitDesktop,
    /// A pager/tray/menu workspace click (`SelectWorkspace` ordinary
    /// fallthrough only): an unchanged target on another display still
    /// activates that display (remembered focus, or the retained
    /// focused-output latch when empty). Keyboard selection of an
    /// unchanged cross-display target takes the same route and stages
    /// the same flight; the click intent remains distinct only where
    /// a click is the sole authority (the static-secondary focus
    /// route). The empty-selection latch covers every non-ordinary
    /// selection (click, numbered, relative, previous, trailing),
    /// changed switch or not.
    WorkspaceClick,
}

/// Frozen per-output view plan for one eligible selection command, computed
/// atomically from the pre-command observations. `destination` is the exact
/// detached surface plus intended member the adapter is granted, `None` for
/// an ordinary Desktop obligation; `exact` marks an output that already
/// reads that detached surface fresh, so a redundant return mints no flight
/// and no focus. Later reports never add or retarget an entry.
#[derive(Debug, Clone, Default)]
struct SelectionViewPlan {
    targets: BTreeMap<OutputId, PlannedViewTarget>,
}

#[derive(Debug, Clone)]
struct PlannedViewTarget {
    destination: Option<crate::world_report::DetachedDestination>,
    preimage: Option<crate::world_report::ViewRef>,
    exact: bool,
}

impl SelectionViewPlan {
    /// Whether any affected output has a grounded detached member for the
    /// selected logical home. Such a plan forces the whole binding
    /// focusless.
    fn has_detached(&self) -> bool {
        self.targets
            .values()
            .any(|target| target.destination.is_some())
    }

    /// The frozen detached destination for one output, if the plan named
    /// one.
    fn detached_for(&self, output: &OutputId) -> Option<&crate::world_report::DetachedDestination> {
        self.targets
            .get(output)
            .and_then(|target| target.destination.as_ref())
    }

    /// Whether the output already reads exactly its frozen detached target
    /// (fresh coherent current plus grounded member).
    fn is_exact(&self, output: &OutputId) -> bool {
        self.targets.get(output).is_some_and(|target| target.exact)
    }
}

impl crate::world_engine::WorldState {
    /// Canonical remembered selection member for one logical home: the exact
    /// `last_active_window` identity for that home, and only while its
    /// retained core home is still that domain. No MRU or other fallback, and
    /// no staged-fact freshness requirement: this identifies the member; the
    /// caller proves the detached fact and the revision itself. The detached
    /// plan and the adapter's stale-anchor inventory share this one rule
    /// through [`Self::remembered_selection_home`], never a second ranking.
    pub(crate) fn remembered_selection_member(&self, home: &DomainKey) -> Option<&WindowId> {
        self.focus
            .last_active_window
            .get(home)
            .filter(|window| self.workspace.core_homing(window).as_ref() == Some(home))
    }

    /// Inverse of [`Self::remembered_selection_member`]: the canonical home of
    /// `window` as a remembered selection member, only while `window` is
    /// exactly that home's retained last-active identity. `None` for any other
    /// lifetime, including one whose remembered home now names a different
    /// member, so a candidate can never be credited to a home it does not own.
    pub(crate) fn remembered_selection_home(&self, window: &WindowId) -> Option<DomainKey> {
        let home = self.workspace.core_homing(window)?;
        (self.remembered_selection_member(&home) == Some(window)).then_some(home)
    }
}

impl crate::world_engine::WorldEngine {
    /// Test-only wrapper over
    /// [`crate::world_engine::WorldState::remembered_selection_member`]: the
    /// canonical remembered member for `home`, or `None` when the memory is
    /// absent or no longer homes there (never a fallback candidate).
    #[cfg(test)]
    #[must_use]
    pub fn remembered_detached_selection_member(&self, home: &DomainKey) -> Option<WindowId> {
        self.world.remembered_selection_member(home).cloned()
    }

    /// Adapter facing inverse for one candidate lifetime: its canonical
    /// remembered home, only while the candidate is exactly that home's
    /// remembered member. The drift inventory asks this per candidate instead
    /// of ranking windows itself.
    #[must_use]
    pub fn remembered_detached_selection_home(&self, window: &WindowId) -> Option<DomainKey> {
        self.world.remembered_selection_home(window)
    }

    /// The exact retained native binding for a logical selection target.
    #[must_use]
    pub fn native_selection_binding(&mut self, home: &DomainKey) -> Option<String> {
        WorldTransaction::new(&self.connection, &[], &mut self.world)
            .native_binding_for(&home.output.0, &home.workspace.0)
    }
}

impl WorldTransaction<'_> {
    /// Planner-owned per-workspace tiling toggle. The workspace must be a
    /// known logical id on `output`. Disabling releases the retained
    /// session (no frame writes while floating) and drops window transfers
    /// touching the scope; re-enabling re-adopts through the fresh route.
    /// Idempotent.
    pub(crate) fn set_workspace_tiling(
        &mut self,
        command_seq: u64,
        output: &OutputId,
        workspace: &str,
        tiled: bool,
    ) -> CommandApplied {
        let known = self
            .world
            .workspace
            .mapping
            .get(&output.0)
            .is_some_and(|ring| ring.iter().any(|id| id == workspace));
        if !known {
            return CommandApplied::Rejected {
                kind: KIND_TILING_TARGET,
                message: MSG_TILING_TARGET,
            };
        }
        // Shared mode: the workspace is one backing workspace shown on
        // every display carrying it, so the toggle applies to each such
        // (output, workspace) key, not only the addressed display.
        let shared = self.connection.workspace_mode_setting()
            == crate::workspace_scope::WorkspaceMode::Shared;
        let mut keys = vec![DomainKey {
            output: output.clone(),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        }];
        if shared {
            for (other, ring) in &self.world.workspace.mapping {
                if other != &output.0 && ring.iter().any(|id| id == workspace) {
                    keys.push(DomainKey {
                        output: OutputId(other.clone()),
                        workspace: crate::directional::WorkspaceId(workspace.to_owned()),
                    });
                }
            }
        }
        let mode = if tiled {
            TilingMode::Tiled
        } else {
            TilingMode::Floating
        };
        for key in &keys {
            self.world.workspace.tiling.insert(key.clone(), mode);
        }
        if tiled {
            for key in &keys {
                self.world.floating_scopes.remove(key);
            }
        } else {
            for key in &keys {
                self.world.floating_scopes.insert(key.clone());
                // Release retained state: the adapter owns floating geometry.
                self.world.layout.drop_domain(key);
            }
            // Newer input wins: window transfers touching any toggled
            // scope settle.
            self.world
                .settlement
                .retained
                .retain(|r| match &r.target.kind {
                    TransferKind::Window(_) => {
                        let target_key = DomainKey {
                            output: r.target.target_output.clone(),
                            workspace: crate::directional::WorkspaceId(
                                r.target.target_workspace.clone(),
                            ),
                        };
                        !keys.contains(&target_key)
                            && !keys.iter().any(|key| {
                                r.source_output == key.output
                                    && r.source_workspace == key.workspace.0
                            })
                    }
                    TransferKind::View | TransferKind::Migration => true,
                });
        }
        self.note_command(command_seq);
        CommandApplied::NoEffect
    }

    /// Neutral per-workspace tiling toggle. The workspace must be a known
    /// logical id on `output` (same refusal as
    /// [`Self::set_workspace_tiling`]); the retained mode is resolved at
    /// execution time, so queued toggles compose with no adapter snapshot
    /// policy. Idempotent per execution.
    pub(crate) fn toggle_workspace_tiling(
        &mut self,
        command_seq: u64,
        output: &OutputId,
        workspace: &str,
    ) -> CommandApplied {
        let tiled = self.logical_tiling(&output.0, workspace) != TilingMode::Tiled;
        self.set_workspace_tiling(command_seq, output, workspace, tiled)
    }

    /// Implicit active toggle: resolve the active output and its
    /// genuinely known shown workspace at execution time, then flip
    /// exactly like the explicit arm. No resolvable active output, or
    /// no known shown workspace (missing, held, detached, or
    /// unreadable), refuses with the tiling-target vocabulary and
    /// mutates nothing.
    pub(crate) fn toggle_active_workspace_tiling(
        &mut self,
        command_seq: u64,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let ctx = crate::world_engine::RawRouting::from_staged(&self.world.staged);
        let resolved = self.active_output_for(&ctx).and_then(|output| {
            self.known_shown_workspace(&output, held_scopes)
                .map(|workspace| (output, workspace))
        });
        match resolved {
            Some((output, workspace)) => {
                self.toggle_workspace_tiling(command_seq, &output, &workspace)
            }
            None => CommandApplied::Rejected {
                kind: KIND_TILING_TARGET,
                message: MSG_TILING_TARGET,
            },
        }
    }

    /// Policy-retained view target (hotplug displacement/return):
    /// latest per output wins, exactly like command views, under a caller
    /// supplied stable operation identity (per-cycle `op-dpv-*` with a
    /// per-run index, see the displacement pass). Never consumes a command
    /// sequence.
    ///
    /// The retained flight proves actuation like a command view. Beside
    /// it, the policy view binds a focusless frozen selection under the
    /// same parent: no command sequence is invented, no focus effect is
    /// minted, and visibility completes through the common path while
    /// native focus stays untouched. Each parent keeps its own pending
    /// carrier (latest per output wins); the command carrier is never
    /// touched here (command dispatch owns supersession there at command
    /// time).
    pub(crate) fn retain_policy_view(
        &mut self,
        output: &OutputId,
        workspace: &str,
        operation_id: String,
    ) {
        // Departing home reads before retention moves the view: the
        // post-retain view already names the target.
        let departing: Vec<DomainKey> = self
            .effective_view(output)
            .filter(|view| view != workspace)
            .map(|view| DomainKey {
                output: output.clone(),
                workspace: crate::directional::WorkspaceId(view),
            })
            .into_iter()
            .collect();
        // Non-host-owned policy switches enter observed history at
        // mint: there is no native echo to prove them later, and
        // the retained logical view is itself the shown view, so
        // the departing workspace becomes the output's observed
        // previous immediately. A later return reclaims the target
        // and restores the departing workspace from this entry.
        // Host-owned switches keep the proof-gated observed lane
        // (settlement observes on echo/refusal proof); the logical
        // toggle pair is never rotated here on either lane.
        // History primes only from the retained view: a returning
        // display has none (its ring head was never shown), so the
        // effective-view fallback must not fabricate a previous.
        // Reconnect never restores history (workspaces decision).
        let retained_departing = self
            .world
            .workspace
            .views
            .get(&output.0)
            .filter(|view| {
                *view != workspace
                    && self
                        .world
                        .workspace
                        .mapping
                        .get(&output.0)
                        .is_some_and(|ring| ring.contains(*view))
            })
            .cloned();
        if !self.connection.host_owned_workspace_domains()
            && self.connection.workspace_mode_setting()
                != crate::workspace_scope::WorkspaceMode::Shared
            && let Some(departing) = retained_departing.as_ref()
        {
            let mut scope = self
                .world
                .workspace
                .mapping
                .get(&output.0)
                .cloned()
                .unwrap_or_default();
            if !scope.iter().any(|id| id == workspace) {
                scope.push(workspace.to_owned());
            }
            self.world.workspace.history.prime(&output.0, departing);
            self.world
                .workspace
                .history
                .observe(&output.0, workspace, &scope);
        }
        self.retain_view_inner(output, workspace, operation_id.clone(), None);
        let home = DomainKey {
            output: output.clone(),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        };
        let rev = self.world.state_revision + 1;
        let obs = self.world.staged.observation.observation_seq;
        self.scratch
            .pending_policy_selections
            .retain(|pending| pending.focus_home.output != *output);
        self.scratch
            .pending_policy_selections
            .push(crate::world_selection::PendingSelection {
                command_seq: None,
                parent_op: operation_id,
                focus: None,
                focus_home: home.clone(),
                selected: vec![home],
                departing,
                affected_outputs: vec![output.clone()],
                rev,
                obs,
                follow_mover: false,
                scoped_pick: false,
                view_plan: BTreeMap::new(),
            });
    }

    /// Shared view retention: latest view command wins per output. The
    /// output must be a live screen and the workspace must name a known
    /// logical id in its ring.
    pub(crate) fn retain_view_inner(
        &mut self,
        output: &OutputId,
        workspace: &str,
        operation_id: String,
        command_seq: Option<u64>,
    ) {
        self.retain_view_inner_with_destination(output, workspace, operation_id, command_seq, None);
    }

    /// Shared view retention carrying the frozen detached destination, when
    /// the plan named one. Latest view command wins per output: any earlier
    /// view flight on the output (and its frozen destination) is superseded
    /// here, so the projected grant is always the current plan entry.
    pub(crate) fn retain_view_inner_with_destination(
        &mut self,
        output: &OutputId,
        workspace: &str,
        operation_id: String,
        command_seq: Option<u64>,
        detached_destination: Option<crate::world_report::DetachedDestination>,
    ) {
        self.supersede_views_on(std::slice::from_ref(output));
        let next = RetainedTransfer {
            target: TransferTarget {
                operation_id,
                kind: TransferKind::View,
                target_output: output.clone(),
                target_workspace: workspace.to_owned(),
                follow: false,
                held: false,
            },
            policy: false,
            fresh_placement: false,
            command_seq,
            source_output: output.clone(),
            source_workspace: String::new(),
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
            detached_destination,
            swap: None,
        };
        self.world.settlement.retained.push(next);
        self.world
            .workspace
            .views
            .insert(output.0.clone(), workspace.to_owned());
    }

    /// An exact-current shortcut must not discard an ambiguous call.
    pub(crate) fn live_view_ambiguously_evidenced(&self, output: &OutputId) -> bool {
        self.view_predecessors_block(output)
            || self.world.settlement.retained.iter().any(|retained| {
                retained.target.kind == TransferKind::View
                    && retained.target.target_output == *output
                    && retained.pending_view.is_some()
            })
    }

    /// Publication on this exact output makes a live view a predecessor;
    /// a flight minted earlier in the current batch has not been exposed.
    fn live_view_was_published(&self, output: &OutputId) -> bool {
        self.world.settlement.retained.iter().any(|retained| {
            matches!(retained.target.kind, TransferKind::View)
                && retained.target.target_output == *output
                && published_view(self.prev_reply_transfers, retained)
        })
    }

    /// Supersede affected View flights, but retain correlation for any
    /// that were exposed to the producer. Roster epochs have their own
    /// settlement proof, not an independently issued view receipt.
    pub(crate) fn supersede_views_on(&mut self, affected: &[OutputId]) {
        let correlate = self.connection.host_owned_workspace_domains()
            && !self.connection.shared_roster_slots();
        // A newer View or follow on the output replaces the latest follow.
        self.world
            .settlement
            .view_follows
            .retain(|output, _| !affected.contains(output));
        let mut retained = std::mem::take(&mut self.world.settlement.retained);
        for old in retained.extract_if(.., |old| {
            old.target.kind == TransferKind::View && affected.contains(&old.target.target_output)
        }) {
            if correlate
                && (old.pending_view.is_some() || published_view(self.prev_reply_transfers, &old))
            {
                self.world.settlement.retain_view_predecessor(old);
            }
        }
        self.world.settlement.retained = retained;
    }

    /// Retire every view flight on `output`, returning the superseded
    /// parent operation when a live flight was removed. The exact-current
    /// return retires the old obligation under that parent instead of
    /// guessing its destination from the fresh current.
    fn retire_view_on(&mut self, output: &OutputId) -> Option<String> {
        let mut parent = None;
        self.world.settlement.retained.retain_mut(|retained| {
            if matches!(retained.target.kind, TransferKind::View)
                && retained.target.target_output == *output
            {
                parent = Some(std::mem::take(&mut retained.target.operation_id));
                false
            } else {
                true
            }
        });
        parent
    }

    /// Retain one view target for the planned GlobalUnique swap branches.
    /// No detached plan is ever computed here, so these rows can never
    /// carry a detached destination and keep the exact prior behavior.
    pub(crate) fn retain_view(
        &mut self,
        command_seq: u64,
        output: &OutputId,
        workspace: &str,
        held_scopes: &BTreeSet<DomainKey>,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
    ) -> CommandApplied {
        self.retain_view_planned(
            command_seq,
            output,
            workspace,
            held_scopes,
            by_id,
            ViewIntent::Ordinary,
        )
    }

    /// Retain one view target for an eligible standalone selection command
    /// (`SelectWorkspace` ordinary fallthrough and
    /// `SelectNumbered`/`SelectRelative`/`SelectPrevious`/`SelectTrailing`):
    /// the atomic per-output plan may name a detached destination, and any
    /// detached target forces the whole binding focusless.
    pub(crate) fn retain_selection_view(
        &mut self,
        command_seq: u64,
        output: &OutputId,
        workspace: &str,
        held_scopes: &BTreeSet<DomainKey>,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
    ) -> CommandApplied {
        self.retain_view_planned(
            command_seq,
            output,
            workspace,
            held_scopes,
            by_id,
            ViewIntent::Selection,
        )
    }

    /// Pager/tray/menu workspace click: `SelectWorkspace` fallthrough
    /// only (the GlobalUnique swap branch keeps `retain_view`). An
    /// unchanged target already showing on another display focuses its
    /// remembered window, or latches that display when empty; a static
    /// secondary routes the same way with no view flight.
    pub(crate) fn retain_workspace_click_view(
        &mut self,
        command_seq: u64,
        output: &OutputId,
        workspace: &str,
        held_scopes: &BTreeSet<DomainKey>,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
    ) -> CommandApplied {
        self.retain_view_planned(
            command_seq,
            output,
            workspace,
            held_scopes,
            by_id,
            ViewIntent::WorkspaceClick,
        )
    }

    /// Focus route for one unchanged workspace click: a no-op when the
    /// display that has focus is the clicked display, an explicit
    /// focus effect to the remembered window when one is eligible, and
    /// the focused-output latch when empty (no window focused; later
    /// shortcuts and fresh windows start from the clicked display once
    /// the host leaves nothing focused there). Callers validate the
    /// output/workspace and the unchanged gate.
    fn workspace_click_route(
        &mut self,
        command_seq: u64,
        output: &OutputId,
        workspace: &str,
        held_scopes: &BTreeSet<DomainKey>,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        intent: ViewIntent,
    ) -> CommandApplied {
        self.note_command(command_seq);
        let ctx = crate::world_engine::RawRouting::from_staged(&self.world.staged);
        let target = DomainKey {
            output: output.clone(),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        };
        if held_scopes.contains(&target) {
            return CommandApplied::NoEffect;
        }
        let remembered = self.remembered_view_focus(&target, held_scopes, by_id, false);
        // The display that has focus, compared once below. The core's
        // execution subject (a live pending request, a decision made
        // earlier in this batch, or the observed window seeded from
        // it) decides by its current display, so a repeat select on
        // that display is a no-op keeping the request even though the
        // host has not reported the focus yet. With no subject,
        // observed focus decides (managed homing, then the staged
        // fact output); the retained latch alone never proves
        // activeness. A subject with no fact, homing or member home
        // proves no display, so the click takes effect below.
        let genuine = self
            .managed_focused_output(&ctx)
            .or_else(|| self.focused_output(&ctx));
        let focused_display = if let Some(subject) = self.execution_subject() {
            self.committed_subject_output(&subject).cloned()
        } else if self.world.staged.batch_focus_issued || self.world.staged.batch_cursor_invalidated
        {
            // A batch decision owns the subject without a window for
            // it (unrecorded batch focus, or a cancellation that
            // invalidated the cursor): the staged foreground predates
            // it and must not block the click. No focused display.
            None
        } else if let Some(pending) = self.world.focus.pending_focus.as_ref() {
            // The retained request owns the subject while its target
            // cannot seed the cursor; its frozen display has focus.
            Some(pending.output.clone())
        } else {
            genuine
        };
        if focused_display.as_ref() == Some(output) {
            return CommandApplied::NoEffect;
        }
        if ctx.focused_global.is_empty()
            && self.world.focus.fresh_focus.last_output.as_ref() == Some(output)
            && remembered.is_none()
        {
            // Already the latched active display, nothing focused, and
            // no remembered window to focus: nothing for the click to do.
            return CommandApplied::NoEffect;
        }
        match remembered {
            Some(window) => {
                let _ = self.record_command_focus(&window, held_scopes);
                CommandApplied::Effect(OneShotEffect::explicit_focus(
                    command_seq,
                    window,
                    self.world.state_revision + 1,
                ))
            }
            None => {
                self.world.focus.fresh_focus.last_output = Some(output.clone());
                self.scratch.click_output_latched = true;
                if intent != ViewIntent::Ordinary
                    && self.positively_readable_empty_target(&target, held_scopes)
                {
                    // Unchanged selection (keyboard or click) of the shown
                    // empty workspace: same batch-local decision as a
                    // changed switch.
                    self.note_empty_selection_focus_decision(
                        &target,
                        Some(command_seq),
                        self.world.state_revision + 1,
                    );
                }
                CommandApplied::NoEffect
            }
        }
    }

    /// An exact-id or numbered choice can also leave a proved unhomed
    /// fullscreen source for the already-logical Desktop's existing binding.
    pub(crate) fn retain_explicit_view(
        &mut self,
        command_seq: u64,
        output: &OutputId,
        workspace: &str,
        held_scopes: &BTreeSet<DomainKey>,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
    ) -> CommandApplied {
        self.retain_view_planned(
            command_seq,
            output,
            workspace,
            held_scopes,
            by_id,
            ViewIntent::ExplicitDesktop,
        )
    }

    /// Normal detached selection for an unhomed fullscreen surface (no
    /// logical Home): the rendered stamp must equal the last accepted
    /// render exactly, then the fresh observation is reclassified. An
    /// already-current surface is the exact redundant no-op (no flight,
    /// no focus); any other proven surface retains the ordinary detached
    /// View transfer with the current logical view as its correlation
    /// anchor only. Focusless by construction: no focus effect is minted
    /// and no Home is invented for any peer.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn select_detached(
        &mut self,
        command_seq: u64,
        surface: &DetachedRef,
        rendered_generation: &str,
        rendered_revision: u64,
        rendered_observation_seq: u64,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        // Detached selection applies only in per-output modes: in Shared
        // mode an unhomed click never emits a detached destination.
        // Inbound detached observation/physical refs stay readable for
        // honest current reporting; only destination emission is gated.
        if !self.connection.detached_selection_enabled()
            || !self.connection.host_owned_workspace_domains()
        {
            return CommandApplied::Rejected {
                kind: KIND_VIEW_TARGET,
                message: MSG_VIEW_TARGET,
            };
        }
        let stamp_ok = self.world.detached_stamp.as_ref().is_some_and(|stamp| {
            stamp.core_generation == rendered_generation
                && stamp.revision == rendered_revision
                && stamp.observation_seq == rendered_observation_seq
        });
        if !stamp_ok {
            return CommandApplied::Rejected {
                kind: KIND_STALE_RENDER,
                message: MSG_STALE_RENDER,
            };
        }
        // Exact published eligibility: the clicked surface must have
        // been projected under this stamp with this lifetime witness.
        // An absent witness covers never-projected, newly appeared, and
        // already-retired surfaces; a mismatched witness below covers
        // closed/replaced lifetimes and surface-id reuse.
        let Some(published_member) = self.world.detached_witnesses.get(surface).cloned() else {
            return CommandApplied::Rejected {
                kind: KIND_STALE_RENDER,
                message: MSG_STALE_RENDER,
            };
        };
        let Some(fresh) = crate::world_unhomed_fullscreen::fresh_unhomed_detached(
            &self.world.staged,
            &self.world.workspace,
            &self.world.hold_reasons,
            held_scopes,
            surface,
        ) else {
            return CommandApplied::Rejected {
                kind: KIND_VIEW_TARGET,
                message: MSG_VIEW_TARGET,
            };
        };
        // Same lifetime and same physical source as the publication:
        // a replaced witness or a native switch during fresh capture
        // is a different render than the one clicked.
        if fresh.destination.member != published_member
            || self.world.detached_sources.get(&surface.output) != Some(&fresh.preimage)
        {
            return CommandApplied::Rejected {
                kind: KIND_STALE_RENDER,
                message: MSG_STALE_RENDER,
            };
        }
        let output = surface.output.clone();
        // An ambiguously evidenced live flight is never retired here:
        // fall through and retain the new view under this command so
        // ordinary settlement proof handles the evidence.
        if fresh.current
            && !self.live_view_was_published(&output)
            && !self.live_view_ambiguously_evidenced(&output)
        {
            self.note_command(command_seq);
            if let Some(parent) = self.retire_view_on(&output) {
                self.retire_superseded_view(&output, &parent, false);
            }
            return CommandApplied::RedundantDetached(fresh.destination);
        }
        let Some(anchor) = self.logical_command_view(&output) else {
            return CommandApplied::Rejected {
                kind: KIND_VIEW_OUTPUT,
                message: MSG_VIEW_OUTPUT,
            };
        };
        self.note_command(command_seq);
        self.retain_view_inner_with_destination(
            &output,
            &anchor,
            format!("op-{command_seq}"),
            Some(command_seq),
            Some(fresh.destination.clone()),
        );
        self.replace_detached_cursor_guards(std::slice::from_ref(&output), true);
        self.prune_selection_for_outputs(std::slice::from_ref(&output));
        let home = DomainKey {
            output: output.clone(),
            workspace: crate::directional::WorkspaceId(anchor),
        };
        let mut view_plan: BTreeMap<OutputId, crate::world_selection::PendingViewTarget> =
            BTreeMap::new();
        view_plan.insert(
            output.clone(),
            crate::world_selection::PendingViewTarget {
                home: home.clone(),
                detached_destination: Some(fresh.destination),
                preimage: Some(fresh.preimage),
            },
        );
        self.scratch.pending_selection = Some(crate::world_selection::PendingSelection {
            command_seq: Some(command_seq),
            parent_op: format!("op-{command_seq}"),
            focus: None,
            focus_home: home.clone(),
            selected: vec![home],
            departing: Vec::new(),
            affected_outputs: vec![output],
            rev: self.world.state_revision + 1,
            obs: self.world.staged.observation.observation_seq,
            follow_mover: false,
            scoped_pick: false,
            view_plan,
        });
        CommandApplied::NoEffect
    }

    /// Whether one output's frozen plan is a proved redundant Desktop
    /// obligation: a fresh native current, or (explicit selection only) an
    /// exact unhomed detached source proven against its existing binding.
    /// The Selection intent exclusion is deliberate (pinned by
    /// `desktop_return_requires_explicit_selection_intent`): implicit
    /// positional selection never uses the explicit Desktop return proof.
    /// Scoped to the output and same-logical target that froze the plan.
    fn proven_desktop_obligation(
        &self,
        output: &OutputId,
        workspace: &str,
        plan: &SelectionViewPlan,
        intent: &ViewIntent,
    ) -> bool {
        plan.targets
            .get(output)
            .is_some_and(|target| match target.preimage.as_ref() {
                Some(crate::world_report::ViewRef::Native { .. }) => true,
                Some(crate::world_report::ViewRef::Detached(source))
                    if *intent == ViewIntent::ExplicitDesktop
                        || *intent == ViewIntent::WorkspaceClick =>
                {
                    self.native_binding_for(&output.0, workspace)
                        .is_some_and(|binding| {
                            crate::world_unhomed_fullscreen::proves_bound_desktop_return(
                                &self.world.staged,
                                &self.world.workspace,
                                source,
                                &binding,
                            )
                        })
                }
                _ => false,
            })
    }

    /// Retain one view target for selection/switch commands. The output must
    /// be a live screen and the workspace must name a known logical id in
    /// its ring. Shared mode fans out: the ring unifies across all live
    /// outputs and every output shows the same view with one shared
    /// history entry. Shared selects ordinary Desktop with no detached
    /// destination; `detachedFullscreenView` applies only in per-output
    /// modes.
    ///
    /// R-WS-09: returning to a workspace restores its remembered focus
    /// (REQ-WS-09); with no remembered focus it falls back to the
    /// most-recently-used eligible member, else the first member in
    /// deterministic layout order (tentative, pending user review). When
    /// the view actually changes, emit one explicit at-most-once focus
    /// effect to the resolved window when it stages eligible. Valid
    /// no-focus states (R-CLOSE-03/REQ-MNZ-03: empty workspaces,
    /// minimized-only survivors) naturally resolve to no candidate and
    /// stay `NoEffect`: no focus is invented.
    fn retain_view_planned(
        &mut self,
        command_seq: u64,
        output: &OutputId,
        workspace: &str,
        held_scopes: &BTreeSet<DomainKey>,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        intent: ViewIntent,
    ) -> CommandApplied {
        // A static primary-only secondary has no native view-write
        // authority: refuse through the existing output refusal path
        // instead of redirecting to the primary or retaining a (possibly
        // redundant) native view flight. A workspace click is the one
        // exception: its sole workspace always already shows, so an
        // unchanged click validates and takes the focus route with no
        // flight, while a changed click keeps the refusal (there is no
        // native view to write).
        if self.primary_only_static_output(&output.0) {
            if intent != ViewIntent::WorkspaceClick {
                return CommandApplied::Rejected {
                    kind: KIND_VIEW_OUTPUT,
                    message: MSG_VIEW_OUTPUT,
                };
            }
            if !self.world.workspace.mapping.contains_key(&output.0) {
                return CommandApplied::Rejected {
                    kind: KIND_VIEW_OUTPUT,
                    message: MSG_VIEW_OUTPUT,
                };
            }
            let known = self
                .world
                .workspace
                .mapping
                .get(&output.0)
                .is_some_and(|ring| ring.iter().any(|id| id == workspace));
            if !known {
                return CommandApplied::Rejected {
                    kind: KIND_VIEW_TARGET,
                    message: MSG_VIEW_TARGET,
                };
            }
            if self.logical_command_view(output).as_deref() == Some(workspace) {
                return self.workspace_click_route(
                    command_seq,
                    output,
                    workspace,
                    held_scopes,
                    by_id,
                    intent,
                );
            }
            return CommandApplied::Rejected {
                kind: KIND_VIEW_OUTPUT,
                message: MSG_VIEW_OUTPUT,
            };
        }
        if !self.world.workspace.mapping.contains_key(&output.0) {
            return CommandApplied::Rejected {
                kind: KIND_VIEW_OUTPUT,
                message: MSG_VIEW_OUTPUT,
            };
        }
        let known = self
            .world
            .workspace
            .mapping
            .get(&output.0)
            .is_some_and(|ring| ring.iter().any(|id| id == workspace));
        if !known {
            return CommandApplied::Rejected {
                kind: KIND_VIEW_TARGET,
                message: MSG_VIEW_TARGET,
            };
        }
        // View-change gate on the logical command view: a redundant
        // select (the logical current already names the target) keeps the
        // prior no-effect behavior and never invents focus. A native echo
        // already naming the target does not make the select redundant
        // while the retained logical view still names the departing
        // workspace: the logical change (and its toggle rotation below)
        // runs on the logical pair, not the echo.
        let logical_departing = self.logical_command_view(output);
        let changed = logical_departing.as_deref() != Some(workspace);
        // Whether the live view flight being superseded was published by
        // an earlier reply (cross-report predecessor) or minted earlier
        // in this same batch (unpublished): captured before retention
        // replaces the flight. Only the unpublished same-batch shape
        // keeps the no-binding exact-return optimization below.
        let predecessor_published = self.live_view_was_published(output);
        let exact_return_fenced =
            predecessor_published || self.live_view_ambiguously_evidenced(output);
        let shared = self.connection.workspace_mode_setting()
            == crate::workspace_scope::WorkspaceMode::Shared;
        // Affected outputs for selection authorization: shared mode fans
        // out to every live output, otherwise just the target output.
        // Departing views are captured before retention moves them.
        let affected: Vec<OutputId> = if shared {
            let mut live: Vec<String> = self
                .world
                .staged
                .screens
                .iter()
                .map(|screen| screen.output.0.clone())
                .collect();
            live.sort();
            live.into_iter().map(OutputId).collect()
        } else {
            vec![output.clone()]
        };
        let departing: Vec<DomainKey> = affected
            .iter()
            .filter_map(|out| {
                self.logical_command_view(out)
                    .filter(|view| view != workspace)
                    .map(|view| DomainKey {
                        output: out.clone(),
                        workspace: crate::directional::WorkspaceId(view),
                    })
            })
            .collect();
        self.note_command(command_seq);
        if shared && changed {
            // One linked view: a newer Shared selection also supersedes
            // pending View flights on non-live siblings, whose stale
            // flight would otherwise mask the linked view on return.
            // Retire here (at the newer selection), not at disconnect:
            // flights with no newer selection still complete on return.
            while let Some(out) = self
                .world
                .settlement
                .retained
                .iter()
                .find(|retained| {
                    retained.target.kind == TransferKind::View
                        && !affected.contains(&retained.target.target_output)
                })
                .map(|retained| retained.target.target_output.clone())
            {
                self.supersede_views_on(std::slice::from_ref(&out));
            }
        }
        // Atomic per-output view plan from the pre-command observations:
        // only an eligible standalone selection on a capability-enabled host
        // may name a detached destination. Each affected output's logical
        // home, intended member, exact physical refs, capability, and
        // liveness are frozen here; later reports never add or retarget an
        // override.
        let detached_eligible = intent != ViewIntent::Ordinary;
        // Detached selection applies only in per-output modes: Shared
        // never names a detached destination (see the ordinary Desktop
        // fan-out below).
        let detached_capable = detached_eligible && self.connection.detached_selection_enabled();
        let plan = if detached_capable {
            self.selection_view_plan(&affected, workspace)
        } else {
            SelectionViewPlan::default()
        };
        let detached_any = plan.has_detached();
        // Latest view command wins per output. Core views move immediately
        // (logical authority); the retained flight proves actuation.
        // Native-free redundant selects mint no flight: the view already
        // shows the target, supersession and history converge without it,
        // and the selection binding (when one freezes below) retires
        // nothing. Host-owned redundant selects keep their flight for the
        // staged native proof, except a detached target that is already
        // exact-current (no View, no focus) and a same-home read gap that
        // must never become a Desktop fallback write.
        let native_free = !self.connection.host_owned_workspace_domains();
        // Shared ordinary-Desktop routing keys off the native selector
        // scope, not the detached capability: a per-output selector
        // consumes one View per affected output, while a global
        // selector switches once from the command output.
        let shared_per_output = shared
            && self
                .connection
                .capabilities()
                .and_then(crate::connection::HostCapabilities::host_owned_selector_scope)
                == Some(crate::connection::NativeSelectorScope::PerOutput);
        let mut admitted: Vec<OutputId> = Vec::new();
        let mut retired: Option<String> = None;
        if detached_capable {
            if changed {
                if !plan.is_exact(output) || exact_return_fenced {
                    self.retain_view_inner_with_destination(
                        output,
                        workspace,
                        format!("op-{command_seq}"),
                        Some(command_seq),
                        plan.detached_for(output).cloned(),
                    );
                    admitted.push(output.clone());
                } else {
                    if let Some(parent) = self.retire_view_on(output) {
                        retired = Some(parent);
                    }
                    self.world
                        .workspace
                        .views
                        .insert(output.0.clone(), workspace.to_owned());
                    if let Some(ring) = self.world.workspace.mapping.get(&output.0) {
                        self.world
                            .workspace
                            .history
                            .observe(&output.0, workspace, ring);
                    }
                }
            } else if let Some(destination) = plan.detached_for(output) {
                // Same-home return to a detached scene: dispatch to the
                // exact surface instead of a Desktop write. Already exact
                // current is a proven redundant no-op (no View, no focus):
                // the fresh current is the proof, unless the live flight
                // was published or carries ambiguous evidence.
                if !plan.is_exact(output) || exact_return_fenced {
                    self.retain_view_inner_with_destination(
                        output,
                        workspace,
                        format!("op-{command_seq}"),
                        Some(command_seq),
                        Some(destination.clone()),
                    );
                    admitted.push(output.clone());
                } else {
                    if let Some(parent) = self.retire_view_on(output) {
                        retired = Some(parent);
                    }
                }
            } else if self.proven_desktop_obligation(output, workspace, &plan, &intent) {
                // A native Desktop redundant select or a proved physical
                // return to the same logical Desktop needs only a View flight.
                self.retain_view_inner(
                    output,
                    workspace,
                    format!("op-{command_seq}"),
                    Some(command_seq),
                );
                admitted.push(output.clone());
            }
            // Same-home read gap or ambiguous physical reading: no Desktop
            // fallback write, and the guard and retained view stay untouched.
        } else if changed || !native_free {
            // Ordinary Desktop: a per-output selector consumes one View
            // per affected output in Shared mode; every other route
            // mints only on the command output. No detached destination
            // and no partial-return handling on either shape.
            let outputs = if shared_per_output {
                affected.as_slice()
            } else {
                std::slice::from_ref(output)
            };
            for out in outputs {
                self.retain_view_inner(
                    out,
                    workspace,
                    format!("op-{command_seq}"),
                    Some(command_seq),
                );
                admitted.push(out.clone());
            }
        }
        // Guard supersession is decided per output after the final flight
        // decision: an admitted output with a frozen detached destination
        // arms its own guard, while every other admitted output drops its
        // guard (or keeps it untouched when nothing was admitted). A
        // Desktop-targeted sibling never spends the detached cursor lane.
        if detached_eligible && !admitted.is_empty() {
            for out in &admitted {
                self.replace_detached_cursor_guards(
                    std::slice::from_ref(out),
                    plan.detached_for(out).is_some(),
                );
            }
        }
        if shared {
            let canonical = self
                .world
                .workspace
                .mapping
                .get(&output.0)
                .cloned()
                .unwrap_or_default();
            let live: Vec<String> = {
                let mut live: Vec<String> = self
                    .world
                    .staged
                    .screens
                    .iter()
                    .map(|screen| screen.output.0.clone())
                    .collect();
                live.sort();
                live
            };
            for out in &live {
                self.world
                    .workspace
                    .mapping
                    .insert(out.clone(), canonical.clone());
                self.world
                    .workspace
                    .views
                    .insert(out.clone(), workspace.to_owned());
            }
            // Shared execution-time history is logical, exactly like the
            // independent lane below: the toggle rotates now, the observed
            // pair records only on proved arrival/external/refusal proof.
            // A redundant shared select rotates nothing.
            if changed && let Some(departing) = logical_departing.as_deref() {
                self.world
                    .workspace
                    .history
                    .record_shared_logical_change(departing, workspace, &canonical);
            }
        } else if changed {
            // Independent logical rotation at execution, atomically with
            // the retained logical view move above: the departing logical
            // id becomes the toggle previous before any native write can
            // land or be observed. Rejected and redundant commands never
            // reach here (changed is false, or they returned earlier).
            if let Some(departing) = logical_departing.as_deref() {
                let ring = self
                    .world
                    .workspace
                    .mapping
                    .get(&output.0)
                    .cloned()
                    .unwrap_or_default();
                self.world
                    .workspace
                    .history
                    .record_logical_change(&output.0, departing, workspace, &ring);
                self.world
                    .workspace
                    .views
                    .insert(output.0.clone(), workspace.to_owned());
            }
        }
        // A same-home selection without a detached destination, or a
        // changed selection whose detached destinations are all
        // exact-current, needs no binding or effect. Host-owned redundant
        // Desktop selects land here even though they retain their staged
        // native flight: they must never invent focus or a selection.
        // A logical return whose predecessor was minted in this same
        // batch (never published by an earlier reply, no attempt
        // evidence) and whose fresh echo already names the target is
        // the same exact return: the retained flight above settles
        // ordinarily with no post, and no binding is frozen. A
        // cross-report published predecessor, an issued-and-masked or
        // landed-elsewhere predecessor, or ambiguously evidenced
        // predecessor evidence keeps the binding freeze below so the
        // latest command settles under its own operation.
        let redundant_exact_return = changed
            && !detached_any
            && !predecessor_published
            && self.known_echo(output).as_deref() == Some(workspace)
            && !self.live_view_ambiguously_evidenced(output);
        if (!changed && !detached_any) || admitted.is_empty() || redundant_exact_return {
            if changed {
                // An exact logical return that needs no post still
                // displaces the departing selection: prune its retained
                // authorization and unissued focus instead of leaving
                // stale focus work owed to the departing workspace.
                self.prune_selection_for_outputs(&affected);
                if intent != ViewIntent::Ordinary && !detached_any {
                    let target = DomainKey {
                        output: output.clone(),
                        workspace: crate::directional::WorkspaceId(workspace.to_owned()),
                    };
                    if self.positively_readable_empty_target(&target, held_scopes) {
                        self.note_empty_selection_focus_decision(
                            &target,
                            Some(command_seq),
                            self.world.state_revision + 1,
                        );
                    }
                }
            }
            if let Some(parent) = retired {
                // An exact detached target superseded a live flight without
                // minting one of its own: latest intent wins on this output.
                self.retire_superseded_view(output, &parent, false);
            }
            if plan.is_exact(output)
                && let Some(destination) = plan.detached_for(output)
            {
                return CommandApplied::RedundantDetached(destination.clone());
            }
            if !changed && !detached_any && intent != ViewIntent::Ordinary {
                // Selecting (click, numbered, relative, previous, or
                // trailing) the workspace another display already shows
                // makes that display active instead of returning the
                // redundant no-effect keyboard selection keeps. The
                // route itself no-ops when this display is already the
                // active one, so same-display selection stays quiet.
                return self.workspace_click_route(
                    command_seq,
                    output,
                    workspace,
                    held_scopes,
                    by_id,
                    intent,
                );
            }
            return CommandApplied::NoEffect;
        }
        let mut view_plan: BTreeMap<OutputId, crate::world_selection::PendingViewTarget> =
            BTreeMap::new();
        // Capability-off leaves view_plan empty for world_selection's legacy all-output proofs.
        if detached_capable {
            for out in &admitted {
                view_plan.insert(
                    out.clone(),
                    crate::world_selection::PendingViewTarget {
                        home: DomainKey {
                            output: out.clone(),
                            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
                        },
                        detached_destination: plan.detached_for(out).cloned(),
                        preimage: plan
                            .targets
                            .get(out)
                            .and_then(|target| target.preimage.clone()),
                    },
                );
            }
        }
        // Latest intent wins on the affected outputs even without focus.
        self.prune_selection_for_outputs(&affected);
        let target_key = DomainKey {
            output: if affected.contains(output) {
                output.clone()
            } else {
                admitted[0].clone()
            },
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        };
        // Any detached destination forces the whole binding focusless: no
        // FocusRequest is minted, so there is no arrival bracket, no
        // direct/awaitShown effect, and no focus or visibility setter on the
        // detached scene.
        let resolved = if detached_any {
            None
        } else {
            self.remembered_view_focus(&target_key, held_scopes, by_id, true)
        };
        // Exact coherent return with no focus change mints no focus: when
        // the staged native current already names the target workspace
        // and the resolved window is already the foreground window, the
        // return needs its (focusless) binding but no FocusRequest and no
        // focus effect. A return whose predecessor was issued and masked,
        // or landed elsewhere, keeps the ordinary focus grant below.
        let focus_suppressed = resolved.as_ref().is_some_and(|window| {
            self.known_echo(&target_key.output).as_deref() == Some(workspace)
                && self.world.staged.observation.focused_global == window.0
        });
        let resolved_none = resolved.is_none();
        let Some(window) = resolved.filter(|_| !focus_suppressed) else {
            if intent != ViewIntent::Ordinary && resolved_none {
                // Selecting (click, numbered, relative, previous, or
                // trailing) an empty (or no-eligible-window) workspace
                // on a display makes that display the active one with
                // nothing focused, changed switch or not: the latch
                // governs fresh placement and implicit shortcuts once
                // the host leaves nothing focused there. A resolved
                // but suppressed window is already the genuine focus
                // there, so the latch needs no help from here.
                self.world.focus.fresh_focus.last_output = Some(output.clone());
                self.scratch.click_output_latched = true;
                if intent != ViewIntent::Ordinary
                    && !detached_any
                    && self.positively_readable_empty_target(&target_key, held_scopes)
                {
                    // Selection (keyboard or click) of a plain empty
                    // workspace is a batch-local focus decision with no window.
                    self.note_empty_selection_focus_decision(
                        &target_key,
                        Some(command_seq),
                        self.world.state_revision + 1,
                    );
                }
            }
            let rev = self.world.state_revision + 1;
            let selected: Vec<DomainKey> = affected
                .iter()
                .map(|out| DomainKey {
                    output: out.clone(),
                    workspace: crate::directional::WorkspaceId(workspace.to_owned()),
                })
                .collect();
            self.scratch.pending_selection = Some(crate::world_selection::PendingSelection {
                command_seq: Some(command_seq),
                parent_op: format!("op-{command_seq}"),
                focus: None,
                focus_home: target_key,
                selected,
                departing,
                affected_outputs: affected,
                rev,
                obs: self.world.staged.observation.observation_seq,
                follow_mover: false,
                scoped_pick: false,
                view_plan,
            });
            return CommandApplied::NoEffect;
        };
        // Native-free suppression-capable route: an actual resolved focus
        // effect carries the arrival grant with shows and hides authorized
        // under its issuing revision. Host-owned native route: the same
        // awaitShown carrier with native desktop obligations (native
        // selector readback plus native-home arrival) and no per-window
        // targets. Ordinary direct focus, admission, and every
        // out-of-scope route keep the legacy effect below.
        //
        // A resolved focus that fails route eligibility still freezes a
        // focusless binding with no required focus target: visibility
        // completes through the common path and focus reports unproven,
        // while the legacy direct effect below stays untouched.
        let eligible = self.selection_route_eligible(&window, &target_key, held_scopes)
            || self.host_selection_route_eligible(&window, &target_key, held_scopes);
        let rev = self.world.state_revision + 1;
        let selected: Vec<DomainKey> = affected
            .iter()
            .map(|out| DomainKey {
                output: out.clone(),
                workspace: crate::directional::WorkspaceId(workspace.to_owned()),
            })
            .collect();
        let pending = crate::world_selection::PendingSelection {
            command_seq: Some(command_seq),
            parent_op: format!("op-{command_seq}"),
            focus: eligible.then(|| window.clone()),
            focus_home: target_key,
            selected,
            departing,
            affected_outputs: affected,
            rev,
            obs: self.world.staged.observation.observation_seq,
            follow_mover: false,
            scoped_pick: false,
            view_plan,
        };
        self.scratch.pending_selection = Some(pending);
        if !eligible {
            // Best-effort memory (same contract as the direct focus lane).
            let _ = self.record_command_focus(&window, held_scopes);
            return CommandApplied::Effect(OneShotEffect::explicit_focus(
                command_seq,
                window,
                self.world.state_revision + 1,
            ));
        }
        // Best-effort memory (same contract as the direct focus lane).
        let _ = self.record_command_focus(&window, held_scopes);
        let mut effect = OneShotEffect::explicit_focus(command_seq, window, rev);
        effect.await_shown = true;
        CommandApplied::Effect(effect)
    }

    /// Atomic per-output view plan from the pre-command observations. The
    /// destination is exactly the canonical remembered focus candidate
    /// ([`Self::remembered_view_focus`]) when that candidate is a grounded
    /// detached fullscreen lifetime homed on this output for the selected
    /// workspace. A remembered Desktop member, or no remembered candidate,
    /// never diverts to another detached member: only an already-exact fresh
    /// current on a uniquely grounded member records the redundant no-op.
    /// Born, staged-fallback, cross-output, and arbitrary candidates never
    /// enter the plan, and a later report can never add or retarget it.
    fn selection_view_plan(&self, affected: &[OutputId], workspace: &str) -> SelectionViewPlan {
        let mut plan = SelectionViewPlan::default();
        if !self.connection.detached_fullscreen_view()
            || !self.connection.host_owned_workspace_domains()
        {
            return plan;
        }
        for output in affected {
            let home = DomainKey {
                output: output.clone(),
                workspace: crate::directional::WorkspaceId(workspace.to_owned()),
            };
            let current = self.physical_current_ref(output);
            let current_detached = match current.as_ref() {
                Some(crate::world_report::ViewRef::Detached(surface)) => Some(surface),
                _ => None,
            };
            // The detached destination may only come from the exact
            // remembered member for this home: the canonical last-active
            // identity, never the tiled MRU fallback and never fact order.
            // A remembered Desktop member, an absent memory, or an
            // ineligible member leaves the plan without a destination.
            // Whole-scope holds are not a gate here: fullscreen detached
            // members are not staged tiled domains, and a scope sweep hold
            // (e.g. an unrelated Desktop sibling read gap) must not erase a
            // valid detached return. `detached_plan_member` validates the
            // lifetime's own liveness, hold/exclusion, fullscreen, output,
            // surface, and exact retained home.
            let remembered = self.world.remembered_selection_member(&home).cloned();
            let remembered_detached = remembered
                .as_ref()
                .and_then(|window| self.detached_plan_member(window, output, &home));
            let (destination, exact) = match (remembered, remembered_detached) {
                (Some(window), Some(surface)) => (
                    Some(crate::world_report::DetachedDestination {
                        surface: surface.clone(),
                        member: window,
                    }),
                    current_detached == Some(&surface),
                ),
                _ => {
                    // No remembered detached member (Desktop remembered,
                    // absent, or ineligible): never divert. A fresh current
                    // that already reads a uniquely grounded member for the
                    // same home is the redundant no-op.
                    match current_detached
                        .and_then(|surface| self.unique_detached_member_on(surface, output, &home))
                    {
                        Some((window, surface)) => (
                            Some(crate::world_report::DetachedDestination {
                                surface,
                                member: window,
                            }),
                            true,
                        ),
                        None => (None, false),
                    }
                }
            };
            plan.targets.insert(
                output.clone(),
                PlannedViewTarget {
                    destination,
                    preimage: current,
                    exact,
                },
            );
        }
        plan
    }

    /// Detached plan arming for one remembered candidate: a grounded live
    /// fullscreen lifetime on this output with an exact previous retained
    /// same-output logical home. A Desktop remembered member, born-fullscreen
    /// lifetime, or member homed elsewhere yields `None`, so it cannot divert
    /// the plan to another fullscreen member.
    fn detached_plan_member(
        &self,
        window: &WindowId,
        output: &OutputId,
        home: &DomainKey,
    ) -> Option<crate::world_report::DetachedRef> {
        if self.world.staged.observation.closed.contains(window) {
            return None;
        }
        if self
            .world
            .staged
            .derived
            .get(window)
            .is_some_and(|derived| derived.hold || derived.excluded)
        {
            return None;
        }
        let fact = self.world.staged.facts.get(window)?;
        if fact.output.as_ref() != Some(output)
            || fact.fullscreen != Some(true)
            || fact.minimized == Some(true)
            || fact.host_hidden == Some(true)
        {
            return None;
        }
        let detached = fact.detached_surface.as_ref()?;
        if detached.output != *output {
            return None;
        }
        if self.core_homing(window).as_ref() != Some(home) {
            return None;
        }
        Some(detached.clone())
    }

    /// The sole grounded member on one detached surface for the redundant
    /// exact-current no-op. Several candidates are ambiguous and never
    /// guessed.
    fn unique_detached_member_on(
        &self,
        surface: &crate::world_report::DetachedRef,
        output: &OutputId,
        home: &DomainKey,
    ) -> Option<(WindowId, crate::world_report::DetachedRef)> {
        let mut found: Option<(WindowId, crate::world_report::DetachedRef)> = None;
        for (window, fact) in &self.world.staged.facts {
            if fact.detached_surface.as_ref() != Some(surface) {
                continue;
            }
            let Some(detached) = self.detached_plan_member(window, output, home) else {
                continue;
            };
            if found.is_some() {
                return None;
            }
            found = Some((window.clone(), detached));
        }
        found
    }

    /// Remembered R-WS-09 focus candidate for one view target: the
    /// canonical last-active identity first (tile/float/sticky, most
    /// recent wins), then the tiled MRU fallback over the target domain's
    /// view-return candidates (remembered leaf, else MRU recency, else
    /// layout order), then the domain's minimized slots in MRU order
    /// (a suppression-hidden workspace holds every leaf solely in its
    /// slots). Canonical misses fall through when absent,
    /// ineligible (unstaged, held, unexplained fit-excluded, homed
    /// away, or not showable by this reply), or pruned. Tiled fallback
    /// keeps the existing ineligibility
    /// (sticky, floating, unexplained fit-excluded, unstaged).
    /// `switches_view` names whether this reply itself switches the
    /// target view (main selection and swap routes) as opposed to an
    /// unchanged-view click: only a switching reply can show a
    /// suppression-restored member through the combined-switch lane,
    /// and the level lane shows one only when its home is (becoming)
    /// the current view. Live members ride their Engine row and are
    /// already shown. `None`
    /// preserves every valid no-focus state and every gate (including
    /// held scopes) without inventing a fallback.
    pub(crate) fn remembered_view_focus(
        &self,
        target: &DomainKey,
        held_scopes: &BTreeSet<DomainKey>,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        switches_view: bool,
    ) -> Option<WindowId> {
        if held_scopes.contains(target) {
            return None;
        }
        if self.world.floating_scopes.contains(target) {
            return None;
        }
        let staged = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.key == *target)?;
        if !staged.readable {
            return None;
        }
        // One carrier rule for both lanes below. Live members ride their
        // Engine row in `by_id`. A restored member whose only hiding is
        // our own suppression (level-triggered hide while its view was
        // away) stages in the minimized lane outside `by_id`; the same
        // reply re-shows it, so it translates to the identical carrier
        // fields from fact/derived truth. Genuinely minimized or
        // foreign-hidden members (suppression not ours) never qualify.
        struct Carrier {
            fit_excluded: bool,
            floating: bool,
            fullscreen: bool,
            maximized: bool,
            sticky: bool,
            restored: bool,
        }
        let carrier = |window: &WindowId| -> Option<Carrier> {
            // D9: no route names a window core knows is minimised,
            // live rows included (a minimised fact wins over staging).
            if self
                .world
                .staged
                .facts
                .get(window)
                .is_some_and(|fact| fact.minimized == Some(true))
            {
                return None;
            }
            if let Some(row) = by_id.get(window) {
                // A row whose fact is our own suppression-hidden is
                // not live-shown: this reply's lanes must re-show it,
                // so it rides the restored rule (showability gates
                // the grant) exactly like the non-`by_id` carrier.
                let restored = self.world.staged.facts.get(window).is_some_and(|fact| {
                    fact.visibility.visible == Some(false)
                        && fact.visibility.suppression_owned == Some(true)
                });
                return Some(Carrier {
                    fit_excluded: row.fit_excluded,
                    floating: row.floating,
                    fullscreen: row.fullscreen,
                    maximized: row.maximized,
                    sticky: row.sticky,
                    restored,
                });
            }
            let fact = self.world.staged.facts.get(window)?;
            if fact.visibility.suppression_owned != Some(true)
                || fact.minimized == Some(true)
                || self.is_held_window(window)
                || self.is_excluded_window(window)
            {
                return None;
            }
            let derived = self.derived_for(window);
            if derived.excluded || derived.own_excluded || derived.hold {
                return None;
            }
            Some(Carrier {
                fit_excluded: derived.fit_excluded,
                floating: derived.floating,
                fullscreen: derived.overlay_fullscreen,
                maximized: derived.overlay_maximized,
                sticky: derived.sticky,
                restored: true,
            })
        };
        // Effective current home for the committed-home rule below: a
        // home an earlier command this run committed first, else
        // this report's staged homing (native moves already landed
        // there; retained membership still holds last report's home
        // until finish-time reconcile), else retained membership.
        let committed_elsewhere = |window: &WindowId, sticky: bool| {
            let effective = self
                .world
                .staged
                .batch_committed_homes
                .get(window)
                .or_else(|| self.world.staged.homing.get(window))
                .or_else(|| {
                    self.world
                        .workspace
                        .members
                        .get(window)
                        .map(|member| &member.home)
                });
            effective.is_some_and(|home| {
                if sticky {
                    home.output != target.output
                } else {
                    home != target
                }
            })
        };
        if let Some(window) = self.world.focus.last_active_window.get(target).cloned() {
            // Canonical memory carries tile/float/sticky without
            // preference: only an unexplained fit-excluded carrier
            // (game/overlay without a floating, fullscreen, or
            // maximized origin) is ineligible here.
            let eligible = carrier(&window).is_some_and(|row| {
                if row.fit_excluded && !row.floating && !row.fullscreen && !row.maximized {
                    return false;
                }
                let Some(homing) = self.world.staged.homing.get(&window) else {
                    return false;
                };
                if held_scopes.contains(homing) {
                    return false;
                }
                let homed = if row.sticky {
                    homing.output == target.output
                } else {
                    homing == target
                };
                homed
                    && !committed_elsewhere(&window, row.sticky)
                    && (!row.restored
                        || self.remembered_focus_showable(
                            &window,
                            homing,
                            held_scopes,
                            switches_view,
                        ))
            });
            if eligible {
                return Some(window);
            }
        }
        if !self.world.layout.contains_domain(target) {
            return None;
        }
        for leaf in self.world.layout.view_return_candidates(target) {
            let Some(window) = self.world.layout.window_for_leaf(target, &leaf) else {
                continue;
            };
            let Some(row) = carrier(&window) else {
                continue;
            };
            // Suppression-restored members ride only at their staged
            // home; live carriers already resolve through the
            // target-domain leaf above.
            if !by_id.contains_key(&window) && self.world.staged.homing.get(&window) != Some(target)
            {
                continue;
            }
            // No automatic permission for unexplained fit-excluded rows
            // (game/overlay without a floating, fullscreen, or maximized
            // origin), mirroring the send path. Overlays stay focusable;
            // sticky never rides a view return. Floating rows never
            // resolve through a linked leaf, but belt-and-suspenders
            // keeps the view return on tiled members.
            if row.sticky || row.floating {
                continue;
            }
            if row.fit_excluded && !row.fullscreen && !row.maximized {
                continue;
            }
            if row.restored
                && !self.remembered_focus_showable(&window, target, held_scopes, switches_view)
            {
                continue;
            }
            // Same committed-home rule as the slot lane: a window no
            // longer homed at the target (sent out earlier this run,
            // or natively moved out this report) is not this domain's
            // to name, whatever its stale leaf.
            if committed_elsewhere(&window, row.sticky) {
                continue;
            }
            return Some(window);
        }
        // Suppression-hidden fallback (item 12b): while the workspace
        // was hidden by us, the sweep moved every tiled leaf into the
        // domain's minimized slots, so the linked-leaf walk above
        // finds nothing. Walk the slots MRU-first; a genuinely
        // user-minimised window (known-minimised fact, or no carrier)
        // never qualifies, and restored members must be showable by
        // this reply exactly as in the canonical lane.
        for window in self.world.layout.view_return_slot_candidates(target) {
            if by_id.contains_key(&window) {
                continue;
            }
            if self
                .world
                .staged
                .facts
                .get(&window)
                .is_some_and(|fact| fact.minimized == Some(true))
            {
                continue;
            }
            let Some(row) = carrier(&window) else {
                continue;
            };
            if self.world.staged.homing.get(&window) != Some(target) {
                continue;
            }
            if committed_elsewhere(&window, row.sticky) {
                continue;
            }
            if row.sticky || row.floating {
                continue;
            }
            if row.fit_excluded && !row.fullscreen && !row.maximized {
                continue;
            }
            if !self.remembered_focus_showable(&window, target, held_scopes, switches_view) {
                continue;
            }
            return Some(window);
        }
        None
    }

    /// Scoped selection ring for one output: the retained logical ring.
    /// Shared mode returns the unified order (first live screen's ring).
    pub(crate) fn selection_ring(
        &self,
        ctx: &crate::world_engine::RawRouting<'_>,
        output: &OutputId,
    ) -> Vec<String> {
        if self.connection.workspace_mode_setting() == crate::workspace_scope::WorkspaceMode::Shared
        {
            let mut live: Vec<String> = ctx
                .screens
                .iter()
                .map(|screen| screen.output.0.clone())
                .collect();
            live.sort();
            if let Some(first) = live.first() {
                return self
                    .world
                    .workspace
                    .mapping
                    .get(first)
                    .cloned()
                    .unwrap_or_default();
            }
        }
        self.world
            .workspace
            .mapping
            .get(&output.0)
            .cloned()
            .unwrap_or_default()
    }

    /// Selection ring plus visibility: the ring for numbered/relative
    /// resolution.
    pub(crate) fn resolve_selection_ring(
        &self,
        ctx: &crate::world_engine::RawRouting<'_>,
        output: &OutputId,
    ) -> Option<Vec<String>> {
        let ring = self.selection_ring(ctx, output);
        if ring.is_empty() { None } else { Some(ring) }
    }

    /// Resolve the switch output for numbered/relative/previous/trailing
    /// selections. An explicit output names a genuinely semantic target
    /// and passes through (the retain path below validates it); `None`
    /// resolves in core from the cursor-first switch target over the
    /// report cursor and retained focused facts, then the primary/first
    /// fallback. Under host-owned primary-only the mutable selector exists
    /// on exactly one authority output: an implicit resolution on any other
    /// live output redirects there before ring, history, or trailing
    /// resolution. With no valid authority nothing resolves, so callers
    /// refuse instead of falling through to a first-screen primary. `None`
    /// only when every source is unknown or authority fails closed; view
    /// authorization is checked separately after resolution.
    pub(crate) fn resolve_selection_output(
        &self,
        ctx: &crate::world_engine::RawRouting<'_>,
        explicit: Option<&OutputId>,
    ) -> Option<OutputId> {
        if let Some(output) = explicit {
            return Some(output.clone());
        }
        // With no window focused, the retained focused-output latch (a
        // clicked empty display, or the last genuine focus) names the
        // active display before the primary fallback; genuine focused
        // output still wins, and cursor-first settings still prefer
        // the cursor where present.
        let focused = self.focused_output(ctx).or_else(|| {
            self.world
                .focus
                .fresh_focus
                .last_output
                .clone()
                .filter(|latched| ctx.screens.iter().any(|screen| &screen.output == latched))
        });
        let resolved = crate::cursor_targeting::resolve_switch_output(
            self.connection.switch_target_setting(),
            self.active_output_for(ctx).as_ref(),
            focused.as_ref(),
            &self.primary_first_outputs(ctx),
        );
        if self.connection.primary_only_native_selector() {
            // The capability has exactly one selector authority: an implicit
            // resolution on any other live output maps to it without a
            // second authority scan. No authority fails closed.
            let authority = Self::primary_only_authority_in(&self.world.staged);
            return match resolved {
                Some(output) if Some(&output) != authority => authority.cloned(),
                other => other,
            };
        }
        resolved
    }

    /// Send ring for a window homed on `output`: the same ring as
    /// selection, resolved once before transfer.
    pub(crate) fn send_ring(
        &self,
        ctx: &crate::world_engine::RawRouting<'_>,
        output: &OutputId,
    ) -> Vec<String> {
        self.selection_ring(ctx, output)
    }

    /// Resolve the migration/control action output from the neutral
    /// report facts: the adapter-grounded foreground output, the cursor
    /// output, the adapter-cached output, then known-registry order. Every
    /// leg filters to the ordered known registry (which retains mapped
    /// stale outputs); a stale mapped leg selects and refuses downstream.
    /// The sole policy owner for migration/control source selection;
    /// explicit command outputs bypass it unchanged.
    pub(crate) fn resolve_action_output(
        &self,
        ctx: &crate::world_engine::RawRouting<'_>,
    ) -> Option<OutputId> {
        crate::cursor_targeting::resolve_action_output(
            ctx.action_foreground,
            self.fresh_cursor_output(ctx).as_ref(),
            ctx.action_cached,
            ctx.action_outputs,
        )
    }

    /// Resolve an omitted send source from the pre-observation retained
    /// home, else the migration/control action context. `None` only when
    /// both are unknown: callers refuse without inventing focus. Call with
    /// pre-sweep engine state only (see `run_accepted_v4`): the retained home
    /// must predate staging, settle, and reconcile for the comparison
    /// against the staged mover to preserve the retired adapter contract
    /// exactly.
    pub(crate) fn resolve_home_then_action(
        &self,
        ctx: &crate::world_engine::RawRouting<'_>,
        window: &WindowId,
    ) -> Option<OutputId> {
        if let Some(home) = self
            .world
            .workspace
            .members
            .get(window)
            .map(|state| state.home.output.clone())
        {
            return Some(home);
        }
        self.resolve_action_output(ctx)
    }
}
