#![forbid(unsafe_code)]
use super::*;

// Per-turn WinEvent edge drain for the tile loop: takes the queued hook
// callbacks once, filters own-overlay events, preserves foreground HWNDs
// in delivery order for the world diff's in-flight focus tracking, and
// captures gesture START state. Nested `continue`s below stay on the
// drain loop.
pub(super) struct EdgeDrain {
    pub woke: bool,
    pub batch_total: u64,
    pub wakes: u64,
    pub starts: u64,
    pub ends: u64,
    /// Own-overlay edges filtered out of this pass (trace-counted only):
    /// the drained remainder of `batch_total` no kind counter sees, so an
    /// overlay-only batch (`woke` false, every kind zero) stays distinct
    /// from an empty batch in wake attribution.
    pub filtered_overlay: u64,
    /// Drained `EVENT_SYSTEM_FOREGROUND` HWNDs in delivery order, after the
    /// own-overlay exclusion below. The world diff resolves each against
    /// full native identity plus lifetime at apply entry; nothing here
    /// resolves identity (no pid work in the drain, never in the callback).
    pub foreground: Vec<u64>,
    /// Per-kind effective-wake counts for this pass (own-overlay filtered,
    /// post-filter only): the actual pass relation for wake attribution,
    /// distinct from the aggregate once-per-throttle counters.
    pub kind_foreground: u64,
    pub kind_visibility: u64,
    pub kind_other: u64,
    pub kind_unknown: u64,
    /// Per-event wake counts for this pass (same filtered set as above,
    /// split by exact WinEvent so mouse/location traffic never hides in
    /// `other`): foreground, show, hide, create, destroy, location, and
    /// anything outside the wake set. Bounded fixed counters, never a dump.
    pub kind_location: u64,
    pub kind_create: u64,
    pub kind_destroy: u64,
    pub kind_show: u64,
    pub kind_hide: u64,
    /// Taskbar-subtree hits that woke the loop this pass (pid-scoped
    /// Explorer traffic, validated against the taskbar subtree).
    pub taskbar: u64,
    /// Pager-relevant foreground edge this pass: any delivered foreground
    /// change, or a create/destroy/show/hide/location edge naming the last
    /// observed foreground HWND. Pure flag, no native reads: the pager gate
    /// and presentation re-evaluate on the same pump from their own cached
    /// facts.
    pub pager_edge: bool,
    /// Trace-only drained foreground edges with delivery/owner timestamps,
    /// in delivery order, parallel to [`EdgeDrain::foreground`]. Capped at
    /// [`super::observe::MAX_FOREGROUND_TRACE_EDGES`] with the excess in
    /// [`EdgeDrain::foreground_omitted`]. Empty unless tracing.
    pub foreground_detail: Vec<super::observe::ForegroundEdgeMeta>,
    /// Drained foreground edges beyond the detail cap: honest omission,
    /// never a silent loss (the production `foreground` HWNDs above still
    /// resolve in the world diff).
    pub foreground_omitted: usize,
}

/// Trace-only pump-waits reporting throttle in seconds. This is never an
/// armed wait deadline: healthy trace idle still blocks infinitely, and a
/// due throttle only emits on a naturally occurring owner turn (never a
/// diagnostic-induced wake or reconcile). The counters accumulate across
/// idle, so a delayed line loses nothing; quiet runs additionally flush one
/// final read-only summary at clean loop exit.
pub(super) const TRACE_REPORT_SECS: u64 = 2;
/// Windowless monitor fallback cadence, armed only when the owner has no
/// top-level window to receive display-change broadcasts (tray-less runs).
/// Tray-carrying runs re-read monitors on message wakes instead, so healthy
/// idle carries no timer for this either.
pub(super) const MONITOR_FALLBACK_SECS: u64 = 2;
/// Degraded directory-watch fallback cadence, armed only when a watch
/// cannot be established or breaks. Bounds stop/request/settings latency
/// while unwatched; setup retries on every fallback wake.
pub(super) const DEGRADED_POLL_MS: u64 = 100;
/// Explicit backoff after a tick that owed a hint observation but
/// entered no world tick (pause, suspension, or failed enumeration):
/// the consumed completion signal must not re-stage a zero-timeout
/// collect every pass. Armed only while results remain undrained, so
/// healthy idle after the merge carries no timer.
pub(super) const HINT_OBSERVE_BACKOFF_MS: u64 = 50;

/// Armed deadlines for one owner wait. Every field is `None`/false at
/// healthy idle (no retries, no restore, unbounded run), which selects an
/// infinite wait. Each armed entry carries its own specific reason; there
/// is no unconditional poll. Trace reporting is deliberately not a
/// member: diagnostics must never wake or reconcile the owner.
pub(super) struct OwnerDeadlines {
    pub restore_until: Option<Instant>,
    /// Bridged gesture-finish hide-ack bound (`FINISH_WAIT` past END):
    /// without it an absent ack strands the pending slot behind an idle
    /// wait. The timeout path still refuses with no drop and no actuation,
    /// so the hide-before-drop contract is unchanged; this only guarantees
    /// the service turn that observes it.
    pub pending_until: Option<Instant>,
    /// Visible-pager maintenance bound (creation-retry backoff and topmost
    /// reassert combined, armed only while overlay strips show): without it
    /// a failed creation or a covering topmost window strands with no
    /// recovery until an unrelated wake. Hidden/suppressed pagers arm
    /// nothing, so this is never a global poll.
    pub pager_maintenance_at: Option<Instant>,
    pub pager_retry_at: Option<Instant>,
    pub pager_icon_retry_at: Option<Instant>,
    /// Unproven hint retry deadline from `rows::hint_retry_at`: armed
    /// only while an eligible unproven entry awaits its bounded retry.
    /// `None` at healthy idle and while suspended or mid-gesture, so a
    /// due retry never manufactures work behind a pause.
    pub hint_retry_at: Option<Instant>,
    /// Explicit bounded backoff after an owed hint observation entered
    /// no world tick (failed enumeration): arms one bounded wait while
    /// results remain, replacing the would-be zero-timeout collect.
    /// `None` once a collect enters a tick or the results drain.
    pub hint_observe_backoff_until: Option<Instant>,
    pub gaming_due_at: Option<Instant>,
    pub monitor_due_at: Option<Instant>,
    pub run_end: Option<Instant>,
    /// Raw Input retry deadline (`CursorWake::retry_deadline`); `None`
    /// at healthy idle.
    pub raw_retry_at: Option<Instant>,
    pub degraded_poll: bool,
}

/// Deterministic owner-wait timeout cause for trace-only attribution: which
/// armed deadline selected the requested timeout. `Staged` is never produced
/// by [`owner_deadline_source`]: the caller forces it for same-thread
/// staged-work zero-timeout collects, which skip deadline selection. Order of
/// declaration matches [`OWNER_WAIT_SOURCE_ORDER`]; discriminants index
/// [`OwnerWaitCounts::src_timeouts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OwnerWaitSource {
    Staged = 0,
    Restore = 1,
    Pending = 2,
    Pager = 3,
    PagerRetry = 4,
    IconRetry = 5,
    Gaming = 6,
    Monitor = 7,
    RunEnd = 8,
    DegradedPoll = 9,
    NoneIdle = 10,
    HintRetry = 11,
    RawRetry = 12,
}

/// JSON column order for the `owner_src_timeouts` array in `pump-waits`
/// lines, parallel to [`OwnerWaitSource`] discriminants.
pub(super) const OWNER_WAIT_SOURCE_ORDER: [&str; 13] = [
    "staged",
    "restore",
    "pending",
    "pager",
    "pager-retry",
    "icon-retry",
    "gaming",
    "monitor",
    "run-end",
    "degraded-poll",
    "none",
    "hint-retry",
    "raw-retry",
];

/// Trace-only per-wait diagnostic accompanying one [`WaitWake`]: whether the
/// wait was a staged zero-timeout collect, the selected deadline source, the
/// exact requested timeout passed to the native wait, and the measured
/// elapsed time around the wait call, and whether the winning deadline was
/// already due at selection (past-due zero requests versus future
/// sub-millisecond remainders). Pure bookkeeping: never arms, wakes,
/// or actuates anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OwnerWaitDiag {
    pub staged: bool,
    /// First staged predicate that forced this wait, in the original
    /// predicate order (`None` when unstaged): a static token from the
    /// same short-circuit classification that selected the wait, never
    /// read by wait selection.
    pub staged_source: Option<&'static str>,
    pub source: OwnerWaitSource,
    pub requested_ms: u32,
    pub elapsed_ms: u64,
    pub already_due: bool,
}

