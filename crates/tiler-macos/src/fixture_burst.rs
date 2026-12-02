#![forbid(unsafe_code)]

//! Diagnostic frame-burst arm for `fixture-leg --chord frame-burst`
//! (directional moves) and `--chord focus-burst` (directional focus).
//!
//! Six owned fixture windows receive two bounded series of 24 directional
//! chords through the product tap: back-to-back, then with a 25 ms scheduled
//! gap. The selected window is resolved fresh before every action through the
//! existing direct focused/main attribution (never a previous post result and
//! never a re-focus), so a layout move or focus handoff keeps the same series
//! going. The move arm keeps the fixed-target post (a mismatch refuses). The
//! focus arm alone may make ONE pre-edge reselection when a typed fresh
//! selection read names a different joined owned WID of the same verified
//! foreground lifetime; the driver then reruns full/selected/commit and
//! refuses any second mismatch. Every other fence - lock, admission,
//! incarnation, ownership and every post-edge guard - stays intact, and no
//! refusal is retried after an edge.
//!
//! Readback is independent of the action flow: a background sampler thread
//! reads title-free CG frames for every joined window on the shared host
//! monotonic clock (`crate::ffi::host_now_ns`) while the controller posts.
//! After each series the arm keeps sampling for an unconditional
//! [`OBSERVE_MS`] observation window, then continues to the second cadence.
//! No two-identical reading is required here: an absent settle is an expected
//! failing observation, not a stop. The offline oracle computes first- and
//! terminal-settle verdicts, geometry, and late bounces from the captured
//! samples; this arm only records stamps, offsets, and raw samples.
//!
//! Trace evidence: the leg launches the product with `--log trace` and
//! `TILER_MACOS_STAGE_TIMING=1`. This arm records absolute `stderr.log` byte
//! offsets plus host-clock and wall-clock stamps for every phase and every
//! attempted dispatch, and names the runtime `product_log` path; existing
//! retention keeps the raw log (including unconditional
//! `tiler-macos tile frame-set` lines) across cleanup. No product settings
//! writes, no workspace send/select/fullscreen chords.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
#[cfg(target_os = "macos")]
use std::time::Instant;

use serde::Serialize;

#[cfg(target_os = "macos")]
use crate::fixture_leg::{FOCUS_SETTLE_MS, settle_hold};
use crate::fixture_post::{FixtureDriver, LiveTransport};

/// Controller-only chord name for the directional move arm.
pub(crate) const FRAME_BURST_CHORD: &str = "frame-burst";
/// Controller-only chord name for the guarded directional focus arm.
pub(crate) const FOCUS_BURST_CHORD: &str = "focus-burst";
/// Product argv for the raw trace level (fence tokens and cause records).
pub(crate) const PRODUCT_TRACE_ARGV: [&str; 2] = ["--log", "trace"];
/// Default staged owned windows and per-series actions.
pub(crate) const BURST_WINDOWS: usize = 6;
pub(crate) const BURST_ACTIONS: usize = 24;
/// Bounds for a caller-supplied escalation shape.
pub(crate) const BURST_MAX_WINDOWS: usize = 8;
pub(crate) const BURST_MAX_ACTIONS: usize = 32;
/// The two series cadences (ms): back-to-back, then scheduled gaps.
pub(crate) const BURST_GAPS_MS: [u64; 2] = [0, 25];
/// Alternating horizontal moves churn the tiling under the selected window.
#[cfg(any(target_os = "macos", test))]
const MOVE_BURST_CHORDS: [&str; 2] = ["move-right", "move-left"];
/// Alternating horizontal focus chords hand selection between neighbors.
#[cfg(any(target_os = "macos", test))]
const FOCUS_BURST_CHORDS: [&str; 2] = ["focus-l", "focus-h"];

/// Which directional series the arm drives. Only the focus arm admits the
/// driver's one-step pre-edge reselection; the move arm keeps the unchanged
/// fixed-target post.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BurstKind {
    Move,
    Focus,
}

