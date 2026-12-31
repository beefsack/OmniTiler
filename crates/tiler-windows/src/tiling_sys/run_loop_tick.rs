#![forbid(unsafe_code)]
use super::*;

use super::owner_work::OwnerWorkGuard;
use super::pager_host::poll_pager_select;
use tiler_core::world_report::OutputIdentity;

// Active-tick phases for the tile loop: monitor/taskbar refresh, CLI wakes,
// the idle gate, suspend/resume, gesture settle and dispatch, plus the
// end-of-turn commit.
// Outer-loop `continue`s become `TickFlow` returns; nested loop control flow
// below is untouched.
pub(super) enum TickFlow {
    Idle,
    Suspended,
    Paused,
    Done,
}

/// Name the suspension mode honestly in logs: `limited` keeps
/// geometry for other windows running, `full` suspends everything.
fn suspend_mode(limited: bool) -> &'static str {
    if limited { "limited" } else { "full" }
}

/// Desired Raw Input modes `(focus_follows_cursor, cursor_warp)` from live
/// settings. Proof paths carry no live settings and therefore never arm or
/// start the source.
pub(super) fn cursor_modes(state: &TileLoop) -> (bool, bool) {
    state.settings_live.as_ref().map_or((false, false), |live| {
        (
            live.settings.core.focus_follows_cursor,
            live.settings.core.cursor_warp,
        )
    })
}

/// Enter or continue a suspension, logging the entry and any mode
/// transition while suspended (full <-> limited) so an ongoing mode
/// change is visible without per-tick noise. Geometry outcomes keep
/// flowing through the existing per-window/tick diagnostics; the
/// suspend line itself never claims all tiling stopped in limited mode.
#[allow(clippy::too_many_arguments)]
fn enter_suspend(
    state: &mut TileLoop,
    _dir: &Path,
    me: &ProcessIdentity,
    store: &LedgerStore,
    snap_want: bool,
    now: Instant,
    log_path: &crate::owner_log::OwnerLog,
    limited: bool,
    location_sink: &super::observe::LocationEventSink,
) {
    if !state.suspended {
        state.suspended = true;
        location_sink.set_snapshot_suspended(true);
        state.suspended_limited = limited;
        state.snap_advance = None;
        // The next pump consumes this in committed-suspension mode: hide the
        // pager strips from the known verdict without cover/elevation reads.
        state.pager_gate_dirty = true;
        // Monotonic suspend start for the resume elapsed timing below;
        // logging only, never a deadline or behavior change.
        state.suspend_started = Some(now);
        log_json_at(
            log_path,
            serde_json::json!({"event":"suspend","tick":state.tick,"cause":"fullscreen-foreground","mode":suspend_mode(limited)}),
        );
        if snap_want {
            snap_suspend(&state.log_path, me, store);
        }
    } else {
        state.snap_advance = None;
        if state.suspended_limited != limited {
            state.suspended_limited = limited;
            log_json_at(
                log_path,
                serde_json::json!({"event":"suspend-mode","tick":state.tick,"cause":"fullscreen-foreground","mode":suspend_mode(limited)}),
            );
        }
    }
}

/// Dispatch one batch of explicit keyboard intents on a blocked turn
/// normally (no suspended drop): explicit user commands always reach the
/// core regardless of the covering fullscreen foreground, and the
/// dispatchers' post-core lanes fence whatever the host cannot carry out.
/// Then consume the out-of-hook select/resize polls on the suspended turn
/// exactly as before. Used by both the full and the limited lanes so the
/// two never drift.
#[allow(clippy::too_many_arguments)]
fn dispatch_blocked_intents(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
    events: Vec<QueuedSnapEvent>,
    foreground_drained: bool,
    tray: &mut Option<crate::tray_sys::TrayOwner>,
) {
    super::fifo::dispatch_fifo(
        state,
        me,
        store,
        dir,
        fulls,
        areas,
        events,
        None,
        foreground_drained,
        false,
    );
    // Out-of-hook polls consume on this suspended turn exactly as on a
    // live turn: the exact-owner CLI polls and the tray select poll
    // carry no suspension/elevation fence, so an explicit command
    // reaches the core even while a fullscreen foreground holds the
    // session (the post-core lanes fence the writes); the pager poll
    // carries no fence.
    poll_workspace_cli_request(state, me, store, dir, fulls, areas);
    tray_select::poll_tray_select(state, me, store, dir, fulls, areas, tray);
    poll_pager_select(state, me, store, dir, fulls, areas);
    poll_resize_cli_request(state, me, store, dir, fulls, areas);
    poll_directional_cli_request(state, me, store, dir, fulls, areas);
    poll_send_output_cli_request(state, me, store, dir, fulls, areas);
    poll_migrate_workspace_cli_request(state, me, store, dir, fulls, areas);
}