/// Selected owner wait timeout from one [`OwnerDeadlines`] scan: the winning
/// cause, the whole-millisecond request, and whether the winning deadline
/// was already due at the selection timestamp (`at <= now`). Future
/// durations round up, so a non-staged zero request implies `already_due`;
/// the flag still separates overdue deadlines from conversion effects in
/// the trace attribution.
pub(super) struct OwnerTimeout {
    pub source: OwnerWaitSource,
    pub requested_ms: u32,
    pub already_due: bool,
}

/// Read-only wait-counter snapshots for one `pump-waits` line: the input
/// six-tuple `(turns, waits, work, msg, timeout, failed)` under one
/// diag-slot lock plus the renderer six-tuple `(waits, work, msg,
/// timeout, failed, acks)` from atomics. No drains, no signals: safe on
/// any natural turn and at loop exit, and incapable of waking or actuating
/// anything.
pub(super) fn pump_waits_snapshots(state: &TileLoop) -> (InputWaitSplit, RenderWaitSplit) {
    let input = match state.input_bridge.as_ref() {
        Some(bridge) => {
            let diag = bridge.channels.diag.snapshot();
            (
                diag.turns,
                diag.waits,
                diag.wait_work,
                diag.wait_msg,
                diag.wait_timeout,
                diag.wait_failed,
            )
        }
        None => (0, 0, 0, 0, 0, 0),
    };
    let render = match state.render_bridge.as_ref() {
        Some(bridge) => {
            let (waits, work, msg, timeout, failed) = bridge.channels.wait_counts();
            (waits, work, msg, timeout, failed, bridge.channels.ack_seq())
        }
        None => (0, 0, 0, 0, 0, 0),
    };
    (input, render)
}

/// Collect deadlines for one owner wait. Pager maintenance arms only when
/// unsuppressed. Pager retries arm only when eligible and the corresponding
/// resource is absent. Hint retries and backoff arm only while collection
/// is unblocked and the deadlines are still in the future.
pub(super) fn owner_deadlines(
    state: &TileLoop,
    now: Instant,
    hint_observe_backoff_until: Option<Instant>,
    gaming_due_at: Option<Instant>,
    monitor_due_at: Option<Instant>,
    run_end: Option<Instant>,
    degraded_poll: bool,
) -> OwnerDeadlines {
    // Match `pager_sync_due`. Retain overdue retries so they wake the
    // owner as soon as the pager is eligible again.
    let pager_eligible =
        state.taskbar_pager && !state.suspended && state.pager_suppress_last.is_none();
    OwnerDeadlines {
        restore_until: state.restore_wake.as_ref().map(|wake| wake.until),
        pending_until: state
            .render_bridge
            .as_ref()
            .and_then(|bridge| bridge.pending.as_ref())
            .map(|pending| pending.deadline),
        pager_maintenance_at: if state.pager_suppress_last.is_none() {
            state
                .pager_overlays
                .as_ref()
                .and_then(|overlays| overlays.maintenance_due_at())
        } else {
            None
        },
        pager_retry_at: if pager_eligible && state.pager_overlays.is_none() {
            state.pager_retry_at
        } else {
            None
        },
        pager_icon_retry_at: if pager_eligible && state.pager_icon_service.is_none() {
            state.pager_icon_retry_at
        } else {
            None
        },
        hint_retry_at: if hint_collection_blocked(state) {
            None
        } else {
            super::rows::hint_retry_at(state).filter(|at| *at > now)
        },
        hint_observe_backoff_until: if hint_collection_blocked(state) {
            None
        } else {
            hint_observe_backoff_until.filter(|until| *until > now)
        },
        gaming_due_at,
        monitor_due_at,
        run_end,
        raw_retry_at: state.cursor_wake.retry_deadline(now),
        degraded_poll,
    }
}

/// Selected owner wait timeout plus its deterministic cause: the minimum
/// over the armed deadlines (ties resolve to the earliest-listed deadline,
/// matching the previous `min` fold), or infinite at healthy idle with
/// [`OwnerWaitSource::NoneIdle`]. The degraded-poll fallback caps (never
/// extends) the wait and takes the cause only when it strictly reduces the
/// timeout. Pure (no handles, no syscalls): unit-testable. Future durations
/// round UP to whole milliseconds (a sub-millisecond remainder requests
/// 1 ms, never 0); already-due deadlines request 0 and unarmed stays
/// `u32::MAX`. At most 1 ms of conversion quantization: no cadence,
/// backoff, or contract changes.
pub(super) fn owner_deadline_source(now: Instant, deadlines: &OwnerDeadlines) -> OwnerTimeout {
    let mut earliest: Option<Instant> = None;
    let mut source = OwnerWaitSource::NoneIdle;
    let mut push = |at: Option<Instant>, candidate: OwnerWaitSource| {
        if let Some(at) = at {
            let replace = match earliest {
                None => true,
                // Strict: ties keep the earliest-listed deadline.
                Some(prev) => at < prev,
            };
            if replace {
                earliest = Some(at);
                source = candidate;
            }
        }
    };
    push(deadlines.restore_until, OwnerWaitSource::Restore);
    push(deadlines.pending_until, OwnerWaitSource::Pending);
    push(deadlines.pager_maintenance_at, OwnerWaitSource::Pager);
    push(deadlines.pager_retry_at, OwnerWaitSource::PagerRetry);
    push(deadlines.pager_icon_retry_at, OwnerWaitSource::IconRetry);
    push(deadlines.hint_retry_at, OwnerWaitSource::HintRetry);
    push(
        deadlines.hint_observe_backoff_until,
        OwnerWaitSource::HintRetry,
    );
    push(deadlines.raw_retry_at, OwnerWaitSource::RawRetry);
    push(deadlines.gaming_due_at, OwnerWaitSource::Gaming);
    push(deadlines.monitor_due_at, OwnerWaitSource::Monitor);
    push(deadlines.run_end, OwnerWaitSource::RunEnd);
    let already_due = earliest.is_some_and(|at| at <= now);
    let mut timeout = match earliest {
        None => u32::MAX,
        Some(at) => at
            .saturating_duration_since(now)
            .as_nanos()
            .div_ceil(1_000_000)
            .min(u128::from(u32::MAX)) as u32,
    };
    if deadlines.degraded_poll && (DEGRADED_POLL_MS as u32) < timeout {
        timeout = DEGRADED_POLL_MS as u32;
        source = OwnerWaitSource::DegradedPoll;
    }
    OwnerTimeout {
        source,
        requested_ms: timeout,
        already_due,
    }
}

/// Deterministic clean-loop-exit cause for the single `loop-exit` trace
/// line: exact-owner stop file first, then the tray Stop pick, then a
/// latched terminal stop (confirmed session end / `WM_QUIT` / console
/// control, passed as its bounded token), then the bounded-run
/// deadline. Matches the loop-head evaluation order so the logged cause
/// is exactly the branch the loop would take. Pure (unit-testable): the
/// loop evaluates the live predicates and logs the returned cause
/// before returning. No log content beyond the cause token (no paths,
/// ids, or window content).
#[must_use]
pub(super) fn loop_exit_cause(
    file_stop: bool,
    tray_stop: bool,
    session_stop: Option<&'static str>,
    expired: bool,
) -> Option<&'static str> {
    if file_stop {
        Some("stop-file")
    } else if tray_stop {
        Some("tray-stop")
    } else if let Some(cause) = session_stop {
        Some(cause)
    } else if expired {
        Some("deadline")
    } else {
        None
    }
}

/// Whether a managed gesture with START capture currently holds the
/// loop. Retained for the wake-attribution trace (`gesture_open`) and
/// route precondition assertions; it no longer arms a periodic sampling
/// deadline - Raw Input, location and END wakes drive preview sampling.
pub(super) fn gesture_sampling_open(state: &TileLoop) -> bool {
    state
        .active
        .iter()
        .any(|hwnd| state.managed.contains(hwnd) && state.gesture_before.contains_key(hwnd))
}

