//! Window send commands (D2/D3): the shared send path for direct,
//! relative, and numbered sends, including floating-workspace boundary
//! transfers and the stable command high-watermark.
//!
//! Split from [`crate::world_commands`]: this module only extends the
//! [`crate::world_engine::WorldEngine`] `impl`.

use crate::world_transaction::WorldTransaction;
use std::collections::{BTreeMap, BTreeSet};

use crate::contract::{REVISION_EXHAUSTED_KIND, REVISION_EXHAUSTED_MESSAGE};
use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::seed::EngineWindow;
use crate::session::{DomainKey, OutputDomain, RefusalKind};
use crate::workspace_scope::{TrailingSelection, resolve_numbered, resolve_trailing};
use crate::world_commands::CommandApplied;
use crate::world_engine::{
    KIND_CREATION_EXHAUSTED, KIND_IN_FLIGHT, KIND_SCOPE_HELD, KIND_SEND_REFUSED, KIND_SEND_TARGET,
    KIND_SEND_WINDOW, KIND_VIEW_OUTPUT, MSG_CREATION_EXHAUSTED, MSG_IN_FLIGHT, MSG_SCOPE_HELD,
    MSG_SEND_REFUSED, MSG_SEND_TARGET, MSG_SEND_WINDOW, MSG_VIEW_OUTPUT, RetainedTransfer,
    StagedDomain, WorldEngine,
};
use crate::world_layout::{LayoutFailure, PairOperationContext, PairOperationFailure};
use crate::world_report::{OneShotEffect, TransferKind, TransferTarget};

const OBSERVATION_MESSAGE: &str = "observation does not cover the known window set";

