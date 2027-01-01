//! Core-owned focus-follows-cursor and cursor-warp (stage 4b).
//!
//! The adapter reports one cursor sample plus the normalized cursor-hit
//! managed lifetime per report; the core owns every focus/warp decision.
//! The hit is the only pointer window: the core never guesses stacking by
//! rectangle overlap or token order, so hidden snapshots, non-current
//! views, foreign pixels, and genuine overlaps cannot win. Eligibility
//! still requires the core's current logical view plus visible staged
//! membership. Both lanes pause under a focused fullscreen game,
//! incomplete inventory, and gesture barriers.

use crate::world_transaction::WorldTransaction;
use std::collections::BTreeSet;

use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::session::DomainKey;
use crate::world_report::{EffectCause, EffectKind, OneShotEffect, WarpRequest, WindowDesire};

/// Core-retained cursor-warp request: the frozen tuple of the one pending
/// warp. Every field is immutable once minted, so a later publication
/// re-emits the identical request while nothing changes; a retired or
/// cleared id is never reused. Internal only: the wire shape is
/// [`WarpRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingWarp {
    pub(crate) id: String,
    pub(crate) target: WindowId,
    pub(crate) revision: u64,
    pub(crate) output: OutputId,
    pub(crate) workspace: WorkspaceId,
    pub(crate) point: (i32, i32),
    pub(crate) pointer_baseline: Option<u64>,
}

impl PendingWarp {
    pub(crate) fn request(&self) -> WarpRequest {
        WarpRequest {
            id: self.id.clone(),
            target: self.target.clone(),
            revision: self.revision,
            output: self.output.clone(),
            workspace: self.workspace.clone(),
            point: self.point,
            pointer_baseline: self.pointer_baseline,
        }
    }
}

/// Whether the staged observation runs under a focused fullscreen game
/// pause: the staged focused lifetime names a staged fact that is
/// fullscreen. Normalized staged facts only. Under the pause no
/// focus-follows effect mints and no warp point publishes.
pub(crate) fn cursor_game_paused(engine: &WorldTransaction<'_>) -> bool {
    cursor_game_paused_in(&engine.world.staged)
}

/// Read-only form of [`cursor_game_paused`] over the retained staged report,
/// for adapter live-state readers that hold no transaction (the pause is a
/// pure predicate over the latest accepted observation and facts).
pub(crate) fn cursor_game_paused_in(staged: &crate::world_staged::StagedReport) -> bool {
    if staged.observation.focused_global.is_empty() {
        return false;
    }
    let focused = WindowId(staged.observation.focused_global.clone());
    staged
        .facts
        .get(&focused)
        .is_some_and(|fact| fact.fullscreen == Some(true))
}

/// Whether one staged window is focus-eligible for hover coupling: homed to
/// a readable unheld non-floating scope, with no unexplained fit exclusion
/// (ordinary floats stay eligible for admission, never for hover), and never
/// a fullscreen, sticky, floating, or excluded target per the normative
/// automatic restrictions.
fn hover_eligible(
    engine: &WorldTransaction<'_>,
    held_scopes: &BTreeSet<DomainKey>,
    home: &DomainKey,
    window: &WindowId,
) -> bool {
    if held_scopes.contains(home) {
        return false;
    }
    if engine.world.floating_scopes.contains(home) {
        return false;
    }
    if !engine
        .world
        .staged
        .domains
        .iter()
        .any(|domain| domain.key == *home && domain.readable)
    {
        return false;
    }
    let derived = engine.derived_for(window);
    if derived.hidden || derived.hold || derived.excluded {
        return false;
    }
    // Normative automatic target restrictions: hover never targets
    // floating, sticky, or fullscreen victims. Admission alone keeps its
    // ordinary-float exception; hover gains none.
    if derived.floating || derived.sticky || derived.overlay_fullscreen {
        return false;
    }
    // Unexplained fit-excluded newcomers never take automatic focus
    // (same rule as admission intent): ordinary floats stay eligible.
    if derived.fit_excluded
        && !derived.floating
        && !derived.overlay_fullscreen
        && !derived.overlay_maximized
    {
        return false;
    }
    true
}