/// Cheap drag candidate identity (`0` = none): the gesture identity of
/// the refresh's mover set when it holds exactly one member. Movers are
/// counted exactly as the refresh counts them (active, managed, PRE
/// capture) *before* any binding or refusal filter, so two managed
/// candidates - one bound, one not - yield `0`, never the bound one's
/// identity. Pure table reads only: no native identity, tag, or topology
/// probe ever runs here. Tick gates use this solely to compare against
/// the armed identity and disarm on mismatch; arming itself happens
/// once per refresh after the exact lifetime/scope/observation proof,
/// so no gesture can demand registration for a member the refresh
/// would refuse.
#[must_use]
pub(super) fn drag_candidate_gid(state: &TileLoop) -> u64 {
    let mut candidate: Option<u64> = None;
    for hwnd in &state.active {
        if !state.managed.contains(hwnd) || !state.gesture_before.contains_key(hwnd) {
            continue;
        }
        if candidate.is_some() {
            return 0;
        }
        candidate = Some(*hwnd);
    }
    candidate
        .and_then(|hwnd| state.gesture_seq.get(&hwnd).copied())
        .unwrap_or(0)
}

/// Same-thread staged-work probe for the pre-wait skip: tray stop, toggle,
/// and select picks plus pager clicks are staged on this thread during
/// message dispatch, so a peek right after the pre-drain sees everything
/// the wait would otherwise strand. Brief mutex takes, never waits; all
/// peeks are non-draining (the intake and tick dispatch drain once below).
/// First staged tray leg as a static token: a terminal stop or tray
/// pick wins before the pager-click peek, short-circuiting exactly as
/// the original boolean probe did. `None` when neither leg is staged.
pub(super) fn tray_staged_source(
    state: &TileLoop,
    tray: &Option<crate::tray_sys::TrayOwner>,
) -> Option<&'static str> {
    // A latched terminal stop staged during the pre-drain (confirmed
    // session end / quit dispatched there) must skip the blocking wait
    // exactly like a staged tray pick: no new wake is owed to a signal
    // already consumed, and the loop head exits on the next pass.
    if crate::tray_sys::terminal_stop_requested()
        || tray.as_ref().is_some_and(|t| t.stop_requested())
        || tray.as_ref().is_some_and(|t| t.has_toggle_request())
        || tray.as_ref().is_some_and(|t| t.has_select_request())
    {
        return Some("tray-pick");
    }
    if state
        .pager_clicks
        .lock()
        .map(|slot| slot.is_some())
        .unwrap_or(false)
    {
        return Some("pager-click");
    }
    None
}

/// Single short-circuit staged classification at wait entry (with the
/// B3 hint legs): the first predicate, in the original wait-predicate
/// order, that forced the staged zero-timeout collect. Later
/// predicates never run once a leg hits, so wait selection pays
/// exactly the peeks the boolean predicate paid. The caller derives
/// `staged` from `is_some()`; the label itself is trace attribution
/// only. The hint-result leg replaces
/// the `pager-sync` leg when an observation is owed and collectable
/// (eligible turn, results remain, no backoff armed): the consumed
/// completion signal must drive one zero-timeout collect into the tick
/// instead of stranding behind the next unrelated wake. The
/// hint-retry leg stages only a due unproven retry (`hint_retry_at`
/// already reached, no backoff armed) so the tick re-offers on this
/// turn; a future deadline never stages (it arms the wait instead)
/// and a past-due deadline stages exactly once because the consuming
/// refresh clears or re-arms it. Both legs refuse while suspended or
/// mid-gesture: undrained results stay parked in the worker until an
/// eligible turn. `now` is the caller's single sampled wait instant,
/// shared with deadline selection so a deadline expiring between the
/// staged read and the deadline read cannot fall out of both.
pub(super) fn staged_source_with_hint(
    state: &TileLoop,
    tray: &Option<crate::tray_sys::TrayOwner>,
    pre_messages: bool,
    areas: &[MonitorArea],
    hint_observe_backoff_until: Option<Instant>,
    now: Instant,
) -> Option<&'static str> {
    if pre_messages {
        return Some("pre-messages");
    }
    if crate::tray_sys::landmark_pending() {
        return Some("landmark");
    }
    if super::observe::hook_edges_pending() {
        return Some("hook-edges");
    }
    if let Some(tray_source) = tray_staged_source(state, tray) {
        return Some(tray_source);
    }
    if !hint_collection_blocked(state) {
        if hint_collect_due(state, now, hint_observe_backoff_until) {
            return Some("hint-results");
        }
        if hint_retry_due(state, now, hint_observe_backoff_until) {
            return Some("hint-retry");
        }
    }
    if super::pager_host::pager_sync_pending(state, areas, now) {
        return Some("pager-sync");
    }
    None
}

/// Whether hint collection must refuse this turn: suspended, or any
/// managed window still active (mid-gesture). Stronger than
/// `gesture_sampling_open` (which also needs START capture): a
/// capture-less active gesture still pauses the tick, so results and
/// retries must park behind it instead of zero-collect spinning.
#[must_use]
pub(super) fn hint_collection_blocked(state: &TileLoop) -> bool {
    state.suspended || state.active.iter().any(|hwnd| state.managed.contains(hwnd))
}

/// Whether undrained hint results may collect this turn: results
/// remain, the turn is eligible (not suspended, no active gesture),
/// and no enumeration-failure backoff is still armed. Pure table reads.
#[must_use]
pub(super) fn hint_collect_due(
    state: &TileLoop,
    now: Instant,
    backoff_until: Option<Instant>,
) -> bool {
    !hint_collection_blocked(state)
        && !backoff_until.is_some_and(|until| until > now)
        && state
            .hint_worker
            .as_ref()
            .is_some_and(|worker| worker.has_results())
}

/// Whether an unproven hint retry may stage now: due at `now` and no
/// enumeration-failure backoff still armed. Delegates the deadline to
/// `rows::hint_retry_at`; a future deadline never stages, and a due
/// retry behind an active backoff waits for the bounded backoff wait
/// instead of zero-collect spinning on repeated enum failure.
#[must_use]
pub(super) fn hint_retry_due(
    state: &TileLoop,
    now: Instant,
    backoff_until: Option<Instant>,
) -> bool {
    !backoff_until.is_some_and(|until| until > now)
        && super::rows::hint_retry_at(state).is_some_and(|at| at <= now)
}

