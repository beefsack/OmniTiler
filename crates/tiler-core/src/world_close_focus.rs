//! Core-owned retained focus request: one slot for every cause.
//!
//! On a qualifying focus decision (explicit command, automatic admission,
//! focus-follows-cursor hover, or the positive close of the focused
//! lifetime) the core freezes the winning target plus its activation scope
//! once per accepted publication. The frozen request is retained state (not
//! a one-shot effect): every later publication re-emits the identical
//! `(id, target, revision)` until newer eligible intent (native or core),
//! equality, target loss, or cause-specific safety/refusal settles it.
//! Re-emission never marks the request attempted in core.
//! Non-focus commands (including refused ones, in any batch) never cancel
//! the pending request, with one exception (User 2026-12-25): an accepted
//! send without follow that moves the pending target cancels it at
//! acceptance (see `settle_send`); a refused send cancels nothing.

use crate::world_diagnostics::{
    DiagnosticKind, DiagnosticSink, diag_id, emit_trace, reborrow_sink, trace_enabled,
};
use crate::world_transaction::WorldTransaction;

use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::session::DomainKey;
use crate::world_focus::{FocusVerdict, classify_focus_feedback};
use crate::world_focus_state::DetachedCursorGuard;
use crate::world_report::{
    AfterShown, FocusChange, FocusDisposition, FocusFeedback, FocusNoCallReason, FocusRequest,
    FocusRequestCause, FocusTarget, FrameSetter, OneShotEffect, ViewRef, VisibilityReason,
    WorldReportV4,
};
use crate::world_selection::RetainedSelection;

/// One retained focus request: the frozen target of the winning focus
/// decision plus its frozen activation scope. Zero or one row per engine,
/// never a chain, never retried after retirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingFocus {
    pub(crate) id: String,
    pub(crate) target: FocusTarget,
    pub(crate) output: OutputId,
    pub(crate) workspace: String,
    pub(crate) issued_revision: u64,
    pub(crate) cause: FocusRequestCause,
    pub(crate) cmd_seq: Option<u64>,
    pub(crate) after_shown: Option<AfterShown>,
    /// First exact-tuple correlated feedback row, if any.
    pub(crate) feedback: Option<FocusFeedback>,
    /// Exact host fallback recorded at freeze time when it authorized a
    /// positive-close correction (a provable other-display jump, or an
    /// eligible ordinary-float same-display fallback): publish
    /// validation exempts only this exact focused window from the
    /// float/sticky ownership fence, and (only while it still resolves
    /// to another output) from the focused-fullscreen-game pause.
    /// `None` for every other mint.
    pub(crate) recorded_fallback: Option<WindowId>,
    /// Provenance of `recorded_fallback`: true only when the fallback
    /// was recorded through the proven other-output jump at freeze
    /// time. A same-display eligible-float recording leaves this
    /// false forever, even if that window later moves cross-display.
    pub(crate) recorded_fallback_via_other_output: bool,
    pub(crate) stale_minimized_foreground: Option<WindowId>,
    pub(crate) active_destination: Option<DomainKey>,
}

impl PendingFocus {
    /// The window this request activates, or `None` for a clear.
    pub(crate) fn window_id(&self) -> Option<&WindowId> {
        self.target.window_id()
    }

    pub(crate) fn is_clear(&self) -> bool {
        self.target == FocusTarget::Clear
    }

    /// Exact-tuple feedback correlation without allocating the target:
    /// a window row matches only its own id, a clear row only `None`.
    pub(crate) fn feedback_row_matches(&self, row: &FocusFeedback) -> bool {
        row.id == self.id
            && row.revision == self.issued_revision
            && match &self.target {
                FocusTarget::Window(window) => row.target.as_ref() == Some(window),
                FocusTarget::Clear => row.target.is_none(),
            }
    }

    pub(crate) fn focus_target(&self) -> FocusTarget {
        self.target.clone()
    }

    pub(crate) fn as_request(&self) -> FocusRequest {
        FocusRequest {
            id: self.id.clone(),
            target: self.target.clone(),
            issued_revision: self.issued_revision,
            cause: self.cause,
            output: self.output.clone(),
            workspace: self.workspace.clone(),
            cmd_seq: self.cmd_seq,
            after_shown: self.after_shown.clone(),
        }
    }
}

fn emit_pending_focus_trace(
    mut sink: Option<&mut dyn DiagnosticSink>,
    report: &WorldReportV4,
    rev: u64,
    pending: &PendingFocus,
    decision: &str,
    reason: &str,
) {
    let cmd_seq = pending
        .cmd_seq
        .map(|seq| seq.to_string())
        .unwrap_or_else(|| "-".to_owned());
    emit_trace(
        reborrow_sink(&mut sink),
        DiagnosticKind::FocusTrace,
        &format!(
            "omnitiler:core:trace ev=focus-eval gen={} req={} obs={} rev={} id={} target={} issuingRev={} cause={} cmdSeq={} decision={decision} reason={reason}",
            diag_id(&report.core_generation),
            diag_id(&report.request_id),
            report.observation_seq,
            rev,
            diag_id(&pending.id),
            pending
                .window_id()
                .map_or("clear", |target| diag_id(&target.0)),
            pending.issued_revision,
            pending.cause.as_str(),
            cmd_seq,
        ),
    );
}

fn trace_foreground_intent(
    mut sink: Option<&mut dyn DiagnosticSink>,
    report: &WorldReportV4,
    pending: &PendingFocus,
    event_index: Option<usize>,
    win: Option<&str>,
) {
    if !trace_enabled(reborrow_sink(&mut sink)) {
        return;
    }
    let evidence = event_index.map_or_else(|| "snapshot".to_owned(), |index| index.to_string());
    let win = match win {
        None => "<unbound>".to_owned(),
        Some("") => "<no-client>".to_owned(),
        Some(win) => diag_id(win).to_string(),
    };
    emit_trace(
        reborrow_sink(&mut sink),
        DiagnosticKind::FocusTrace,
        &format!(
            "omnitiler:core:trace ev=focus-foreground-intent gen={} req={} obs={} id={} eventIndex={evidence} win={win}",
            diag_id(&report.core_generation),
            diag_id(&report.request_id),
            report.observation_seq,
            diag_id(&pending.id),
        ),
    );
}

/// Whether a first-correlated no-call row is a terminal disposition rather
/// than unproven silence. Bare (`NoReason`) and explicitly unproven
/// (`ForegroundUnproven`) rows retain the request; every informative mechanical
/// reason spends the id, so re-emission could never actuate again.
fn terminal_focus_no_call(reason: FocusNoCallReason) -> bool {
    !matches!(
        reason,
        FocusNoCallReason::NoReason | FocusNoCallReason::ForegroundUnproven
    )
}

/// Whether a first-correlated called-threw row carries a terminal informative
/// reason rather than unproven silence.
fn terminal_focus_called_reason(reason: VisibilityReason) -> bool {
    !matches!(
        reason,
        VisibilityReason::Empty | VisibilityReason::FocusUnproven
    )
}

/// Whether one first-correlated focus feedback row retires the request:
/// a proven refusal under the existing ordinary-focus rule, or a terminal
/// safety no-call / called-threw with informative reason. Mere disagreement
/// after accepted dispatch stays unproven and retains, exactly like ordinary
/// focus grants.
fn focus_feedback_retires(pending: &PendingFocus, row: &FocusFeedback) -> bool {
    if classify_focus_feedback(&pending.focus_target(), row) == FocusVerdict::Refused {
        return true;
    }
    match row.disposition {
        FocusDisposition::NotCalled { reason } => terminal_focus_no_call(reason),
        FocusDisposition::Called {
            setter: FrameSetter::Threw,
            reason,
        } => terminal_focus_called_reason(reason),
        FocusDisposition::Called { .. } => false,
    }
}

/// A first exact-tuple proven feedback row can satisfy the pending focus
/// via its own call proof. Later contradictory rows cannot replace it.
fn report_feedback_proves(pending: &PendingFocus, report: &WorldReportV4) -> bool {
    pending
        .feedback
        .as_ref()
        .or_else(|| {
            report
                .focus_feedback
                .iter()
                .find(|row| pending.feedback_row_matches(row))
        })
        .is_some_and(|row| {
            classify_focus_feedback(&pending.focus_target(), row) == FocusVerdict::Proven
        })
}

enum FocusEvidenceVerdict {
    Arrival,
    Superseded(&'static str),
}

impl WorldTransaction<'_> {
    /// Replace guards only on the outputs a selection actually supersedes.
    /// Detach never spends an unrelated output's cursor, focus, or warp.
    pub(crate) fn replace_detached_cursor_guards(
        &mut self,
        affected: &[OutputId],
        detached_return: bool,
    ) {
        if detached_return {
            if self
                .world
                .focus
                .logical_focus_cursor
                .as_ref()
                .is_some_and(|cursor| self.focus_subject_on_outputs(cursor, affected))
            {
                self.world.focus.logical_focus_cursor = None;
            }
            if self
                .world
                .focus
                .pending_focus
                .as_ref()
                .is_some_and(|pending| affected.contains(&pending.output))
            {
                self.world.focus.pending_focus = None;
            }
            if self
                .world
                .focus
                .pending_warp
                .as_ref()
                .is_some_and(|pending| affected.contains(&pending.output))
            {
                self.world.focus.pending_warp = None;
            }
        }
        for output in affected {
            if detached_return {
                self.world.focus.detached_cursor_guards.insert(
                    output.clone(),
                    DetachedCursorGuard {
                        issued_observation: self.world.staged.observation.observation_seq,
                        refused_preimage: None,
                    },
                );
            } else {
                self.world.focus.detached_cursor_guards.remove(output);
            }
        }
    }