/// Pointer window for the staged observation: the staged normalized
/// cursor-hit managed lifetime, gated by the core's own eligibility and
/// current view. The hit is adapter-observed native truth (which topmost
/// managed window is actually under the cursor); the core never re-derives
/// it from rectangles, so hidden snapshots, non-current views, foreign
/// pixels, and overlapping floats cannot win by geometry or token order. An
/// absent hit, a hit outside visible staged membership of the retained
/// view, or an ineligible hit mints nothing.
fn hover_candidate(
    engine: &WorldTransaction<'_>,
    held_scopes: &BTreeSet<DomainKey>,
) -> Option<WindowId> {
    let hit = engine.world.staged.observation.cursor_hit.clone()?;
    let fact = engine.world.staged.facts.get(&hit)?;
    if fact.minimized == Some(true) {
        return None;
    }
    // Normative automatic target restrictions: hover never targets
    // fullscreen, sticky, or host-hidden victims, even when classification
    // lags. Admission alone keeps its ordinary-float path.
    if fact.fullscreen == Some(true) || fact.sticky == Some(true) || fact.host_hidden == Some(true)
    {
        return None;
    }
    let home = engine.world.staged.homing.get(&hit)?.clone();
    // Current-view gate: only the retained logical view of the hit
    // window's output is actually shown.
    if engine
        .world
        .workspace
        .views
        .get(&home.output.0)
        .is_none_or(|view| *view != home.workspace.0)
    {
        return None;
    }
    if !hover_eligible(engine, held_scopes, &home, &hit) {
        return None;
    }
    // Visible staged membership: the hit must ride the tiled carriers of
    // its home domain. Float exceptions never authorize hover: admission
    // alone keeps the ordinary-float path, and broadening hover to floats
    // or overlays would violate the normative automatic restrictions.
    // Minimized, unreadable, and unhomed lifetimes never match, whatever
    // the adapter reported.
    let domain = engine
        .world
        .staged
        .domains
        .iter()
        .find(|domain| domain.key == home)?;
    let tiled = domain.windows.iter().any(|window| window.window == hit);
    if tiled { Some(hit) } else { None }
}

/// Push one focus-follows-cursor effect unless a stronger focus effect was
/// already minted for this staged observation (fresh admission or an explicit
/// command focus). Runs after command execution on the final staged state, so
/// hover resolves against committed rings/views.
pub(crate) fn maybe_push_focus_follows(
    engine: &mut WorldTransaction<'_>,
    held_scopes: &BTreeSet<DomainKey>,
    effects: &mut Vec<OneShotEffect>,
) {
    // A same-batch empty keyboard selection owns the subject with no
    // window until a later focus effect supersedes it.
    if engine.scratch.empty_selection_focus_decision {
        return;
    }
    if effects
        .iter()
        .any(|effect| effect.kind == EffectKind::Focus)
    {
        return;
    }
    if let Some(follow) = engine.take_focus_follows(held_scopes) {
        // The hover advances the execution-time cursor tentatively so a
        // later command in the same batch resolves its implicit subject
        // from post-hover core state, but canonical recording (workspace
        // slot and close-focus recency) waits for the winner pass: only
        // the winning candidate is recorded there, so a hover superseded
        // by an explicit/admission decision in this report never enters
        // the recency order. The cursor advances only when the target
        // would record canonically (the old refusal path cleared it):
        // a staged carrier that is not yet a validated layout member
        // must not become the implicit subject of a later command, and
        // never the previous cursor either: a refused record clears it
        // unless it already names the target, exactly as the shared
        // canonical refusal paths do.
        if engine.canonical_recordable(&follow.target, held_scopes) {
            engine.world.focus.logical_focus_cursor = Some(follow.target.clone());
        } else if engine.world.focus.logical_focus_cursor.as_ref() != Some(&follow.target) {
            engine.world.focus.logical_focus_cursor = None;
        }
        effects.push(follow);
    }
}