pub(super) fn drain_hook_edges(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    log_path: &crate::owner_log::OwnerLog,
) -> EdgeDrain {
    // Consuming-drain boundary: `run_loop` promoted the per-run
    // location inbox into the owner queue immediately before this
    // call, so this turn observes those edges through the existing
    // queue seam. No promotion happens here or in any generic pump,
    // and never between writes inside a tick; the take below empties
    // the queue before any apply runs, so promoted edges cannot trip
    // the hook-pending guard mid-batch.
    // Trace-only pending-edge peek before the consuming take below: exact
    // kinds joined to managed tokens/classes with no drain and no gate
    // effect. Own-overlay HWNDs are filtered at drain, not here, so the
    // peek never decides what wakes.
    if state.trace && super::observe::hook_edges_pending() {
        let (rows, omitted) = super::observe::pending_edge_rows(
            |hwnd, snapshot| {
                // Latest visible observation, not retained membership: a
                // just-revealed token can match while this is still false.
                let managed = state.managed.contains(&hwnd);
                let views: Vec<super::observe::MemberJoinView<'_>> = state
                    .member_tokens
                    .iter()
                    .filter(|(key, _)| key.hwnd == hwnd)
                    .map(|(key, token)| super::observe::MemberJoinView {
                        hwnd: key.hwnd,
                        pid: key.pid,
                        token: token.as_str(),
                        stored_tag: state.member_tags.get(key).map(String::as_str),
                    })
                    .collect();
                let (token, reason) = super::observe::join_delivery_token(hwnd, snapshot, &views);
                (managed, token, reason)
            },
            |hwnd| {
                let class = super::observe::class_of(hwnd as isize as HWND);
                (!class.is_empty()).then_some(class)
            },
        );
        if !rows.is_empty() {
            super::trace::log_json_at(
                log_path,
                serde_json::json!({
                    "event": "pending-edges",
                    "tick": state.tick,
                    "edges": rows,
                    "omitted": omitted,
                }),
            );
        }
    }
    let events = hook_queue()
        .lock()
        .map(|mut queue| std::mem::take(&mut *queue))
        .unwrap_or_default();
    // Main queue drain: hook callbacks queued on this thread. No pid work
    // here; Explorer scoping lives in the separate taskbar queue below.
    let mut woke = false;
    // Trace-only batch breakdown for the owner-work sample; default
    // runs skip the counting.
    let ow_batch_total: u64 = if state.trace { events.len() as u64 } else { 0 };
    let mut ow_wakes: u64 = 0;
    let mut ow_starts: u64 = 0;
    let mut ow_ends: u64 = 0;
    let mut filtered_overlay: u64 = 0;
    let mut foreground: Vec<u64> = Vec::new();
    let mut kind_foreground: u64 = 0;
    let mut kind_visibility: u64 = 0;
    let mut kind_other: u64 = 0;
    let mut kind_unknown: u64 = 0;
    let mut kind_location: u64 = 0;
    let mut kind_create: u64 = 0;
    let mut kind_destroy: u64 = 0;
    let mut kind_show: u64 = 0;
    let mut kind_hide: u64 = 0;
    // Trace-only owner-drain timestamp shared by every foreground edge this
    // pass: the observation moment joining callback delivery
    // (`queued_mono_ms`) to apply-entry resolution below.
    let drain_mono_ms = super::trace::log_mono_ms();
    let mut foreground_detail: Vec<super::observe::ForegroundEdgeMeta> = Vec::new();
    let mut foreground_omitted: usize = 0;
    let mut pager_edge: bool = false;
    for event in events {
        match event {
            HookEvent::Wake(edge) => {
                let raw = edge.hwnd;
                // Own overlay events never wake the loop: no repeated
                // full reconcile off our own move/paint/show.
                if owned_overlay_hwnd(state, RenderCarrier::Border) == Some(raw as u64)
                    || owned_overlay_hwnd(state, RenderCarrier::Underlay) == Some(raw as u64)
                    || owned_overlay_hwnd(state, RenderCarrier::Preview) == Some(raw as u64)
                {
                    if state.trace {
                        filtered_overlay = filtered_overlay.saturating_add(1);
                    }
                    continue;
                }
                woke = true;
                // Pager edge: any genuine foreground change, or a
                // create/destroy/show/hide/location edge naming the last
                // observed foreground. Pure flag (the gate re-reads its own
                // cover, content rides the applied reply); no identity work
                // or native read happens in the drain.
                if edge.cause == super::observe::HookCause::Foreground
                    || (state.last_foreground != 0
                        && raw as u64 == state.last_foreground
                        && matches!(
                            edge.event,
                            EVENT_OBJECT_LOCATIONCHANGE
                                | EVENT_OBJECT_CREATE
                                | EVENT_OBJECT_DESTROY
                                | EVENT_OBJECT_SHOW
                                | EVENT_OBJECT_HIDE
                        ))
                {
                    pager_edge = true;
                }
                match edge.cause {
                    super::observe::HookCause::Foreground => {
                        kind_foreground = kind_foreground.saturating_add(1);
                    }
                    super::observe::HookCause::Visibility => {
                        kind_visibility = kind_visibility.saturating_add(1);
                    }
                    super::observe::HookCause::Other => {
                        kind_other = kind_other.saturating_add(1);
                    }
                    super::observe::HookCause::Unknown => {
                        kind_unknown = kind_unknown.saturating_add(1);
                    }
                }
                // Exact-event split for the same filtered set: LOCATION
                // (mouse/location concern), create/destroy, and show/hide
                // stay distinct instead of folding into `other`. Gate
                // vocabulary above is unchanged; this only attributes.
                match edge.event {
                    EVENT_OBJECT_LOCATIONCHANGE => {
                        kind_location = kind_location.saturating_add(1);
                    }
                    EVENT_OBJECT_CREATE => {
                        kind_create = kind_create.saturating_add(1);
                    }
                    EVENT_OBJECT_DESTROY => {
                        kind_destroy = kind_destroy.saturating_add(1);
                    }
                    EVENT_OBJECT_SHOW => {
                        kind_show = kind_show.saturating_add(1);
                    }
                    EVENT_OBJECT_HIDE => {
                        kind_hide = kind_hide.saturating_add(1);
                    }
                    _ => {}
                }
                // Preserve the foreground edge for event-driven in-flight
                // focus: the world diff resolves it against full native
                // identity plus lifetime at apply entry, distinguishing the
                // product's own landing from a genuine competitor. The
                // production `wake_cause` classification decides here, and
                // the own-overlay exclusion above applies first, so our own
                // border/underlay/paint events never arm in-flight.
                if edge.cause == super::observe::HookCause::Foreground && raw > 0 {
                    foreground.push(raw as u64);
                    if state.trace {
                        if foreground_detail.len() < super::observe::MAX_FOREGROUND_TRACE_EDGES {
                            foreground_detail.push(super::observe::ForegroundEdgeMeta {
                                hwnd: raw as u64,
                                event_ms: edge.time,
                                thread: edge.thread,
                                queued_mono_ms: edge.queued_mono_ms,
                                drain_mono_ms,
                                delivery: edge.delivery.clone(),
                            });
                        } else {
                            foreground_omitted = foreground_omitted.saturating_add(1);
                        }
                    }
                }
                if state.trace {
                    ow_wakes += 1;
                }
            }
            HookEvent::MoveSizeStart(raw, start_seq) => {
                if owned_overlay_hwnd(state, RenderCarrier::Border) == Some(raw as u64)
                    || owned_overlay_hwnd(state, RenderCarrier::Underlay) == Some(raw as u64)
                    || owned_overlay_hwnd(state, RenderCarrier::Preview) == Some(raw as u64)
                {
                    if state.trace {
                        filtered_overlay = filtered_overlay.saturating_add(1);
                    }
                    continue;
                }
                woke = true;
                if state.trace {
                    ow_starts += 1;
                }
                let hwnd = raw as u64;
                // Shared START capture (Esc snapshot, PRE frame,
                // identity fence); see `capture_gesture_start`. The
                // single post-loop drain below latches edges for
                // both held and just-ended gestures.
                capture_gesture_start(state, me, hwnd, start_seq);
                state.active.insert(hwnd);
                // Move-vs-resize classification, sampled once at START
                // (the WinEvent itself does not distinguish). Hung or
                // unreadable windows classify Unknown: never a trigger.
                // The probe carries the single sample's facts (cursor
                // point, raw hit or failing stage, PRE rect captured
                // above) so an Unknown attributes without re-probing.
                // No HWND, titles, or identity: tokens and geometry only.
                let probe = classify_move_size_start(hwnd);
                state.move_kind.insert(hwnd, probe.kind);
                log_json_at(
                    log_path,
                    serde_json::json!({
                        "event": "move-kind",
                        "tick": state.tick,
                        "window": state
                            .gesture_preview_start
                            .get(&hwnd)
                            .map(|start| start.token.clone()),
                        "gesture_id": state.gesture_seq.get(&hwnd).copied(),
                        "kind": match probe.kind {
                            MoveSizeKind::Move => "move",
                            MoveSizeKind::Resize => "resize",
                            MoveSizeKind::Unknown => "unknown",
                        },
                        "probe": match probe.probe {
                            crate::group_underlay::MoveSizeProbe::CursorUnavailable => "cursor-unavailable",
                            crate::group_underlay::MoveSizeProbe::HitTestUnavailable => "hit-test-unavailable",
                            crate::group_underlay::MoveSizeProbe::Hit(_) => "hit",
                        },
                        "hit": match probe.probe {
                            crate::group_underlay::MoveSizeProbe::Hit(raw) => serde_json::json!(raw),
                            _ => serde_json::Value::Null,
                        },
                        "cursor": probe.cursor.map(|(x, y)| [x, y]),
                        "start_rect": state.gesture_before.get(&hwnd).map(|r| [r.x, r.y, r.w, r.h]),
                    }),
                );
                // START-time pointer for the preview zero gate: a
                // title click with no pointer movement never shows.
                // A failed or out-of-bounds read fails closed to no
                // preview (the refresh hides on `no-start`); the
                // normalized sample also keeps every later ingress
                // carrying it inside report bounds.
                if let Some(point) = super::observation::sample_cursor() {
                    state.gesture_start_cursor.insert(hwnd, point);
                } else {
                    state.gesture_start_cursor.remove(&hwnd);
                }
            }
            HookEvent::MoveSizeEnd(raw, cursor, end_seq) => {
                if owned_overlay_hwnd(state, RenderCarrier::Border) == Some(raw as u64)
                    || owned_overlay_hwnd(state, RenderCarrier::Underlay) == Some(raw as u64)
                    || owned_overlay_hwnd(state, RenderCarrier::Preview) == Some(raw as u64)
                {
                    if state.trace {
                        filtered_overlay = filtered_overlay.saturating_add(1);
                    }
                    continue;
                }
                woke = true;
                if state.trace {
                    ow_ends += 1;
                }
                let hwnd = raw as u64;
                // Release cursor carried from the WinEvent callback,
                // never re-read later. Normalized like every other
                // sample (a missing or out-of-bounds capture fails
                // closed to no-change for moves at settle time), so
                // drop any stale entry rather than carrying it forward.
                // A stashed terminal built from these facts always
                // validates, so it can never wedge later reports.
                match super::observation::normalize_cursor(cursor) {
                    Some(point) => {
                        state.gesture_end_cursor.insert(hwnd, point);
                    }
                    None => {
                        state.gesture_end_cursor.remove(&hwnd);
                    }
                }
                // END-time Esc sequence, first END stands: the drain
                // latches ended gestures only against this snapshot,
                // never against a later counter read.
                if let std::collections::hash_map::Entry::Vacant(e) =
                    state.gesture_end_seq.entry(hwnd)
                {
                    e.insert(end_seq);
                }
                state.active.remove(&hwnd);
                // The START-sampled move/size kind travels to settle:
                // `gesture_tick` reads and clears it exactly once per
                // END, so caption-started moves survive a system
                // rescale (mixed-DPI WM_DPICHANGED) that rect
                // comparison alone would misread as a user resize.
                // Preview and underlay keep reading the held entry
                // until settle runs later this same turn.
            }
        }
    }
    // Taskbar-scope invalidation: the pid-scoped hooks deliver Explorer-only
    // create/destroy/show/hide/location traffic here, so game and app
    // windows never appear. Each surviving edge is validated against the
    // taskbar window subtree (bar itself or a bounded ancestor chain);
    // ordinary File Explorer traffic never matches, and unreadable or
    // destroyed handles fail conservatively to stale. While suspended no
    // filter work runs at all: any batch or coalesced overflow only retains
    // the dirty flag for resume, so gaming owns no taskbar work. Bounded
    // live reads, no logging, no sync work.
    let (taskbar_batch, taskbar_overflowed) = crate::ffi::take_taskbar_events();
    if taskbar_overflowed {
        state.pager_taskbar_dirty = true;
    }
    let mut taskbar_hits: u64 = 0;
    if state.suspended {
        if !taskbar_batch.is_empty() {
            state.pager_taskbar_dirty = true;
        }
    } else {
        for event in taskbar_batch {
            if !super::observe::window_edge_wakes(event.event, event.id_object) {
                continue;
            }
            if super::pager_host::taskbar_subtree_hit(event.hwnd) {
                state.pager_taskbar_dirty = true;
                taskbar_hits += 1;
                break;
            }
        }
    }
    if taskbar_hits > 0 {
        woke = true;
        if state.trace {
            ow_wakes += taskbar_hits;
        }
    }
    // Diagnostic-only journey capture (trace opt-in only): recording on
    // this natural turn, never a wake/gate/focus/memory/core input (`woke`
    // untouched). Rows carry the sampled command sequence plus core
    // revision at delivery alongside the drain-time pair: all explicitly
    // sampled, never proof of generation-time order. Array order is
    // callback order. `omitted` folds queue overflow plus the emission
    // cap, so dropped rows never masquerade as full evidence.
    if state.trace && super::observe::switch_diag_enabled() {
        let switch_edges = super::observe::take_switch_edges();
        let queue_dropped = super::observe::take_journey_dropped();
        if !switch_edges.is_empty() || queue_dropped > 0 {
            let drain_mono_ms = super::trace::log_mono_ms();
            let drain_command_seq = state.world.next_command_seq().saturating_sub(1);
            let drain_core_revision = state.world.engine().state_revision();
            let observed_foreground_at_drain = crate::ffi::foreground_window();
            let total = switch_edges.len();
            let mut rows = Vec::with_capacity(total.min(super::observe::MAX_SWITCH_TRACE_EDGES));
            for edge in switch_edges
                .iter()
                .take(super::observe::MAX_SWITCH_TRACE_EDGES)
            {
                rows.push(serde_json::json!({
                    "kind": super::observe::switch_kind_str(edge.event),
                    "hwnd": edge.hwnd,
                    "source_pid": edge.source_pid,
                    "source_tid": edge.source_tid,
                    "event_thread": edge.thread,
                    "event_time": edge.time,
                    "queued_mono_ms": edge.queued_mono_ms,
                    "drain_mono_ms": drain_mono_ms,
                    "observed_foreground_at_delivery": edge.observed_foreground_at_delivery,
                    "observed_foreground_at_drain": observed_foreground_at_drain,
                    "observed_command_seq_at_delivery": edge.observed_command_seq_at_delivery,
                    "observed_core_revision_at_delivery": edge.observed_core_revision_at_delivery,
                    "drain_command_seq": drain_command_seq,
                    "drain_core_revision": drain_core_revision,
                }));
            }
            let omitted = queue_dropped.saturating_add(total.saturating_sub(rows.len()) as u64);
            super::trace::log_json_at(
                log_path,
                serde_json::json!({
                    "event": "switch-journey",
                    "tick": state.tick,
                    "edges": rows,
                    "omitted": omitted,
                    "drain_command_seq": drain_command_seq,
                    "drain_core_revision": drain_core_revision,
                    "ordering": "sampled-published-not-order-proof",
                    "scope": "trace-only-diagnostic",
                }),
            );
        }
    }
    EdgeDrain {
        woke,
        batch_total: ow_batch_total,
        wakes: ow_wakes,
        starts: ow_starts,
        ends: ow_ends,
        filtered_overlay,
        foreground,
        kind_foreground,
        kind_visibility,
        kind_other,
        kind_unknown,
        kind_location,
        kind_create,
        kind_destroy,
        kind_show,
        kind_hide,
        taskbar: taskbar_hits,
        pager_edge,
        foreground_detail,
        foreground_omitted,
    }
}

