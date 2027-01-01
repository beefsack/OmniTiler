//! Staged observation and logical homing for the world transition.
//!
//! Split from [crate::world_engine]: same impl WorldEngine ownership,
//! only relocated for source size. Stages screens, view echoes, and raw
//! facts into staged domains, assigns every fact a logical homing, and
//! retains the core-owned live topology directional commands resolve
//! against. No behavior change.

use crate::world_transaction::WorldTransaction;
use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{Direction, OutputId, WindowId, WorkspaceId};
use crate::geometry::Rect;
use crate::policy::ScaledResize;
use crate::seed::EngineWindow;
use crate::session::{DomainKey, OutputDomain};
use crate::world_engine::{StagedDomain, StagedObservation, WorldEngine};
use crate::world_report::{
    AuthorityScope, HoldReason, RowDiagnostic, RowDiagnosticKind, RowDiagnosticLane, TransferKind,
    WorldReportV4,
};

impl WorldTransaction<'_> {
    /// Retain (or fence) the core-owned live output topology from one
    /// accepted report, before any command planning on that same report.
    /// A report with every screen complete and carrying valid FULL
    /// rectangles replaces the map; anything else (no screens, incomplete
    /// screens, missing or invalid rectangles, duplicate output ids)
    /// clears it, so topology-dependent operations fence until the next
    /// complete report. Screen completeness is independent of unrelated
    /// window-read failures: `inventory_complete` (window inventory) never
    /// gates topology retention. Never infers geometry from work areas or
    /// window frames.
    pub(crate) fn retain_live_topology(&mut self) {
        if self.connection.workspace_mode_setting() == crate::workspace_scope::WorkspaceMode::Shared
        {
            // A held output does not receive shared selections and can
            // carry a stale mirror. Elect only after post convergence,
            // keeping the last carrier when no current screen qualifies.
            let workspace = &mut self.world.workspace;
            if let Some(carrier) = self
                .world
                .staged
                .screens
                .iter()
                .map(|screen| &screen.output.0)
                .filter(|output| {
                    workspace.views.get(*output).is_some_and(|view| {
                        workspace
                            .mapping
                            .get(*output)
                            .is_some_and(|ring| ring.contains(view))
                    })
                })
                .min()
                && workspace.last_shared_carrier.as_ref() != Some(carrier)
            {
                workspace.last_shared_carrier = Some(carrier.clone());
            }
        } else {
            // The carrier is Shared-session state: a report processed
            // outside Shared clears it so a later return canonicalizes
            // from the first live output, not a stale earlier session.
            self.world.workspace.last_shared_carrier = None;
        }
        let mut fresh: BTreeMap<String, Rect> = BTreeMap::new();
        let mut complete = !self.world.staged.screens.is_empty();
        for screen in &self.world.staged.screens {
            if !screen.complete {
                complete = false;
                break;
            }
            let Some(rect) = screen.full_rect else {
                complete = false;
                break;
            };
            if screen.output.0.is_empty()
                || !crate::bounds::valid_carried_rect(rect.x, rect.y, rect.w, rect.h)
                || fresh.insert(screen.output.0.clone(), rect).is_some()
            {
                complete = false;
                break;
            }
        }
        if complete {
            self.world.workspace.live_topology = fresh;
        } else {
            self.world.workspace.live_topology.clear();
        }
    }

    /// Live FULL rectangles as shared selector entries, in stable output
    /// order. Empty when no complete topology is retained.
    pub(crate) fn live_topology_entries(&self) -> Vec<crate::output_selection::OutputEntry> {
        self.world
            .workspace
            .live_topology
            .iter()
            .map(|(id, rect)| crate::output_selection::OutputEntry {
                id: OutputId(id.clone()),
                rect: *rect,
            })
            .collect()
    }

    /// Staged logical homing for one window, if the staged observation
    /// assigns it to a known logical workspace.
    pub(crate) fn staged_homing(&self, window: &WindowId) -> Option<DomainKey> {
        self.world.staged.homing.get(window).cloned()
    }

    /// Whether one window rides a narrowly held row this report: live
    /// presence with no usable facts. Held windows keep membership and
    /// slots but authorize no writes.
    pub(crate) fn is_held_window(&self, window: &WindowId) -> bool {
        self.world
            .staged
            .held_windows
            .iter()
            .any(|held| held.window == *window)
    }

    /// Narrow hold in any form: a staged held row, a derived
    /// classification hold from a present derived entry, or omission
    /// from an incomplete inventory with no staged fact (the shape
    /// adapters report for one unreadable window: no fact, no held
    /// row, `inventory_complete: false`). Complete-inventory
    /// omission keeps lane authority (proven departure; the
    /// fail-closed carrier in `derived_for` still governs
    /// classification consumers). A narrowly held window keeps its
    /// retained home and authorizes no membership control.
    pub(crate) fn is_narrowly_held_window(&self, window: &WindowId) -> bool {
        self.is_held_window(window)
            || self
                .world
                .staged
                .derived
                .get(window)
                .is_some_and(|derived| derived.hold)
            || (!self.world.staged.observation.inventory_complete
                && !self.world.staged.facts.contains_key(window))
    }

    /// Whether one window stages hidden this report: raw minimized or
    /// host-hidden known-true. Per-window staged truth only, never a
    /// report-wide inventory verdict; unknown (`None`) is not hidden.
    pub(crate) fn staged_hidden(&self, window: &WindowId) -> bool {
        self.world
            .staged
            .facts
            .get(window)
            .is_some_and(|fact| fact.minimized == Some(true) || fact.host_hidden == Some(true))
    }

    /// Parkable exceptions and tiled leaves in `key` this report keeps
    /// off the visible map. The union of the former lanes, with
    /// closed, rehomed, and excluded windows excluded by all:
    ///
    /// - Positive proof (visible exceptions, and already-parked
    ///   records alike): the state-neutral level-triggered path is on,
    ///   `suppression_owned` is known-true, `minimized` is known-false,
    ///   the fact is not held/excluded, and the window is homed in
    ///   `key` and not closed. Held/unreadable facts never qualify
    ///   here; a close always wins.
    /// - Retention (already-parked records only): missing or held facts
    ///   retain the record, as do readable facts that don't rule out
    ///   owned suppression. A known minimise still leaves parked
    ///   storage. Retention authorises nothing by itself.
    pub(crate) fn suppressed_for(
        &self,
        key: &DomainKey,
        closed_windows: &[WindowId],
    ) -> BTreeSet<WindowId> {
        let mut suppressed = BTreeSet::new();
        let positive_proof = self.connection.level_triggered_visibility()
            && self.connection.state_neutral_suppression();
        let inventory_complete = self.world.staged.observation.inventory_complete;
        // Stream the already-disjoint lanes (topology-validated):
        // visible exceptions, suppressed exceptions, then tiled
        // leaves. Suppressed leaves are a subset of the tiled leaves,
        // so they ride the tiled stream when positive proof can park
        // a visible leaf; with the capability off there is no ordinary
        // tile scan, and already-suppressed leaves stream alone so
        // retention survives. No candidate set is built.
        let mut consider = |window: &WindowId, already_suppressed: bool| {
            if closed_windows.contains(window) {
                return;
            }
            // Homing normally comes from this report's facts. A parked
            // record with no fact at all under an incomplete inventory
            // is a narrow hold: its retained home stands in for the
            // missing homing entry, so absence retains instead of
            // dropping into the minimise lane. A complete inventory
            // proves the departure and keeps the staged gate.
            let homed = self.effectively_homed_in(window, key)
                || (!inventory_complete
                    && already_suppressed
                    && !self.world.staged.facts.contains_key(window)
                    && self.core_homing(window).as_ref() == Some(key));
            if !homed {
                return;
            }
            let Some(fact) = self.world.staged.facts.get(window) else {
                // Unknown this report: only an already-parked record
                // retains; a visible leaf/exception never parks on absence.
                if already_suppressed {
                    suppressed.insert(window.clone());
                }
                return;
            };
            if fact.minimized == Some(true) {
                // Known minimise leaves parked storage for the minimise lane.
                return;
            }
            let derived = self.derived_for(window);
            if derived.excluded || derived.own_excluded {
                return;
            }
            if positive_proof
                && fact.visibility.suppression_owned == Some(true)
                && fact.minimized == Some(false)
                && derived.hidden
                && !derived.hold
                && (already_suppressed
                    || self.world.layout.has_parkable_exception(key, window)
                    || self.world.layout.is_tiled_window(key, window))
            {
                suppressed.insert(window.clone());
                return;
            }
            if already_suppressed
                && (derived.hold || fact.visibility.suppression_owned != Some(false))
            {
                suppressed.insert(window.clone());
            }
        };
        for window in self.world.layout.exception_windows(key) {
            consider(window, false);
        }
        for window in self.world.layout.suppressed_exception_windows(key) {
            consider(window, true);
        }
        if positive_proof {
            for window in self.world.layout.tiled_windows(key) {
                let already_suppressed = self.world.layout.has_suppressed_leaf(key, window);
                consider(window, already_suppressed);
            }
        } else {
            for window in self.world.layout.suppressed_leaf_windows(key) {
                consider(window, true);
            }
        }
        suppressed
    }

    /// Effective retained home for `window` against the layout key
    /// `key`: staged homing already names `key`, or a retained
    /// whole-workspace migration flight targets `key`, lists `window`
    /// as a member, and staged homing still names that flight's source
    /// key. The second lane covers in-flight cross-output migration:
    /// the command commit already moved the layout domain to the
    /// target key while native facts (and therefore staged homing)
    /// still report the source output, so the retained leaf lives in
    /// `key` even though its staged home is the old source key. The old
    /// home is accepted only with that matching retained migration
    /// proof; no other stale homing qualifies.
    fn effectively_homed_in(&self, window: &WindowId, key: &DomainKey) -> bool {
        let Some(homed) = self.world.staged.homing.get(window) else {
            return false;
        };
        if homed == key {
            return true;
        }
        self.world.settlement.retained.iter().any(|retained| {
            matches!(&retained.target.kind, TransferKind::Migration)
                && retained.target.target_output == key.output
                && retained.target.target_workspace == key.workspace.0
                && homed.output == retained.source_output
                && homed.workspace.0 == retained.source_workspace
                && retained.members.contains(window)
        })
    }

    /// Supplemental current-report hints for retained tiled leaves of
    /// `key` that owned suppression hides this report. Eligibility
    /// mirrors the positive-proof lane of [`Self::suppressed_for`]:
    /// state-neutral level-triggered suppression on, `suppression_owned`
    /// known-true, `minimized` known-false, derived hidden yet neither
    /// held nor excluded, effectively homed in `key` (see
    /// [`Self::effectively_homed_in`]), not closed, and a retained
    /// tiled leaf of `key`. Declared hints default to
    /// [`WindowSizeHints::none`](crate::size_hints::WindowSizeHints::none)
    /// for a fact carrying none, exactly like visible staged entries,
    /// and merge retained learned minima ([`Self::effective_hints`]);
    /// only a non-empty effective result is inserted. The derived
    /// classification gates first, so a held fact (classification holds
    /// ordinary tiled windows whose hints are unknown) yields no entry
    /// in either lane. Projection input only: no observation, membership,
    /// or authority is added. Host-owned and other hosts without the
    /// capability pair get an empty map, so their inputs are unchanged.
    pub(crate) fn hidden_tiled_hints_for(
        &self,
        key: &DomainKey,
    ) -> BTreeMap<WindowId, crate::size_hints::WindowSizeHints> {
        let mut hints = BTreeMap::new();
        if !self.connection.level_triggered_visibility()
            || !self.connection.state_neutral_suppression()
        {
            return hints;
        }
        for window in self.world.layout.tiled_windows(key) {
            if self.world.staged.closes.contains(window) || !self.effectively_homed_in(window, key)
            {
                continue;
            }
            let Some(fact) = self.world.staged.facts.get(window) else {
                continue;
            };
            if fact.visibility.suppression_owned != Some(true) || fact.minimized != Some(false) {
                continue;
            }
            let derived = self.derived_for(window);
            if !derived.hidden || derived.hold || derived.excluded || derived.own_excluded {
                continue;
            }
            let declared = fact
                .hints
                .unwrap_or_else(crate::size_hints::WindowSizeHints::none);
            let effective = self.effective_hints(window, declared);
            if effective != crate::size_hints::WindowSizeHints::none() {
                hints.insert(window.clone(), effective);
            }
        }
        hints
    }

    /// Refresh the layout's frame-scoped supplemental hints from the
    /// current staged report (see [`Self::hidden_tiled_hints_for`]).
    /// Runs at the end of `build_staged_domains`, the one point where
    /// homing is freshly assigned (restage clears it), so command
    /// planning, convergence, repair, and publish on this report all
    /// read the same map; a capability-off or fact-less report clears
    /// it. Iteration follows the layout domains as they stand at that
    /// build, so a same-report command commit that already moved a
    /// domain (cross-output migration) is seen under its new key and
    /// its in-flight hidden members are kept by the retained-migration
    /// lane of [`Self::effectively_homed_in`]; command paths that
    /// restage after their commit refresh again under the new keys.
    /// Learned minima cannot change for a hidden window within a
    /// report (learning requires a visible eligible fact); builds on
    /// command paths after `settle_frames` refresh again, while a
    /// plain no-command report publishes from the pre-settlement
    /// build - harmless for the same reason, and a window visible by
    /// publish time is read through its observed entry, not this
    /// supplemental map.
    fn refresh_hidden_tiled_hints(&mut self) {
        let mut hints = BTreeMap::new();
        if self.connection.level_triggered_visibility()
            && self.connection.state_neutral_suppression()
        {
            for key in self.world.layout.domain_keys() {
                hints.extend(self.hidden_tiled_hints_for(&key));
            }
        }
        self.world.layout.set_hidden_tiled_hints(hints);
    }

    /// Whether one window is safety/own-process excluded this report.
    /// Excluded windows hold no membership, slot, or control, complete
    /// and incomplete alike.
    pub(crate) fn is_excluded_window(&self, window: &WindowId) -> bool {
        self.world.staged.excluded.contains(window)
    }

    /// Core-derived classification for one staged window. Missing entries
    /// (never expected: facts and derived stage together) fail closed to
    /// a held carrier: no float, no tile, no geometry.
    pub(crate) fn derived_for(
        &self,
        window: &WindowId,
    ) -> crate::window_classify::ClassifiedWindow {
        self.world.staged.derived.get(window).copied().unwrap_or(
            crate::window_classify::ClassifiedWindow {
                floating: false,
                fit_excluded: true,
                fixed_auto: false,
                fixed_suppress: false,
                app_rule_float: false,
                retained_tile_pin: false,
                overlay_fullscreen: false,
                overlay_maximized: false,
                sticky: false,
                hidden: false,
                hold: true,
                hold_for_missing_detached_home: false,
                excluded: true,
                own_excluded: false,
                border_only: false,
            },
        )
    }

    /// Output owning one logical workspace id, if any ring names it.
    /// Floating-only fallback: a floating window's physical frame stays
    /// put while its logical home crosses outputs, so the physical
    /// `fact.output` no longer names the logical screen. Tiled rows
    /// never use this: physical screen affinity is their arrival proof.
    pub(crate) fn owning_output(&self, workspace: &str) -> Option<OutputId> {
        for (output, ring) in &self.world.workspace.mapping {
            if ring.iter().any(|id| id == workspace) {
                return Some(OutputId(output.clone()));
            }
        }
        None
    }

    /// Screen completeness from the staged observation: `None` when the
    /// screen is not reported at all.
    pub(crate) fn screen_complete(&self, output: &OutputId) -> Option<bool> {
        self.world
            .staged
            .screens
            .iter()
            .find(|screen| screen.output == *output)
            .map(|screen| screen.complete)
    }

    /// Effective view for one screen: the staged echo when it names a
    /// known ring member (adapter truth wins; only host-owned outputs
    /// stage echoes, from the native current map), else the retained core
    /// view when it names one, else the ring head. `None` when the screen
    /// owns no ring. Native-free outputs always resolve through the
    /// retained core view.
    pub(crate) fn effective_view(&self, output: &OutputId) -> Option<String> {
        let ring = self.world.workspace.mapping.get(&output.0)?;
        if ring.is_empty() {
            return None;
        }
        if let Some(echo) = self.world.staged.echoes.get(&output.0)
            && ring.iter().any(|id| id == echo)
        {
            return Some(echo.clone());
        }
        if let Some(view) = self.world.workspace.views.get(&output.0)
            && ring.iter().any(|id| id == view)
        {
            return Some(view.clone());
        }
        ring.first().cloned()
    }

    /// Logical command view for one output: the retained logical current
    /// (`workspace.views`) when it names a ring member, else the
    /// [`Self::effective_view`] fallback. Positional command resolution
    /// (`SelectRelative` including shared-roster padding, `SelectPrevious`),
    /// selection retention's changed/departing checks, and the unhomed
    /// detached correlation anchor resolve against this view so user intent
    /// follows the preceding commands, never a native echo that has not
    /// arrived (or has arrived from an older intent). This is command
    /// resolution only: it is never physical proof, and `effective_view`
    /// keeps serving membership, homing, and other physical reads.
    pub(crate) fn logical_command_view(&self, output: &OutputId) -> Option<String> {
        let ring = self.world.workspace.mapping.get(&output.0)?;
        if ring.is_empty() {
            return None;
        }
        if let Some(view) = self.world.workspace.views.get(&output.0)
            && ring.iter().any(|id| id == view)
        {
            return Some(view.clone());
        }
        self.effective_view(output)
    }

    /// Reported echo for one screen, when the adapter names a known ring
    /// member. Unknown echoes never authorize homing or views.
    pub(crate) fn known_echo(&self, output: &OutputId) -> Option<String> {
        let echo = self.world.staged.echoes.get(&output.0)?;
        if self
            .world
            .workspace
            .mapping
            .get(&output.0)
            .is_some_and(|ring| ring.iter().any(|id| id == echo))
        {
            Some(echo.clone())
        } else {
            None
        }
    }

    /// Rehome a retained key off a removed screen onto its displaced
    /// survivor, keeping the logical id. `None` when the key is live or
    /// no live survivor hosts it.
    pub(crate) fn rehome_displaced(&self, key: DomainKey) -> Option<DomainKey> {
        crate::world_members::rehome_displaced_in(
            &self.world.workspace.mapping,
            &self.world.workspace.displaced,
            key,
        )
    }
}

