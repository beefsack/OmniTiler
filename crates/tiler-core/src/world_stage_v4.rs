//! Read-only v4 staging census for tests.
//!
//! This public module is gated to `#[cfg(any(test, feature = "test-support"))]`
//! because its only consumer is test infrastructure. Production staging
//! intake lives in the always-compiled private `crate::world_stage_capture`
//! module; nothing here runs in production.

use crate::world_classification::{
    StageClassificationContext, StageClassificationInput, StateAttemptSource, classify_stage,
};
use crate::world_engine::WorldEngine;
use crate::world_report::{PresentationRowV4, RendererInput, RowDiagnostic, WorldReportV4};
use crate::world_report_v4_checks::graded_effective_v4_for_connection;

/// Read-only staged census for protocol tests: counts and verbatim rows
/// staged from a [`WorldReportV4`] without mutating the engine.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedV4Census {
    pub screens: usize,
    pub held_screens: usize,
    pub facts: usize,
    pub excluded: usize,
    pub held_windows: usize,
    pub closes: usize,
    pub held_native: usize,
    pub held_attempts: usize,
    pub presentation_held: bool,
    pub renderer_input: Option<RendererInput>,
    pub diagnostics: Vec<RowDiagnostic>,
}

impl WorldEngine {
    /// Stage `report` on the shared read-only classifier and read back the
    /// census: `self` is not mutated and `self.world` is not cloned.
    /// Protocol tests use this to check conservation over every accepted v4
    /// report fixture and scenario report without running the engine.
    #[doc(hidden)]
    pub fn stage_report_v4_census(&self, report: &WorldReportV4) -> StagedV4Census {
        let graded = graded_effective_v4_for_connection(&self.connection, report);
        let effective = graded.as_ref().unwrap_or(report);
        let ctx = StageClassificationContext::new(&self.connection, &self.world);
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
        let derived = classify_stage(&ctx, input);
        StagedV4Census {
            screens: effective.screens.len(),
            held_screens: effective.held_screens.len(),
            facts: derived.facts.len(),
            excluded: derived.excluded.len(),
            held_windows: effective.held_windows.len(),
            closes: derived.closes.len(),
            held_native: effective.held_native.len(),
            held_attempts: effective.held_attempts.len(),
            presentation_held: matches!(effective.presentation, PresentationRowV4::Held(_)),
            renderer_input: effective.renderer_input.clone(),
            diagnostics: derived.diagnostics,
        }
    }
}