/// Whether any drained foreground edge this pass forces singleton cuts:
/// presses never merge across a focus change drained in the same turn.
/// The kind count covers a transition to null foreground (HWND 0), which
/// increments `kind_foreground` but carries no foreground row, detail
/// row, or omission.
#[must_use]
pub(super) fn foreground_drained(drain: &EdgeDrain) -> bool {
    drain.kind_foreground != 0
        || !drain.foreground.is_empty()
        || !drain.foreground_detail.is_empty()
        || drain.foreground_omitted != 0
}

/// Whether to omit one trace-only wake-attribution detail row as filtered
/// empty-message detail: unstaged message-only wait with no retained
/// effective hook evidence. The raw own-overlay-only batch count is
/// ignored. A filtered row means no retained wake detail, not proof of no
/// owner work.
#[must_use]
pub(super) fn suppress_wake_detail(
    wait: super::observe::WaitWake,
    diag: &OwnerWaitDiag,
    drain: &EdgeDrain,
) -> bool {
    if diag.staged || diag.already_due {
        return false;
    }
    if !(wait.message && !wait.input && !wait.ack && !wait.notify && !wait.timeout && !wait.failed)
    {
        return false;
    }
    if drain.woke {
        return false;
    }
    if drain.wakes != 0 || drain.starts != 0 || drain.ends != 0 || drain.taskbar != 0 {
        return false;
    }
    if drain.kind_foreground != 0
        || drain.kind_visibility != 0
        || drain.kind_other != 0
        || drain.kind_unknown != 0
        || drain.kind_location != 0
        || drain.kind_create != 0
        || drain.kind_destroy != 0
        || drain.kind_show != 0
        || drain.kind_hide != 0
    {
        return false;
    }
    if !drain.foreground.is_empty()
        || !drain.foreground_detail.is_empty()
        || drain.foreground_omitted != 0
    {
        return false;
    }
    true
}

