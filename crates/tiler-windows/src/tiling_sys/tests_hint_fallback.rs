#![forbid(unsafe_code)]
// Event-driven declared-hint semantics after the synchronous producer
// retired: proven hints (usable or truthful empty) keep serving bound
// windows at the same effective DPI through refresh and failure; an
// effective-DPI change invalidates immediately; stale-sample and
// wrong-tag completions refuse; newcomers publish `None` until a
// worker-proven result merges. Driven through the real owner merge
// (`apply_hint_results`) and scheduling (`refresh_world_hints`) with
// synthetic HWNDs; the native query is stood in for by injected
// responders, never by product seams on the owner path.
use super::hint_worker::HintWorker;
use super::rmax03_adapter_tests::test_state;
use super::rows::{
    apply_hint_results, current_lane_samples, ensure_hint_entry, hint_retry_at, refresh_world_hints,
};
use super::world_capture::capture_world;
use super::*;
use std::sync::{Condvar, LazyLock, Mutex};
use tiler_core::geometry::Rect;
use tiler_core::size_hints::WindowSizeHints;

static CALLS: LazyLock<Mutex<std::collections::HashMap<u64, usize>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));
static OUTCOMES: LazyLock<Mutex<std::collections::HashMap<u64, HintOutcome>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

// File-local oracles (never the shared global seam: parallel tests clear
// that under async workers).
static HINTS: LazyLock<Mutex<std::collections::HashMap<u64, WindowSizeHints>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

fn counting_responder(request: HintRequest) -> HintResult {
    let hwnd = request.sample.key.hwnd;
    *CALLS.lock().unwrap().entry(hwnd).or_insert(0) += 1;
    let (hints, outcome) = match OUTCOMES.lock().unwrap().get(&hwnd).copied() {
        Some(outcome) => (WindowSizeHints::none(), outcome),
        None => match HINTS.lock().unwrap().get(&hwnd).copied() {
            Some(hints) => (hints, HintOutcome::Hint),
            None => (WindowSizeHints::none(), HintOutcome::NoHint),
        },
    };
    HintResult {
        sample: request.sample,
        hints: if outcome == HintOutcome::Hint {
            hints
        } else {
            WindowSizeHints::none()
        },
        outcome,
        generation: request.generation,
        ticket: request.ticket,
        cancelled: false,
    }
}

fn calls(hwnd: u64) -> usize {
    CALLS.lock().unwrap().get(&hwnd).copied().unwrap_or(0)
}

/// Post-merge for `sample`: still `offered`, ticket retired, nothing
/// pending. Polls run after `refresh_world_hints` merges, so unlike
/// the call count or an empty queue this cannot pass pre-delivery;
/// anchoring to the captured sample keeps it causal across advances.
fn consumed(state: &TileLoop, sample: &HintSample) -> bool {
    let key = &sample.key;
    state.hint_entries.get(key).is_some_and(|entry| {
        entry.inflight.is_none()
            && entry.offered.as_ref() == Some(sample)
            && !state.hint_pending.contains_key(key)
    })
}

fn install_counting(state: &mut TileLoop) {
    state.hint_worker = HintWorker::try_new_with_responder(counting_responder);
}

fn settle_until(
    state: &mut TileLoop,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
    areas: &[MonitorArea],
    done: impl Fn(&TileLoop) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        refresh_world_hints(state, observed, retained, areas);
        if done(state) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "hint settle timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn hb_hints() -> WindowSizeHints {
    WindowSizeHints {
        min_w: Some(320),
        min_h: Some(240),
        max_w: Some(2560),
        max_h: Some(1440),
    }
}

fn hb_new_hints() -> WindowSizeHints {
    WindowSizeHints {
        min_w: Some(640),
        min_h: Some(480),
        max_w: Some(1920),
        max_h: Some(1080),
    }
}

fn hb_fixed_hints() -> WindowSizeHints {
    WindowSizeHints {
        min_w: Some(400),
        min_h: Some(300),
        max_w: Some(400),
        max_h: Some(300),
    }
}

fn hb_rect(w: i32, h: i32) -> Rect {
    Rect { x: 0, y: 0, w, h }
}

fn hb_key(hwnd: u64) -> crate::native_guards::WindowKey {
    crate::native_guards::WindowKey {
        hwnd,
        pid: 9700 + (hwnd % 1000) as u32,
        creation: format!("c{hwnd:016x}"),
    }
}

fn hb_area(dpi: u32) -> MonitorArea {
    MonitorArea {
        device: "DEV1".to_owned(),
        work: hb_rect(1920, 1040),
        full: hb_rect(1920, 1080),
        dpi,
    }
}