    pub(crate) fn note_detached_cursor_refusal(&mut self, output: &OutputId, preimage: &ViewRef) {
        if let Some(guard) = self.world.focus.detached_cursor_guards.get_mut(output) {
            guard.refused_preimage = Some(preimage.clone());
        }
    }

    fn focus_subject_on_outputs(&self, window: &WindowId, outputs: &[OutputId]) -> bool {
        self.focus_subject_output(window)
            .is_some_and(|output| outputs.contains(output))
    }

    pub(crate) fn focus_subject_output(&self, window: &WindowId) -> Option<&OutputId> {
        self.world
            .staged
            .facts
            .get(window)
            .and_then(|fact| fact.output.as_ref())
            .or_else(|| {
                self.world
                    .staged
                    .homing
                    .get(window)
                    .map(|home| &home.output)
            })
            .or_else(|| {
                self.world
                    .workspace
                    .members
                    .get(window)
                    .map(|member| &member.home.output)
            })
    }

    /// Click-route subject display: a home committed by an earlier
    /// command this run first (send acceptance and rekey commit
    /// membership immediately, while facts/homing describe
    /// pre-batch placement), then this report's fact output (lead
    /// over staged homing so a brand-new window's fresh-home to the
    /// latched display cannot steal it), then staged homing, then
    /// retained membership (last report's home, pre-reconcile).
    /// `focus_subject_output` stays fact-first for
    /// `guarded_focus_subject`, which relies on the reported display.
    pub(crate) fn committed_subject_output(&self, window: &WindowId) -> Option<&OutputId> {
        if let Some(home) = self.world.staged.batch_committed_homes.get(window) {
            return Some(&home.output);
        }
        self.focus_subject_output(window)
    }

    pub(crate) fn guarded_focus_subject(&self, window: &WindowId) -> bool {
        self.focus_subject_output(window)
            .is_some_and(|output| self.world.focus.detached_cursor_guards.contains_key(output))
    }

    /// A grant/attempt is not evidence of foreground. Only a newer usable
    /// capture can associate an actual lifetime with the physical current.
    pub(crate) fn refresh_detached_cursor_guards(&mut self, foreground_known: bool) {
        if self.world.focus.detached_cursor_guards.is_empty() {
            return;
        }
        let staged = &self.world.staged;
        let observation = &staged.observation;
        let foreground = foreground_known.then(|| WindowId(observation.focused_global.clone()));
        let grounded = foreground.as_ref().and_then(|window| {
            if !self.available_focus_subject(window) {
                return None;
            }
            let fact = staged.facts.get(window)?;
            let home = staged.homing.get(window)?;
            let derived = self.derived_for(window);
            (!derived.hold
                && !derived.hidden
                && fact.minimized == Some(false)
                && fact.host_hidden != Some(true)
                && fact.output.as_ref() == Some(&home.output))
            .then_some((fact, &home.output))
        });
        self.world
            .focus
            .detached_cursor_guards
            .retain(|output, guard| {
                let screen = staged
                    .screens
                    .iter()
                    .find(|screen| &screen.output == output);
                if observation.inventory_complete
                    && screen.is_none()
                    && !staged.held_screens.iter().any(|row| &row.output == output)
                {
                    return false;
                }
                if observation.observation_seq <= guard.issued_observation
                    || !observation.inventory_complete
                    || !screen.is_some_and(|screen| screen.complete)
                    || !foreground_known
                {
                    return true;
                }
                let Some(current) = observation
                    .native
                    .iter()
                    .find(|row| &row.output == output && row.current_known)
                else {
                    return true;
                };
                if let Some((fact, _)) = grounded.filter(|(_, home_output)| *home_output == output)
                {
                    let exact = match (&current.current_native, &current.detached_current) {
                        (Some(native), None) => {
                            fact.detached_surface.is_none()
                                && fact.native_workspace.as_deref() == Some(native.as_str())
                        }
                        (None, Some(surface)) => {
                            fact.fullscreen == Some(true)
                                && fact.detached_surface.as_ref() == Some(surface)
                        }
                        _ => false,
                    };
                    if exact {
                        return false;
                    }
                }
                if observation.focused_global.is_empty() {
                    return !guard.refused_preimage.as_ref().is_some_and(
                        |reference| match reference {
                            ViewRef::Native { workspace, .. } => {
                                current.detached_current.is_none()
                                    && current.current_native.as_deref() == Some(workspace.as_str())
                            }
                            ViewRef::Detached(surface) => {
                                current.current_native.is_none()
                                    && current.detached_current.as_ref() == Some(surface)
                            }
                        },
                    );
                }
                true
            });
    }

    /// Execution-time subject for the next implicit command: the single
    /// logical cursor when a logical focus decision owns it. When the
    /// cursor is empty and no focus decision from this report or live
    /// available pending request owns the subject, a no-target command acts
    /// on the host-reported foreground, provided it is a live bound window
    /// of the current generation that core knows: present as a staged fact,
    /// homed this capture, neither closed nor excluded. When a retained
    /// focus request is pending on an unavailable target (closed,
    /// excluded, or unhomed/absent from staged facts) and an accepted
    /// report strictly newer than the request still shows another live
    /// bound known window focused, the no-target command acts on that
    /// observed window while keeping the pending request intact; same-batch
    /// commands stay refused. The fallback never overrides or outlives a
    /// logical focus decision or an available pending request, changes
    /// neither canonical focus memory nor session eligibility, mints no
    /// focus request, and never weakens the automatic guards (downstream
    /// dispatch still refuses hidden/held/in-flight subjects on its own
    /// terms). An unknown, unhomed, or stale foreground still resolves to
    /// no subject, so execution refuses it as focus-unknown exactly as
    /// before. Read-only: no state is written here.
    pub(crate) fn execution_subject(&self) -> Option<WindowId> {
        if let Some(cursor) = self.world.focus.logical_focus_cursor.clone() {
            return Some(cursor);
        }
        if self.scratch.empty_selection_focus_decision {
            return None;
        }
        if self.world.staged.batch_focus_issued {
            return None;
        }
        if self.world.staged.batch_cursor_invalidated {
            return None;
        }
        // A retained request owns the subject while the cursor slot reads
        // empty, except on a strictly newer accepted report whose pending
        // target is unavailable (where observed live bound foreground acts
        // without canceling or overriding the retained request).
        if let Some(pending) = self.world.focus.pending_focus.as_ref() {
            // A pending clear owns the subject outright: the unchanged
            // old foreground must never supply an implicit shortcut
            // while the clear is owed. Only retirement of the clear
            // (proof, refusal, or supersession) releases this.
            if pending.is_clear() {
                return None;
            }
            let pending_unavailable = pending
                .window_id()
                .is_none_or(|target| !self.available_focus_subject(target));
            let newer_report = self.world.staged.revision > pending.issued_revision;
            if !(pending_unavailable && newer_report) {
                return None;
            }
        }
        self.observed_focus_subject()
    }

    /// True only when every retained and observed focus fact proves there
    /// is no keyboard subject: no logical execution cursor, no same-batch
    /// focus issuance, no retained request, an empty global focus read
    /// whose `foreground_known` provenance proves no client, and complete
    /// inventory. Directional `CurrentFocus` may use the explicit
    /// `NoFocus` route only under this conjunction; any other empty
    /// execution subject keeps its prior refusal.
    pub(crate) fn authoritative_windowless_directional_focus(&self) -> bool {
        self.world.focus.logical_focus_cursor.is_none()
            && !self.world.staged.batch_focus_issued
            && self.world.focus.pending_focus.is_none()
            && self.world.staged.observation.focused_global.is_empty()
            && self.world.staged.observation.foreground_known
            && self.world.staged.observation.inventory_complete
    }

    /// Resolve only a live bound observation; no fallback to logical history.
    pub(crate) fn observed_focus_subject(&self) -> Option<WindowId> {
        let observed = &self.world.staged.observation.focused_global;
        if observed.is_empty() {
            return None;
        }
        let window = WindowId(observed.clone());
        (self.available_focus_subject(&window) && !self.guarded_focus_subject(&window))
            .then_some(window)
    }

    fn available_focus_subject(&self, window: &WindowId) -> bool {
        self.world.staged.homing.contains_key(window)
            && self.world.staged.facts.contains_key(window)
            && !self.world.staged.closes.contains(window)
            && !self.world.staged.excluded.contains(window)
    }

    /// Positive evidence the target is empty or minimized-only: a
    /// readable, unheld staged domain with no live members. The
    /// minimized lane also carries suppression-hidden and foreign-hidden
    /// members, so every member there must positively report
    /// `fact.minimized == Some(true)`. Anything else (held,
    /// floating-scope, unreadable, or occupied by focus-ineligible
    /// windows) is ambiguous here and keeps the existing latch/return
    /// behaviour with no supersession. (`readable` already implies no
    /// hold and no unreadable members in both production constructors.)
    pub(crate) fn positively_readable_empty_target(
        &self,
        target: &DomainKey,
        held_scopes: &std::collections::BTreeSet<DomainKey>,
    ) -> bool {
        if held_scopes.contains(target) || self.world.floating_scopes.contains(target) {
            return false;
        }
        let Some(staged) = self.world.staged.domains.iter().find(|d| d.key == *target) else {
            return false;
        };
        staged.readable
            && staged.windows.is_empty()
            && staged.minimized.iter().all(|window| {
                self.world
                    .staged
                    .facts
                    .get(window)
                    .is_some_and(|fact| fact.minimized == Some(true))
            })
    }