/// Trace-only per-pass wake attribution: what woke this pass, on this
/// pass. The wait return cause set (input/ack/message/notify/timeout/
/// failed flags plus the selected deadline source and its requested vs
/// elapsed time) rides alongside the drained hook-kind counts and the
/// bounded correlated foreground rows, so a later leg can join the actual
/// waker to the pass instead of an aggregate once-per-throttle summary. A
/// cause set only: several flags may hold at once and no single waker is
/// claimed. Commands are attributed by tick: the `world-apply` row for the
/// same tick carries the consumed command kind. Trace-gated by the caller;
/// reads member tables and at most [`super::observe::MAX_FOREGROUND_TRACE_ROWS`]
/// native class names, never drains, arms, or actuates anything.
pub(super) fn log_wake_attribution(
    state: &TileLoop,
    wait: super::observe::WaitWake,
    diag: OwnerWaitDiag,
    drain: &EdgeDrain,
    log_path: &crate::owner_log::OwnerLog,
) {
    let rows: Vec<serde_json::Value> = drain
        .foreground_detail
        .iter()
        .take(super::observe::MAX_FOREGROUND_TRACE_ROWS)
        .map(|meta| {
            let managed = state.managed.contains(&meta.hwnd);
            let views: Vec<super::observe::MemberJoinView<'_>> = state
                .member_tokens
                .iter()
                .filter(|(key, _)| key.hwnd == meta.hwnd)
                .map(|(key, token)| super::observe::MemberJoinView {
                    hwnd: key.hwnd,
                    pid: key.pid,
                    token: token.as_str(),
                    stored_tag: state.member_tags.get(key).map(String::as_str),
                })
                .collect();
            let (token, reason) =
                super::observe::join_delivery_token(meta.hwnd, &meta.delivery, &views);
            let class = super::observe::class_of(meta.hwnd as isize as HWND);
            let mut row = serde_json::json!({
                "managed": managed,
                "token": token,
                "join": reason,
                "delivery": meta.delivery.as_str(),
                "tagged": meta.delivery.has_tag(),
                "event_ms": meta.event_ms,
                "thread": meta.thread,
                "queued_mono_ms": meta.queued_mono_ms,
                "drain_mono_ms": meta.drain_mono_ms,
            });
            if class.is_empty() {
                row["class"] = serde_json::Value::Null;
            } else {
                row["class"] = serde_json::Value::from(class);
            }
            row
        })
        .collect();
    let omitted = drain
        .foreground_detail
        .len()
        .saturating_sub(rows.len())
        .saturating_add(drain.foreground_omitted);
    let source = OWNER_WAIT_SOURCE_ORDER
        .get(diag.source as usize)
        .copied()
        .unwrap_or("unknown");
    super::trace::log_json_at(
        log_path,
        serde_json::json!({
            "event": "wake-attribution",
            "tick": state.tick,
            "staged": diag.staged,
            "staged_source": diag.staged_source,
            "pager_revision_pending": (diag.staged_source == Some("pager-sync"))
                .then(|| super::pager_host::pager_revision_pending(state)),
            "gesture_open": gesture_sampling_open(state),
            "wait_source": source,
            "requested_ms": diag.requested_ms,
            "elapsed_ms": diag.elapsed_ms,
            "already_due": diag.already_due,
            "drain_woke": drain.woke,
            "batch_total": drain.batch_total,
            "filtered_overlay": drain.filtered_overlay,
            "woke": {
                "input": wait.input,
                "ack": wait.ack,
                "message": wait.message,
                "notify": wait.notify,
                "timeout": wait.timeout,
                "failed": wait.failed,
            },
            "hook_kinds": {
                "foreground": drain.kind_foreground,
                "visibility": drain.kind_visibility,
                "other": drain.kind_other,
                "unknown": drain.kind_unknown,
                "location": drain.kind_location,
                "create": drain.kind_create,
                "destroy": drain.kind_destroy,
                "show": drain.kind_show,
                "hide": drain.kind_hide,
                "taskbar": drain.taskbar,
            },
            "foreground": rows,
            "foreground_omitted": omitted,
        }),
    );
}

