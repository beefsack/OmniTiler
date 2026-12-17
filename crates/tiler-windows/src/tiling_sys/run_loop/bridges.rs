#![forbid(unsafe_code)]
use super::super::*;
use crate::input_pump::{FailEvent, InboxSender, InputHandle};
use crate::render_pump::native::{RenderFailEvent, RenderHandle};

pub(super) fn start_bridges(state: &mut TileLoop, log_path: &crate::owner_log::OwnerLog) {
    // Product keyboard takeover runs on one dedicated input pump: the
    // callback never runs on this owner thread, so owner observation,
    // Engine, actuation and I/O cannot delay delivery. Install is
    // best-effort with bounded backoff retries on the pump: failure
    // degrades to keyboard-unavailable (nothing consumes) while tiling
    // continues, never a refused run.
    // Dedicated input pump for the product path: the LL keyboard hook
    // plus its synchronous classifier on one thread. Readiness uses a
    // bounded wait; install failures retry on the pump with the same
    // 5s-doubling/60s-cap vocabulary and the loop keeps tiling degraded
    // meanwhile. A spawn failure degrades the same way (no hooks, tiling
    // continues).
    {
        match InputHandle::spawn(state.keyboard) {
            Ok(mut handle) => {
                let ready = handle.wait_ready(READY_WAIT, &mut |event: &FailEvent| {
                    log_json_at(
                        log_path,
                        if event.recovered {
                            serde_json::json!({
                                "event": "snap-available",
                                "producer": "input-pump",
                            })
                        } else {
                            serde_json::json!({
                                "event": "snap-unavailable",
                                "attempt": event.attempt,
                                "retry_secs": event.retry_secs,
                                "producer": "input-pump",
                            })
                        },
                    );
                });
                if ready {
                    log_json_at(
                        log_path,
                        serde_json::json!({"event":"input-ready","bounded_wait":"met"}),
                    );
                } else {
                    log_json_at(
                        log_path,
                        serde_json::json!({"event":"input-pending","note":"hooks retry on the input pump; tiling continues degraded"}),
                    );
                }
                let channels = handle.channels().clone();
                // Esc clocks and edges are process-global singletons sampled
                // directly by callbacks and WinEvent START/END; no per-handle
                // registration can mismatch them.
                // Fence generations start at the process-global maximum so a
                // second same-process owner run re-arms the callback fence
                // above every earlier allocation instead of idling below a
                // pinned `fetch_max` ceiling (a reset would race an active
                // pump; a leftover pending fence stays fail-closed).
                state.input_bridge = Some(InputBridge {
                    channels: Arc::clone(&channels),
                    sender: InboxSender::new(Arc::clone(&channels.inbox)),
                    handle,
                    last_snapshot: None,
                    retry_gen: None,
                    published_gen: fence_base_generation(),
                    applied_gen: 0,
                    last_faults: 0,
                    last_deduped: 0,
                    pending_ack: None,
                    last_ack_logged: 0,
                });
            }
            Err(cause) => {
                log_json_at(
                    log_path,
                    serde_json::json!({"event":"input-spawn-failed","cause": cause}),
                );
            }
        }
    }
    // Dedicated renderer for the product path: all three overlay carriers
    // move to one renderer thread (stage 2, option B). Readiness uses a
    // bounded wait; a spawn failure degrades to same-thread overlays while
    // tiling continues, never a refused run.
    {
        match RenderHandle::spawn() {
            Ok(mut handle) => {
                let ready = handle.wait_ready(RENDER_READY_WAIT, &mut |event: &RenderFailEvent| {
                    log_json_at(
                        log_path,
                        if event.recovered {
                            serde_json::json!({
                                "event": "render-available",
                                "op": event.op,
                                "producer": "render-thread",
                            })
                        } else {
                            let mut line = serde_json::json!({
                                "event": "render-unavailable",
                                "op": event.op,
                                "attempt": event.attempt,
                                "retry_secs": event.retry_secs,
                                "producer": "render-thread",
                            });
                            if let Some(detail) = event.detail.as_ref() {
                                line["cause"] = serde_json::Value::from(detail.clone());
                            }
                            line
                        },
                    );
                });
                if ready {
                    log_json_at(
                        log_path,
                        serde_json::json!({"event":"render-ready","bounded_wait":"met"}),
                    );
                } else {
                    log_json_at(
                        log_path,
                        serde_json::json!({"event":"render-pending","note":"renderer retries creation on its pump; tiling continues with pending presents"}),
                    );
                }
                let channels = handle.channels().clone();
                state.render_bridge = Some(RenderBridge {
                    channels,
                    handle: Some(handle),
                    gens: [0, 0, 0],
                    hide_posted: [false, false, false],
                    hide_reason: [None, None, None],
                    hidden_ack: [None, None, None],
                    posted: std::array::from_fn(|_| VecDeque::new()),
                    applied_visible: [false, false, false],
                    applied_note: [None, None, None],
                    applied_ack: [None, None, None],
                    applied_known: [false, false, false],
                    admission_open: true,
                    pending: None,
                });
            }
            Err(cause) => {
                log_json_at(
                    log_path,
                    serde_json::json!({"event":"render-spawn-failed","cause": cause}),
                );
            }
        }
    }
}