    /// Record the batch-local decision of a keyboard selection landing
    /// on an empty workspace: clear pending focus/warp and the cursor
    /// once, invalidate the staged foreground for this batch. The tail
    /// drops earlier focus effects; the next report re-seeds normally.
    /// Capable hosts additionally retain a clear request that owns the
    /// subject until it settles (see the mint below).
    pub(crate) fn note_empty_selection_focus_decision(
        &mut self,
        target: &DomainKey,
        cmd_seq: Option<u64>,
        issuing_revision: u64,
    ) {
        self.world.focus.pending_focus = None;
        self.world.focus.pending_warp = None;
        self.world.focus.logical_focus_cursor = None;
        self.world.staged.batch_cursor_invalidated = true;
        self.world.staged.batch_focus_issued = false;
        self.scratch.empty_selection_focus_decision = true;
        // Capable hosts are asked to clear the old foreground; the
        // retained clear then owns the subject until it settles. The
        // selection is an explicit command, so the clear carries its
        // sequence and no `afterShown` (no window arrives to prove).
        if self.clear_focus_capable() {
            self.world.focus.pending_focus = Some(PendingFocus {
                id: format!("focus-{issuing_revision}"),
                target: FocusTarget::Clear,
                output: target.output.clone(),
                workspace: target.workspace.0.clone(),
                issued_revision: issuing_revision,
                cause: FocusRequestCause::ExplicitCommand,
                cmd_seq,
                after_shown: None,
                feedback: None,
                recorded_fallback: None,
                recorded_fallback_via_other_output: false,
                stale_minimized_foreground: None,
                active_destination: None,
            });
        }
    }

    pub(crate) fn clear_focus_capable(&self) -> bool {
        self.connection
            .capabilities()
            .is_some_and(|caps| caps.clear_focus)
    }

    /// Seed the FIFO subject after incorporation. Native foreground owns
    /// the cursor unless an unsettled, available request owns it. Clearing
    /// an unavailable target preserves the narrow execution-subject exception.
    pub(crate) fn seed_focus_cursor(&mut self) {
        // An empty-selection decision this batch owns the subject:
        // seeding would resurrect the window it replaced.
        if self.scratch.empty_selection_focus_decision {
            self.world.focus.logical_focus_cursor = None;
            return;
        }
        if let Some(pending) = self.world.focus.pending_focus.as_ref() {
            // A clear seeds no cursor: the old foreground is never
            // resurrected as the logical subject while it is owed.
            self.world.focus.logical_focus_cursor = pending
                .window_id()
                .filter(|target| self.available_focus_subject(target))
                .cloned();
        } else {
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
        }
    }

    // None means the preceding cut cannot prove a visible, unminimized
    // foreground or an already minimized one.
    pub(crate) fn prior_focused_minimization(&self, focused: &WindowId) -> Option<bool> {
        let prior = &self.world.staged;
        let fact = prior.facts.get(focused)?;
        if fact.minimized == Some(true) {
            return Some(true);
        }
        (prior.observation.inventory_complete
            && fact.minimized == Some(false)
            && fact.host_hidden != Some(true)
            && fact.visibility.visible != Some(false)
            && fact.visibility.suppression_owned != Some(true)
            && !prior.excluded.contains(focused))
        .then_some(false)
    }

    /// Freeze the MRU survivor of the focused window's close or minimize
    /// before `converge_logical_pre` incorporates the host fallback. Both
    /// use the retained `positive-close` lane with its existing window
    /// and clear spends. The run-level winner pass handles competing
    /// same-report commands and focus candidates.
    pub(crate) fn freeze_departure_focus(
        &mut self,
        report: &WorldReportV4,
        issuing_revision: u64,
        predecessor: Option<u64>,
        prior_focus: Option<(&WindowId, Option<bool>)>,
    ) {
        self.retire_pending_focus(report, predecessor, prior_focus);
        if !report.inventory_complete {
            return;
        }
        // Unknown foreground never originates a request: only a proven
        // bound foreground (including known no-client) can anchor one.
        if !report.foreground_known {
            return;
        }
        // Only the previously focused lifetime can originate a request.
        // The origin is the truthful prior global observation from
        // the last accepted report, never local per-domain session focus:
        // floats are not tiled-linked, other outputs sort first, and an
        // empty first domain must not veto a focused close elsewhere. A
        // nonempty prior focus was proven known by report validation.
        // A pending positive-close survivor that itself closes before it
        // ever held focus does not re-freeze an alternate from its frozen
        // domain: that origin is indistinguishable from a stale inert
        // request firing after user intent moved on (or from another
        // display), so the host fallback for the second close stands.
        let Some((focused_window, prior_focused_minimization)) = prior_focus else {
            return;
        };
        let closed = self.world.staged.closes.contains(focused_window);
        let minimized = !closed
            && prior_focused_minimization == Some(false)
            && !self.world.staged.excluded.contains(focused_window)
            && self
                .world
                .staged
                .facts
                .get(focused_window)
                .is_some_and(|fact| {
                    fact.minimized == Some(true)
                        && fact.host_hidden != Some(true)
                        && fact.visibility.suppression_owned != Some(true)
                });
        if !minimized && (!closed || prior_focused_minimization == Some(true)) {
            return;
        }
        // Ordinary float close uses its retained source home: the recency
        // survivor still comes from the source domain. Members still carry
        // the pre-reconcile home here; staged homing is post-classification
        // and already dropped the closed lifetime.
        let source = match self.core_homing(focused_window) {
            Some(source) => source,
            None => return,
        };
        // Background close on a non-current workspace/Space reflows only:
        // no activation, no request. The gate only applies where the core
        // tracks a current view for the output.
        if let Some(current) = self.world.workspace.views.get(&source.output.0)
            && current != &source.workspace.0
        {
            return;
        }
        // A native selector change can hide the source before convergence
        // updates the retained logical view. Do not correct that switch.
        if minimized && self.connection.host_owned_workspace_domains() {
            let current = self.physical_current_ref(&source.output);
            let native = self.native_binding_for(&source.output.0, &source.workspace.0);
            let same_view = current
                .as_ref()
                .and_then(crate::world_report::ViewRef::native_workspace)
                .zip(native.as_deref())
                .is_some_and(|(actual, expected)| actual.as_str() == expected);
            if !same_view && !self.static_follow_view_shown(&source.output, &source.workspace.0) {
                return;
            }
        }
        let mut cohort = self.world.staged.closes.clone();
        if minimized {
            cohort.extend(
                self.world
                    .staged
                    .facts
                    .iter()
                    .filter(|(_, fact)| fact.minimized == Some(true))
                    .map(|(window, _)| window.clone()),
            );
            let fallback = WindowId(report.focused_global.clone());
            if !fallback.0.is_empty()
                && !cohort.contains(&fallback)
                && self.same_report_intent_evidence(report, &fallback, &cohort, predecessor)
            {
                return;
            }
        }
        let survivor = self.close_focus_survivor(&source, &cohort);
        let survivor = match survivor {
            Some(survivor) => survivor,
            // Sole close: capable hosts are asked to clear focus,
            // including over an ordinary automatic host fallback in
            // this same report, fullscreen or not when it is provably
            // on another output. Only approved same-report intent
            // evidence (cursor moved onto the fallback, or a complete
            // interval showing it after another live window), a
            // same-output fullscreen fallback, or an undeterminable
            // fallback output protects a non-cohort foreground.
            None => {
                let current = WindowId(report.focused_global.clone());
                let clears_over = report.focused_global.is_empty()
                    || cohort.contains(&current)
                    || self.sole_close_fallback_clears_over(
                        report,
                        &current,
                        &source,
                        &cohort,
                        predecessor,
                    );
                if self.clear_focus_capable()
                    && clears_over
                    && !self
                        .world
                        .focus
                        .pending_focus
                        .as_ref()
                        .is_some_and(|pending| {
                            pending.cause == FocusRequestCause::PositiveClose && pending.is_clear()
                        })
                {
                    self.world.focus.pending_warp = None;
                    self.world.focus.pending_focus = Some(PendingFocus {
                        id: format!("focus-{issuing_revision}"),
                        target: FocusTarget::Clear,
                        output: source.output.clone(),
                        workspace: source.workspace.0.clone(),
                        issued_revision: issuing_revision,
                        cause: FocusRequestCause::PositiveClose,
                        cmd_seq: None,
                        after_shown: None,
                        feedback: None,
                        recorded_fallback: None,
                        recorded_fallback_via_other_output: false,
                        stale_minimized_foreground: None,
                        active_destination: None,
                    });
                    self.world.focus.logical_focus_cursor = None;
                }
                return;
            }
        };
        // Native fallback already chose the winner: satisfied, no request.
        if report.focused_global == survivor.0 {
            if self.trace_enabled() {
                self.emit_diagnostic_trace(
                    DiagnosticKind::FocusTrace,
                    &format!(
                        "omnitiler:core:trace ev=focus-eval gen={} req={} obs={} rev={} id=- target={} issuingRev=- cause=positive-close cmdSeq=- decision=equality reason=already-target request=not-created",
                        diag_id(&report.core_generation),
                        diag_id(&report.request_id),
                        report.observation_seq,
                        issuing_revision,
                        diag_id(&survivor.0),
                    ),
                );
            }
            return;
        }
        // A non-target same-report fallback authorizes the correction when
        // it is an eligible same-domain survivor (same retained home,
        // tiled or ordinary float, free of vetoes, and not a modal
        // dialog: activating behind a focused modal window is never a
        // correction), or when it is provably on another output than
        // the close source: a host that jumps displays on close never
        // satisfies the same-display correction, which mints regardless
        // of the fallback's kind (tiled, float, fullscreen, or
        // otherwise) unless the fallback carries same-report
        // user-intent evidence. The mint names only the survivor: it
        // never changes the fallback's fullscreen/shown state.
        // Same-output sticky/hidden/ineligible
        // fallbacks still authorize nothing, and an other-output
        // fallback whose output cannot be determined keeps today's
        // veto. A stale fallback still naming the closed cohort carries
        // no new information and does not block.
        let fallback = WindowId(report.focused_global.clone());
        let fallback_modal = self
            .world
            .staged
            .facts
            .get(&fallback)
            .is_some_and(|fact| fact.modal == Some(true));
        let fallback_eligible =
            !fallback_modal && self.close_survivor_eligible(&fallback, &source, &cohort);
        let via_other_output = !report.focused_global.is_empty()
            && report.focused_global != survivor.0
            && !cohort.contains(&fallback)
            && !fallback_eligible
            && self.other_output_fallback_corrects(
                report,
                &fallback,
                &source,
                &cohort,
                predecessor,
            );
        if !report.focused_global.is_empty()
            && report.focused_global != survivor.0
            && !cohort.contains(&fallback)
            && !fallback_eligible
            && !via_other_output
        {
            return;
        }
        // A correction over a focused ordinary float (same-display
        // eligible fallback or cross-display jump) records that exact
        // fallback so publish validation's float-ownership fence exempts
        // it. Cross-display fallbacks record whatever their kind,
        // including a sticky, modal, or fullscreen window on the other
        // display (the recorded fallback also exempts a focused sticky
        // or fullscreen fallback at validation); a same-display fallback records only when
        // eligible, which already excludes modal dialogs above.
        let recorded_fallback =
            if via_other_output || (fallback_eligible && self.derived_for(&fallback).floating) {
                Some(fallback.clone())
            } else {
                None
            };
        // A distinct newly qualifying close supersedes the old slot; the
        // same pending close observed again keeps its id (no repeated
        // correction for the same close).
        if let Some(pending) = self.world.focus.pending_focus.as_ref()
            && pending.cause == FocusRequestCause::PositiveClose
            && pending.window_id() == Some(&survivor)
        {
            return;
        }
        // Q1: a newer focus decision targeting another lifetime cancels the
        // retained warp; a decision for the same lifetime keeps it intact.
        if self
            .world
            .focus
            .pending_warp
            .as_ref()
            .is_some_and(|warp| warp.target != survivor)
        {
            self.world.focus.pending_warp = None;
        }
        self.world.focus.pending_focus = Some(PendingFocus {
            id: format!("focus-{issuing_revision}"),
            target: FocusTarget::Window(survivor.clone()),
            output: source.output.clone(),
            workspace: source.workspace.0.clone(),
            issued_revision: issuing_revision,
            cause: FocusRequestCause::PositiveClose,
            cmd_seq: None,
            after_shown: None,
            feedback: None,
            recorded_fallback,
            recorded_fallback_via_other_output: via_other_output,
            active_destination: None,
            stale_minimized_foreground: (minimized && &fallback == focused_window)
                .then(|| focused_window.clone()),
        });
        // The accepted close choice advances the execution-time cursor
        // immediately, like every other accepted focus choice.
        self.world.focus.logical_focus_cursor = Some(survivor);
    }