/// Clear held-gesture and preview state on a blocked turn plus the
/// process-global Esc edge (ordered FIFO through the input bridge, pump
/// order on proof paths), so a stale pre-suspend edge never cancels a
/// later gesture. Ordering, not atomicity, carries the guarantee: the
/// edge drains here before any later START can observe it.
///
/// Before clearing, any open gesture's terminal stashes as a Cancelled
/// ingress for its id: a suspend/stop must never leak a retained core
/// session, and the next eligible observation (after resume) incorporates
/// the terminal. No tick runs here, so nothing actuates while blocked.
pub(super) fn clear_blocked_gesture(state: &mut TileLoop) {
    // Stash at most one terminal (native single-gesture): the first open
    // gesture in stable HWND order. Any further open holds are unreachable
    // in production (the adapter fails multi-gesture closed), and their
    // tables clear below without a stash; a fresh START re-binds them.
    let mut open: Vec<u64> = state.gesture_seq.keys().copied().collect();
    open.sort_unstable();
    if let Some(hwnd) = open.first().copied()
        && let Some(id) = state.gesture_seq.get(&hwnd).copied()
    {
        let token = state
            .member_tokens
            .iter()
            .find(|(key, _)| key.hwnd == hwnd)
            .map(|(_, token)| token.clone())
            .or_else(|| {
                state
                    .gesture_preview_start
                    .get(&hwnd)
                    .map(|start| start.token.clone())
            });
        let kind = match state.move_kind.get(&hwnd) {
            Some(MoveSizeKind::Move) => tiler_core::gesture::GestureKind::Move,
            Some(MoveSizeKind::Resize) => tiler_core::gesture::GestureKind::Resize,
            _ => tiler_core::gesture::GestureKind::Move,
        };
        let frame = state
            .gesture_before
            .get(&hwnd)
            .copied()
            .or_else(|| state.stable.get(&hwnd).copied());
        if let (Some(token), Some(frame)) = (token, frame) {
            super::gesture_tick::stash_gesture_cancel(
                state,
                hwnd,
                id,
                &token,
                kind,
                kind == tiler_core::gesture::GestureKind::Move,
                frame,
            );
        }
    }
    state.gesture_before.clear();
    state.active.clear();
    state.move_kind.clear();
    state.esc_latched.clear();
    state.gesture_esc_seq.clear();
    state.gesture_end_seq.clear();
    state.gesture_end_cursor.clear();
    state.gesture_start_key.clear();
    state.gesture_start_tag.clear();
    state.preview_bound.clear();
    state.preview_dead.clear();
    state.gesture_preview_start.clear();
    state.gesture_start_cursor.clear();
    state.gesture_started_sent.clear();
    state.gesture_seq.clear();
    // A stale Esc edge must not leak into the next gesture.
    // Routes through the input bridge on the product path
    // (ordered FIFO with snapshots; held pairs keep their stored
    // verdicts until hook release) and clears the process-global
    // edge flags in pump order via the ClearEsc apply; direct
    // sys calls on proof paths.
    offer_input_control(state, InboxItem::ClearEsc);
}

/// Pure topology comparison for the monitor check. Device order, rectangles,
/// per-monitor DPI, and physical identities all carry topology: an
/// identity-only or DPI-only change still needs the wake so the next world
/// report carries fresh screens/identities for the core to reproject against.
fn monitor_topology_changed(
    areas: &[MonitorArea],
    fresh: &[MonitorArea],
    previous_identities: &HashMap<String, OutputIdentity>,
    fresh_identities: &HashMap<String, OutputIdentity>,
) -> bool {
    if areas.len() != fresh.len() || previous_identities != fresh_identities {
        return true;
    }
    areas.iter().zip(fresh).any(|(a, b)| {
        a.device != b.device || a.work != b.work || a.full != b.full || a.dpi != b.dpi
    })
}

/// Whether a due Raw Input retry must promote this turn: the expiry
/// turn has no other wake, and promotion only sets `woke` - the suspend
/// decision and fresh configure still precede every `service` call.
#[must_use]
pub(super) fn raw_retry_due(state: &TileLoop, now: Instant) -> bool {
    state
        .cursor_wake
        .retry_deadline(now)
        .is_some_and(|at| at <= now)
}

/// Whether a consumed drag pending bit may promote this turn to a wake:
/// only while the armed identity is still the exact cheap candidate. A
/// bit claimed for a gesture that ENDed this turn (and was superseded by
/// a coalesced new START under a distinct identity), or lost to
/// cancellation/scope loss, never counts. Pure table reads via
/// [`drag_candidate_gid`]; the per-sample native lifetime proof stays in
/// the refresh. Extracted so the fence is directly testable at the
/// pre-refresh point.
#[must_use]
pub(super) fn drag_wake_counts(state: &TileLoop, armed_gid: u64) -> bool {
    armed_gid != 0 && armed_gid == drag_candidate_gid(state)
}

/// Whether tick gates must retire the armed drag identity this turn:
/// proof paths (no live settings) never keep demand, and any cheap
/// candidate that is not the armed identity (END drained, cancellation,
/// scope loss, multi-mover, or a distinct coalesced identity) retires it
/// on the same turn. Disarm-only: arming stays in the refresh.
#[must_use]
pub(super) fn drag_demand_must_retire(state: &TileLoop, armed_gid: u64) -> bool {
    state.settings_live.is_none() || drag_candidate_gid(state) != armed_gid
}

