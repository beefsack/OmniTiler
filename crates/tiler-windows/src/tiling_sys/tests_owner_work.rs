#![forbid(unsafe_code)]
use super::{OwnerWorkGuard, hide_border, hide_underlay};
use crate::input_health::Health;
use std::time::{Duration, Instant};

fn temp_log(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "tiler-owner-work-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_file(&path);
    path
}

fn log_lines(path: &std::path::Path) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines().map(|line| line.to_owned()).collect()
}

#[test]
fn hidden_hide_dedupes_identical_repeats_but_keeps_first_and_reason_change() {
    let log_path = temp_log("hide-dedup");
    let mut state = super::rmax03_adapter_tests::test_state();
    state.log_path = crate::owner_log::OwnerLog::proof_at(&log_path);
    state.trace = true;
    // First hide logs (proof scripts need the first hide, not repeats).
    hide_border(&mut state, "idle");
    hide_underlay(&mut state, "idle");
    // Identical already-hidden repeats stay silent, even when tracing.
    hide_border(&mut state, "idle");
    hide_underlay(&mut state, "idle");
    hide_border(&mut state, "idle");
    hide_underlay(&mut state, "idle");
    // Reason changes still log.
    hide_border(&mut state, "suspended");
    hide_underlay(&mut state, "suspended");
    state.log_path.shutdown();
    let lines = log_lines(&log_path);
    let _ = std::fs::remove_file(&log_path);
    let borders: Vec<&String> = lines
        .iter()
        .filter(|line| line.contains("active-border"))
        .collect();
    let underlays: Vec<&String> = lines
        .iter()
        .filter(|line| line.contains("group-underlay"))
        .collect();
    assert_eq!(borders.len(), 2, "first + reason change: {lines:?}");
    assert_eq!(underlays.len(), 2, "first + reason change: {lines:?}");
    assert!(borders[0].contains("\"reason\":\"idle\""), "{lines:?}");
    assert!(borders[1].contains("\"reason\":\"suspended\""), "{lines:?}");
    assert!(underlays[0].contains("\"reason\":\"idle\""), "{lines:?}");
    assert!(
        underlays[1].contains("\"reason\":\"suspended\""),
        "{lines:?}"
    );
}

#[test]
fn owner_work_guard_stays_silent_when_trace_disabled_or_quiet() {
    // Trace-disabled: arm is a no-op and no file appears.
    let log_path = temp_log("disabled");
    {
        let mut guard =
            OwnerWorkGuard::begin(false, &crate::owner_log::OwnerLog::disabled(), 0, 7, None);
        guard.arm(3, 1, 1, 1, true);
        guard.add_border_refresh(Duration::from_micros(5));
    }
    assert!(
        !log_path.exists(),
        "trace-disabled guard must not touch the log"
    );
    // Quiet trace (never armed): drops silently with no lines.
    let log_path = temp_log("quiet");
    {
        let mut health = Health::new();
        let owner = crate::owner_log::OwnerLog::proof_at(&log_path);
        let _guard = OwnerWorkGuard::begin(true, &owner, 0, 7, Some(&mut health));
        owner.shutdown();
        assert_eq!(log_lines(&log_path).len(), 0);
    }
    assert_eq!(log_lines(&log_path).len(), 0);
    let _ = std::fs::remove_file(&log_path);
}