    /// Rule: `window`'s staged fact output differs from
    /// `source_output` and is in the staged screens or held
    /// screens. Anything else fails closed.
    fn fullscreen_proven_other_live_output(
        &self,
        window: &WindowId,
        source_output: &OutputId,
    ) -> bool {
        self.world
            .staged
            .facts
            .get(window)
            .and_then(|fact| fact.output.as_ref())
            .is_some_and(|out| {
                out != source_output
                    && (self
                        .world
                        .staged
                        .screens
                        .iter()
                        .any(|screen| &screen.output == out)
                        || self
                            .world
                            .staged
                            .held_screens
                            .iter()
                            .any(|held| &held.output == out))
            })
    }

    /// Whether the focused window carries no staged fact this report
    /// yet is held (a held row, or a raw fullscreen row grading kept
    /// out of the facts): its fullscreen state and current output
    /// are both unproven, so `cursor_game_paused` reads no pause and
    /// the proven-other-output check cannot resolve. Retained
    /// positive-close validation fails closed on this shape, exactly
    /// as freeze does for a held fullscreen fallback.
    fn focused_held_without_fact(&self, focused: &WindowId) -> bool {
        !focused.0.is_empty()
            && !self.world.staged.facts.contains_key(focused)
            && (self.is_held_window(focused)
                || self
                    .world
                    .staged
                    .observation
                    .raw_windows
                    .iter()
                    .any(|row| &row.window == focused && row.fullscreen == Some(true)))
    }

    /// Whether a same-report fallback provably on another output than the
    /// close source still yields to the same-display survivor correction.
    /// The output comes from retained homing, else the freshly classified
    /// fact, else the report row; undeterminable output keeps the veto. Two same-report
    /// user-intent evidences yield instead: the cursor entered the
    /// fallback this report - it moved and the previous accepted
    /// report's hit was not the fallback, so a resting cursor and
    /// motion inside a window already covered never count - or a
    /// complete focus-change interval activated the fallback after a
    /// different live non-cohort window. A fullscreen fallback on
    /// another output no longer fences the correction (same-output
    /// fullscreen is excluded by the output check above, and an
    /// undeterminable output keeps the veto); the recorded fallback
    /// exempts that exact window at publish validation. Later-report
    /// intent is handled downstream by the retire pass, not here.
    fn other_output_fallback_corrects(
        &self,
        report: &WorldReportV4,
        fallback: &WindowId,
        source: &DomainKey,
        cohort: &std::collections::BTreeSet<WindowId>,
        predecessor: Option<u64>,
    ) -> bool {
        // A fullscreen fallback corrects only from a provably live
        // other display (see `fullscreen_proven_other_live_output`).
        // Non-fullscreen fallbacks keep the existing resolution:
        // core homing first, then the staged fact, then the report
        // row, so a lagging fact output cannot override committed
        // homing in either direction.
        let fact = self.world.staged.facts.get(fallback);
        let report_fact = report.windows.iter().find(|row| &row.window == fallback);
        let fullscreen_fallback = fact.is_some_and(|fact| fact.fullscreen == Some(true))
            || report_fact.is_some_and(|row| row.fullscreen == Some(true));
        if fullscreen_fallback {
            return self.fullscreen_proven_other_live_output(fallback, &source.output)
                && !self.same_report_intent_evidence(report, fallback, cohort, predecessor);
        }
        let on_other_output = match self.core_homing(fallback) {
            Some(home) => home.output != source.output,
            None => fact
                .and_then(|fact| fact.output.as_ref())
                .or_else(|| report_fact.and_then(|row| row.output.as_ref()))
                .is_some_and(|out| out != &source.output),
        };
        if !on_other_output {
            return false;
        }
        !self.same_report_intent_evidence(report, fallback, cohort, predecessor)
    }

    /// Approved same-report attribution (focus.md): the fallback counts
    /// as user intent when the cursor moved onto it in that report (and
    /// the previous hit was not the fallback), or a complete focus-change
    /// interval shows it after a different live non-cohort window.
    /// Ordinary automatic host fallback carries neither evidence.
    fn same_report_intent_evidence(
        &self,
        report: &WorldReportV4,
        fallback: &WindowId,
        cohort: &std::collections::BTreeSet<WindowId>,
        predecessor: Option<u64>,
    ) -> bool {
        let cursor_moved_onto = report.cursor.is_some()
            && report.cursor != self.world.focus.prev_cursor
            && report.cursor_hit.as_ref() == Some(fallback)
            && self.world.focus.prev_cursor_hit.as_ref() != Some(fallback);
        if cursor_moved_onto {
            return true;
        }
        if let Some(changes) = report.focus_changes.as_ref()
            && changes.after == predecessor
            && let Some(events) = changes.events.as_ref()
        {
            let mut seen_other_live = false;
            for event in events {
                match event {
                    FocusChange::Foreground { win: Some(win) } if win == fallback => {
                        if seen_other_live {
                            return true;
                        }
                    }
                    FocusChange::Foreground { win: Some(win) }
                        if !cohort.contains(win) && self.world.staged.facts.contains_key(win) =>
                    {
                        seen_other_live = true;
                    }
                    _ => {}
                }
            }
        }
        false
    }

    /// Whether a same-report sole-close fallback may be cleared over:
    /// ordinary automatic host fallback (same or other output) with no
    /// same-report intent evidence, and no same-output fullscreen
    /// fence (the other-output branch above now covers fullscreen
    /// fallbacks there). An undeterminable output keeps today's veto,
    /// exactly as the window correction does.
    fn sole_close_fallback_clears_over(
        &self,
        report: &WorldReportV4,
        fallback: &WindowId,
        source: &DomainKey,
        cohort: &std::collections::BTreeSet<WindowId>,
        predecessor: Option<u64>,
    ) -> bool {
        if self.other_output_fallback_corrects(report, fallback, source, cohort, predecessor) {
            return true;
        }
        // Same-output ordinary fallback only: determinable output on
        // the source display under the same core-homing-first
        // resolution, not fullscreen, and no intent evidence.
        let fact = self.world.staged.facts.get(fallback);
        let report_fact = report.windows.iter().find(|row| &row.window == fallback);
        let on_source_output = match self.core_homing(fallback) {
            Some(home) => home.output == source.output,
            None => fact
                .and_then(|fact| fact.output.as_ref())
                .or_else(|| report_fact.and_then(|row| row.output.as_ref()))
                .is_some_and(|out| out == &source.output),
        };
        on_source_output
            && !fact.is_some_and(|fact| fact.fullscreen == Some(true))
            && !report_fact.is_some_and(|row| row.fullscreen == Some(true))
            && !self.same_report_intent_evidence(report, fallback, cohort, predecessor)
    }

