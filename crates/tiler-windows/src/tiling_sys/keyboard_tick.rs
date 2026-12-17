#![forbid(unsafe_code)]
//! Legacy keyboard route: the snap-drop diagnostic plus the press-order
//! FIFO dispatcher in singleton mode (every entry its own cut, shared
//! observation per entry). The production loop calls the FIFO directly;
//! this wrapper remains for the intake stale-batch route and direct
//! callers, with identical per-entry settles.
use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn keyboard_tick(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
    events: Vec<QueuedSnapEvent>,
    blocked: Option<&'static str>,
) {
    let log_path = state.log_path.clone();
    let dropped = owner_snap_dropped(
        state
            .input_bridge
            .as_ref()
            .map(|bridge| bridge.channels.diag.snapshot().snap_dropped),
    );
    if dropped > state.snap_dropped {
        log_json_at(
            &log_path,
            serde_json::json!({"event":"snap-drop","lost": dropped - state.snap_dropped}),
        );
        state.snap_dropped = dropped;
    }
    super::fifo::dispatch_fifo(
        state, me, store, dir, fulls, areas, events, blocked, false, true,
    );
}
