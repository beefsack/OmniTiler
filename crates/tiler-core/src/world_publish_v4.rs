//! Parallel v4 desired-state publication: a genuine v4 reply assembled
//! from staged/retained state through the shared
//! [`PublicationRows`](crate::world_publish::PublicationRows) assembly. Reads no accepted-run identity: the caller supplies the
//! envelope directly, and the issuing revision stamps both the reply and
//! the latest-published presentation revision for later renderer-input
//! validation. The narrow producer style hold applies before any write
//! authority is assembled, as a per-reply projection over a local held
//! set: retained holds and staged state are never mutated.
use crate::world_transaction::WorldTransaction;
use std::collections::BTreeSet;

use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::session::DomainKey;
use crate::world_presentation::PresentationUnderlay;
use crate::world_report::{
    BorderPresentationV4, HoldReason, OneShotEffect, TransferKind, TransferTargetV4,
    WORLD_CONTRACT_VERSION, WorldCommand, WorldPresentationV4, WorldReplyV4,
};

/// Direct v4 publication envelope: the reply identity the legacy path reads
/// from the accepted report, plus the issuing presentation revision that
/// stamps the reply and the latest-published record. No accepted run, no
/// ingress replay, no budget wiring.
pub(crate) struct PublishEnvelopeV4 {
    pub adapter_incarnation: String,
    pub request_id: String,
    pub observation_seq: u64,
    pub command_consumed: bool,
    pub issuing_revision: u64,
}

