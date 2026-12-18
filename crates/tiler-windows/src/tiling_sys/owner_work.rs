#![forbid(unsafe_code)]
use super::*;

use super::trace::log_json_at;

/// Trace-only non-wait owner-work timing sample for one pump iteration,
/// aggregated into the bounded [`Health`] window instead of per-wake file
/// writes. Created immediately after `pump_wait` returns (so `busy_us`
/// excludes the wait plus any hook callbacks delivered inside the pump)
/// and scoped to the iteration: every `continue`/error path drops through
/// [`OwnerWorkGuard::commit_owner`] in `Drop`. `Drop` emits at most one
/// throttled outlier line via the existing infallible `log_json_at` and
/// never logs from a callback; periodic summaries flush on existing owner
/// turns through [`OwnerWorkGuard::finish_turn`]. Turns the caller marks
/// with [`OwnerWorkGuard::note_evidence`] (world-apply or rehide evidence
/// landed this turn) additionally emit one full `owner-work-turn` sample
/// per turn regardless of the outlier threshold or its throttle, so an
/// ordinary switch/reflow stall is measurable below 50 ms; quiet turns
/// never mark evidence and stay silent. Fields are closed
/// aggregates only (sequence, tick, microsecond offsets, batch counts,
/// held flag): no HWNDs, PIDs, input content, or absolute clocks. Quiet
/// short-poll iterations stay disabled and drop silently; the caller arms
/// only active wakes.
///
/// The guard holds the iteration's only `&mut Health` borrow as a plain
/// field (never `RefCell`, never shared ownership): input observations
/// route through the guard mid-turn while `state` stays freely mutable,
/// so no borrow is held across the rest of the loop.
pub(super) struct OwnerWorkGuard<'h> {
    enabled: bool,
    log_path: Option<crate::owner_log::OwnerLog>,
    seq: u64,
    tick_at_start: u64,
    start: Option<Instant>,
    border_refresh_us: u64,
    border_refresh_calls: u64,
    batch_events: u64,
    wakes: u64,
    starts: u64,
    ends: u64,
    gesture_held: bool,
    evidence: bool,
    health: Option<&'h mut Health>,
}

impl<'h> OwnerWorkGuard<'h> {
    /// Starts the non-wait clock. Timer creation, path clone, and sequence
    /// accounting happen only when `trace` holds, so default runs create
    /// no timers or log records (callers gate border
    /// timing on [`OwnerWorkGuard::timing_active`]). The guard starts
    /// disabled; the caller arms it after the wake gate. `health` is
    /// `Some` only when tracing: `None` keeps the guard fully inert.
    pub(super) fn begin(
        trace: bool,
        log_path: &crate::owner_log::OwnerLog,
        seq: u64,
        tick: u64,
        health: Option<&'h mut Health>,
    ) -> Self {
        if !trace {
            return Self {
                enabled: false,
                log_path: None,
                seq: 0,
                tick_at_start: tick,
                start: None,
                border_refresh_us: 0,
                border_refresh_calls: 0,
                batch_events: 0,
                wakes: 0,
                starts: 0,
                ends: 0,
                gesture_held: false,
                evidence: false,
                health: None,
            };
        }
        Self {
            enabled: false,
            log_path: Some(log_path.clone()),
            seq,
            tick_at_start: tick,
            start: Some(Instant::now()),
            border_refresh_us: 0,
            border_refresh_calls: 0,
            batch_events: 0,
            wakes: 0,
            starts: 0,
            ends: 0,
            gesture_held: false,
            evidence: false,
            health,
        }
    }

    /// Arms the one sample for an active wake. No-op unless tracing: quiet
    /// iterations never enable, so their `continue` drops silently.
    pub(super) fn arm(
        &mut self,
        batch_events: u64,
        wakes: u64,
        starts: u64,
        ends: u64,
        gesture_held: bool,
    ) {
        if self.health.is_none() {
            return;
        }
        self.batch_events = batch_events;
        self.wakes = wakes;
        self.starts = starts;
        self.ends = ends;
        self.gesture_held = gesture_held;
        self.evidence = false;
        // Trace-only aggregated phase timers for this turn (see
        // `trace::OwnerCost`): reset here, drained at commit. Turns
        // that never arm never activate it, so no clock runs.
        super::trace::cost_begin();
        self.enabled = true;
    }