    /// Whether `window` may receive positive-close focus as a survivor on
    /// `source`: a live member (tiled-linked, an ordinary float
    /// exception, or any member of a tiling-off floating scope) whose
    /// retained pre-reconcile home is still `source`,
    /// outside the close cohort, not safety-excluded, and free of the
    /// vetoes publish validation would retire it under (minimised,
    /// host-hidden, fullscreen, sticky, held/hidden/excluded derived
    /// state, and the unexplained fit-excluded game/overlay shape).
    /// Maximised survivors, tiled or ordinary floating, stay eligible:
    /// the approved rule excludes only minimised, fullscreen and sticky.
    /// Reads retained membership plus the freshly classified facts:
    /// staged homing and domains are not built until after convergence,
    /// so they are unavailable at freeze time.
    fn close_survivor_eligible(
        &self,
        window: &WindowId,
        source: &DomainKey,
        cohort: &std::collections::BTreeSet<WindowId>,
    ) -> bool {
        if window.0.is_empty() || cohort.contains(window) {
            return false;
        }
        if self.core_homing(window).as_ref() != Some(source) {
            return false;
        }
        if self.world.staged.excluded.contains(window) {
            return false;
        }
        if !self.world.layout.is_tiled_window(source, window)
            && !self.world.layout.is_exception(source, window)
            && !self.world.floating_scopes.contains(source)
        {
            return false;
        }
        let Some(fact) = self.world.staged.facts.get(window) else {
            return false;
        };
        if fact.minimized == Some(true)
            || fact.host_hidden == Some(true)
            || fact.fullscreen == Some(true)
            || fact.sticky == Some(true)
        {
            return false;
        }
        let derived = self.derived_for(window);
        if derived.sticky || derived.hidden || derived.hold || derived.excluded {
            return false;
        }
        if derived.fit_excluded
            && !derived.floating
            && !derived.overlay_fullscreen
            && !derived.overlay_maximized
        {
            return false;
        }
        true
    }

    /// The positive-close survivor on `source`: the most recently
    /// recorded focus (the one cross-kind recency order, newest first)
    /// among eligible survivors outside the close cohort, tiled and
    /// ordinary floating alike. When no recorded focus survives (for
    /// example after a restart, which retains no recency), fall back to
    /// the existing tiled view-return order, then to float exceptions in
    /// deterministic identity order. On a tiling-off workspace there is
    /// no layout domain, so the last fallback scans its live members in
    /// deterministic identity order. `None` when nothing eligible
    /// survives: the shown workspace then stays with nothing focused.
    fn close_focus_survivor(
        &self,
        source: &DomainKey,
        cohort: &std::collections::BTreeSet<WindowId>,
    ) -> Option<WindowId> {
        for window in self.world.focus.focus_recency.iter().rev() {
            if self.close_survivor_eligible(window, source, cohort) {
                return Some(window.clone());
            }
        }
        for leaf in self.world.layout.view_return_candidates(source) {
            if let Some(window) = self.world.layout.window_for_leaf(source, &leaf)
                && self.close_survivor_eligible(&window, source, cohort)
            {
                return Some(window);
            }
        }
        if let Some(window) = self
            .world
            .layout
            .exception_windows(source)
            .find(|window| self.close_survivor_eligible(window, source, cohort))
        {
            return Some(window.clone());
        }
        if self.world.floating_scopes.contains(source) {
            return self
                .world
                .workspace
                .members
                .keys()
                .find(|window| self.close_survivor_eligible(window, source, cohort))
                .cloned();
        }
        None
    }

    /// Use the retained selected view, never the echo-first effective view:
    /// native may still show the departing workspace of an accepted switch.
    fn activation_supersedes(&self, win: Option<&WindowId>, pending: &PendingFocus) -> bool {
        let Some(win) = win.filter(|win| !win.0.is_empty()) else {
            return true;
        };
        // A final snapshot's absence or visibility cannot disprove an
        // activation earlier in the interval. Use the retained lifetime's
        // home; a selected mover uses its frozen destination instead.
        if self.world.staged.excluded.contains(win) {
            return false;
        }
        let frozen_home = pending
            .after_shown
            .as_ref()
            .and_then(|shown| shown.members.iter().find(|member| &member.win == win));
        let retained = if frozen_home.is_none() {
            self.core_homing(win)
        } else {
            None
        };
        let fact = self.world.staged.facts.get(win);
        let (out, workspace) = if let Some(member) = frozen_home {
            (&member.out, Some(member.ws.as_str()))
        } else if let Some(home) = retained.as_ref() {
            (&home.output, Some(home.workspace.0.as_str()))
        } else if let Some(out) = fact.and_then(|fact| fact.output.as_ref()) {
            // Newly bound clients have no retained home yet.
            (out, None)
        } else {
            // The lifetime can have opened and gone away inside this
            // interval. No known home is not proof it was ineligible.
            return true;
        };
        let Some(desired) = self.world.workspace.views.get(&out.0) else {
            return true;
        };
        if self.derived_for(win).sticky {
            return true;
        }
        if let Some(workspace) = workspace {
            return workspace == desired.as_str();
        }
        if !self.connection.host_owned_workspace_domains() {
            return true;
        }
        fact.and_then(|fact| fact.native_workspace.as_deref())
            .zip(self.native_binding_for(&out.0, desired))
            .is_none_or(|(native, selected)| native == selected)
    }

    fn selector_hides_target(
        &self,
        pending: &PendingFocus,
        out: &OutputId,
        native: &ViewRef,
    ) -> bool {
        let Some(target) = pending.window_id() else {
            return false;
        };
        if out != &pending.output || self.derived_for(target).sticky {
            return false;
        }
        let binding = pending.after_shown.as_ref();
        if let Some(detached) = binding.and_then(|shown| {
            self.world
                .settlement
                .retained_selection
                .values()
                .find(|selection| selection.parent_op == shown.op)?
                .view_targets
                .get(out)?
                .detached_destination
                .as_ref()
        }) {
            return !matches!(native, ViewRef::Detached(surface) if surface == &detached.surface);
        }
        let desired = binding
            .and_then(|shown| shown.views.iter().find(|scope| &scope.out == out))
            .map_or(pending.workspace.as_str(), |scope| scope.ws.as_str());
        if let Some(expected) = self.native_binding_for(&out.0, desired) {
            return !native
                .native_workspace()
                .is_some_and(|actual| actual.as_str() == expected);
        }
        self.world
            .staged
            .facts
            .get(target)
            .and_then(|fact| fact.detached_surface.as_ref())
            .is_some_and(|expected| {
                &expected.output == out
                    && !matches!(native, ViewRef::Detached(surface) if surface == expected)
            })
    }

    /// First decisive event wins: target arrival settles without giving a
    /// later activation a chance to reclassify the request.
    fn adjudicate_focus_changes(
        &self,
        report: &WorldReportV4,
        pending: &PendingFocus,
        predecessor: Option<u64>,
        mut sink: Option<&mut dyn DiagnosticSink>,
    ) -> Option<FocusEvidenceVerdict> {
        // A pending clear has no window to arrive at: any later real
        // user focus wins, including the old window refocused or a
        // window on another output. An unchanged snapshot foreground
        // is the very state the clear is still owed, never intent.
        if pending.is_clear() {
            if let Some(changes) = &report.focus_changes {
                let Some(events) = changes
                    .events
                    .as_ref()
                    .filter(|_| changes.after == predecessor)
                else {
                    return Some(FocusEvidenceVerdict::Superseded("focus-evidence-gap"));
                };
                return events.iter().enumerate().find_map(|(index, event)| {
                    if let FocusChange::Foreground { win: Some(win) } = event {
                        trace_foreground_intent(
                            reborrow_sink(&mut sink),
                            report,
                            pending,
                            Some(index),
                            Some(win.0.as_str()),
                        );
                        Some(FocusEvidenceVerdict::Superseded("foreground-intent"))
                    } else {
                        None
                    }
                });
            }
            if !report.focused_global.is_empty()
                && report.focused_global != self.world.prior_context.prev_focused_global
            {
                trace_foreground_intent(
                    reborrow_sink(&mut sink),
                    report,
                    pending,
                    None,
                    Some(&report.focused_global),
                );
                return Some(FocusEvidenceVerdict::Superseded("foreground-intent"));
            }
            return None;
        }
        if let Some(changes) = &report.focus_changes {
            let Some(events) = changes
                .events
                .as_ref()
                .filter(|_| changes.after == predecessor)
            else {
                return Some(FocusEvidenceVerdict::Superseded("focus-evidence-gap"));
            };
            return events
                .iter()
                .enumerate()
                .find_map(|(index, event)| match event {
                    FocusChange::Foreground { win: Some(win) }
                        if pending.window_id() == Some(win) =>
                    {
                        Some(FocusEvidenceVerdict::Arrival)
                    }
                    FocusChange::Foreground { win }
                        if self.activation_supersedes(win.as_ref(), pending) =>
                    {
                        trace_foreground_intent(
                            reborrow_sink(&mut sink),
                            report,
                            pending,
                            Some(index),
                            win.as_ref().map(|id| id.0.as_str()),
                        );
                        Some(FocusEvidenceVerdict::Superseded("foreground-intent"))
                    }
                    FocusChange::View { out, native }
                        if self.selector_hides_target(pending, out, native) =>
                    {
                        Some(FocusEvidenceVerdict::Superseded("selector-intent"))
                    }
                    _ => None,
                });
        }

        // Snapshot-only cannot attribute a changed foreground to an own
        // setter. Compare to the previous incorporated observation, not the
        // mint baseline: an already adjudicated source echo is not new.
        if pending
            .window_id()
            .is_some_and(|target| report.focused_global != target.0)
            && report.focused_global != self.world.prior_context.prev_focused_global
            && self.activation_supersedes(Some(&WindowId(report.focused_global.clone())), pending)
        {
            trace_foreground_intent(
                reborrow_sink(&mut sink),
                report,
                pending,
                None,
                Some(&report.focused_global),
            );
            return Some(FocusEvidenceVerdict::Superseded("foreground-intent"));
        }
        // A positive selector change needs both a previous readable selector
        // and a newly observed one. An unchanged source echo is not intent.
        if !self.native_list_complete(&pending.output.0) {
            return None;
        }
        // Typed selector change: the retained last view is a coherent
        // physical ref (Desktop or detached), so a detached prior and a
        // detached current compare by exact surface instead of dropping the
        // observability. A gap reads `None` and is never a change.
        let prior = self
            .world
            .settlement
            .last_views
            .get(&pending.output)
            .cloned()?;
        let current = self.physical_current_ref(&pending.output)?;
        (prior != current && self.selector_hides_target(pending, &pending.output, &current))
            .then_some(FocusEvidenceVerdict::Superseded("selector-intent"))
    }

