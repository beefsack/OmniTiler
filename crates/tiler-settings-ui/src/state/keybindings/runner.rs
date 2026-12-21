//! Effect runner for the keybindings reducer: the only place backend
//! shortcut calls happen. Each function is a small synchronous
//! sequence over a [`ShortcutHostBackend`], classified into the plain
//! outcome data the pure reducer consumes.
//!
//! Planning rechecks the persisted baseline immediately before
//! planning: if the current settings moved since the stage adopted
//! them, planning is refused (`BaselineChanged`) instead of risking a
//! revert of a concurrent change when the plan eventually executes.
//! Execution refuses stale snapshots inside the backend before any
//! write; a successful execute rereads the current settings so the
//! reducer adopts what actually persisted, never the staged intent.

use tiler_settings::host_backend::{
    ApplyOutcome, ApplyPlan, RestorePlan, SettingsBackendError, ShortcutBackendError,
    ShortcutHostBackend,
};
use tiler_settings::schema_v2::ShortcutSettings;

use super::{ExecuteOutcome, LoadOutcome, PlanApplyOutcome, PlanRestoreOutcome};

/// Read the current persisted shortcut settings and capabilities.
pub(crate) fn run_load(backend: &dyn ShortcutHostBackend) -> LoadOutcome {
    match backend.load_current() {
        Ok(settings) => LoadOutcome::Ready {
            settings,
            capabilities: backend.capabilities(),
        },
        Err(error) => LoadOutcome::Failed(error.to_string()),
    }
}

/// Recheck the baseline, plan the staged settings read-only, then
/// recheck the baseline again: a concurrent change landing while
/// planning must not publish a plan computed against the old
/// baseline. The backend plan token remains the final authority at
/// execution time.
pub(crate) fn run_plan_apply(
    backend: &dyn ShortcutHostBackend,
    baseline: &ShortcutSettings,
    settings: &ShortcutSettings,
) -> PlanApplyOutcome {
    match recheck_baseline(backend, baseline) {
        Ok(None) => {}
        Ok(Some(changed)) => return changed,
        Err(message) => return PlanApplyOutcome::Failed(message),
    }
    let plan = match backend.plan_apply(settings) {
        Ok(plan) => plan,
        Err(error) => return PlanApplyOutcome::Failed(error.to_string()),
    };
    match recheck_baseline(backend, baseline) {
        Ok(None) => PlanApplyOutcome::Ready(plan),
        Ok(Some(changed)) => changed,
        Err(message) => PlanApplyOutcome::Failed(message),
    }
}

/// `Ok(None)` while the persisted settings still equal the baseline;
/// `Ok(Some(..))` carries the `BaselineChanged` outcome to return.
fn recheck_baseline(
    backend: &dyn ShortcutHostBackend,
    baseline: &ShortcutSettings,
) -> Result<Option<PlanApplyOutcome>, String> {
    let current = backend.load_current().map_err(|error| error.to_string())?;
    if current == *baseline {
        return Ok(None);
    }
    Ok(Some(PlanApplyOutcome::BaselineChanged {
        settings: current,
        capabilities: backend.capabilities(),
    }))
}

/// Execute a confirmed apply plan exactly as previewed, then reread.
pub(crate) fn run_execute_apply(
    backend: &dyn ShortcutHostBackend,
    plan: &ApplyPlan,
) -> ExecuteOutcome {
    match backend.execute_apply(plan) {
        Ok(outcome) => applied(backend, outcome),
        Err(ShortcutBackendError::StaleSnapshot) => ExecuteOutcome::Stale,
        Err(ShortcutBackendError::Backend(error)) => execute_failed(error),
    }
}

/// Plan a restore from durable preimages, read-only.
pub(crate) fn run_plan_restore(backend: &dyn ShortcutHostBackend) -> PlanRestoreOutcome {
    match backend.plan_restore() {
        Ok(plan) => PlanRestoreOutcome::Ready(plan),
        Err(error) => PlanRestoreOutcome::Failed(error.to_string()),
    }
}

/// Execute a confirmed restore plan exactly as previewed, then reread.
pub(crate) fn run_execute_restore(
    backend: &dyn ShortcutHostBackend,
    plan: &RestorePlan,
) -> ExecuteOutcome {
    match backend.execute_restore(plan) {
        Ok(outcome) => applied(backend, outcome),
        Err(ShortcutBackendError::StaleSnapshot) => ExecuteOutcome::Stale,
        Err(ShortcutBackendError::Backend(error)) => execute_failed(error),
    }
}

/// A non-stale backend failure mid-execute: the backend may have
/// written part of the change before failing, so say so honestly
/// instead of implying nothing happened. (A stale snapshot is
/// refused before any write and stays a clean retry-preview.)
fn execute_failed(error: SettingsBackendError) -> ExecuteOutcome {
    ExecuteOutcome::Failed(format!(
        "This change could not be completed ({error}). Part of it may \
         already be applied, so preview again before retrying."
    ))
}

/// A successful execute is not trusted on its own: reread the current
/// settings and hand those to the reducer for adoption.
fn applied(backend: &dyn ShortcutHostBackend, outcome: ApplyOutcome) -> ExecuteOutcome {
    match backend.load_current() {
        Ok(settings) => ExecuteOutcome::Applied {
            settings,
            capabilities: backend.capabilities(),
            summary: outcome.summary,
        },
        Err(error) => ExecuteOutcome::Failed(format!(
            "The change was applied, but the current shortcuts could not \
             be reread ({error}); reload before making more changes."
        )),
    }
}