#[test]
fn owner_work_guard_aggregates_instead_of_per_wake_writes() {
    // Armed samples aggregate into the window with no per-wake file
    // line; the early-return path still commits exactly once via RAII.
    let log_path = temp_log("aggregate");
    let mut health = Health::new();
    let owner = crate::owner_log::OwnerLog::proof_at(&log_path);
    {
        let mut guard = OwnerWorkGuard::begin(true, &owner, 4, 9, Some(&mut health));
        assert!(
            !guard.timing_active(),
            "guard starts disarmed so quiet paths stay silent"
        );
        guard.arm(3, 1, 1, 1, true);
        assert!(guard.timing_active());
        guard.add_border_refresh(Duration::from_micros(12));
        guard.add_border_refresh(Duration::from_micros(8));
        guard.finish_turn(false);
    }
    {
        // Early exit without `finish_turn`: `Drop` still commits.
        let mut guard = OwnerWorkGuard::begin(true, &owner, 5, 10, Some(&mut health));
        guard.arm(1, 0, 1, 0, false);
    }
    owner.shutdown();
    assert_eq!(
        log_lines(&log_path).len(),
        0,
        "non-outlier samples write nothing per wake"
    );
    let _ = std::fs::remove_file(&log_path);
    let lines = health.take_end_of_run(Instant::now());
    assert_eq!(lines.len(), 1, "{lines:?}");
    let summary = &lines[0];
    assert_eq!(summary["event"], "owner-work-summary");
    assert_eq!(summary["samples"], 2, "explicit plus Drop-path commit");
    assert_eq!(summary["border_refresh_max_us"], 20);
    assert_eq!(summary["batch_events_total"], 4);
    assert_eq!(summary["outliers"], 0);
    assert_eq!(summary["scope"], crate::input_health::OWNER_SCOPE);
    for banned in ["hwnd", "pid", "exe", "title", "token"] {
        assert!(
            !summary.to_string().to_lowercase().contains(banned),
            "no identity in {summary}"
        );
    }
}

#[test]
fn owner_work_guard_outlier_is_immediate_and_counted_in_summary() {
    // A slow turn logs one immediate outlier; the summary still
    // carries the outlier total (immediate records keep window data).
    let log_path = temp_log("outlier");
    let mut health = Health::new();
    let owner = crate::owner_log::OwnerLog::proof_at(&log_path);
    {
        let mut guard = OwnerWorkGuard::begin(true, &owner, 6, 11, Some(&mut health));
        guard.arm(2, 1, 0, 0, false);
        std::thread::sleep(Duration::from_millis(60));
        guard.finish_turn(false);
    }
    owner.shutdown();
    let lines = log_lines(&log_path);
    let _ = std::fs::remove_file(&log_path);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let outlier: serde_json::Value = serde_json::from_str(&lines[0]).expect("outlier parses");
    assert_eq!(outlier["event"], "owner-work-outlier");
    assert_eq!(outlier["seq"], 6);
    assert_eq!(outlier["tick_at_start"], 11);
    assert!(
        outlier["busy_us"].as_u64().unwrap_or(0) > crate::input_health::OWNER_BUSY_OUTLIER_US,
        "{outlier}"
    );
    assert_eq!(outlier["stream_outliers_total"], 1);
    let trailing = health.take_end_of_run(Instant::now());
    assert_eq!(trailing.len(), 1);
    assert_eq!(trailing[0]["event"], "owner-work-summary");
    assert_eq!(trailing[0]["samples"], 1);
    assert_eq!(trailing[0]["outliers"], 1, "summary keeps the total");
}