/// Whether this turn landed world-apply or rehide evidence, for the
/// per-turn owner-work sample: any command/observation entry this turn
/// advanced `state.tick` past the guard's start tick (every world tick
/// entry increments first, and the world-apply row carries that tick),
/// or pending rehide evidence (sweep buckets, drained trace rows, or
/// retained rehide posts) is present at turn end. Quiet turns advance
/// neither and stay unsampled.
fn turn_has_evidence(state: &TileLoop, tick_at_start: u64) -> bool {
    state.tick != tick_at_start
        || !state.vis_diag.rehide_pending.is_empty()
        || !state.vis_diag.rehide_trace_pending.is_empty()
        || state.vis_diag.rehide_trace_total > 0
        || state.vis_diag.rehide_posts.total > 0
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_active_tick(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    dir: &Path,
    store: &LedgerStore,
    areas: &mut Vec<MonitorArea>,
    fulls_cache: &mut Vec<Rect>,
    monitor: &mut MonitorArea,
    monitor_count: &mut usize,
    now: Instant,
    mut monitor_check: bool,
    monitor_retry_pending: &mut bool,
    trace_emit: bool,
    mut woke: bool,
    hook_drain_woke: bool,
    log_path: &crate::owner_log::OwnerLog,
    owner_work: &mut OwnerWorkGuard<'_>,
    ow_counts: &OwnerWaitCounts,
    snap_want: bool,
    snap_primed: &mut bool,
    ow_batch_total: u64,
    ow_wakes: u64,
    ow_starts: u64,
    ow_ends: u64,
    events: Vec<QueuedSnapEvent>,
    foreground_drained: bool,
    tray: &mut Option<crate::tray_sys::TrayOwner>,
    location_sink: &super::observe::LocationEventSink,
) -> TickFlow {
    // Monitor re-read on the display-broadcast dirty flag and on the
    // windowless fallback cadence: a changed topology relocates Engine
    // sessions exactly like before, only the trigger is event-driven
    // instead of a fixed 2s poll.
    if monitor_check {
        match all_monitors() {
            Err(_) => {
                // Keep the last good topology and process any drained
                // work. Retry on the next full turn without arming a wait.
                *monitor_retry_pending = true;
                monitor_check = false;
                log_json_at(
                    log_path,
                    serde_json::json!({
                        "event": "tick-skip",
                        "tick": state.tick,
                        "cause": "monitor-enum-failed",
                    }),
                );
            }
            Ok(fresh) => {
                // Take the previous identities before refreshing: a query that
                // changes only identities must still be detected as a topology
                // change. A failed query is unknown for every output rather than a
                // retained guess.
                let previous_identities = std::mem::take(&mut state.monitor_identities);
                state.monitor_identities = crate::ffi::monitor_identities().unwrap_or_default();
                *monitor_retry_pending = false;
                let topology_changed = monitor_topology_changed(
                    areas,
                    &fresh,
                    &previous_identities,
                    &state.monitor_identities,
                );
                if topology_changed {
                    let before: Vec<[i32; 4]> = areas
                        .iter()
                        .map(|a| [a.work.x, a.work.y, a.work.w, a.work.h])
                        .collect();
                    let after: Vec<[i32; 4]> = fresh
                        .iter()
                        .map(|a| [a.work.x, a.work.y, a.work.w, a.work.h])
                        .collect();
                    *areas = fresh;
                    *fulls_cache = monitor_fulls(areas);
                    *monitor = areas[0].clone();
                    *monitor_count = areas.len();
                    // Arrival/removal, bounds, DPI, and identity changes are
                    // core-owned topology: the mechanical device-to-wire sync runs,
                    // and the next world report carries the fresh screens/identities
                    // for the core to reproject against. No adapter session mutation.
                    sync_monitor_outputs(state, areas);
                    // Topology feeds the pager gate (`unknown-facts` from an empty
                    // output set) and every frame; one dirty set converges on the
                    // next pump without a blind periodic re-read.
                    state.pager_native_dirty = true;
                    state.pager_gate_dirty = true;
                    state.pager_present_dirty = true;
                    log_json_at(
                        log_path,
                        serde_json::json!({
                            "event": "work-area-changed",
                            "tick": state.tick,
                            "before": before,
                            "after": after,
                        }),
                    );
                    // A changed work area is a meaningful retry point for a
                    // degraded Snap setup; quiet when the effect holds.
                    if snap_want && !state.suspended {
                        snap_resume(&state.log_path, me, store);
                        *snap_primed = true;
                    }
                    woke = true;
                }
            }
        }
    }
    // Trace-only pump-waits summary on the elapsed throttle, riding this
    // existing natural turn only (never a diagnostic wake, never tied to
    // a monitor check): one cumulative read-only line per due turn. This
    // tick runs only on full turns (ack-only returns continue before it),
    // so the throttle never reconciles or wakes on its own. Reads only
    // (diag snapshot plus renderer atomics/ack seq); never arms owner
    // work and never signals a pump wake, so the summary cannot induce a
    // wake. Owner counts cover outer product waits only (focus/proof
    // nested waits excluded by construction); ack-only turns counted in
    // `owner_ack_only` return before this tick, so this line rides full
    // turns. Input `turns` counts completed iterations and equals
    // `input_waits`; stop before the wait increments neither; `*_timeout`
    // fields count genuine `WAIT_TIMEOUT` (258) expiries only while
    // `*_failed` counts `WAIT_FAILED` / unrecognized codes separately (a
    // failed wait returns immediately; not proven delayed). Reason splits
    // count native wait returns only, never context switches; render acks
    // ride `render_acks` (`ack_seq`), never the wait counts. The input
    // struct arrives under one diag-slot lock (one coherent snapshot);
    // the renderer tuple is four independent atomic loads, so a
    // concurrent bump can skew the sum by one, and cross-pump coherence
    // is not claimed. Start/end diffs take both lines from one traced
    // run; stop short-circuits (owner return, input early return,
    // renderer counted stop wait) are the only lifecycle exclusions; a
    // quiet run additionally flushes one final `end-of-run` line at clean
    // loop exit. The `owner_notify` hit counts directory-watch and
    // async-completion wakes.
    if trace_emit {
        let (input, render) = pump_waits_snapshots(state);
        log_json_at(log_path, pump_waits_line(ow_counts, input, render, None));
    }
    // Exact-owner out-of-hook select wakes the loop even with no other
    // event; the poll itself consumes once and dispatches through the
    // existing resolver. Checked before the idle skip so a pending
    // request never waits for an unrelated wake.
    if dir.join(WORKSPACE_REQUEST_FILE).exists()
        || dir.join(RESIZE_REQUEST_FILE).exists()
        || dir.join(DIRECTIONAL_REQUEST_FILE).exists()
        || dir.join(SEND_OUTPUT_REQUEST_FILE).exists()
        || dir.join(MIGRATE_WORKSPACE_REQUEST_FILE).exists()
    {
        woke = true;
    }
    // Bare-chord edge wake: GetAsyncKeyState levels are sampled here,
    // before the idle skip, so a Win+Shift press/release with no WinEvent
    // wakes the visual refresh on the transition's own wake (input-pump
    // chord signal on the product path, hook-callback messages on the
    // legacy path) instead of waiting for an unrelated event. Steady hold
    // stays quiet; the suspend/fullscreen path below still gates the
    // refresh, and tiling reconciliation keeps its normal pacing
    // (only transition ticks reconcile). No hook, no new framework.
    {
        let (win_held, shift_held) = chord_held_now();
        let chord = tiler_core::visual::group_underlay_chord_held(win_held, shift_held);
        if state.underlay_chord_last != chord {
            state.underlay_chord_last = chord;
            woke = true;
        }
    }
    // Armed restore demands a reconcile once observed; the wake
    // survives pending dispatches and gesture/suspend pauses and is
    // consumed only by a gated reconcile below, on expiry, or on loss.
    if state.restore_wake.is_some() {
        let (expired, lost, done) =
            restore_wake_probe(state, state.restore_wake.as_ref().expect("armed"), now);
        let (keep, demand) = crate::tiling::restore_wake_step(true, expired, lost, done, false);
        if demand {
            woke = true;
        }
        if !keep {
            state.restore_wake = None;
        }
    }
    // Focus-follows-cursor motion wake (event-driven, no poll): consume the
    // single pending notification from the Raw Input side thread with the
    // flags the last suspend decision left. Take it on every active turn,
    // even one another edge already woke: the side thread signals its
    // auto-reset event only on the false -> true pending edge, so a skipped
    // take would strand the bit and all later motion. A game holds the
    // session before the source can register; an idle cursor never wakes.
    if state.cursor_wake.take_notify() {
        woke = true;
    }
    // Hint-query completion: a pure completion wake carries no hook
    // edge, so promote pending worker results before the idle skip or
    // the finished merge would strand behind an unrelated wake. The
    // signal consumes nothing; results drain only on tick paths that
    // observe (refresh merges before that tick's capture).
    if state
        .hint_worker
        .as_ref()
        .is_some_and(|worker| worker.has_results())
    {
        woke = true;
    }
    // Due unproven hint retry: the armed deadline expiry must enter an
    // observing tick so `refresh_world_hints` re-offers the same sample
    // (it consumes the due deadline exactly once). A future deadline
    // never wakes here; the owner wait carries it. Suspended and
    // mid-gesture turns never promote: the deadline stays armed and
    // the first eligible turn after resume/settle consumes it.
    if !super::run_loop_wait::hint_collection_blocked(state)
        && super::rows::hint_retry_at(state).is_some_and(|at| at <= now)
    {
        woke = true;
    }
    // Due Raw Input retry: enter the tick so a `service` site kicks it.
    if raw_retry_due(state, now) {
        woke = true;
    }
    // Transient drag motion wake: consume the separate pending drag bit on
    // every active turn (even one another edge already woke, so it cannot
    // strand), but count it only while the pending identity is still the
    // exact cheap candidate — a bit claimed for a gesture that ENDed (and
    // was superseded by a coalesced new START) this same turn, or lost to
    // cancellation/scope loss, must not manufacture a turn. The wake
    // reaches the same paused branch below. The candidate compare is
    // pure table reads: the one native lifetime
    // proof per sample stays in the refresh below.
    let armed_gid = state.cursor_wake.armed_drag_gid();
    // The pending bit is taken unconditionally so it can never strand;
    // only its wake promotion is fenced on identity.
    let drag_pending = state.cursor_wake.take_drag_notify();
    if drag_pending && drag_wake_counts(state, armed_gid) {
        woke = true;
    }
    // Esc-cancel wake: a physical Esc queues no batch on either path,
    // so the pump wake that delivered it promotes nothing above and
    // the drain below (sequence-aware latch, END precedence preserved)
    // would never run. Promote a quiet turn on a pending unconsumed
    // edge only while a managed gesture is open: a bare Esc with no
    // gesture stays idle and unconsumed behind the START sequence
    // fence. Peek only here (Acquire load on the bridge path,
    // thread-local peek on the legacy path); the drain consumes.
    if !woke && state.active.iter().any(|hwnd| state.managed.contains(hwnd)) {
        let esc_pending = if state.input_bridge.is_some() {
            crate::input_handoff::global_esc_edge().load(std::sync::atomic::Ordering::Acquire)
        } else {
            crate::snapkey::sys::peek_esc_edge()
        };
        if esc_pending {
            woke = true;
        }
    }
    // Drag disarm gate for this turn, disarm-only and purely tabular.
    // When the cheap candidate no longer matches the armed identity
    // (END drained, cancellation, scope loss, multi-mover, or no live
    // settings), disarm now even if this turn is about to idle-return
    // before the refresh below. Arming never happens here: the single
    // arm point is the refresh, after its exact lifetime/scope/
    // observation proof, so a failed observation can never transiently
    // rearm registration between samples.
    if drag_demand_must_retire(state, armed_gid) {
        state.cursor_wake.set_drag(0, now);
    }
    // Trace-only owner-work gate: quiet event-less iterations drop the
    // disabled guard silently above via `continue`. Active wakes arm
    // the single sample; RAII then records suspend/held/error exits.
    // Due health summaries also flush on the idle path below (no new
    // wake: the check rides this existing turn, and quiet windows
    // with no activity emit nothing).
    if state.trace && (woke || monitor_check) {
        let gesture_held = state.active.iter().any(|hwnd| state.managed.contains(hwnd));
        owner_work.arm(ow_batch_total, ow_wakes, ow_starts, ow_ends, gesture_held);
    }
    // Per-turn maintenance-quiet flag for the trailing health
    // flush at the end of the turn (set on the quiet branch).
    let mut maintenance_quiet = false;
    if state.trace && !(woke || monitor_check) {
        owner_work.finish_turn(false);
    }
    // Every wake producer above promotes `woke` before this gate: with
    // no periodic timer left, one that did not would strand its consumer.
    if !(woke || monitor_check) {
        return TickFlow::Idle;
    }
    // Saved full bounds, updated by the refresh above exactly when
    // `areas` was replaced (and at startup); never recomputed here.
    let fulls: &[Rect] = fulls_cache;
    let (suspend_read_cached, suspend_fg) = suspend_limited(state, me, fulls);
    // Limited unmanageable fullscreen: the game/EAC window stays excluded
    // and untouched, automatic focus stays blocked, and overlays stay
    // hidden, but other verified managed windows still reconcile
    // non-activatingly through the shared geometry gate (which excludes the
    // foreground HWND per write). Any other blocking shape, or an unknown
    // foreground, keeps the existing full suspension with no reconcile.
    let limited = is_limited_fullscreen(&suspend_read_cached) && suspend_fg != 0;
    if suspend_read_cached.veto.block {
        // A fullscreen game holds the session: request removal of the Raw
        // Input registration before suspend work (no later tick may register
        // mid-game; queued records are discarded by the side thread) so the
        // resume turn never wakes on stale movement. The side thread applies
        // the removal asynchronously; a failed release hides the witness and
        // is retried by `service` on later eligible suspended turns with the
        // same backoff.
        state.cursor_wake.set_suspended(true, now);
        state.cursor_wake.service(now);
        if let Some(diag) = state.cursor_wake.take_diag() {
            log_json_at(
                log_path,
                serde_json::json!({"event":"raw-pointer","op":diag.op,"ok":diag.ok}),
            );
        }
        enter_suspend(
            state,
            dir,
            me,
            store,
            snap_want,
            now,
            log_path,
            limited,
            location_sink,
        );
        dispatch_blocked_intents(
            state,
            me,
            store,
            dir,
            fulls,
            areas,
            events,
            foreground_drained,
            tray,
        );
        clear_blocked_gesture(state);
        if limited {
            // Narrow geometry-only lane for other windows: the single
            // captured foreground HWND is excluded per write, focus is
            // forced off in planning, and no admission, un-maximize,
            // marker, visibility, close, or overlay effect runs. Explicit
            // intents above already dispatched to the core; overlays below
            // stay hidden.
            reconcile_limited_tick(state, me, store, dir, fulls, areas, suspend_fg);
        }
        hide_border(state, "suspended");
        hide_underlay(state, "suspended");
        hide_preview(state, "suspended");
        // Suspended turns still commit their owner sample (the
        // guard would otherwise record it silently on drop with
        // no summary flush); then the disarmed guard drops.
        if state.trace {
            if turn_has_evidence(state, owner_work.tick_at_start()) {
                owner_work.note_evidence();
            }
            owner_work.finish_turn(false);
        }
        return TickFlow::Suspended;
    }
    if state.suspended {
        let was_limited = state.suspended_limited;
        state.suspended = false;
        location_sink.set_snapshot_suspended(false);
        state.suspended_limited = false;
        // Resume revalidates the pager once: taskbar facts may have moved
        // while fullscreen hid it, and the gate (cover plus elevation) must
        // re-prove before the strips show again.
        state.pager_native_dirty = true;
        state.pager_gate_dirty = true;
        state.pager_present_dirty = true;
        // Resume with the post-suspend state is applied by the mode block
        // below, after live settings are re-read: a source disabled while a
        // game held the session never briefly re-registers with stale
        // pre-suspend modes. Motion that arrived while parked never wakes.
        // (Suspend entry requests removal without waiting for the side
        // thread.)
        // Monotonic suspended duration from the suspend start above, so a
        // later incident row can measure the reported delay from normal logs
        // alone. `None` (suspend predates this process snapshot) reads null.
        let suspended_ms: Option<u64> = state.suspend_started.take().map(|at| {
            now.saturating_duration_since(at)
                .as_millis()
                .min(u128::from(u64::MAX)) as u64
        });
        log_json_at(
            log_path,
            serde_json::json!({"event":"resume","tick":state.tick,"suspended_ms":suspended_ms,"mode":suspend_mode(was_limited)}),
        );
        // Fresh Snap preimage when the setting drifted during
        // suspension (or setup degraded earlier); quiet when the
        // effect is still ours. This is also the deferred initial
        // effect when the run started suspended.
        if snap_want {
            snap_resume(&state.log_path, me, store);
            *snap_primed = true;
        }
    } else if snap_want && !*snap_primed {
        // Deferred initial effect: the run started active but setup
        // no longer disables. Drive once on the first active tick.
        snap_resume(&state.log_path, me, store);
        *snap_primed = true;
    }
    // Raw Input source: configured only after the suspend decision above, so
    // a game holds the session before any registration can run (startup
    // under a game never registers). The wake itself was consumed before the
    // idle gate; here the source applies the desired modes and retries a
    // failed start/registration/release with backoff. Proof paths never arm
    // it (no live settings).
    {
        let (ffc_on, warp_on) = cursor_modes(state);
        // Drag demand only rides the currently armed identity here
        // (proof paths never arm or start the source): refresh owns
        // every arm/disarm after proof, so configure passes the armed
        // identity through unchanged and only the FFC/warp/suspend bits
        // can change the side-thread mode on this call. The suspended
        // branch above never reaches it.
        let drag_gid = state.cursor_wake.armed_drag_gid();
        state
            .cursor_wake
            .configure(ffc_on, warp_on, drag_gid, state.suspended, now);
        state.cursor_wake.service(now);
        if let Some(diag) = state.cursor_wake.take_diag() {
            log_json_at(
                log_path,
                serde_json::json!({"event":"raw-pointer","op":diag.op,"ok":diag.ok}),
            );
        }
    }
    // Border follows the live foreground on every active wake,
    // including managed gestures that pause tiling below: the refresh
    // revalidates fresh identity/facts against the last applied reply and
    // only hides on staleness, never waiting for reconciliation.
    refresh_border_timed(state, me, fulls, owner_work);
    // The group fill follows on the same wake: fresh chord/move trigger
    // over the reply-projected source union, same freshness contract.
    {
        let _cost_span = super::trace::cost_span(super::trace::CostBucket::Underlay);
        refresh_group_underlay(state, me, store, dir, fulls, areas);
    }
    // Only gestures on managed windows pause tiling; unrelated
    // windows never stall the loop.
    let ended: Vec<u64> = state
        .gesture_before
        .keys()
        .copied()
        .filter(|hwnd| state.managed.contains(hwnd) && !state.active.contains(hwnd))
        .collect();
    // Drop pre-gesture state for windows that left management.
    state
        .gesture_before
        .retain(|hwnd, _| state.managed.contains(hwnd));
    state
        .gesture_end_cursor
        .retain(|hwnd, _| state.managed.contains(hwnd));
    state
        .gesture_start_key
        .retain(|hwnd, _| state.managed.contains(hwnd));
    state
        .gesture_start_tag
        .retain(|hwnd, _| state.managed.contains(hwnd));
    state
        .gesture_esc_seq
        .retain(|hwnd, _| state.managed.contains(hwnd));
    state
        .gesture_end_seq
        .retain(|hwnd, _| state.managed.contains(hwnd));
    state
        .preview_bound
        .retain(|hwnd, _| state.managed.contains(hwnd));
    state
        .preview_dead
        .retain(|hwnd| state.managed.contains(hwnd));
    state
        .gesture_preview_start
        .retain(|hwnd, _| state.managed.contains(hwnd));
    state
        .gesture_start_cursor
        .retain(|hwnd, _| state.managed.contains(hwnd));
    state
        .gesture_started_sent
        .retain(|hwnd| state.managed.contains(hwnd));
    state
        .gesture_seq
        .retain(|hwnd, _| state.managed.contains(hwnd));
    state.active.retain(|hwnd| state.managed.contains(hwnd));
    // Sequence-bound Esc latch, drained once per pump after event and
    // suspend handling. Still-held gestures compare the live counter
    // against START. Just-ended gestures compare the END-callback
    // snapshot against START instead: a physical Esc that lands after
    // the END but before this drain must never cancel the completed
    // drop, while a fast cancel tap arriving with the END batch still
    // latches. Only edges newer than the START snapshot latch, so
    // pre-gesture taps never cancel. Fast taps arrive via the prompt
    // callback, never via level polling. Injected Esc never sets the
    // native edge (product hook filters injected keys), so synthetic
    // title-bar proof paths keep their no-change restore without
    // claiming an explicit cancel.
    {
        // Product path consumes the process-global edge published
        // directly in hook callbacks (no pump-forwarding delay can
        // hide an Esc landing just before a WinEvent END); the sequence
        // comes from the global atomic clock sampled directly, never
        // a delayed batch. Cancellation still requires a newer
        // sequence than START, so stale flags never cancel.
        let (esc_hit, now_seq) = if state.input_bridge.is_some() {
            (
                crate::input_handoff::global_esc_edge()
                    .swap(false, std::sync::atomic::Ordering::SeqCst),
                crate::snapkey::sys::shared_esc_seq(),
            )
        } else {
            (
                crate::snapkey::sys::take_esc_edge(),
                crate::snapkey::sys::esc_seq(),
            )
        };
        if esc_hit {
            for hwnd in state.active.iter() {
                if !state.managed.contains(hwnd) {
                    continue;
                }
                let start_seq = state.gesture_esc_seq.get(hwnd).copied().unwrap_or(0);
                if esc_edge_cancels(start_seq, now_seq) {
                    state.esc_latched.insert(*hwnd);
                }
            }
            for hwnd in ended.iter() {
                if !state.managed.contains(hwnd) {
                    continue;
                }
                // END-bound: absent snapshots never latch (fail
                // closed to no-cancel; settle classifies from
                // geometry, which a real cancel restored natively).
                let (Some(start_seq), Some(end_seq)) = (
                    state.gesture_esc_seq.get(hwnd).copied(),
                    state.gesture_end_seq.get(hwnd).copied(),
                ) else {
                    continue;
                };
                if esc_edge_cancels(start_seq, end_seq) {
                    state.esc_latched.insert(*hwnd);
                }
            }
        }
    }
    // Logical cancel hides the preview IMMEDIATELY on latch, never
    // waiting for the modal loop to end it.
    for hwnd in state.esc_latched.iter().copied().collect::<Vec<_>>() {
        if state.preview_bound.remove(&hwnd).is_some()
            || render_carrier_visible(state, RenderCarrier::Preview)
        {
            hide_preview(state, "esc-cancelled");
        }
        state.preview_dead.remove(&hwnd);
        state.gesture_preview_start.remove(&hwnd);
        state.gesture_start_cursor.remove(&hwnd);
        state.gesture_started_sent.remove(&hwnd);
    }
    // Table mutations this turn (managed-retention above) may have ended
    // the candidate after the configure above already ran: disarm drag on
    // the same turn instead of waiting for the next one. An Esc latch
    // alone does NOT end the candidate (active, managed, PRE capture and
    // gesture seq all survive it, so the cheap candidate still matches):
    // Esc retirement is the refresh's esc branch on this same paused
    // turn, which hides and disarms there before any rearm. Cheap
    // compare only; the refresh re-proves from fresh native snapshots
    // (a retired identity itself never rearms).
    if drag_demand_must_retire(state, state.cursor_wake.armed_drag_gid()) {
        state.cursor_wake.set_drag(0, now);
    }
    let paused = state.active.iter().any(|hwnd| state.managed.contains(hwnd));
    if paused {
        // A managed gesture holds the loop and invalidates any
        // own-focus chain; keyboard intents of this batch are stale
        // and drop safely.
        state.snap_advance = None;
        super::fifo::dispatch_fifo(
            state,
            me,
            store,
            dir,
            fulls,
            areas,
            events,
            Some("gesture"),
            foreground_drained,
            false,
        );
        // Drop-preview track on Raw Input, location and END wakes while
        // held: fresh observation plus the shared Engine resolver per moved
        // pointer. No focus, no geometry writes.
        refresh_drag_preview(state, me, store, dir, fulls, areas);
        // Due routine-frame summaries flush on this existing turn so
        // per-move preview aggregates never strand behind the hold.
        {
            let now = Instant::now();
            let lines = state.render_frames.take_due(now);
            for line in lines {
                log_json_at(log_path, line);
            }
        }
        // Held turns drop-commit on return (no finish_turn here by
        // design); mark evidence so the Drop commit still emits the
        // per-turn sample when this turn landed world evidence.
        if state.trace && turn_has_evidence(state, owner_work.tick_at_start()) {
            owner_work.note_evidence();
        }
        return TickFlow::Paused;
    }
    if ended.is_empty() {
        if events.is_empty() {
            reconcile_tick(state, me, store, dir, fulls, areas);
            if state.restore_wake.is_some() {
                let (expired, lost, done) = restore_wake_probe(
                    state,
                    state.restore_wake.as_ref().expect("armed"),
                    Instant::now(),
                );
                let (keep, _) = crate::tiling::restore_wake_step(true, expired, lost, done, true);
                if !keep {
                    state.restore_wake = None;
                }
            }
            workspace_maintenance(state, me, store, dir, fulls, areas);
            // Quiet-turn maintenance arms the trailing health
            // flush at the end of the turn so pending activity
            // never strands behind idle.
            maintenance_quiet = true;
            poll_workspace_cli_request(state, me, store, dir, fulls, areas);
            tray_select::poll_tray_select(state, me, store, dir, fulls, areas, tray);
            poll_pager_select(state, me, store, dir, fulls, areas);
            poll_resize_cli_request(state, me, store, dir, fulls, areas);
            poll_directional_cli_request(state, me, store, dir, fulls, areas);
            poll_send_output_cli_request(state, me, store, dir, fulls, areas);
            poll_migrate_workspace_cli_request(state, me, store, dir, fulls, areas);
        } else {
            let obs_before = state.world.current_obs();
            super::fifo::dispatch_fifo(
                state,
                me,
                store,
                dir,
                fulls,
                areas,
                events,
                None,
                foreground_drained,
                false,
            );
            poll_workspace_cli_request(state, me, store, dir, fulls, areas);
            tray_select::poll_tray_select(state, me, store, dir, fulls, areas, tray);
            poll_pager_select(state, me, store, dir, fulls, areas);
            // Don't add a resize poll here: an earlier pointer release can still
            // be waiting for the renderer's hide acknowledgement.
            poll_directional_cli_request(state, me, store, dir, fulls, areas);
            poll_send_output_cli_request(state, me, store, dir, fulls, areas);
            poll_migrate_workspace_cli_request(state, me, store, dir, fulls, areas);
            // Owe one observation when hook work drained and the lane never
            // entered a world tick (capture runs at tick entry, before
            // dispatch fences). Pending foreground edges owe it too.
            let entered_world_tick = state.world.current_obs() != obs_before;
            // A coincident command/fifo lane that entered no world tick
            // leaves merged-or-pending hint results unpublished: owe
            // the capture here too (its wake is already consumed).
            let hint_pending = state
                .hint_worker
                .as_ref()
                .is_some_and(|worker| worker.has_results());
            if state.world.has_pending_foreground()
                || ((hook_drain_woke || hint_pending) && !entered_world_tick)
            {
                reconcile_tick(state, me, store, dir, fulls, areas);
            }
        }
    } else {
        // A just-ended managed gesture settles before keyboard
        // continuation resumes. Mirror the owed observation from the
        // events lane above: a settle that entered no world tick
        // (bridged pending finish, or a failed enumeration inside
        // `gesture_tick`) must not strand consumed hint results behind
        // the next unrelated wake. `obs_before` is sampled before the
        // settle so any world entry during it counts as entered.
        let obs_before = state.world.current_obs();
        state.snap_advance = None;
        super::fifo::dispatch_fifo(
            state,
            me,
            store,
            dir,
            fulls,
            areas,
            events,
            Some("gesture"),
            foreground_drained,
            false,
        );
        gesture_tick(state, me, store, dir, fulls, areas, &ended);
        poll_workspace_cli_request(state, me, store, dir, fulls, areas);
        tray_select::poll_tray_select(state, me, store, dir, fulls, areas, tray);
        poll_pager_select(state, me, store, dir, fulls, areas);
        // A bridged END may still need the live frame to settle a pointer resize.
        // Polling resize here could overwrite that frame before it is read.
        poll_directional_cli_request(state, me, store, dir, fulls, areas);
        poll_send_output_cli_request(state, me, store, dir, fulls, areas);
        poll_migrate_workspace_cli_request(state, me, store, dir, fulls, areas);
        // Owed hint observation after the settle (see `obs_before`
        // above): collect only when the settle entered no world tick
        // and results remain. A failed enumeration here leaves the
        // results parked for the run loop's bounded backoff retry.
        let entered_world_tick = state.world.current_obs() != obs_before;
        let hint_pending = state
            .hint_worker
            .as_ref()
            .is_some_and(|worker| worker.has_results());
        if hint_pending && !entered_world_tick {
            reconcile_tick(state, me, store, dir, fulls, areas);
        }
    }
    // Post-mutation border refresh: reconciliation may have moved the
    // target this tick, so revalidate against the fresh reply instead of
    // leaving the pre-reconcile shapes stale until the next wake. Own
    // overlay events are filtered above, so no feedback loop.
    refresh_border_timed(state, me, fulls, owner_work);
    // Same for the group fill: a moved target may have joined another
    // group, so the reply-projected union re-resolves instead of lingering.
    {
        let _cost_span = super::trace::cost_span(super::trace::CostBucket::Underlay);
        refresh_group_underlay(state, me, store, dir, fulls, areas);
    }
    // End-of-turn health commit: records the armed owner sample
    // (pre-log exclusive span, including this turn's refreshes)
    // and flushes due summaries, plus trailing activity on
    // maintenance-quiet turns. The guard then drops disarmed.
    if state.trace {
        if turn_has_evidence(state, owner_work.tick_at_start()) {
            owner_work.note_evidence();
        }
        owner_work.finish_turn(maintenance_quiet);
    }
    // Routine-frame summaries flush on this existing turn (no new
    // wake): due windows always, trailing activity on
    // maintenance-quiet turns. Runs in both trace and production
    // modes so aggregated geometry churn never strands.
    {
        let now = Instant::now();
        let lines = if maintenance_quiet {
            state.render_frames.take_trailing(now)
        } else {
            state.render_frames.take_due(now)
        };
        for line in lines {
            log_json_at(log_path, line);
        }
    }
    TickFlow::Done
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiler_core::geometry::Rect;

    fn area(device: &str, x: i32, dpi: u32) -> MonitorArea {
        MonitorArea {
            device: device.to_owned(),
            work: Rect {
                x,
                y: 0,
                w: 800,
                h: 560,
            },
            full: Rect {
                x,
                y: 0,
                w: 800,
                h: 600,
            },
            dpi,
        }
    }

    fn identity(manufacturer: &str) -> OutputIdentity {
        OutputIdentity {
            manufacturer: Some(manufacturer.to_owned()),
            ..OutputIdentity::unknown()
        }
    }

    fn identities(device: &str, manufacturer: &str) -> HashMap<String, OutputIdentity> {
        HashMap::from([(device.to_owned(), identity(manufacturer))])
    }

    #[test]
    fn monitor_topology_identical_is_no_change() {
        let areas = vec![area("\\\\.\\DISPLAY1", 0, 96)];
        let fresh = vec![area("\\\\.\\DISPLAY1", 0, 96)];
        let previous = identities("\\\\.\\DISPLAY1", "ACME");
        let current = identities("\\\\.\\DISPLAY1", "ACME");

        assert!(!monitor_topology_changed(
            &areas, &fresh, &previous, &current
        ));
    }

    #[test]
    fn monitor_topology_dpi_only_change() {
        let areas = vec![area("\\\\.\\DISPLAY1", 0, 96)];
        let fresh = vec![area("\\\\.\\DISPLAY1", 0, 144)];
        let identities = identities("\\\\.\\DISPLAY1", "ACME");

        assert!(monitor_topology_changed(
            &areas,
            &fresh,
            &identities,
            &identities,
        ));
    }

    #[test]
    fn monitor_topology_identity_only_change() {
        let areas = vec![area("\\\\.\\DISPLAY1", 0, 96)];
        let fresh = vec![area("\\\\.\\DISPLAY1", 0, 96)];
        let previous = identities("\\\\.\\DISPLAY1", "ACME");
        let current = identities("\\\\.\\DISPLAY1", "OTHER");

        assert!(monitor_topology_changed(
            &areas, &fresh, &previous, &current
        ));
    }

    #[test]
    fn monitor_topology_removed_monitor() {
        let areas = vec![
            area("\\\\.\\DISPLAY1", 0, 96),
            area("\\\\.\\DISPLAY2", 800, 96),
        ];
        let fresh = vec![area("\\\\.\\DISPLAY1", 0, 96)];
        let previous = identities("\\\\.\\DISPLAY2", "ACME");
        let current = HashMap::new();

        assert!(monitor_topology_changed(
            &areas, &fresh, &previous, &current
        ));
    }

    #[test]
    fn monitor_topology_work_area_change() {
        let areas = vec![area("\\\\.\\DISPLAY1", 0, 96)];
        let mut fresh = vec![area("\\\\.\\DISPLAY1", 0, 96)];
        fresh[0].work.h = 520;
        let identities = identities("\\\\.\\DISPLAY1", "ACME");

        assert!(monitor_topology_changed(
            &areas,
            &fresh,
            &identities,
            &identities,
        ));
    }
}