    /// Marks this armed turn as carrying world-apply or rehide evidence,
    /// so its commit emits the full per-turn `busy_us` sample even below
    /// the outlier threshold (and after the outlier throttle). The
    /// caller computes relevance from existing turn state (tick advance,
    /// pending rehide evidence); quiet/un-armed turns never mark, so
    /// they emit nothing. No-op unless armed.
    pub(super) fn note_evidence(&mut self) {
        if self.enabled {
            self.evidence = true;
        }
    }

    /// Tick captured when this iteration's guard began (the join anchor
    /// for the per-turn sample against this turn's diag rows).
    pub(super) fn tick_at_start(&self) -> u64 {
        self.tick_at_start
    }

    /// Whether border-refresh timing should run (trace plus armed). Callers
    /// must not create an `Instant` per refresh when this is false.
    pub(super) fn timing_active(&self) -> bool {
        self.enabled
    }

    pub(super) fn add_border_refresh(&mut self, elapsed: Duration) {
        if !self.enabled {
            return;
        }
        self.border_refresh_calls = self.border_refresh_calls.saturating_add(1);
        self.border_refresh_us = self
            .border_refresh_us
            .saturating_add(elapsed.as_micros().try_into().unwrap_or(u64::MAX));
    }

    /// Records one input observation into the window; emits the immediate
    /// outlier line when the health window reports one. `snap_age_us` is
    /// `Some` only when a batch was taken this turn (owner-measured
    /// take-time age); `pump_age_us` is `Some` only when the pump
    /// published a fresh offer since the last observation (offer-time
    /// queue age, never transport). Stale ages stay `None` and can never
    /// false-alert. Dispatch/delivery-gap are last published turn
    /// samples; heartbeat/pending are last-observed values. No-op when
    /// tracing is off.
    pub(super) fn observe_input(
        &mut self,
        diag: &crate::input_handoff::InputDiag,
        snap_age_us: Option<u64>,
        pump_age_us: Option<u64>,
    ) {
        let (Some(health), Some(log_path)) = (self.health.as_mut(), self.log_path.as_ref()) else {
            return;
        };
        let sample = InputSample {
            snap_age_us,
            pump_age_us,
            dispatch_us: diag.dispatch_us,
            delivery_gap_ms: diag.delivery_gap_ms,
            heartbeat_us: diag.heartbeat_us,
            pending: diag.pending_snap,
            pump_turns: diag.turns,
        };
        if let Some(line) = health.observe_input(Instant::now(), sample) {
            log_json_at(log_path, line);
        }
    }