#[test]
fn owner_work_guard_emits_turn_sample_only_with_evidence() {
    // Evidence turns emit one full per-turn `busy_us` sample even below
    // the outlier threshold; armed turns without evidence stay silent
    // below threshold; an evidence outlier carries the turn row once
    // (no separate outlier line) while the window still counts it.
    let log_path = temp_log("turn-sample");
    let mut health = Health::new();
    let owner = crate::owner_log::OwnerLog::proof_at(&log_path);
    {
        let mut guard = OwnerWorkGuard::begin(true, &owner, 21, 31, Some(&mut health));
        guard.arm(2, 1, 0, 0, false);
        guard.note_evidence();
        guard.finish_turn(false);
    }
    {
        let mut guard = OwnerWorkGuard::begin(true, &owner, 22, 32, Some(&mut health));
        guard.arm(0, 0, 0, 0, false);
        guard.finish_turn(false);
    }
    {
        let mut guard = OwnerWorkGuard::begin(true, &owner, 23, 33, Some(&mut health));
        guard.arm(2, 1, 0, 0, false);
        guard.note_evidence();
        std::thread::sleep(Duration::from_millis(60));
        guard.finish_turn(false);
    }
    owner.shutdown();
    let lines = log_lines(&log_path);
    let _ = std::fs::remove_file(&log_path);
    assert_eq!(lines.len(), 2, "evidence turns only: {lines:?}");
    let first: serde_json::Value = serde_json::from_str(&lines[0]).expect("turn parses");
    assert_eq!(first["event"], "owner-work-turn");
    assert_eq!(first["seq"], 21);
    assert_eq!(first["tick_at_start"], 31);
    assert_eq!(first["outlier"], serde_json::json!(false));
    assert!(first["busy_us"].as_u64().is_some(), "{first}");
    assert_eq!(first["scope"], crate::input_health::OWNER_SCOPE);
    let second: serde_json::Value = serde_json::from_str(&lines[1]).expect("turn parses");
    assert_eq!(second["event"], "owner-work-turn");
    assert_eq!(second["seq"], 23);
    assert_eq!(second["tick_at_start"], 33);
    assert_eq!(second["outlier"], serde_json::json!(true));
    assert!(
        second["busy_us"].as_u64().unwrap_or(0) > crate::input_health::OWNER_BUSY_OUTLIER_US,
        "{second}"
    );
    let trailing = health.take_end_of_run(Instant::now());
    assert_eq!(trailing.len(), 1);
    assert_eq!(trailing[0]["samples"], 3, "every armed turn aggregates");
    assert_eq!(trailing[0]["outliers"], 1, "evidence outlier still counted");
}