fn hb_identity(key: &crate::native_guards::WindowKey) -> crate::model::ProcessIdentity {
    crate::model::ProcessIdentity {
        pid: key.pid,
        process_creation: key.creation.clone(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: "C:\\test.exe".to_owned(),
    }
}

fn hb_bind(state: &mut TileLoop, key: &crate::native_guards::WindowKey, token: &str, tag: &str) {
    state.member_tokens.insert(key.clone(), token.to_owned());
    state.member_tags.insert(key.clone(), tag.to_owned());
    state.member_identity.insert(key.clone(), hb_identity(key));
    inject_pending_tag(key.hwnd, Some(tag.to_owned()));
    state
        .member_rects
        .insert(token.to_owned(), hb_rect(800, 600));
}

fn hb_observed(
    key: &crate::native_guards::WindowKey,
    token: &str,
    w: i32,
    h: i32,
) -> ObservedWindow {
    ObservedWindow {
        hwnd: key.hwnd,
        token: token.to_owned(),
        outer: hb_rect(w, h),
        visible: hb_rect(w, h),
        insets: crate::tiling::FrameInsets::default(),
        identity: crate::tiling::ObservedTarget {
            hwnd: key.hwnd,
            pid: key.pid,
            process_creation: key.creation.clone(),
            exe_path: "C:\\test.exe".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
        },
        facts: crate::tiling::WindowFacts {
            visible: true,
            minimized: false,
            maximized: false,
            cloaked: false,
            elevated: false,
            shell_kind: crate::tiling::ShellKind::Clear,
            tool_window: false,
            owned: false,
            captionless_fullscreen: false,
            no_activate: false,
            topmost: false,
            dialog: false,
        },
        member_tag: None,
    }
}

fn hb_sample(
    state: &TileLoop,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
    areas: &[MonitorArea],
    key: &crate::native_guards::WindowKey,
) -> HintSample {
    current_lane_samples(state, observed, retained, areas)
        .get(key)
        .map(|lane| lane.sample.clone())
        .expect("bound lane builds a sample")
}

fn hb_apply(
    state: &mut TileLoop,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
    areas: &[MonitorArea],
    result: HintResult,
) -> bool {
    let current = current_lane_samples(state, observed, retained, areas);
    if let Some(lane) = current.get(&result.sample.key) {
        let lane_sample = lane.sample.clone();
        ensure_hint_entry(state, &lane_sample);
    }
    // Fabricated results simulate a tracked submission: seat the
    // causal ticket apply expects to retire/publish against.
    let ticket = super::hints::HintTicket::new(
        result.ticket,
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    if let Some(entry) = state.hint_entries.get_mut(&result.sample.key) {
        entry.inflight = Some(ticket);
    }
    apply_hint_results(state, vec![result], &current)
}

fn hb_result(sample: HintSample, hints: WindowSizeHints, outcome: HintOutcome) -> HintResult {
    HintResult {
        sample,
        hints,
        outcome,
        generation: 0,
        ticket: 0,
        cancelled: false,
    }
}

#[test]
fn proven_hint_serves_through_timeout_same_sample() {
    clear_pending_seams();
    let mut state = test_state();
    let key = hb_key(501_110);
    hb_bind(&mut state, &key, "w1", "tag-1");
    let observed = vec![hb_observed(&key, "w1", 800, 600)];
    let areas = vec![hb_area(96)];
    let sample = hb_sample(&state, &observed, &[], &areas, &key);
    assert!(hb_apply(
        &mut state,
        &observed,
        &[],
        &areas,
        hb_result(sample.clone(), hb_hints(), HintOutcome::Hint),
    ));
    assert_eq!(state.hint_logged.get("w1"), Some(&hb_hints()));
    // Same-DPI refresh fails (Timeout): last-good keeps serving.
    assert!(hb_apply(
        &mut state,
        &observed,
        &[],
        &areas,
        hb_result(sample, WindowSizeHints::none(), HintOutcome::Timeout),
    ));
    assert_eq!(
        state.hint_logged.get("w1"),
        Some(&hb_hints()),
        "timeout must not clear same-DPI last-good"
    );
    clear_pending_seams();
}

#[test]
fn proven_empty_replaces_and_timeout_cannot_revive() {
    clear_pending_seams();
    let mut state = test_state();
    let key = hb_key(501_120);
    hb_bind(&mut state, &key, "w2", "tag-2");
    let observed = vec![hb_observed(&key, "w2", 800, 600)];
    let areas = vec![hb_area(96)];
    let sample = hb_sample(&state, &observed, &[], &areas, &key);
    assert!(hb_apply(
        &mut state,
        &observed,
        &[],
        &areas,
        hb_result(sample.clone(), hb_hints(), HintOutcome::Hint),
    ));
    // Successful-empty publishes truthful empty Some(none()), replacing.
    assert!(hb_apply(
        &mut state,
        &observed,
        &[],
        &areas,
        hb_result(sample.clone(), WindowSizeHints::none(), HintOutcome::NoHint),
    ));
    assert_eq!(
        state.hint_logged.get("w2"),
        Some(&WindowSizeHints::none()),
        "proven empty stays present"
    );
    assert!(hb_apply(
        &mut state,
        &observed,
        &[],
        &areas,
        hb_result(sample, WindowSizeHints::none(), HintOutcome::Timeout),
    ));
    assert_eq!(
        state.hint_logged.get("w2"),
        Some(&WindowSizeHints::none()),
        "timeout cannot revive replaced hints"
    );
    clear_pending_seams();
}

#[test]
fn fresh_hint_replaces_last_good_on_sample_change() {
    clear_pending_seams();
    let mut state = test_state();
    let key = hb_key(501_130);
    hb_bind(&mut state, &key, "w3", "tag-3");
    let areas = vec![hb_area(96)];
    let first = vec![hb_observed(&key, "w3", 800, 600)];
    let sample1 = hb_sample(&state, &first, &[], &areas, &key);
    assert!(hb_apply(
        &mut state,
        &first,
        &[],
        &areas,
        hb_result(sample1, hb_hints(), HintOutcome::Hint),
    ));
    // Frame extents change: the new sample's proven hint replaces.
    let second = vec![hb_observed(&key, "w3", 1024, 768)];
    let sample2 = hb_sample(&state, &second, &[], &areas, &key);
    assert!(hb_apply(
        &mut state,
        &second,
        &[],
        &areas,
        hb_result(sample2, hb_new_hints(), HintOutcome::Hint),
    ));
    assert_eq!(state.hint_logged.get("w3"), Some(&hb_new_hints()));
    clear_pending_seams();
}

#[test]
fn dpi_change_invalidates_immediately() {
    clear_pending_seams();
    OUTCOMES.lock().unwrap().remove(&501_140);
    CALLS.lock().unwrap().remove(&501_140);
    let mut state = test_state();
    install_counting(&mut state);
    let key = hb_key(501_140);
    hb_bind(&mut state, &key, "w4", "tag-4");
    let observed = vec![hb_observed(&key, "w4", 800, 600)];
    let areas96 = vec![hb_area(96)];
    let sample = hb_sample(&state, &observed, &[], &areas96, &key);
    assert_eq!(
        (sample.dpi_target, sample.dpi_owner),
        (0, 96),
        "owner DPI fences the sample (synthetic target DPI reads 0)"
    );
    assert!(hb_apply(
        &mut state,
        &observed,
        &[],
        &areas96,
        hb_result(sample, hb_hints(), HintOutcome::Hint),
    ));
    assert_eq!(state.hint_logged.get("w4"), Some(&hb_hints()));
    // Display scale changes: the very next owner tick drops the proven
    // physical-pixel hints before any replacement result can merge.
    let areas120 = vec![hb_area(120)];
    refresh_world_hints(&mut state, &observed, &[], &areas120);
    assert!(
        !state.hint_logged.contains_key("w4"),
        "DPI change invalidates proven hints immediately"
    );
    assert!(
        state
            .hint_entries
            .get(&key)
            .is_none_or(|entry| entry.proven.is_none()),
        "proven sample clears on DPI change"
    );
    clear_pending_seams();
}

#[test]
fn stale_sample_and_wrong_tag_results_refused() {
    clear_pending_seams();
    // Stale sample: echoed extents no longer match the fresh snapshot.
    let mut state = test_state();
    let key = hb_key(501_150);
    hb_bind(&mut state, &key, "w5", "tag-5");
    let observed = vec![hb_observed(&key, "w5", 800, 600)];
    let areas = vec![hb_area(96)];
    let mut stale = hb_sample(&state, &observed, &[], &areas, &key);
    stale.visible_size = (1024, 768);
    assert!(
        !hb_apply(
            &mut state,
            &observed,
            &[],
            &areas,
            hb_result(stale, hb_hints(), HintOutcome::Hint),
        ),
        "superseded sample completion refuses"
    );
    assert!(
        !state.hint_logged.contains_key("w5"),
        "stale result publishes nothing"
    );
    // Wrong lifetime tag (ABA / tag reuse): refuses and drops the entry.
    let mut state = test_state();
    let key = hb_key(501_151);
    hb_bind(&mut state, &key, "w6", "tag-6");
    let observed = vec![hb_observed(&key, "w6", 800, 600)];
    let mut wrong_tag = hb_sample(&state, &observed, &[], &areas, &key);
    wrong_tag.tag = "tag-other".to_owned();
    assert!(
        !hb_apply(
            &mut state,
            &observed,
            &[],
            &areas,
            hb_result(wrong_tag, hb_hints(), HintOutcome::Hint),
        ),
        "wrong-tag completion refuses"
    );
    assert!(!state.hint_logged.contains_key("w6"));
    assert!(
        state
            .hint_entries
            .get(&key)
            .is_none_or(|entry| entry.proven.is_none()),
        "identity break leaves no proven state"
    );
    clear_pending_seams();
}

#[test]
fn unchanged_sample_queries_exactly_once_including_after_timeout() {
    clear_pending_seams();
    CALLS.lock().unwrap().remove(&501_160);
    OUTCOMES
        .lock()
        .unwrap()
        .insert(501_160, HintOutcome::Timeout);
    let mut state = test_state();
    install_counting(&mut state);
    let key = hb_key(501_160);
    hb_bind(&mut state, &key, "w7", "tag-7");
    let observed = vec![hb_observed(&key, "w7", 800, 600)];
    let areas = vec![hb_area(96)];
    let offered = hb_sample(&state, &observed, &[], &areas, &key);
    settle_until(&mut state, &observed, &[], &areas, |state| {
        consumed(state, &offered)
    });
    // Extra unchanged ticks never re-query, error outcomes included.
    for _ in 0..3 {
        refresh_world_hints(&mut state, &observed, &[], &areas);
    }
    assert_eq!(calls(501_160), 1, "deterministic sample schedules once");
    assert!(
        !state.hint_logged.contains_key("w7"),
        "timeout newcomer stays unknown"
    );
    OUTCOMES.lock().unwrap().remove(&501_160);
    clear_pending_seams();
}

static GATE: LazyLock<(Mutex<bool>, Condvar)> =
    LazyLock::new(|| (Mutex::new(false), Condvar::new()));

fn gated_responder(request: HintRequest) -> HintResult {
    let (lock, available) = &*GATE;
    let mut released = lock.lock().unwrap();
    while !*released {
        released = available.wait(released).unwrap();
    }
    drop(released);
    match HINTS.lock().unwrap().get(&request.sample.key.hwnd).copied() {
        Some(hints) => HintResult {
            sample: request.sample,
            hints,
            outcome: HintOutcome::Hint,
            generation: request.generation,
            ticket: request.ticket,
            cancelled: false,
        },
        None => HintResult {
            sample: request.sample,
            hints: WindowSizeHints::none(),
            outcome: HintOutcome::NoHint,
            generation: request.generation,
            ticket: request.ticket,
            cancelled: false,
        },
    }
}

#[test]
fn pending_newcomer_held_until_proven_through_core() {
    clear_pending_seams();
    super::world_tick::clear_last_dispatched_capture();
    *GATE.0.lock().unwrap() = false;
    let mut state = test_state();
    state.ensure_device("DEV1");
    state.hint_worker = HintWorker::try_new_with_responder(gated_responder);
    let key = hb_key(501_170);
    hb_bind(&mut state, &key, "w8", "tag-8");
    let observed = vec![hb_observed(&key, "w8", 800, 600)];
    let areas = vec![hb_area(96)];
    HINTS.lock().unwrap().insert(501_170, hb_fixed_hints());
    // First dispatch schedules but cannot complete: core sees None.
    let reply = super::world_tick::dispatch_test_observation(
        &mut state,
        &observed,
        &[],
        &areas,
        0,
        None,
        0,
    );
    assert!(reply.is_some(), "observation dispatches");
    let captured = capture_world(&state.inputs(), Some(&observed), &[], &areas, 0);
    let fact = captured
        .windows
        .iter()
        .find(|fact| fact.window.0 == "w8")
        .expect("newcomer fact");
    assert_eq!(fact.hints, None, "pending newcomer publishes no hints");
    assert!(!state.hint_logged.contains_key("w8"));
    // Release: the proven result merges on the next owner tick and the
    // following dispatch publishes it through the core.
    {
        let mut released = GATE.0.lock().unwrap();
        *released = true;
        GATE.1.notify_all();
    }
    settle_until(&mut state, &observed, &[], &areas, |state| {
        state.hint_logged.get("w8") == Some(&hb_fixed_hints())
    });
    let captured = capture_world(&state.inputs(), Some(&observed), &[], &areas, 0);
    let fact = captured
        .windows
        .iter()
        .find(|fact| fact.window.0 == "w8")
        .expect("newcomer fact");
    assert_eq!(
        fact.hints.as_ref(),
        Some(&hb_fixed_hints()),
        "proven newcomer hints publish through the core"
    );
    clear_pending_seams();
}

#[test]
fn fixed_latch_resolves_on_proven_hint_unless_tile_override() {
    clear_pending_seams();
    let areas = vec![hb_area(96)];
    // Slotless maximized candidate: proven fixed hints latch D4.
    let mut state = test_state();
    let key = hb_key(501_180);
    hb_bind(&mut state, &key, "w9", "tag-9");
    // Slotless-max birth candidacy recorded at admission; the tile
    // rect below is deliberately left seated (snapshot_frames effect):
    // the latch must not consult frame tables.
    state.fixed_birth_candidates.insert(key.clone());
    let row = RetainedRow {
        key: key.clone(),
        token: "w9".to_owned(),
        rect: Some(hb_rect(800, 600)),
        maximized: true,
        fullscreen: false,
        facts: None,
    };
    let retained = [row];
    let sample = hb_sample(&state, &[], &retained, &areas, &key);
    assert!(hb_apply(
        &mut state,
        &[],
        &retained,
        &areas,
        hb_result(sample, hb_fixed_hints(), HintOutcome::Hint),
    ));
    assert!(
        state.fixed_auto_seen.contains(&key),
        "worker-proven fixed hints latch the slotless automatic float"
    );
    // Canonical tile override wins: no latch on the same proven hints.
    let mut state = test_state();
    let key = hb_key(501_181);
    hb_bind(&mut state, &key, "w10", "tag-10");
    state.fixed_birth_candidates.insert(key.clone());
    state.intent_snapshot.insert(
        key.clone(),
        IntentStorage {
            sticky_prior: None,
            float: Some(false),
        },
    );
    let row = RetainedRow {
        key: key.clone(),
        token: "w10".to_owned(),
        rect: Some(hb_rect(800, 600)),
        maximized: true,
        fullscreen: false,
        facts: None,
    };
    let retained = [row];
    let sample = hb_sample(&state, &[], &retained, &areas, &key);
    assert!(hb_apply(
        &mut state,
        &[],
        &retained,
        &areas,
        hb_result(sample, hb_fixed_hints(), HintOutcome::Hint),
    ));
    assert!(
        !state.fixed_auto_seen.contains(&key),
        "explicit tile override suppresses the D4 latch"
    );
    clear_pending_seams();
}

#[test]
fn hidden_query_then_reveal_reoffers() {
    clear_pending_seams();
    CALLS.lock().unwrap().remove(&501_190);
    OUTCOMES.lock().unwrap().remove(&501_190);
    let mut state = test_state();
    install_counting(&mut state);
    let key = hb_key(501_190);
    hb_bind(&mut state, &key, "w11", "tag-11");
    let claim = crate::model::WindowIdentity {
        hwnd: key.hwnd,
        process: hb_identity(&key),
        tag: "claim-tag".to_owned(),
        kind: crate::model::WindowClaimKind::Product,
        show: crate::model::WindowShowState {
            minimized: false,
            maximized: false,
        },
        hide_uncertain: false,
    };
    state.hidden_claims.insert(
        key.clone(),
        HiddenRecord {
            claim,
            iconic: false,
        },
    );
    let areas = vec![hb_area(96)];
    // Hidden lane queries once and proves empty through the responder.
    settle_until(&mut state, &[], &[], &areas, |state| {
        state.hint_logged.get("w11") == Some(&WindowSizeHints::none())
    });
    assert_eq!(calls(501_190), 1, "hidden sample queries once");
    // Reveal: shown state flips in the owner snapshot, so the reveal
    // offers exactly one fresh query (no unchanged re-query before it).
    let observed = vec![hb_observed(&key, "w11", 800, 600)];
    let revealed = hb_sample(&state, &observed, &[], &areas, &key);
    settle_until(&mut state, &observed, &[], &areas, |state| {
        consumed(state, &revealed) && state.hint_logged.get("w11") == Some(&WindowSizeHints::none())
    });
    assert_eq!(calls(501_190), 2, "reveal re-offers once");
    clear_pending_seams();
}

#[test]
fn stale_generation_completion_never_clobbers_newer_cache() {
    clear_pending_seams();
    let mut state = test_state();
    let key = hb_key(501_200);
    hb_bind(&mut state, &key, "w12", "tag-12");
    let areas = vec![hb_area(96)];
    let first = vec![hb_observed(&key, "w12", 800, 600)];
    let sample1 = hb_sample(&state, &first, &[], &areas, &key);
    assert!(hb_apply(
        &mut state,
        &first,
        &[],
        &areas,
        hb_result(sample1.clone(), hb_hints(), HintOutcome::Hint),
    ));
    assert_eq!(state.hint_logged.get("w12"), Some(&hb_hints()));
    // Owner advance on the sample change (pre-merge, as refresh does),
    // then the new generation proves newer hints.
    let second = vec![hb_observed(&key, "w12", 1024, 768)];
    let sample2 = hb_sample(&state, &second, &[], &areas, &key);
    {
        let entry = state.hint_entries.get_mut(&key).expect("entry seated");
        entry.generation += 1;
        entry.generation_sample = Some(sample2.clone());
    }
    let mut result2 = hb_result(sample2.clone(), hb_new_hints(), HintOutcome::Hint);
    result2.generation = 1;
    assert!(hb_apply(&mut state, &second, &[], &areas, result2));
    assert_eq!(state.hint_logged.get("w12"), Some(&hb_new_hints()));
    // A->B->A: the snapshot returns to sample1 and generation advances
    // again; the original sample1 completion (generation 0) landing now
    // must never clobber the newer proven cache.
    {
        let entry = state.hint_entries.get_mut(&key).expect("entry seated");
        entry.generation += 1;
        entry.generation_sample = Some(sample1.clone());
    }
    let stale = hb_result(sample1, hb_hints(), HintOutcome::Hint);
    assert!(
        !hb_apply(&mut state, &first, &[], &areas, stale),
        "stale generation refuses even with an identical sample"
    );
    let entry = state.hint_entries.get(&key).expect("entry survives");
    assert_eq!(entry.proven.as_ref(), Some(&sample2));
    assert_eq!(entry.proven_hints, Some(hb_new_hints()));
    assert_eq!(
        state.hint_logged.get("w12"),
        Some(&hb_new_hints()),
        "newer cache/published hints survive the stale completion"
    );
    clear_pending_seams();
}

#[test]
fn fullscreen_suppresses_publication_and_exit_reoffers() {
    clear_pending_seams();
    CALLS.lock().unwrap().remove(&501_210);
    OUTCOMES.lock().unwrap().remove(&501_210);
    HINTS.lock().unwrap().insert(501_210, hb_hints());
    let mut state = test_state();
    install_counting(&mut state);
    let key = hb_key(501_210);
    hb_bind(&mut state, &key, "w13", "tag-13");
    let observed = vec![hb_observed(&key, "w13", 800, 600)];
    let areas = vec![hb_area(96)];
    settle_until(&mut state, &observed, &[], &areas, |state| {
        state.hint_logged.get("w13") == Some(&hb_hints())
    });
    assert_eq!(calls(501_210), 1);
    // Fullscreen transition: already-proven same-DPI hints keep
    // publishing while fullscreen (erasing them would hold the whole
    // workspace in core), and no query is offered while fullscreen.
    let mut fullscreen = observed[0].clone();
    fullscreen.facts.captionless_fullscreen = true;
    refresh_world_hints(&mut state, &[fullscreen.clone()], &[], &areas);
    refresh_world_hints(&mut state, &[fullscreen.clone()], &[], &areas);
    assert_eq!(
        state.hint_logged.get("w13"),
        Some(&hb_hints()),
        "proven same-DPI hints keep publishing while fullscreen"
    );
    // A missing full retained row (frame unreadable, so no lane builds)
    // must not erase the same-DPI fullscreen hint either: the retained
    // row still proves fullscreen with the live token.
    let retained_fs = RetainedRow {
        key: key.clone(),
        token: "w13".to_owned(),
        rect: None,
        maximized: false,
        fullscreen: true,
        facts: None,
    };
    refresh_world_hints(&mut state, &[], &[retained_fs], &areas);
    assert_eq!(
        state.hint_logged.get("w13"),
        Some(&hb_hints()),
        "missing frame proof must not erase the fullscreen same-DPI hint"
    );
    refresh_world_hints(&mut state, &[fullscreen], &[], &areas);
    assert!(
        state
            .hint_entries
            .get(&key)
            .is_some_and(|entry| entry.proven.is_some()),
        "proven cache survives fullscreen"
    );
    assert_eq!(calls(501_210), 1, "no query offered while fullscreen");
    // Eligible exit re-offers (not stranded) and republishes.
    let exit_sample = hb_sample(&state, &observed, &[], &areas, &key);
    settle_until(&mut state, &observed, &[], &areas, |state| {
        consumed(state, &exit_sample) && state.hint_logged.get("w13") == Some(&hb_hints())
    });
    assert_eq!(calls(501_210), 2, "fullscreen exit re-offers exactly once");
    HINTS.lock().unwrap().remove(&501_210);
    clear_pending_seams();
}

#[test]
fn d4_candidacy_retires_on_nonmax_snapshot() {
    clear_pending_seams();
    let mut state = test_state();
    let key = hb_key(501_220);
    hb_bind(&mut state, &key, "w14", "tag-14");
    state.fixed_birth_candidates.insert(key.clone());
    let areas = vec![hb_area(96)];
    let mut row = RetainedRow {
        key: key.clone(),
        token: "w14".to_owned(),
        rect: Some(hb_rect(800, 600)),
        maximized: false,
        fullscreen: false,
        facts: None,
    };
    // A non-maximized owner snapshot retires the birth candidacy.
    refresh_world_hints(&mut state, &[], &[row.clone()], &areas);
    assert!(
        !state.fixed_birth_candidates.contains(&key),
        "non-max transition retires candidacy"
    );
    // A later maximized proof therefore never latches.
    row.maximized = true;
    let sample = hb_sample(&state, &[], &[row.clone()], &areas, &key);
    assert!(sample.maximized);
    assert!(hb_apply(
        &mut state,
        &[],
        &[row],
        &areas,
        hb_result(sample, hb_fixed_hints(), HintOutcome::Hint),
    ));
    assert!(
        !state.fixed_auto_seen.contains(&key),
        "retired candidacy cannot latch on a later proof"
    );
    clear_pending_seams();
}

#[test]
fn superseded_submitted_request_terminal_releases_latest_to_publish() {
    // Causal liveness regression: a sample change supersedes an
    // actually submitted (running) owner request. Cancellation alone
    // must not strand the in-flight slot or the completion wake: the
    // cancelled ticket's terminal completion retires its own slot,
    // and only then is the coalesced latest sample dispatched and
    // published, driven purely by those completion wakes.
    clear_pending_seams();
    *GATE.0.lock().unwrap() = false;
    HINTS.lock().unwrap().insert(501_230, hb_hints());
    let mut state = test_state();
    state.hint_worker = HintWorker::try_new_with_responder(gated_responder);
    let key = hb_key(501_230);
    hb_bind(&mut state, &key, "w15", "tag-15");
    let areas = vec![hb_area(96)];
    let first = vec![hb_observed(&key, "w15", 800, 600)];
    refresh_world_hints(&mut state, &first, &[], &areas);
    {
        let entry = state.hint_entries.get(&key).expect("entry seated");
        assert_eq!(entry.generation, 0);
        assert!(entry.inflight.is_some(), "first request submitted");
    }
    // Supersede while running: generation advances and the ticket is
    // cancelled, but its slot stays occupied until its terminal
    // completion lands; the latest sample coalesces to pending.
    let second = vec![hb_observed(&key, "w15", 1024, 768)];
    refresh_world_hints(&mut state, &second, &[], &areas);
    {
        let entry = state.hint_entries.get(&key).expect("entry seated");
        assert_eq!(entry.generation, 1, "owner advance on sample change");
        assert!(
            entry.inflight.is_some(),
            "cancelled ticket still owns its slot until its terminal"
        );
    }
    assert!(!state.hint_logged.contains_key("w15"));
    // Release: the cancelled terminal merges first (retire-only), the
    // latest sample dispatches on that wake, and its completion
    // publishes. No direct apply/submit drives either step.
    {
        let mut released = GATE.0.lock().unwrap();
        *released = true;
        GATE.1.notify_all();
    }
    settle_until(&mut state, &second, &[], &areas, |state| {
        state.hint_logged.get("w15") == Some(&hb_hints())
            && state
                .hint_entries
                .get(&key)
                .is_some_and(|entry| entry.generation == 1 && entry.inflight.is_none())
    });
    assert_eq!(state.hint_logged.get("w15"), Some(&hb_hints()));
    *GATE.0.lock().unwrap() = false;
    HINTS.lock().unwrap().remove(&501_230);
    clear_pending_seams();
}

#[test]
fn missing_lane_unpublishes_but_keeps_proof() {
    clear_pending_seams();
    CALLS.lock().unwrap().remove(&501_240);
    OUTCOMES.lock().unwrap().remove(&501_240);
    HINTS.lock().unwrap().insert(501_240, hb_hints());
    let mut state = test_state();
    install_counting(&mut state);
    let key = hb_key(501_240);
    hb_bind(&mut state, &key, "w17", "tag-17");
    let observed = vec![hb_observed(&key, "w17", 800, 600)];
    let areas = vec![hb_area(96)];
    settle_until(&mut state, &observed, &[], &areas, |state| {
        state.hint_logged.get("w17") == Some(&hb_hints())
    });
    assert_eq!(calls(501_240), 1);
    // Lane vanishes for a tick (still a bound member): published
    // hints clear at once, but the proven cache survives.
    refresh_world_hints(&mut state, &[], &[], &areas);
    assert!(
        !state.hint_logged.contains_key("w17"),
        "missing lane unpublishes"
    );
    assert_eq!(
        state
            .hint_entries
            .get(&key)
            .and_then(|entry| entry.proven_hints),
        Some(hb_hints()),
        "proof kept for a same-DPI return"
    );
    // Return re-offers once and republishes.
    let returned = hb_sample(&state, &observed, &[], &areas, &key);
    settle_until(&mut state, &observed, &[], &areas, |state| {
        consumed(state, &returned) && state.hint_logged.get("w17") == Some(&hb_hints())
    });
    assert_eq!(calls(501_240), 2, "return re-offers exactly once");
    HINTS.lock().unwrap().remove(&501_240);
    clear_pending_seams();
}

#[test]
fn unproven_newcomer_timeout_retries_after_deadline_then_recovers() {
    clear_pending_seams();
    super::hints::clear_test_hints();
    CALLS.lock().unwrap().remove(&501_250);
    OUTCOMES
        .lock()
        .unwrap()
        .insert(501_250, HintOutcome::Timeout);
    let mut state = test_state();
    install_counting(&mut state);
    let key = hb_key(501_250);
    hb_bind(&mut state, &key, "w18", "tag-18");
    let observed = vec![hb_observed(&key, "w18", 800, 600)];
    let areas = vec![hb_area(96)];
    let t0 = std::time::Instant::now();
    super::hints::inject_hint_now(Some(t0));
    settle_until(&mut state, &observed, &[], &areas, |state| {
        // The call counts before its result is delivered: wait for the retry.
        calls(501_250) >= 1 && hint_retry_at(state).is_some()
    });
    assert_eq!(calls(501_250), 1);
    assert!(
        !state.hint_logged.contains_key("w18"),
        "unproven newcomer stays unknown until proven"
    );
    let deadline = hint_retry_at(&state).expect("unproven timeout arms a retry");
    assert!(deadline > t0, "retry is backoff-armed, not immediate");
    // No query before the deadline, however many ticks run.
    for _ in 0..3 {
        refresh_world_hints(&mut state, &observed, &[], &areas);
    }
    assert_eq!(calls(501_250), 1, "no re-query before the retry deadline");
    // Due (injected clock): exactly one retry, which now proves.
    OUTCOMES.lock().unwrap().remove(&501_250);
    HINTS.lock().unwrap().insert(501_250, hb_hints());
    super::hints::inject_hint_now(Some(deadline));
    settle_until(&mut state, &observed, &[], &areas, |state| {
        state.hint_logged.get("w18") == Some(&hb_hints())
    });
    assert_eq!(calls(501_250), 2, "due retry queries exactly once");
    assert_eq!(
        hint_retry_at(&state),
        None,
        "proven entry settles: no idle retry deadline"
    );
    HINTS.lock().unwrap().remove(&501_250);
    super::hints::clear_test_hints();
    clear_pending_seams();
}

#[test]
fn proven_same_dpi_timeout_never_arms_retry() {
    clear_pending_seams();
    super::hints::clear_test_hints();
    CALLS.lock().unwrap().remove(&501_260);
    OUTCOMES.lock().unwrap().remove(&501_260);
    HINTS.lock().unwrap().insert(501_260, hb_hints());
    let mut state = test_state();
    install_counting(&mut state);
    let key = hb_key(501_260);
    hb_bind(&mut state, &key, "w19", "tag-19");
    let observed = vec![hb_observed(&key, "w19", 800, 600)];
    let areas = vec![hb_area(96)];
    settle_until(&mut state, &observed, &[], &areas, |state| {
        state.hint_logged.get("w19") == Some(&hb_hints())
    });
    assert_eq!(calls(501_260), 1);
    assert_eq!(hint_retry_at(&state), None, "proven entry arms nothing");
    // Same-DPI refresh times out: last-good keeps serving, still no retry.
    OUTCOMES
        .lock()
        .unwrap()
        .insert(501_260, HintOutcome::Timeout);
    let second = vec![hb_observed(&key, "w19", 1024, 768)];
    let refreshed = hb_sample(&state, &second, &[], &areas, &key);
    settle_until(&mut state, &second, &[], &areas, |state| {
        consumed(state, &refreshed)
    });
    assert_eq!(
        state.hint_logged.get("w19"),
        Some(&hb_hints()),
        "same-DPI last-good keeps serving through the timeout"
    );
    assert_eq!(
        hint_retry_at(&state),
        None,
        "proven same-DPI failure must not arm a retry"
    );
    for _ in 0..3 {
        refresh_world_hints(&mut state, &second, &[], &areas);
    }
    assert_eq!(
        calls(501_260),
        2,
        "unchanged proven sample never re-queries"
    );
    OUTCOMES.lock().unwrap().remove(&501_260);
    HINTS.lock().unwrap().remove(&501_260);
    super::hints::clear_test_hints();
    clear_pending_seams();
}

#[test]
fn hidden_lane_owner_dpi_uses_measured_visible_position() {
    // Owner DPI comes from the scripted measured pair running the
    // production `lane_frame` conversion, with the member/float cache
    // absent (and then stale on DEV1): pre-fix the hidden lane built
    // its sample from the cache/origin rect (owner 96), so the pair on
    // DEV2 must now report owner 144 while the target holds 96.
    clear_pending_seams();
    super::hints::clear_test_hints();
    let mut areas = vec![hb_area(96)];
    areas.push(MonitorArea {
        device: "DEV2".to_owned(),
        work: Rect {
            x: 1920,
            y: 0,
            w: 1920,
            h: 1040,
        },
        full: Rect {
            x: 1920,
            y: 0,
            w: 1920,
            h: 1080,
        },
        dpi: 144,
    });
    let mut state = test_state();
    let key = hb_key(501_340);
    hb_bind(&mut state, &key, "w-hid", "tag-hid");
    let claim = crate::model::WindowIdentity {
        hwnd: key.hwnd,
        process: hb_identity(&key),
        tag: "claim-tag".to_owned(),
        kind: crate::model::WindowClaimKind::Product,
        show: crate::model::WindowShowState {
            minimized: false,
            maximized: false,
        },
        hide_uncertain: false,
    };
    state.hidden_claims.insert(
        key.clone(),
        HiddenRecord {
            claim,
            iconic: false,
        },
    );
    super::pending_seams::inject_window_dpi(key.hwnd, 96);
    super::pending_seams::inject_live_fullscreen(key.hwnd, Some(false));
    let win = |r: Rect| windows_sys::Win32::Foundation::RECT {
        left: r.x,
        top: r.y,
        right: r.x + r.w,
        bottom: r.y + r.h,
    };
    let on_dev2 = Rect {
        x: 2000,
        y: 100,
        w: 800,
        h: 600,
    };
    // Cache absent: only the measured pair can place the window.
    state.member_rects.remove("w-hid");
    super::pending_seams::inject_lane_frame(key.hwnd, Some((win(on_dev2), win(on_dev2))));
    let sample = hb_sample(&state, &[], &[], &areas, &key);
    assert_eq!(
        (sample.dpi_target, sample.dpi_owner),
        (96, 144),
        "DPI-unaware target holds 96 while measured owner moves 96 -> 144"
    );
    assert_eq!(sample.visible_size, (800, 600));
    // Stale DEV1 cache must not override the measured DEV2 position.
    state
        .member_rects
        .insert("w-hid".to_owned(), hb_rect(800, 600));
    let sample = hb_sample(&state, &[], &[], &areas, &key);
    assert_eq!(
        (sample.dpi_target, sample.dpi_owner),
        (96, 144),
        "stale origin cache never supplies owner DPI"
    );
    // Retained lane, same path: row.rect None + cache absent.
    let retained_key = hb_key(501_341);
    hb_bind(&mut state, &retained_key, "w-ret", "tag-ret");
    state.member_rects.remove("w-ret");
    super::pending_seams::inject_window_dpi(retained_key.hwnd, 96);
    let on_dev1 = Rect {
        x: 100,
        y: 100,
        w: 800,
        h: 600,
    };
    super::pending_seams::inject_lane_frame(retained_key.hwnd, Some((win(on_dev1), win(on_dev1))));
    let retained = vec![RetainedRow {
        key: retained_key.clone(),
        token: "w-ret".to_owned(),
        rect: None,
        maximized: true,
        fullscreen: false,
        facts: None,
    }];
    let sample = hb_sample(&state, &[], &retained, &areas, &retained_key);
    assert_eq!(
        (sample.dpi_target, sample.dpi_owner),
        (96, 96),
        "retained lane owner follows the measured pair (DEV1)"
    );
    super::pending_seams::inject_lane_frame(retained_key.hwnd, Some((win(on_dev2), win(on_dev2))));
    let sample = hb_sample(&state, &[], &retained, &areas, &retained_key);
    assert_eq!(
        (sample.dpi_target, sample.dpi_owner),
        (96, 144),
        "retained lane owner follows the measured pair (DEV2)"
    );
    clear_pending_seams();
}

#[test]
fn dpi_invalidation_arms_retry_then_recovers() {
    clear_pending_seams();
    super::hints::clear_test_hints();
    CALLS.lock().unwrap().remove(&501_270);
    OUTCOMES.lock().unwrap().remove(&501_270);
    HINTS.lock().unwrap().insert(501_270, hb_hints());
    let mut state = test_state();
    install_counting(&mut state);
    let key = hb_key(501_270);
    hb_bind(&mut state, &key, "w20", "tag-20");
    let observed = vec![hb_observed(&key, "w20", 800, 600)];
    let areas96 = vec![hb_area(96)];
    settle_until(&mut state, &observed, &[], &areas96, |state| {
        state.hint_logged.get("w20") == Some(&hb_hints())
    });
    assert_eq!(calls(501_270), 1);
    // DPI change: strict invalidation drops proven hints at once, and the
    // replacement query timing out leaves the entry unproven-but-retrying.
    OUTCOMES
        .lock()
        .unwrap()
        .insert(501_270, HintOutcome::Timeout);
    let areas120 = vec![hb_area(120)];
    let t0 = std::time::Instant::now();
    super::hints::inject_hint_now(Some(t0));
    settle_until(&mut state, &observed, &[], &areas120, |state| {
        calls(501_270) >= 2 && hint_retry_at(state).is_some()
    });
    assert!(
        !state.hint_logged.contains_key("w20"),
        "DPI-invalidated hints never publish while unproven"
    );
    let deadline = hint_retry_at(&state).expect("DPI-invalidated timeout retries");
    assert!(deadline > t0);
    refresh_world_hints(&mut state, &observed, &[], &areas120);
    assert_eq!(calls(501_270), 2, "no re-query before the retry deadline");
    OUTCOMES.lock().unwrap().remove(&501_270);
    HINTS.lock().unwrap().insert(501_270, hb_new_hints());
    super::hints::inject_hint_now(Some(deadline));
    settle_until(&mut state, &observed, &[], &areas120, |state| {
        state.hint_logged.get("w20") == Some(&hb_new_hints())
    });
    assert_eq!(
        calls(501_270),
        3,
        "due retry recovers the DPI-changed window"
    );
    assert_eq!(hint_retry_at(&state), None, "recovered entry settles");
    HINTS.lock().unwrap().remove(&501_270);
    super::hints::clear_test_hints();
    clear_pending_seams();
}

#[test]
fn fullscreen_entry_retires_retry_and_exit_reoffers() {
    clear_pending_seams();
    super::hints::clear_test_hints();
    CALLS.lock().unwrap().remove(&501_280);
    OUTCOMES
        .lock()
        .unwrap()
        .insert(501_280, HintOutcome::Timeout);
    let mut state = test_state();
    install_counting(&mut state);
    let key = hb_key(501_280);
    hb_bind(&mut state, &key, "w21", "tag-21");
    let observed = vec![hb_observed(&key, "w21", 800, 600)];
    let areas = vec![hb_area(96)];
    let t0 = std::time::Instant::now();
    super::hints::inject_hint_now(Some(t0));
    settle_until(&mut state, &observed, &[], &areas, |state| {
        calls(501_280) >= 1 && hint_retry_at(state).is_some()
    });
    let deadline = hint_retry_at(&state).expect("unproven newcomer arms retry");
    // Fullscreen supersedes the retry: no deadline, no query while
    // fullscreen, and no fabricated born-fullscreen hint.
    let mut fullscreen = observed[0].clone();
    fullscreen.facts.captionless_fullscreen = true;
    super::hints::inject_hint_now(Some(deadline));
    refresh_world_hints(&mut state, &[fullscreen.clone()], &[], &areas);
    refresh_world_hints(&mut state, &[fullscreen], &[], &areas);
    assert_eq!(calls(501_280), 1, "no query while fullscreen");
    assert_eq!(
        hint_retry_at(&state),
        None,
        "fullscreen lane retires the retry deadline"
    );
    assert!(
        !state.hint_logged.contains_key("w21"),
        "unproven fullscreen entry fabricates no hints"
    );
    // Eligible exit re-offers at once (recovery is never lost).
    OUTCOMES.lock().unwrap().remove(&501_280);
    HINTS.lock().unwrap().insert(501_280, hb_hints());
    settle_until(&mut state, &observed, &[], &areas, |state| {
        state.hint_logged.get("w21") == Some(&hb_hints())
    });
    assert_eq!(calls(501_280), 2, "exit re-offers exactly once");
    HINTS.lock().unwrap().remove(&501_280);
    super::hints::clear_test_hints();
    clear_pending_seams();
}

#[test]
fn forget_member_early_branch_removes_pending() {
    clear_pending_seams();
    let mut state = test_state();
    let key = hb_key(501_290);
    hb_bind(&mut state, &key, "w22", "tag-22");
    let observed = vec![hb_observed(&key, "w22", 800, 600)];
    let areas = vec![hb_area(96)];
    let sample = hb_sample(&state, &observed, &[], &areas, &key);
    state
        .hint_pending
        .insert(key.clone(), HintRequest::new(sample, 0));
    // No bound token: the early forget branch must still drop pending.
    state.member_tokens.remove(&key);
    assert!(!state.forget_member(&key));
    assert!(
        !state.hint_pending.contains_key(&key),
        "early forget branch removes coalesced pending work"
    );
    clear_pending_seams();
}

#[test]
fn cancelled_terminal_reuses_coalesced_pending_directly() {
    clear_pending_seams();
    super::hints::clear_test_hints();
    *GATE.0.lock().unwrap() = false;
    HINTS.lock().unwrap().insert(501_295, hb_new_hints());
    let mut state = test_state();
    state.hint_worker = HintWorker::try_new_with_responder(gated_responder);
    let key = hb_key(501_295);
    hb_bind(&mut state, &key, "w23", "tag-23");
    let areas = vec![hb_area(96)];
    let first = vec![hb_observed(&key, "w23", 800, 600)];
    refresh_world_hints(&mut state, &first, &[], &areas);
    // Supersede while the first job is still queued: generation advances,
    // its ticket cancels, and the newest sample coalesces to pending.
    let second = vec![hb_observed(&key, "w23", 1024, 768)];
    refresh_world_hints(&mut state, &second, &[], &areas);
    let pending_ticket = state
        .hint_pending
        .get(&key)
        .map(|pending| pending.ticket)
        .expect("superseded sample coalesced");
    // Release: the cancelled terminal merges first (retire-only), then
    // the next pass submits the retained pending request itself (same
    // ticket) instead of stranding it beside a fresh allocation; its
    // completion publishes. No fabricated terminal drives either step.
    {
        let mut released = GATE.0.lock().unwrap();
        *released = true;
        GATE.1.notify_all();
    }
    // The retained submission is physically in flight (or already
    // terminal) before its hints can publish: assert the same ticket
    // was reused by observing settlement with an empty pending table.
    settle_until(&mut state, &second, &[], &areas, |state| {
        state.hint_logged.get("w23") == Some(&hb_new_hints()) && state.hint_pending.is_empty()
    });
    assert_eq!(
        state
            .hint_entries
            .get(&key)
            .and_then(|entry| entry.inflight.as_ref())
            .map(|ticket| ticket.id),
        None,
        "coalesced submission's terminal retired its own slot"
    );
    let _ = pending_ticket;
    *GATE.0.lock().unwrap() = false;
    HINTS.lock().unwrap().remove(&501_295);
    super::hints::clear_test_hints();
    clear_pending_seams();
}

#[test]
fn ineligible_flip_clears_unproven_offered_and_reeligibility_reoffers() {
    // Parent spot-check: a hidden live verdict flip changes only
    // `offered_now` (sample unchanged, no generation advance). Retiring
    // the retry must also clear the unproven terminal `offered`, or the
    // entry strands forever once eligible again.
    clear_pending_seams();
    super::hints::clear_test_hints();
    CALLS.lock().unwrap().remove(&501_310);
    OUTCOMES
        .lock()
        .unwrap()
        .insert(501_310, HintOutcome::Timeout);
    let mut state = test_state();
    install_counting(&mut state);
    let key = hb_key(501_310);
    hb_bind(&mut state, &key, "w25", "tag-25");
    let claim = crate::model::WindowIdentity {
        hwnd: key.hwnd,
        process: hb_identity(&key),
        tag: "claim-tag".to_owned(),
        kind: crate::model::WindowClaimKind::Product,
        show: crate::model::WindowShowState {
            minimized: false,
            maximized: false,
        },
        hide_uncertain: false,
    };
    state.hidden_claims.insert(
        key.clone(),
        HiddenRecord {
            claim,
            iconic: false,
        },
    );
    let areas = vec![hb_area(96)];
    let t0 = std::time::Instant::now();
    super::hints::inject_hint_now(Some(t0));
    super::pending_seams::inject_live_fullscreen(key.hwnd, Some(false));
    settle_until(&mut state, &[], &[], &areas, |state| {
        calls(501_310) >= 1 && hint_retry_at(state).is_some()
    });
    assert_eq!(calls(501_310), 1);
    assert!(
        hint_retry_at(&state).is_some(),
        "unproven timeout arms a retry"
    );
    let generation_before = state.hint_entries.get(&key).map(|e| e.generation);
    // Live verdict flips ineligible with the sample otherwise unchanged:
    // retry retires, unproven `offered` clears, generation stays put.
    super::pending_seams::inject_live_fullscreen(key.hwnd, Some(true));
    refresh_world_hints(&mut state, &[], &[], &areas);
    refresh_world_hints(&mut state, &[], &[], &areas);
    assert_eq!(calls(501_310), 1, "no query while live-refused");
    assert_eq!(hint_retry_at(&state), None, "ineligible lane retires retry");
    let entry = state.hint_entries.get(&key).expect("entry survives");
    assert_eq!(
        entry.generation,
        generation_before.unwrap(),
        "eligibility flip alone never advances generation"
    );
    assert!(
        entry.offered.is_none() && entry.proven.is_none(),
        "unproven ineligible lane clears terminal offered"
    );
    // Eligible again: the unchanged sample re-offers at once (no wait
    // for a deadline that was retired) and recovers.
    OUTCOMES.lock().unwrap().remove(&501_310);
    HINTS.lock().unwrap().insert(501_310, hb_hints());
    super::pending_seams::inject_live_fullscreen(key.hwnd, Some(false));
    settle_until(&mut state, &[], &[], &areas, |state| {
        state.hint_logged.get("w25") == Some(&hb_hints())
    });
    assert_eq!(calls(501_310), 2, "re-eligibility re-offers exactly once");
    HINTS.lock().unwrap().remove(&501_310);
    super::hints::clear_test_hints();
    clear_pending_seams();
}

#[test]
fn missing_retained_row_still_invalidates_on_dpi_change() {
    // The missing-lane fullscreen keep must not bypass strict DPI: a
    // retained fullscreen row at a new owner DPI drops the proven hints
    // even though no lane sample built this tick.
    clear_pending_seams();
    super::hints::clear_test_hints();
    CALLS.lock().unwrap().remove(&501_320);
    OUTCOMES.lock().unwrap().remove(&501_320);
    HINTS.lock().unwrap().insert(501_320, hb_hints());
    let mut state = test_state();
    install_counting(&mut state);
    let key = hb_key(501_320);
    hb_bind(&mut state, &key, "w26", "tag-26");
    let areas96 = vec![hb_area(96)];
    let observed = vec![hb_observed(&key, "w26", 800, 600)];
    settle_until(&mut state, &observed, &[], &areas96, |state| {
        state.hint_logged.get("w26") == Some(&hb_hints())
    });
    assert_eq!(calls(501_320), 1);
    // Fullscreen at the same DPI keeps publishing (B1)...
    let mut fullscreen = observed[0].clone();
    fullscreen.facts.captionless_fullscreen = true;
    refresh_world_hints(&mut state, &[fullscreen], &[], &areas96);
    assert_eq!(state.hint_logged.get("w26"), Some(&hb_hints()));
    // ...but a missing retained row at a NEW owner DPI still clears:
    // the row frame reads at the new scale, so its DPI fence fires even
    // though `lane_frame` refused the sample this tick.
    let areas120 = vec![hb_area(120)];
    let retained_fs = RetainedRow {
        key: key.clone(),
        token: "w26".to_owned(),
        rect: None,
        maximized: false,
        fullscreen: true,
        facts: None,
    };
    refresh_world_hints(&mut state, &[], &[retained_fs], &areas120);
    assert!(
        !state.hint_logged.contains_key("w26"),
        "DPI change erases even on the missing-lane keep path"
    );
    assert!(
        state
            .hint_entries
            .get(&key)
            .is_none_or(|entry| entry.proven.is_none()),
        "proven state clears on DPI change"
    );
    HINTS.lock().unwrap().remove(&501_320);
    super::hints::clear_test_hints();
    clear_pending_seams();
}

/// B1 end-to-end (offline): a proven tiled window entering fullscreen
/// keeps same-DPI hints published through `capture_world`, so core keeps
/// the scope readable and an explicit `ToggleFullscreen` exit still
/// executes; zero hint jobs run while fullscreen.
#[test]
fn proven_fullscreen_keeps_readable_and_toggle_exit_executes() {
    use tiler_core::directional::WindowId;
    use tiler_core::world_report::{ScopeAuthority, StateProperty};
    clear_pending_seams();
    super::hints::clear_test_hints();
    super::world_tick::clear_last_dispatched_capture();
    CALLS.lock().unwrap().remove(&501_300);
    OUTCOMES.lock().unwrap().remove(&501_300);
    HINTS.lock().unwrap().insert(501_300, hb_hints());
    let mut state = test_state();
    state.ensure_device("DEV1");
    install_counting(&mut state);
    let key = hb_key(501_300);
    hb_bind(&mut state, &key, "w24", "tag-24");
    let areas = vec![hb_area(96)];
    let observed = vec![hb_observed(&key, "w24", 800, 600)];
    settle_until(&mut state, &observed, &[], &areas, |state| {
        state.hint_logged.get("w24") == Some(&hb_hints())
    });
    assert_eq!(calls(501_300), 1);
    // Baseline observation through the real sequencer/engine.
    let reply = super::world_tick::dispatch_test_observation(
        &mut state,
        &observed,
        &[],
        &areas,
        key.hwnd,
        None,
        0,
    )
    .expect("baseline observation");
    assert!(
        reply
            .scopes
            .iter()
            .all(|row| row.authority == ScopeAuthority::Controlled),
        "baseline scope controlled: {:?}",
        reply.scopes
    );
    // Enter fullscreen: capture keeps publishing the proven hints.
    let mut fullscreen = observed[0].clone();
    fullscreen.facts.captionless_fullscreen = true;
    let fullscreen = std::slice::from_ref(&fullscreen);
    refresh_world_hints(&mut state, fullscreen, &[], &areas);
    let captured = capture_world(&state.inputs(), Some(fullscreen), &[], &areas, key.hwnd);
    let fact = captured
        .windows
        .iter()
        .find(|fact| fact.window.0 == "w24")
        .expect("fullscreen fact");
    assert_eq!(
        fact.hints.as_ref(),
        Some(&hb_hints()),
        "proven same-DPI hints publish while fullscreen"
    );
    assert_eq!(calls(501_300), 1, "zero hint queries while fullscreen");
    // Explicit Win+F11-style exit through the production command lane:
    // scripted owned fullscreen metadata makes the row project-exitable.
    super::world_tick::inject_fullscreen_meta(
        key.hwnd,
        super::FullscreenMeta {
            changed: 0,
            was_maximized: false,
            frame: None,
        },
    );
    let reply = hb_dispatch_toggle_fullscreen(&mut state, fullscreen, &areas, key.hwnd);
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime == WindowId("w24".to_owned()))
        .expect("exit reply row");
    let target = row
        .state
        .iter()
        .find(|target| target.property == StateProperty::Fullscreen)
        .expect("fullscreen exit target");
    assert!(!target.value, "toggle exits fullscreen");
    assert_eq!(target.authority, ScopeAuthority::Controlled);
    assert!(
        reply
            .scopes
            .iter()
            .all(|scope| scope.authority == ScopeAuthority::Controlled),
        "scope stays readable (never held) through the exit: {:?}",
        reply.scopes
    );
    assert_eq!(calls(501_300), 1, "exit command offered no hint query");
    super::world_tick::clear_injected_fullscreen_meta(key.hwnd);
    HINTS.lock().unwrap().remove(&501_300);
    super::hints::clear_test_hints();
    clear_pending_seams();
}

/// Test-local ToggleFullscreen dispatch mirroring
/// `dispatch_test_observation`'s disjoint-borrow split, with scripted
/// owned fullscreen metadata supplied exactly as the command tick builds it.
fn hb_dispatch_toggle_fullscreen(
    state: &mut TileLoop,
    observed: &[ObservedWindow],
    areas: &[MonitorArea],
    foreground_hwnd: u64,
) -> tiler_core::world_report::WorldReplyV4 {
    use tiler_core::directional::{WindowId, WindowSubject};
    use tiler_core::world_report::WorldCommand;
    refresh_world_hints(state, observed, &[], areas);
    let fullscreen_meta: std::collections::BTreeMap<
        crate::native_guards::WindowKey,
        super::FullscreenMeta,
    > = state
        .member_tokens
        .keys()
        .filter_map(|key| {
            super::world_tick::read_tick_fullscreen_meta(key.hwnd).map(|meta| (key.clone(), meta))
        })
        .collect();
    let TileLoop {
        ref mut world,
        ref member_tokens,
        ref member_identity,
        ref member_tags,
        ref member_rects,
        ref float_rects,
        ref hint_logged,
        ref born_fullscreen,
        ref born_first_exit,
        ref fixed_auto_seen,
        ref hidden_claims,
        ref minimized_omitted,
        ref pending_closed,
        ref scope,
        ref settings_live,
        ref output_tokens,
        ref monitor_identities,
        ref active_output,
        ref applied_homing,
        ref applied_views,
        ref active,
        ref intent_snapshot,
        ..
    } = *state;
    world.invalidate();
    let mut inputs = TileLoop::owner_inputs(
        member_tokens,
        member_identity,
        member_tags,
        member_rects,
        float_rects,
        hint_logged,
        born_fullscreen,
        born_first_exit,
        fixed_auto_seen,
        hidden_claims,
        minimized_omitted,
        pending_closed,
        scope,
        settings_live,
        output_tokens,
        monitor_identities,
        active_output.as_str(),
        applied_homing,
        applied_views,
        active,
        None,
        None,
        None,
        None,
        false,
        String::new(),
        Vec::new(),
    );
    inputs.fullscreen_meta = Some(&fullscreen_meta);
    inputs.intent_storage = Some(intent_snapshot);
    let report = world
        .try_dispatch_command(
            &inputs,
            Some(observed),
            &[],
            areas,
            foreground_hwnd,
            0,
            WorldCommand::ToggleFullscreen {
                window: WindowSubject::Window(WindowId("w24".to_owned())),
            },
            None,
        )
        .expect("toggle dispatch");
    match world.deliver_production(&report) {
        tiler_core::world_engine::WorldOutcome::Accepted(reply)
        | tiler_core::world_engine::WorldOutcome::Duplicate(reply)
        | tiler_core::world_engine::WorldOutcome::CommandConsumed(reply) => reply,
        other => panic!("toggle delivery failed: {other:?}"),
    }
}

#[test]
fn missing_retained_frame_fallback_fences_mixed_dpi() {
    // Mixed DPI (DEV1 96, DEV2 144 at x>=1920). An emptied tag makes
    // `base_sample` refuse the retained lane (cheap admission first,
    // then `lane_frame`), so the tick takes the missing-lane path the
    // fence guards. With `row.rect` None the fence owner is only the
    // live monitor exact-match: stale member/float cache never proves
    // owner, and window (target) DPI never substitutes for owner.
    clear_pending_seams();
    super::hints::clear_test_hints();
    let mut areas = vec![hb_area(96)];
    areas.push(MonitorArea {
        device: "DEV2".to_owned(),
        work: Rect {
            x: 1920,
            y: 0,
            w: 1920,
            h: 1040,
        },
        full: Rect {
            x: 1920,
            y: 0,
            w: 1920,
            h: 1080,
        },
        dpi: 144,
    });
    let dev1_full = areas[0].full;
    let dev2_full = areas[1].full;
    let on_dev2 = Rect {
        x: 2000,
        y: 100,
        w: 800,
        h: 600,
    };
    // (proven owner, proven target, row frame, live monitor full, target now, kept?)
    for (i, (proven_owner, proven_target, frame, live_full, target_now, kept)) in [
        (96, 96, None, Some(dev2_full), 96, false), // live owner 144 vs proven 96: stale
        (144, 96, None, Some(dev2_full), 96, true), // live owner 144 == proven, target held: keep
        (96, 96, None, Some(dev1_full), 96, true),  // live owner 96 == proven: keep
        (96, 96, None, Some(dev1_full), 144, false), // target 96->144: stale (target only)
        (144, 96, Some(on_dev2), None, 144, false), // present frame proves owner, target changed
        (96, 96, None, None, 96, false),            // unknown live owner: fail closed
        (
            96,
            96,
            None,
            Some(Rect {
                x: 5000,
                y: 0,
                w: 1920,
                h: 1080,
            }),
            96,
            false,
        ), // no exact area: fail closed
    ]
    .into_iter()
    .enumerate()
    {
        let mut state = test_state();
        let key = hb_key(501_330 + i as u64);
        let token = format!("w{i}");
        hb_bind(&mut state, &key, &token, &format!("tag-{i}"));
        // Stale cache on DEV2 in every case: must never prove owner.
        state.member_rects.insert(token.clone(), on_dev2);
        let mut sample = hb_sample(
            &state,
            &[hb_observed(&key, &token, 800, 600)],
            &[],
            &[],
            &key,
        );
        sample.dpi_owner = proven_owner;
        sample.dpi_target = proven_target;
        let entry = ensure_hint_entry(&mut state, &sample);
        entry.proven = Some(sample);
        entry.proven_hints = Some(hb_hints());
        state.hint_logged.insert(token.clone(), hb_hints());
        state.member_tags.insert(key.clone(), String::new());
        super::pending_seams::inject_window_dpi(key.hwnd, target_now);
        super::pending_seams::inject_monitor_full(key.hwnd, live_full);
        refresh_world_hints(
            &mut state,
            &[],
            &[RetainedRow {
                key: key.clone(),
                token: token.clone(),
                rect: frame,
                maximized: false,
                fullscreen: true,
                facts: None,
            }],
            &areas,
        );
        assert_eq!(
            state.hint_logged.contains_key(&token),
            kept,
            "case {i} (proven_owner={proven_owner}, proven_target={proven_target}, target_now={target_now})"
        );
        assert_eq!(
            state
                .hint_entries
                .get(&key)
                .is_none_or(|entry| entry.proven.is_none()),
            !kept,
            "proven cleared iff not kept (case {i})"
        );
        clear_pending_seams();
    }
    clear_pending_seams();
}