impl BurstKind {
    pub(crate) const fn arm(self) -> &'static str {
        match self {
            Self::Move => FRAME_BURST_CHORD,
            Self::Focus => FOCUS_BURST_CHORD,
        }
    }

    #[cfg(any(target_os = "macos", test))]
    fn chords(self) -> &'static [&'static str; 2] {
        match self {
            Self::Move => &MOVE_BURST_CHORDS,
            Self::Focus => &FOCUS_BURST_CHORDS,
        }
    }
}
const SAMPLE_INTERVAL_MS: u64 = 10;
const SAMPLE_CAP: usize = 4096;
/// Unconditional sampling tail after every series; the oracle owns settle.
pub(crate) const OBSERVE_MS: u64 = 5_000;

/// One title-free CG frame in screen points.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct BurstFrame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// One sampled window: identity plus geometry, never a title or owner name.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct BurstWindow {
    pub wid: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<BurstFrame>,
}

/// One timestamped readback sample. `t_ns` stamps read completion on the
/// shared host monotonic clock; a failed read keeps the stamp and a bounded
/// error instead of fabricating frames.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct FrameSample {
    pub t_ns: Option<u64>,
    pub windows: Vec<BurstWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_error: Option<String>,
}

/// What one sampler run observes.
#[derive(Clone, Copy)]
pub(crate) enum Population<'a> {
    /// Exact joined windows in order: an absent wid records no bounds.
    Wids(&'a [u32]),
    /// Every onscreen layer-zero window owned by the fixture PID, wid
    /// ascending, so a created or vanished window stays visible.
    OpenLayerZeroOnscreen,
}

enum OwnedPopulation {
    Wids(Vec<u32>),
    OpenLayerZeroOnscreen,
}

/// One title-free CG sampler thread. `start` launches it; `stop` or `Drop`
/// signals it and joins, so an early refusal cannot leak a reader. The thread
/// owns its sample vector and hands it over on join: no shared buffer, no
/// lock, and no report-time clone.
pub(crate) struct FrameSampler {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<Vec<FrameSample>>>,
}

impl FrameSampler {
    pub(crate) fn start(
        pid: u32,
        population: Population<'_>,
        interval_ms: u64,
    ) -> Result<Self, String> {
        if pid <= 1 || !(1..=1_000).contains(&interval_ms) {
            return Err(format!(
                "frame-burst sampler refuses pid {pid}, interval {interval_ms}ms"
            ));
        }
        let population = match population {
            Population::Wids(wids) if !wids.is_empty() => OwnedPopulation::Wids(wids.to_vec()),
            Population::Wids(_) => return Err("frame-burst sampler: empty window set".to_owned()),
            Population::OpenLayerZeroOnscreen => OwnedPopulation::OpenLayerZeroOnscreen,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let stop = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("frame-sampler".to_owned())
                .spawn(move || {
                    let mut samples = Vec::new();
                    while !stop.load(Ordering::Acquire) && samples.len() < SAMPLE_CAP {
                        let t_ns = crate::ffi::host_now_ns();
                        samples.push(read_population(pid, &population).map_or_else(
                            |error| FrameSample {
                                t_ns,
                                windows: Vec::new(),
                                read_error: Some(error),
                            },
                            |windows| FrameSample {
                                t_ns,
                                windows,
                                read_error: None,
                            },
                        ));
                        std::thread::sleep(Duration::from_millis(interval_ms));
                    }
                    samples
                })
                .map_err(|error| format!("frame-burst sampler thread refused ({error})"))?
        };
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }

    /// Stop and join, then take the thread's own samples without a clone.
    pub(crate) fn stop(mut self) -> Vec<FrameSample> {
        self.finish()
    }

    fn finish(&mut self) -> Vec<FrameSample> {
        self.stop.store(true, Ordering::Release);
        self.worker
            .take()
            .and_then(|worker| worker.join().ok())
            .unwrap_or_default()
    }
}