#[test]
fn owner_work_turn_carries_reconciled_cost_fields() {
    // One armed evidence turn with a reconcile pass (observe + world
    // slices inside it) and a maintenance pass (observe inside it):
    // the emitted row carries the pass counts, the context splits, and
    // saturating remainders derived from the same numbers.
    let log_path = temp_log("cost-turn");
    let mut health = Health::new();
    let owner = crate::owner_log::OwnerLog::proof_at(&log_path);
    {
        let mut guard = OwnerWorkGuard::begin(true, &owner, 31, 41, Some(&mut health));
        guard.arm(1, 1, 0, 0, false);
        {
            let _reconcile = super::trace::cost_span(super::trace::CostBucket::Reconcile);
            {
                let _observe = super::trace::cost_span(super::trace::CostBucket::Observe);
                std::thread::sleep(Duration::from_millis(2));
            }
            {
                let _world = super::trace::cost_span(super::trace::CostBucket::WorldObs);
            }
        }
        {
            let _maintenance = super::trace::cost_span(super::trace::CostBucket::Maintenance);
            {
                let _observe = super::trace::cost_span(super::trace::CostBucket::Observe);
            }
        }
        {
            // Finer split: world children and apply subsets in one
            // armed turn, plus border/underlay counts and one
            // attributed observe site enclosing its inner span.
            {
                let _span = super::trace::cost_span(super::trace::CostBucket::Dispatch);
            }
            {
                let _span = super::trace::cost_span(super::trace::CostBucket::Core);
            }
            {
                let _span = super::trace::cost_span(super::trace::CostBucket::Snapshot);
            }
            {
                let _span = super::trace::cost_span(super::trace::CostBucket::Receipt);
            }
            {
                let _span = super::trace::cost_span(super::trace::CostBucket::Diag);
            }
            {
                let _span = super::trace::cost_span(super::trace::CostBucket::Ack);
            }
            for bucket in [
                super::trace::CostBucket::Admission,
                super::trace::CostBucket::Intent,
                super::trace::CostBucket::Hints,
                super::trace::CostBucket::FullscreenMeta,
            ] {
                let _span = super::trace::cost_span(bucket);
            }
            {
                let _apply = super::trace::cost_span(super::trace::CostBucket::Apply);
                {
                    let _span = super::trace::cost_span(super::trace::CostBucket::ProcOpen);
                }
                {
                    let _span = super::trace::cost_span(super::trace::CostBucket::ProcMeta);
                }
                {
                    let _span = super::trace::cost_span(super::trace::CostBucket::LedgerRead);
                }
                {
                    let _span = super::trace::cost_span(super::trace::CostBucket::SetPosVis);
                }
                {
                    let _span = super::trace::cost_span(super::trace::CostBucket::VisShow);
                }
                {
                    let _span = super::trace::cost_span(super::trace::CostBucket::SetPosFrame);
                }
                {
                    let _span = super::trace::cost_span(super::trace::CostBucket::ApplyFocus);
                }
                {
                    let _span = super::trace::cost_span(super::trace::CostBucket::AboveLoad);
                }
            }
        }
        {
            let _underlay = super::trace::cost_span(super::trace::CostBucket::Underlay);
        }
        guard.add_border_refresh(Duration::from_micros(5));
        {
            // One span per call carries total + legacy arrival
            // context + its distinct named site.
            let _inner = super::trace::cost_observe_span(super::trace::ObserveSite::Arrival);
        }
        {
            let _inner = super::trace::cost_observe_span(super::trace::ObserveSite::Presentation);
        }
        guard.note_evidence();
        guard.finish_turn(false);
    }
    owner.shutdown();
    let lines = log_lines(&log_path);
    let _ = std::fs::remove_file(&log_path);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let row: serde_json::Value = serde_json::from_str(&lines[0]).expect("turn parses");
    assert_eq!(row["event"], "owner-work-turn");
    assert_eq!(row["cost_reconcile_passes"], 1, "{row}");
    assert_eq!(row["cost_maintenance_passes"], 1, "{row}");
    assert_eq!(row["cost_observe_passes"], 2, "{row}");
    assert_eq!(row["cost_observe_reconcile_passes"], 1, "{row}");
    assert_eq!(row["cost_observe_maintenance_passes"], 1, "{row}");
    assert_eq!(row["cost_observe_other_passes"], 0, "{row}");
    assert_eq!(row["cost_world_reconcile_passes"], 1, "{row}");
    assert_eq!(row["cost_world_obs_passes"], 1, "{row}");
    let busy = row["busy_us"].as_u64().expect("busy present");
    let reconcile = row["cost_reconcile_us"].as_u64().expect("cost present");
    let observe_rec = row["cost_observe_reconcile_us"]
        .as_u64()
        .expect("cost present");
    let world_rec = row["cost_world_reconcile_us"]
        .as_u64()
        .expect("cost present");
    assert!(busy >= reconcile, "pass slice inside turn total: {row}");
    assert_eq!(
        row["cost_reconcile_remainder_us"].as_u64(),
        Some(reconcile.saturating_sub(observe_rec.saturating_add(world_rec))),
        "{row}"
    );
    for key in [
        "cost_admission_calls",
        "cost_intent_calls",
        "cost_hints_calls",
        "cost_fullscreen_meta_calls",
        "cost_apply_calls",
    ] {
        assert_eq!(row[key].as_u64(), Some(1), "count {key}: {row}");
    }
    for key in [
        "cost_remainder_us",
        "cost_maintenance_remainder_us",
        "cost_world_remainder_us",
        "cost_apply_us",
        "cost_hide_batch_us",
        "cost_underlay_us",
        "cost_underlay_passes",
        "border_refresh_calls",
        "cost_observe_window_apply_calls",
        "cost_observe_window_arrival_calls",
        "cost_intent_proof_calls",
        "cost_intent_process_calls",
        "cost_hide_process_calls",
        "cost_hide_above_calls",
        "cost_baseline_write_calls",
        "cost_dispatch_calls",
        "cost_core_calls",
        "cost_snapshot_spans",
        "cost_receipt_calls",
        "cost_diag_calls",
        "cost_ack_calls",
        "cost_proc_open_calls",
        "cost_proc_open_apply_calls",
        "cost_proc_meta_calls",
        "cost_proc_meta_apply_calls",
        "cost_above_load_calls",
        "cost_ledger_read_calls",
        "cost_ledger_read_apply_calls",
        "cost_setpos_frame_calls",
        "cost_setpos_vis_calls",
        "cost_setpos_vis_apply_calls",
        "cost_vis_show_calls",
        "cost_vis_show_apply_calls",
        "cost_focus_calls",
        "cost_observe_window_unattributed_calls",
        "cost_observe_window_arrival_calls",
        "cost_observe_site_presentation_calls",
        "cost_observe_site_apply_prim_calls",
        "cost_observe_site_apply_prim_hidden_calls",
        "cost_observe_site_readback_calls",
        "cost_observe_site_probe_calls",
        "cost_observe_site_drag_preview_calls",
        "cost_observe_site_border_refresh_calls",
        "cost_observe_site_group_underlay_calls",
    ] {
        assert!(row[key].as_u64().is_some(), "missing {key}: {row}");
    }
    assert_eq!(row["cost_dispatch_calls"], 1, "{row}");
    assert_eq!(row["cost_core_calls"], 1, "{row}");
    assert_eq!(row["cost_snapshot_spans"], 1, "{row}");
    assert_eq!(row["cost_receipt_calls"], 1, "{row}");
    assert_eq!(row["cost_diag_calls"], 1, "{row}");
    assert_eq!(row["cost_ack_calls"], 1, "{row}");
    assert_eq!(row["cost_proc_open_apply_calls"], 1, "{row}");
    assert_eq!(row["cost_proc_meta_apply_calls"], 1, "{row}");
    assert_eq!(row["cost_ledger_read_apply_calls"], 1, "{row}");
    assert_eq!(row["cost_setpos_vis_apply_calls"], 1, "{row}");
    assert_eq!(row["cost_vis_show_apply_calls"], 1, "{row}");
    assert_eq!(row["cost_setpos_frame_calls"], 1, "{row}");
    assert_eq!(row["cost_focus_calls"], 1, "{row}");
    assert_eq!(row["cost_above_load_calls"], 1, "{row}");
    assert_eq!(row["cost_underlay_passes"], 1, "{row}");
    assert_eq!(row["border_refresh_calls"], 1, "{row}");
    // Legacy arrival-context counts both Other-context calls (2);
    // the named arrival site counts only the arrival call (1). They
    // must differ: a shared key would collide and overwrite.
    assert_eq!(row["cost_observe_window_arrival_calls"], 2, "{row}");
    assert_eq!(row["cost_observe_site_arrival_calls"], 1, "{row}");
    assert_eq!(row["cost_observe_site_presentation_calls"], 1, "{row}");
    assert_ne!(
        row["cost_observe_window_arrival_calls"], row["cost_observe_site_arrival_calls"],
        "legacy arrival-context and named arrival-site keys collide: {row}"
    );
    // Exact partition: inner total = site sum + unattributed (0).
    assert_eq!(
        row["cost_observe_window_unattributed_calls"], 0,
        "both observe calls carry a site and reconcile exactly: {row}"
    );
    assert_eq!(
        row["cost_observe_window_unattributed_us"], 0,
        "site _us is the inner _us, so no residual: {row}"
    );
    // World remainder recomputes from the emitted disjoint children.
    let world_us = row["cost_world_us"].as_u64().expect("world present");
    let children: u64 = [
        "cost_admission_us",
        "cost_intent_us",
        "cost_hints_us",
        "cost_fullscreen_meta_us",
        "cost_dispatch_us",
        "cost_core_us",
        "cost_snapshot_us",
        "cost_apply_us",
        "cost_receipt_us",
        "cost_diag_us",
        "cost_ack_us",
    ]
    .iter()
    .map(|key| row[*key].as_u64().expect("child present"))
    .sum();
    assert_eq!(
        row["cost_world_remainder_us"].as_u64(),
        Some(world_us.saturating_sub(children)),
        "{row}"
    );
    let lower = row.to_string().to_lowercase();
    for banned in ["hwnd", "exe_path", "title", "token"] {
        assert!(
            !lower.contains(banned),
            "no identity in cost row ({banned}): {row}"
        );
    }
}