impl WorldTransaction<'_> {
    /// Record one consumed command sequence on the monotonic high-watermark.
    /// Never evicts: any sequence at or below the mark stays consumed.
    pub(crate) fn note_command(&mut self, command_seq: u64) {
        self.world.command_highwater = Some(
            self.world
                .command_highwater
                .map_or(command_seq, |mark| mark.max(command_seq)),
        );
    }

    /// Best-effort command-time recording of one accepted explicit-focus
    /// target into the canonical per-workspace slot, before native writes.
    /// Tiled targets also advance Session leaf/MRU via
    /// [`crate::session::Session::remember_focus`]; float/sticky targets
    /// record only the canonical slot through the narrow owning-Session
    /// gate plus World effective-domain validation. Fail-closed skips
    /// (held home/effective, unlinked/unknown target, unreadable
    /// effective, pending/drag/divergence or binding residue) record
    /// nothing and report false. Tiling-off (floating-scope) members
    /// record only the close-focus recency order and also report false,
    /// so the canonical slot and focus cursor keep their tiled-era
    /// values. Effects and rejections unchanged.
    #[must_use]
    pub(crate) fn record_command_focus(
        &mut self,
        window: &WindowId,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> bool {
        if self.record_canonical(window, held_scopes, true) {
            // Actual in-batch command focus provenance for
            // [`WorldEngine::effective_operation_focus`]: only a recorded
            // command focus marks, never observation or publish backfill.
            // Gated on an active batch baseline, so no write-only mark is
            // ever retained outside the batch loop; read only while that
            // baseline is active and cleared with it.
            if !self.world.focus.batch_base_focus.is_empty() {
                self.world.focus.batch_command_focus.insert(window.clone());
            }
            true
        } else {
            // Never let a stale prior cursor survive when a command focus
            // failed to record canonically, while preserving an already
            // matching target (e.g. a repeated Focus(N) while N is held).
            if self.world.focus.logical_focus_cursor.as_ref() != Some(window) {
                self.world.focus.logical_focus_cursor = None;
            }
            false
        }
    }

    /// Shared accepted focus publication recorder: the retained
    /// winner owns the execution-time cursor. When a pending request is
    /// live, record only its frozen target (best-effort, slot only, never
    /// the Session leaf); loser carriers pass through untouched for the
    /// selection freeze below but never overwrite the cursor. With no
    /// pending request there is no execution subject to record: effects
    /// alone never invent one. Direct command-time
    /// [`WorldEngine::record_command_focus`] stays for same-report memory
    /// before publication.
    pub(crate) fn record_published_focus(&mut self, held_scopes: &BTreeSet<DomainKey>) {
        if let Some(pending) = self.world.focus.pending_focus.clone()
            && let Some(target) = pending.window_id().cloned()
        {
            let _ = self.record_canonical(&target, held_scopes, false);
        }
    }

    /// Test-visible projection of the canonical slot.
    #[cfg(test)]
    pub(crate) fn canonical_memory(&self, domain: &DomainKey) -> Option<WindowId> {
        self.world.focus.last_active_window.get(domain).cloned()
    }

    /// Demote-append `window` to the newest end of the one cross-kind
    /// focus recency order. Called only on a successful canonical
    /// recording, so the order tracks the same accepted/observed focus
    /// events as the per-workspace slot without widening its gates.
    pub(crate) fn record_focus_recency(&mut self, window: &WindowId) {
        let recency = &mut self.world.focus.focus_recency;
        recency.retain(|candidate| candidate != window);
        recency.push(window.clone());
    }

    /// Canonical home resolution shared by [`Self::record_canonical`]
    /// and [`Self::canonical_recordable`]: `(home, is_linked, sticky)`.
    /// Safety/own-process exclusions never take canonical focus memory:
    /// no membership, no slot, no control.
    fn canonical_home(
        &self,
        window: &WindowId,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Option<(DomainKey, bool, bool)> {
        if self.world.staged.excluded.contains(window) {
            return None;
        }
        let layout_home = self.world.layout.domain_keys().into_iter().find(|key| {
            !held_scopes.contains(key)
                && (self.world.layout.is_tiled_window(key, window)
                    || self.world.layout.is_exception(key, window))
        });
        // A tiling-off workspace has no layout domain, so its members
        // have no layout home; their staged/retained homing is the only
        // candidate, and the floating-scope recording below decides.
        let home = layout_home.or_else(|| {
            self.world
                .staged
                .homing
                .get(window)
                .cloned()
                .or_else(|| self.core_homing(window))
                .filter(|key| self.world.floating_scopes.contains(key))
        })?;
        let is_linked = self.world.layout.is_tiled_window(&home, window);
        // Derived sticky (composed/native intent included) governs, not
        // the raw fact alone, so a composed-sticky window on a tiling-off
        // workspace records like a native-sticky one.
        let sticky = self.derived_for(window).sticky
            || self
                .world
                .staged
                .facts
                .get(window)
                .is_some_and(|fact| fact.sticky == Some(true));
        Some((home, is_linked, sticky))
    }

    fn canonical_effective(&self, home: &DomainKey, sticky: bool) -> DomainKey {
        if sticky {
            let view = self.effective_view(&home.output);
            crate::world_directional::effective_domain(home, true, view.as_deref())
        } else {
            home.clone()
        }
    }

    /// The staged gates `record_canonical` applies after its
    /// advance-tiled and floating-scope branches, shared so a caller
    /// that must not record yet (hover) asks the same questions instead
    /// of repeating them inline.
    fn canonical_gates_pass(
        &self,
        window: &WindowId,
        held_scopes: &BTreeSet<DomainKey>,
        home: &DomainKey,
        sticky: bool,
    ) -> bool {
        let effective = self.canonical_effective(home, sticky);
        if effective.output != home.output {
            return false;
        }
        if !sticky && effective != *home {
            return false;
        }
        if held_scopes.contains(&effective) || held_scopes.contains(home) {
            return false;
        }
        if self.world.floating_scopes.contains(&effective) {
            return false;
        }
        let readable = self
            .world
            .staged
            .domains
            .iter()
            .find(|domain| domain.key == effective)
            .is_some_and(|domain| domain.readable);
        if !readable {
            return false;
        }
        if !self.world.layout.validates_memory_target(home, window) {
            return false;
        }
        true
    }

    /// Whether `record_canonical(window, held_scopes, false)` would
    /// return true, without recording anything. The floating-scope
    /// recency-only branch records recency yet returns false (no slot,
    /// no cursor), so it is not recordable here.
    pub(crate) fn canonical_recordable(
        &self,
        window: &WindowId,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> bool {
        if window.0.is_empty() {
            return false;
        }
        let Some((home, is_linked, sticky)) = self.canonical_home(window, held_scopes) else {
            return false;
        };
        if !is_linked && !sticky && self.world.floating_scopes.contains(&home) {
            return false;
        }
        self.canonical_gates_pass(window, held_scopes, &home, sticky)
    }

    /// Shared canonical write for command and observation paths. When
    /// `advance_tiled` is set, tiled links also advance the Session leaf
    /// (existing contract); float/sticky never touch Session topology.
    /// Non-sticky tiled command choices use the Session gate first with no
    /// staged veto (post-commit restage may lag). Single slot per
    /// effective domain: most recent wins regardless of kind. Cross-output
    /// effective never records; non-sticky requires effective == home.
    pub(crate) fn record_canonical(
        &mut self,
        window: &WindowId,
        held_scopes: &BTreeSet<DomainKey>,
        advance_tiled: bool,
    ) -> bool {
        if window.0.is_empty() {
            return false;
        }
        let Some((home, is_linked, sticky)) = self.canonical_home(window, held_scopes) else {
            return false;
        };
        // Floating-scope (tiling-off) members record only the
        // close-focus recency order: no layout domain exists to validate
        // or advance, so the readable-domain gate is the only staged
        // veto, and reporting false keeps the canonical slot and the
        // focus cursor at their tiled-era values (the caller's failure
        // path clears the cursor exactly as before this branch existed).
        // Linked windows keep the tiled contract below.
        if !is_linked && !sticky && self.world.floating_scopes.contains(&home) {
            if held_scopes.contains(&home) {
                return false;
            }
            let readable = self
                .world
                .staged
                .domains
                .iter()
                .find(|domain| domain.key == home)
                .is_some_and(|domain| domain.readable);
            if !readable {
                return false;
            }
            self.record_focus_recency(window);
            return false;
        }
        // Tiled command contract first (pre-canonical behavior): the owned
        // layout gate alone decides. Staged effective/readability state
        // may lag a just-committed move (post-swap moved domain), so no
        // staged gate may veto a layout-accepted tiled choice here.
        if advance_tiled && is_linked && !sticky {
            let recorded = self.world.layout.remember_focus(&home, window);
            if !recorded {
                return false;
            }
            self.world
                .focus
                .last_active_window
                .insert(home, window.clone());
            self.record_focus_recency(window);
            self.world.focus.logical_focus_cursor = Some(window.clone());
            return true;
        }
        if !self.canonical_gates_pass(window, held_scopes, &home, sticky) {
            return false;
        }
        let effective = self.canonical_effective(&home, sticky);
        if is_linked {
            if advance_tiled {
                if !self.world.layout.remember_focus(&home, window) {
                    return false;
                }
            } else if !sticky {
                let _ = self.world.layout.record_focus_history(&home, window);
            }
            self.world
                .focus
                .last_active_window
                .insert(effective, window.clone());
            self.record_focus_recency(window);
            self.world.focus.logical_focus_cursor = Some(window.clone());
            return true;
        }
        self.world
            .focus
            .last_active_window
            .insert(effective, window.clone());
        self.record_focus_recency(window);
        self.world.focus.logical_focus_cursor = Some(window.clone());
        true
    }
    /// Send subject for the four window-send commands (contract
    /// amendment 2026-12-24): on a non-host-owned host, a modal dialog
    /// whose chain resolves to a root sends that root instead; every
    /// other window sends itself. A broken chain (cycle, or a held,
    /// excluded, or unmanaged owner) resolves to no movable root:
    /// `None`, and the send is refused so neither window moves.
    /// Host-owned hosts never swap.
    pub(crate) fn send_subject(&self, window: &WindowId) -> Option<WindowId> {
        if self.connection.host_owned_workspace_domains() {
            return Some(window.clone());
        }
        match self.transient_root(window) {
            crate::world_members::TransientRoot::Root(root) => Some(root),
            crate::world_members::TransientRoot::NotTransient => Some(window.clone()),
            crate::world_members::TransientRoot::Broken => None,
        }
    }

    /// Shared window-send path for [`WorldCommand::Send`],
    /// [`WorldCommand::SendRelative`], [`WorldCommand::SendNumbered`], and
    /// send operations. Consumes one command sequence on success.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_send(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        window: &WindowId,
        target_output: &OutputId,
        target_workspace: &str,
        follow: bool,
        focus_target: Option<&WindowId>,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let operation_id = format!("op-{command_seq}");
        let result = self.execute_send(
            issue,
            &operation_id,
            window,
            target_output,
            target_workspace,
            follow,
            by_id,
            held_scopes,
        );
        self.settle_send(command_seq, operation_id, result, focus_target, held_scopes)
    }

    /// Cross-output window-send path for direction-only sends
    /// ([`WorldCommand::SendDirectional`]): the target is the strict
    /// topology neighbor's current view, always a different output. Uses
    /// `SendToOutput`/`MoveToOutput` (cross-output only) instead of the
    /// same-output `SendToWorkspace` path above.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_output_send(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        window: &WindowId,
        target_output: &OutputId,
        target_workspace: &str,
        follow: bool,
        focus_target: Option<&WindowId>,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let operation_id = format!("op-{command_seq}");
        let result = self.execute_output_send(
            issue,
            &operation_id,
            window,
            target_output,
            target_workspace,
            follow,
            by_id,
            held_scopes,
        );
        self.settle_send(command_seq, operation_id, result, focus_target, held_scopes)
    }

    /// Settle one executed send: retain the transfer under its stable
    /// operation identity (consuming the command sequence), then emit the
    /// one-shot focus outcome. Follow focuses the commanded window
    /// (`focus_target`, which differs from the mover only when a modal
    /// dialog's send swapped the transfer subject to its root: focus
    /// stays on the dialog, never naming it when it is known
    /// minimised); stay focuses the
    /// source MRU survivor (`None` when the source is left empty, so no
    /// effect rather than a guessed fallback). Follow additionally binds
    /// the common frozen selection binding for the destination (same
    /// frozen binding as an ordinary explicit selection, keyed by the
    /// dispatching command sequence, so `Window` membership settles
    /// independently and no `{op}-follow` child exists): the binding owns
    /// destination visibility and focus through the existing selection
    /// completion, and the follow focus effect waits until the
    /// destination is shown (`await_shown`). Stay never moves any view
    /// and binds nothing.
    pub(crate) fn settle_send(
        &mut self,
        command_seq: u64,
        operation_id: String,
        result: Result<(RetainedTransfer, Option<WindowId>), (&'static str, &'static str)>,
        focus_target: Option<&WindowId>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        match result {
            Ok((mut retained, focus)) => {
                // Original command correlation for the v4 transfer lane:
                // the send executed under this sequence, and continuation
                // publications keep it even when the current report
                // carries a different sequence.
                retained.command_seq = Some(command_seq);
                debug_assert_eq!(retained.target.operation_id, operation_id);
                // Single-owner membership commits with the transfer: the
                // mover homes at the target while settlement proves
                // arrival (shielded, never flapping back).
                if let TransferKind::Window(window) = &retained.target.kind {
                    let target = DomainKey {
                        output: retained.target.target_output.clone(),
                        workspace: crate::directional::WorkspaceId(
                            retained.target.target_workspace.clone(),
                        ),
                    };
                    self.commit_send_member(window, &target);
                }
                let mover = match &retained.target.kind {
                    TransferKind::Window(window) => Some(window.clone()),
                    _ => None,
                };
                // User 2026-12-25: an accepted send without follow that
                // moves a window cancels any pending focus still
                // targeting it, and the logical cursor stops naming
                // it. The moved set is the mover plus every staged
                // window whose transient root is the mover: modal
                // homing moves the whole chain with its root, and a
                // modal swap already rewrote the commanded window to
                // that root, so the transient-root loop below collects
                // the commanded dialog and every intermediate on the
                // chain exactly as homing does. Cancel here, at
                // command acceptance in this Ok branch: the Err
                // branch cancels nothing and the batch loop restores
                // the pre-command image on refusal, so no cancelled
                // focus can survive behind a refused send. Waiting
                // until the transfer is proved would leave the stale
                // request publishing (and able to freeze into roster
                // plans) until then. Same-batch focus effects not yet
                // drained are dropped by the run tail from the scratch
                // record.
                if !retained.target.follow
                    && let Some(mover) = &mover
                {
                    let mut cancelled: BTreeSet<WindowId> = BTreeSet::from([mover.clone()]);
                    // Dialogs homed with the mover move only where
                    // core homes them (non-host-owned, as in modal
                    // homing); on a host-owned host they keep their
                    // own homes and their pending focus survives.
                    if !self.connection.host_owned_workspace_domains() {
                        let staged: Vec<WindowId> =
                            self.world.staged.facts.keys().cloned().collect();
                        for window in staged {
                            if let crate::world_members::TransientRoot::Root(root) =
                                self.transient_root(&window)
                                && root == *mover
                            {
                                cancelled.insert(window);
                            }
                        }
                    }
                    // Decide from the subject execution really used,
                    // captured before the pending state below clears:
                    // with the cursor slot empty, execution may have
                    // acted on the observed fallback subject instead.
                    let acted_subject = self.execution_subject();
                    if self
                        .world
                        .focus
                        .pending_focus
                        .as_ref()
                        .is_some_and(|pending| {
                            pending
                                .window_id()
                                .is_some_and(|target| cancelled.contains(target))
                        })
                    {
                        self.world.focus.pending_focus = None;
                    }
                    if self
                        .world
                        .focus
                        .pending_warp
                        .as_ref()
                        .is_some_and(|warp| cancelled.contains(&warp.target))
                    {
                        self.world.focus.pending_warp = None;
                    }
                    if acted_subject
                        .as_ref()
                        .is_some_and(|subject| cancelled.contains(subject))
                    {
                        // A replacement focus this send picked on the
                        // source workspace takes over the cursor for
                        // later same-batch commands. With none, the
                        // cursor is invalidated for the rest of the
                        // batch: the staged foreground still names the
                        // departed window, so execution must refuse
                        // focus-unknown rather than fall back to it.
                        match &focus {
                            Some(survivor) if !cancelled.contains(survivor) => {
                                self.world.focus.logical_focus_cursor = Some(survivor.clone());
                            }
                            _ => {
                                self.world.focus.logical_focus_cursor = None;
                                self.world.staged.batch_cursor_invalidated = true;
                            }
                        }
                    } else if self.world.focus.logical_focus_cursor.is_none()
                        && let Some(survivor) = &focus
                        && !cancelled.contains(survivor)
                    {
                        // The batch already issued a focus, so there is
                        // no acted subject to compare against the
                        // cancelled set and the cursor slot is empty.
                        // A stay-send that still picked a survivor focus
                        // (only when the mover was the domain-focused
                        // window) promotes that survivor: the focus
                        // effect below supersedes any admission focus,
                        // and later same-batch implicit commands must
                        // act on it rather than refuse focus-unknown.
                        // A background send picks no survivor focus and
                        // never moves the cursor here.
                        self.world.focus.logical_focus_cursor = Some(survivor.clone());
                    }
                    // A retained selection whose frozen focus names a
                    // cancelled window settles focusless: its request
                    // will never be published or answered, so waiting
                    // for its feedback would strand the binding. A
                    // same-report pending selection likewise freezes
                    // its committed view switch focusless.
                    for binding in self.world.settlement.retained_selection.values_mut() {
                        if binding
                            .effect
                            .as_ref()
                            .is_some_and(|effect| cancelled.contains(&effect.target))
                        {
                            binding.effect = None;
                        }
                    }
                    if let Some(pending) = self.scratch.pending_selection.as_mut()
                        && pending
                            .focus
                            .as_ref()
                            .is_some_and(|target| cancelled.contains(target))
                    {
                        pending.focus = None;
                    }
                    self.world
                        .focus
                        .batch_command_focus
                        .retain(|window| !cancelled.contains(window));
                    self.scratch.send_cancelled_focus.extend(cancelled);
                }
                // Follow focus names the commanded window (see above):
                // a distinct commanded dialog is fenced off when known
                // minimised, so no focus request on any route names it;
                // the mover-as-target case keeps its legacy outcome
                // verbatim. Pending-focus validation retires any later
                // slot naming a minimised window as a backstop.
                let commanded_focus = if retained.target.follow {
                    focus_target.cloned().filter(|target| {
                        mover.as_ref() == Some(target)
                            || !self
                                .world
                                .staged
                                .facts
                                .get(target)
                                .is_some_and(|fact| fact.minimized == Some(true))
                    })
                } else {
                    None
                };
                let focus_fenced = retained.target.follow
                    && focus_target.is_some_and(|target| mover.as_ref() != Some(target))
                    && commanded_focus.is_none();
                // Follow always retains logical view semantics (like an
                // ordinary selection, which moves views before focus
                // eligibility): the core view moves immediately under
                // logical authority without minting any view flight, and
                // latest intent prunes per affected output. Binding plus
                // awaitShown is the only eligible-gated part; floating
                // boundary transfers and ineligible movers keep the legacy
                // direct focus with no binding but still move the view.
                // Membership still settles only on observed homing via the
                // ordinary window path.
                if retained.target.follow
                    && let TransferKind::Window(window) = retained.target.kind.clone()
                {
                    let target_key = DomainKey {
                        output: retained.target.target_output.clone(),
                        workspace: crate::directional::WorkspaceId(
                            retained.target.target_workspace.clone(),
                        ),
                    };
                    let source_key = DomainKey {
                        output: retained.source_output.clone(),
                        workspace: crate::directional::WorkspaceId(
                            retained.source_workspace.clone(),
                        ),
                    };
                    let affected: Vec<OutputId> = if self.connection.workspace_mode_setting()
                        == crate::workspace_scope::WorkspaceMode::Shared
                    {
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
                        vec![retained.target.target_output.clone()]
                    };
                    let departing: Vec<DomainKey> = affected
                        .iter()
                        .filter_map(|out| {
                            self.effective_view(out)
                                .filter(|view| view != &retained.target.target_workspace)
                                .map(|view| DomainKey {
                                    output: out.clone(),
                                    workspace: crate::directional::WorkspaceId(view),
                                })
                        })
                        .collect();
                    let current = self.effective_view(&retained.target.target_output);
                    let changed =
                        current.as_deref() != Some(retained.target.target_workspace.as_str());
                    // Departing logical view, captured before the follow
                    // move below: the toggle rotation after the move reads
                    // this, never the post-move views.
                    let logical_departing =
                        self.logical_command_view(&retained.target.target_output);
                    self.supersede_views_on(&affected);
                    self.register_view_follow(&retained);
                    if self.connection.workspace_mode_setting()
                        == crate::workspace_scope::WorkspaceMode::Shared
                    {
                        let canonical = self
                            .world
                            .workspace
                            .mapping
                            .get(&retained.target.target_output.0)
                            .cloned()
                            .unwrap_or_default();
                        for out in &affected {
                            self.world
                                .workspace
                                .mapping
                                .insert(out.0.clone(), canonical.clone());
                            self.world
                                .workspace
                                .views
                                .insert(out.0.clone(), retained.target.target_workspace.clone());
                        }
                        self.world
                            .workspace
                            .history
                            .observe_shared(&canonical, &retained.target.target_workspace);
                    } else if changed {
                        self.world.workspace.views.insert(
                            retained.target.target_output.0.clone(),
                            retained.target.target_workspace.clone(),
                        );
                    }
                    // Logical toggle rotation at execution, exactly once,
                    // mirroring retain_view_planned: follow moves the
                    // retained logical view under logical authority, so
                    // the departing logical id becomes the toggle previous
                    // now. The tiler-owned follow confirmation above still
                    // observes history where it did (shared lane); this
                    // adds no second logical rotation and no observed
                    // recording of its own.
                    if logical_departing.as_deref()
                        != Some(retained.target.target_workspace.as_str())
                        && let Some(departing) = logical_departing.as_deref()
                    {
                        if self.connection.workspace_mode_setting()
                            == crate::workspace_scope::WorkspaceMode::Shared
                        {
                            let canonical = self
                                .world
                                .workspace
                                .mapping
                                .get(&retained.target.target_output.0)
                                .cloned()
                                .unwrap_or_default();
                            self.world.workspace.history.record_shared_logical_change(
                                departing,
                                &retained.target.target_workspace,
                                &canonical,
                            );
                        } else {
                            let ring = self
                                .world
                                .workspace
                                .mapping
                                .get(&retained.target.target_output.0)
                                .cloned()
                                .unwrap_or_default();
                            self.world.workspace.history.record_logical_change(
                                &retained.target.target_output.0,
                                departing,
                                &retained.target.target_workspace,
                                &ring,
                            );
                            self.world.workspace.views.insert(
                                retained.target.target_output.0.clone(),
                                retained.target.target_workspace.clone(),
                            );
                        }
                    }
                    self.prune_selection_for_outputs(&affected);
                    // A follow transfer supersedes each affected output's
                    // detached guard: the cursor moved with the window and
                    // the follow view is an exact return, never a detached
                    // plan.
                    self.replace_detached_cursor_guards(&affected, false);
                    let floating = self.world.floating_scopes.contains(&source_key)
                        || self.world.floating_scopes.contains(&target_key);
                    let focus_window = commanded_focus.clone().unwrap_or_else(|| window.clone());
                    let eligible = !floating
                        && !focus_fenced
                        && (self.selection_route_eligible(&focus_window, &target_key, held_scopes)
                            || self.host_selection_route_eligible(
                                &focus_window,
                                &target_key,
                                held_scopes,
                            ));
                    if eligible {
                        let selected: Vec<DomainKey> = affected
                            .iter()
                            .map(|out| DomainKey {
                                output: out.clone(),
                                workspace: crate::directional::WorkspaceId(
                                    retained.target.target_workspace.clone(),
                                ),
                            })
                            .collect();
                        let rev = self.world.state_revision + 1;
                        self.scratch.pending_selection =
                            Some(crate::world_selection::PendingSelection {
                                command_seq: Some(command_seq),
                                parent_op: format!("op-{command_seq}"),
                                focus: Some(focus_window.clone()),
                                focus_home: target_key,
                                selected,
                                departing,
                                affected_outputs: affected,
                                rev,
                                obs: self.world.staged.observation.observation_seq,
                                follow_mover: true,
                                scoped_pick: false,
                                view_plan: BTreeMap::new(),
                            });
                        self.note_command(command_seq);
                        self.world.settlement.retained.push(retained);
                        let mut effect =
                            OneShotEffect::explicit_focus(command_seq, focus_window, rev);
                        effect.await_shown = true;
                        return CommandApplied::Effect(effect);
                    }
                }
                self.note_command(command_seq);
                let focus = if focus_fenced {
                    None
                } else {
                    commanded_focus.or(focus)
                };
                self.world.settlement.retained.push(retained);
                match focus {
                    Some(target) => CommandApplied::Effect(OneShotEffect::explicit_focus(
                        command_seq,
                        target,
                        self.world.state_revision + 1,
                    )),
                    None => CommandApplied::NoEffect,
                }
            }
            Err((kind, message)) => CommandApplied::Rejected { kind, message },
        }
    }

    /// Ordinary tiled sends commit pair convergence; D16 ordinary/combo float sends
    /// commit the slotless deferred path with membership only (no frame);
    /// sends touching a floating workspace (either endpoint, including
    /// both) retain a membership-only transfer with no two-domain Engine
    /// plan while the tiled side reconciles through the sweep. Sticky and
    /// unexplained fit-excluded windows (game/overlay without a
    /// floating/fullscreen/maximized origin) have no automatic permission
    /// and the engine/world refusal is propagated. Success builds (but does
    /// not retain) one window transfer.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn execute_send(
        &mut self,
        _issue: &crate::world_engine::EventIssue,
        operation_id: &str,
        window: &WindowId,
        target_output: &OutputId,
        target_workspace: &str,
        follow: bool,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Result<(RetainedTransfer, Option<WindowId>), (&'static str, &'static str)> {
        self.execute_send_impl(
            operation_id,
            window,
            target_output,
            target_workspace,
            follow,
            false,
            by_id,
            held_scopes,
        )
    }

    /// Cross-output tiled send for direction-only intents: identical to
    /// [`WorldEngine::execute_send`] except the layout operation uses
    /// cross-output scope (`allow_cross_output=true`). Same-output targets
    /// refuse as `CrossDomainMismatch` so the two ops stay distinct.
    /// Floating workspaces retain membership-only exactly like the
    /// same-output path.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn execute_output_send(
        &mut self,
        _issue: &crate::world_engine::EventIssue,
        operation_id: &str,
        window: &WindowId,
        target_output: &OutputId,
        target_workspace: &str,
        follow: bool,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Result<(RetainedTransfer, Option<WindowId>), (&'static str, &'static str)> {
        self.execute_send_impl(
            operation_id,
            window,
            target_output,
            target_workspace,
            follow,
            true,
            by_id,
            held_scopes,
        )
    }

    /// Whether this capture explicitly designates a valid, non-held
    /// primary other than `output`: designated in the staged
    /// observation, present as a valid staged screen, and not held.
    /// An ambiguous designation (missing, unknown, or held across
    /// live screens) fails closed.
    fn explicit_valid_primary(&self, output: &OutputId) -> bool {
        let staged = &self.world.staged;
        let Some(primary) = staged.observation.primary_output.as_ref() else {
            return false;
        };
        *primary != *output
            && staged
                .screens
                .iter()
                .any(|screen| screen.output == *primary)
            && !staged
                .held_screens
                .iter()
                .any(|held| held.output == *primary)
    }

    /// Exact primary-ring target for the one approved implicit numbered
    /// follow redirect (D5.2(d)/(e)): the mover is staged on a proved
    /// static secondary (fresh singleton/empty readback with a
    /// designated valid primary elsewhere), the frozen implicit source
    /// still names that staged home, and `index` (1..=9) resolves on the
    /// primary's existing ring. Any missing proof returns `None`, so the
    /// caller keeps the ordinary same-output lane, which refuses on the
    /// singleton secondary ring.
    pub(crate) fn implicit_primary_numbered_follow_target(
        &self,
        window: &WindowId,
        frozen_source: &OutputId,
        index: u8,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
    ) -> Option<(OutputId, String)> {
        if !(1..=9).contains(&index) {
            return None;
        }
        let source_row = by_id.get(window)?;
        if source_row.output != *frozen_source
            || !self.static_follow_view_shown(&source_row.output, &source_row.workspace.0)
        {
            return None;
        }
        let primary = self.world.staged.observation.primary_output.as_ref()?;
        if self.primary_only_static_output(&primary.0) {
            return None;
        }
        let ring = self.send_ring(
            &crate::world_engine::RawRouting::from_staged(&self.world.staged),
            primary,
        );
        let target = resolve_numbered(&ring, index)?;
        if !self
            .world
            .workspace
            .mapping
            .get(&primary.0)
            .is_some_and(|rows| rows.contains(&target))
        {
            return None;
        }
        Some((primary.clone(), target))
    }

    /// An explicitly proved static secondary always shows its sole retained
    /// workspace. Prove that identity from a fresh empty-unbound or
    /// singleton-bound native readback, not by inventing a current native
    /// workspace. A role change or conflicting evidence invalidates the
    /// proof; membership, visibility and focus retain their own gates.
    pub(crate) fn static_follow_view_shown(&self, output: &OutputId, workspace: &str) -> bool {
        let staged = &self.world.staged;
        let workspace_model = &self.world.workspace;
        if self.connection.workspace_mode_setting() == crate::workspace_scope::WorkspaceMode::Shared
            || !self.connection.primary_only_native_selector()
            || !self.explicit_valid_primary(output)
            || !self.native_list_complete(&output.0)
            || staged
                .held_screens
                .iter()
                .any(|held| &held.output == output)
            || workspace_model.views.get(&output.0).map(String::as_str) != Some(workspace)
            || staged
                .echoes
                .get(&output.0)
                .is_some_and(|echo| echo != workspace)
            || !workspace_model
                .mapping
                .get(&output.0)
                .is_some_and(|ring| matches!(ring.as_slice(), [only] if only == workspace))
        {
            return false;
        }
        let mut rows = staged
            .observation
            .native
            .iter()
            .filter(|row| row.output == *output);
        let (Some(row), None) = (rows.next(), rows.next()) else {
            return false;
        };
        // A positively read non-desktop surface isn't an unreported view.
        if row.detached_current.is_some() || row.current_known != row.current_native.is_some() {
            return false;
        }
        let binding =
            self.world
                .settlement
                .native_map
                .iter()
                .find_map(|((out, native), logical)| {
                    (out == &output.0 && logical == workspace).then_some(native)
                });
        match row.native_order.as_slice() {
            [] => row.current_native.is_none() && row.occupancy.is_empty() && binding.is_none(),
            [native] => {
                binding == Some(native)
                    && row
                        .current_native
                        .as_ref()
                        .is_none_or(|current| current == native)
                    && row
                        .occupancy
                        .iter()
                        .all(|occupancy| &occupancy.native == native)
            }
            _ => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_send_impl(
        &mut self,
        operation_id: &str,
        window: &WindowId,
        target_output: &OutputId,
        target_workspace: &str,
        follow: bool,
        allow_cross_output: bool,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Result<(RetainedTransfer, Option<WindowId>), (&'static str, &'static str)> {
        if follow && self.primary_only_static_output(&target_output.0) {
            // Follow may keep its normal focus path only when showing the
            // destination would be redundant. A former primary can still
            // have several rows, or a retained view newer than its echo.
            // A matching echo proves the destination is shown; a
            // conflicting echo refuses outright. At dispatch a missing
            // echo substitutes only on the proved static-secondary shape
            // (D5.2(g)): the exact empty-unbound row, or the exact bound
            // singleton readback naming no conflicting current.
            let retained_view = self.world.workspace.views.get(&target_output.0);
            let native_view = self.world.staged.echoes.get(&target_output.0);
            let shown = retained_view.map(String::as_str) == Some(target_workspace)
                && match native_view.map(String::as_str) {
                    Some(echo) => echo == target_workspace,
                    None => {
                        // Adoption may bind the arriving mover, but cannot
                        // turn a new pair into pre-existing dispatch evidence.
                        !self.scratch.static_bindings_changed.contains(target_output)
                            && self.static_follow_view_shown(target_output, target_workspace)
                    }
                };

            if !shown {
                return Err((KIND_VIEW_OUTPUT, MSG_VIEW_OUTPUT));
            }
        }
        if self
            .world
            .settlement
            .retained
            .iter()
            .any(|r| match &r.target.kind {
                TransferKind::Window(w) => w == window,
                TransferKind::View | TransferKind::Migration => false,
            })
        {
            return Err((KIND_IN_FLIGHT, MSG_IN_FLIGHT));
        }
        let source_row = by_id.get(window);
        // A minimized/iconic member has no Engine carrier: it lives only in
        // the domain's minimized slot and the membership map. Its retained
        // home is exact, so same-output workspace sends settle as a
        // membership-only transfer (no frame plan, no staged frame focus).
        let minimized_home = if source_row.is_none() {
            self.world
                .workspace
                .members
                .get(window)
                .filter(|member| member.minimized)
                .map(|member| member.home.clone())
        } else {
            None
        };
        if source_row.is_none() && minimized_home.is_none() {
            // Observed-but-excluded windows refuse (no automatic
            // permission) instead of reading unknown: the adapter reported
            // them and the core tracks them; membership is what is withheld.
            // Own-process facts drop before staging, so the excluded set
            // (not the fact map) carries both exclusion kinds.
            if self.world.staged.excluded.contains(window) {
                return Err((KIND_SEND_REFUSED, MSG_SEND_REFUSED));
            }
            return Err((KIND_SEND_WINDOW, MSG_SEND_WINDOW));
        }
        // No automatic permission for sticky windows and unexplained
        // fit-excluded rows (game/overlay without a floating, fullscreen,
        // or maximized origin): only tiled members, D16-eligible floats,
        // and approved combos pass, and the layout operation decides
        // their admission (deferred slotless carry). A minimized member
        // carries no live classification, so this lane cannot apply.
        if let Some(source_row) = source_row
            && (source_row.sticky
                || (source_row.fit_excluded
                    && !source_row.floating
                    && !source_row.fullscreen
                    && !source_row.maximized))
        {
            return Err((KIND_SEND_REFUSED, MSG_SEND_REFUSED));
        }
        let source_key = match source_row {
            Some(row) => DomainKey {
                output: row.output.clone(),
                workspace: row.workspace.clone(),
            },
            None => minimized_home
                .clone()
                .expect("minimized home precedes the refusal path"),
        };
        let target_key = DomainKey {
            output: target_output.clone(),
            workspace: crate::directional::WorkspaceId(target_workspace.to_owned()),
        };
        if target_key == source_key {
            return Err(if allow_cross_output {
                (KIND_SEND_TARGET, MSG_SEND_TARGET)
            } else {
                (
                    RefusalKind::Unchanged.as_str(),
                    RefusalKind::Unchanged.message(),
                )
            });
        }
        // Outstanding whole-workspace migrations own their destination
        // cell until arrival: a window send onto the same cell would
        // double-book the workspace before the moved unit lands.
        if self.world.settlement.retained.iter().any(|r| {
            matches!(&r.target.kind, TransferKind::Migration)
                && r.target.target_output == *target_output
                && r.target.target_workspace == target_workspace
        }) {
            return Err((KIND_SEND_TARGET, MSG_SEND_TARGET));
        }
        // Logical homing prerequisites: the target workspace lives in its
        // ring and neither key is held.
        if !self
            .world
            .workspace
            .mapping
            .get(&target_output.0)
            .is_some_and(|ring| ring.iter().any(|id| id == target_workspace))
        {
            return Err((KIND_SEND_TARGET, MSG_SEND_TARGET));
        }
        if held_scopes.contains(&source_key) || held_scopes.contains(&target_key) {
            return Err((KIND_SCOPE_HELD, MSG_SCOPE_HELD));
        }
        // Floating-workspace sends (either endpoint floating, including
        // both) transfer project membership with no two-domain layout
        // plan. A minimized/iconic mover uses the same membership-only
        // shape: it carries no frame, so its retained home and the
        // adapter's membership proof are the whole settlement. Shielding
        // presents a live mover at the target so the tiled side reconciles
        // through its sweep; floating-side frames stay untouched (explicit
        // untouched rows, never geometry).
        let source_floating = self.world.floating_scopes.contains(&source_key);
        let target_floating = self.world.floating_scopes.contains(&target_key);
        let iconic_mover = minimized_home.is_some();
        if iconic_mover || source_floating || target_floating {
            if iconic_mover && allow_cross_output {
                // Cross-output membership-only sends have no proved native
                // move lane yet; refuse instead of inventing one.
                return Err((KIND_SEND_REFUSED, MSG_SEND_REFUSED));
            }
            if iconic_mover && self.world.staged.observation.focused_global != window.0 {
                return Err((
                    RefusalKind::FocusMismatch.as_str(),
                    "the moved window is not the focused window",
                ));
            }
            // Both scopes must be staged (target readable: the adapter
            // can only verify membership it can see).
            if !self
                .world
                .staged
                .domains
                .iter()
                .any(|d| d.readable && d.key == target_key)
            {
                return Err((KIND_SEND_TARGET, MSG_SEND_TARGET));
            }
            if !self
                .world
                .staged
                .domains
                .iter()
                .any(|d| d.key == source_key)
            {
                return Err((KIND_SEND_WINDOW, MSG_SEND_WINDOW));
            }
            return Ok((
                RetainedTransfer {
                    target: TransferTarget {
                        operation_id: operation_id.to_owned(),
                        kind: TransferKind::Window(window.clone()),
                        target_output: target_output.clone(),
                        target_workspace: target_workspace.to_owned(),
                        follow,
                        held: false,
                    },
                    policy: false,
                    // No command correlation here: `settle_send`
                    // stamps the originating sequence for the command
                    // path, and the direct gesture path stays None.
                    command_seq: None,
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
                    swap: None,
                },
                // Membership-only floating boundary: follow names the mover.
                // Stay keeps the native boundary focus (no layout MRU to
                // name), so no invented fallback is emitted.
                follow.then(|| window.clone()),
            ));
        }
        let Some(source_domain) = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.key == source_key)
        else {
            return Err((KIND_SEND_WINDOW, MSG_SEND_WINDOW));
        };
        let Some(target_domain) = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.readable && d.key == target_key)
        else {
            return Err((KIND_SEND_TARGET, MSG_SEND_TARGET));
        };
        let source_output_domain = OutputDomain {
            id: source_key.output.clone(),
            workspace: source_key.workspace.clone(),
            bounds: source_domain.bounds,
            gap: source_domain.gap,
            adjacent: BTreeMap::new(),
        };
        let target_output_domain = OutputDomain {
            id: target_key.output.clone(),
            workspace: target_key.workspace.clone(),
            bounds: target_domain.bounds,
            gap: target_domain.gap,
            adjacent: BTreeMap::new(),
        };
        let (Some(inset_source), Some(inset_target)) = (
            crate::world_engine::inset_world_domain(&source_output_domain, source_domain.outer_gap),
            crate::world_engine::inset_world_domain(&target_output_domain, target_domain.outer_gap),
        ) else {
            return Err((KIND_SCOPE_HELD, MSG_SCOPE_HELD));
        };
        let observed_focus = self.effective_operation_focus(&source_key, &source_domain.focused);
        if observed_focus.0.is_empty() {
            return Err(("absent-focus", "no focused window is observed"));
        }
        // Modal-dialog focus exception (contract amendment
        // 2026-12-24): sending a modal dialog swaps the subject to
        // its root at dispatch, so the focused dialog is the only
        // focus mismatch allowed here - and only when its chain
        // resolves to exactly the window being sent. The pair
        // operation then sees the root as its observed focus.
        let observed_focus = if !self.connection.host_owned_workspace_domains()
            && observed_focus != *window
            && matches!(
                self.transient_root(&observed_focus),
                crate::world_members::TransientRoot::Root(root) if root == *window
            ) {
            window.clone()
        } else {
            observed_focus
        };
        if window != &observed_focus {
            return Err((
                RefusalKind::FocusMismatch.as_str(),
                "the moved window is not the focused window",
            ));
        }
        let source_outer_gap = source_domain.outer_gap;
        let mut combined = self.shielded_windows(&source_key, &source_domain.windows);
        combined.extend(self.shielded_windows(&target_key, &target_domain.windows));
        let ctx = PairOperationContext {
            source_domain: &inset_source,
            target_domain: &inset_target,
            source_outer_gap,
            target_outer_gap: None,
            observed_focus: &observed_focus,
            observed: &combined,
            closed: &[],
        };
        match self
            .world
            .layout
            .run_pair_send(&ctx, window, follow, allow_cross_output)
        {
            Ok(outcome) => {
                let focus = if follow {
                    Some(window.clone())
                } else {
                    outcome.stay_focus_window
                };
                Ok((
                    RetainedTransfer {
                        target: TransferTarget {
                            operation_id: operation_id.to_owned(),
                            kind: TransferKind::Window(window.clone()),
                            target_output: target_output.clone(),
                            target_workspace: target_workspace.to_owned(),
                            follow,
                            held: false,
                        },
                        policy: false,
                        // No command correlation here: `settle_send`
                        // stamps the originating sequence for the command
                        // path, and the direct gesture path stays None.
                        command_seq: None,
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
                        swap: None,
                    },
                    focus,
                ))
            }
            Err(err) => Err(map_pair_send_failure(err)),
        }
    }

    /// Prove that the mover is the only ordinary member of its local source
    /// and the adjacent spare is empty. Uncertainty leaves the regular send
    /// path (and its existing safety fences) in charge.
    fn sole_member_with_empty_spare(
        &self,
        window: &WindowId,
        source: &DomainKey,
        spare: &str,
    ) -> bool {
        let stage = &self.world.staged;
        let output = &source.output;
        let mover = self.derived_for(window);
        if !stage.observation.inventory_complete
            || self.screen_complete(output) != Some(true)
            || stage.homing.get(window) != Some(source)
            || mover.sticky
            || mover.hold
        {
            return false;
        }
        let native = if self.connection.host_owned_workspace_domains() {
            let Some(row) = stage
                .observation
                .native
                .iter()
                .find(|row| row.output == *output)
            else {
                return false;
            };
            let binding = |id: &str| self.native_binding_for(&output.0, id);
            let known = |native: &str, occupied: bool| {
                row.native_order.iter().any(|id| id == native)
                    && row.occupancy.iter().any(|occupancy| {
                        occupancy.native == native
                            && occupancy.count.is_some_and(|count| !occupied || count > 0)
                    })
            };
            let Some(from) = binding(&source.workspace.0).filter(|native| known(native, true))
            else {
                return false;
            };
            // An unbound logical spare has no native occupancy yet. If
            // it is bound, unreadable occupancy cannot prove this guard.
            let to = binding(spare);
            if to.as_deref().is_some_and(|native| !known(native, false)) {
                return false;
            }
            Some((row, from, to))
        } else {
            None
        };
        if stage.held_windows.iter().any(|held| {
            held.output.as_ref().is_none_or(|out| out == output)
                || self
                    .core_homing(&held.window)
                    .is_some_and(|home| home.output == *output)
        }) {
            return false;
        }
        for (candidate, fact) in &stage.facts {
            let home = stage.homing.get(candidate);
            if home.is_none_or(|home| home.output != *output)
                && fact.output.as_ref().is_some_and(|out| out != output)
            {
                continue;
            }
            let shape = self.derived_for(candidate);
            if shape.sticky && !shape.hold {
                // Semantic-only sticky facts still count for the trailing
                // selector. Explicit digits must use the same empty-spare rule.
                if fact.sticky != Some(true)
                    && home.is_some_and(|home| home.output == *output && home.workspace.0 == spare)
                {
                    return false;
                }
                continue;
            }
            if shape.hold {
                return false;
            }
            let Some(home) = home else { return false };
            if let Some((row, from, to)) = &native {
                let Some(receipt) = fact.native_workspace.as_deref() else {
                    return false;
                };
                let wrong_cell = if candidate == window {
                    receipt != from
                } else {
                    receipt == from
                        || Some(receipt) == to.as_deref()
                        || !row.native_order.iter().any(|id| id == receipt)
                };
                if fact.output.as_ref() != Some(output) || wrong_cell {
                    return false;
                }
            }
            if home.output == *output
                && (home.workspace.0 == spare || (home == source && candidate != window))
            {
                return false;
            }
        }
        true
    }

    /// Numbered send over the scoped ring for `output`: positional
    /// `1..=9`, or `0` for the trailing path (reuse the live trailing
    /// empty, else mint the trailing workspace immediately). Following
    /// into the adjacent empty spare is a no-op for a proven sole ordinary
    /// member, regardless of selector. Stay never switches views.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_numbered_send(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        command_seq: u64,
        window: &WindowId,
        output: &OutputId,
        index: u8,
        follow: bool,
        focus_target: Option<&WindowId>,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let source_row = by_id.get(window);
        // A minimized/iconic member carries no Engine carrier (it lives only
        // in the domain's minimized slot and the membership map), so the
        // layout lane cannot plan a frame for it. Its retained home is still
        // exact, and a numbered send is a membership-only transfer for that
        // mover. Unknown or excluded lifetimes keep the refusal path below.
        let minimized_home = if source_row.is_none() {
            self.world
                .workspace
                .members
                .get(window)
                .filter(|member| member.minimized)
                .map(|member| member.home.clone())
        } else {
            None
        };
        if source_row.is_none() && minimized_home.is_none() {
            // Observed-but-excluded windows refuse (no automatic
            // permission) instead of reading unknown: the adapter reported
            // them and the core tracks them; membership is what is withheld.
            // Own-process facts drop before staging, so the excluded set
            // (not the fact map) carries both exclusion kinds.
            if self.world.staged.excluded.contains(window) {
                return CommandApplied::Rejected {
                    kind: KIND_SEND_REFUSED,
                    message: MSG_SEND_REFUSED,
                };
            }
            return CommandApplied::Rejected {
                kind: KIND_SEND_WINDOW,
                message: MSG_SEND_WINDOW,
            };
        }
        if self
            .world
            .settlement
            .retained
            .iter()
            .any(|r| match &r.target.kind {
                TransferKind::Window(w) => w == window,
                TransferKind::View | TransferKind::Migration => false,
            })
        {
            return CommandApplied::Rejected {
                kind: KIND_IN_FLIGHT,
                message: MSG_IN_FLIGHT,
            };
        }
        let source_key = match source_row {
            Some(row) => DomainKey {
                output: row.output.clone(),
                workspace: row.workspace.clone(),
            },
            None => minimized_home
                .clone()
                .expect("minimized home precedes the refusal path"),
        };
        // Held scopes refuse; floating workspaces route into the boundary
        // branch of [`WorldEngine::execute_send`] (membership-only when
        // exactly one endpoint floats, held when both do).
        if held_scopes.contains(&source_key) {
            return CommandApplied::Rejected {
                kind: KIND_SCOPE_HELD,
                message: MSG_SCOPE_HELD,
            };
        }
        // Numbered sends are same-output workspace routing: the public
        // output must name the mover's own output. A foreign output would
        // resolve the wrong ring and (on the Create path) mint into the
        // wrong mapping, while the Engine refuses cross-output workspace
        // sends as `CrossDomainMismatch` at the boundary anyway. Refuse up
        // front with those exact semantics and no mutation.
        if source_key.output != *output {
            return CommandApplied::Rejected {
                kind: RefusalKind::CrossDomainMismatch.as_str(),
                message: RefusalKind::CrossDomainMismatch.message(),
            };
        }
        let ring = self.send_ring(
            &crate::world_engine::RawRouting::from_staged(&self.world.staged),
            output,
        );
        if ring.is_empty() {
            return CommandApplied::Rejected {
                kind: KIND_SEND_TARGET,
                message: MSG_SEND_TARGET,
            };
        }
        let target = if index == 0 {
            let occupied = self.ring_occupied(output);
            let selection = resolve_trailing(&ring, &occupied);
            match selection {
                TrailingSelection::Reuse(target) => {
                    // GN4: reuse needs observed backing on this output;
                    // the unbacked bootstrap fallback refuses like the
                    // create shape below, before any flight mutation.
                    if self.native_dynamic_trailing_unbacked(&ring, &occupied, &output.0) {
                        return CommandApplied::Rejected {
                            kind: KIND_SEND_TARGET,
                            message: MSG_SEND_TARGET,
                        };
                    }
                    target
                }
                TrailingSelection::Create => {
                    // A static primary-only secondary keeps one stable
                    // workspace: an occupied-triggered trailing append is
                    // refused through the existing send-target path rather
                    // than converting the static surface into a ring.
                    if self.primary_only_static_output(&output.0) {
                        return CommandApplied::Rejected {
                            kind: KIND_SEND_TARGET,
                            message: MSG_SEND_TARGET,
                        };
                    }
                    // GN4: a native dynamic roster never mints an
                    // unbacked trailing row for a send; refuse at
                    // command scope before any row/flight mutation.
                    if self.connection.native_dynamic_roster() {
                        return CommandApplied::Rejected {
                            kind: KIND_SEND_TARGET,
                            message: MSG_SEND_TARGET,
                        };
                    }
                    // Trailing workspaces exist immediately in the logical
                    // contract: mint, stage an empty readable domain for the
                    // fresh id, then commit the send. Without the staged
                    // domain the fresh target below would refuse as
                    // `send-target` even though the mapping already names
                    // it. Geometry always derives from the destination
                    // screen (identical to the source domain on the guarded
                    // same output); the source domain is only a fallback
                    // and never a different screen.
                    let created =
                        self.create_trailing_workspace(output, self.connection.default_tiled());
                    let Some(target) = created else {
                        return CommandApplied::Rejected {
                            kind: KIND_CREATION_EXHAUSTED,
                            message: MSG_CREATION_EXHAUSTED,
                        };
                    };
                    let target_key = DomainKey {
                        output: output.clone(),
                        workspace: WorkspaceId(target.clone()),
                    };
                    let staged_geometry = self
                        .world
                        .staged
                        .screens
                        .iter()
                        .find(|screen| screen.output == *output)
                        .and_then(|screen| {
                            screen.work_area.and_then(|bounds| {
                                let gap = WorldEngine::scale_once(
                                    self.connection.gap_setting(),
                                    screen.scale,
                                )?;
                                let outer_gap = WorldEngine::scale_once(
                                    self.connection.outer_gap_setting(),
                                    screen.scale,
                                )?;
                                let resize = crate::policy::ScaledResize::from_scale(screen.scale)?;
                                Some((bounds, gap, outer_gap, resize))
                            })
                        })
                        .or_else(|| {
                            (source_key.output == *output)
                                .then(|| {
                                    self.world
                                        .staged
                                        .domains
                                        .iter()
                                        .find(|d| d.key == source_key)
                                        .map(|d| (d.bounds, d.gap, d.outer_gap, d.resize))
                                })
                                .flatten()
                        });
                    let Some((bounds, gap, outer_gap, resize)) = staged_geometry else {
                        return CommandApplied::Rejected {
                            kind: KIND_SEND_TARGET,
                            message: MSG_SEND_TARGET,
                        };
                    };
                    self.world.staged.domains.push(StagedDomain {
                        key: target_key.clone(),
                        bounds,
                        gap,
                        outer_gap,
                        resize,
                        windows: Vec::new(),
                        focused: WindowId(String::new()),
                        minimized: Vec::new(),
                        unreadable: Vec::new(),
                        closed: Vec::new(),
                        readable: true,
                        hold: None,
                    });
                    if self.world.workspace.is_floating(&target_key) {
                        self.world.floating_scopes.insert(target_key);
                    }
                    target
                }
            }
        } else {
            let Some(target) = resolve_numbered(&ring, index) else {
                return CommandApplied::Rejected {
                    kind: KIND_SEND_TARGET,
                    message: MSG_SEND_TARGET,
                };
            };
            target
        };
        if source_row.is_some()
            && follow
            && matches!(
                ring.as_slice(),
                [.., source, spare] if source == &source_key.workspace.0 && spare == &target
            )
            && !held_scopes
                .iter()
                .any(|held| held.output == *output && held.workspace.0 == target)
            && self.sole_member_with_empty_spare(window, &source_key, &target)
        {
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
        }
        let operation_id = format!("op-{command_seq}");
        let result = self.execute_send(
            issue,
            &operation_id,
            window,
            output,
            &target,
            follow,
            by_id,
            held_scopes,
        );
        self.settle_send(command_seq, operation_id, result, focus_target, held_scopes)
    }
}

fn map_pair_send_failure(err: PairOperationFailure) -> (&'static str, &'static str) {
    match err {
        PairOperationFailure::Assembly(failure) => (failure.as_str(), OBSERVATION_MESSAGE),
        PairOperationFailure::Layout(LayoutFailure::Semantics(kind)) => {
            (kind.as_str(), kind.message())
        }
        PairOperationFailure::Layout(LayoutFailure::RevisionLimit { .. }) => {
            (REVISION_EXHAUSTED_KIND, REVISION_EXHAUSTED_MESSAGE)
        }
        PairOperationFailure::SeedFailed => ("seed-failed", OBSERVATION_MESSAGE),
    }
}
