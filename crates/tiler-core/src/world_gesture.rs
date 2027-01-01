//! Retained gesture lifecycle (stage 4a): normalized ingress, core-owned
//! target/overlay/release, and edge-share policy.
//!
//! Split from [`crate::world_engine`]: same `impl WorldEngine` ownership,
//! only relocated for source size. The adapter reports one
//! [`GestureIngress`](crate::gesture::GestureIngress) per report while a
//! native move/size gesture is open (exact window lifetime, stable gesture
//! id, START-sampled kind, live and START cursors, terminal phase). The
//! core retains the session, resolves the pointer target, publishes the
//! drop-overlay shape through the existing
//! [`CommandResult::DragPreview`](crate::world_report::CommandResult),
//! and commits the release over the existing session drag/resize
//! machinery. The adapter only observes, captures, renders, and applies.
//!
//! No second policy: preview and release run through the same typed
//! [`WorldLayout`](crate::world_layout::WorldLayout) operations, without
//! consuming a command sequence (gesture ingress is observation, never a
//! command). Cross-output releases run
//! the same source-first pair drop the preview showed (live coordinates,
//! targeted slot and orientation, membership move plus follow); empty
//! destinations and points the pair cannot place keep the send
//! admission. Same-output releases keep the resolver placement. The
//! adapter keeps only native lifetime/freshness/input fences plus the
//! render-hide acknowledgement around the committed reply; at-most-once
//! and completion effects are core-owned through the stable gesture id
//! and the retained terminal outcome.

use crate::world_transaction::WorldTransaction;
use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{Axis, OutputId, WindowId, WorkspaceId};
use crate::gesture::{
    GestureIngress, GestureIntent, GestureKind, GesturePhase, classify_gesture, prefer_modal_move,
    resolve_drop_destination,
};
use crate::seed::EngineWindow;
use crate::session::{DomainKey, DragHoverPrior, OutputDomain};
use crate::world_engine::RetainedTransfer;
use crate::world_layout::{LocalOperationContext, PairOperationContext};
use crate::world_report::{DragPreviewV4, TransferKind, TransferTarget};

/// Source-first pair geometry and combined shielded observation for a
/// cross-output preview or drop.
type GesturePairInputs = (
    OutputDomain,
    OutputDomain,
    i32,
    i32,
    crate::policy::ScaledResize,
    WindowId,
    Vec<EngineWindow>,
    Vec<WindowId>,
);

/// Retained gesture session: one open native move/size gesture bound to an
/// exact window lifetime plus its stable adapter gesture id. `start_frame`
/// is the observed frame from the starting report (release-intent ground
/// truth); `hover` is the carried sticky group-edge prior the preview
/// resolver owns; `home` is the START-validated logical homing (never
/// rebound mid-gesture). `start_cursor` is the true native down point when
/// the adapter read it (an explicit `Started` or the carried START truth),
/// so the zero-movement gate never depends on a lost Started report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RetainedGesture {
    pub(crate) window: WindowId,
    pub(crate) id: u64,
    pub(crate) kind: GestureKind,
    pub(crate) start_seq: u64,
    pub(crate) start_frame: crate::geometry::Rect,
    pub(crate) start_cursor: Option<(i32, i32)>,
    pub(crate) start_exact: bool,
    pub(crate) modal_move: bool,
    pub(crate) hover: Option<DragHoverPrior>,
    pub(crate) home: DomainKey,
}

/// Outcome of one report's gesture handling: `Absent` runs no gesture
/// work; `Held` retains the session with no commit and no overlay;
/// `Settled` processed a preview or terminal phase, committing sessions
/// only when `committed` (the caller then resweeps and restages before
/// publishing, exactly like the command path).
pub(crate) enum GestureOutcome {
    Absent,
    Held,
    Settled { committed: bool },
}