#[cfg(test)]
mod edge_kind_tests {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_LOCATIONCHANGE,
        EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND,
    };

    /// Exact-event wake attribution stays distinct: LOCATION (mouse/location
    /// concern), create, destroy, show, and hide never fold into one
    /// `other` bucket. Gate vocabulary (`foreground`/`visibility`/
    /// `other`) is unchanged; this only attributes.
    #[test]
    fn drain_counts_exact_events_distinctly() {
        use super::super::observe::{DeliverySnapshot, HookEvent, WakeEdge, hook_queue};
        use super::drain_hook_edges;
        let mut state = super::super::rmax03_adapter_tests::test_state();
        state.trace = false;
        if let Ok(mut queue) = hook_queue().lock() {
            queue.clear();
        }
        let push = |hwnd: isize, event: u32| {
            if let Ok(mut queue) = hook_queue().lock() {
                queue.push(HookEvent::Wake(WakeEdge::test_with_event(
                    hwnd,
                    event,
                    DeliverySnapshot::Unknown,
                )));
            }
        };
        push(11, EVENT_SYSTEM_FOREGROUND);
        push(12, EVENT_OBJECT_SHOW);
        push(13, EVENT_OBJECT_HIDE);
        push(14, EVENT_OBJECT_CREATE);
        push(15, EVENT_OBJECT_DESTROY);
        push(16, EVENT_OBJECT_LOCATIONCHANGE);
        let me = crate::model::ProcessIdentity {
            pid: 9999,
            process_creation: "test-creation".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        };
        let log = state.log_path.clone();
        let drain = drain_hook_edges(&mut state, &me, &log);
        assert!(drain.woke);
        assert_eq!(drain.kind_foreground, 1);
        assert_eq!(drain.kind_show, 1);
        assert_eq!(drain.kind_hide, 1);
        assert_eq!(drain.kind_create, 1);
        assert_eq!(drain.kind_destroy, 1);
        assert_eq!(drain.kind_location, 1);
        // Gate vocabulary unchanged: show/hide ride visibility, the
        // create/destroy/location topology rides other.
        assert_eq!(drain.kind_visibility, 2);
        assert_eq!(drain.kind_other, 3);
        assert_eq!(drain.kind_unknown, 0);
        // Only foreground HWNDs arm the in-flight join.
        assert_eq!(drain.foreground, vec![11u64]);
    }

    /// Null-foreground transition: a foreground edge naming HWND 0
    /// increments the kind count but carries no foreground row, detail
    /// row, or omission, yet still forces singleton cuts so non-null
    /// raw stamps split instead of merging across the drain.
    #[test]
    fn null_foreground_drain_splits_same_stamp_entries() {
        use super::super::observe::{DeliverySnapshot, HookEvent, WakeEdge, hook_queue};
        use super::drain_hook_edges;
        use super::foreground_drained;
        let mut state = super::super::rmax03_adapter_tests::test_state();
        state.trace = false;
        if let Ok(mut queue) = hook_queue().lock() {
            queue.clear();
        }
        if let Ok(mut queue) = hook_queue().lock() {
            queue.push(HookEvent::Wake(WakeEdge::test_with_event(
                0,
                EVENT_SYSTEM_FOREGROUND,
                DeliverySnapshot::Unknown,
            )));
        }
        let me = crate::model::ProcessIdentity {
            pid: 9999,
            process_creation: "test-creation".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        };
        let log = state.log_path.clone();
        let drain = drain_hook_edges(&mut state, &me, &log);
        assert_eq!(drain.kind_foreground, 1);
        assert!(drain.foreground.is_empty());
        assert!(drain.foreground_detail.is_empty());
        assert_eq!(drain.foreground_omitted, 0);
        assert!(foreground_drained(&drain));
        let entry = |index: u8| {
            crate::snapkey::QueuedSnapEvent::Workspace(crate::snapkey::QueuedWorkspaceIntent {
                op: crate::snapkey::WorkspaceOp::Select,
                index,
                follow: false,
                edge: crate::snapkey::SnapEdge::Down,
                origin: None,
                consumed: true,
                announce: true,
                stamp: crate::snapkey::PressStamp {
                    hwnd: 101,
                    epoch: 0,
                },
                tick: std::time::Instant::now(),
            })
        };
        let cuts = super::super::fifo::split_cuts(
            vec![entry(1), entry(2)],
            foreground_drained(&drain),
            false,
        );
        assert_eq!(
            cuts.len(),
            2,
            "null-foreground drain must split same-stamp entries"
        );
        assert!(cuts.iter().all(|cut| cut.len() == 1));
        // Control: an empty drain merges the same entries into one cut.
        let empty = drain_hook_edges(&mut state, &me, &log);
        assert_eq!(empty.kind_foreground, 0);
        assert!(!foreground_drained(&empty));
        let cuts = super::super::fifo::split_cuts(
            vec![entry(1), entry(2)],
            foreground_drained(&empty),
            false,
        );
        assert_eq!(cuts.len(), 1, "same stamps merge without a drained edge");
        assert_eq!(cuts[0].len(), 2);
    }

    /// Cross-thread location promotion: a producer thread (the
    /// dedicated-pump role) dispatches into the per-run sink inbox
    /// and hands off over a channel while still alive; the owner
    /// thread then promotes and drains through the existing queue
    /// seam. The inboxed edge stays invisible to the non-consuming
    /// pending guard (the apply-batch `real_hook_pending`) until
    /// promotion. Foreground-cover locations (managed or not) dirty
    /// the pager edge; other locations wake without it. The owner's
    /// own write echo can therefore never abort sibling writes
    /// mid-batch.
    #[test]
    fn stashed_location_promotes_only_at_drain() {
        use super::super::observe::{LocationEventSink, hook_edges_pending, hook_queue};
        use super::drain_hook_edges;
        use crate::ffi::WinEventSink as _;
        let mut state = super::super::rmax03_adapter_tests::test_state();
        state.trace = false;
        state.last_foreground = 77;
        if let Ok(mut queue) = hook_queue().lock() {
            queue.clear();
        }
        let wake =
            std::sync::Arc::new(crate::ffi::create_auto_reset_event().expect("wake event created"));
        let sink = std::sync::Arc::new(LocationEventSink::new(std::sync::Arc::clone(&wake), false));
        let me = crate::model::ProcessIdentity {
            pid: 9999,
            process_creation: "test-creation".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        };
        let log = state.log_path.clone();
        // Synchronized cross-thread handoff: the producer dispatches
        // on its own thread, reports over the channel, then stays
        // parked alive until the owner releases it after the drain.
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let producer_sink: std::sync::Arc<dyn crate::ffi::WinEventSink> = sink.clone();
        let producer = std::thread::spawn(move || {
            producer_sink.on_win_event(crate::ffi::WinEvent {
                event: EVENT_OBJECT_LOCATIONCHANGE,
                hwnd: 77,
                id_object: 0,
                thread: 11,
                time: 12,
            });
            done_tx.send(()).expect("producer handoff");
            release_rx.recv().expect("owner release");
        });
        done_rx.recv().expect("producer inboxed its edge");
        assert!(
            crate::ffi::event_signaled(&wake),
            "location wake is signaled at inbox time"
        );
        assert!(
            !hook_edges_pending(),
            "inboxed edge must not trip the mid-batch pending guard"
        );
        // Owner promotion point (run_loop promotes here, right before
        // the consuming drain), then the real drain counts it.
        assert_eq!(sink.promote_inbox(), 1);
        let drain = drain_hook_edges(&mut state, &me, &log);
        assert!(drain.woke);
        assert_eq!(drain.kind_location, 1);
        assert!(drain.pager_edge, "foreground-cover location dirties pager");
        assert!(!hook_edges_pending(), "drain consumed the promoted edge");
        release_tx.send(()).expect("release producer");
        producer.join().expect("producer thread");
        // Unmanaged/non-foreground location: same wake+drain, no pager.
        sink.on_win_event(crate::ffi::WinEvent {
            event: EVENT_OBJECT_LOCATIONCHANGE,
            hwnd: 78,
            id_object: 0,
            thread: 11,
            time: 13,
        });
        assert!(!hook_edges_pending());
        assert_eq!(sink.promote_inbox(), 1);
        let drain = drain_hook_edges(&mut state, &me, &log);
        assert!(drain.woke);
        assert_eq!(drain.kind_location, 1);
        assert!(!drain.pager_edge);
    }

    /// Cross-thread visibility promotion (mirrors location): a
    /// producer thread (the dedicated-pump role) dispatches SHOW/HIDE
    /// into the per-run sink inbox and hands off over a channel while
    /// still alive; the owner thread then promotes and drains through
    /// the existing queue seam. The inboxed edges stay invisible to
    /// the non-consuming pending guard until promotion, so a
    /// side-thread visibility edge (including the owner's own hide
    /// echo) can never abort sibling writes mid-batch. The owner feed
    /// meanwhile drops SHOW/HIDE without queueing (owner-sink test in
    /// `observe`), so no owner dispatch ever sees them mid-apply.
    #[test]
    fn stashed_visibility_promotes_only_at_drain() {
        use super::super::observe::{VisibilityEventSink, hook_edges_pending, hook_queue};
        use super::drain_hook_edges;
        use crate::ffi::WinEventSink as _;
        let mut state = super::super::rmax03_adapter_tests::test_state();
        state.trace = false;
        state.last_foreground = 77;
        if let Ok(mut queue) = hook_queue().lock() {
            queue.clear();
        }
        let wake =
            std::sync::Arc::new(crate::ffi::create_auto_reset_event().expect("wake event created"));
        let sink = std::sync::Arc::new(VisibilityEventSink::new(
            std::sync::Arc::clone(&wake),
            false,
        ));
        let me = crate::model::ProcessIdentity {
            pid: 9999,
            process_creation: "test-creation".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        };
        let log = state.log_path.clone();
        // Synchronized cross-thread handoff: the producer dispatches
        // on its own thread, reports over the channel, then stays
        // parked alive until the owner releases it after the drain.
        // (Generation is sink-owned in production and here: the
        // cross-thread bumps land on the shared sink counter.)
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let producer_sink: std::sync::Arc<dyn crate::ffi::WinEventSink> = sink.clone();
        let producer = std::thread::spawn(move || {
            producer_sink.on_win_event(crate::ffi::WinEvent {
                event: EVENT_OBJECT_HIDE,
                hwnd: 77,
                id_object: 0,
                thread: 11,
                time: 12,
            });
            producer_sink.on_win_event(crate::ffi::WinEvent {
                event: EVENT_OBJECT_SHOW,
                hwnd: 77,
                id_object: 0,
                thread: 11,
                time: 13,
            });
            done_tx.send(()).expect("producer handoff");
            release_rx.recv().expect("owner release");
        });
        done_rx.recv().expect("producer inboxed its edges");
        assert!(
            crate::ffi::event_signaled(&wake),
            "visibility wake is signaled at inbox time"
        );
        // The pending check survives the consumed wake: the outer
        // loop tests `has_pending_edges` (not the shared wake) before
        // selecting an infinite wait, so a wake already consumed by
        // this turn's settlement cannot strand the private inbox.
        assert!(
            sink.has_pending_edges(),
            "pending inbox after producer dispatch"
        );
        assert!(
            !hook_edges_pending(),
            "inboxed visibility must not trip the mid-batch pending guard"
        );
        assert_eq!(
            sink.generation(),
            2,
            "sink generation is shared across the producer/owner threads"
        );
        // Owner promotion point (run_loop promotes here, right before
        // the consuming drain), then the real drain counts both edges
        // distinctly and dirties the pager gate (foreground cover).
        assert_eq!(sink.promote_inbox(), 2);
        let drain = drain_hook_edges(&mut state, &me, &log);
        assert!(drain.woke);
        assert_eq!(drain.kind_visibility, 2);
        assert_eq!(drain.kind_show, 1);
        assert_eq!(drain.kind_hide, 1);
        assert_eq!(
            drain.kind_foreground, 0,
            "visibility never arms foreground join"
        );
        assert!(
            drain.pager_edge,
            "foreground-cover visibility dirties pager"
        );
        assert!(!hook_edges_pending(), "drain consumed the promoted edges");
        release_tx.send(()).expect("release producer");
        producer.join().expect("producer thread");
        // Unmanaged/non-foreground visibility: same wake+drain, no pager.
        sink.on_win_event(crate::ffi::WinEvent {
            event: EVENT_OBJECT_SHOW,
            hwnd: 78,
            id_object: 0,
            thread: 11,
            time: 14,
        });
        assert!(!hook_edges_pending());
        assert_eq!(sink.promote_inbox(), 1);
        let drain = drain_hook_edges(&mut state, &me, &log);
        assert!(drain.woke);
        assert_eq!(drain.kind_visibility, 1);
        assert_eq!(drain.kind_show, 1);
        assert!(!drain.pager_edge);
        if let Ok(mut queue) = hook_queue().lock() {
            queue.clear();
        }
    }

    /// Trace-only journey capture is recording-only: the drain logs one
    /// `switch-journey` row per edge in callback order without waking,
    /// gating, or touching foreground/core state. Delivery rows carry the
    /// sampled command sequence plus core revision; the drain pair rides
    /// alongside, never substituted.
    #[test]
    fn switch_drain_records_without_waking() {
        use super::super::observe::{
            SwitchEdge, hook_queue, publish_journey_snapshot, push_switch, set_switch_diag_enabled,
            take_journey_dropped, take_switch_edges,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_SWITCHEND, EVENT_SYSTEM_SWITCHSTART,
        };
        static SWITCH_LOG_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        use super::drain_hook_edges;
        let mut state = super::super::rmax03_adapter_tests::test_state();
        state.trace = true;
        // The shared harness points at the NUL sink (no log-byte asserts);
        // this test reroutes to a temp file for its reporting assertions.
        let seq = SWITCH_LOG_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "tiler-switch-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            seq
        ));
        std::fs::create_dir_all(&dir).expect("switch log dir");
        let log_path = dir.join("run.log");
        state.log_path = crate::owner_log::OwnerLog::proof_at(&log_path);
        let log = state.log_path.clone();
        if let Ok(mut queue) = hook_queue().lock() {
            queue.clear();
        }
        assert!(take_switch_edges().is_empty());
        assert_eq!(take_journey_dropped(), 0);
        // Direct push (no native reads): the push path itself is ungated;
        // the callback gate and the drain log are what the flag controls.
        // Delivery snapshots are crafted here; the callback-sampling path
        // is covered in `observe::switch_tests`.
        for (hwnd, event, time, delivery_seq, delivery_rev) in [
            (71u64, EVENT_SYSTEM_SWITCHSTART, 31u32, 41u64, 7u64),
            (71u64, EVENT_SYSTEM_FOREGROUND, 32u32, 41u64, 7u64),
            (72u64, EVENT_SYSTEM_SWITCHEND, 33u32, 42u64, 8u64),
        ] {
            push_switch(SwitchEdge {
                hwnd,
                event,
                source_pid: 501,
                source_tid: 502,
                thread: 5,
                time,
                queued_mono_ms: 100,
                observed_foreground_at_delivery: 70,
                observed_command_seq_at_delivery: delivery_seq,
                observed_core_revision_at_delivery: delivery_rev,
            });
        }
        publish_journey_snapshot(0, 0);
        set_switch_diag_enabled(true);
        let me = crate::model::ProcessIdentity {
            pid: 9999,
            process_creation: "test-creation".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        };
        let drain_command_seq = state.world.next_command_seq().saturating_sub(1);
        let drain_core_revision = state.world.engine().state_revision();
        let drain = drain_hook_edges(&mut state, &me, &log);
        set_switch_diag_enabled(false);
        // Recording only: no wake, no foreground arming, no hook counts.
        assert!(!drain.woke);
        assert!(drain.foreground.is_empty());
        assert!(drain.foreground_detail.is_empty());
        assert_eq!(drain.wakes, 0);
        assert_eq!(drain.kind_foreground, 0);
        assert!(take_switch_edges().is_empty());
        state.log_path.shutdown();
        let text = std::fs::read_to_string(&log_path).unwrap_or_default();
        let line = text
            .lines()
            .find(|line| line.contains("\"event\":\"switch-journey\""))
            .expect("switch-journey line logged");
        for token in [
            "\"kind\":\"switchstart\"",
            "\"kind\":\"foreground\"",
            "\"kind\":\"switchend\"",
            "\"hwnd\":71",
            "\"hwnd\":72",
            "\"source_pid\":501",
            "\"source_tid\":502",
            "\"event_thread\":5",
            "\"event_time\":31",
            "\"observed_foreground_at_delivery\":70",
            "\"observed_foreground_at_drain\":",
            "\"observed_command_seq_at_delivery\":41",
            "\"observed_command_seq_at_delivery\":42",
            "\"observed_core_revision_at_delivery\":7",
            "\"observed_core_revision_at_delivery\":8",
            "\"ordering\":\"sampled-published-not-order-proof\"",
            "\"scope\":\"trace-only-diagnostic\"",
        ] {
            assert!(line.contains(token), "missing {token}: {line}");
        }
        assert!(
            line.contains(&format!("\"drain_command_seq\":{drain_command_seq}")),
            "drain seq alongside delivery, never substituted: {line}"
        );
        assert!(
            line.contains(&format!("\"drain_core_revision\":{drain_core_revision}")),
            "drain revision alongside delivery, never substituted: {line}"
        );
        // Callback order survives: switchstart, foreground, switchend.
        let kinds: Vec<&str> = ["switchstart", "foreground", "switchend"].to_vec();
        let mut cursor = 0;
        for kind in kinds {
            let token = format!("\"kind\":\"{kind}\"");
            let next = line[cursor..]
                .find(&token)
                .unwrap_or_else(|| panic!("missing {token}: {line}"));
            cursor += next + token.len();
        }
    }

    /// Omission accounting: queue overflow plus the emission cap fold into
    /// one honest `omitted`, never masquerading as full evidence.
    #[test]
    fn switch_drain_omitted_counts_overflow_and_cap() {
        use super::super::observe::{
            MAX_JOURNEY_QUEUE, MAX_SWITCH_TRACE_EDGES, SwitchEdge, hook_queue, push_switch,
            set_switch_diag_enabled, take_journey_dropped, take_switch_edges,
        };
        use super::drain_hook_edges;
        use windows_sys::Win32::UI::WindowsAndMessaging::EVENT_SYSTEM_SWITCHEND;
        static SWITCH_OMIT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let mut state = super::super::rmax03_adapter_tests::test_state();
        state.trace = true;
        let seq = SWITCH_OMIT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "tiler-switch-omit-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            seq
        ));
        std::fs::create_dir_all(&dir).expect("switch omit log dir");
        let log_path = dir.join("run.log");
        state.log_path = crate::owner_log::OwnerLog::proof_at(&log_path);
        let log = state.log_path.clone();
        if let Ok(mut queue) = hook_queue().lock() {
            queue.clear();
        }
        assert!(take_switch_edges().is_empty());
        assert_eq!(take_journey_dropped(), 0);
        for hwnd in 0..(MAX_JOURNEY_QUEUE as u64 + 7) {
            push_switch(SwitchEdge {
                hwnd,
                event: EVENT_SYSTEM_SWITCHEND,
                source_pid: 0,
                source_tid: 0,
                thread: 0,
                time: 0,
                queued_mono_ms: 0,
                observed_foreground_at_delivery: 0,
                observed_command_seq_at_delivery: 0,
                observed_core_revision_at_delivery: 0,
            });
        }
        set_switch_diag_enabled(true);
        let me = crate::model::ProcessIdentity {
            pid: 9999,
            process_creation: "test-creation".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        };
        let drain = drain_hook_edges(&mut state, &me, &log);
        set_switch_diag_enabled(false);
        assert!(!drain.woke);
        assert!(take_switch_edges().is_empty());
        let expected = 7 + (MAX_JOURNEY_QUEUE - MAX_SWITCH_TRACE_EDGES) as u64;
        state.log_path.shutdown();
        let text = std::fs::read_to_string(&log_path).unwrap_or_default();
        let line = text
            .lines()
            .find(|line| line.contains("\"event\":\"switch-journey\""))
            .expect("switch-journey line logged");
        assert!(
            line.contains(&format!("\"omitted\":{expected}")),
            "overflow plus cap fold into omitted: {line}"
        );
    }

    /// Disabled (default) capture drains nothing and logs nothing:
    /// no hook installed, no callback work, no drain work.
    #[test]
    fn switch_drain_disabled_logs_nothing() {
        use super::super::observe::{
            SwitchEdge, push_switch, take_journey_dropped, take_switch_edges,
        };
        use super::drain_hook_edges;
        use windows_sys::Win32::UI::WindowsAndMessaging::EVENT_SYSTEM_SWITCHEND;
        let mut state = super::super::rmax03_adapter_tests::test_state();
        state.trace = true;
        assert!(take_switch_edges().is_empty());
        assert_eq!(take_journey_dropped(), 0);
        push_switch(SwitchEdge {
            hwnd: 81,
            event: EVENT_SYSTEM_SWITCHEND,
            source_pid: 0,
            source_tid: 0,
            thread: 0,
            time: 0,
            queued_mono_ms: 0,
            observed_foreground_at_delivery: 0,
            observed_command_seq_at_delivery: 0,
            observed_core_revision_at_delivery: 0,
        });
        // Flag off (default): the drain must not consume or report.
        let me = crate::model::ProcessIdentity {
            pid: 9999,
            process_creation: "test-creation".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        };
        let log = state.log_path.clone();
        let drain = drain_hook_edges(&mut state, &me, &log);
        assert!(!drain.woke);
        // Stale disabled edges stay queued (never consumed while off), so
        // clear explicitly to leave no residue for other tests.
        assert_eq!(take_switch_edges().len(), 1);
        assert_eq!(take_journey_dropped(), 0);
        assert!(take_switch_edges().is_empty());
        state.log_path.shutdown();
        let text =
            std::fs::read_to_string(log.reported_path().as_ref().unwrap()).unwrap_or_default();
        assert!(
            !text.contains("switch-journey"),
            "disabled must not log: {text}"
        );
    }
}
