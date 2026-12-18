#![forbid(unsafe_code)]
// Offline regression: the event-driven hint lanes must never offer a
// query for a fullscreen window - including a fullscreen window carrying
// `WS_MAXIMIZE` and a hidden born-fullscreen claim - while eligible
// non-fullscreen windows and born-fullscreen first exits keep proven
// hints. All HWNDs are synthetic. Queries run on an injected responder
// that answers from the existing test seam (`inject_test_hints`) and
// counts every job per HWND, so "never queries" is asserted as zero
// offered jobs even with a usable hint injected. The live fullscreen
// gate itself (style + monitor containment re-reads) is unit-tested
// pure in `minmax.rs`.
use super::hint_worker::HintWorker;
use super::rmax03_adapter_tests::test_state;
use super::rows::refresh_world_hints;
use super::*;
use std::sync::{LazyLock, Mutex};
use tiler_core::geometry::Rect;
use tiler_core::size_hints::WindowSizeHints;

const FS_HWND: u64 = 501_001;
const NF_HWND: u64 = 501_003;
const BORN_HWND: u64 = 501_004;
const RET_HWND: u64 = 501_005;

static CALLS: LazyLock<Mutex<std::collections::HashMap<u64, usize>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

// File-local oracle (never the shared global seam: parallel tests clear
// that under async workers).
static ORACLE: LazyLock<Mutex<std::collections::HashMap<u64, WindowSizeHints>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

fn oracle_inject(hwnd: u64, hints: WindowSizeHints) {
    ORACLE.lock().unwrap().insert(hwnd, hints);
}