impl WorldTransaction<'_> {
    /// Stable gesture operation identity: reserved generation-local token
    /// derived from the correlated core gesture identity. Disjoint from
    /// command/policy `op-*` tokens and bounded regardless of window id length.
    fn gesture_operation_id(retained: &RetainedGesture) -> String {
        format!("gesture-{}", retained.id)
    }

    /// Escape unshields before the sweep, but its snap-back re-arms after
    /// frame settlement so a delayed pre-gesture receipt cannot veto it.
    pub(crate) fn gesture_cancel_esc(&mut self) -> Option<WindowId> {
        let ingress = self
            .world
            .staged
            .observation
            .gesture
            .as_ref()
            .filter(|ingress| ingress.esc)?;
        let id = ingress.id;
        let cancelled = self
            .world
            .gesture
            .retained
            .take_if(|retained| retained.window == ingress.window && retained.id == id);
        self.record_gesture_terminal(id, false);
        if let Some(retained) = cancelled {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("esc-clear");
            Some(retained.window)
        } else {
            let reason = if self.world.gesture.drag_preview.is_some() {
                "esc-stale-preserved"
            } else {
                "esc-stale"
            };
            self.set_drag_preview_trace_reason(reason);
            None
        }
    }

    /// Bind one report's normalized gesture ingress to a retained session
    /// (stage 4a, observation half). Runs after staging but before
    /// settlement and the sweep, so the sweep converges with the shielded
    /// homing (the mover stays in its START session even when observed
    /// away) and the later release commits against intact sessions.
    /// Validates the exact lifetime, readable fact, complete inventory,
    /// and unheld tiled homing; invalid starts fail closed with no
    /// session. Restages on success so settlement and the sweep read the
    /// shield. Never commits, never previews: the act half runs after
    /// the sweep.
    ///
    /// At-most-once by stable gesture id, never by window plus frame:
    /// - An ingress at or below the consumed watermark is a replay and
    ///   refuses without binding (terminal or not; Updated/Started
    ///   replays never clear the watermark).
    /// - A fresh id (`Started`, or an implicit terminal on one wake)
    ///   binds when the start validates. A terminal that fails to bind
    ///   still consumes its id and records an uncommitted terminal, so a
    ///   retry can never commit.
    /// - A fresh id newer than a dead or held retained session
    ///   supersedes it: the old session is replaced without waiting for
    ///   an old terminal that will never come.
    /// - A `Cancelled` phase with no retained session consumes its id
    ///   and records without binding (no shield for a dead gesture).
    pub(crate) fn gesture_bind(&mut self, held_scopes: &BTreeSet<DomainKey>) -> bool {
        let staged_seq = self.world.staged.observation.observation_seq;
        let Some(ingress) = self
            .world
            .staged
            .observation
            .gesture
            .clone()
            .filter(|row| !row.esc)
        else {
            return false;
        };
        if self.gesture_replayed(ingress.id) {
            // Consumed replay, terminal or not (id 0 included: the
            // watermark starts at 0, so a missing id can never bind):
            // never rebind, never clear the watermark.
            self.set_drag_preview_trace_reason("bind-replayed");
            return false;
        }
        if let Some(retained) = self.world.gesture.retained.clone() {
            if retained.window == ingress.window && retained.id == ingress.id {
                return true;
            }
            if ingress.id != 0
                && ingress.id > self.world.gesture.consumed_seq
                && ingress.id > retained.id
            {
                // Fresh id supersedes the dead/held session below: fall
                // through and replace it.
            } else {
                // Stale newcomer while one is retained: hold the old
                // session and ignore, never a silent replacement.
                return true;
            }
        }
        if ingress.phase == GesturePhase::Cancelled {
            // A cancel with no retained session consumes its id and
            // records an uncommitted terminal without binding: no shield
            // for a dead gesture, and a retry stays dead.
            self.record_gesture_terminal(ingress.id, false);
            self.set_drag_preview_trace_reason("bind-cancelled-no-session");
            return false;
        }
        // Implicit bind: a terminal or update phase with no retained
        // session binds from the carried start frame (START and END may
        // share one wake). The home is the retained membership homing
        // when known (never yanked by the observed screen), else the
        // staged homing for a genuinely new lifetime.
        let home = self
            .retained_homing(&ingress.window)
            .or_else(|| self.world.staged.homing.get(&ingress.window).cloned());
        let Some(home) = home else {
            if ingress.phase == GesturePhase::Released {
                // Unbindable terminal still consumes its identity and
                // records, so a retry can never commit.
                self.record_gesture_terminal(ingress.id, false);
            }
            self.set_drag_preview_trace_reason("bind-no-home");
            return false;
        };
        if !self.gesture_start_valid(&ingress, &home, held_scopes) {
            if matches!(
                ingress.phase,
                GesturePhase::Released | GesturePhase::Cancelled
            ) {
                // Unbindable terminal still consumes its identity and
                // records, so a retry can never commit.
                self.record_gesture_terminal(ingress.id, false);
            }
            self.set_drag_preview_trace_reason("bind-start-invalid");
            return false;
        }
        // The START cursor rides every ingress (never derived from the
        // live sample), so a first Updated after a lost Started keeps the
        // true zero gate. Exact exactly when the down point was read.
        let start_cursor = ingress.start_cursor.or(ingress.cursor);
        self.world.gesture.drag_preview = None;
        self.world.gesture.retained = Some(RetainedGesture {
            window: ingress.window.clone(),
            id: ingress.id,
            kind: ingress.kind,
            start_seq: staged_seq,
            start_frame: ingress.start_frame,
            start_cursor,
            start_exact: ingress.start_cursor.is_some(),
            modal_move: ingress.modal_move,
            hover: None,
            home,
        });
        // Restage so settlement and the sweep read the shielded homing.
        self.build_staged_domains();
        true
    }

    /// Act on one report's normalized gesture ingress against the retained
    /// session (stage 4a, commit half). Runs after the sweep: refreshes
    /// the pointer target and drop-overlay shape on updates, commits the
    /// release, and clears on cancel. Never rejects the report.
    ///
    /// Identity is the stable gesture id, never the window alone: only an
    /// ingress naming the retained window AND id acts on the session. A
    /// stale ingress (older id, or any id at/below the watermark while a
    /// newer session is retained) holds the session and is ignored; a
    /// stale terminal additionally consumes and records without mutating,
    /// so the adapter drain can clear its stashed override. Every
    /// incorporated terminal records exactly one precise result
    /// (committed or not) for honest adapter logging.
    ///
    /// The START cursor and modal truth are immutable once bound (the
    /// first ingress owns them): later updates never overwrite, so the
    /// zero-movement gate compares every live sample against the true
    /// down point. A missing ingress while a session is retained holds
    /// the session, except an explicit close of the retained lifetime,
    /// which clears exactly (a hidden or incomplete departure holds,
    /// never a false close).
    pub(crate) fn gesture_act(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        held_scopes: &mut BTreeSet<DomainKey>,
    ) -> GestureOutcome {
        let ingress = self.world.staged.observation.gesture.clone();
        if ingress.as_ref().is_some_and(|row| row.esc) {
            return GestureOutcome::Absent;
        }
        match (self.world.gesture.retained.clone(), ingress) {
            (None, None) => {
                self.world.gesture.drag_preview = None;
                self.set_drag_preview_trace_reason("no-session");
                GestureOutcome::Absent
            }
            (None, Some(_)) => {
                // No retained session: the bind half either refused this
                // ingress (replay, unbindable terminal already consumed
                // and recorded there) or ran on an earlier report whose
                // session has since cleared. Either way there is nothing
                // to act on.
                self.world.gesture.drag_preview = None;
                if self.world.gesture.staged_drag_preview_reason.is_none() {
                    self.set_drag_preview_trace_reason("no-session-ingress");
                }
                GestureOutcome::Absent
            }
            (Some(retained), None) => {
                // A missing ingress while a session is retained holds the
                // session, never an implicit cancel: only an explicit
                // close clears here (a cancel phase or Esc clears above).
                // The next ingress continues the gesture. Hidden or
                // incomplete departures hold, never a false close.
                // Retained drag_preview is preserved across omitted ingress
                // unless current safety/scope/domain/neighbor fences
                // invalidate it.
                if self.world.staged.closes.contains(&retained.window) {
                    self.world.gesture.retained = None;
                    self.world.gesture.drag_preview = None;
                    self.record_gesture_terminal(retained.id, false);
                    self.set_drag_preview_trace_reason("subject-closed");
                    return GestureOutcome::Settled { committed: false };
                }
                let had_preview = self.world.gesture.drag_preview.is_some();
                self.prune_drag_preview(held_scopes);
                if self.world.gesture.drag_preview.is_some() {
                    self.set_drag_preview_trace_reason("omitted-preserved");
                } else if !had_preview {
                    self.set_drag_preview_trace_reason("omitted-none");
                }
                GestureOutcome::Held
            }
            (Some(retained), Some(ingress)) => {
                if ingress.window != retained.window || ingress.id != retained.id {
                    // A different lifetime or a stale id while one is
                    // retained holds the old session and ignores the
                    // newcomer: the adapter fails multi-gestures closed
                    // natively, so this is unreachable in production,
                    // never a silent replacement. A stale terminal still
                    // consumes and records without mutating, so the
                    // adapter drain can clear its stashed override; the
                    // newer session is untouched.
                    if matches!(
                        ingress.phase,
                        GesturePhase::Released | GesturePhase::Cancelled
                    ) {
                        self.record_gesture_terminal(ingress.id, false);
                    }
                    self.world.gesture.retained = Some(retained);
                    let had_preview = self.world.gesture.drag_preview.is_some();
                    self.prune_drag_preview(held_scopes);
                    if self.world.gesture.drag_preview.is_some() {
                        self.set_drag_preview_trace_reason("newcomer-preserved");
                    } else if !had_preview {
                        self.set_drag_preview_trace_reason("newcomer-none");
                    }
                    return GestureOutcome::Held;
                }
                match ingress.phase {
                    // A repeated start changes nothing retained: the
                    // START cursor and modal truth are immutable once
                    // bound. An explicit start on its bind report holds
                    // (bind only, no overlay at the down point); every
                    // other sample previews through the update path.
                    GesturePhase::Started
                        if retained.start_seq == self.world.staged.observation.observation_seq =>
                    {
                        self.world.gesture.drag_preview = None;
                        self.set_drag_preview_trace_reason("bind-only");
                        GestureOutcome::Held
                    }
                    GesturePhase::Started | GesturePhase::Updated => {
                        self.gesture_updated(&ingress, held_scopes)
                    }
                    GesturePhase::Released => {
                        let outcome = self.gesture_released(issue, &ingress, held_scopes);
                        if matches!(outcome, GestureOutcome::Settled { committed: false }) {
                            self.rearm_gesture_snap_back(&retained.window);
                        }
                        outcome
                    }
                    GesturePhase::Cancelled => {
                        self.world.gesture.retained = None;
                        self.world.gesture.drag_preview = None;
                        self.record_gesture_terminal(retained.id, false);
                        self.set_drag_preview_trace_reason("cancelled");
                        self.rearm_gesture_snap_back(&retained.window);
                        GestureOutcome::Settled { committed: false }
                    }
                }
            }
        }
    }

    pub(crate) fn rearm_gesture_snap_back(&mut self, window: &WindowId) {
        if self.world.staged.closes.contains(window) {
            return;
        }
        // User motion starts a new correction, not client drift in the
        // previous frame burst. Fresh snap-back feedback can still clamp;
        // keep learned minima and the consumed-attempt watermark intact.
        self.world.settlement.frames.remove(window);
        self.reset_frame_burst(window);
    }

    /// Validate one gesture start: exact known lifetime, readable fact,
    /// complete inventory, readable unheld tiled homing, and no overlay
    /// or sticky lane. Unmanaged, minimized, hidden (unreadable),
    /// fullscreen/maximized, ordinary floating, or held starts fail closed
    /// with no retained session. Owned core-composed floats (unsupported
    /// maximize, overlay bit set, retained float exception) bind and
    /// continue so an explicit user drag unmaximizes to the release
    /// placement. `home` is the retained membership homing when
    /// known (never yanked by the observed screen), else the staged
    /// homing for a genuinely new lifetime.
    fn gesture_start_valid(
        &self,
        ingress: &GestureIngress,
        home: &DomainKey,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> bool {
        if !self.world.staged.observation.inventory_complete {
            return false;
        }
        if self.world.staged.closes.contains(&ingress.window) {
            return false;
        }
        let Some(domain) = self.world.staged.domains.iter().find(|d| d.key == *home) else {
            return false;
        };
        if !domain.readable || held_scopes.contains(home) {
            return false;
        }
        if self.world.workspace.is_floating(home) {
            return false;
        }
        let Some(fact) = self.world.staged.facts.get(&ingress.window) else {
            return false;
        };
        let derived = self.derived_for(&ingress.window);
        if derived.hidden || derived.hold || derived.excluded {
            return false;
        }
        if fact.rect.is_none() || fact.minimized == Some(true) {
            return false;
        }
        if derived.overlay_fullscreen || derived.overlay_maximized {
            return false;
        }
        if derived.floating || derived.sticky {
            // Composed-float-only permit: an owned core-composed overlay
            // on a float base binds and continues; ordinary floats and
            // sticky still refuse with no session.
            if !self.is_owned_composed_float(&ingress.window) {
                return false;
            }
        }
        true
    }

    /// Fences for a continuing gesture report: the retained lifetime must
    /// still be live, readable, unminimized, homed where it started, and
    /// inside a readable unheld scope under complete inventory. Gaps hold;
    /// explicit closes clear (handled by the caller).
    fn gesture_continue_fences(
        &self,
        retained: &RetainedGesture,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> bool {
        if !self.world.staged.observation.inventory_complete {
            return false;
        }
        if self.world.staged.closes.contains(&retained.window) {
            return false;
        }
        let Some(home) = self.world.staged.homing.get(&retained.window) else {
            return false;
        };
        if home != &retained.home {
            return false;
        }
        let Some(domain) = self.world.staged.domains.iter().find(|d| d.key == *home) else {
            return false;
        };
        if !domain.readable || held_scopes.contains(home) {
            return false;
        }
        let Some(fact) = self.world.staged.facts.get(&retained.window) else {
            return false;
        };
        let derived = self.derived_for(&retained.window);
        if derived.hidden || derived.hold || derived.excluded {
            return false;
        }
        if fact.rect.is_none() || fact.minimized == Some(true) {
            return false;
        }
        if derived.overlay_fullscreen || derived.overlay_maximized {
            return false;
        }
        if derived.floating || derived.sticky {
            // Composed-float-only permit, mirroring the start gate above.
            if !self.is_owned_composed_float(&retained.window) {
                return false;
            }
        }
        true
    }

    /// Whether one window is an owned core-composed float: `caps.maximize`
    /// unsupported, the lifetime-local overlay bit set, a retained floating
    /// (non-sticky) exception, and no native overlay. The composed permit
    /// below keys off exactly this: ordinary floats and sticky never pass.
    fn is_owned_composed_float(&self, window: &WindowId) -> bool {
        if self
            .connection
            .capabilities()
            .is_some_and(|caps| caps.maximize)
        {
            return false;
        }
        if !self.world.runtime.composed_maximized.contains(window) {
            return false;
        }
        let derived = self.derived_for(window);
        if !derived.floating || derived.sticky {
            return false;
        }
        if derived.overlay_fullscreen || derived.overlay_maximized {
            return false;
        }
        self.world.layout.is_exception_window_any(window)
    }

    /// Release-frame ground truth for the retained window: the staged
    /// observed frame, when readable.
    fn gesture_release_frame(&self, retained: &RetainedGesture) -> Option<crate::geometry::Rect> {
        self.world
            .staged
            .facts
            .get(&retained.window)
            .and_then(|fact| fact.rect)
    }

    /// Whether the staged observation runs under a focused fullscreen game
    /// pause: the staged focused lifetime names a different window whose
    /// staged fact is fullscreen. Normalized staged facts only, never
    /// platform reads. Under the pause no overlay publishes and no release
    /// commits; the session holds for the terminal phase. The gesture
    /// subject itself is exempt: a focused fullscreen subject still acts.
    fn gesture_game_paused(&self, retained: &RetainedGesture) -> bool {
        if self.world.staged.observation.focused_global.is_empty()
            || self.world.staged.observation.focused_global == retained.window.0
        {
            return false;
        }
        let focused = WindowId(self.world.staged.observation.focused_global.clone());
        self.world
            .staged
            .facts
            .get(&focused)
            .is_some_and(|fact| fact.fullscreen == Some(true))
    }

    /// Handle an Updated phase: refresh the pointer target and the
    /// drop-overlay shape. Move gestures with a readable cursor resolve
    /// through the same Engine preview the operation route uses;
    /// cursor-less updates hold with no overlay work. Resize gestures
    /// never publish an overlay. Fence failures suppress the overlay but
    /// retain the session for the terminal phase. The hover prior
    /// advances only on a published overlay, never on a hold: the core
    /// owns every gate (zero, game, fences, Engine refusal), so the
    /// adapter never needs to second-guess a published result.
    fn gesture_updated(
        &mut self,
        ingress: &GestureIngress,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> GestureOutcome {
        let retained = self
            .world
            .gesture
            .retained
            .clone()
            .expect("updated runs with a retained session");
        if self.world.staged.closes.contains(&retained.window) {
            self.world.gesture.retained = None;
            self.world.gesture.drag_preview = None;
            self.record_gesture_terminal(retained.id, false);
            self.set_drag_preview_trace_reason("subject-closed");
            return GestureOutcome::Settled { committed: false };
        }
        if !self.gesture_continue_fences(&retained, held_scopes) {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("continue-fence");
            return GestureOutcome::Held;
        }
        if self.gesture_game_paused(&retained) {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("game-paused");
            return GestureOutcome::Held;
        }
        if self.is_owned_composed_float(&retained.window) {
            // Owned composed floats publish no drag preview: the overlay
            // is already the work area, and the release adopts the native
            // frame. Hold the session for the terminal phase.
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("owned-composed-float");
            return GestureOutcome::Held;
        }
        if retained.kind != GestureKind::Move {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("non-move");
            return GestureOutcome::Held;
        }
        let Some((cursor_x, cursor_y)) = ingress.cursor else {
            // No cursor work without a cursor: hold the session, publish
            // no overlay.
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("no-cursor");
            return GestureOutcome::Held;
        };
        if Some((cursor_x, cursor_y)) == retained.start_cursor && retained.start_exact {
            // Zero movement against the immutable START point: the
            // gesture continues, the next moved sample may show. Only
            // exact sessions gate here: an implicit bind never saw the
            // down point, so its first live sample cannot prove zero.
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("zero-move");
            return GestureOutcome::Held;
        }
        // Cross-output points resolve through the pair preview (occupied
        // destinations) exactly like the operation route; same-output
        // points keep the local route. The pointer domain resolves over
        // staged work-area bounds. The pair
        // route carries the capture domain as its source; the local route
        // carries none.
        if let Some((pointer_key, _)) =
            self.drag_pointer_domain_staged(cursor_x, cursor_y, held_scopes)
            && pointer_key != retained.home
        {
            return match self.gesture_pair_preview(
                &retained,
                cursor_x,
                cursor_y,
                &pointer_key,
                held_scopes,
            ) {
                Some(preview) => {
                    if let Some(session) = self.world.gesture.retained.as_mut() {
                        session.hover = preview.hover.clone();
                    }
                    self.world.gesture.drag_preview = Some(preview);
                    self.set_drag_preview_trace_reason("preview-pair");
                    GestureOutcome::Settled { committed: false }
                }
                None => {
                    self.world.gesture.drag_preview = None;
                    GestureOutcome::Held
                }
            };
        }
        let Some((_, inset, domain_report)) = self.gesture_local_context(&retained, held_scopes)
        else {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("local-event-none");
            return GestureOutcome::Held;
        };
        let observed = self.shielded_windows(&retained.home, &domain_report.windows);
        match self.world.layout.run_local_drag_preview(
            &inset,
            domain_report.outer_gap,
            domain_report.resize,
            &retained.window,
            &domain_report.focused,
            &observed,
            cursor_x,
            cursor_y,
            retained.hover.as_ref(),
        ) {
            Ok(outcome) => {
                let preview = Self::drag_preview_from_outcome(retained.id, outcome);
                if let Some(session) = self.world.gesture.retained.as_mut() {
                    session.hover = preview.hover.clone();
                }
                self.world.gesture.drag_preview = Some(preview);
                self.set_drag_preview_trace_reason("preview-local");
                GestureOutcome::Settled { committed: false }
            }
            // Engine refusals (self/centre/outside/unchanged) and session
            // mismatches suppress the overlay but retain the session.
            Err(_) => {
                self.world.gesture.drag_preview = None;
                self.set_drag_preview_trace_reason("local-engine-refused");
                GestureOutcome::Held
            }
        }
    }

    /// Handle a Released phase: derive the release intent from the
    /// retained start frame versus the release frame plus cursor (modal
    /// truth overriding a rescale-misread resize into a move, exactly like
    /// the retired adapter derivation) and commit a move or resize
    /// release. Terminal always: every path clears the retained session,
    /// consumes its id, and records exactly one precise result
    /// (`committed` true only on a real move/resize commit), so the
    /// adapter logs completion honestly instead of equating the reply
    /// with the commit. Cursor-less resizes never commit (a native resize
    /// always carries a pointer position; without one fail closed). Under
    /// the focused-fullscreen game pause nothing commits.
    fn gesture_released(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        ingress: &GestureIngress,
        held_scopes: &mut BTreeSet<DomainKey>,
    ) -> GestureOutcome {
        let retained = self
            .world
            .gesture
            .retained
            .clone()
            .expect("released runs with a retained session");
        self.world.gesture.retained = None;
        self.world.gesture.drag_preview = None;
        self.set_drag_preview_trace_reason("released");
        if self.gesture_game_paused(&retained) {
            self.record_gesture_terminal(retained.id, false);
            return GestureOutcome::Settled { committed: false };
        }
        if self.world.staged.closes.contains(&retained.window)
            || !self.gesture_continue_fences(&retained, held_scopes)
        {
            self.record_gesture_terminal(retained.id, false);
            return GestureOutcome::Settled { committed: false };
        }
        let Some(release_frame) = self.gesture_release_frame(&retained) else {
            self.record_gesture_terminal(retained.id, false);
            return GestureOutcome::Settled { committed: false };
        };
        let classified = classify_gesture(&retained.start_frame, &release_frame, ingress.cursor);
        let intent =
            classified.map(|intent| prefer_modal_move(intent, ingress.cursor, retained.modal_move));
        // Cursor-less resize intents never commit: fail closed with no
        // commit on the already-cleared session.
        if ingress.cursor.is_none() && matches!(intent, Some(GestureIntent::PointerResize { .. })) {
            self.record_gesture_terminal(retained.id, false);
            return GestureOutcome::Settled { committed: false };
        }
        let owned = self.staged_carriers();
        let by_id: BTreeMap<&WindowId, &EngineWindow> = by_id_of(&owned);
        // Owned composed floats never route into the tiled drag admission:
        // a real move/resize adopts the staged release frame as the new
        // Session float placement, with no Engine handle, no transfer,
        // and no placement token. A release observed on another output
        // adopts in that output's effective view through the existing
        // membership owner.
        let owned_float = self.is_owned_composed_float(&retained.window);
        let outcome = match intent {
            Some(GestureIntent::MoveDrop { x, y }) if !owned_float => {
                self.gesture_move_release(issue, &retained, x, y, &by_id, held_scopes)
            }
            Some(GestureIntent::PointerResize {
                direction,
                boundary,
                direction2,
                boundary2,
            }) if !owned_float => self.gesture_resize_release(
                &retained,
                direction,
                boundary,
                direction2,
                boundary2,
                held_scopes,
            ),
            Some(GestureIntent::MoveDrop { .. }) | Some(GestureIntent::PointerResize { .. }) => {
                self.gesture_float_release(&retained, release_frame, held_scopes)
            }
            None => {
                // No change (or a cursor-less move): snap back with no
                // commit. The published snapshot reasserts accepted state.
                GestureOutcome::Settled { committed: false }
            }
        };
        // Exactly one precise terminal record per incorporated release:
        // `committed` is true only on a real move/resize commit. A
        // committed explicit user move/resize clears the lifetime-local
        // core-composed maximize bit before the caller's resweep/restage
        // and publication, so the reflow publishes the committed base.
        // An explicit composed-float drag to a valid but empty
        // destination clears the bit inside the float lane before
        // destination admission even though the release refuses with no
        // commit, so the reflow publishes the ordinary dragged base. A
        // refused existing-layout destination move clears nothing.
        // No-op, cancel, refused, and cursor-less terminals never clear;
        // delayed/clamped `FrameAttempt` readbacks never reach this lane.
        // The tiled base is whatever the committed Session drag/resize
        // already retained; the composed-float base is the adopted release
        // frame: no placement token is minted on either lane, unlike the
        // explicit toggle-off restore lane.
        let committed = matches!(
            outcome,
            GestureOutcome::Settled {
                committed: true,
                ..
            }
        );
        if committed {
            self.world
                .runtime
                .composed_maximized
                .remove(&retained.window);
        }
        self.record_gesture_terminal(retained.id, committed);
        outcome
    }

    /// Commit a move release: same-output points keep the resolver
    /// placement through the local drop; cross-output points run the
    /// pair-targeted drop at the live coordinates (the slot and
    /// orientation the preview showed), retaining the window transfer
    /// with member/follow settlement exactly like the send path. Empty
    /// destinations and points the pair cannot place keep the send
    /// admission. Unplaceable points refuse with snap-back and no
    /// transfer. The committed reply publishes the desired geometry and
    /// the retained transfer plus focus effects; the adapter applies that
    /// reply mechanically with fresh proof.
    fn gesture_move_release(
        &mut self,
        issue: &crate::world_engine::EventIssue,
        retained: &RetainedGesture,
        x: i32,
        y: i32,
        by_id: &BTreeMap<&WindowId, &EngineWindow>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> GestureOutcome {
        let fulls: Vec<(OutputId, crate::geometry::Rect)> = self
            .live_topology_entries()
            .into_iter()
            .map(|entry| (entry.id, entry.rect))
            .collect();
        let home_key = retained.home.clone();
        let home_inset = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.key == home_key)
            .and_then(|domain| inset_bounds_of(&home_key, domain));
        let destination = resolve_drop_destination(
            &fulls,
            &home_key.output,
            x,
            y,
            home_inset,
            |output| self.gesture_dest_tiled(output),
            |output| self.gesture_dest_inset(output, held_scopes),
        );
        match destination {
            crate::gesture::DropDestination::SameOutput => {
                let Some((domain_key, inset, domain_report)) =
                    self.gesture_local_context(retained, held_scopes)
                else {
                    return GestureOutcome::Settled { committed: false };
                };
                let windows = self.shielded_windows(&retained.home, &domain_report.windows);
                let suppressed = self.suppressed_for(&domain_key, &domain_report.closed);
                if self.world.layout.contains_domain(&domain_key)
                    && self
                        .world
                        .layout
                        .converge_retained_observation_with_suppressed(
                            &domain_key,
                            &windows,
                            &domain_report.focused,
                            &domain_report.closed,
                            &suppressed,
                        )
                        .is_err()
                {
                    return GestureOutcome::Settled { committed: false };
                }
                let committed = self
                    .world
                    .layout
                    .run_local_drag_drop(
                        &inset,
                        domain_report.outer_gap,
                        domain_report.resize,
                        &retained.window,
                        &domain_report.focused,
                        &windows,
                        x,
                        y,
                        retained.hover.as_ref(),
                    )
                    .is_ok();
                GestureOutcome::Settled { committed }
            }
            crate::gesture::DropDestination::Cross { output } => {
                let Some(workspace) = self.effective_view(&output) else {
                    return GestureOutcome::Settled { committed: false };
                };
                let operation_id = Self::gesture_operation_id(retained);
                // Attempt the pair-targeted drop at the live coordinates
                // (the slot the preview showed). Anything the pair cannot
                // place falls through to the send admission below, which
                // also serves empty destinations; send refusals snap back
                // as before.
                if let Some(outcome) = self.gesture_pair_drop(
                    retained,
                    &operation_id,
                    &output,
                    &workspace,
                    x,
                    y,
                    held_scopes,
                ) {
                    return outcome;
                }
                match self.execute_output_send(
                    issue,
                    &operation_id,
                    &retained.window,
                    &output,
                    &workspace,
                    true,
                    by_id,
                    held_scopes,
                ) {
                    Ok((transfer, _)) => {
                        if let TransferKind::Window(window) = &transfer.target.kind {
                            let target = DomainKey {
                                output: transfer.target.target_output.clone(),
                                workspace: WorkspaceId(transfer.target.target_workspace.clone()),
                            };
                            self.commit_send_member(window, &target);
                        }
                        self.world.settlement.retained.push(transfer);
                        GestureOutcome::Settled { committed: true }
                    }
                    Err(_) => GestureOutcome::Settled { committed: false },
                }
            }
            crate::gesture::DropDestination::Refused(_) => {
                GestureOutcome::Settled { committed: false }
            }
        }
    }

    /// Whether one output can receive a cross-output gesture drop: its
    /// ring head names a tiled workspace. `None` when the output owns no
    /// ring (the resolver refuses with no-view).
    fn gesture_dest_tiled(&self, output: &OutputId) -> Option<bool> {
        let ring = self.world.workspace.mapping.get(&output.0)?;
        let head = ring.first()?;
        let key = DomainKey {
            output: output.clone(),
            workspace: WorkspaceId(head.clone()),
        };
        Some(!self.world.workspace.is_floating(&key))
    }

    /// Inset work-area bounds for one cross-output drop destination: the
    /// current view's staged bounds inset once, readable and unheld only.
    /// `None` refuses with unknown-output.
    fn gesture_dest_inset(
        &self,
        output: &OutputId,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Option<crate::geometry::Rect> {
        let view = self.effective_view(output)?;
        let domain = self
            .world
            .staged
            .domains
            .iter()
            .filter(|d| d.readable && !held_scopes.contains(&d.key))
            .find(|d| d.key.output == *output && d.key.workspace.0 == view)?;
        inset_bounds_of(&domain.key, domain)
    }

    /// Commit a resize release: single-axis and corner pointer resizes run
    /// the same Engine path the operation route uses (including the
    /// existing share policy), with no command consumption. Unchanged or
    /// refused derivations snap back with no commit.
    #[allow(clippy::too_many_arguments)]
    fn gesture_resize_release(
        &mut self,
        retained: &RetainedGesture,
        direction: &str,
        boundary: i32,
        direction2: Option<&str>,
        boundary2: Option<i32>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> GestureOutcome {
        let Some((domain_key, inset, domain_report)) =
            self.gesture_local_context(retained, held_scopes)
        else {
            return GestureOutcome::Settled { committed: false };
        };
        let Some(dir) = crate::world_operations::parse_direction_token(direction) else {
            return GestureOutcome::Settled { committed: false };
        };
        let windows = self.shielded_windows(&retained.home, &domain_report.windows);
        let suppressed = self.suppressed_for(&domain_key, &domain_report.closed);
        let preconverged = if self.world.layout.contains_domain(&domain_key) {
            if self
                .world
                .layout
                .converge_retained_observation_with_suppressed(
                    &domain_key,
                    &windows,
                    &domain_report.focused,
                    &domain_report.closed,
                    &suppressed,
                )
                .is_err()
            {
                return GestureOutcome::Settled { committed: false };
            }
            true
        } else {
            false
        };
        let ctx = LocalOperationContext {
            domain: &inset,
            outer_gap: domain_report.outer_gap,
            resize: domain_report.resize,
            observed_focus: &domain_report.focused,
            observed: &windows,
            preconverged,
        };
        let committed = match (direction2, boundary2) {
            (None, None) => self
                .world
                .layout
                .run_pointer_resize(&ctx, &retained.window, dir, boundary)
                .is_ok(),
            (Some(raw), Some(second)) => {
                let Some(parsed) = crate::world_operations::parse_direction_token(raw) else {
                    return GestureOutcome::Settled { committed: false };
                };
                if Axis::for_direction(dir) == Axis::for_direction(parsed) {
                    return GestureOutcome::Settled { committed: false };
                }
                self.world
                    .layout
                    .run_pointer_resize_corner(
                        &ctx,
                        &retained.window,
                        dir,
                        boundary,
                        parsed,
                        second,
                    )
                    .is_ok()
            }
            _ => false,
        };
        GestureOutcome::Settled { committed }
    }

    /// Commit an owned composed-float release: adopt the staged release
    /// frame as the new Session float placement (live geometry plus the
    /// durable retained copy), revoke any stale same-window placement
    /// token the explicit lanes minted, and report committed so the caller
    /// clears the overlay bit before resweep/publication. The destination
    /// is the actual [`Self::logical_homing`] for the release report: the
    /// release runs after the retained gesture clears, so the homing sees
    /// the native receipt, held, and unknown evidence exactly like any
    /// other observation. Same-homing adopts in place; a different homing
    /// to a session-owned destination moves the existing exception record
    /// with the existing extract/insert primitives, like the sticky
    /// cross-output path. An explicit drag to a valid readable unheld
    /// destination clears the bit before destination admission for the
    /// restage contract only, independent of whether a destination session
    /// exists: an empty destination (no session) refuses the gesture with no
    /// transfer or gesture-owned admission. An existing-layout destination
    /// clears the bit only when the atomic move commits; a refused move keeps
    /// the bit and both layouts. The ordinary observation sweep admits the
    /// float and adopts its observed frame without a write; a floating
    /// destination is never converged, so it gains no layout and keeps no
    /// placement. Unhomed, unreadable or held targets and malformed frames
    /// refuse with the bit retained. No Engine handle, transfer or placement
    /// token is needed: the native frame already moved.
    fn gesture_float_release(
        &mut self,
        retained: &RetainedGesture,
        release_frame: crate::geometry::Rect,
        held_scopes: &mut BTreeSet<DomainKey>,
    ) -> GestureOutcome {
        if release_frame.w <= 0
            || release_frame.h <= 0
            || release_frame.x.checked_add(release_frame.w).is_none()
            || release_frame.y.checked_add(release_frame.h).is_none()
        {
            return GestureOutcome::Settled { committed: false };
        }
        let Some(target_key) = self.logical_homing(&retained.window) else {
            return GestureOutcome::Settled { committed: false };
        };
        if target_key == retained.home {
            if !self.world.layout.adopt_float_placement(
                &retained.home,
                &retained.window,
                release_frame,
            ) {
                return GestureOutcome::Settled { committed: false };
            }
            self.world
                .settlement
                .retained_floats
                .retain(|held| held.window != retained.window);
            return GestureOutcome::Settled { committed: true };
        }
        // Cross-domain: the destination domain must already be staged
        // readable and unheld; unreadable or held targets refuse with
        // the bit retained. The restage contract clears the bit before
        // admitting a destination without a session: an empty destination
        // then refuses with no transfer and no minted session, matching the
        // ordinary float dragged outcome on the same observation. An
        // existing-layout destination clears only with the committed atomic
        // move below, so a refused move keeps the overlay.
        let readable = self
            .world
            .staged
            .domains
            .iter()
            .any(|domain| domain.readable && domain.key == target_key);
        if !readable || held_scopes.contains(&target_key) {
            return GestureOutcome::Settled { committed: false };
        }
        if !self.world.layout.contains_domain(&target_key)
            || !self.world.layout.contains_domain(&retained.home)
        {
            // No destination session: this restage contract clears the
            // overlay before the unshielded convergence below publishes the
            // ordinary dragged base (even though the release refuses).
            self.world
                .runtime
                .composed_maximized
                .remove(&retained.window);
            // Restage without the cleared gesture shield so the scopes
            // below converge the same unshielded staging the ordinary
            // refused-gesture path swept: the destination sweep retains
            // the native frame with no gesture-owned membership change.
            self.build_staged_domains();
            // Converge exactly the two scopes the shield diverged with
            // the existing sweep, mirroring the report sweep tail: the
            // stale home scope reconciles empty and the empty
            // destination reconciles its observed carrier.
            let domains = self.world.staged.domains.clone();
            for domain in &domains {
                if domain.key != target_key && domain.key != retained.home {
                    continue;
                }
                if !domain.readable {
                    continue;
                }
                // The report sweep never converges a held or floating scope;
                // restaging must not mint layout there behind its back.
                if held_scopes.contains(&domain.key)
                    || self.world.floating_scopes.contains(&domain.key)
                {
                    continue;
                }
                self.sweep_domain_with_float_source(
                    domain,
                    held_scopes,
                    Some((&retained.window, &retained.home)),
                );
            }
            self.settle_intent_admissions();
            return GestureOutcome::Settled { committed: false };
        }
        if !self.world.layout.move_exception_float_with_placement(
            &retained.home,
            &target_key,
            &retained.window,
            release_frame,
        ) {
            return GestureOutcome::Settled { committed: false };
        }
        self.world
            .runtime
            .composed_maximized
            .remove(&retained.window);
        self.commit_send_member(&retained.window, &target_key);
        self.world
            .settlement
            .retained_floats
            .retain(|held| held.window != retained.window);
        GestureOutcome::Settled { committed: true }
    }

    /// Resolve staged local domain matching `window` (homed, readable,
    /// unheld), falling back to the first readable unheld domain.
    fn gesture_local_domain_staged(
        &self,
        window: &WindowId,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Option<(DomainKey, crate::world_engine::StagedDomain)> {
        if let Some(key) = self
            .staged_homing(window)
            .filter(|key| !held_scopes.contains(key))
            && let Some(domain) = self
                .world
                .staged
                .domains
                .iter()
                .find(|d| d.readable && d.key == key)
        {
            return Some((key, domain.clone()));
        }
        self.world
            .staged
            .domains
            .iter()
            .filter(|d| d.readable && !held_scopes.contains(&d.key))
            .map(|d| (d.key.clone(), d.clone()))
            .next()
    }

    /// Build the local staged domain, inset `OutputDomain`, and staged
    /// report for one gesture preview, drop, or resize. `None` selects
    /// the same refusal as the operation route, with no mutation.
    fn gesture_local_context(
        &self,
        retained: &RetainedGesture,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Option<(DomainKey, OutputDomain, crate::world_engine::StagedDomain)> {
        if retained.window.0.is_empty() {
            return None;
        }
        let (domain_key, domain_report) =
            self.gesture_local_domain_staged(&retained.window, held_scopes)?;
        if domain_key != retained.home {
            return None;
        }
        let staged_output = OutputDomain {
            id: domain_key.output.clone(),
            workspace: domain_key.workspace.clone(),
            bounds: domain_report.bounds,
            gap: domain_report.gap,
            adjacent: BTreeMap::new(),
        };
        let inset =
            crate::world_engine::inset_world_domain(&staged_output, domain_report.outer_gap)?;
        Some((domain_key, inset, domain_report))
    }

    /// Build the source-first pair geometry and combined shielded
    /// observation for a cross-output preview or drop.
    fn gesture_pair_inputs(
        &self,
        retained: &RetainedGesture,
        pointer_key: &DomainKey,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Option<GesturePairInputs> {
        let source_key = retained.home.clone();
        let domain_key = pointer_key.clone();
        let source_report = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.readable && d.key == source_key)?
            .clone();
        if held_scopes.contains(&source_key) {
            return None;
        }
        let domain_report = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.readable && d.key == domain_key)?
            .clone();
        let mut combined = self.shielded_windows(&source_key, &source_report.windows);
        combined.extend(self.shielded_windows(&domain_key, &domain_report.windows));
        let source_output_domain = OutputDomain {
            id: source_key.output,
            workspace: source_key.workspace,
            bounds: source_report.bounds,
            gap: source_report.gap,
            adjacent: BTreeMap::new(),
        };
        let domain_output_domain = OutputDomain {
            id: domain_key.output,
            workspace: domain_key.workspace,
            bounds: domain_report.bounds,
            gap: domain_report.gap,
            adjacent: BTreeMap::new(),
        };
        let inset_source = crate::world_engine::inset_world_domain(
            &source_output_domain,
            source_report.outer_gap,
        )?;
        let inset_target = crate::world_engine::inset_world_domain(
            &domain_output_domain,
            domain_report.outer_gap,
        )?;
        Some((
            inset_source,
            inset_target,
            source_report.outer_gap,
            domain_report.outer_gap,
            domain_report.resize,
            domain_report.focused,
            combined,
            domain_report.closed,
        ))
    }

    /// Build one retained [`DragPreviewV4`] from a typed [`DragPreviewOutcome`],
    /// stamped with the active gesture's `retained.id`.
    fn drag_preview_from_outcome(
        id: u64,
        outcome: crate::world_layout::DragPreviewOutcome,
    ) -> DragPreviewV4 {
        DragPreviewV4 {
            id,
            rect: outcome.proposed_rect,
            hover: Some(outcome.hover),
            domain: outcome.domain,
            source: outcome.source_domain,
            target: outcome.target_window,
            revision: outcome.base_revision,
        }
    }

    /// Revalidate retained `drag_preview` against current-session safety,
    /// scope, domain, and neighbor fences (including on omitted/commandless
    /// ingress and post-command publication). Clears `self.world.gesture.drag_preview` to
    /// `None` whenever the retained gesture is absent/mismatched or any
    /// subject/domain/neighbor validity check fails.
    pub(crate) fn prune_drag_preview(&mut self, held_scopes: &BTreeSet<DomainKey>) {
        if self.world.gesture.drag_preview.is_none() {
            return;
        }
        let Some(retained) = self.world.gesture.retained.as_ref() else {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("prune-no-session");
            return;
        };
        let Some(preview) = self.world.gesture.drag_preview.as_ref() else {
            return;
        };
        if preview.id != retained.id
            || preview.source != retained.home
            || retained.kind != GestureKind::Move
        {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("prune-session-mismatch");
            return;
        }
        if !self.gesture_continue_fences(retained, held_scopes) {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("prune-continue-fence");
            return;
        }
        if self.gesture_game_paused(retained) {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("prune-game-paused");
            return;
        }
        // The suspension verdict also names truthful unmanaged fullscreen
        // foregrounds that carry no staged fact. It hides the drop preview
        // only on the covered output; a preview dropping onto another
        // output keeps publishing, and the session lifecycle is untouched.
        if self
            .focused_fullscreen_suspended_output_v4()
            .is_some_and(|suspended| suspended == preview.domain.output)
        {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("prune-suspended-output");
            return;
        }
        if self.is_owned_composed_float(&retained.window) {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("prune-owned-composed-float");
            return;
        }
        let Some(domain_report) = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.readable && d.key == preview.domain)
        else {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("prune-domain-unreadable");
            return;
        };
        if held_scopes.contains(&preview.domain) {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("prune-domain-held");
            return;
        }
        if self.effective_view(&preview.domain.output).as_deref()
            != Some(preview.domain.workspace.0.as_str())
        {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("prune-domain-inactive");
            return;
        }
        let target = &preview.target;
        // Cross-output empty-destination previews target the mover
        // itself: the shielded homing keeps the mover on the source
        // until release, so the destination-neighbor checks cannot
        // hold. The empty eligibility fences are rechecked on every
        // prune (including omitted-ingress reports), so a destination
        // that filled, turned floating, or lost mover focus since the
        // preview published clears it. Every other neighbor fence
        // (live fact, derived eligibility) still applies below.
        let self_target = preview.domain != retained.home
            && *target == retained.window
            && self.gesture_empty_dest_eligible(retained, &preview.domain, held_scopes);
        let neighbor_valid = !self.world.staged.closes.contains(target)
            && (self_target
                || (self.world.staged.homing.get(target) == Some(&preview.domain)
                    && domain_report.windows.iter().any(|w| &w.window == target)))
            && self
                .world
                .staged
                .facts
                .get(target)
                .is_some_and(|f| f.rect.is_some() && f.minimized != Some(true))
            && {
                let derived = self.derived_for(target);
                !derived.hidden
                    && !derived.hold
                    && !derived.excluded
                    && !derived.floating
                    && !derived.sticky
                    && !derived.overlay_fullscreen
                    && !derived.overlay_maximized
            };
        if !neighbor_valid {
            self.world.gesture.drag_preview = None;
            self.set_drag_preview_trace_reason("prune-neighbor-invalid");
        }
    }

    /// Whether the pointer destination may preview as the genuine empty
    /// singleton the send drop commits: a readable, unheld, effective
    /// tiled view with no staged occupant (no windows, minimized, or
    /// unreadable facts), the mover as the source's effective operation
    /// focus (the send admission's focus fence), the primary-only
    /// static follow fence the send head applies, and no outstanding
    /// window flight for the mover or migration owning the destination
    /// cell. Every other pair refusal keeps the session held with no
    /// overlay; the prune rechecks this on self-target previews.
    fn gesture_empty_dest_eligible(
        &self,
        retained: &RetainedGesture,
        pointer_key: &DomainKey,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> bool {
        if *pointer_key == retained.home
            || held_scopes.contains(pointer_key)
            || held_scopes.contains(&retained.home)
            || self.world.workspace.is_floating(pointer_key)
        {
            return false;
        }
        if self.effective_view(&pointer_key.output).as_deref()
            != Some(pointer_key.workspace.0.as_str())
        {
            return false;
        }
        let Some(domain) = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.key == *pointer_key)
        else {
            return false;
        };
        if !domain.readable
            || !domain.windows.is_empty()
            || !domain.minimized.is_empty()
            || !domain.unreadable.is_empty()
        {
            return false;
        }
        // The send admission requires the mover to be the source's
        // effective operation focus; the occupied pair route syncs
        // focus to the mover, but that authority must not be invented
        // for the empty send-shaped drop.
        let Some(source_domain) = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.key == retained.home)
        else {
            return false;
        };
        if self.effective_operation_focus(&retained.home, &source_domain.focused) != retained.window
        {
            return false;
        }
        // Primary-only static follow fence, mirroring the send head:
        // a follow drop onto a static secondary commits only when the
        // destination is already shown (a matching echo, or the proved
        // static shape with no dispatch-time binding change).
        if self.primary_only_static_output(&pointer_key.output.0) {
            let retained_view = self.world.workspace.views.get(&pointer_key.output.0);
            let native_view = self.world.staged.echoes.get(&pointer_key.output.0);
            let shown = retained_view.map(String::as_str) == Some(pointer_key.workspace.0.as_str())
                && match native_view.map(String::as_str) {
                    Some(echo) => echo == pointer_key.workspace.0.as_str(),
                    None => {
                        !self
                            .scratch
                            .static_bindings_changed
                            .contains(&pointer_key.output)
                            && self.static_follow_view_shown(
                                &pointer_key.output,
                                &pointer_key.workspace.0,
                            )
                    }
                };
            if !shown {
                return false;
            }
        }
        if self
            .world
            .settlement
            .retained
            .iter()
            .any(|r| match &r.target.kind {
                TransferKind::Window(w) => w == &retained.window,
                TransferKind::View | TransferKind::Migration => false,
            })
        {
            return false;
        }
        !self.world.settlement.retained.iter().any(|r| {
            matches!(&r.target.kind, TransferKind::Migration)
                && r.target.target_output == pointer_key.output
                && r.target.target_workspace == pointer_key.workspace.0
        })
    }

    /// Resolve one cross-output preview through the shared pair operation:
    /// read-only, never commits preview topology. `None` holds the session
    /// with no overlay, exactly as before. A genuinely empty destination
    /// (the occupied pair refuses it before resolution) falls back to
    /// the empty singleton preview the send drop commits.
    fn gesture_pair_preview(
        &mut self,
        retained: &RetainedGesture,
        x: i32,
        y: i32,
        pointer_key: &DomainKey,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Option<DragPreviewV4> {
        let Some((
            inset_source,
            inset_target,
            source_outer_gap,
            target_outer_gap,
            target_resize,
            focused,
            combined,
            closed,
        )) = self.gesture_pair_inputs(retained, pointer_key, held_scopes)
        else {
            self.set_drag_preview_trace_reason("pair-event-none");
            return None;
        };
        let ctx = PairOperationContext {
            source_domain: &inset_source,
            target_domain: &inset_target,
            source_outer_gap,
            target_outer_gap: Some(target_outer_gap),
            observed_focus: &focused,
            observed: &combined,
            closed: &closed,
        };
        match self.world.layout.run_pair_drag_preview(
            &ctx,
            target_resize,
            &retained.window,
            x,
            y,
            retained.hover.as_ref(),
        ) {
            Ok(outcome) => Some(Self::drag_preview_from_outcome(retained.id, outcome)),
            Err(_) => {
                if !self.gesture_empty_dest_eligible(retained, pointer_key, held_scopes) {
                    self.set_drag_preview_trace_reason("pair-engine-refused");
                    return None;
                }
                match self
                    .world
                    .layout
                    .run_empty_pair_drag_preview(&ctx, &retained.window)
                {
                    Ok(outcome) => Some(Self::drag_preview_from_outcome(retained.id, outcome)),
                    Err(_) => {
                        self.set_drag_preview_trace_reason("pair-engine-refused");
                        None
                    }
                }
            }
        }
    }

    /// Commit one cross-output drop through the shared pair operation at the
    /// live coordinates: `WorldLayout` commits the pointer-targeted
    /// placement atomically, and the caller retains the window transfer
    /// with member/follow settlement exactly like the send path, so
    /// arrival proof and focus behave unchanged. `Some` only on a committed
    /// placement; `None` (pair inapplicable or refused, including empty
    /// destinations with no usable domain) lets the caller fall back to
    /// the send admission.
    #[allow(clippy::too_many_arguments)]
    fn gesture_pair_drop(
        &mut self,
        retained: &RetainedGesture,
        operation_id: &str,
        output: &OutputId,
        workspace: &str,
        x: i32,
        y: i32,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Option<GestureOutcome> {
        // No pair attempt under a pending window flight for the mover
        // or a migration owning the destination cell: the fallback
        // refuses through the same send checks.
        if self
            .world
            .settlement
            .retained
            .iter()
            .any(|r| match &r.target.kind {
                TransferKind::Window(w) => w == &retained.window,
                TransferKind::View | TransferKind::Migration => false,
            })
        {
            return None;
        }
        if self.world.settlement.retained.iter().any(|r| {
            matches!(&r.target.kind, TransferKind::Migration)
                && r.target.target_output == *output
                && r.target.target_workspace == workspace
        }) {
            return None;
        }
        let pointer_key = DomainKey {
            output: output.clone(),
            workspace: WorkspaceId(workspace.to_owned()),
        };
        let (
            inset_source,
            inset_target,
            source_outer_gap,
            target_outer_gap,
            target_resize,
            focused,
            combined,
            closed,
        ) = self.gesture_pair_inputs(retained, &pointer_key, held_scopes)?;
        let ctx = PairOperationContext {
            source_domain: &inset_source,
            target_domain: &inset_target,
            source_outer_gap,
            target_outer_gap: Some(target_outer_gap),
            observed_focus: &focused,
            observed: &combined,
            closed: &closed,
        };
        match self.world.layout.run_pair_drag_drop(
            &ctx,
            target_resize,
            &retained.window,
            x,
            y,
            retained.hover.as_ref(),
        ) {
            Ok(_) => {
                let transfer = RetainedTransfer {
                    target: TransferTarget {
                        operation_id: operation_id.to_owned(),
                        kind: TransferKind::Window(retained.window.clone()),
                        target_output: output.clone(),
                        target_workspace: workspace.to_owned(),
                        follow: true,
                        held: false,
                    },
                    policy: false,
                    fresh_placement: false,
                    command_seq: None,
                    source_output: retained.home.output.clone(),
                    source_workspace: retained.home.workspace.0.clone(),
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
                };
                if let TransferKind::Window(window) = &transfer.target.kind {
                    let target = DomainKey {
                        output: transfer.target.target_output.clone(),
                        workspace: WorkspaceId(transfer.target.target_workspace.clone()),
                    };
                    self.commit_send_member(window, &target);
                }
                // Gesture mints no View supersession (preserved route
                // distinction); registration only records the follow for
                // outputs already carrying a predecessor list.
                self.register_view_follow(&transfer);
                self.world.settlement.retained.push(transfer);
                Some(GestureOutcome::Settled { committed: true })
            }
            Err(_) => None,
        }
    }

    /// Staged carrier index for gesture planning: homed Engine carriers
    /// keyed by lifetime, mirroring `execute_command`.
    fn staged_carriers(&self) -> Vec<EngineWindow> {
        let mut owned: Vec<EngineWindow> = Vec::new();
        for domain in &self.world.staged.domains {
            owned.extend(domain.windows.iter().cloned());
        }
        owned
    }
}

/// Carrier index for gesture planning: homed Engine carriers keyed by
/// lifetime.
fn by_id_of(owned: &[EngineWindow]) -> BTreeMap<&WindowId, &EngineWindow> {
    let mut by_id: BTreeMap<&WindowId, &EngineWindow> = BTreeMap::new();
    for window in owned {
        by_id.insert(&window.window, window);
    }
    by_id
}

/// Inset work-area bounds for one staged domain: the retained outer gap
/// insets once, exactly like the sweep. `None` on geometric exhaustion.
fn inset_bounds_of(
    key: &DomainKey,
    domain: &crate::world_engine::StagedDomain,
) -> Option<crate::geometry::Rect> {
    let staged = OutputDomain {
        id: key.output.clone(),
        workspace: key.workspace.clone(),
        bounds: domain.bounds,
        gap: domain.gap,
        adjacent: BTreeMap::new(),
    };
    crate::world_engine::inset_world_domain(&staged, domain.outer_gap).map(|inset| inset.bounds)
}

#[cfg(test)]
mod staged_pause_tests {
    //! Staged-observation game-pause pin: the gesture predicate exempts its
    //! own subject while the cursor predicate does not. Nested
    //! private-predicate tests; they drive the real `stage_facts_v4` lane,
    //! never a production test seam.

    use crate::directional::{OutputId, WindowId, WorkspaceId};
    use crate::gesture::GestureKind;
    use crate::session::DomainKey;
    use crate::world_engine::WorldEngine;
    use crate::world_v4_support_tests::{fact, report_full, screen};

    use super::RetainedGesture;

    pub(super) fn retained(window: &str) -> RetainedGesture {
        RetainedGesture {
            window: WindowId(window.to_owned()),
            id: 7,
            kind: GestureKind::Move,
            start_seq: 1,
            start_frame: crate::geometry::Rect {
                x: 0,
                y: 0,
                w: 40,
                h: 90,
            },
            start_cursor: Some((10, 20)),
            start_exact: true,
            modal_move: false,
            hover: None,
            home: DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId("ws-1".to_owned()),
            },
        }
    }

    #[test]
    fn game_pause_exempts_gesture_subject_only() {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let mut game = fact("game", "out-a", 0);
        game.fullscreen = Some(true);
        let report = report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![game],
            Vec::new(),
            "game",
            None,
            None,
        );
        engine.tx(|tx| tx.stage_facts_v4(&report));
        // The cursor lane pauses on a focused fullscreen game with no
        // subject exemption; the gesture lane pauses for other subjects
        // but exempts its own.
        assert!(engine.cursor_game_paused());
        assert!(engine.tx(|tx| tx.gesture_game_paused(&retained("win-a"))));
        assert!(!engine.tx(|tx| tx.gesture_game_paused(&retained("game"))));
        // No-pause control: refocusing onto a plain window on the next
        // staged observation clears both predicates.
        let clear = report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0)],
            Vec::new(),
            "win-a",
            None,
            None,
        );
        engine.tx(|tx| tx.stage_facts_v4(&clear));
        assert!(!engine.cursor_game_paused());
        assert!(!engine.tx(|tx| tx.gesture_game_paused(&retained("win-a"))));
        assert!(!engine.tx(|tx| tx.gesture_game_paused(&retained("game"))));
    }
}