    /// Whether a retained selection still owns this request's joint proof:
    /// the same opaque id, target and issuing revision. Only that exact
    /// binding may defer foreground equality; a pruned, settled, or
    /// superseded binding leaves a plain focus request behind.
    fn retained_selection_owns_focus(&self, pending: &PendingFocus) -> bool {
        self.world
            .settlement
            .retained_selection
            .values()
            .any(|binding| {
                binding.effect.as_ref().is_some_and(|effect| {
                    effect.id == pending.id
                        && pending.window_id() == Some(&effect.target)
                        && effect.issued_revision == pending.issued_revision
                })
            })
    }

    /// Settle only the older request. Newer intent wins before equality or
    /// correlated feedback: a final own arrival cannot erase earlier intent.
    /// Positive close correction is a separate decision made below this gate.
    fn retire_pending_focus(
        &mut self,
        report: &WorldReportV4,
        predecessor: Option<u64>,
        prior_focus: Option<(&WindowId, Option<bool>)>,
    ) {
        let Some(mut pending) = self.world.focus.pending_focus.take() else {
            return;
        };
        let mut evidence_gap = false;
        let (decision, reason) = if pending
            .window_id()
            .is_some_and(|target| self.world.staged.closes.contains(target))
        {
            ("no-call", "target-closed")
        } else if pending
            .window_id()
            .is_some_and(|target| self.world.staged.excluded.contains(target))
        {
            ("no-call", "target-excluded")
        } else if (pending.cause == FocusRequestCause::PositiveClose || pending.is_clear())
            && !report.foreground_known
        {
            ("no-call", "focus-unproven")
        } else {
            let mut diagnostics = self.diagnostics.take();
            let adjudicated = self
                .adjudicate_focus_changes(
                    report,
                    &pending,
                    predecessor,
                    reborrow_sink(&mut diagnostics),
                )
                .or_else(|| {
                    // Restoring the departing window can prove new intent
                    // without changing foreground identity.
                    let (window, Some(true)) = prior_focus? else {
                        return None;
                    };
                    if pending.stale_minimized_foreground.as_ref() != Some(window)
                        || report.focused_global != window.0
                        || !self.activation_supersedes(Some(window), &pending)
                        || !self.world.staged.facts.get(window).is_some_and(|fact| {
                            fact.minimized == Some(false)
                                && fact.host_hidden != Some(true)
                                && fact.visibility.suppression_owned != Some(true)
                        })
                    {
                        return None;
                    }
                    trace_foreground_intent(
                        reborrow_sink(&mut diagnostics),
                        report,
                        &pending,
                        None,
                        Some(&report.focused_global),
                    );
                    Some(FocusEvidenceVerdict::Superseded("foreground-intent"))
                });
            self.diagnostics = diagnostics;
            evidence_gap = matches!(
                &adjudicated,
                Some(FocusEvidenceVerdict::Superseded("focus-evidence-gap"))
            );
            match &adjudicated {
                Some(FocusEvidenceVerdict::Superseded(reason)) => ("no-call", *reason),
                // A selection without exact call proof waits for the joint
                // view/member/frame/foreground check after staging homing.
                // Defer only while that exact retained selection still
                // exists: once it is pruned or settled, the request is a
                // plain focus request and foreground equality retires it
                // instead of leaving an orphaned `afterShown` slot.
                _ if (matches!(&adjudicated, Some(FocusEvidenceVerdict::Arrival))
                    || pending
                        .window_id()
                        .is_some_and(|target| report.focused_global == target.0)
                    || (pending.is_clear()
                        && report.foreground_known
                        && report.focused_global.is_empty()))
                    && (pending.after_shown.is_none()
                        || report_feedback_proves(&pending, report)
                        || !self.retained_selection_owns_focus(&pending)) =>
                {
                    if pending.is_clear() {
                        ("equality", "already-clear")
                    } else {
                        ("equality", "already-target")
                    }
                }
                _ => {
                    // First exact-tuple feedback wins across and within reports.
                    if pending.feedback.is_none() {
                        pending.feedback = report
                            .focus_feedback
                            .iter()
                            .find(|row| pending.feedback_row_matches(row))
                            .cloned();
                    }
                    if let Some(row) = pending
                        .feedback
                        .as_ref()
                        .filter(|row| focus_feedback_retires(&pending, row))
                    {
                        let (decision, reason) = match row.disposition {
                            FocusDisposition::NotCalled { reason } => ("no-call", reason.as_str()),
                            FocusDisposition::Called { setter, reason } => (
                                "called",
                                if reason == VisibilityReason::Empty {
                                    setter.as_str()
                                } else {
                                    reason.as_str()
                                },
                            ),
                        };
                        (decision, reason)
                    } else {
                        self.world.focus.pending_focus = Some(pending);
                        return;
                    }
                }
            }
        };
        if self.trace_enabled() {
            emit_pending_focus_trace(
                reborrow_sink(&mut self.diagnostics),
                report,
                self.world.staged.revision,
                &pending,
                decision,
                reason,
            );
        }
        if evidence_gap {
            // Uncertain, not proven unapplied: the correction may
            // still land, so its skipped fallback never records.
            self.world.focus.skipped_close_fallback = None;
        }
        // A settled non-arrival (supersession, target close/exclusion,
        // unproven focus, or a terminal refusal) leaves no resulting focus
        // that the frozen warp point describes: clear it. An equality
        // arrival keeps it because the point still awaits adapter spend.
        if decision == "equality" {
            self.retain_active_arrival(pending);
        } else {
            self.world.focus.pending_warp = None;
        }
    }

    /// Whether this report's ordered focus interval or selector change
    /// supersedes a retained selection's frozen focus effect, using the
    /// same adjudication as request retirement. A synthetic frozen request
    /// carries the selection's exact destination membership and projected
    /// dependencies, so no supersession proof survives from an older
    /// report.
    pub(crate) fn observed_selection_focus_superseded(
        &self,
        report: &WorldReportV4,
        predecessor: Option<u64>,
        binding: &RetainedSelection,
        mut sink: Option<&mut dyn DiagnosticSink>,
    ) -> bool {
        let Some(effect) = binding.effect.as_ref() else {
            return false;
        };
        let home = binding
            .members
            .iter()
            .find(|member| member.window == effect.target)
            .map(|member| member.home.clone())
            .unwrap_or_else(|| binding.home.clone());
        let pending = PendingFocus {
            id: effect.id.clone(),
            target: FocusTarget::Window(effect.target.clone()),
            output: home.output,
            workspace: home.workspace.0,
            issued_revision: effect.issued_revision,
            cause: FocusRequestCause::ExplicitCommand,
            cmd_seq: effect.command_seq,
            after_shown: Some(
                binding.after_shown_projection(&self.world.settlement.selection_scopes),
            ),
            feedback: None,
            recorded_fallback: None,
            recorded_fallback_via_other_output: false,
            stale_minimized_foreground: None,
            active_destination: None,
        };
        matches!(
            self.adjudicate_focus_changes(report, &pending, predecessor, reborrow_sink(&mut sink)),
            Some(FocusEvidenceVerdict::Superseded(_))
        )
    }

    /// Retire the retained focus request for an observed equality
    /// completion without granting another setter. Only the exact frozen
    /// tuple is spent; the pending warp is preserved exactly like the
    /// shared equality retirement path because the arrival point still
    /// awaits adapter spend.
    pub(crate) fn retire_observed_selection_focus(
        &mut self,
        effect: &OneShotEffect,
        report: &WorldReportV4,
    ) {
        let matches = self
            .world
            .focus
            .pending_focus
            .as_ref()
            .is_some_and(|pending| {
                pending.id == effect.id
                    && pending.window_id() == Some(&effect.target)
                    && pending.issued_revision == effect.issued_revision
            });
        if !matches {
            return;
        }
        let Some(pending) = self.world.focus.pending_focus.take() else {
            return;
        };
        if self.trace_enabled() {
            emit_pending_focus_trace(
                reborrow_sink(&mut self.diagnostics),
                report,
                self.world.staged.revision,
                &pending,
                "equality",
                "already-target",
            );
        }
        self.retain_active_arrival(pending);
    }

    fn retain_active_arrival(&mut self, mut pending: PendingFocus) {
        if let (Some(destination), Some(command_seq), FocusTarget::Window(window)) = (
            pending.active_destination.take(),
            pending.cmd_seq,
            pending.target,
        ) {
            self.world.focus.pending_active_candidate =
                Some(crate::world_focus_state::PendingActiveCandidate {
                    window,
                    destination,
                    command_seq,
                });
        }
    }

