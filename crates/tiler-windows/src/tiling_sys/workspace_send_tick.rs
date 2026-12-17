#![forbid(unsafe_code)]
//! World-routed relative and output workspace sends.
//!
//! The core owns send planning outright (rings, directional topology,
//! transfer, follow/stay): relative intents route `SendRelative` and
//! explicit output intents route `SendDirectional` through the single world
//! owner. No local rings, no Engine plan, no commit-last transfer here.

use super::*;
use tiler_core::world_report::WorldCommand;

/// Drain one bounded batch of relative workspace-send intents through the
// Eleven inputs are the disjoint production tick products; bundling would
// hide the borrow split the runtime relies on.
#[allow(clippy::too_many_arguments)]
pub(super) fn workspace_output_send_one(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
    observed: &mut [ObservedWindow],
    retained: &[RetainedRow],
    intent: &QueuedWorkspaceOutputIntent,
    origin: &crate::snapkey::SnapOrigin,
    tick: u64,
) -> &'static str {
    let log_path = state.log_path.clone();
    let log_refuse = |outcome: &'static str| {
        log_json_at(
            &log_path,
            serde_json::json!({
                "event": "workspace-output",
                "tick": tick,
                "direction": direction_name(intent.direction),
                "follow": intent.follow,
                "edge": intent.edge.as_str(),
                "disposition": "consumed",
                "outcome": outcome,
                "origin": origin.token,
            }),
        );
    };
    let mover_key = state
        .member_tokens
        .iter()
        .find(|(_, t)| t.as_str() == origin.token)
        .map(|(k, _)| k.clone());
    let Some(mover_key) = mover_key else {
        log_refuse("unmanaged");
        return "unmanaged";
    };
    if !crate::native_guards::member_matches(&mover_key, origin.hwnd, origin.pid, &origin.creation)
    {
        log_refuse("foreground-changed");
        return "foreground-changed";
    }
    if origin.token.is_empty() {
        log_refuse("unmanaged");
        return "unmanaged";
    }
    let foreground = crate::ffi::foreground_window();
    let reply = super::world_tick::run_world_command(
        state,
        me,
        store,
        dir,
        observed,
        retained,
        areas,
        foreground,
        fulls,
        WorldCommand::SendDirectional {
            window: tiler_core::directional::WindowSubject::Window(
                tiler_core::directional::WindowId(origin.token.clone()),
            ),
            direction: intent.direction,
            follow: intent.follow,
        },
        super::observation::sample_cursor(),
    );
    match reply {
        Some(_) => {
            log_refuse("send-applied");
            "send-applied"
        }
        None => {
            log_refuse("send-unverified");
            "send-unverified"
        }
    }
}
