#![forbid(unsafe_code)]
//! World-routed whole-workspace migration intents.
//!
//! The core owns migration planning outright (rings, refill, retained
//! transfer, both views): each intent resolves the adjacent output through
//! the shared largest-shared-edge FULL-rectangle selector, then routes
//! [`WorldCommand::MigrateDirectional`](tiler_core::world_report::WorldCommand::MigrateDirectional)
//! through the single world owner. No Engine clone, no candidate, no
//! commit-last native transfer in this module.

use super::*;
use tiler_core::world_report::{CommandResult, WorldCommand};

/// Migrate the ACTIVE workspace one step in `direction` through the
/// core-resolved action output only (follow-only).
// Eleven inputs are the disjoint production tick products; bundling would
// hide the borrow split the runtime relies on.
#[allow(clippy::too_many_arguments)]
pub(super) fn workspace_migrate_one(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
    _observed: &mut [ObservedWindow],
    _retained: &[RetainedRow],
    intent: &QueuedWorkspaceMigrateIntent,
    cursor: Option<(i32, i32)>,
    tick: u64,
) -> &'static str {
    let log_path = state.log_path.clone();
    let log_refuse = |outcome: &'static str| {
        log_json_at(
            &log_path,
            serde_json::json!({
                "event": "workspace-migrate",
                "tick": tick,
                "direction": direction_name(intent.direction),
                "edge": intent.edge.as_str(),
                "disposition": "consumed",
                "outcome": outcome,
            }),
        );
    };
    if let Some(outcome) = scope_sends::migration_scope_refusal(state) {
        log_refuse(outcome);
        return outcome;
    }
    let command = WorldCommand::MigrateDirectional {
        direction: intent.direction,
    };
    let reply = super::world_tick::observe_and_command_at(
        state, me, store, dir, fulls, areas, command, cursor,
    );
    // A reply alone is not proof: a core-refused migration still
    // incorporates an observation and returns a reply. Applied requires
    // the correlated migration result, never reply presence.
    let outcome: &'static str = if reply
        .as_ref()
        .and_then(|outcome| outcome.result.as_ref())
        .is_some_and(|result| matches!(result, CommandResult::Migration { .. }))
    {
        "migrate-applied"
    } else {
        "migrate-unverified"
    };
    log_refuse(outcome);
    outcome
}