impl WorldTransaction<'_> {
    /// Assemble a genuine v4 reply from staged/retained state: shared scope
    /// and window rows, planner-owned workspace and output rows, retained
    /// transfer correlation, verbatim staged diagnostics, and retained
    /// latest-wins settlement projections. The producer style hold (if any) merges its output
    /// domains into a local held set only: the caller's retained
    /// `hold_reasons`/staged state are untouched, and the held projection
    /// (output/workspace rows, transfer `held`, suppressed write lanes)
    /// lives on this reply alone. `born_paused` is always false here:
    /// presentation suspension is not a write hold, and v4 carries no
    /// pause lane. Never retains pager presentation (7d) and
    /// never touches candidate adoption (7e).
    pub(crate) fn publish_v4(
        &mut self,
        envelope: PublishEnvelopeV4,
        _command: Option<&WorldCommand>,
        effects: Vec<OneShotEffect>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> WorldReplyV4 {
        let roster_unproved = self.shared_slot_transition_unproved();
        // Narrow producer style hold first, before any authority assembly:
        // the style-held output's domains join a local held set so the
        // established Hold paths suppress every write lane there.
        let style_hold = self.presentation_style_hold_v4();
        let style_output: Option<OutputId> = style_hold.map(|(output, _)| output);
        // Local held expansion for the narrow style hold: staged domains
        // plus every logical home that could authorize a write there. The
        // mapping ring covers fresh logicals with no staged domain, and
        // retained transfer endpoints cover in-flight movers whose homes
        // have not yet converged.
        let mut local_held = held_scopes.clone();
        if let Some(output) = &style_output {
            let staged_keys: Vec<DomainKey> = self
                .world
                .staged
                .domains
                .iter()
                .map(|domain| domain.key.clone())
                .filter(|key| &key.output == output)
                .collect();
            for key in staged_keys {
                local_held.insert(key);
            }
            if let Some(ring) = self.world.workspace.mapping.get(&output.0) {
                for workspace in ring.clone() {
                    local_held.insert(DomainKey {
                        output: output.clone(),
                        workspace: WorkspaceId(workspace),
                    });
                }
            }
            let transfer_keys: Vec<DomainKey> = self
                .world
                .settlement
                .retained
                .iter()
                .flat_map(|retained| {
                    let target = DomainKey {
                        output: retained.target.target_output.clone(),
                        workspace: WorkspaceId(retained.target.target_workspace.clone()),
                    };
                    let source = DomainKey {
                        output: retained.source_output.clone(),
                        workspace: WorkspaceId(retained.source_workspace.clone()),
                    };
                    [target, source]
                })
                .filter(|key| &key.output == output)
                .collect();
            for key in transfer_keys {
                local_held.insert(key);
            }
        }
        // One retained focus request: focus carriers stay INTERNAL through
        // row assembly and cursor-warp projection, never publishing on the
        // v4 wire.
        let rows =
            self.assemble_publication_rows(false, &effects, &local_held, style_output.as_ref());
        let mut workspaces = self.plan_workspaces(&rows.scopes);
        // Output views read the caller's held scopes only: the style hold
        // arrives via `style_output` so a style-only hold yields
        // `Unreadable` while pre-existing holds keep `IncompleteInventory`.
        let mut outputs = self.plan_outputs_inner(style_output.as_ref(), held_scopes);
        if roster_unproved {
            for row in &mut outputs {
                if !self.shared_output_write_held(&row.output) {
                    continue;
                }
                if let Some(view) = self.unproved_shared_view(&row.output) {
                    row.tiling_mode = self.workspace_tiling_mode(&row.output, &view);
                    row.logical_view = Some(view);
                }
                row.hold = row.hold.or(Some(HoldReason::Unreadable));
            }
        }
        // Post-set the Unreadable hold on held-output rows, keeping any
        // existing hold (output rows already carry Unreadable from the
        // core above; workspace rows gain it here).
        if let Some(output) = &style_output {
            for row in &mut workspaces {
                if &row.output == output {
                    row.hold = row.hold.or(Some(HoldReason::Unreadable));
                }
            }
            for row in &mut outputs {
                if &row.output == output {
                    row.hold = row.hold.or(Some(HoldReason::Unreadable));
                }
            }
        }
        let mut windows = rows.windows;
        let roster_plan = self.world.settlement.shared_roster.plan();
        let released_frames = self
            .scratch
            .release_unrelated_roster_frames
            .then(|| self.world.settlement.shared_roster.pending_plan())
            .flatten();
        if roster_unproved {
            for row in &mut windows {
                if !self.shared_output_write_held(&row.output) {
                    continue;
                }
                // Frame control is independent of the slot transition. Preserve
                // the projected tile for the same lifetime only when the plan
                // names this exact destination; the producer must first prove
                // arrival in its resolved native slot.
                let arriving = roster_plan.is_some_and(|plan| {
                    plan.members.iter().any(|step| {
                        step.window == row.lifetime
                            && step.output == row.output
                            && plan.projections.get(&row.output).is_some_and(|ring| {
                                ring.iter()
                                    .zip(&plan.slots)
                                    .any(|(id, slot)| id == &row.workspace && slot == &step.target)
                            })
                    })
                });
                if let Some(home) = self.unproved_shared_home(&row.lifetime) {
                    row.output = home.output;
                    row.workspace = home.workspace.0;
                }
                // Unchanged truth releases unrelated frames, not the frozen
                // mutation/homing bind (docs/decisions/workspaces.md:12).
                // See unrecovered_refusal_suppresses_plan_while_preserving_scoped_guards
                // and recovered_suppressed_transfer_does_not_hold_output_writes_indefinitely.
                if !released_frames.is_some_and(|plan| {
                    !plan.members.iter().any(|step| step.window == row.lifetime)
                }) {
                    if !arriving {
                        row.allocation = None;
                        row.effective_frame = None;
                        row.frame_authority =
                            crate::world_report::ScopeAuthority::Hold(HoldReason::Unreadable);
                    }
                    row.frame_operation = None;
                }
                let hold = crate::world_report::ScopeAuthority::Hold(HoldReason::Unreadable);
                for target in &mut row.state {
                    if target.automatic_clear
                        && target.property == crate::world_report::StateProperty::Maximized
                        && !target.value
                        && target.authority == crate::world_report::ScopeAuthority::Controlled
                    {
                        target.authority = hold;
                    }
                }
                row.membership_authority = hold;
                row.visibility = None;
                row.visibility_authority = hold;
            }
        }
        if self.connection.detached_fullscreen_view() {
            for row in &mut windows {
                if !self
                    .world
                    .staged
                    .facts
                    .get(&row.lifetime)
                    .is_some_and(|fact| fact.detached_surface.is_some())
                {
                    continue;
                }
                use crate::world_report::{ScopeAuthority, StateProperty};
                let fence = |authority: &mut ScopeAuthority| {
                    if !matches!(authority, ScopeAuthority::Hold(_)) {
                        *authority = ScopeAuthority::Hold(HoldReason::Unreadable);
                    }
                };
                row.effective_frame = None;
                row.frame_operation = None;
                fence(&mut row.frame_authority);
                fence(&mut row.membership_authority);
                row.visibility = None;
                fence(&mut row.visibility_authority);
                for target in &mut row.state {
                    // Restore an explicit R14 preimage through its ordinary
                    // gates; never publish an automatic setter here.
                    if target.command_seq.is_none()
                        || target.automatic_clear
                        || target.property == StateProperty::Above
                    {
                        fence(&mut target.authority);
                    }
                }
            }
        }
        self.prune_settled_outcomes();
        self.prune_drag_preview(&local_held);
        let drag_preview = self.world.gesture.drag_preview.clone();
        let gesture_settled = self.world.gesture.terminal;
        let operation_settled = self
            .world
            .settlement
            .operation_settled
            .values()
            .cloned()
            .collect();
        let native_creations = self
            .native_creation_desires()
            .into_iter()
            .filter(|desire| {
                style_output
                    .as_ref()
                    .is_none_or(|output| *output != desire.target_output)
            })
            .collect();
        let intent_desired = self.project_intent_desired();
        let switch_settled = self
            .world
            .settlement
            .switch_settled
            .values()
            .cloned()
            .collect();
        // Retained transfer projection: the explicit originating command
        // correlation rides verbatim (never parsed from operation ids), with
        // `held` set when native authority belongs to the roster plan or
        // when the style-held output is the transfer source or target.
        // Correlation is descriptive and never renews native authority.
        let transfers = self
            .world
            .settlement
            .retained
            .iter()
            .filter_map(|retained| {
                let target = &retained.target;
                let static_output = (target.follow || matches!(target.kind, TransferKind::View))
                    && self.primary_only_static_output(&target.target_output.0);
                if static_output && matches!(target.kind, TransferKind::View) {
                    return None;
                }
                Some(TransferTargetV4 {
                    operation_id: target.operation_id.clone(),
                    kind: target.kind.clone(),
                    target_output: target.target_output.clone(),
                    target_workspace: target.target_workspace.clone(),
                    // Strip native view authority, not the Window transfer
                    // or the core's existing selection/focus obligation.
                    follow: target.follow && !static_output,
                    held: target.held
                        || roster_unproved
                        || style_output.as_ref().is_some_and(|output| {
                            *output == target.target_output || *output == retained.source_output
                        }),
                    command_seq: retained.command_seq,
                    parent: retained.migration_parent_op.clone(),
                    detached_destination: retained.detached_destination.clone(),
                })
            })
            .collect();
        // Retained focus lane: post-convergence eligibility gates run
        // here so every publication carries the current row, and re-emission
        // alone never marks it attempted. The `afterShown` projection
        // copies the frozen selection binding (frozen above at the same
        // selection freeze); parent settlement cannot erase the copy.
        self.validate_pending_focus();
        // A publish-time veto spends the correction unissued: its
        // skipped host fallback still stood focused, so it records
        // here rather than waiting for a later quiet report the user
        // may never send (focus moving first would drop it).
        if self.world.focus.pending_focus.is_none()
            && !self.world.staged.observation.focused_global.is_empty()
        {
            let observed = WindowId(self.world.staged.observation.focused_global.clone());
            if self.world.focus.skipped_close_fallback.as_ref() == Some(&observed) {
                self.world.focus.skipped_close_fallback = None;
                let _ = self.record_canonical(&observed, held_scopes, false);
            }
        }
        self.freeze_focus_after_shown();
        let focus_request = self.pending_focus_request();
        let focus_held = roster_unproved
            && focus_request
                .as_ref()
                .is_some_and(|focus| self.shared_plan_gates_focus(focus));
        self.freeze_shared_roster_focus(focus_request.as_ref().filter(|_| focus_held).cloned());
        // Keep the single canonical retained grant visible. On the shared
        // slot route its identical plan operand gates the native action;
        // a new grant on an affected output waits for the epoch.
        let focus_request = focus_request.filter(|focus| {
            !focus_held
                || self
                    .world
                    .settlement
                    .shared_roster
                    .plan()
                    .and_then(|plan| plan.focus.as_ref())
                    == Some(focus)
        });
        // A focus held by the shared roster suppresses this reply's request
        // without clearing retention: the pending warp may still await
        // spend or a final retry once the epoch clears. The warp mints only
        // from the validated, fresh winning focus above, against the final
        // published rows.
        let warp_request = if focus_held {
            None
        } else {
            self.warp_for_publish(&windows, &local_held, envelope.issuing_revision)
        };
        WorldReplyV4 {
            contract_version: WORLD_CONTRACT_VERSION,
            adapter_incarnation: envelope.adapter_incarnation,
            core_generation: self.connection.core_generation_str.clone(),
            request_id: envelope.request_id,
            based_on_observation_seq: envelope.observation_seq,
            state_revision: envelope.issuing_revision,
            ready: self.is_ready(),
            command_consumed: envelope.command_consumed,
            scopes: rows.scopes,
            workspaces,
            outputs,
            diagnostics: self.world.staged.diagnostics.clone(),
            windows,
            transfers,
            focus_request,
            drag_preview,
            gesture_settled,
            operation_settled,
            native_creations,
            warp_request,
            presentation: WorldPresentationV4 {
                foreground: String::new(),
                rev: 0,
                suspended_output: None,
                border: BorderPresentationV4 {
                    visible: false,
                    reason: None,
                    subject: None,
                    outsets: None,
                    width: None,
                    radius: None,
                    witness: None,
                },
                underlay: PresentationUnderlay::default(),
                pager: Vec::new(),
            },
            intent_desired,
            switch_settled,
        }
    }
}
