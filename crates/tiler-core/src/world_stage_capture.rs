//! Production v4 staging intake.
//!
//! `WorldTransaction::stage_captured_v4` fills the existing `StagedReport`
//! from capability-graded effective rows and an already-captured
//! observation. The per-window classification loop, held-window scope
//! resolution, and unsupported state-attempt scope are the shared helpers
//! in `crate::world_observe` and `crate::world_state`, so the staging
//! helpers and v4 intake cannot drift.
//!
//! This module is always compiled: accepted-run assembly calls
//! `stage_captured_v4` in production. The read-only census surface lives
//! in the gated public `crate::world_stage_v4` module.

use crate::directional::WindowId;
use crate::world_classification::{
    StageClassificationContext, StageClassificationInput, StateAttemptSource, classify_stage,
};
#[cfg(test)]
use crate::world_engine::WorldEngine;
use crate::world_engine::{StagedObservation, StagedReport};
use crate::world_report::{StateProperty, WorldReportV4};
#[cfg(test)]
use crate::world_report_v4_checks::graded_effective_v4_for_connection;
use crate::world_state::state_fact_value;
use crate::world_transaction::WorldTransaction;

impl WorldTransaction<'_> {
    /// Stage a v4 report into [`StagedReport`]: the raw observation capture
    /// from the original typed rows, capability-graded windows and explicit
    /// closes via the shared helpers, the gesture barrier, held native rows,
    /// held attempt rows, the verbatim presentation row, and the verbatim
    /// renderer input. Echoes stay empty (v4 carries no views). The capture
    /// precedes grading so the observation retains the true original facts
    /// while classification consumes the effective rows. Initial intake must
    /// ingest intent from the raw capture before classification; this method
    /// never ingests.
    /// Diagnostics follow report lane order:
    /// held screens, resolved held windows (including newly graded capability
    /// conflicts), held native rows, held attempt rows carrying `Some`
    /// diagnostic (rows with `None` emit nothing and never get a fabricated
    /// scope), then unsupported state-attempt `ConflictingFact` diagnostics
    /// in input order (raw attempts stay intact, never a held row), then the
    /// held presentation's diagnostic when it carries `Some`.
    #[cfg(test)]
    pub(crate) fn stage_facts_v4(&mut self, report: &WorldReportV4) {
        // Classification-only restage from the original typed rows:
        // invalid and capability grading may move rows into held rows
        // while the observation keeps the original facts. Like the legacy
        // restage, this never ingests intent.
        let graded = graded_effective_v4_for_connection(self.connection, report);
        let effective = graded.as_ref().unwrap_or(report);
        let observation = WorldEngine::capture_effective_observation_v4(report, effective);
        self.stage_captured_v4(effective, observation);
    }

    /// Stage v4 classification from an already-captured observation and the
    /// capability-graded effective rows. Held native currency and view
    /// attempts were already excluded from the capture's authority lanes;
    /// raw window facts remain available for truthful observation. Takes no
    /// ledger action; callers own exactly-once ingestion.
    pub(crate) fn stage_captured_v4(
        &mut self,
        effective: &WorldReportV4,
        mut observation: StagedObservation,
    ) {
        let derived = {
            let ctx = StageClassificationContext::new(self.connection, self.world);
            let input = StageClassificationInput {
                windows: &effective.windows,
                closed: &effective.closed,
                screens: &effective.screens,
                primary_output: effective.primary_output.as_ref(),
                held_screens: &effective.held_screens,
                held_windows: &effective.held_windows,
                held_native: &effective.held_native,
                held_attempts: &effective.held_attempts,
                presentation: Some(&effective.presentation),
                state_attempts: StateAttemptSource::Report(&effective.state_attempts),
            };
            classify_stage(&ctx, input)
        };
        let mut held_windows = effective.held_windows.clone();
        for (held, diag) in held_windows.iter_mut().zip(derived.held_window_diagnostics) {
            held.diagnostic = diag;
        }
        observation.normalize_visibility_attempts(
            &effective.visibility_attempts,
            &derived.facts,
            &held_windows,
        );
        let mut staged = StagedReport {
            observation: std::sync::Arc::new(observation),
            screens: effective.screens.clone(),
            held_screens: effective.held_screens.clone(),
            held_windows,
            diagnostics: derived.diagnostics,
            gesture_barrier: effective.gesture_barrier,
            held_native: effective.held_native.clone(),
            held_attempts: effective.held_attempts.clone(),
            presentation_v4: Some(effective.presentation.clone()),
            renderer_input: effective.renderer_input.clone(),
            effective_windows: std::sync::Arc::new(effective.windows.clone()),
            excluded: derived.excluded,
            fact_output: derived.fact_output,
            facts: derived.facts,
            derived: derived.derived,
            has_rule_floats: derived.has_rule_floats,
            closes: derived.closes,
            ..StagedReport::default()
        };
        self.stage_recovery_edges(&mut staged);
        // On the edge capture the new primary role is not yet proven
        // stable. Hold automatic workspace writes on that capture only;
        // compare the re-derived roles again on the next accepted capture.
        // A real None->Some authority recovery after an accepted capture is
        // such an edge; the very first accepted capture is bootstrap and
        // must not delay its ordinary convergence.
        let prior_capture = self.world.staged.presentation_v4.is_some();
        // OR-preserve a caller-preset edge (a verified primary change
        // across a retained resume, whose prior staged capture suspend
        // retired): staging must not clear the one-capture hold.
        self.scratch.primary_only_role_changed |= self.connection.primary_only_native_selector()
            && prior_capture
            && match (
                Self::primary_only_authority_in(&self.world.staged),
                Self::primary_only_authority_in(&staged),
            ) {
                (Some(previous), Some(next)) => previous != next,
                (None, Some(_)) => true,
                _ => false,
            };
        self.settle_adopted_sticky_origin(&mut staged);
        self.world.staged = staged;
    }

    /// Compare only incorporated captures. A rejected candidate drops its
    /// epoch with the rest of the staged world.
    fn stage_recovery_edges(&mut self, staged: &mut StagedReport) {
        let prior = &self.world.staged;
        if prior.presentation_v4.is_none()
            || staged.observation.observation_seq <= prior.observation.observation_seq
        {
            return;
        }
        let contains_output = |output| {
            prior.screens.iter().any(|screen| &screen.output == output)
                || prior
                    .held_screens
                    .iter()
                    .any(|screen| &screen.output == output)
        };
        let topology = staged.screens.len() + staged.held_screens.len()
            != prior.screens.len() + prior.held_screens.len()
            || staged
                .screens
                .iter()
                .any(|screen| !contains_output(&screen.output))
            || staged
                .held_screens
                .iter()
                .any(|screen| !contains_output(&screen.output))
            || staged
                .screens
                .iter()
                .filter(|screen| screen.complete)
                .any(|screen| {
                    prior.screens.iter().any(|old| {
                        old.complete
                            && old.output == screen.output
                            && (old.work_area != screen.work_area || old.scale != screen.scale)
                    })
                });
        staged.roster_recovery_edge = topology
            || (!prior.observation.inventory_complete && staged.observation.inventory_complete);
        let screen_recovered = || {
            staged
                .screens
                .iter()
                .filter(|screen| screen.complete)
                .any(|screen| {
                    prior
                        .screens
                        .iter()
                        .any(|old| old.output == screen.output && !old.complete)
                        || prior
                            .held_screens
                            .iter()
                            .any(|old| old.output == screen.output)
                })
        };
        let readable =
            |capture: &StagedReport, window: &WindowId, property: Option<StateProperty>| {
                !capture.excluded.contains(window)
                    && !capture.closes.contains(window)
                    && capture.derived.get(window).is_some_and(|row| !row.hold)
                    && capture.facts.get(window).is_some_and(|fact| {
                        fact.output.is_some()
                            && fact.rect.is_some()
                            && fact.minimized.is_some()
                            && property
                                .is_none_or(|property| state_fact_value(fact, property).is_some())
                    })
            };
        let lifetime_recovered = |window, property| {
            readable(staged, window, property)
                && !readable(prior, window, property)
                && (prior.facts.contains_key(window)
                    || prior.held_windows.iter().any(|held| &held.window == window))
        };
        let settlement = &mut self.world.settlement;
        if (staged.roster_recovery_edge
            || screen_recovered()
            || settlement
                .retained_states
                .keys()
                .any(|(window, property)| lifetime_recovered(window, Some(*property)))
            || prior
                .facts
                .keys()
                .any(|window| readable(staged, window, None) && !readable(prior, window, None))
            || prior
                .held_windows
                .iter()
                .any(|held| readable(staged, &held.window, None)))
            && let Some(next) = settlement.recovery_epoch.checked_add(1)
        {
            settlement.recovery_epoch = next;
            staged.recovery_epoch_advanced = true;
        }
    }
}