impl WorldEngine {
    #[cfg(test)]
    pub(crate) fn capture_observation_v4(report: &WorldReportV4) -> StagedObservation {
        Self::capture_effective_observation_v4(report, report)
    }

    /// Capture observation lanes without promoting held native currency or
    /// view attempts into authority. Raw window facts remain verbatim; replay
    /// equality and request sizing use the original report. `closed` is the
    /// effective lane, so proof-inferred closes ride the ordinary close
    /// lanes at adoption; grading never rewrites `closed`, and digest/replay
    /// still key on the original report upstream.
    pub(crate) fn capture_effective_observation_v4(
        report: &WorldReportV4,
        effective: &WorldReportV4,
    ) -> StagedObservation {
        StagedObservation {
            inventory_complete: report.inventory_complete,
            observation_seq: report.observation_seq,
            raw_windows: report.windows.clone(),
            closed: effective.closed.clone(),
            native: effective.native.clone(),
            cursor: report.cursor,
            pointer_activity: report.pointer_activity,
            warp_spent: report.warp_spent.clone(),
            cursor_hit: report.cursor_hit.clone(),
            focused_global: report.focused_global.clone(),
            foreground_known: report.foreground_known,
            action_foreground: report.action_foreground.clone(),
            action_cached: report.action_cached.clone(),
            action_outputs: report.action_outputs.clone(),
            primary_output: report.primary_output.clone(),
            gesture: report.gesture.clone(),
            monotonic_ms: report.monotonic_ms,
            creation_attempts: report.creation_attempts.clone(),
            property_attempts: report
                .state_attempts
                .iter()
                .map(crate::world_attempts::PropertyAttempt::from_state_attempt)
                .chain(
                    report
                        .member_attempts
                        .iter()
                        .map(crate::world_attempts::PropertyAttempt::from_member_attempt),
                )
                .chain(
                    effective
                        .view_attempts
                        .iter()
                        .map(crate::world_attempts::PropertyAttempt::from_view_attempt),
                )
                .chain(
                    report
                        .frames
                        .iter()
                        .map(crate::world_attempts::PropertyAttempt::from_frame_attempt),
                )
                .collect(),
            visibility_normalized: false,
            focus_feedback: report.focus_feedback.clone(),
            intent_records: report.intent_records.clone(),
        }
    }
}