    /// Commits the armed owner sample into the window (measuring the
    /// pre-log exclusive span first) and disarms. Covers the suspend
    /// `continue` and any error path when reached explicitly; `Drop`
    /// covers the rest.
    fn commit_owner(&mut self) {
        if !self.enabled {
            return;
        }
        self.enabled = false;
        // Drain this turn's aggregated phase timers up front so every
        // exit (explicit finish, Drop, error) leaves the accumulator
        // inactive and reset for the next armed turn.
        let cost = super::trace::cost_take();
        let (Some(health), Some(log_path), Some(start)) =
            (self.health.as_mut(), self.log_path.as_ref(), self.start)
        else {
            return;
        };
        // `busy_us` covers owner work after the pump only. The write cost
        // of any sample itself is not included (elapsed is captured before
        // the append). Delivered callback time inside `pump_wait` is not
        // covered either; neither is the quiet stop probe (quiet
        // iterations emit no sample at all).
        let now = Instant::now();
        let busy_us: u64 = now
            .duration_since(start)
            .as_micros()
            .try_into()
            .unwrap_or(u64::MAX);
        let sample = OwnerSample {
            busy_us,
            border_refresh_us: self.border_refresh_us,
            batch_events: self.batch_events,
            wakes: self.wakes,
            starts: self.starts,
            ends: self.ends,
            gesture_held: self.gesture_held,
            seq: self.seq,
            tick_at_start: self.tick_at_start,
        };
        // Window aggregation and outlier counting always run first. An
        // evidence turn then emits its full per-turn sample regardless of
        // threshold or throttle (superseding the immediate outlier line,
        // whose `busy_us` the turn row already carries once); plain armed
        // turns keep the throttled outlier-only behavior.
        let outlier_line = health.observe_owner(now, sample);
        if self.evidence {
            // Reconciliation (see `trace::OwnerCost` for the full
            // hierarchy): the disjoint top-level slices of `busy_us`
            // are reconcile, maintenance, border, underlay, and the
            // observe/world work outside both passes; everything else
            // below is a subset of one of those slices and is never
            // added to the total. Remainders saturate at zero so a
            // timer-overhead-only overshoot reads as zero, not a
            // wrapped negative.
            let top_disjoint = cost
                .reconcile_us
                .saturating_add(cost.maintenance_us)
                .saturating_add(sample.border_refresh_us)
                .saturating_add(cost.underlay_us)
                .saturating_add(cost.observe_other_us)
                .saturating_add(cost.world_other_us);
            let cost_remainder_us = sample.busy_us.saturating_sub(top_disjoint);
            let cost_reconcile_remainder_us = cost.reconcile_us.saturating_sub(
                cost.observe_reconcile_us
                    .saturating_add(cost.world_reconcile_us),
            );
            let cost_maintenance_remainder_us = cost.maintenance_us.saturating_sub(
                cost.observe_maintenance_us
                    .saturating_add(cost.world_maintenance_us),
            );
            let cost_world_remainder_us = cost.world_us.saturating_sub(
                cost.admission_us
                    .saturating_add(cost.intent_us)
                    .saturating_add(cost.hints_us)
                    .saturating_add(cost.fullscreen_meta_us)
                    .saturating_add(cost.dispatch_us)
                    .saturating_add(cost.core_us)
                    .saturating_add(cost.snapshot_us)
                    .saturating_add(cost.apply_us)
                    .saturating_add(cost.receipt_us)
                    .saturating_add(cost.diag_us)
                    .saturating_add(cost.ack_us),
            );
            // Observe-site residual: inner total minus the site sum.
            // Each site records the same elapsed/count as its inner
            // observe span, so this is exact (site-less spans only);
            // the saturating subtractions are defensive, not load-bearing.
            let mut observe_site_us_sum: u64 = 0;
            let mut observe_site_calls_sum: u64 = 0;
            for index in 0..super::trace::ObserveSite::COUNT {
                observe_site_us_sum =
                    observe_site_us_sum.saturating_add(cost.observe_site_us[index]);
                observe_site_calls_sum =
                    observe_site_calls_sum.saturating_add(cost.observe_site_calls[index]);
            }
            let observe_unattributed_us =
                cost.observe_window_us.saturating_sub(observe_site_us_sum);
            let observe_unattributed_calls = cost
                .observe_window_apply_calls
                .saturating_add(cost.observe_window_arrival_calls)
                .saturating_sub(observe_site_calls_sum);
            // Cost fields are inserted below rather than expanding the
            // `json!` object past its recursion limit.
            let mut row = serde_json::json!({
                    "event": "owner-work-turn",
                    "seq": sample.seq,
                    "tick_at_start": sample.tick_at_start,
                    "busy_us": sample.busy_us,
                    "threshold_us": crate::input_health::OWNER_BUSY_OUTLIER_US,
                    "outlier": sample.busy_us > crate::input_health::OWNER_BUSY_OUTLIER_US,
                    "border_refresh_us": sample.border_refresh_us,
                    "border_refresh_calls": self.border_refresh_calls,
                    "batch_events": sample.batch_events,
                    "wakes": sample.wakes,
                    "starts": sample.starts,
                    "ends": sample.ends,
                    "gesture_held": sample.gesture_held,
                    "scope": crate::input_health::OWNER_SCOPE,
                    "excludes": crate::input_health::OWNER_EXCLUDES,
            });
            if let Some(obj) = row.as_object_mut() {
                // Table-driven emission: one row per field, extended
                // by appending entries (observe-site fields follow
                // the loop from `ObserveSite::NAMES`).
                let cost_fields: &[(&str, u64)] = &[
                    ("cost_reconcile_us", cost.reconcile_us),
                    ("cost_reconcile_passes", cost.reconcile_passes),
                    ("cost_maintenance_us", cost.maintenance_us),
                    ("cost_maintenance_passes", cost.maintenance_passes),
                    ("cost_observe_us", cost.observe_us),
                    ("cost_observe_passes", cost.observe_passes),
                    ("cost_observe_reconcile_us", cost.observe_reconcile_us),
                    (
                        "cost_observe_reconcile_passes",
                        cost.observe_reconcile_passes,
                    ),
                    ("cost_observe_maintenance_us", cost.observe_maintenance_us),
                    (
                        "cost_observe_maintenance_passes",
                        cost.observe_maintenance_passes,
                    ),
                    ("cost_observe_other_us", cost.observe_other_us),
                    ("cost_observe_other_passes", cost.observe_other_passes),
                    ("cost_world_us", cost.world_us),
                    ("cost_world_obs_passes", cost.world_obs_passes),
                    ("cost_world_cmd_passes", cost.world_cmd_passes),
                    ("cost_world_reconcile_us", cost.world_reconcile_us),
                    ("cost_world_reconcile_passes", cost.world_reconcile_passes),
                    ("cost_world_maintenance_us", cost.world_maintenance_us),
                    (
                        "cost_world_maintenance_passes",
                        cost.world_maintenance_passes,
                    ),
                    ("cost_world_other_us", cost.world_other_us),
                    ("cost_world_other_passes", cost.world_other_passes),
                    ("cost_admission_us", cost.admission_us),
                    ("cost_admission_calls", cost.admission_calls),
                    ("cost_baseline_us", cost.baseline_us),
                    ("cost_intent_us", cost.intent_us),
                    ("cost_intent_calls", cost.intent_calls),
                    ("cost_hints_us", cost.hints_us),
                    ("cost_hints_calls", cost.hints_calls),
                    ("cost_lane_us", cost.lane_us),
                    ("cost_lane_base_us", cost.lane_base_us),
                    ("cost_lane_frame_us", cost.lane_frame_us),
                    ("cost_fullscreen_meta_us", cost.fullscreen_meta_us),
                    ("cost_fullscreen_meta_calls", cost.fullscreen_meta_calls),
                    ("cost_apply_us", cost.apply_us),
                    ("cost_apply_calls", cost.apply_calls),
                    ("cost_hide_batch_us", cost.hide_batch_us),
                    ("cost_hide_batch_passes", cost.hide_batch_passes),
                    ("cost_hide_prepare_us", cost.hide_prepare_us),
                    ("cost_hide_gate_us", cost.hide_gate_us),
                    ("cost_hide_recheck_us", cost.hide_recheck_us),
                    ("cost_hide_finish_us", cost.hide_finish_us),
                    ("cost_underlay_us", cost.underlay_us),
                    ("cost_remainder_us", cost_remainder_us),
                    ("cost_reconcile_remainder_us", cost_reconcile_remainder_us),
                    (
                        "cost_maintenance_remainder_us",
                        cost_maintenance_remainder_us,
                    ),
                    ("cost_world_remainder_us", cost_world_remainder_us),
                    ("cost_observe_window_us", cost.observe_window_us),
                    ("cost_observe_window_apply_us", cost.observe_window_apply_us),
                    (
                        "cost_observe_window_apply_calls",
                        cost.observe_window_apply_calls,
                    ),
                    (
                        "cost_observe_window_arrival_us",
                        cost.observe_window_arrival_us,
                    ),
                    (
                        "cost_observe_window_arrival_calls",
                        cost.observe_window_arrival_calls,
                    ),
                    ("cost_intent_proof_us", cost.intent_proof_us),
                    ("cost_intent_proof_calls", cost.intent_proof_calls),
                    ("cost_intent_proof_apply_us", cost.intent_proof_apply_us),
                    (
                        "cost_intent_proof_apply_calls",
                        cost.intent_proof_apply_calls,
                    ),
                    ("cost_intent_process_us", cost.intent_process_us),
                    ("cost_intent_process_calls", cost.intent_process_calls),
                    ("cost_hide_process_us", cost.hide_process_us),
                    ("cost_hide_process_calls", cost.hide_process_calls),
                    ("cost_hide_above_us", cost.hide_above_us),
                    ("cost_hide_above_calls", cost.hide_above_calls),
                    ("cost_baseline_write_us", cost.baseline_write_us),
                    ("cost_baseline_write_calls", cost.baseline_write_calls),
                    ("cost_dispatch_us", cost.dispatch_us),
                    ("cost_dispatch_calls", cost.dispatch_calls),
                    ("cost_core_us", cost.core_us),
                    ("cost_core_calls", cost.core_calls),
                    ("cost_snapshot_us", cost.snapshot_us),
                    ("cost_snapshot_spans", cost.snapshot_spans),
                    ("cost_receipt_us", cost.receipt_us),
                    ("cost_receipt_calls", cost.receipt_calls),
                    ("cost_diag_us", cost.diag_us),
                    ("cost_diag_calls", cost.diag_calls),
                    ("cost_ack_us", cost.ack_us),
                    ("cost_ack_calls", cost.ack_calls),
                    ("cost_proc_open_us", cost.proc_open_us),
                    ("cost_proc_open_calls", cost.proc_open_calls),
                    ("cost_proc_open_apply_us", cost.proc_open_apply_us),
                    ("cost_proc_open_apply_calls", cost.proc_open_apply_calls),
                    ("cost_proc_meta_us", cost.proc_meta_us),
                    ("cost_proc_meta_calls", cost.proc_meta_calls),
                    ("cost_proc_meta_apply_us", cost.proc_meta_apply_us),
                    ("cost_proc_meta_apply_calls", cost.proc_meta_apply_calls),
                    ("cost_above_load_us", cost.above_load_us),
                    ("cost_above_load_calls", cost.above_load_calls),
                    ("cost_ledger_read_us", cost.ledger_read_us),
                    ("cost_ledger_read_calls", cost.ledger_read_calls),
                    ("cost_ledger_read_apply_us", cost.ledger_read_apply_us),
                    ("cost_ledger_read_apply_calls", cost.ledger_read_apply_calls),
                    ("cost_setpos_frame_us", cost.setpos_frame_us),
                    ("cost_setpos_frame_calls", cost.setpos_frame_calls),
                    ("cost_setpos_vis_us", cost.setpos_vis_us),
                    ("cost_setpos_vis_calls", cost.setpos_vis_calls),
                    ("cost_setpos_vis_apply_us", cost.setpos_vis_apply_us),
                    ("cost_setpos_vis_apply_calls", cost.setpos_vis_apply_calls),
                    ("cost_vis_show_us", cost.vis_show_us),
                    ("cost_vis_show_calls", cost.vis_show_calls),
                    ("cost_vis_show_apply_us", cost.vis_show_apply_us),
                    ("cost_vis_show_apply_calls", cost.vis_show_apply_calls),
                    ("cost_focus_us", cost.focus_us),
                    ("cost_focus_calls", cost.focus_calls),
                    ("cost_underlay_passes", cost.underlay_passes),
                    (
                        "cost_observe_window_unattributed_us",
                        observe_unattributed_us,
                    ),
                    (
                        "cost_observe_window_unattributed_calls",
                        observe_unattributed_calls,
                    ),
                ];
                for &(key, value) in cost_fields {
                    obj.insert(key.to_owned(), serde_json::json!(value));
                }
                for (index, name) in super::trace::ObserveSite::NAMES.iter().enumerate() {
                    obj.insert(
                        format!("cost_observe_site_{name}_us"),
                        serde_json::json!(cost.observe_site_us[index]),
                    );
                    obj.insert(
                        format!("cost_observe_site_{name}_calls"),
                        serde_json::json!(cost.observe_site_calls[index]),
                    );
                }
            }
            log_json_at(log_path, row);
        } else if let Some(line) = outlier_line {
            log_json_at(log_path, line);
        }
    }