#[cfg(test)]
mod float_release_mutation_tests {
    //! A refused existing-layout cross release must keep the composed bit and
    //! leave both layouts plus membership unchanged. Seeded directly from
    //! retained layouts and a positively staged destination homing; the
    //! empty-destination restage contract lives in `world_composed_maximize_tests`.

    use std::collections::BTreeSet;

    use crate::connection::HostCapabilities;
    use crate::directional::{OutputId, WindowId, WorkspaceId};
    use crate::geometry::Rect;
    use crate::seed::EngineWindow;
    use crate::session::{DomainKey, OutputDomain};
    use crate::size_hints::WindowSizeHints;
    use crate::world_engine::WorldEngine;
    use crate::world_members::MemberState;
    use crate::world_report::WindowFact;
    use crate::world_v4_support_tests::{fact, report_full, screen};

    use super::GestureOutcome;
    use super::staged_pause_tests::retained;

    const RELEASE: Rect = Rect {
        x: 900,
        y: 50,
        w: 400,
        h: 300,
    };
    const BASE: Rect = Rect {
        x: 10,
        y: 10,
        w: 200,
        h: 150,
    };
    const SIBLING: Rect = Rect {
        x: 0,
        y: 0,
        w: 400,
        h: 560,
    };
    const TILE: Rect = Rect {
        x: 900,
        y: 0,
        w: 40,
        h: 90,
    };