impl WorldTransaction<'_> {
    /// Classification-only restage from retained stable capture inputs:
    /// rebuilds derived classification, held-row diagnostic scopes,
    /// diagnostics, and index carriers in place without copying raw/effective
    /// capture lanes or re-ingesting intent/visibility. Preserves echoes,
    /// revision, and batch focus state; clears derived domains and homing.
    pub(crate) fn restage_classification(&mut self) {
        self.restage_classification_for_unfloat(None);
    }

    pub(crate) fn restage_classification_for_unfloat(&mut self, subject: Option<&WindowId>) {
        let derived = {
            let mut ctx = crate::world_classification::StageClassificationContext::new(
                self.connection,
                self.world,
            );
            ctx.explicit_unfloat = subject;
            let input = crate::world_classification::StageClassificationInput {
                windows: &self.world.staged.effective_windows,
                closed: &self.world.staged.observation.closed,
                screens: &self.world.staged.screens,
                primary_output: self.world.staged.observation.primary_output.as_ref(),
                held_screens: &self.world.staged.held_screens,
                held_windows: &self.world.staged.held_windows,
                held_native: &self.world.staged.held_native,
                held_attempts: &self.world.staged.held_attempts,
                presentation: self.world.staged.presentation_v4.as_ref(),
                state_attempts: crate::world_classification::StateAttemptSource::Normalized(
                    &self.world.staged.observation.property_attempts,
                ),
            };
            crate::world_classification::classify_stage(&ctx, input)
        };
        self.world.staged.apply_derived(derived);
    }

    /// Occupied logical ids on one screen's ring: homed non-sticky
    /// facts, for trailing lifecycle and send-ring resolution. Held rows
    /// count through their retained homes: a narrow hold is live
    /// presence, never an empty workspace.
    pub(crate) fn ring_occupied(&self, output: &OutputId) -> BTreeSet<String> {
        let mut occupied = BTreeSet::new();
        if let Some(ring) = self.world.workspace.mapping.get(&output.0) {
            for id in ring {
                let key = DomainKey {
                    output: output.clone(),
                    workspace: WorkspaceId(id.clone()),
                };
                for (window, homed) in &self.world.staged.homing {
                    if homed == &key
                        && self
                            .world
                            .staged
                            .facts
                            .get(window)
                            .is_some_and(|fact| fact.sticky != Some(true))
                    {
                        occupied.insert(id.clone());
                        break;
                    }
                }
                if occupied.contains(id) {
                    continue;
                }
                for held in &self.world.staged.held_windows {
                    if self.core_homing(&held.window).as_ref() == Some(&key) {
                        occupied.insert(id.clone());
                        break;
                    }
                }
            }
        }
        occupied
    }

    /// Explicit trailing-spare designation for one output's final ring
    /// row: the trailing id when the final row is the empty unoccupied
    /// lifecycle spare, else `None`. Shared mode unions occupancy across
    /// all outputs (a workspace occupied anywhere survives everywhere);
    /// per-output modes use that output's non-sticky homed facts only.
    /// Incomplete inventory, an incomplete screen, a missing ring, or a
    /// native-order conflict fails closed to `None`. Visibility, native
    /// binding, and retention never disqualify: the marker names the
    /// existing lifecycle role only. Empty means no non-sticky homed fact
    /// for the id, mirroring the converge lifecycle facts.
    pub(crate) fn trailing_marked_id(&self, output: &str) -> Option<String> {
        if !self.world.staged.observation.inventory_complete {
            return None;
        }
        if !self
            .world
            .staged
            .screens
            .iter()
            .find(|screen| screen.output.0 == output)
            .is_some_and(|screen| screen.complete)
        {
            return None;
        }
        if self.native_order_conflict() {
            return None;
        }
        let ring = self.world.workspace.mapping.get(output)?;
        let last = ring.last()?;
        let occupied: BTreeSet<String> = if self.connection.workspace_mode_setting()
            == crate::workspace_scope::WorkspaceMode::Shared
        {
            let mut union = BTreeSet::new();
            for out in self.world.workspace.mapping.keys() {
                union.extend(self.ring_occupied(&OutputId(out.clone())));
            }
            union
        } else {
            self.ring_occupied(&OutputId(output.to_owned()))
        };
        let last_occupied = occupied.contains(last.as_str());
        if crate::workspace::trailing_reusable(!last_occupied, last_occupied) {
            Some(last.clone())
        } else {
            None
        }
    }

    /// Homing for an explicitly closed id: retained session homing when
    /// known (remapped off removed screens), else `None` (nothing to
    /// forget).
    pub(crate) fn homing_for_closed(&self, window: &WindowId) -> Option<DomainKey> {
        let key = self.retained_homing(window)?;
        self.rehome_displaced(key)
    }

    /// Strip one logical workspace id from every ring except `keep`.
    pub(crate) fn take_workspace_from_all(&mut self, id: &str, keep: &str) {
        for (output, list) in self.world.workspace.mapping.iter_mut() {
            if output != keep {
                list.retain(|kept| kept != id);
            }
        }
    }

    /// Move the retained tiling mode for one logical workspace from one
    /// screen to another, so manual toggles follow displacement and return
    /// instead of reseeding from the saved default.
    pub(crate) fn carry_tiling(&mut self, workspace: &str, from_output: &str, to_output: &str) {
        if from_output == to_output {
            return;
        }
        let from = DomainKey {
            output: OutputId(from_output.to_owned()),
            workspace: WorkspaceId(workspace.to_owned()),
        };
        if let Some(mode) = self.world.workspace.tiling.remove(&from) {
            self.world.workspace.tiling.insert(
                DomainKey {
                    output: OutputId(to_output.to_owned()),
                    workspace: WorkspaceId(workspace.to_owned()),
                },
                mode,
            );
        }
    }

    /// Build the staged domains: assign every fact to a logical workspace
    /// and project one [`StagedDomain`] per known logical id. Runs after
    /// ring/view convergence and view settlement, so homing assigns
    /// against adapter truth.
    pub(crate) fn build_staged_domains(&mut self) {
        self.scratch.fresh_crossings.clear();
        let mut homing: BTreeMap<WindowId, DomainKey> = BTreeMap::new();
        // Stage admitted facts only: own-process exclusion and known
        // safety exclusions never home (logical_homing enforces both).
        let mut staged_ids: Vec<WindowId> = self.world.staged.facts.keys().cloned().collect();
        staged_ids.sort_by(|a, b| a.0.cmp(&b.0));
        for window in &staged_ids {
            if let Some(key) = self.logical_homing(window) {
                homing.insert(window.clone(), key);
            }
        }
        self.world.staged.homing = homing;
        self.project_staged_domains();
    }

    fn project_staged_domains(&mut self) {
        let mut domains: Vec<StagedDomain> = Vec::new();
        let mut rings: Vec<(String, Vec<String>)> = self
            .world
            .workspace
            .mapping
            .iter()
            .map(|(output, ring)| (output.clone(), ring.clone()))
            .collect();
        rings.sort_by(|a, b| a.0.cmp(&b.0));
        for (output, ring) in rings {
            let screen = self
                .world
                .staged
                .screens
                .iter()
                .find(|screen| screen.output.0 == output);
            let held = self
                .world
                .staged
                .held_screens
                .iter()
                .any(|held| held.output.0 == output);
            let (work_area, gap, outer_gap, complete, scale_overflow, resize) = match screen {
                Some(screen) => {
                    // Per-output physical gaps and resize metrics: the logical
                    // settings/constants scaled once by this screen's scale.
                    // An overflowing scale holds the scope as unreadable with
                    // a staged diagnostic (never a clamped gap, never silent,
                    // never unscaled physics).
                    let gaps = self.connection.scaled_gaps(screen.scale);
                    let resize = ScaledResize::from_scale(screen.scale);
                    match (gaps, resize) {
                        (Some((gap, outer_gap)), Some(resize)) => (
                            screen.work_area,
                            gap,
                            outer_gap,
                            screen.complete,
                            false,
                            resize,
                        ),
                        _ => (
                            screen.work_area,
                            0,
                            0,
                            screen.complete,
                            true,
                            ScaledResize::zeroed(),
                        ),
                    }
                }
                // No screen row: the domain is already unreadable and these
                // metrics are never consumed by an operation.
                None => (None, 0, 0, false, false, ScaledResize::unscaled()),
            };
            if scale_overflow {
                // Restaging runs twice per report (pre/post settlement), so
                // guard the duplicate: one diagnostic per overflowing output.
                let diagnostic = RowDiagnostic {
                    scope: AuthorityScope::Output(OutputId(output.clone())),
                    row: RowDiagnosticLane::Screen,
                    id: Some(output.clone()),
                    kind: RowDiagnosticKind::Unreadable,
                };
                if !self.world.staged.diagnostics.contains(&diagnostic) {
                    self.world.staged.diagnostics.push(diagnostic);
                }
            }
            for id in ring {
                let key = DomainKey {
                    output: OutputId(output.clone()),
                    workspace: WorkspaceId(id),
                };
                let mut windows = Vec::new();
                let mut minimized = Vec::new();
                let mut unreadable = Vec::new();
                for (window, homed) in &self.world.staged.homing {
                    if homed != &key {
                        continue;
                    }
                    let Some(fact) = self.world.staged.facts.get(window) else {
                        continue;
                    };
                    let classified = self.derived_for(window);
                    if classified.hidden {
                        minimized.push(window.clone());
                    } else if classified.hold {
                        // Held dependent classification: keep the retained
                        // home with no managed geometry, never silent
                        // absence, never inferred close.
                        unreadable.push(window.clone());
                    } else if let Some(rect) = fact.rect {
                        windows.push(EngineWindow {
                            window: window.clone(),
                            output: key.output.clone(),
                            workspace: key.workspace.clone(),
                            rect,
                            floating: classified.floating,
                            fit_excluded: classified.fit_excluded,
                            fullscreen: classified.overlay_fullscreen,
                            maximized: classified.overlay_maximized,
                            sticky: classified.sticky,
                            fixed_auto: classified.fixed_auto,
                            fixed_suppress: classified.fixed_suppress,
                            // Proven floats keep membership; the `none`
                            // below is a placeholder, never write truth.
                            hints: fact
                                .hints
                                .unwrap_or(crate::size_hints::WindowSizeHints::none()),
                        });
                    } else {
                        unreadable.push(window.clone());
                    }
                }
                let mut closed = Vec::new();
                for id in &self.world.staged.closes.clone() {
                    if self.homing_for_closed(id).as_ref() == Some(&key) {
                        closed.push(id.clone());
                    }
                }
                let focused = if self.world.staged.observation.focused_global.is_empty() {
                    WindowId(String::new())
                } else {
                    let active = WindowId(self.world.staged.observation.focused_global.clone());
                    let homed_here = self.world.staged.homing.get(&active).as_ref() == Some(&&key);
                    let active_live = self.world.staged.facts.get(&active).is_some_and(|_| {
                        let classified = self.derived_for(&active);
                        !classified.hidden && !classified.hold
                    });
                    if homed_here && active_live {
                        active
                    } else {
                        WindowId(String::new())
                    }
                };
                // Host-owned domains need a complete inventory to read.
                let inventory_readable = !self.connection.host_owned_workspace_domains()
                    || self.world.staged.observation.inventory_complete;
                let readable = complete
                    && inventory_readable
                    && work_area.is_some()
                    && unreadable.is_empty()
                    && !held
                    && !scale_overflow;
                let hold = if held {
                    // Identifiable bad screen row: the scope holds as
                    // unreadable (diagnostic already staged), never an
                    // inferred work area, never silent.
                    Some(HoldReason::Unreadable)
                } else if scale_overflow {
                    // Unscalable geometry: the overflowing scale holds as
                    // unreadable (diagnostic staged above), never clamped.
                    Some(HoldReason::Unreadable)
                } else if !complete || !inventory_readable {
                    Some(HoldReason::IncompleteInventory)
                } else if !unreadable.is_empty() {
                    Some(HoldReason::Unreadable)
                } else {
                    None
                };
                domains.push(StagedDomain {
                    key,
                    bounds: work_area.unwrap_or(Rect {
                        x: 0,
                        y: 0,
                        w: 0,
                        h: 0,
                    }),
                    gap,
                    outer_gap,
                    resize,
                    windows,
                    minimized,
                    unreadable,
                    closed,
                    readable,
                    hold,
                    focused,
                });
            }
        }
        self.world.staged.domains = domains;
        self.refresh_hidden_tiled_hints();
    }

    /// Retained logical homing for one window: the single-owner core
    /// membership map, remapped off removed screens onto the displaced
    /// survivor. Layout sessions never authorize homing.
    pub(crate) fn retained_homing(&self, window: &WindowId) -> Option<DomainKey> {
        self.core_homing(window)
    }

    /// A detached fact does not assign a logical home. Only the retained
    /// same-lifetime home on its exact output survives this observation.
    pub(crate) fn retained_detached_home(&self, window: &WindowId) -> Option<&DomainKey> {
        let fact = self.world.staged.facts.get(window)?;
        let surface = fact.detached_surface.as_ref()?;
        let home = &self.world.workspace.members.get(window)?.home;
        (self.connection.detached_fullscreen_view()
            && fact.fullscreen == Some(true)
            && fact.output.as_ref() == Some(&surface.output)
            && home.output == surface.output
            && self.known_workspace(&home.output, &home.workspace.0))
        .then_some(home)
    }

    /// Whether the staged native observation currently shows this
    /// window's detached surface on its output. A detached fullscreen
    /// sibling fences automatic focus only while its surface is the
    /// one displayed; otherwise it is living on another Space and its
    /// retained home workspace is the shown one.
    pub(crate) fn window_detached_surface_displayed(&self, window: &WindowId) -> bool {
        let Some(surface) = self
            .world
            .staged
            .facts
            .get(window)
            .and_then(|fact| fact.detached_surface.as_ref())
        else {
            return false;
        };
        self.world
            .staged
            .observation
            .native
            .iter()
            .any(|row| row.detached_current.as_ref() == Some(surface))
    }

    /// Logical homing for one observed window against the staged facts:
    /// minimized facts keep their retained session homing when known (else
    /// the screen's effective view); an in-flight window observed on its
    /// target screen homes to the target key (arrival); a resident whose
    /// retained output matches the observed screen keeps its homing (never
    /// yanked by a view change); anything else homes to the observed
    /// screen's effective view (external moves adopted, newcomers placed).
    /// Fresh placement routes from the captured staged observation, never
    /// a later report. `None` when the window carries no fact on a known
    /// screen.
    pub(crate) fn logical_homing(&mut self, window: &WindowId) -> Option<DomainKey> {
        if self
            .world
            .staged
            .facts
            .get(window)
            .is_some_and(|fact| fact.detached_surface.is_some())
        {
            let derived = self.derived_for(window);
            if derived.own_excluded || derived.excluded {
                return None;
            }
            return self.retained_detached_home(window).cloned();
        }
        // Open gesture session: the mover homes at its START-validated
        // home until the release commits, exactly like an in-flight
        // transfer homes at its retained target. The native frame follows
        // the pointer mid-gesture while the committed topology must not
        // flap; the release intent derives from the carried start frame
        // plus the raw release fact, never from this shielded homing.
        if let Some(session) = self.world.gesture.retained.as_ref()
            && session.window == *window
        {
            return Some(session.home.clone());
        }
        let staged_fact = self.world.staged.facts.get(window)?.clone();
        let fact = &staged_fact;
        let derived = self.derived_for(window);
        // Known safety exclusions and own-process windows never home:
        // no membership, geometry, focus, or desires.
        if derived.own_excluded || derived.excluded {
            return None;
        }
        // Modal transient root homing (non-host-owned only, contract
        // amendment 2026-12-24): a modal dialog with a resolvable root
        // logically homes at the root's home, whatever its
        // own sticky value, so it moves and follows visibility with the
        // owner. In-flight transfers keep their shielded homing below;
        // a broken chain falls through to ordinary homing (never homed
        // from that root) and takes no controlled hide downstream.
        if !self.connection.host_owned_workspace_domains()
            && !self
                .world
                .settlement
                .retained
                .iter()
                .any(|r| match &r.target.kind {
                    TransferKind::Window(w) => w == window,
                    TransferKind::Migration => r.members.iter().any(|m| m == window),
                    TransferKind::View => false,
                })
            && let crate::world_members::TransientRoot::Root(root) = self.transient_root(window)
            && root != *window
            && let Some(root_home) = self.logical_homing(&root)
        {
            return Some(root_home);
        }
        // Effective logical receipt: native-derived under the capability,
        // else `None` (native-free has no logical receipt vocabulary).
        // Unknown/unmapped holds, never collapses into the view.
        let receipt = self.effective_logical_receipt(fact);
        // Unknown output: retain the actual prior core home, then narrow
        // hold downstream. An unhomed unknown never guesses the current
        // screen.
        let Some(fact_output) = fact.output.as_ref() else {
            return self.core_homing(window);
        };
        // In-flight migration member: the raw screen decides ahead of any
        // echo or session state, so member arrival proves independently of
        // views. Observed at the target screen homes to the target key
        // (arrival); observed at the source screen homes to the source
        // cell (delayed, never yanked by the committed target session or
        // a view change).
        if let Some((source_key, logical_source, target_key)) =
            self.world.settlement.retained.iter().find_map(|r| {
                if matches!(&r.target.kind, TransferKind::Migration)
                    && r.members.iter().any(|m| m == window)
                {
                    Some((
                        DomainKey {
                            output: self.migration_physical_output(r, window).clone(),
                            workspace: WorkspaceId(r.source_workspace.clone()),
                        },
                        &r.source_output,
                        DomainKey {
                            output: r.target.target_output.clone(),
                            workspace: WorkspaceId(r.target.target_workspace.clone()),
                        },
                    ))
                } else {
                    None
                }
            })
        {
            // Truthful member receipts win over the raw screen: an explicit
            // contrary logical receipt must never count as arrival proof.
            // Unknown membership proves arrival only in the native-free
            // default (physical screen semantics); with host-owned domains
            // unknown native membership holds at the source (the adapter
            // supplies native evidence, never a collapsed view).
            if Some(fact_output) == Some(&target_key.output) {
                match receipt.as_deref() {
                    Some(observed) if observed == target_key.workspace.0 => {
                        return Some(target_key);
                    }
                    Some(observed) => {
                        return Some(DomainKey {
                            output: fact_output.clone(),
                            workspace: WorkspaceId(observed.to_owned()),
                        });
                    }
                    None if !self.connection.host_owned_workspace_domains() => {
                        return Some(target_key);
                    }
                    None => {
                        return Some(DomainKey {
                            output: logical_source.clone(),
                            workspace: source_key.workspace,
                        });
                    }
                }
            }
            if Some(fact_output) == Some(&source_key.output) {
                match receipt.as_deref() {
                    Some(observed) if observed == source_key.workspace.0 => {
                        return Some(source_key);
                    }
                    Some(observed) => {
                        return Some(DomainKey {
                            output: fact_output.clone(),
                            workspace: WorkspaceId(observed.to_owned()),
                        });
                    }
                    None => {
                        return Some(source_key);
                    }
                }
            }
        }
        if derived.hidden {
            // Host-owned authoritative outputs resolve minimized
            // membership through native evidence, never the current view:
            // a known receipt homes its mapping even on a noncurrent
            // desktop at launch; unknown evidence keeps retained homing
            // (publish fences the scope, it does not bless writes) or
            // stays unhomed for newcomers.
            if self.native_authoritative() {
                if let Some(observed) = receipt.as_deref()
                    && self.known_workspace(fact_output, observed)
                {
                    return Some(DomainKey {
                        output: fact_output.clone(),
                        workspace: WorkspaceId(observed.to_owned()),
                    });
                }
                if let Some(key) = self.core_homing(window) {
                    if &key.output == fact_output {
                        return Some(key);
                    }
                    if let Some(remapped) = self.rehome_displaced(key)
                        && &remapped.output == fact_output
                    {
                        return Some(remapped);
                    }
                }
                return None;
            }
            if let Some(key) = self.core_homing(window) {
                return Some(key);
            }
            return self.effective_view(fact_output).map(|view| DomainKey {
                output: fact_output.clone(),
                workspace: WorkspaceId(view),
            });
        }
        // In-flight arrival: observed on the target screen. Observed
        // logical membership is settlement-only evidence. Same-output
        // sends stay pending under unchanged observations and settle
        // only on observed membership; cross-output arrivals keep the
        // mechanical screen proof when membership is unknown (None), and
        // require the exact target id when the adapter reports one.
        // With host-owned domains unknown native membership never proves
        // arrival (it holds at the source until native evidence arrives).
        if let Some(found) =
            self.world
                .settlement
                .retained
                .iter()
                .find_map(|r| match &r.target.kind {
                    TransferKind::Window(w) if w == window => Some(r.clone()),
                    _ => None,
                })
        {
            let target = found.target.clone();
            if Some(fact_output) == Some(&target.target_output) {
                let same_output = found.source_output == target.target_output;
                match receipt.as_deref() {
                    Some(observed) if observed == target.target_workspace => {
                        return Some(DomainKey {
                            output: target.target_output,
                            workspace: WorkspaceId(target.target_workspace),
                        });
                    }
                    Some(observed) => {
                        // Floating logical crossing preserves the physical
                        // frame: home the receipt on its owning screen
                        // instead of the physical one.
                        if derived.floating
                            && let Some(owning) = self.owning_output(observed)
                        {
                            return Some(DomainKey {
                                output: owning,
                                workspace: WorkspaceId(observed.to_owned()),
                            });
                        }
                        return Some(DomainKey {
                            output: fact_output.clone(),
                            workspace: WorkspaceId(observed.to_owned()),
                        });
                    }
                    None if !same_output && !self.connection.host_owned_workspace_domains() => {
                        return Some(DomainKey {
                            output: target.target_output,
                            workspace: WorkspaceId(target.target_workspace),
                        });
                    }
                    None if !same_output => {
                        return Some(DomainKey {
                            output: found.source_output.clone(),
                            workspace: WorkspaceId(found.source_workspace.clone()),
                        });
                    }
                    None => {}
                }
            }
        }
        // Resident keeps homing while observed on its retained screen;
        // displaced survivors keep their logical id on the survivor. A
        // truthful ordinary receipt naming a known workspace on the
        // observed screen wins over desire (unknown membership never
        // proves anything; unknown ids never authorize). A floating
        // receipt naming a workspace owned by another screen homes
        // there: the physical frame stays put on a logical crossing.
        // With the capability on, `receipt` is native-derived: `None`
        // holds below instead of collapsing into the current view.
        if let Some(observed) = receipt.as_deref()
            && self.known_workspace(fact_output, observed)
        {
            return Some(DomainKey {
                output: fact_output.clone(),
                workspace: WorkspaceId(observed.to_owned()),
            });
        }
        if derived.floating
            && let Some(observed) = receipt.as_deref()
            && let Some(owning) = self.owning_output(observed)
        {
            return Some(DomainKey {
                output: owning,
                workspace: WorkspaceId(observed.to_owned()),
            });
        }
        // Fresh-placement routing for a truly new lifetime: no retained
        // homing anywhere (members map plus every Engine session; sticky
        // lifetimes never join the map) and no trusted receipt above. The
        // bootstrap gate (`fresh_placement_armed_for`) keeps startup, restart,
        // rebind, first observations, and post-gap inventory native.
        // Restored intent lanes (floating, sticky, automatic-fixed,
        // explicit tile wins) and unreadable facts keep native affinity:
        // only a readable tiled candidate routes by policy. With
        // host-owned evidence authoritative for the output, unknown native
        // membership never routes by policy and never collapses into the
        // current view: newcomers stay unhomed until native evidence
        // arrives, retained members keep their homing (the publish fence
        // withholds write authority there; keeping the homing is not a
        // proof of arrival). Outputs with no native evidence at all keep
        // the native-free path.
        if receipt.is_none() && self.native_authoritative() {
            if let Some(key) = self.core_homing(window) {
                if &key.output == fact_output {
                    return Some(key);
                }
                if let Some(remapped) = self.rehome_displaced(key)
                    && &remapped.output == fact_output
                {
                    return Some(remapped);
                }
            }
            return None;
        }
        // Held classification holds narrowly: retained homes persist, but
        // a new unknown lifetime never guesses the current view (so it
        // cannot hold a healthy sibling on the same output).
        if derived.hold {
            if let Some(key) = self.core_homing(window) {
                if &key.output == fact_output {
                    return Some(key);
                }
                if let Some(remapped) = self.rehome_displaced(key)
                    && &remapped.output == fact_output
                {
                    return Some(remapped);
                }
            }
            return None;
        }
        // Prepared stored-home restore: a newcomer's resolved stored
        // domain (rows already created before publication) wins over
        // fresh-placement routing and the view fallback, mirroring
        // member reconcile's newcomer priority. Known receipts and
        // retained homes already returned above.
        if self.core_homing(window).is_none()
            && let Some(key) = self.world.intent.prepared_homes.get(window).cloned()
        {
            return Some(key);
        }
        if self.core_homing(window).is_none()
            && !self.engine_knows_window(window)
            && self.fresh_placement_armed_for(&crate::world_engine::RawRouting::from_staged(
                &self.world.staged,
            ))
            && !derived.floating
            && !derived.sticky
            && !derived.fixed_auto
            && !derived.fixed_suppress
            && (self.connection.host_owned_workspace_domains()
                || (fact.fullscreen != Some(true)
                    && !self.scratch.fresh_command_windows.contains(window)))
            && fact.rect.is_some()
            && let Some(key) = self.resolve_fresh_key_staged()
        {
            if key.output != *fact_output
                && !self.connection.host_owned_workspace_domains()
                && let Some(view) = self.effective_view(fact_output)
            {
                self.scratch.fresh_crossings.insert(
                    window.clone(),
                    DomainKey {
                        output: fact_output.clone(),
                        workspace: WorkspaceId(view),
                    },
                );
            }
            return Some(key);
        }
        if let Some(key) = self.core_homing(window) {
            if &key.output == fact_output {
                return Some(key);
            }
            if let Some(remapped) = self.rehome_displaced(key.clone())
                && &remapped.output == fact_output
            {
                return Some(remapped);
            }
            // Shared replacement display: the retained home output is
            // lost (absent from this report's screens and held
            // screens) while the window now reports on a live display
            // carrying the adopted shared ring. The logical workspace
            // is global in Shared mode, so membership follows the
            // window onto the replacement display.
            if self.connection.workspace_mode_setting()
                == crate::workspace_scope::WorkspaceMode::Shared
                && !self
                    .world
                    .staged
                    .screens
                    .iter()
                    .any(|screen| screen.output == key.output)
                && !self
                    .world
                    .staged
                    .held_screens
                    .iter()
                    .any(|screen| screen.output == key.output)
                && self.known_workspace(fact_output, &key.workspace.0)
            {
                return Some(DomainKey {
                    output: fact_output.clone(),
                    workspace: key.workspace.clone(),
                });
            }
        }
        self.effective_view(fact_output).map(|view| DomainKey {
            output: fact_output.clone(),
            workspace: WorkspaceId(view),
        })
    }

    /// Whether any retained Engine session knows this lifetime: tiled
    /// membership, deferred exceptions (sticky/float/fullscreen), or
    /// minimized slots. The members map alone cannot answer this: sticky
    /// lifetimes never join it, so map absence alone would mistake them
    /// for newcomers.
    pub(crate) fn engine_knows_window(&self, window: &WindowId) -> bool {
        self.world.layout.knows_window_any(window)
    }

    /// Active output sampled against the staged topology, or the cursor fallback.
    pub(crate) fn active_output_for(
        &self,
        ctx: &crate::world_engine::RawRouting<'_>,
    ) -> Option<OutputId> {
        self.world
            .focus
            .active_output
            .clone()
            .or_else(|| self.fresh_cursor_output(ctx))
    }

    /// Cursor output for one report: the reported cursor position looked
    /// up over the report's FULL screen rectangles. `None` when the
    /// adapter could not read the cursor or the point falls outside every
    /// known screen.
    pub(crate) fn fresh_cursor_output(
        &self,
        ctx: &crate::world_engine::RawRouting<'_>,
    ) -> Option<OutputId> {
        let _ = self;
        crate::cursor_targeting::cursor_output(
            ctx.screens
                .iter()
                .filter_map(|screen| screen.full_rect.as_ref().map(|rect| (&screen.output, rect))),
            ctx.cursor?,
        )
        .cloned()
    }

    /// Focused output for one report: the retained homing of the
    /// adapter-observed focused lifetime; when the focused window has no
    /// retained homing yet (a brand-new focused lifetime), its reported
    /// fact output on a known screen (native truth, never a guess).
    /// `None` when no focus is observed or the focused window is unknown
    /// on every known screen.
    pub(crate) fn focused_output(
        &self,
        ctx: &crate::world_engine::RawRouting<'_>,
    ) -> Option<OutputId> {
        if ctx.focused_global.is_empty() {
            return None;
        }
        if let Some(key) = self.core_homing(&WindowId(ctx.focused_global.to_owned())) {
            return Some(key.output);
        }
        // Staged admitted facts only: exclusions never provide focus proof.
        let window = WindowId(ctx.focused_global.to_owned());
        let fact = self.world.staged.facts.get(&window)?;
        let derived = self.derived_for(&window);
        if derived.own_excluded || derived.excluded {
            return None;
        }
        let fact_output = fact.output.as_ref()?;
        if ctx
            .screens
            .iter()
            .any(|screen| &screen.output == fact_output)
        {
            return Some(fact_output.clone());
        }
        None
    }

    /// Report outputs designated-primary-first for the safe fallback
    /// chain: the host designation when it names a live valid screen,
    /// then valid screens in stable report order, then held outputs in
    /// report order (never winning over a usable screen, kept only so
    /// the chain stays total). Never the active screen.
    pub(crate) fn primary_first_outputs(
        &self,
        ctx: &crate::world_engine::RawRouting<'_>,
    ) -> Vec<OutputId> {
        let _ = self;
        let mut ordered = Vec::new();
        if let Some(designated) = ctx.primary_output
            && ctx
                .screens
                .iter()
                .any(|screen| screen.output == *designated)
            && !ordered.contains(designated)
        {
            ordered.push((*designated).clone());
        }
        for screen in ctx.screens {
            if !ordered.contains(&screen.output) {
                ordered.push(screen.output.clone());
            }
        }
        for held in ctx.held_screens {
            if !ordered.contains(&held.output) {
                ordered.push(held.output.clone());
            }
        }
        ordered
    }

    pub(crate) fn fresh_physical_home(&self, window: &WindowId) -> Option<DomainKey> {
        let output = self.world.staged.facts.get(window)?.output.as_ref()?;
        Some(DomainKey {
            output: output.clone(),
            workspace: WorkspaceId(self.effective_view(output)?),
        })
    }

    /// Commit a fresh cross-output placement before sweeping either home.
    pub(crate) fn place_fresh_crossings(&mut self) {
        use crate::world_settlement_state::RetainedTransfer;

        if self.connection.host_owned_workspace_domains() {
            return;
        }

        let stage = &self.world.staged;
        let complete = stage.observation.inventory_complete;
        let armed =
            self.fresh_placement_armed_for(&crate::world_engine::RawRouting::from_staged(stage));
        let mut marks = self.world.workspace.hidden_fresh_homes.clone();
        let mut crossings: Vec<_> = std::mem::take(&mut self.scratch.fresh_crossings)
            .into_iter()
            .filter_map(|(window, source)| {
                let target = self.staged_homing(&window)?;
                (source.output != target.output).then_some((window, source, target))
            })
            .collect();
        let mut reproject = false;
        let mut revealed = Vec::new();
        for (window, fact) in &self.world.staged.facts {
            let marked = marks.contains(window);
            if !marked && fact.host_hidden != Some(true) {
                continue;
            }
            let derived = self.derived_for(window);
            if self.world.staged.closes.contains(window)
                || self.scratch.fresh_command_windows.contains(window)
                || self.world.workspace.displaced_rehomed.contains(window)
                || self
                    .world
                    .gesture
                    .retained
                    .as_ref()
                    .is_some_and(|gesture| gesture.window == *window)
                || derived.excluded
                || derived.own_excluded
                || derived.floating
                || derived.sticky
                || derived.fixed_auto
                || derived.fixed_suppress
                || fact.minimized == Some(true)
                || fact.fullscreen == Some(true)
                || fact.visibility.suppression_owned == Some(true)
                || fact.home_seed.is_some()
                || fact.detached_surface.is_some()
                || self.effective_logical_receipt(fact).is_some()
                || self.world.intent.prepared_homes.contains_key(window)
                || self.world.intent.pending_homes.contains_key(window)
                || self.world.intent.pending_seeds.contains_key(window)
                || matches!(self.transient_root(window), crate::world_members::TransientRoot::Root(root) if root != *window)
                || self
                    .world
                    .settlement
                    .retained
                    .iter()
                    .any(|r| match &r.target.kind {
                        TransferKind::Window(w) => w == window,
                        TransferKind::Migration => r.members.contains(window),
                        TransferKind::View => false,
                    })
            {
                marks.remove(window);
                continue;
            }
            if !armed || derived.hold || fact.rect.is_none() || fact.output.is_none() {
                continue;
            }
            if marked && !derived.hidden && fact.host_hidden == Some(false) {
                marks.remove(window);
                if let Some(source) = self.core_homing(window)
                    && fact.output.as_ref() == Some(&source.output)
                {
                    revealed.push((window.clone(), source));
                }
            } else if !marked
                && fact.host_hidden == Some(true)
                && self.world.staged.homing.contains_key(window)
                && self.core_homing(window).is_none()
                && !self.engine_knows_window(window)
            {
                marks.insert(window.clone());
            }
        }
        let staged = &self.world.staged;
        marks.retain(|window| {
            !staged.closes.contains(window)
                && !staged.excluded.contains(window)
                && self
                    .world
                    .workspace
                    .members
                    .get(window)
                    .is_none_or(|member| {
                        staged
                            .screens
                            .iter()
                            .any(|screen| screen.output == member.home.output)
                            || staged
                                .held_screens
                                .iter()
                                .any(|screen| screen.output == member.home.output)
                    })
                && (!complete || staged.facts.contains_key(window) || self.is_held_window(window))
        });
        self.scratch
            .placed_births
            .extend(crossings.iter().map(|(window, _, _)| window.clone()));
        if !revealed.is_empty()
            && let Some(target) = self.resolve_fresh_key_staged()
        {
            for (window, source) in revealed {
                if source.output != target.output {
                    self.world
                        .staged
                        .homing
                        .insert(window.clone(), target.clone());
                    crossings.push((window, source, target.clone()));
                    reproject = true;
                }
            }
        }
        if reproject {
            self.project_staged_domains();
        }

        self.world.workspace.hidden_fresh_homes = marks;

        for (index, (window, source, target)) in crossings.into_iter().enumerate() {
            self.commit_send_member(&window, &target);
            self.retain_latest_window_transfer(RetainedTransfer::fresh(
                format!("op-fresh-{}-{index}", self.world.staged.revision),
                window,
                source,
                target,
            ));
        }
    }

    /// Fresh-placement policy output paired with its current view; no
    /// resolved ring falls back to native affinity.
    pub(crate) fn resolve_fresh_key_staged(&mut self) -> Option<DomainKey> {
        let ctx = crate::world_engine::RawRouting::from_staged(&self.world.staged);
        let (focused_output, trace) = self.fresh_focused_output(&ctx);
        let primary_first = self.primary_first_outputs(&ctx);
        self.world.focus.fresh_focus.trace = trace;
        let output = crate::cursor_targeting::resolve_fresh_output(
            self.connection.fresh_placement_setting(),
            self.active_output_for(&ctx).as_ref(),
            focused_output.as_ref(),
            &primary_first,
        )?;
        let view = self.effective_view(&output)?;
        Some(DomainKey {
            output,
            workspace: WorkspaceId(view),
        })
    }
}