    /// Flushes due window summaries (activity plus a full window) via the
    /// existing infallible writer. Quiet windows emit nothing.
    fn poll_due(&mut self, now: Instant) {
        let (Some(health), Some(log_path)) = (self.health.as_mut(), self.log_path.as_ref()) else {
            return;
        };
        for line in health.take_due(now) {
            log_json_at(log_path, line);
        }
    }

    /// Trailing flush for idle maintenance turns (marked lines,
    /// throttled): pending activity below the window age still emits so
    /// evidence never strands behind idle. Suppressed windows keep
    /// their data for the next due or end-of-run flush.
    fn poll_trailing(&mut self, now: Instant) {
        let (Some(health), Some(log_path)) = (self.health.as_mut(), self.log_path.as_ref()) else {
            return;
        };
        for line in health.take_trailing(now) {
            log_json_at(log_path, line);
        }
    }

    /// End-of-turn commit: records the armed owner sample, then flushes
    /// due summaries; on maintenance-quiet turns also flushes trailing
    /// activity. After this the guard drops silently.
    pub(super) fn finish_turn(&mut self, maintenance_quiet: bool) {
        self.commit_owner();
        let now = Instant::now();
        self.poll_due(now);
        if maintenance_quiet {
            self.poll_trailing(now);
        }
    }
}

impl Drop for OwnerWorkGuard<'_> {
    fn drop(&mut self) {
        self.commit_owner();
    }
}