fn seam_responder(request: HintRequest) -> HintResult {
    let hwnd = request.sample.key.hwnd;
    *CALLS.lock().unwrap().entry(hwnd).or_insert(0) += 1;
    match ORACLE.lock().unwrap().get(&hwnd).copied() {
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

fn calls(hwnd: u64) -> usize {
    CALLS.lock().unwrap().get(&hwnd).copied().unwrap_or(0)
}

fn reset_calls(hwnd: u64) {
    CALLS.lock().unwrap().remove(&hwnd);
}

fn install_worker(state: &mut TileLoop) {
    state.hint_worker = HintWorker::try_new_with_responder(seam_responder);
}

fn settle_until(
    state: &mut TileLoop,
    observed: &[ObservedWindow],
    retained: &[RetainedRow],
    done: impl Fn(&TileLoop) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        refresh_world_hints(state, observed, retained, &[]);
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

fn fs_hints() -> WindowSizeHints {
    WindowSizeHints {
        min_w: Some(320),
        min_h: Some(240),
        max_w: Some(2560),
        max_h: Some(1440),
    }
}

fn fs_key(hwnd: u64, pid: u32, creation: &str) -> crate::native_guards::WindowKey {
    crate::native_guards::WindowKey {
        hwnd,
        pid,
        creation: creation.to_owned(),
    }
}

fn fs_rect() -> Rect {
    Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    }
}

fn fs_observed(hwnd: u64, token: &str, fullscreen: bool, maximized: bool) -> ObservedWindow {
    ObservedWindow {
        hwnd,
        token: token.to_owned(),
        outer: fs_rect(),
        visible: fs_rect(),
        insets: crate::tiling::FrameInsets {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        identity: crate::tiling::ObservedTarget {
            hwnd,
            pid: 8800 + hwnd as u32,
            process_creation: format!("c{hwnd:016x}"),
            exe_path: "C:\\Games\\game.exe".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
        },
        facts: crate::tiling::WindowFacts {
            visible: true,
            minimized: false,
            maximized,
            cloaked: false,
            elevated: false,
            shell_kind: crate::tiling::ShellKind::Clear,
            tool_window: false,
            owned: false,
            captionless_fullscreen: fullscreen,
            no_activate: false,
            topmost: false,
            dialog: false,
        },
        member_tag: None,
    }
}

fn fs_bind(state: &mut TileLoop, key: &crate::native_guards::WindowKey, token: &str) {
    state.member_tokens.insert(key.clone(), token.to_owned());
    state
        .member_tags
        .insert(key.clone(), format!("tag-{token}"));
    inject_pending_tag(key.hwnd, Some(format!("tag-{token}")));
    state.member_rects.insert(token.to_owned(), fs_rect());
}

#[test]
fn fullscreen_observed_never_queries_but_nonfullscreen_does() {
    clear_pending_seams();
    reset_calls(FS_HWND);
    reset_calls(NF_HWND);
    let mut state = test_state();
    install_worker(&mut state);
    // Fullscreen WITH the maximized bit set: the exact overlap the gate
    // must refuse (fullscreen wins, maximized never authorizes a query).
    let fs = fs_observed(FS_HWND, "wfs", true, true);
    let nf = fs_observed(NF_HWND, "wnf", false, false);
    let fs_k = fs_key(FS_HWND, fs.identity.pid, &fs.identity.process_creation);
    let nf_k = fs_key(NF_HWND, nf.identity.pid, &nf.identity.process_creation);
    fs_bind(&mut state, &fs_k, "wfs");
    fs_bind(&mut state, &nf_k, "wnf");
    oracle_inject(FS_HWND, fs_hints());
    oracle_inject(NF_HWND, fs_hints());
    refresh_world_hints(&mut state, &[fs.clone(), nf.clone()], &[], &[]);
    // The eligible twin proves through the worker; the fullscreen member
    // must carry no hint and offer no job, however long we settle.
    settle_until(&mut state, &[fs.clone(), nf.clone()], &[], |state| {
        state.hint_logged.get("wnf") == Some(&fs_hints())
    });
    assert_eq!(calls(FS_HWND), 0, "fullscreen observed must never query");
    assert!(
        !state.hint_logged.contains_key("wfs"),
        "fullscreen (+maximized) observed member must carry no hint"
    );
    assert!(
        state
            .hint_entries
            .get(&fs_k)
            .is_none_or(|entry| entry.offered.is_none() && entry.proven.is_none()),
        "fullscreen lane must offer nothing and prove nothing"
    );
    assert_eq!(
        state.hint_logged.get("wnf").copied().and_then(|h| h.min_w),
        Some(320),
        "eligible non-fullscreen member keeps its fresh hint"
    );
    assert_eq!(calls(NF_HWND), 1, "unchanged sample queries exactly once");
    clear_pending_seams();
}

#[test]
fn hidden_born_fullscreen_claim_never_queries() {
    clear_pending_seams();
    reset_calls(BORN_HWND);
    let mut state = test_state();
    install_worker(&mut state);
    let key = fs_key(BORN_HWND, 9810, "bornproc");
    fs_bind(&mut state, &key, "wborn");
    state.born_fullscreen.insert(key.clone());
    let identity = crate::model::ProcessIdentity {
        pid: key.pid,
        process_creation: key.creation.clone(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: "C:\\Games\\game.exe".to_owned(),
    };
    state.member_identity.insert(key.clone(), identity.clone());
    let claim = crate::model::WindowIdentity {
        hwnd: key.hwnd,
        process: identity,
        tag: "claim-tag".to_owned(),
        kind: crate::model::WindowClaimKind::Product,
        // Hidden while maximized at hide time: `WS_MAXIMIZE` must never
        // authorize the hidden probe for a born-fullscreen claim.
        show: crate::model::WindowShowState {
            minimized: false,
            maximized: true,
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
    oracle_inject(BORN_HWND, fs_hints());
    refresh_world_hints(&mut state, &[], &[], &[]);
    refresh_world_hints(&mut state, &[], &[], &[]);
    assert_eq!(calls(BORN_HWND), 0, "hidden born-fullscreen must not query");
    assert!(
        !state.hint_logged.contains_key("wborn"),
        "hidden born-fullscreen claim must not carry hints"
    );
    assert!(
        state
            .hint_entries
            .get(&key)
            .is_none_or(|entry| entry.offered.is_none()),
        "hidden born lane must offer nothing"
    );
    clear_pending_seams();
}

#[test]
fn retained_fullscreen_row_never_queries_but_first_exit_does() {
    clear_pending_seams();
    reset_calls(RET_HWND);
    // Still-fullscreen retained row: gated even with first-exit marking
    // held (the row itself is the live fullscreen evidence; `fullscreen`
    // wins over `maximized`).
    let key = fs_key(RET_HWND, 9820, "retproc");
    let mut state = test_state();
    install_worker(&mut state);
    fs_bind(&mut state, &key, "wret");
    state.member_identity.insert(
        key.clone(),
        crate::model::ProcessIdentity {
            pid: key.pid,
            process_creation: key.creation.clone(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Games\\game.exe".to_owned(),
        },
    );
    state.born_first_exit.insert(key.clone());
    let retained_fs = RetainedRow {
        key: key.clone(),
        token: "wret".to_owned(),
        rect: Some(fs_rect()),
        maximized: true,
        fullscreen: true,
        facts: None,
    };
    oracle_inject(RET_HWND, fs_hints());
    let retained = [retained_fs];
    refresh_world_hints(&mut state, &[], &retained, &[]);
    refresh_world_hints(&mut state, &[], &retained, &[]);
    assert_eq!(
        calls(RET_HWND),
        0,
        "still-fullscreen retained row must not query"
    );
    assert!(
        !state.hint_logged.contains_key("wret"),
        "still-fullscreen retained row must carry no hint"
    );
    // First exit: non-fullscreen retained row under the mark queries
    // (preserved behavior the gate must not break) and proves.
    let mut state2 = test_state();
    install_worker(&mut state2);
    fs_bind(&mut state2, &key, "wret");
    state2.member_identity.insert(
        key.clone(),
        crate::model::ProcessIdentity {
            pid: key.pid,
            process_creation: key.creation.clone(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Games\\game.exe".to_owned(),
        },
    );
    state2.born_first_exit.insert(key.clone());
    let retained_exit = RetainedRow {
        key: key.clone(),
        token: "wret".to_owned(),
        rect: Some(fs_rect()),
        maximized: true,
        fullscreen: false,
        facts: None,
    };
    settle_until(&mut state2, &[], &[retained_exit], |state| {
        state.hint_logged.get("wret") == Some(&fs_hints())
    });
    assert_eq!(
        state2
            .hint_logged
            .get("wret")
            .copied()
            .and_then(|h| h.min_w),
        Some(320),
        "non-fullscreen first exit keeps its fresh hint"
    );
    assert_eq!(calls(RET_HWND), 1, "first exit queries exactly once");
    clear_pending_seams();
}

#[test]
fn hidden_live_fullscreen_claim_never_submits() {
    // N1: a hidden ordinary window hidden by workspace switch is neither
    // born-fullscreen nor retained-fullscreen, so the cached snapshot
    // looks eligible. The live fullscreen verdict must refuse submission
    // itself: zero worker jobs, zero fabricated hints.
    clear_pending_seams();
    reset_calls(BORN_HWND);
    let mut state = test_state();
    install_worker(&mut state);
    let key = fs_key(BORN_HWND, 9910, "livefsproc");
    fs_bind(&mut state, &key, "wlive");
    let identity = crate::model::ProcessIdentity {
        pid: key.pid,
        process_creation: key.creation.clone(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: "C:\\Games\\game.exe".to_owned(),
    };
    state.member_identity.insert(key.clone(), identity.clone());
    let claim = crate::model::WindowIdentity {
        hwnd: key.hwnd,
        process: identity,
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
    super::pending_seams::inject_live_fullscreen(key.hwnd, Some(true));
    oracle_inject(BORN_HWND, fs_hints());
    refresh_world_hints(&mut state, &[], &[], &[]);
    refresh_world_hints(&mut state, &[], &[], &[]);
    assert_eq!(
        calls(BORN_HWND),
        0,
        "live-fullscreen hidden claim must not submit a worker job"
    );
    assert!(
        !state.hint_logged.contains_key("wlive"),
        "live-fullscreen hidden claim fabricates no hints"
    );
    assert!(
        state
            .hint_entries
            .get(&key)
            .is_none_or(|entry| entry.offered.is_none()),
        "refused hidden lane offers nothing"
    );
    // Proven non-fullscreen live verdict submits exactly once.
    super::pending_seams::inject_live_fullscreen(key.hwnd, Some(false));
    settle_until(&mut state, &[], &[], |state| {
        state.hint_logged.get("wlive") == Some(&fs_hints())
    });
    assert_eq!(calls(BORN_HWND), 1, "proven non-fullscreen queries once");
    clear_pending_seams();
}
