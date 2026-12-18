use super::fake::{self, FakeWindow};
use super::{VisibilityMode, hide_managed_claim_with_mode, reveal_product_claim_to_with_mode};
use crate::model::{
    LEDGER_SCHEMA_VERSION, ProcessIdentity, RecoveryLedger, WindowClaimKind, WindowIdentity,
    WindowShowState,
};
use crate::storage::LedgerStore;
use std::path::{Path, PathBuf};

pub(super) const TAG: &str = "abcdef0123456789";

fn owner() -> ProcessIdentity {
    ProcessIdentity {
        pid: 999,
        process_creation: "owner-creation".to_owned(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: "C:\\owner.exe".to_owned(),
    }
}

fn target_process() -> ProcessIdentity {
    ProcessIdentity {
        pid: 4242,
        process_creation: "proc-creation".to_owned(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: "C:\\Apps\\app.exe".to_owned(),
    }
}

fn open_store(tag: &str, owner: &ProcessIdentity, windows: Vec<WindowIdentity>) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("omnitiler-na-mode-{}-{tag}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let store = LedgerStore::open(&dir).expect("ledger open");
    store
        .commit(&RecoveryLedger {
            v: LEDGER_SCHEMA_VERSION,
            owner: owner.clone(),
            windows,
            mouse_snap: None,
        })
        .expect("seed ledger");
    dir
}

fn hide_claim(hwnd: u64, minimized: bool) -> WindowIdentity {
    WindowIdentity {
        hwnd,
        process: target_process(),
        tag: TAG.to_owned(),
        kind: WindowClaimKind::Product,
        show: WindowShowState {
            minimized,
            maximized: false,
        },
        hide_uncertain: false,
    }
}

fn register_window(hwnd: u64, visible: bool, iconic: bool, nonce: Option<String>) {
    fake::register(
        hwnd,
        FakeWindow {
            pid: 4242,
            process: target_process(),
            nonce,
            member_tag: Some("member-tag-1".to_owned()),
            visible,
            iconic,
            maximized: false,
            alive: true,
            post_ok: true,
            defer: false,
        },
    );
}

#[test]
fn pumped_hide_records_pumped_post() {
    let owner = owner();
    let dir = open_store("hide-pumped", &owner, Vec::new());
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_window(9001, true, false, Some(TAG.to_owned()));
    let claim = hide_claim(9001, false);
    hide_managed_claim_with_mode(
        &store,
        &owner,
        &claim,
        &dir,
        VisibilityMode::PumpedShowAsync,
    )
    .expect("pumped hide");
    assert_eq!(fake::post_modes(), vec![(9001, true, true)]);
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nonactivating_flag_words_match_swp_expression() {
    // The actual `SetWindowPos` flag words in `post_async_pos` stay
    // pinned: hide `0x4097`, show `0x4057`. A flag change must update
    // the constants (and diagnostics vocabulary) with it.
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SWP_ASYNCWINDOWPOS, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SWP_SHOWWINDOW,
    };
    let hide = SWP_NOMOVE
        | SWP_NOSIZE
        | SWP_NOZORDER
        | SWP_NOACTIVATE
        | SWP_ASYNCWINDOWPOS
        | SWP_HIDEWINDOW;
    let show = SWP_NOMOVE
        | SWP_NOSIZE
        | SWP_NOZORDER
        | SWP_NOACTIVATE
        | SWP_ASYNCWINDOWPOS
        | SWP_SHOWWINDOW;
    assert_eq!(hide, super::NA_POS_HIDE_FLAGS);
    assert_eq!(show, super::NA_POS_SHOW_FLAGS);
}

#[test]
fn nonactivating_hide_records_unpumped_post() {
    let owner = owner();
    let dir = open_store("hide-na", &owner, Vec::new());
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_window(9002, true, false, Some(TAG.to_owned()));
    let claim = hide_claim(9002, false);
    hide_managed_claim_with_mode(
        &store,
        &owner,
        &claim,
        &dir,
        VisibilityMode::NonactivatingPos,
    )
    .expect("na hide");
    assert_eq!(fake::post_modes(), vec![(9002, true, false)]);
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nonactivating_reveal_minimized_falls_back_to_pumped() {
    let owner = owner();
    let claim = hide_claim(9003, true);
    let dir = open_store("reveal-min", &owner, vec![claim.clone()]);
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_window(9003, false, false, Some(TAG.to_owned()));
    reveal_product_claim_to_with_mode(
        &store,
        &owner,
        &claim,
        false,
        VisibilityMode::NonactivatingPos,
    )
    .expect("na minimized reveal");
    assert_eq!(fake::post_modes(), vec![(9003, false, true)]);
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nonactivating_reveal_plain_uses_unpumped_post() {
    let owner = owner();
    let claim = hide_claim(9004, false);
    let dir = open_store("reveal-plain", &owner, vec![claim.clone()]);
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_window(9004, false, false, Some(TAG.to_owned()));
    reveal_product_claim_to_with_mode(
        &store,
        &owner,
        &claim,
        false,
        VisibilityMode::NonactivatingPos,
    )
    .expect("na plain reveal");
    assert_eq!(fake::post_modes(), vec![(9004, false, false)]);
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The traced pumped post records the actual `ShowWindowAsync` call:
/// HWND, direction, command, verdict, and call/return stamps.
#[test]
fn traced_pumped_post_records_show_api_and_cmd() {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    register_window(9101, true, false, Some(TAG.to_owned()));
    let mut sink = super::VisibilityPostTrace::default();
    assert!(super::post_async_traced(9101, SW_HIDE, Some(&mut sink)));
    assert_eq!(sink.rows.len(), 1);
    let row = &sink.rows[0];
    assert_eq!(row.hwnd, 9101);
    assert!(row.hide);
    assert_eq!(row.api, super::VIEW_POST_API_SHOW);
    assert_eq!(row.flags, None);
    assert_eq!(row.cmd, Some(SW_HIDE));
    assert!(row.posted);
    assert!(row.call_mono_ms <= row.ret_mono_ms);
    // Unarmed posts run the same native effect with no record.
    assert!(super::post_async_traced(9101, SW_HIDE, None));
    fake::unregister_all();
}

/// The traced nonactivating post records the actual `SetWindowPos`
/// flag word, not the configured mode label.
#[test]
fn traced_pos_post_records_pos_api_and_flags() {
    register_window(9102, true, false, Some(TAG.to_owned()));
    let mut sink = super::VisibilityPostTrace::default();
    assert!(super::post_async_pos_traced(9102, true, Some(&mut sink)));
    assert_eq!(sink.rows.len(), 1);
    assert_eq!(sink.rows[0].api, super::VIEW_POST_API_POS);
    assert_eq!(sink.rows[0].flags, Some(super::NA_POS_HIDE_FLAGS));
    assert_eq!(sink.rows[0].cmd, None);
    assert!(sink.rows[0].hide && sink.rows[0].posted);
    assert!(super::post_async_pos_traced(9102, false, Some(&mut sink)));
    assert_eq!(sink.rows.len(), 2);
    assert_eq!(sink.rows[1].api, super::VIEW_POST_API_POS);
    assert_eq!(sink.rows[1].flags, Some(super::NA_POS_SHOW_FLAGS));
    assert!(!sink.rows[1].hide && sink.rows[1].posted);
    fake::unregister_all();
}

/// A refused native post still records the actual call with its
/// `false` verdict: the record names what ran, never success.
#[test]
fn traced_refused_post_records_posted_false() {
    fake::register(
        9103,
        FakeWindow {
            pid: 4242,
            process: target_process(),
            nonce: Some(TAG.to_owned()),
            member_tag: Some("member-tag-1".to_owned()),
            visible: true,
            iconic: false,
            maximized: false,
            alive: true,
            post_ok: false,
            defer: false,
        },
    );
    let mut sink = super::VisibilityPostTrace::default();
    assert!(!super::post_async_pos_traced(9103, true, Some(&mut sink)));
    assert_eq!(sink.rows.len(), 1);
    assert_eq!(sink.rows[0].api, super::VIEW_POST_API_POS);
    assert!(!sink.rows[0].posted);
    fake::unregister_all();
}

/// End-to-end traced hide/reveal records the executed API per post,
/// including the minimized-reveal fallback to the pumped path.
#[test]
fn traced_hide_reveal_records_executed_api() {
    let owner = owner();
    let dir = open_store("trace-api", &owner, Vec::new());
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_window(9104, true, false, Some(TAG.to_owned()));
    let claim = hide_claim(9104, false);
    let mut sink = super::VisibilityPostTrace::default();
    super::hide_managed_claim_with_mode_traced(
        &store,
        &owner,
        &claim,
        &dir,
        VisibilityMode::NonactivatingPos,
        Some(&mut sink),
    )
    .expect("traced na hide");
    assert_eq!(sink.rows.len(), 1);
    assert_eq!(sink.rows[0].api, super::VIEW_POST_API_POS);
    assert_eq!(sink.rows[0].flags, Some(super::NA_POS_HIDE_FLAGS));
    assert!(sink.rows[0].hide);
    // Plain reveal posts the nonactivating show.
    sink = super::VisibilityPostTrace::default();
    super::reveal_product_claim_to_with_mode_traced(
        &store,
        &owner,
        &claim,
        false,
        VisibilityMode::NonactivatingPos,
        Some(&mut sink),
    )
    .expect("traced na reveal");
    assert_eq!(sink.rows.len(), 1);
    assert_eq!(sink.rows[0].api, super::VIEW_POST_API_POS);
    assert_eq!(sink.rows[0].flags, Some(super::NA_POS_SHOW_FLAGS));
    assert!(!sink.rows[0].hide);
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A minimized restore keeps the pumped `SW_SHOWMINNOACTIVE` post even
/// in the nonactivating mode, and the record says so.
#[test]
fn traced_minimized_reveal_records_pumped_fallback() {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWMINNOACTIVE;
    let owner = owner();
    let claim = hide_claim(9105, true);
    let dir = open_store("trace-min", &owner, vec![claim.clone()]);
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_window(9105, false, false, Some(TAG.to_owned()));
    let mut sink = super::VisibilityPostTrace::default();
    super::reveal_product_claim_to_with_mode_traced(
        &store,
        &owner,
        &claim,
        false,
        VisibilityMode::NonactivatingPos,
        Some(&mut sink),
    )
    .expect("traced na minimized reveal");
    assert_eq!(sink.rows.len(), 1);
    assert_eq!(sink.rows[0].api, super::VIEW_POST_API_SHOW);
    assert_eq!(sink.rows[0].cmd, Some(SW_SHOWMINNOACTIVE));
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Early vetos (here: bad claim shape) record nothing: the sink never
/// infers a call from the configured mode.
#[test]
fn traced_hide_shape_refusal_records_nothing() {
    let owner = owner();
    let dir = open_store("trace-veto", &owner, Vec::new());
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    let mut bad = hide_claim(9106, false);
    bad.tag = "bad-tag".to_owned();
    let mut sink = super::VisibilityPostTrace::default();
    let result = super::hide_managed_claim_with_mode_traced(
        &store,
        &owner,
        &bad,
        &dir,
        VisibilityMode::NonactivatingPos,
        Some(&mut sink),
    );
    assert!(result.is_err());
    assert!(sink.rows.is_empty() && sink.total == 0);
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The source accumulator caps storage with an honest total: past the
/// row cap every executed post still counts, so the world-apply
/// omission derives from the total instead of a false zero.
#[test]
fn traced_source_storage_caps_with_honest_total() {
    use super::{MAX_VISIBILITY_POSTS, VisibilityPostDiag};
    let mut sink = super::VisibilityPostTrace::default();
    for n in 0..(MAX_VISIBILITY_POSTS + 3) {
        sink.push(VisibilityPostDiag {
            hwnd: 9200 + n as u64,
            hide: true,
            api: super::VIEW_POST_API_POS,
            flags: Some(super::NA_POS_HIDE_FLAGS),
            cmd: None,
            posted: true,
            call_mono_ms: 11,
            ret_mono_ms: 13,
            poll_wait_ms: 0,
            poll_sleeps: 0,
            poll_outcome: "not-run",
            ledger_ms: 0,
        });
    }
    assert_eq!(sink.rows.len(), MAX_VISIBILITY_POSTS);
    assert_eq!(sink.total, MAX_VISIBILITY_POSTS + 3);
    let (rows, total) = sink.take();
    assert_eq!(rows.len(), MAX_VISIBILITY_POSTS);
    assert_eq!(total, MAX_VISIBILITY_POSTS + 3);
    assert_eq!(rows[0].hwnd, 9200);
}

/// Over-cap joins never overwrite an earlier same-HWND row: once the
/// accumulator is full, a later post for a retained HWND was not
/// retained itself, so its poll/ledger joins skip instead of
/// stamping the earlier row. Within the cap the joins still land on
/// the latest same-HWND row only.
#[test]
fn traced_joins_skip_when_current_post_past_cap() {
    use super::{MAX_VISIBILITY_POSTS, PollNote, VisibilityPostDiag};
    let row = |hwnd: u64| VisibilityPostDiag {
        hwnd,
        hide: true,
        api: super::VIEW_POST_API_POS,
        flags: Some(super::NA_POS_HIDE_FLAGS),
        cmd: None,
        posted: true,
        call_mono_ms: 11,
        ret_mono_ms: 13,
        poll_wait_ms: 0,
        poll_sleeps: 0,
        poll_outcome: "not-run",
        ledger_ms: 0,
    };
    let mut sink = super::VisibilityPostTrace::default();
    for _ in 0..(MAX_VISIBILITY_POSTS + 2) {
        sink.push(row(4242));
    }
    sink.note_poll(
        4242,
        &PollNote {
            wait_ms: 9,
            sleeps: 2,
            outcome: "timeout",
        },
    );
    sink.note_ledger(4242, 7);
    assert_eq!(sink.rows.len(), MAX_VISIBILITY_POSTS);
    assert_eq!(sink.total, MAX_VISIBILITY_POSTS + 2);
    for kept in &sink.rows {
        assert_eq!(
            kept.poll_outcome, "not-run",
            "past-cap join overwrote: {kept:?}"
        );
        assert_eq!(kept.poll_sleeps, 0);
        assert_eq!(kept.poll_wait_ms, 0);
        assert_eq!(kept.ledger_ms, 0);
    }
    // Within cap: joins land on the latest same-HWND row only.
    let mut sink = super::VisibilityPostTrace::default();
    sink.push(row(4242));
    sink.push(row(4242));
    sink.note_poll(
        4242,
        &PollNote {
            wait_ms: 9,
            sleeps: 2,
            outcome: "timeout",
        },
    );
    sink.note_ledger(4242, 7);
    assert_eq!(sink.rows[0].poll_outcome, "not-run");
    assert_eq!(sink.rows[0].ledger_ms, 0);
    assert_eq!(sink.rows[1].poll_outcome, "timeout");
    assert_eq!(sink.rows[1].poll_wait_ms, 9);
    assert_eq!(sink.rows[1].poll_sleeps, 2);
    assert_eq!(sink.rows[1].ledger_ms, 7);
}

/// The traced post joins its poll wait onto the same row: an instantly
/// landing fake post observes with zero sleeps, a deferred fake post
/// times out after at least one 25 ms sleep, and a destroyed fake
/// reports the absent exit. Durations ride the poll's own start
/// instant (timeout exit guarantees `wait_ms >= budget`); the verdicts
/// themselves are unchanged.
#[test]
fn traced_post_joins_poll_wait_outcomes() {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    // Instant landing: the post flips visibility, first read observes.
    register_window(9301, true, false, Some(TAG.to_owned()));
    let mut sink = super::VisibilityPostTrace::default();
    super::post_visibility_traced(9301, SW_HIDE, false, 100, Some(&mut sink))
        .expect("instant hide observes");
    assert_eq!(sink.rows.len(), 1);
    assert_eq!(sink.rows[0].poll_outcome, "observed");
    assert_eq!(sink.rows[0].poll_sleeps, 0);
    fake::unregister_all();
    // Deferred landing: the post succeeds but never flips, so the poll
    // sleeps at least once and times out at the budget.
    fake::register(
        9302,
        FakeWindow {
            pid: 4242,
            process: target_process(),
            nonce: Some(TAG.to_owned()),
            member_tag: Some("member-tag-1".to_owned()),
            visible: true,
            iconic: false,
            maximized: false,
            alive: true,
            post_ok: true,
            defer: true,
        },
    );
    let mut sink = super::VisibilityPostTrace::default();
    let result = super::post_visibility_traced(9302, SW_HIDE, false, 40, Some(&mut sink));
    assert!(result.is_err(), "deferred hide must time out");
    assert_eq!(sink.rows.len(), 1);
    assert_eq!(sink.rows[0].poll_outcome, "timeout");
    assert!(sink.rows[0].poll_sleeps >= 1, "slept at least once");
    assert!(sink.rows[0].poll_wait_ms >= 40, "wait covers the budget");
    fake::unregister_all();
    // Destroyed window: the post itself refuses (no poll follows, the
    // row stays `not-run`); the poll alone reports the absent exit on
    // its first readback.
    fake::register(
        9303,
        FakeWindow {
            pid: 4242,
            process: target_process(),
            nonce: Some(TAG.to_owned()),
            member_tag: Some("member-tag-1".to_owned()),
            visible: true,
            iconic: false,
            maximized: false,
            alive: false,
            post_ok: true,
            defer: false,
        },
    );
    let mut sink = super::VisibilityPostTrace::default();
    let result = super::post_visibility_traced(9303, SW_HIDE, false, 100, Some(&mut sink));
    assert!(result.is_err(), "destroyed window cannot post");
    assert_eq!(sink.rows.len(), 1);
    assert_eq!(sink.rows[0].poll_outcome, "not-run");
    let mut note = super::PollNote::default();
    let result = super::poll_visibility_traced(9303, false, 100, false, Some(&mut note));
    assert!(result.is_err(), "destroyed window cannot observe");
    assert_eq!(note.outcome, "absent");
    assert_eq!(note.sleeps, 0);
    fake::unregister_all();
}

/// The traced rehire joins its poll onto the sink row: the pre-post
/// mark commit rides the row's `ledger_ms`, the returned claim reads
/// confirmed-unmarked in memory, and the durable bit stays
/// conservatively marked (no standalone clear commit on proven
/// hidden).
#[test]
fn traced_rehide_joins_poll_onto_sink() {
    let owner = owner();
    let claim = hide_claim(9304, false);
    let dir = open_store("trace-rehide", &owner, vec![claim.clone()]);
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_window(9304, true, false, Some(TAG.to_owned()));
    let mut sink = super::VisibilityPostTrace::default();
    let outcome = super::rehide_known_claim_traced(&store, &owner, &claim, Some(&mut sink))
        .expect("rehide corrected");
    let super::RehideOutcome::Confirmed(confirmed) = outcome else {
        panic!("instant rehide must confirm");
    };
    assert!(!confirmed.hide_uncertain, "returned claim clears in memory");
    assert_eq!(confirmed.hwnd, 9304);
    assert_eq!(confirmed.tag, claim.tag);
    assert_eq!(sink.rows.len(), 1);
    assert_eq!(sink.rows[0].hwnd, 9304);
    assert!(sink.rows[0].hide && sink.rows[0].posted);
    assert_eq!(sink.rows[0].poll_outcome, "observed");
    assert_eq!(
        raw_hide_uncertain(&dir, 9304),
        serde_json::json!(true),
        "durable bit stays conservatively marked until the next natural write"
    );
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Raw `hide_uncertain` JSON value for one HWND in the durable ledger
/// file: asserted as JSON (never a struct field) so this test band
/// keeps compiling before the field exists and pins the on-disk
/// literal the implementation must write.
fn raw_hide_uncertain(dir: &Path, hwnd: u64) -> serde_json::Value {
    let raw = std::fs::read_to_string(dir.join(crate::storage::LEDGER_FILE_NAME))
        .expect("durable ledger file");
    let ledger: serde_json::Value = serde_json::from_str(&raw).expect("durable ledger JSON");
    let windows = ledger["windows"].as_array().expect("ledger windows array");
    let window = windows
        .iter()
        .find(|w| w["hwnd"] == hwnd)
        .expect("ledger row for the hidden HWND");
    window["hide_uncertain"].clone()
}

fn register_deferred_window(hwnd: u64) {
    fake::register(
        hwnd,
        FakeWindow {
            pid: 4242,
            process: target_process(),
            nonce: Some(TAG.to_owned()),
            member_tag: Some("member-tag-1".to_owned()),
            visible: true,
            iconic: false,
            maximized: false,
            alive: true,
            post_ok: true,
            defer: true,
        },
    );
}

/// A-B (intent-first durable mark): the claim is committed with
/// `hide_uncertain` already true BEFORE the async post runs, so a
/// crash during the poll cannot lose the possibly-landed hide; the
/// deferred post then times out on a short budget and the ledger row
/// is still marked. The test lands the actual queued post explicitly
/// and the shared finish confirms it. Drives the real
/// prepare/commit/post/poll/finish primitives the wrapper composes.
#[test]
fn hide_uncertain_persisted_before_post_and_kept_on_timeout() {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    let owner = owner();
    let dir = open_store("hide-uncertain-before", &owner, Vec::new());
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_deferred_window(9401);
    let claim = hide_claim(9401, false);
    let (pre, held) = super::pre_hide_checks(&owner, &claim, &dir).expect("hide pre-read");
    let durable = super::durable_hide_claim(&claim, &pre);
    let mut ledger_ms = 0;
    assert!(matches!(
        super::commit_hide_claim(&store, &owner, &durable, &mut ledger_ms)
            .expect("commit before post"),
        super::HideCommit::Committed(_)
    ));
    assert_eq!(
        raw_hide_uncertain(&dir, 9401),
        serde_json::json!(true),
        "hide_uncertain must be durable before the async post"
    );
    assert!(
        fake::post_modes().is_empty(),
        "no visibility post may run before the marked commit"
    );
    let mut sink = super::VisibilityPostTrace::default();
    let result = super::post_visibility_traced(9401, SW_HIDE, false, 40, Some(&mut sink));
    let err = result.expect_err("deferred hide must time out");
    assert!(
        err.to_string().starts_with("uncertain:"),
        "timeout stays uncertain: {err}"
    );
    assert_eq!(sink.rows.len(), 1);
    assert!(sink.rows[0].posted && sink.rows[0].hide);
    assert_eq!(sink.rows[0].poll_outcome, "timeout");
    // B: still marked on timeout - the queued post may yet land.
    assert_eq!(
        raw_hide_uncertain(&dir, 9401),
        serde_json::json!(true),
        "hide_uncertain must survive the poll timeout"
    );
    // Land the actual queued deferred operation, then confirm through
    // the shared finish readback.
    assert!(
        fake::land_queued_post(9401),
        "the deferred post must be queued to land"
    );
    assert!(!fake::with(9401, |w| w.visible).expect("fake window"));
    assert!(matches!(
        super::classify_hide_finish(&owner, &claim, &held, pre.pid),
        super::HideFinish::Confirmed
    ));
    assert_eq!(fake::post_modes(), vec![(9401, true, true)]);
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

/// D (clear on confirmed hidden): the wrapper hide with a deferred
/// post scheduled to land during its poll confirms hidden. Per the
/// no-standalone-clear-commit rule the returned claim clears in
/// memory only: it reads `hide_uncertain: false` while the durable
/// row stays conservatively `true` until the next natural ledger
/// write flushes it (identical recovery while hidden).
#[test]
fn hide_confirmed_clears_hide_uncertain_in_returned_claim_only() {
    let owner = owner();
    let dir = open_store("hide-uncertain-confirmed", &owner, Vec::new());
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_deferred_window(9402);
    fake::schedule_queued_land_after_visibility_reads(9402, 2);
    let claim = hide_claim(9402, false);
    let mut sink = super::VisibilityPostTrace::default();
    let durable = super::hide_managed_claim_with_mode_traced(
        &store,
        &owner,
        &claim,
        &dir,
        VisibilityMode::PumpedShowAsync,
        Some(&mut sink),
    )
    .expect("deferred hide landing inside the poll confirms");
    assert_eq!(sink.rows.len(), 1);
    assert!(sink.rows[0].posted && sink.rows[0].hide);
    assert_eq!(sink.rows[0].poll_outcome, "observed");
    assert!(!fake::with(9402, |w| w.visible).expect("fake window"));
    assert_eq!(
        raw_hide_uncertain(&dir, 9402),
        serde_json::json!(true),
        "no standalone clear commit: the durable bit stays \
         conservatively marked until the next natural ledger write"
    );
    assert_eq!(
        serde_json::to_value(&durable).expect("returned claim JSON")["hide_uncertain"],
        serde_json::json!(false),
        "the returned durable claim must read cleared in memory"
    );
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

/// B (accepted post lacking proof): the wrapper hide over a deferred
/// post that never lands inside the poll returns `Ok` with the marked
/// claim - accepted, never synthetic success - and the durable row
/// stays marked. Landing the queued post afterwards lets
/// `observe_uncertain_hide` confirm it in memory.
#[test]
fn hide_uncertain_timeout_returns_ok_marked_claim() {
    let owner = owner();
    let dir = open_store("hide-uncertain-timeout", &owner, Vec::new());
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_deferred_window(9406);
    let claim = hide_claim(9406, false);
    let mut sink = super::VisibilityPostTrace::default();
    let durable = super::hide_managed_claim_with_mode_traced(
        &store,
        &owner,
        &claim,
        &dir,
        VisibilityMode::PumpedShowAsync,
        Some(&mut sink),
    )
    .expect("accepted post lacking proof returns Ok, not Err");
    assert!(
        durable.hide_uncertain,
        "timeout returns the marked claim: accepted, not proven"
    );
    assert_eq!(durable.hwnd, 9406);
    assert_eq!(durable.tag, claim.tag);
    assert_eq!(sink.rows.len(), 1);
    assert!(sink.rows[0].posted && sink.rows[0].hide);
    assert_eq!(sink.rows[0].poll_outcome, "timeout");
    assert_eq!(
        raw_hide_uncertain(&dir, 9406),
        serde_json::json!(true),
        "durable mark retained while the hide is unproven"
    );
    assert!(fake::with(9406, |w| w.visible).expect("fake window"));
    assert!(fake::land_queued_post(9406), "queued post lands");
    let observed =
        super::observe_uncertain_hide(&store, &owner, &durable).expect("observe after landing");
    let super::UncertainHideObservation::Confirmed(confirmed) = observed else {
        panic!("landed hide must observe confirmed");
    };
    assert!(!confirmed.hide_uncertain);
    assert_eq!(confirmed.tag, claim.tag);
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

/// B1 regression: a confirmed reused claim (externally revealed,
/// exact nonce/process, ledger row already present) re-hides
/// through the real product hide wrapper in either post mode with
/// a fresh post, exactly one ledger row, the original show
/// preimage retained (not the fresh iconic/maximized read), and no
/// extra synced clear on proven hidden.
#[test]
fn reused_claim_hide_confirmed_posts_both_modes_no_duplicate() {
    for (label, mode, pumped, hwnd) in [
        ("reused-pumped", VisibilityMode::PumpedShowAsync, true, 9501),
        ("reused-na", VisibilityMode::NonactivatingPos, false, 9502),
    ] {
        let owner = owner();
        let mut original = hide_claim(hwnd, false);
        original.show = WindowShowState {
            minimized: false,
            maximized: true,
        };
        let mut durable_row = original.clone();
        durable_row.hide_uncertain = true;
        let dir = open_store(label, &owner, vec![durable_row]);
        let store = LedgerStore::open(&dir).expect("ledger reopen");
        // The first hide proved hidden: the durable file still
        // reads marked, while the same-lease stage reads confirmed.
        store.stage_hide_cleared(&original);
        // Externally revealed again; the fresh read (iconic, not
        // maximized) differs from the original preimage on purpose.
        register_window(hwnd, true, true, Some(TAG.to_owned()));
        let mut sink = super::VisibilityPostTrace::default();
        let returned = super::hide_managed_claim_with_mode_traced(
            &store,
            &owner,
            &original,
            &dir,
            mode,
            Some(&mut sink),
        )
        .expect("confirmed reused claim re-hides");
        assert!(
            !returned.hide_uncertain,
            "proven hidden returns the claim cleared in memory"
        );
        assert_eq!(
            returned.show, original.show,
            "original show preimage retained for the reused claim"
        );
        assert_eq!(returned.process, original.process);
        assert_eq!(returned.tag, original.tag);
        assert_eq!(
            fake::post_modes(),
            vec![(hwnd, true, pumped)],
            "fresh post runs in the selected mode"
        );
        assert_eq!(sink.rows.len(), 1);
        assert!(sink.rows[0].posted && sink.rows[0].hide);
        let committed = store.committed().expect("committed").expect("ledger");
        let rows: Vec<_> = committed
            .windows
            .iter()
            .filter(|w| w.hwnd == hwnd)
            .collect();
        assert_eq!(rows.len(), 1, "exactly one claim row preserved");
        assert_eq!(rows[0].process, original.process);
        assert_eq!(rows[0].tag, original.tag);
        assert_eq!(rows[0].show, original.show);
        assert!(
            !rows[0].hide_uncertain,
            "same lease reads the staged clear after proven hidden"
        );
        assert_eq!(
            raw_hide_uncertain(&dir, hwnd),
            serde_json::json!(true),
            "no extra synced successful clear: durable bit stays marked"
        );
        assert_eq!(
            fake::with(hwnd, |w| w.nonce.clone()),
            Some(Some(TAG.to_owned())),
            "nonce untouched: no re-admission"
        );
        fake::unregister_all();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// B1 pending branch: the effective ledger row is still marked, so
/// the product wrapper returns that row without a duplicate post,
/// a duplicate row, or any nonce change, even when the caller
/// hands it the confirmed in-memory claim.
#[test]
fn reused_claim_hide_pending_row_returns_without_post() {
    let owner = owner();
    let mut original = hide_claim(9503, false);
    original.show = WindowShowState {
        minimized: false,
        maximized: true,
    };
    let mut pending_row = original.clone();
    pending_row.hide_uncertain = true;
    let dir = open_store("reused-pending", &owner, vec![pending_row.clone()]);
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_window(9503, true, true, Some(TAG.to_owned()));
    let mut sink = super::VisibilityPostTrace::default();
    let returned = super::hide_managed_claim_with_mode_traced(
        &store,
        &owner,
        &original,
        &dir,
        VisibilityMode::PumpedShowAsync,
        Some(&mut sink),
    )
    .expect("pending exact row returns the marked claim");
    assert_eq!(
        returned, pending_row,
        "effective pending row returned as-is"
    );
    assert!(
        fake::post_modes().is_empty(),
        "no duplicate post while the original hide is outstanding"
    );
    assert!(
        sink.rows.is_empty() && sink.total == 0,
        "no post means no traced row"
    );
    let committed = store.committed().expect("committed").expect("ledger");
    assert_eq!(committed.windows, vec![pending_row]);
    assert_eq!(raw_hide_uncertain(&dir, 9503), serde_json::json!(true));
    assert_eq!(
        fake::with(9503, |w| w.nonce.clone()),
        Some(Some(TAG.to_owned()))
    );
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

/// B1 collision branch: a same-HWND ledger row that is not the
/// exact `(hwnd, process, tag, Product)` claim refuses the re-hide
/// with no post, no row change, and the live nonce preserved.
#[test]
fn reused_claim_hide_collision_refuses_preserving_nonce() {
    let owner = owner();
    let mut colliding = hide_claim(9504, false);
    colliding.tag = "0123456789abcdef".to_owned();
    let dir = open_store("reused-collision", &owner, vec![colliding.clone()]);
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_window(9504, true, false, Some(TAG.to_owned()));
    let claim = hide_claim(9504, false);
    let result = super::hide_managed_claim_with_mode_traced(
        &store,
        &owner,
        &claim,
        &dir,
        VisibilityMode::PumpedShowAsync,
        None,
    );
    let err = result.expect_err("colliding ledger row must refuse");
    assert!(
        err.to_string().starts_with("refuse:"),
        "collision is a refusal, not absent/uncertain: {err}"
    );
    assert!(
        fake::post_modes().is_empty(),
        "no post may run against a colliding row"
    );
    let committed = store.committed().expect("committed").expect("ledger");
    assert_eq!(committed.windows, vec![colliding]);
    assert_eq!(
        fake::with(9504, |w| w.nonce.clone()),
        Some(Some(TAG.to_owned())),
        "collision must preserve the live nonce"
    );
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Observe-only classification: exact visible stays pending with no
/// mutation, exact hidden confirms in memory (staged lease-locally,
/// disk still marked), and nonce loss (recycled lifetime end)
/// retires the note.
#[test]
fn hide_uncertain_observe_pending_confirmed_retired() {
    let owner = owner();
    let mut marked = hide_claim(9405, false);
    marked.hide_uncertain = true;
    let dir = open_store("observe-uncertain", &owner, vec![marked.clone()]);
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_deferred_window(9405);
    let pending = super::observe_uncertain_hide(&store, &owner, &marked).expect("observe visible");
    assert!(
        matches!(pending, super::UncertainHideObservation::Pending),
        "exact visible stays pending"
    );
    assert_eq!(
        raw_hide_uncertain(&dir, 9405),
        serde_json::json!(true),
        "pending mutates nothing durable"
    );
    fake::with_mut(9405, |w| w.visible = false).expect("fake window");
    let observed = super::observe_uncertain_hide(&store, &owner, &marked).expect("observe hidden");
    let super::UncertainHideObservation::Confirmed(confirmed) = observed else {
        panic!("exact hidden must confirm");
    };
    assert!(!confirmed.hide_uncertain, "returned claim cleared");
    assert_eq!(confirmed.hwnd, 9405);
    assert_eq!(confirmed.tag, marked.tag);
    assert_eq!(confirmed.process, marked.process);
    assert_eq!(
        raw_hide_uncertain(&dir, 9405),
        serde_json::json!(true),
        "confirmed runs no clear commit: disk stays conservatively marked"
    );
    assert!(
        !store
            .committed()
            .expect("committed")
            .expect("ledger")
            .windows[0]
            .hide_uncertain,
        "same lease reads the staged clear as cleared"
    );
    // Definite lifetime end: nonce gone (recycled HWND).
    fake::with_mut(9405, |w| {
        w.visible = true;
        w.nonce = None;
    })
    .expect("fake window");
    let retired = super::observe_uncertain_hide(&store, &owner, &marked).expect("observe recycled");
    assert!(
        matches!(retired, super::UncertainHideObservation::Retired),
        "lifetime end retires"
    );
    assert!(
        store
            .committed()
            .expect("committed")
            .expect("ledger")
            .windows
            .is_empty(),
        "retired note removed from the ledger"
    );
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Unmarked input (a failed-recovery residue kept cleared in
/// memory): exact live lifetime classifies `Pending` unchanged in
/// either visibility, with no staged-clear cancel or re-stage, and
/// definite lifetime end still retires the note.
#[test]
fn hide_uncertain_observe_unmarked_live_pending_then_retired() {
    let owner = owner();
    let mut durable = hide_claim(9415, false);
    durable.hide_uncertain = true;
    let dir = open_store("observe-unmarked", &owner, vec![durable]);
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_window(9415, true, false, Some(TAG.to_owned()));
    let mut unmarked = hide_claim(9415, false);
    unmarked.hide_uncertain = false;
    store.stage_hide_cleared(&unmarked);
    let pending =
        super::observe_uncertain_hide(&store, &owner, &unmarked).expect("observe unmarked visible");
    assert!(
        matches!(pending, super::UncertainHideObservation::Pending),
        "unmarked exact-visible stays pending"
    );
    assert!(
        !store
            .committed()
            .expect("committed")
            .expect("ledger")
            .windows[0]
            .hide_uncertain,
        "visible unmarked input never cancels the staged clear"
    );
    store.cancel_hide_cleared(&unmarked);
    fake::with_mut(9415, |w| w.visible = false).expect("fake window");
    let pending =
        super::observe_uncertain_hide(&store, &owner, &unmarked).expect("observe unmarked hidden");
    assert!(
        matches!(pending, super::UncertainHideObservation::Pending),
        "unmarked exact-hidden is unchanged, never re-confirmed"
    );
    assert!(
        store
            .committed()
            .expect("committed")
            .expect("ledger")
            .windows[0]
            .hide_uncertain,
        "hidden unmarked input never re-stages a clear"
    );
    fake::with_mut(9415, |w| w.alive = false).expect("fake window");
    let retired = super::observe_uncertain_hide(&store, &owner, &unmarked)
        .expect("observe unmarked destroyed");
    assert!(
        matches!(retired, super::UncertainHideObservation::Retired),
        "lifetime end still retires an unmarked claim"
    );
    assert!(
        store
            .committed()
            .expect("committed")
            .expect("ledger")
            .windows
            .is_empty(),
        "retired note removed from the ledger"
    );
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

/// E (teardown hold): revealing a marked claim whose window is
/// exact-verified still visible persists - typed `Uncertain`, nonce
/// and ledger note kept, because the queued hide may yet land -
/// while the same visible proof on an unmarked claim retires as
/// already-visible exactly as before.
#[test]
fn hide_uncertain_marked_visible_teardown_persists_unmarked_retires() {
    let owner = owner();
    let mut marked = hide_claim(9410, false);
    marked.hide_uncertain = true;
    let unmarked = hide_claim(9411, false);
    let dir = open_store(
        "hide-uncertain-teardown",
        &owner,
        vec![marked.clone(), unmarked.clone()],
    );
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_window(9410, true, false, Some(TAG.to_owned()));
    register_window(9411, true, false, Some(TAG.to_owned()));
    let outcome = super::reveal_product_claim_to(&store, &owner, &marked, false)
        .expect("marked visible reveal resolves typed");
    assert!(matches!(outcome, super::super::ProductTeardown::Uncertain));
    assert_eq!(
        fake::with(9410, |w| w.nonce.clone()).expect("fake window"),
        Some(TAG.to_owned()),
        "marked visible keeps the window nonce"
    );
    let committed = store.committed().expect("committed").expect("ledger");
    assert!(
        committed.windows.iter().any(|w| w.hwnd == 9410),
        "marked visible keeps the ledger note"
    );
    let outcome = super::reveal_product_claim_to(&store, &owner, &unmarked, false)
        .expect("unmarked visible reveal");
    assert!(matches!(
        outcome,
        super::super::ProductTeardown::AlreadyVisible
    ));
    assert_eq!(
        fake::with(9411, |w| w.nonce.clone()).expect("fake window"),
        None,
        "unmarked visible retires the nonce as before"
    );
    let committed = store.committed().expect("committed").expect("ledger");
    assert!(
        !committed.windows.iter().any(|w| w.hwnd == 9411),
        "unmarked visible retires the ledger note as before"
    );
    assert!(
        committed.windows.iter().any(|w| w.hwnd == 9410),
        "marked note still persisted"
    );
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

/// `marked_visible` proof: true only for the exact marked,
/// exact-identity, still-visible claim, and it mutates nothing
/// (nonce and ledger note survive every probe).
#[test]
fn hide_uncertain_marked_visible_is_exact_and_nonmutating() {
    let owner = owner();
    let mut marked = hide_claim(9412, false);
    marked.hide_uncertain = true;
    let dir = open_store("marked-visible", &owner, vec![marked.clone()]);
    let store = LedgerStore::open(&dir).expect("ledger reopen");
    register_window(9412, true, false, Some(TAG.to_owned()));
    assert!(
        super::marked_visible(&owner, &marked),
        "exact marked visible proves"
    );
    let mut unmarked = marked.clone();
    unmarked.hide_uncertain = false;
    assert!(
        !super::marked_visible(&owner, &unmarked),
        "unmarked visible does not prove"
    );
    fake::with_mut(9412, |w| w.visible = false).expect("fake window");
    assert!(
        !super::marked_visible(&owner, &marked),
        "marked hidden does not prove"
    );
    fake::with_mut(9412, |w| w.visible = true).expect("fake window");
    let mut wrong_process = marked.clone();
    wrong_process.process.pid = 9999;
    assert!(
        !super::marked_visible(&owner, &wrong_process),
        "process mismatch does not prove"
    );
    fake::with_mut(9412, |w| w.nonce = None).expect("fake window");
    assert!(
        !super::marked_visible(&owner, &marked),
        "nonce mismatch does not prove"
    );
    assert_eq!(
        fake::with(9412, |w| w.nonce.clone()).expect("fake window"),
        None,
        "only the test flip changed the nonce: predicate removed nothing"
    );
    let committed = store.committed().expect("committed").expect("ledger");
    assert_eq!(committed.windows.len(), 1, "predicate retired no note");
    assert!(
        committed.windows[0].hide_uncertain,
        "durable mark untouched"
    );
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Finish classification after an accepted post: exact hidden with
/// the fence held confirms, nonce loss (recycled) and destruction
/// are lifetime ends, and still-visible is ambiguous - the branch
/// that keeps the marked accepted claim instead of losing the
/// in-session record on a readback error.
#[test]
fn hide_uncertain_finish_classification_branches() {
    let owner = owner();
    let claim = hide_claim(9413, false);
    register_window(9413, false, false, Some(TAG.to_owned()));
    let held = super::hold_target_verified(4242, &target_process()).expect("fake target holds");
    assert!(matches!(
        super::classify_hide_finish(&owner, &claim, &held, 4242),
        super::HideFinish::Confirmed
    ));
    fake::with_mut(9413, |w| w.visible = true).expect("fake window");
    assert!(matches!(
        super::classify_hide_finish(&owner, &claim, &held, 4242),
        super::HideFinish::Ambiguous
    ));
    fake::with_mut(9413, |w| {
        w.visible = false;
        w.nonce = None;
    })
    .expect("fake window");
    assert!(matches!(
        super::classify_hide_finish(&owner, &claim, &held, 4242),
        super::HideFinish::LifetimeEnd
    ));
    fake::with_mut(9413, |w| w.alive = false).expect("fake window");
    assert!(matches!(
        super::classify_hide_finish(&owner, &claim, &held, 4242),
        super::HideFinish::LifetimeEnd
    ));
    fake::unregister_all();
}