impl Drop for FrameSampler {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[cfg(target_os = "macos")]
fn read_population(pid: u32, population: &OwnedPopulation) -> Result<Vec<BurstWindow>, String> {
    let list = crate::ffi::cg_window_list_basic()
        .map_err(|error| format!("CG snapshot refused ({error})"))?;
    let frame = |window: &crate::ffi::CgWindowBasic| BurstFrame {
        x: window.bounds.x,
        y: window.bounds.y,
        w: window.bounds.w,
        h: window.bounds.h,
    };
    match population {
        OwnedPopulation::Wids(wids) => Ok(wids
            .iter()
            .map(|wid| BurstWindow {
                wid: *wid,
                bounds: list
                    .iter()
                    .find(|window| window.wid == *wid && window.pid == pid)
                    .map(frame),
            })
            .collect()),
        OwnedPopulation::OpenLayerZeroOnscreen => {
            let mut windows: Vec<BurstWindow> = list
                .iter()
                .filter(|window| window.pid == pid && window.layer == 0 && window.onscreen)
                .map(|window| BurstWindow {
                    wid: window.wid,
                    bounds: Some(frame(window)),
                })
                .collect();
            windows.sort_by_key(|window| window.wid);
            Ok(windows)
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn read_population(_pid: u32, _population: &OwnedPopulation) -> Result<Vec<BurstWindow>, String> {
    Err("frame-burst sampling is macOS-only".to_owned())
}

/// Current absolute byte length of a product log (0 when absent). The arm
/// records these offsets at every phase and dispatch, never the content.
pub(crate) fn trace_offset(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

/// Wall-clock milliseconds for report-stamp correlation with the raw log.
pub(crate) fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Run the burst on the already-bound driver and joined windows. macOS-only:
/// any refusal stops without retry and returns the partial series/actions
/// plus the captured samples.
#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    kind: BurstKind,
    driver: &FixtureDriver<'_, LiveTransport>,
    pid: u32,
    joined: &[(String, u32)],
    product_dir: &Path,
    modifier: crate::config::ProbeModifier,
    windows: usize,
    action_count: usize,
) -> Result<serde_json::Value, (i32, String)> {
    use serde_json::{Value, json};
    let log = product_dir.join("stderr.log");
    let product_log = log.display().to_string();
    if !(1..=BURST_MAX_WINDOWS).contains(&windows)
        || !(1..=BURST_MAX_ACTIONS).contains(&action_count)
        || joined.len() != windows
    {
        return Err((
            1,
            json!({"arm": kind.arm(), "pid": pid, "stage": kind.arm(),
                "error": format!("{} shape refuses", kind.arm()), "windows": joined.len(),
                "expected_windows": windows, "actions": action_count,
                "product_log": product_log})
            .to_string(),
        ));
    }
    let trace_from = trace_offset(&log);
    let (caller, wid) = joined[0].clone();
    let stamp = || json!({"ns": crate::ffi::host_now_ns(), "wall_ms": wall_ms(), "trace_bytes": trace_offset(&log)});
    let focus_start = stamp();
    let focus = driver.focus(&caller, wid).map_err(|(code, error)| {
        (
            code,
            json!({"arm": kind.arm(), "pid": pid, "stage": kind.arm(),
                "error": "fixture focus refused", "detail": error,
                "product_log": product_log})
            .to_string(),
        )
    })?;
    settle_hold(FOCUS_SETTLE_MS)?;
    let focus_end = stamp();
    let wids: Vec<u32> = joined.iter().map(|(_, wid)| *wid).collect();
    let sampler =
        FrameSampler::start(pid, Population::Wids(&wids), SAMPLE_INTERVAL_MS).map_err(|error| {
            (
                1,
                json!({"arm": kind.arm(), "pid": pid, "stage": kind.arm(),
                    "error": error, "product_log": product_log})
                .to_string(),
            )
        })?;
    let outcome = run_series(kind, driver, pid, joined, modifier, action_count, &log);
    let samples = sampler.stop();
    let trace_done = trace_offset(&log);
    let series: Value = outcome.map_err(|partial| {
        (
            1,
            json!({"arm": kind.arm(), "pid": pid, "stage": kind.arm(),
                "error": "frame burst stopped; no retry", "partial": partial,
                "product_log": product_log, "trace_from": trace_from,
                "trace_done": trace_done, "samples": samples})
            .to_string(),
        )
    })?;
    let mut report = json!({
        "arm": kind.arm(),
        "pid": pid,
        "chord": kind.arm(),
        "product_log": product_log,
        "product_trace_argv": PRODUCT_TRACE_ARGV,
        "stage_timing_env": crate::fixture_hover::STAGE_TIMING_ENV,
        "windows": joined.iter()
            .map(|(caller, wid)| json!({"caller": caller, "wid": wid})).collect::<Vec<_>>(),
        "selected": {"caller": caller, "wid": wid},
        "focus": {"start": focus_start, "end": focus_end, "report": focus},
        "window_count": windows,
        "actions_per_series": action_count,
        "sample_interval_ms": SAMPLE_INTERVAL_MS,
        "observation_ms": OBSERVE_MS,
        "trace_from": trace_from,
        "trace_done": trace_done,
        "series": series,
        "samples": samples,
    });
    if kind == BurstKind::Focus {
        report["chords"] = json!(kind.chords());
    }
    Ok(report)
}

#[cfg(not(target_os = "macos"))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    kind: BurstKind,
    _driver: &FixtureDriver<'_, LiveTransport>,
    pid: u32,
    _joined: &[(String, u32)],
    _product_dir: &Path,
    _modifier: crate::config::ProbeModifier,
    _windows: usize,
    _action_count: usize,
) -> Result<serde_json::Value, (i32, String)> {
    Err((
        2,
        serde_json::json!({"arm": kind.arm(), "pid": pid,
            "error": format!("{} needs macOS", kind.arm())})
        .to_string(),
    ))
}

/// Both bounded series over one live sampler view; the offline oracle owns
/// first-settle, terminal-settle, geometry and bounce verdicts.
#[cfg(target_os = "macos")]
fn run_series(
    kind: BurstKind,
    driver: &FixtureDriver<'_, LiveTransport>,
    pid: u32,
    joined: &[(String, u32)],
    modifier: crate::config::ProbeModifier,
    action_count: usize,
    log: &Path,
) -> Result<serde_json::Value, serde_json::Value> {
    use serde_json::{Value, json};
    let refuse = |error: &str, gap_ms: u64, series: &[Value], actions: &[Value]| json!({"error": error, "gap_ms": gap_ms, "series": series, "actions": actions});
    let chords = kind.chords();
    let mut series = Vec::with_capacity(BURST_GAPS_MS.len());
    for gap_ms in BURST_GAPS_MS {
        let trace_from = trace_offset(log);
        let series_start_ns = crate::ffi::host_now_ns();
        let mut actions = Vec::with_capacity(action_count);
        for index in 0..action_count {
            let gap = if index > 0 { gap_sleep(gap_ms) } else { Ok(()) };
            if gap.is_err() || crate::space_drag_diag_live::diag_interrupted() {
                return Err(refuse(
                    "interrupted before a dispatch",
                    gap_ms,
                    &series,
                    &actions,
                ));
            }
            let (target, selected_wid) = resolve_selected(pid, joined)
                .map_err(|error| refuse(&error, gap_ms, &series, &actions))?;
            let chord = chords[index % chords.len()];
            let attempted_ns = crate::ffi::host_now_ns();
            let trace_before = trace_offset(log);
            // Only the focus arm may take the driver's one-step typed
            // reselection; the move arm keeps the fixed-target post.
            let outcome = match kind {
                BurstKind::Move => driver
                    .post(&target, selected_wid, chord, modifier)
                    .map(|_| None),
                BurstKind::Focus => driver
                    .post_reselecting(&target, selected_wid, chord, modifier, joined)
                    .map(Some),
            };
            match outcome {
                Ok(report) => {
                    let mut action = json!({
                        "index": index, "caller": target, "selected_wid": selected_wid,
                        "chord": chord, "attempted_ns": attempted_ns,
                        "returned_ns": crate::ffi::host_now_ns(), "trace_before": trace_before,
                        "trace_done": trace_offset(log),
                    });
                    if let Some(report) = report {
                        action["posted_caller"] = json!(report.caller);
                        action["posted_wid"] = json!(report.wid);
                        action["down_at_ns"] = json!(report.down_at_ns);
                        action["down_post_us"] = json!(report.down_post_us);
                        action["up_post_us"] = json!(report.up_post_us);
                        action["reselected"] = json!(report.reselection.is_some());
                        action["reselection"] = json!(report.reselection);
                    }
                    actions.push(action);
                }
                Err((_, error)) => {
                    actions.push(json!({"chord": chord, "error": error}));
                    let reason = match kind {
                        BurstKind::Move => "move chord refused; stopping",
                        BurstKind::Focus => "focus chord refused; stopping",
                    };
                    return Err(refuse(reason, gap_ms, &series, &actions));
                }
            }
        }
        let Some(series_end_ns) = crate::ffi::host_now_ns() else {
            return Err(refuse(
                "host monotonic clock unreadable after the series",
                gap_ms,
                &series,
                &actions,
            ));
        };
        observe(series_end_ns.saturating_add(OBSERVE_MS * 1_000_000))
            .map_err(|error| refuse(&error, gap_ms, &series, &actions))?;
        series.push(json!({"gap_ms": gap_ms, "actions": actions,
            "series_start_ns": series_start_ns, "series_end_ns": series_end_ns,
            "observation_end_ns": crate::ffi::host_now_ns(),
            "trace_from": trace_from, "trace_done": trace_offset(log)}));
    }
    Ok(json!(series))
}

/// Native selected-window attribution for the already-frontmost fixture:
/// the same direct focused/main join the post commit uses, with no focus
/// request and no previous post result read. Selection must stay on an
/// owned joined window or the series stops.
#[cfg(target_os = "macos")]
fn resolve_selected(pid: u32, joined: &[(String, u32)]) -> Result<(String, u32), String> {
    let pid = i32::try_from(pid).map_err(|_| "fixture pid out of range".to_owned())?;
    let selected = crate::ffi::ax_direct_focused_read(pid).selected_wid;
    let selected = selected.ok_or("native selection unreadable; refusing without posting")?;
    joined
        .iter()
        .find(|(_, wid)| *wid == selected)
        .map(|(caller, _)| (caller.clone(), selected))
        .ok_or_else(|| format!("native selection wid {selected} left the owned set; refusing"))
}

/// Precise scheduled gap (the series cadence) with the interrupt rechecked.
#[cfg(target_os = "macos")]
fn gap_sleep(gap_ms: u64) -> Result<(), ()> {
    let deadline = Instant::now() + Duration::from_millis(gap_ms);
    loop {
        if crate::space_drag_diag_live::diag_interrupted() {
            return Err(());
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(());
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(2)));
    }
}

/// Unconditional observation tail on the shared host clock. A settle is NOT
/// required: samples continue for the whole window and the oracle judges.
#[cfg(target_os = "macos")]
fn observe(deadline_ns: u64) -> Result<(), String> {
    while let Some(now) = crate::ffi::host_now_ns() {
        if crate::space_drag_diag_live::diag_interrupted() {
            return Err("interrupted during the observation window".to_owned());
        }
        if crate::ffi::session_state().lock != crate::ffi::SessionLock::Unlocked {
            return Err("session locked during the observation window".to_owned());
        }
        if now >= deadline_ns {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Err("host monotonic clock unreadable during the observation window".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_burst_uses_only_the_focus_arm_at_both_cadences() {
        assert_eq!(BURST_GAPS_MS, [0, 25]);
        assert_eq!(BurstKind::Focus.arm(), FOCUS_BURST_CHORD);
        assert_eq!(BurstKind::Focus.chords(), &["focus-l", "focus-h"]);
        assert_eq!(BurstKind::Move.arm(), FRAME_BURST_CHORD);
        assert_eq!(BurstKind::Move.chords(), &["move-right", "move-left"]);
        // The focus arm drives only product-armed directional focus chords:
        // no workspace select/send and no fullscreen entry.
        for chord in BurstKind::Focus.chords() {
            assert!(chord.starts_with("focus-"), "{chord}");
            assert!(!chord.contains("fullscreen"), "{chord}");
            assert!(!chord.starts_with("select-"), "{chord}");
            assert!(!chord.starts_with("send-"), "{chord}");
            let resolved = crate::fixture_post::resolve_fixture_chord(chord)
                .unwrap_or_else(|| panic!("{chord} must resolve"));
            assert_eq!(resolved.action, "focus", "{chord}");
            assert!(!resolved.shift && !resolved.alt && !resolved.aux, "{chord}");
        }
        // The move arm keeps its existing defaults unchanged.
        for chord in BurstKind::Move.chords() {
            let resolved = crate::fixture_post::resolve_fixture_chord(chord)
                .unwrap_or_else(|| panic!("{chord} must resolve"));
            assert_eq!(resolved.action, "move", "{chord}");
            assert!(resolved.shift, "{chord}");
        }
    }
}