/// Core-topology-derived directional pair for a cross-output move/focus:
/// the source domain plus the retained FULL-topology target output in the
/// requested direction (strict unique-reciprocal, never carried adapter
/// adjacency), resolved solely to the target output's current view (the
/// one readable, non-held domain there naming it), with the target's
/// validated outer gap. The returned domains carry the
/// core-derived reciprocal pair adjacency (source names target, target
/// names source back), so the Engine's existing reciprocal R4/session
/// contracts validate a core derivation, not host facts. `None` refuses
/// without mutation: no/incomplete/stale topology, no resolvable target,
/// unreadable source, or no readable target.
type DirectionalPair = (
    (OutputDomain, DomainKey),
    (OutputDomain, DomainKey),
    i32,
    Direction,
);

impl WorldTransaction<'_> {
    /// Strict unique-reciprocal target output for one source in one
    /// direction over the retained live FULL topology. `None` fences:
    /// cleared topology, gaps, or ambiguous edges.
    pub(crate) fn core_topology_target(
        &self,
        source: &OutputId,
        direction: Direction,
    ) -> Option<OutputId> {
        let entries = self.live_topology_entries();
        let map = crate::output_selection::unique_reciprocal_adjacency(&entries).ok()?;
        map.get(&(source.clone(), direction)).cloned()
    }

    /// Reciprocal edge existence between two outputs in one direction over
    /// the retained live FULL topology: the forward edge-touch candidate
    /// set contains the target AND the reverse set contains the source.
    /// Reverse uniqueness is NOT required (valid reverse ambiguity still
    /// pairs). `false` on any unreadable topology, unknown ids, or missing
    /// touch either way: callers fence without mutation.
    pub(crate) fn reciprocal_pair_exists(
        &self,
        source: &OutputId,
        target: &OutputId,
        direction: Direction,
    ) -> bool {
        use crate::output_selection::{OutputEntry, candidates_in_direction};
        let entries = self.live_topology_entries();
        let opposite = match direction {
            Direction::Left => Direction::Right,
            Direction::Right => Direction::Left,
            Direction::Up => Direction::Down,
            Direction::Down => Direction::Up,
        };
        let (Some(source_entry), Some(target_entry)) = (
            entries.iter().find(|e| &e.id == source).cloned(),
            entries.iter().find(|e| &e.id == target).cloned(),
        ) else {
            return false;
        };
        let Ok(forward) = candidates_in_direction(&source_entry, direction, &entries) else {
            return false;
        };
        if !forward.iter().any(|c| &c.id == target) {
            return false;
        }
        let back_entry = OutputEntry {
            id: target_entry.id.clone(),
            rect: target_entry.rect,
        };
        let Ok(reverse) = candidates_in_direction(&back_entry, opposite, &entries) else {
            return false;
        };
        reverse.iter().any(|c| &c.id == source)
    }

    /// Reciprocal direction from one output to a named other output, with
    /// the Engine direction token. Forward plus reverse edge-touch must
    /// both hold; reverse uniqueness is not required. `None` fences.
    pub(crate) fn reciprocal_direction_for(
        &self,
        source: &OutputId,
        target: &OutputId,
    ) -> Option<(Direction, &'static str)> {
        const ORDER: [(Direction, &str); 4] = [
            (Direction::Left, "left"),
            (Direction::Right, "right"),
            (Direction::Up, "up"),
            (Direction::Down, "down"),
        ];
        ORDER
            .into_iter()
            .find(|(direction, _)| self.reciprocal_pair_exists(source, target, *direction))
    }

    /// Windowed directional target over retained FULL topology
    /// (2026-10-09: centre projection, then span overlap, then left/top).
    /// `Err` on any unreadable topology (refuse); `Ok(None)` when no
    /// candidate touches or the selected target lacks reverse edge-touch
    /// (caller-side local for moves, refusal for sends). No wrap.
    pub(crate) fn window_topology_target(
        &self,
        source: &OutputId,
        direction: Direction,
        window: &crate::geometry::Rect,
    ) -> Result<Option<OutputId>, crate::output_selection::SelectionError> {
        use crate::output_selection::select_for_window;
        let entries = self.live_topology_entries();
        let Some(source_entry) = entries.iter().find(|e| &e.id == source).cloned() else {
            return Err(crate::output_selection::SelectionError::UnreadableTopology);
        };
        // select_for_window validates every entry (including duplicates
        // and rect mismatches) and ranks centre/span/left-top.
        let selected = select_for_window(direction, &source_entry, window, &entries)?;
        let Some(candidate) = selected else {
            return Ok(None);
        };
        if !self.reciprocal_pair_exists(source, &candidate.id, direction) {
            return Ok(None);
        }
        Ok(Some(candidate.id))
    }

    /// Migration directional target over retained FULL topology
    /// (2026-10-09: largest shared edge, then left/top; never window
    /// position). `Err` on unreadable topology; `Ok(None)` on no
    /// candidate or missing reverse touch. No wrap.
    pub(crate) fn migration_topology_target(
        &self,
        source: &OutputId,
        direction: Direction,
    ) -> Result<Option<OutputId>, crate::output_selection::SelectionError> {
        use crate::output_selection::select_for_migration;
        let entries = self.live_topology_entries();
        let Some(source_entry) = entries.iter().find(|e| &e.id == source).cloned() else {
            return Err(crate::output_selection::SelectionError::UnreadableTopology);
        };
        let selected = select_for_migration(direction, &source_entry, &entries)?;
        let Some(candidate) = selected else {
            return Ok(None);
        };
        if !self.reciprocal_pair_exists(source, &candidate.id, direction) {
            return Ok(None);
        }
        Ok(Some(candidate.id))
    }

    pub(crate) fn directional_pair_for(
        &self,
        source_key: &DomainKey,
        direction: Direction,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Option<DirectionalPair> {
        let source = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.readable && d.key == *source_key)?;
        if held_scopes.contains(source_key) {
            return None;
        }
        let target_output = self.core_topology_target(&source_key.output, direction)?;
        self.directional_pair_for_target(source_key, source, direction, &target_output, held_scopes)
    }

    /// Validated reciprocal pair for an explicitly pinned target output
    /// (dispatch-selected via the windowed/migration selectors, or a named
    /// migration endpoint). Verifies the pinned pair still touches
    /// reciprocally in fresh topology without re-ranking any relocated
    /// mover: forward and reverse edge-touch must both hold, reverse
    /// uniqueness is not required. `None` refuses without mutation.
    pub(crate) fn directional_pair_for_target(
        &self,
        source_key: &DomainKey,
        source: &crate::world_engine::StagedDomain,
        direction: Direction,
        target_output: &OutputId,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Option<DirectionalPair> {
        if !self.reciprocal_pair_exists(&source_key.output, target_output, direction) {
            return None;
        }
        // Destination is the target output's currently shown workspace
        // only (REQ-MOV-08 / REQ-OUT-01 / REQ-OUT-03): an unknown shown
        // view, or a shown domain that is unreadable or held, refuses
        // instead of landing on a hidden workspace. Screen-wide
        // unreadability already empties the candidate set, so this only
        // bites per-domain unreadable/held shown workspaces.
        let current = self.effective_view(target_output)?;
        let target = self.world.staged.domains.iter().find(|d| {
            d.readable
                && d.key.output == *target_output
                && d.key.workspace.0 == current
                && !held_scopes.contains(&d.key)
        })?;
        let opposite = match direction {
            Direction::Left => Direction::Right,
            Direction::Right => Direction::Left,
            Direction::Up => Direction::Down,
            Direction::Down => Direction::Up,
        };
        let source_domain = OutputDomain {
            id: source_key.output.clone(),
            workspace: source_key.workspace.clone(),
            bounds: source.bounds,
            gap: source.gap,
            adjacent: BTreeMap::from([(direction, target_output.clone())]),
        };
        let target_domain = OutputDomain {
            id: target_output.clone(),
            workspace: target.key.workspace.clone(),
            bounds: target.bounds,
            gap: target.gap,
            adjacent: BTreeMap::from([(opposite, source_key.output.clone())]),
        };
        Some((
            (source_domain, source_key.clone()),
            (target_domain, target.key.clone()),
            target.outer_gap,
            direction,
        ))
    }

    /// Windowed directional pair for exhausted moves and directional
    /// sends: selects via [`WorldEngine::window_topology_target`] (centre,
    /// span, left/top) then builds the validated reciprocal pair for the
    /// pinned target without re-ranking. `Err` on unreadable topology
    /// (refuse); `Ok(None)` on no candidate, missing reverse touch, or no
    /// readable target domain.
    pub(crate) fn directional_pair_for_window(
        &self,
        source_key: &DomainKey,
        direction: Direction,
        window: &crate::geometry::Rect,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Result<Option<DirectionalPair>, crate::output_selection::SelectionError> {
        let Some(source) = self
            .world
            .staged
            .domains
            .iter()
            .find(|d| d.readable && d.key == *source_key)
        else {
            return Ok(None);
        };
        if held_scopes.contains(source_key) {
            return Ok(None);
        }
        let selected = self.window_topology_target(&source_key.output, direction, window)?;
        let Some(target_output) = selected else {
            return Ok(None);
        };
        Ok(self.directional_pair_for_target(
            source_key,
            source,
            direction,
            &target_output,
            held_scopes,
        ))
    }
}