    /// Supersede the pending row for a newer focus decision of any cause
    /// (Q1/Q2 winner). A distinct newly qualifying event replaces the old
    /// slot; observing the same pending event again keeps the id. Callers
    /// resolve the new implicit subject from the execution-time cursor
    /// before calling, so supersession never erases the subject.
    pub(crate) fn note_focus_decision(
        &mut self,
        target: &WindowId,
        cause: FocusRequestCause,
        cmd_seq: Option<u64>,
        issuing_revision: u64,
    ) {
        // Hover freshness is decided by the producer: any hover effect that
        // reaches this slot is a fresh qualifying entry (continuous presence
        // over the pending target never mints), so it always remints even
        // for the same target. Other causes keep the id when observing the
        // same pending event again.
        let keep = cause != FocusRequestCause::FocusFollowsCursor
            && self
                .world
                .focus
                .pending_focus
                .as_ref()
                .is_some_and(|pending| {
                    pending.window_id() == Some(target)
                        && pending.cause == cause
                        && pending.cmd_seq == cmd_seq
                });
        if keep {
            return;
        }
        // Q1: any newer focus decision targeting another lifetime cancels
        // the retained warp before the homing lookup, so a decision that
        // cannot resolve still cancels. A same-lifetime decision (including
        // a fresh hover re-mint) never disturbs the pending warp.
        if self
            .world
            .focus
            .pending_warp
            .as_ref()
            .is_some_and(|warp| warp.target != *target)
        {
            self.world.focus.pending_warp = None;
        }
        let home = self
            .world
            .staged
            .homing
            .get(target)
            .cloned()
            .or_else(|| self.core_homing(target));
        let Some(home) = home else {
            return;
        };
        self.world.focus.detached_cursor_guards.remove(&home.output);
        let active_destination = self
            .scratch
            .active_focus_destination
            .take()
            .filter(|(seq, _, _)| cmd_seq == Some(*seq))
            .map(|(_, _, home)| home);
        self.world.focus.pending_focus = Some(PendingFocus {
            id: format!("focus-{issuing_revision}"),
            target: FocusTarget::Window(target.clone()),
            output: home.output.clone(),
            workspace: home.workspace.0.clone(),
            issued_revision: issuing_revision,
            cause,
            cmd_seq,
            after_shown: None,
            feedback: None,
            recorded_fallback: None,
            recorded_fallback_via_other_output: false,
            stale_minimized_foreground: None,
            active_destination,
        });
    }

    /// Run-level winner pass: partition one-shot focus effects into
    /// candidates, keep the single latest-only winner under Q2 precedence
    /// (explicit-command, then automatic-admission, then the newly minted
    /// positive-close, then focus-follows-cursor), advance the
    /// execution-time cursor for the winner, and supersede the retained
    /// slot for a distinct new decision. Only candidates arising in THIS
    /// report compete: an unchanged old positive-close slot never outranks
    /// a genuinely new hover; with no newer candidate the live retained
    /// request survives unchanged (same id, same issuing revision). Within
    /// one cause the latest candidate in effect order wins. Focus carriers
    /// pass through untouched: the selection freeze below must still see
    /// them, and only the wire publication strips focus (focus never
    /// publishes on the v4 wire).
    pub(crate) fn drain_focus_candidates(
        &mut self,
        effects: Vec<crate::world_report::OneShotEffect>,
        held_scopes: &std::collections::BTreeSet<DomainKey>,
        issuing_revision: u64,
    ) -> Vec<crate::world_report::OneShotEffect> {
        use crate::world_report::{EffectCause, EffectKind};
        let mut explicit: Vec<crate::world_report::OneShotEffect> = Vec::new();
        let mut admission: Vec<crate::world_report::OneShotEffect> = Vec::new();
        let mut hover: Vec<crate::world_report::OneShotEffect> = Vec::new();
        for effect in &effects {
            if effect.kind != EffectKind::Focus {
                continue;
            }
            match effect.cause {
                EffectCause::ExplicitCommand => explicit.push(effect.clone()),
                EffectCause::AutomaticAdmission => admission.push(effect.clone()),
                EffectCause::FocusFollowsCursor => hover.push(effect.clone()),
            }
        }
        // Only a close minted by THIS report's freeze competes: a pending
        // row whose issuing revision predates this report is retained state,
        // never a same-report candidate.
        let fresh_close: Option<(FocusRequestCause, Option<u64>, WindowId)> =
            self.world.focus.pending_focus.as_ref().and_then(|pending| {
                if pending.cause == FocusRequestCause::PositiveClose
                    && pending.issued_revision == issuing_revision
                {
                    pending
                        .window_id()
                        .map(|target| (pending.cause, pending.cmd_seq, target.clone()))
                } else {
                    None
                }
            });
        let winner: Option<(FocusRequestCause, Option<u64>, WindowId)> = explicit
            .last()
            .map(|effect| {
                (
                    FocusRequestCause::ExplicitCommand,
                    effect.command_seq,
                    effect.target.clone(),
                )
            })
            .or_else(|| {
                admission.last().map(|effect| {
                    (
                        FocusRequestCause::AutomaticAdmission,
                        None,
                        effect.target.clone(),
                    )
                })
            })
            .or(fresh_close)
            .or_else(|| {
                hover.last().map(|effect| {
                    (
                        FocusRequestCause::FocusFollowsCursor,
                        None,
                        effect.target.clone(),
                    )
                })
            });
        if let Some((cause, cmd_seq, target)) = winner {
            let _ = self.record_canonical(&target, held_scopes, false);
            self.note_focus_decision(&target, cause, cmd_seq, issuing_revision);
        }
        effects
    }

    /// Copy the frozen `afterShown` projection into the winning explicit
    /// request from its retained selection binding. The primary freeze
    /// happens at the same selection freeze that builds the binding (see
    /// `freeze_one_selection`); this publish-time copy is only a fallback
    /// for bindings frozen before the focus winner was known. It projects
    /// the binding's exact frozen state, never a parallel approximation
    /// from publication rows and never truncated: the binding members are
    /// already exact, so no cap applies here. Only selection-backed
    /// explicit-command requests gain dependencies (a binding whose parent
    /// operation and focus match the winner); direct/directional explicit
    /// focus and every other cause keep `None`. Native-free bindings carry
    /// empty `views` (no native view obligation); host-owned bindings
    /// carry their frozen native view targets. Re-emission never changes
    /// the frozen set: a request that already carries one keeps it, and
    /// parent settlement cannot erase the copy.
    pub(crate) fn freeze_focus_after_shown(&mut self) {
        let Some(pending) = self.world.focus.pending_focus.clone() else {
            return;
        };
        if pending.cause != FocusRequestCause::ExplicitCommand
            || pending.after_shown.is_some()
            || pending.is_clear()
        {
            return;
        }
        let Some(cmd_seq) = pending.cmd_seq else {
            return;
        };
        let Some(binding) = self
            .world
            .settlement
            .retained_selection
            .values()
            .find(|binding| {
                binding.effect.as_ref().is_some_and(|effect| {
                    effect.command_seq == Some(cmd_seq)
                        && pending.window_id() == Some(&effect.target)
                })
            })
            .cloned()
        else {
            return;
        };
        if let Some(slot) = self.world.focus.pending_focus.as_mut() {
            slot.after_shown =
                Some(binding.after_shown_projection(&self.world.settlement.selection_scopes));
            // Pub-time fallback for a slot minted only after its binding
            // froze: the activation scope follows the target member's
            // frozen post-layout home as the projection does, never the
            // aggregate selected home in `binding.home` nor the staged
            // home read at mint. If no member row exists, preserve the
            // slot's prior home.
            let target_home = pending.window_id().and_then(|target| {
                binding
                    .members
                    .iter()
                    .find(|member| member.window == *target)
                    .map(|member| member.home.clone())
            });
            if let Some(home) = target_home {
                slot.output = home.output.clone();
                slot.workspace = home.workspace.0.clone();
            }
        }
    }