    fn domain(output: &str, workspace: &str, x: i32) -> OutputDomain {
        OutputDomain {
            id: OutputId(output.to_owned()),
            workspace: WorkspaceId(workspace.to_owned()),
            bounds: Rect {
                x,
                y: 0,
                w: 800,
                h: 560,
            },
            gap: 0,
            adjacent: Default::default(),
        }
    }

    fn window(id: &str, output: &str, workspace: &str, rect: Rect, floating: bool) -> EngineWindow {
        EngineWindow {
            window: WindowId(id.to_owned()),
            output: OutputId(output.to_owned()),
            workspace: WorkspaceId(workspace.to_owned()),
            rect,
            floating,
            fit_excluded: false,
            fullscreen: false,
            maximized: false,
            sticky: false,
            fixed_auto: false,
            fixed_suppress: false,
            hints: WindowSizeHints::none(),
        }
    }

    fn row(id: &str, output: &str, x: i32, rect: Rect) -> WindowFact {
        let mut row = fact(id, output, x);
        row.maximized = None;
        row.sticky = None;
        row.rect = Some(rect);
        row
    }

    #[test]
    fn refused_existing_layout_cross_release_retains_composed_bit() {
        let mut engine = WorldEngine::new_test_bound_with_capabilities(
            "gen-1",
            "adapter-1",
            HostCapabilities {
                maximize: false,
                fullscreen: true,
                ..HostCapabilities::default()
            },
        )
        .expect("generation");
        let source = DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId("ws-1".to_owned()),
        };
        let destination = DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId("ws-2".to_owned()),
        };
        let mover = WindowId("win-a".to_owned());
        engine
            .world
            .workspace
            .mapping
            .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
        engine
            .world
            .workspace
            .mapping
            .insert("out-b".to_owned(), vec!["ws-2".to_owned()]);
        engine.world.workspace.members.insert(
            mover.clone(),
            MemberState {
                home: source.clone(),
                floating: true,
                minimized: false,
                geometry: Some(BASE),
            },
        );
        engine.world.intent.restored_floats.insert(mover.clone());

        engine
            .world
            .layout
            .reconcile_fresh(
                &domain("out-a", "ws-1", 0),
                0,
                &WindowId("win-b".to_owned()),
                &[
                    window("win-b", "out-a", "ws-1", SIBLING, false),
                    window("win-a", "out-a", "ws-1", BASE, true),
                ],
            )
            .expect("source layout");
        assert!(
            engine
                .world
                .layout
                .adopt_float_placement(&source, &mover, BASE)
        );
        assert_eq!(
            engine
                .world
                .layout
                .exception_float_geometry(&source, &mover),
            Some(BASE)
        );

        // Stale duplicate: the destination keeps its own record for the
        // mover while the mover floats at its source.
        engine
            .world
            .layout
            .reconcile_fresh(
                &domain("out-b", "ws-2", 800),
                0,
                &WindowId("win-c".to_owned()),
                &[
                    window("win-c", "out-b", "ws-2", TILE, false),
                    window("win-a", "out-b", "ws-2", RELEASE, true),
                ],
            )
            .expect("destination layout");
        assert_eq!(
            engine
                .world
                .layout
                .exception_float_geometry(&destination, &mover),
            None
        );
        engine
            .world
            .runtime
            .composed_maximized
            .insert(mover.clone());

        let release = report_full(
            1,
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                row("win-a", "out-b", 0, RELEASE),
                row("win-c", "out-b", 900, TILE),
            ],
            vec![],
            "win-a",
            None,
            None,
        );
        engine.tx(|tx| tx.stage_facts_v4(&release));
        engine.tx(|tx| tx.build_staged_domains());
        assert!(
            engine
                .world
                .staged
                .domains
                .iter()
                .any(|staged| staged.key == destination && staged.readable)
        );
        assert_eq!(
            engine.tx(|tx| tx.logical_homing(&mover)),
            Some(destination.clone()),
            "the release positively homes at the destination"
        );

        let outcome = engine
            .tx(|tx| tx.gesture_float_release(&retained("win-a"), RELEASE, &mut BTreeSet::new()));
        assert!(matches!(
            outcome,
            GestureOutcome::Settled { committed: false }
        ));
        assert!(
            engine.world.runtime.composed_maximized.contains(&mover),
            "bit retained on refusal"
        );
        assert_eq!(
            engine
                .world
                .layout
                .exception_float_geometry(&source, &mover),
            Some(BASE),
            "source geometry unchanged"
        );
        assert_eq!(
            engine.world.layout.retained_float_geometry(&source, &mover),
            Some(BASE),
            "source durable placement unchanged"
        );
        assert_eq!(
            engine
                .world
                .layout
                .exception_float_geometry(&destination, &mover),
            None,
            "destination duplicate unchanged"
        );
        assert_eq!(
            engine.world.workspace.members.get(&mover).map(|m| &m.home),
            Some(&source),
            "membership unchanged"
        );
    }
}