impl WorldTransaction<'_> {
    /// One focus-follows-cursor effect for this staged observation, if any.
    /// Mints only when the setting is on, the inventory is complete, the normalized
    /// cursor hit names an eligible hover target, no game/gesture pause
    /// holds, no stronger focus effect was minted for this observation (the
    /// caller gates on that), the hovered window differs from the observed
    /// focus, the cursor moved since the previous accepted observation
    /// and the hover target differs from the previous accepted
    /// report's raw cursor hit (a genuine pointer entry into the
    /// window). The preceding hit advances on every accepted report
    /// at ingestion, regardless of stronger effects, pauses, or
    /// eligibility, so a static or same-window-moving cursor never
    /// re-steals focus after a keyboard command moves focus elsewhere.
    /// The `ffc-<token>` id scopes at-most-once per hover
    /// target: the adapter spent fence drops repeats, and arrival (focus
    /// catching up to hover) stops minting. The token is the first
    /// automatic-focus candidate's issuing revision interned per live
    /// lifetime (see [`crate::world_focus`]), not necessarily the first
    /// emitted effect revision, reused across hover transitions and
    /// observations, never the window spelling.
    pub(crate) fn take_focus_follows(
        &mut self,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Option<OneShotEffect> {
        if !self.connection.focus_follows_cursor_setting() {
            return None;
        }
        if !self.world.staged.observation.inventory_complete {
            return None;
        }
        if cursor_game_paused(self) {
            return None;
        }
        if self.world.staged.gesture_barrier || self.world.gesture.retained.is_some() {
            return None;
        }
        // No eligible hover candidate: nothing mints. Departure needs
        // no memory clear here - the preceding-hit pair advances at
        // ingestion on every accepted report, so the next report's
        // transition compares against this report's raw hit (empty or
        // ineligible token included) and a later return is a fresh
        // entry on sampled evidence alone.
        let hovered = hover_candidate(self, held_scopes)?;
        // Focused float/sticky ownership: never steal toward the hover
        // target while native foreground names a different floating or
        // sticky window. The preceding hit still advances at
        // ingestion, so a static cursor never re-steals once the
        // foreground clears.
        if !self.world.staged.observation.focused_global.is_empty()
            && self.world.staged.observation.focused_global != hovered.0
        {
            let focused = WindowId(self.world.staged.observation.focused_global.clone());
            let shape = self.derived_for(&focused);
            if shape.floating || shape.sticky {
                return None;
            }
        }
        if hovered.0 == self.world.staged.observation.focused_global {
            return None;
        }
        // Crossing only: the hover target differs from the previous
        // accepted report's raw cursor hit and the cursor moved since
        // that report. Same-window motion after a keyboard focus
        // change away never reclaims focus, and a new hit under a
        // static cursor (content arriving under a resting pointer)
        // is not an entry. On an adapter that rides the truthful hit,
        // an entry in a capture that never reached core also still
        // counts, because the previous accepted observation still
        // names the pre-entry point and hit. A departure and return
        // with no accepted report between them is indistinguishable
        // from same-window motion and mints nothing (accepted
        // sampling limit).
        let moved = self.world.staged.observation.cursor != self.world.focus.prev_cursor;
        let transitioned = self.world.focus.prev_cursor_hit.as_ref() != Some(&hovered);
        if !moved || !transitioned {
            return None;
        }
        let token = self.automatic_focus_token(&hovered);
        Some(OneShotEffect {
            id: format!("ffc-{token}"),
            kind: EffectKind::Focus,
            target: hovered,
            issued_revision: self.world.state_revision + 1,
            cause: EffectCause::FocusFollowsCursor,
            command_seq: None,
            await_shown: false,
        })
    }

    pub(crate) fn sample_active_output(&mut self) {
        let ctx = crate::world_engine::RawRouting::from_staged(&self.world.staged);
        let current = self.fresh_cursor_output(&ctx);
        let point = ctx.cursor;
        let removed = self
            .world
            .focus
            .active_output
            .as_ref()
            .is_some_and(|active| !ctx.output_present(active));
        let dropped_target = self
            .world
            .focus
            .pending_focus
            .as_ref()
            .is_some_and(|pending| {
                pending
                    .active_destination
                    .as_ref()
                    .is_some_and(|home| !ctx.output_present(&home.output))
                    || (self.world.staged.observation.inventory_complete
                        && pending.window_id().is_some_and(|window| {
                            !self.world.staged.facts.contains_key(window)
                                && !self
                                    .world
                                    .staged
                                    .held_windows
                                    .iter()
                                    .any(|held| &held.window == window)
                        }))
            });
        let focus = &mut self.world.focus;
        if dropped_target && let Some(pending) = &mut focus.pending_focus {
            pending.active_destination = None;
        }
        if removed {
            focus.active_output = current.clone();
            focus.prev_pointer_output = None;
            focus.prev_pointer_point = None;
        }
        if let Some(current) = current {
            let crossed = focus
                .prev_pointer_output
                .as_ref()
                .is_some_and(|previous| *previous != current && focus.prev_pointer_point != point);
            if crossed || focus.prev_pointer_output.is_none() {
                focus.active_output = Some(current.clone());
            }
            if crossed {
                focus.pending_active_candidate = None;
                if let Some(pending) = &mut focus.pending_focus {
                    pending.active_destination = None;
                }
            }
            focus.prev_pointer_output = Some(current);
            focus.prev_pointer_point = point;
        }
    }

    /// Check observed membership after transfer settlement, before fresh placement.
    pub(crate) fn settle_active_output_candidate(&mut self, prior_focus: Option<&WindowId>) {
        let Some(candidate) = self.world.focus.pending_active_candidate.take() else {
            return;
        };
        let staged = &self.world.staged;
        let observation = &staged.observation;
        let window = &candidate.window;
        let output = &candidate.destination.output;
        let held = staged.held_windows.iter().any(|row| &row.window == window);
        let fact = staged.facts.get(window);
        let screen = self.screen_complete(output);
        let foreground_is_target =
            observation.foreground_known && observation.focused_global == window.0;
        if staged.closes.contains(window)
            || staged.excluded.contains(window)
            || (observation.inventory_complete && !held && fact.is_none())
            || !crate::world_engine::RawRouting::from_staged(staged).output_present(output)
            || (observation.foreground_known
                && !foreground_is_target
                && prior_focus.map_or("", |prior| prior.0.as_str()) != observation.focused_global)
        {
            return;
        }
        if foreground_is_target
            && observation.inventory_complete
            && !held
            && screen == Some(true)
            && fact.is_some_and(|fact| {
                fact.output.as_ref() == Some(output)
                    && (!self.connection.host_owned_workspace_domains()
                        || (self
                            .connection
                            .capabilities
                            .as_ref()
                            .is_some_and(|caps| caps.native_sticky)
                            && fact.sticky == Some(true))
                        || self.effective_logical_receipt(fact).as_deref()
                            == Some(&candidate.destination.workspace.0))
            })
            && !self.world.settlement.retained.iter().any(|transfer| {
                transfer.command_seq == Some(candidate.command_seq)
                    && &transfer.target.target_output == output
            })
        {
            if self.world.focus.active_output.is_some() {
                self.world.focus.active_output = Some(candidate.destination.output);
            }
        } else {
            self.world.focus.pending_active_candidate = Some(candidate);
        }
    }

    pub(crate) fn cancel_active_arrival(&mut self, command_seq: Option<u64>) {
        if self
            .world
            .focus
            .pending_active_candidate
            .as_ref()
            .is_some_and(|candidate| Some(candidate.command_seq) == command_seq)
        {
            self.world.focus.pending_active_candidate = None;
        }
        if let Some(pending) = &mut self.world.focus.pending_focus
            && pending.cmd_seq == command_seq
        {
            pending.active_destination = None;
        }
    }

    /// Retained cursor-warp request for this publish, if any (cross-output
    /// only). Independent of the focus row: a satisfied focus may clear
    /// while the warp still awaits adapter spend or a final retry.
    ///
    /// One request at most. It mints only from the winning validated
    /// `pending_focus` when that decision is fresh this report
    /// (`issued_revision == issuing_revision`): the focused target's
    /// effective-frame centre clamped into its work area. Focus effects
    /// never mint, supersede, or choose the target, so a losing same-report
    /// effect cannot veto or retarget the validated winner.
    ///
    /// Once minted it is retained byte-identically (same `id`, revision,
    /// point) across observation-only replies, unresolved focus, applied
    /// feedback, and a legitimately moving target frame (the frozen point
    /// never recenters). It clears before publication on a paused/disabled
    /// lane, newer or unknown pointer activity (Q2), a validated focus
    /// decision for another lifetime (Q1), target departure or rehoming,
    /// an unreadable frame, a held destination, or a cursor already on the
    /// pending output. It retires exactly when the adapter reports the
    /// matching id spent; a different spent id does nothing.
    pub(crate) fn warp_for_publish(
        &mut self,
        windows: &[WindowDesire],
        held_scopes: &BTreeSet<DomainKey>,
        issuing_revision: u64,
    ) -> Option<WarpRequest> {
        // Retire exactly on the adapter's spend acknowledgement for this
        // exact id, before any retention or mint gate: a spent request is
        // never published again.
        let spent_now = self.world.focus.pending_warp.as_ref().is_some_and(|warp| {
            self.world.staged.observation.warp_spent.as_deref() == Some(warp.id.as_str())
        });
        if spent_now {
            self.world.focus.pending_warp = None;
        }
        if self.world.focus.pending_warp.is_some() {
            // Q2: genuine newer pointer activity (or an unreadable witness)
            // cancels the pending warp before publication. Do not return:
            // a fresh decision in this same report may still mint a new
            // request at the new baseline.
            let same_pointer = {
                let activity = self.world.staged.observation.pointer_activity;
                let baseline = self
                    .world
                    .focus
                    .pending_warp
                    .as_ref()
                    .and_then(|warp| warp.pointer_baseline);
                matches!((activity, baseline), (Some(a), Some(b)) if a == b)
            };
            if !same_pointer {
                self.world.focus.pending_warp = None;
            }
        }
        if self.world.focus.pending_warp.is_some() {
            // Q1: a validated focus decision for another lifetime
            // supersedes the pending warp; a same-target decision keeps the
            // frozen tuple for identity-preserving retention.
            let superseded = self
                .world
                .focus
                .pending_focus
                .as_ref()
                .is_some_and(|pending| {
                    self.world
                        .focus
                        .pending_warp
                        .as_ref()
                        .is_some_and(|warp| pending.window_id() != Some(&warp.target))
                });
            if superseded {
                self.world.focus.pending_warp = None;
            }
        }
        if self.world.focus.pending_warp.is_some() {
            if self.pending_warp_retains(windows, held_scopes) {
                return self
                    .world
                    .focus
                    .pending_warp
                    .as_ref()
                    .map(PendingWarp::request);
            }
            self.world.focus.pending_warp = None;
        }
        self.mint_warp(windows, held_scopes, issuing_revision)
    }

    /// Whether the shared warp lane gates currently allow a request at all:
    /// setting plus host capability, complete inventory, and no game or
    /// gesture pause.
    fn cursor_warp_available(&self) -> bool {
        self.connection.cursor_warp_setting()
            && self.world.staged.observation.inventory_complete
            && !cursor_game_paused(self)
            && !self.world.staged.gesture_barrier
            && self.world.gesture.retained.is_none()
    }

    /// Cursor output from the staged full-screen rectangles, if the cursor
    /// point lands on one.
    fn cursor_output_at(&self, cursor: (i32, i32)) -> Option<OutputId> {
        let screens: Vec<(OutputId, crate::geometry::Rect)> = self
            .world
            .staged
            .screens
            .iter()
            .filter_map(|screen| screen.full_rect.map(|rect| (screen.output.clone(), rect)))
            .collect();
        crate::cursor_targeting::output_at_cursor(&screens, cursor)
    }

    /// Whether the one retained warp may still publish unchanged. Reads the
    /// freshly published rows and current staged facts only; never
    /// recenters the frozen point when the target frame moves.
    fn pending_warp_retains(
        &self,
        windows: &[WindowDesire],
        held_scopes: &BTreeSet<DomainKey>,
    ) -> bool {
        if !self.cursor_warp_available() {
            return false;
        }
        let Some(pending) = self.world.focus.pending_warp.as_ref() else {
            return false;
        };
        let same_pointer = matches!(
            (
                self.world.staged.observation.pointer_activity,
                pending.pointer_baseline
            ),
            (Some(a), Some(b)) if a == b
        );
        if !same_pointer {
            return false;
        }
        // Target departure, rehoming, or an unreadable frame clears: the
        // point would no longer describe a carried destination.
        let Some(row) = windows.iter().find(|row| row.lifetime == pending.target) else {
            return false;
        };
        if row.output != pending.output || row.workspace != pending.workspace.0 {
            return false;
        }
        if row.effective_frame.is_none() {
            return false;
        }
        if held_scopes.contains(&DomainKey {
            output: pending.output.clone(),
            workspace: pending.workspace.clone(),
        }) {
            return false;
        }
        // Never publish toward the output a readable cursor already sits
        // on (an unreadable cursor retains instead).
        if let Some(cursor) = self.world.staged.observation.cursor
            && self.cursor_output_at(cursor).as_ref() == Some(&pending.output)
        {
            return false;
        }
        true
    }

    /// Mint one fresh warp request from the winning validated focus decision
    /// when that decision is fresh this report. No request is ever
    /// fabricated: every gate, the target row frame, the clamped point, and
    /// the pointer baseline must be known.
    fn mint_warp(
        &mut self,
        windows: &[WindowDesire],
        held_scopes: &BTreeSet<DomainKey>,
        issuing_revision: u64,
    ) -> Option<WarpRequest> {
        if !self.cursor_warp_available() {
            return None;
        }
        let (cursor, pointer_baseline) = {
            let observation = &self.world.staged.observation;
            (observation.cursor?, observation.pointer_activity?)
        };
        let cursor_output = self.cursor_output_at(cursor)?;
        // Only the validated winner speaks, and only while this report
        // itself issued the decision: an older retained request never
        // re-mints on an observation-only reply.
        let (target, revision) = {
            let focus = self
                .world
                .focus
                .pending_focus
                .as_ref()
                .filter(|pending| pending.issued_revision == issuing_revision)?;
            (focus.window_id()?.clone(), focus.issued_revision)
        };
        let row = windows.iter().find(|row| row.lifetime == target)?;
        if row.output == cursor_output {
            return None;
        }
        let output = row.output.clone();
        let workspace = WorkspaceId(row.workspace.clone());
        if held_scopes.contains(&DomainKey {
            output: output.clone(),
            workspace: workspace.clone(),
        }) {
            return None;
        }
        let frame = row.effective_frame?;
        let centre = (
            frame.x.saturating_add(frame.w / 2),
            frame.y.saturating_add(frame.h / 2),
        );
        let clamped = self
            .world
            .staged
            .screens
            .iter()
            .find(|screen| screen.output == output)
            .and_then(|screen| screen.work_area)
            .map(|area| clamp_point_into_area(centre, area))
            .unwrap_or(centre);
        if !crate::bounds::valid_carried_point(clamped.0, clamped.1) {
            return None;
        }
        let seq = self.world.focus.warp_mint_seq;
        self.world.focus.warp_mint_seq = seq.saturating_add(1);
        let pending = PendingWarp {
            id: format!("warp-{seq}"),
            target,
            revision,
            output,
            workspace,
            point: clamped,
            pointer_baseline: Some(pointer_baseline),
        };
        let request = pending.request();
        self.world.focus.pending_warp = Some(pending);
        Some(request)
    }
}

/// Constrain one warp point inside the destination work area: clamp each axis
/// into the area when the area has positive extent, else pin to the area
/// origin. Pure [`crate::geometry::Rect`] math.
fn clamp_point_into_area(point: (i32, i32), area: crate::geometry::Rect) -> (i32, i32) {
    if area.w <= 0 || area.h <= 0 {
        return (area.x, area.y);
    }
    (
        point
            .0
            .clamp(area.x, area.x.saturating_add(area.w.saturating_sub(1))),
        point
            .1
            .clamp(area.y, area.y.saturating_add(area.h.saturating_sub(1))),
    )
}