    /// Post-convergence eligibility before publication, cause-appropriate:
    /// every cause requires the target to still home in the frozen scope,
    /// while the automatic-focus fences apply only to the automatic lanes
    /// (admission, hover, positive-close).
    /// Explicit command focus keeps its automatic-focus exemptions: awaited
    /// selection holds stay holds under their own rules instead of
    /// retiring the request, and sibling/game/gesture vetoes never cancel
    /// an explicit decision. Independent safety (target loss, exclusion)
    /// still retires every cause. An unsafe frozen winner authorizes no
    /// alternate search or request; unrelated survivor geometry still
    /// reflows independently through the sweep.
    pub(crate) fn validate_pending_focus(&mut self) {
        let Some(pending) = self.world.focus.pending_focus.clone() else {
            return;
        };
        let source = DomainKey {
            output: pending.output.clone(),
            workspace: WorkspaceId(pending.workspace.clone()),
        };
        // A request frozen to an output this report no longer shows
        // (unplugged) can never complete there; retained membership
        // and homing still name it until finish-time reconcile. A
        // held output is still connected with an unusable report:
        // its absence from the valid screens is unproven, so it
        // must not retire the request.
        if !self
            .world
            .staged
            .screens
            .iter()
            .any(|screen| screen.output == pending.output)
            && !self
                .world
                .staged
                .held_screens
                .iter()
                .any(|held| held.output == pending.output)
        {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
            return;
        }
        // A clear names no window. Its scope must still be readable
        // and unheld with no non-minimised members. Publication also
        // requires a clear-capable host and a known foreground.
        if pending.is_clear() {
            // A retained positive-close clear must never publish over a
            // focused fullscreen game now on the request's output (an
            // unplug can displace the game here after the clear minted
            // over it on another display). It survives only while the
            // focused game's explicit current fact output is a
            // different output this report shows or holds. Retained
            // homing/membership behind an unknown fact output is not
            // proof of another display.
            if pending.cause == FocusRequestCause::PositiveClose
                && (crate::world_cursor::cursor_game_paused(self)
                    || self.focused_held_without_fact(&WindowId(
                        self.world.staged.observation.focused_global.clone(),
                    )))
            {
                let focused = WindowId(self.world.staged.observation.focused_global.clone());
                if !self.fullscreen_proven_other_live_output(&focused, &pending.output) {
                    self.world.focus.pending_focus = None;
                    self.world.focus.logical_focus_cursor = self.observed_focus_subject();
                    return;
                }
            }
            let foreground_known = self.world.staged.observation.foreground_known;
            let still_empty = self
                .world
                .staged
                .domains
                .iter()
                .find(|domain| domain.key == source)
                .is_some_and(|domain| {
                    domain.readable
                        && domain.windows.iter().all(|window| {
                            self.world
                                .staged
                                .facts
                                .get(&window.window)
                                .is_some_and(|fact| fact.minimized == Some(true))
                        })
                })
                && !self.world.hold_reasons.contains_key(&source);
            if !self.clear_focus_capable() || !foreground_known || !still_empty {
                self.world.focus.pending_focus = None;
                self.world.focus.logical_focus_cursor = if foreground_known {
                    self.observed_focus_subject()
                } else {
                    None
                };
            }
            return;
        }
        let Some(target_window) = pending.window_id().cloned() else {
            return;
        };
        // This report's staged homing first, then retained
        // membership. Retained membership alone must not keep the
        // request when this report proves the target left its
        // frozen scope (reconcile only runs at finish, so
        // membership still names the old home). The committed-home
        // map is not consulted: a follow freeze scopes the pending
        // at the mover's origin, where homing - not the committed
        // destination - is the truth. One exception: a member of an in-flight transfer
        // (migration or send-follow) whose target is the frozen
        // scope is deliberately held at the flight source by
        // logical homing until arrival, while its membership
        // already committed to the flight target - that request is
        // live, not dead. PositiveClose keeps its
        // frozen retained-source strictness on top of the precedence:
        // retained membership must still name the scope.
        let core_ok = self.core_homing(&target_window).as_ref() == Some(&source);
        let effective = self.world.staged.homing.get(&target_window);
        // The flight shield only covers a member deliberately held at
        // the flight source until arrival: staged homing must be
        // unobserved, the frozen scope, or that flight's source. A
        // third-place receipt stays dead even while settlement keeps
        // the flight for its own reasons. A source output absent from
        // both the shown screens and the held screens is displacement,
        // not a native move: the member's survivor homing is expected
        // there, so the shield keeps its request. A held flight gets
        // no such shelter: its member readable at a third place is
        // dead, whatever the host's visibility capability.
        let flight_holds = self.world.settlement.retained.iter().any(|flight| {
            flight.target.target_output == pending.output
                && flight.target.target_workspace == pending.workspace
                && (flight.members.iter().any(|member| member == &target_window)
                    || matches!(
                        &flight.target.kind,
                        crate::world_report::TransferKind::Window(subject)
                            if subject == &target_window
                    ))
                && effective.is_none_or(|home| {
                    home == &source
                        || (home.output == flight.source_output
                            && home.workspace.0 == flight.source_workspace)
                        || (!flight.target.held
                            && !self
                                .world
                                .staged
                                .screens
                                .iter()
                                .any(|screen| screen.output == flight.source_output)
                            && !self
                                .world
                                .staged
                                .held_screens
                                .iter()
                                .any(|held| held.output == flight.source_output))
                })
        });
        let homing_ok = if flight_holds && core_ok {
            true
        } else {
            match effective {
                Some(home) => {
                    home == &source
                        && (pending.cause != FocusRequestCause::PositiveClose || core_ok)
                }
                None => core_ok,
            }
        };
        if !homing_ok {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
            return;
        }
        if self.world.staged.excluded.contains(&target_window) {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
            return;
        }
        // No focus request on any route names a window core knows is
        // minimised (D9): explicit grants included. The workspace
        // selection that carried the grant still stands (views and the
        // retained selection are separate state); only the naming of
        // the minimised window is retired, never an implicit
        // unminimise.
        if self
            .world
            .staged
            .facts
            .get(&target_window)
            .is_some_and(|fact| fact.minimized == Some(true))
        {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
            return;
        }
        // Explicit decisions carry their own view/arrival authority through
        // the existing selection dependency, never through this automatic
        // predicate: only target loss, exclusion, and the report-order
        // settlement above retire them.
        if pending.cause == FocusRequestCause::ExplicitCommand {
            return;
        }
        let readable = self
            .world
            .staged
            .domains
            .iter()
            .find(|domain| domain.key == source)
            .is_some_and(|domain| domain.readable);
        if !readable || self.world.hold_reasons.contains_key(&source) {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
            return;
        }
        if let Some(fact) = self.world.staged.facts.get(&target_window)
            && (fact.minimized == Some(true)
                || fact.host_hidden == Some(true)
                || fact.fullscreen == Some(true))
        {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
            return;
        }
        // Normative automatic target restrictions: never a sticky target,
        // and (outside the positive-close lane) an ordinary float never
        // carries maximized (fullscreen is already fenced above). The
        // maximized veto rides the float exception only: a maximized
        // tiled target stays eligible, explicit decisions keep their
        // exemption above, and a maximised ordinary float is an eligible
        // positive-close survivor.
        if self.derived_for(&target_window).sticky
            || self
                .world
                .staged
                .facts
                .get(&target_window)
                .is_some_and(|fact| fact.sticky == Some(true))
        {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
            return;
        }
        if pending.cause != FocusRequestCause::PositiveClose
            && self.derived_for(&target_window).floating
            && (self.derived_for(&target_window).overlay_maximized
                || self
                    .world
                    .staged
                    .facts
                    .get(&target_window)
                    .is_some_and(|fact| fact.maximized == Some(true)))
        {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
            return;
        }
        // Existing automatic-focus vetoes, never broader candidate search:
        // classified hide/hold/exclusion, the unexplained fit-excluded
        // game/overlay shape (ordinary floats stay eligible), floating
        // output scopes, a fullscreen/maximized sibling owning native
        // activation, the focused-fullscreen-game pause, and the gesture
        // barrier all fence the frozen automatic winner like any automatic
        // focus.
        let derived = self.derived_for(&target_window);
        if derived.hidden || derived.hold || derived.excluded {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
            return;
        }
        if derived.fit_excluded
            && !derived.floating
            && !derived.overlay_fullscreen
            && !derived.overlay_maximized
        {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
            return;
        }
        // Floating-mode workspaces are adapter-owned for membership and
        // geometry, but the positive-close rule covers every focused
        // close: a close survivor there freezes and publishes like any
        // other (the readability, fact, sticky, sibling, game and
        // intent fences above and below still apply). Admission and
        // hover grants on floating scopes stay retired here.
        if pending.cause != FocusRequestCause::PositiveClose
            && self.world.floating_scopes.contains(&source)
        {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
            return;
        }
        // A fullscreen sibling always fences automatic focus. A merely
        // maximised sibling fences admission/hover newcomers, but never
        // the positive-close correction: the approved rule excludes
        // only minimised, fullscreen and sticky survivors.
        let sibling_protected = self.world.staged.domains.iter().any(|domain| {
            domain.key == source
                && domain.windows.iter().any(|window| {
                    window.window != target_window
                        && (window.fullscreen
                            || (window.maximized
                                && pending.cause != FocusRequestCause::PositiveClose))
                        && (self.retained_detached_home(&window.window).is_none()
                            || self.window_detached_surface_displayed(&window.window))
                })
        });
        if sibling_protected {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
            return;
        }
        // Focused float/sticky ownership: no automatic winner activates
        // over a different focused floating/sticky window. Explicit
        // decisions keep their exemption above; positive-close winners
        // can only reach here past the same-report fallback fence and
        // hover winners past the producer gate, so this retained
        // revalidation never authorizes a second mechanism. The one
        // exception is a positive-close correction whose focused
        // float/sticky IS the exact host fallback recorded at
        // freeze time: the freeze minted it precisely because the host
        // jumped displays to that window, or landed on an eligible
        // ordinary float on the same display, and any same-output
        // gaming fence was already applied there. Any other focused
        // float/sticky, including one arriving in a later report,
        // keeps the fence.
        if !self.world.staged.observation.focused_global.is_empty()
            && self.world.staged.observation.focused_global != target_window.0
        {
            let focused = WindowId(self.world.staged.observation.focused_global.clone());
            let shape = self.derived_for(&focused);
            let focused_is_recorded_fallback = pending.recorded_fallback.as_ref() == Some(&focused);
            if (shape.floating || shape.sticky) && !focused_is_recorded_fallback {
                self.world.focus.pending_focus = None;
                self.world.focus.logical_focus_cursor = self.observed_focus_subject();
                return;
            }
        }
        // The focused-fullscreen-game pause fences automatic focus, with
        // one narrow exemption: a positive-close correction whose
        // recorded host fallback IS this focused fullscreen window, was
        // recorded through a proven other-output jump at freeze time
        // (`recorded_fallback_via_other_output`), AND still resolves
        // (shared output resolution) to an output other than the
        // request's own. A same-display recorded fallback (e.g. an
        // ordinary float recorded at freeze) keeps the fence even if
        // it later moves cross-display or turns fullscreen, as does a
        // cross-output fallback that has since moved to the request's
        // display or no longer resolves to a proven live/held other
        // output. The float/sticky ownership exemption above is
        // unchanged and still covers the same-display float case.
        let focused_window = WindowId(self.world.staged.observation.focused_global.clone());
        let proven_other_output_recorded_fallback = pending.recorded_fallback_via_other_output
            && pending.recorded_fallback.as_ref() == Some(&focused_window)
            && self.fullscreen_proven_other_live_output(&focused_window, &pending.output);
        if pending.cause == FocusRequestCause::PositiveClose
            && focused_window != target_window
            && self.focused_held_without_fact(&focused_window)
        {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
            return;
        }
        if !proven_other_output_recorded_fallback && crate::world_cursor::cursor_game_paused(self) {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
            return;
        }
        if self.world.staged.gesture_barrier {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
        }
    }

    /// Current retained focus request for the reply lane, if any.
    pub(crate) fn pending_focus_request(&self) -> Option<FocusRequest> {
        self.world
            .focus
            .pending_focus
            .as_ref()
            .map(PendingFocus::as_request)
    }
}
