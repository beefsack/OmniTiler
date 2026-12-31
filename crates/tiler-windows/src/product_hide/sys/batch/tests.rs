use super::super::fake::{self, FakeWindow};
use super::*;
use crate::model::{
    LEDGER_SCHEMA_VERSION, ProcessIdentity, RecoveryLedger, WindowClaimKind, WindowIdentity,
    WindowShowState,
};
use crate::storage::{LEDGER_FILE_NAME, LedgerStore};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn owner() -> ProcessIdentity {
    ProcessIdentity {
        pid: 999,
        process_creation: "owner-creation".to_owned(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: "C:\\owner.exe".to_owned(),
    }
}

fn target(pid: u32) -> ProcessIdentity {
    ProcessIdentity {
        pid,
        process_creation: format!("target-creation-{pid}"),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: format!("C:\\Apps\\app{pid}.exe"),
    }
}

fn tag(hwnd: u64) -> String {
    format!("{hwnd:016x}")
}

fn claim(hwnd: u64, pid: u32, marked: bool) -> WindowIdentity {
    WindowIdentity {
        hwnd,
        process: target(pid),
        tag: tag(hwnd),
        kind: WindowClaimKind::Product,
        show: WindowShowState::default(),
        hide_uncertain: marked,
    }
}

fn hide_reqs(claims: &[WindowIdentity]) -> Vec<BatchHideRequest> {
    claims
        .iter()
        .map(|claim| BatchHideRequest {
            claim: claim.clone(),
            mode: VisibilityMode::PumpedShowAsync,
        })
        .collect()
}
fn open_store(name: &str, owner: &ProcessIdentity, windows: Vec<WindowIdentity>) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("omnitiler-batch-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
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

fn register(hwnd: u64, pid: u32, visible: bool, post_ok: bool, defer: bool) {
    register_full(hwnd, pid, visible, post_ok, defer, true);
}

fn register_full(hwnd: u64, pid: u32, visible: bool, post_ok: bool, defer: bool, alive: bool) {
    fake::register(
        hwnd,
        FakeWindow {
            pid,
            process: target(pid),
            nonce: Some(tag(hwnd)),
            member_tag: Some("member-tag-1".to_owned()),
            visible,
            iconic: false,
            maximized: false,
            alive,
            post_ok,
            defer,
        },
    );
}

fn reopen(dir: &Path) -> LedgerStore {
    LedgerStore::open(dir).expect("ledger reopen")
}

fn committed_rows(store: &LedgerStore) -> Vec<WindowIdentity> {
    store
        .committed()
        .expect("committed read")
        .expect("committed ledger")
        .windows
}

fn raw_mark(dir: &Path, hwnd: u64) -> Option<bool> {
    let raw = std::fs::read_to_string(dir.join(LEDGER_FILE_NAME)).ok()?;
    let ledger: serde_json::Value = serde_json::from_str(&raw).ok()?;
    ledger["windows"]
        .as_array()?
        .iter()
        .find(|w| w["hwnd"] == hwnd)?
        .get("hide_uncertain")?
        .as_bool()
}

fn cleanup(dir: &Path) {
    fake::unregister_all();
    let _ = std::fs::remove_dir_all(dir);
}

thread_local! {
    static FAKE_DEADLINE: Cell<Option<(Instant, Duration)>> = const { Cell::new(None) };
}

/// Freeze the settlement clock for this test and advance it only on waits.
pub(super) struct FakeDeadline;

impl FakeDeadline {
    fn new() -> Self {
        FAKE_DEADLINE.with(|clock| {
            assert!(clock.get().is_none(), "nested fake deadline clocks");
            clock.set(Some((Instant::now(), Duration::ZERO)));
        });
        Self
    }

    pub(super) fn now() -> Instant {
        FAKE_DEADLINE.with(|clock| match clock.get() {
            Some((base, advanced)) => base + advanced,
            None => Instant::now(),
        })
    }

    fn advance(by: Duration) -> bool {
        FAKE_DEADLINE.with(|clock| {
            let Some((base, advanced)) = clock.get() else {
                return false;
            };
            clock.set(Some((base, advanced + by)));
            true
        })
    }

    fn elapsed(&self) -> Duration {
        FAKE_DEADLINE.with(|clock| clock.get().expect("fake deadline installed").1)
    }
}

pub(super) fn batch_sleep(slice: Duration) {
    if !FakeDeadline::advance(slice) {
        std::thread::sleep(slice);
    }
}

impl Drop for FakeDeadline {
    fn drop(&mut self) {
        FAKE_DEADLINE.with(|clock| clock.set(None));
    }
}

/// Scripted side-pump waiter: each wait performs one scripted action
/// (generation bump after a virtual delay, landing a queued post, killing
/// a window, or landing plus corrupting the ledger file), mirroring the
/// sink's bump-then-signal contract offline.
enum WaitAction {
    BumpAfter(Duration),
    Land(u64),
    Kill(u64),
    /// Land the queued post but break the pid fence: the fake pid
    /// changes while its process identity and nonce still match the
    /// claim, so the finish recheck is `Some` with a failed fence.
    Repid(u64, u32),
    LandAndCorrupt(u64, PathBuf),
}

struct ScriptedWaiter {
    generation: Cell<u64>,
    waits: RefCell<Vec<u32>>,
    actions: RefCell<VecDeque<WaitAction>>,
}

impl ScriptedWaiter {
    fn new(actions: Vec<WaitAction>) -> Self {
        Self {
            generation: Cell::new(0),
            waits: RefCell::new(Vec::new()),
            actions: RefCell::new(actions.into()),
        }
    }

    fn bump(&self) {
        self.generation.set(self.generation.get() + 1);
    }

    fn waits(&self) -> Vec<u32> {
        self.waits.borrow().clone()
    }
}

impl BatchVisibilityWaiter for ScriptedWaiter {
    fn generation(&self) -> u64 {
        self.generation.get()
    }

    fn wait_for_generation(&self, _from: u64, timeout_ms: u32) -> bool {
        self.waits.borrow_mut().push(timeout_ms);
        match self.actions.borrow_mut().pop_front() {
            Some(WaitAction::BumpAfter(delay)) => {
                assert!(FakeDeadline::advance(delay));
                self.bump();
                true
            }
            Some(WaitAction::Land(hwnd)) => {
                fake::land_queued_post(hwnd);
                self.bump();
                true
            }
            Some(WaitAction::Kill(hwnd)) => {
                fake::with_mut(hwnd, |w| w.alive = false);
                self.bump();
                true
            }
            Some(WaitAction::Repid(hwnd, pid)) => {
                fake::with_mut(hwnd, |w| w.pid = pid);
                fake::land_queued_post(hwnd);
                self.bump();
                true
            }
            Some(WaitAction::LandAndCorrupt(hwnd, path)) => {
                fake::land_queued_post(hwnd);
                std::fs::write(path, b"not json").expect("corrupt ledger");
                self.bump();
                true
            }
            None => {
                let timeout = Duration::from_millis(u64::from(timeout_ms));
                assert!(FakeDeadline::advance(timeout));
                false
            }
        }
    }
}

/// Waiter whose first `generation()` read lands the queued post and
/// bumps the generation. On the pre-fix settlement loop that read
/// sat after the snapshot, so the edge landed exactly in the
/// snapshot-to-wait gap and was consumed unseen. Waits follow the
/// trait contract (prompt return when the generation already moved
/// past `from`); a blocking timeout advances only the virtual clock.
struct GapEdgeWaiter {
    hwnd: u64,
    generation: Cell<u64>,
    armed: Cell<bool>,
    waits: RefCell<Vec<(u64, u32)>>,
}

impl GapEdgeWaiter {
    fn new(hwnd: u64) -> Self {
        Self {
            hwnd,
            generation: Cell::new(0),
            armed: Cell::new(true),
            waits: RefCell::new(Vec::new()),
        }
    }

    fn waits(&self) -> Vec<(u64, u32)> {
        self.waits.borrow().clone()
    }
}

impl BatchVisibilityWaiter for GapEdgeWaiter {
    fn generation(&self) -> u64 {
        if self.armed.replace(false) {
            fake::land_queued_post(self.hwnd);
            self.generation.set(self.generation.get() + 1);
        }
        self.generation.get()
    }

    fn wait_for_generation(&self, from: u64, timeout_ms: u32) -> bool {
        self.waits.borrow_mut().push((from, timeout_ms));
        if self.generation.get() != from {
            return true;
        }
        let timeout = Duration::from_millis(u64::from(timeout_ms));
        assert!(FakeDeadline::advance(timeout));
        false
    }
}

/// Instant hide batch: both windows confirm, every post precedes the
/// first settlement snapshot, the watcher is verified exactly once,
/// and proven-hidden clears stage lease-locally (committed reads
/// cleared, disk stays conservatively marked, no extra fsync).
#[test]
fn hide_batch_instant_confirms_posts_before_snapshots_watcher_once() {
    let owner = owner();
    let c1 = claim(10001, 5101, false);
    let c2 = claim(10002, 5102, false);
    let dir = open_store("instant", &owner, Vec::new());
    let store = reopen(&dir);
    register(10001, 5101, true, true, false);
    register(10002, 5102, true, true, false);
    crate::product_hide::sys::reset_verify_calls();
    let outcomes = hide_claims_batch(
        &store,
        &owner,
        &hide_reqs(&[c1.clone(), c2.clone()]),
        BatchHideContext::new(&dir),
    );
    assert_eq!(outcomes.len(), 2);
    for (outcome, input) in outcomes.iter().zip([&c1, &c2]) {
        let BatchHideOutcome::Confirmed(confirmed) = outcome else {
            panic!("instant hide must confirm: {outcome:?}");
        };
        assert!(!confirmed.hide_uncertain, "returned claim reads cleared");
        assert_eq!(confirmed.hwnd, input.hwnd);
        assert_eq!(confirmed.tag, input.tag);
    }
    assert_eq!(
        crate::product_hide::sys::verify_calls(),
        1,
        "watcher verified once for the whole phase"
    );
    assert_eq!(
        fake::post_modes(),
        vec![(10001, true, true), (10002, true, true)],
        "both posts issued in input order"
    );
    let ops = fake::op_log();
    let last_post = ops
        .iter()
        .rposition(|(op, _)| *op == 'p')
        .expect("posts ran");
    let first_snap = ops
        .iter()
        .position(|(op, _)| *op == 's')
        .expect("settlement snapshots ran");
    assert!(
        last_post < first_snap,
        "all posts precede settlement: {ops:?}"
    );
    let rows = committed_rows(&store);
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter().all(|w| !w.hide_uncertain),
        "staged clears read cleared through this lease"
    );
    assert_eq!(raw_mark(&dir, 10001), Some(true), "disk stays marked");
    assert_eq!(raw_mark(&dir, 10002), Some(true), "disk stays marked");
    cleanup(&dir);
}

fn assert_pending_shared_hide(name: &str, budget: Duration, waiter: &ScriptedWaiter) {
    let owner = owner();
    let claims = [
        claim(10011, 5111, false),
        claim(10012, 5112, false),
        claim(10013, 5113, false),
    ];
    let dir = open_store(name, &owner, Vec::new());
    let store = reopen(&dir);
    for c in &claims {
        register(c.hwnd, c.process.pid, true, true, true);
    }
    let mut sink = super::super::VisibilityPostTrace::default();
    let mut ctx = BatchHideContext::new(&dir);
    ctx.waiter = Some(waiter);
    ctx.sink = Some(&mut sink);
    let outcomes =
        hide_claims_batch_with_deadline(&store, &owner, &hide_reqs(&claims), ctx, budget);
    let [shared] = sink.batch_polls.as_slice() else {
        panic!("expected one settlement poll, got {:?}", sink.batch_polls);
    };
    assert_eq!(shared.poll.outcome, "batch-timeout");
    assert_eq!(
        (shared.first_ordinal, shared.count, shared.hide),
        (0, 3, true),
        "one shared timeout covers every hide post"
    );
    assert_eq!(outcomes.len(), 3);
    for (outcome, input) in outcomes.iter().zip(&claims) {
        let BatchHideOutcome::Pending(marked) = outcome else {
            panic!("unlanded post stays pending: {outcome:?}");
        };
        assert!(marked.hide_uncertain, "durable mark claim retained");
        assert_eq!(marked.hwnd, input.hwnd);
        assert_eq!(raw_mark(&dir, input.hwnd), Some(true));
    }
    assert_eq!(fake::post_modes().len(), 3, "all posts issued");
    cleanup(&dir);
}

#[test]
fn hide_batch_expired_budget_all_pending_marked() {
    let waiter = ScriptedWaiter::new(vec![]);
    assert_pending_shared_hide("expired-budget", Duration::ZERO, &waiter);
    assert!(waiter.waits().is_empty(), "an expired budget never blocks");
}

#[test]
fn hide_batch_shared_deadline_all_pending_marked() {
    let clock = FakeDeadline::new();
    let budget = Duration::from_millis(150);
    let waiter = ScriptedWaiter::new(vec![WaitAction::BumpAfter(Duration::from_millis(40))]);
    assert_pending_shared_hide("shared-deadline", budget, &waiter);
    assert_eq!(waiter.waits(), [150, 110]);
    assert_eq!(clock.elapsed(), budget);
}

/// Hookless delayed readback: with no waiter, a post landing after
/// deterministic snapshot reads confirms promptly (25 ms recheck
/// slices), far inside the phase deadline. The fake deadline makes
/// the prompt bound virtual: three reads land after two slices.
#[test]
fn hide_batch_hookless_delayed_readback_confirms_promptly() {
    let clock = FakeDeadline::new();
    let owner = owner();
    let c = claim(10021, 5121, false);
    let dir = open_store("hookless-delayed", &owner, Vec::new());
    let store = reopen(&dir);
    register(10021, 5121, true, true, true);
    fake::schedule_queued_land_after_visibility_reads(10021, 3);
    let outcomes = hide_claims_batch(
        &store,
        &owner,
        &hide_reqs(&[c]),
        BatchHideContext::new(&dir),
    );
    assert!(
        matches!(outcomes[0], BatchHideOutcome::Confirmed(_)),
        "delayed landing confirms: {:?}",
        outcomes[0]
    );
    assert_eq!(
        clock.elapsed(),
        Duration::from_millis(50),
        "landing observed after two 25 ms hookless slices, not the deadline"
    );
    cleanup(&dir);
}

/// Events never prove a post: a waiter generation bump without any
/// state change re-snapshots, finds the window still visible, and
/// the window settles Pending at the deadline. The fake deadline
/// expires the budget regardless of preparation time, while the
/// scripted bump and re-snapshot still run first.
#[test]
fn hide_batch_waiter_event_without_state_never_confirms() {
    let clock = FakeDeadline::new();
    let owner = owner();
    let c = claim(10031, 5131, false);
    let dir = open_store("waiter-bump", &owner, Vec::new());
    let store = reopen(&dir);
    register(10031, 5131, true, true, true);
    let waiter = ScriptedWaiter::new(vec![WaitAction::BumpAfter(Duration::ZERO)]);
    let mut ctx = BatchHideContext::new(&dir);
    ctx.waiter = Some(&waiter);
    let outcomes = hide_claims_batch_with_deadline(
        &store,
        &owner,
        &hide_reqs(&[c]),
        ctx,
        Duration::from_millis(150),
    );
    assert!(
        matches!(outcomes[0], BatchHideOutcome::Pending(_)),
        "event alone never confirms: {:?}",
        outcomes[0]
    );
    assert_eq!(waiter.waits(), [150, 150], "bump followed by timeout");
    assert_eq!(
        clock.elapsed(),
        Duration::from_millis(150),
        "the bump re-snapshotted, then the shared budget expired"
    );
    cleanup(&dir);
}

/// A waiter-driven landing confirms on the prompted snapshot.
#[test]
fn hide_batch_waiter_landing_confirms() {
    let clock = FakeDeadline::new();
    let owner = owner();
    let c = claim(10041, 5141, false);
    let dir = open_store("waiter-land", &owner, Vec::new());
    let store = reopen(&dir);
    register(10041, 5141, true, true, true);
    let waiter = ScriptedWaiter::new(vec![WaitAction::Land(10041)]);
    let mut ctx = BatchHideContext::new(&dir);
    ctx.waiter = Some(&waiter);
    let outcomes = hide_claims_batch(&store, &owner, &hide_reqs(&[c]), ctx);
    assert!(
        matches!(outcomes[0], BatchHideOutcome::Confirmed(_)),
        "landed post confirms: {:?}",
        outcomes[0]
    );
    assert_eq!(waiter.waits().len(), 1, "one prompted wake sufficed");
    assert_eq!(
        clock.elapsed(),
        Duration::ZERO,
        "prompt wake blocks nothing"
    );
    cleanup(&dir);
}

/// Generation race regression: the side-pump edge lands at the
/// waiter's first generation read - in the pre-fix loop, exactly in
/// the snapshot-to-wait gap, where it was consumed unseen (`from`
/// already included the bump) and settlement waited out the whole
/// deadline on an already-settled window. With the generation
/// captured before the snapshot the landing is observed at once:
/// confirmed with at most one prompt wake, far inside the deadline.
/// (On the old loop the edge is consumed unseen and the budget
/// expires; the fake clock expires it in one virtual wait.)
#[test]
fn hide_batch_waiter_gap_edge_not_consumed_unseen() {
    let clock = FakeDeadline::new();
    let owner = owner();
    let c = claim(10071, 5171, false);
    let dir = open_store("waiter-gap", &owner, Vec::new());
    let store = reopen(&dir);
    register(10071, 5171, true, true, true);
    let waiter = GapEdgeWaiter::new(10071);
    let mut ctx = BatchHideContext::new(&dir);
    ctx.waiter = Some(&waiter);
    let outcomes = hide_claims_batch_with_deadline(
        &store,
        &owner,
        &hide_reqs(&[c]),
        ctx,
        Duration::from_millis(400),
    );
    assert!(
        matches!(outcomes[0], BatchHideOutcome::Confirmed(_)),
        "gap landing confirms: {:?}",
        outcomes[0]
    );
    assert_eq!(
        clock.elapsed(),
        Duration::ZERO,
        "settled window must not wait out the deadline"
    );
    assert!(
        waiter.waits().len() <= 1,
        "at most one prompt wake: {:?}",
        waiter.waits()
    );
    cleanup(&dir);
}

/// Gate refusals (never posted) and rejected posts share one cleanup
/// write: new rows are removed (then orphan nonce cleanup runs),
/// exact re-armed rows are only unwound (row and nonce kept).
#[test]
fn hide_batch_gate_refuse_and_postfail_cleanup_new_vs_rearmed() {
    let owner = owner();
    // A: new row, gate-refused. B: exact confirmed row (original
    // minimized preimage), gate-refused. C: new row, post rejected.
    // D: exact confirmed row, post rejected.
    let a = claim(10051, 5151, false);
    let mut b_seed = claim(10052, 5152, false);
    b_seed.show.minimized = true;
    let b = claim(10052, 5152, false);
    let c = claim(10053, 5153, false);
    let d_seed = claim(10054, 5154, false);
    let d = d_seed.clone();
    let dir = open_store("gate-cleanup", &owner, vec![b_seed, d_seed]);
    let store = reopen(&dir);
    register(10051, 5151, true, true, false);
    register(10052, 5152, true, true, false);
    register(10053, 5153, true, false, false);
    register(10054, 5154, true, false, false);
    let gate_seen: RefCell<Vec<u64>> = RefCell::new(Vec::new());
    let gate = |check: &BatchGateCheck| {
        gate_seen.borrow_mut().push(check.hwnd);
        assert!(check.snapshot.visible, "gate receives the fresh snapshot");
        assert_eq!(
            check.snapshot.nonce.as_deref(),
            Some(check.claim.tag.as_str()),
            "gate snapshot carries the exact nonce"
        );
        if check.hwnd == 10051 || check.hwnd == 10052 {
            BatchGateVerdict::Refuse
        } else {
            BatchGateVerdict::Allow
        }
    };
    let mut ctx = BatchHideContext::new(&dir);
    ctx.gate = Some(&gate);
    let outcomes = hide_claims_batch(&store, &owner, &hide_reqs(&[a, b, c, d]), ctx);
    assert_eq!(
        *gate_seen.borrow(),
        vec![10051, 10052, 10053, 10054],
        "gate revalidates right before each post, in input order"
    );
    assert!(matches!(
        outcomes[0],
        BatchHideOutcome::Refused("gate-refused")
    ));
    assert!(matches!(
        outcomes[1],
        BatchHideOutcome::Refused("gate-refused")
    ));
    assert!(matches!(outcomes[2], BatchHideOutcome::PostFailed));
    assert!(matches!(outcomes[3], BatchHideOutcome::PostFailed));
    assert_eq!(
        fake::post_modes(),
        vec![(10053, true, true), (10054, true, true)],
        "gate-refused windows never post"
    );
    let rows = committed_rows(&store);
    let remaining: Vec<u64> = rows.iter().map(|w| w.hwnd).collect();
    assert_eq!(
        remaining,
        vec![10052, 10054],
        "new rows removed; exact rows kept"
    );
    assert!(
        rows.iter().all(|w| !w.hide_uncertain),
        "re-armed marks unwound, never deleted"
    );
    let b_row = rows.iter().find(|w| w.hwnd == 10052).expect("re-armed row");
    assert!(b_row.show.minimized, "original preimage retained on re-arm");
    assert_eq!(
        fake::with(10051, |w| w.nonce.clone()),
        Some(None),
        "orphan nonce cleaned for the removed new row"
    );
    assert_eq!(
        fake::with(10053, |w| w.nonce.clone()),
        Some(None),
        "orphan nonce cleaned for the rejected new row"
    );
    assert_eq!(
        fake::with(10052, |w| w.nonce.clone()),
        Some(Some(tag(10052))),
        "exact row keeps its nonce"
    );
    assert_eq!(
        fake::with(10054, |w| w.nonce.clone()),
        Some(Some(tag(10054))),
        "exact row keeps its nonce"
    );
    cleanup(&dir);
}

/// A hook-pending gate verdict is pre-post interruption, not genuine
/// uncertainty: the peer still posts and confirms, the interrupted
/// window never posts, its bulk-committed new row is removed (or its
/// exact re-armed mark unwound) by the shared cleanup write, and the
/// outcome is the distinct `HookPending`, never `Uncertain`.
#[test]
fn hide_batch_hook_pending_gate_cleans_prepost_row_without_posting() {
    let owner = owner();
    let posted = claim(10081, 5181, false);
    let new_row = claim(10082, 5182, false);
    let rearmed = claim(10083, 5183, false);
    let dir = open_store("gate-hook-pending", &owner, vec![rearmed.clone()]);
    let store = reopen(&dir);
    register(10081, 5181, true, true, false);
    register(10082, 5182, true, true, false);
    register(10083, 5183, true, true, false);
    let gate = |check: &BatchGateCheck| {
        if check.hwnd == 10081 {
            BatchGateVerdict::Allow
        } else {
            BatchGateVerdict::HookPending
        }
    };
    let mut ctx = BatchHideContext::new(&dir);
    ctx.gate = Some(&gate);
    let outcomes = hide_claims_batch(&store, &owner, &hide_reqs(&[posted, new_row, rearmed]), ctx);
    assert!(
        matches!(outcomes[0], BatchHideOutcome::Confirmed(_)),
        "the cleanly gated peer confirms: {:?}",
        outcomes[0]
    );
    assert!(
        matches!(outcomes[1], BatchHideOutcome::HookPending),
        "pre-post hook interruption is distinct from Uncertain: {:?}",
        outcomes[1]
    );
    assert!(
        matches!(outcomes[2], BatchHideOutcome::HookPending),
        "re-armed interruption is also HookPending: {:?}",
        outcomes[2]
    );
    assert_eq!(
        fake::post_modes(),
        vec![(10081, true, true)],
        "interrupted windows never post"
    );
    let rows = committed_rows(&store);
    let remaining: Vec<u64> = rows.iter().map(|w| w.hwnd).collect();
    assert_eq!(
        remaining,
        vec![10083, 10081],
        "confirmed peer row stands; interrupted new row removed; exact row kept"
    );
    let rearmed_row = rows.iter().find(|w| w.hwnd == 10083).expect("exact row");
    assert!(
        !rearmed_row.hide_uncertain,
        "re-armed mark unwound by cleanup, never left armed"
    );
    assert_eq!(
        fake::with(10082, |w| w.nonce.clone()),
        Some(None),
        "orphan nonce cleaned for the removed new row"
    );
    assert_eq!(
        fake::with(10083, |w| w.nonce.clone()),
        Some(Some(tag(10083))),
        "exact row keeps its nonce"
    );
    cleanup(&dir);
}

/// A hook-pending reveal gate verdict never posts and keeps the
/// claim row and nonce exactly like genuine `Uncertain`, but settles
/// as the distinct `HookPending`; a cleanly gated peer still reveals.
#[test]
fn reveal_batch_hook_pending_gate_keeps_claim_without_posting() {
    let owner = owner();
    let revealed = claim(10181, 5281, true);
    let interrupted = claim(10182, 5282, true);
    let dir = open_store(
        "reveal-hook-pending",
        &owner,
        vec![revealed.clone(), interrupted.clone()],
    );
    let store = reopen(&dir);
    register(10181, 5281, false, true, false);
    register(10182, 5282, false, true, false);
    let gate = |check: &BatchGateCheck| {
        if check.hwnd == 10181 {
            BatchGateVerdict::Allow
        } else {
            BatchGateVerdict::HookPending
        }
    };
    let ctx = BatchRevealContext {
        gate: Some(&gate),
        ..Default::default()
    };
    let requests = vec![
        BatchRevealRequest {
            claim: revealed,
            minimized: false,
        },
        BatchRevealRequest {
            claim: interrupted,
            minimized: false,
        },
    ];
    let outcomes = reveal_claims_batch(&store, &owner, &requests, ctx);
    assert!(
        matches!(outcomes[0], BatchRevealOutcome::Revealed(_)),
        "the cleanly gated peer reveals: {:?}",
        outcomes[0]
    );
    assert!(
        matches!(outcomes[1], BatchRevealOutcome::HookPending(_)),
        "pre-post hook interruption keeps its claim distinctly: {:?}",
        outcomes[1]
    );
    assert_eq!(
        fake::post_modes(),
        vec![(10181, false, true)],
        "the interrupted window never posts"
    );
    let remaining: Vec<u64> = committed_rows(&store).iter().map(|w| w.hwnd).collect();
    assert_eq!(remaining, vec![10182], "interrupted row retained");
    assert_eq!(
        fake::with(10182, |w| w.nonce.clone()),
        Some(Some(tag(10182))),
        "interrupted nonce retained"
    );
    cleanup(&dir);
}

/// Cleanup-commit failure (ledger corrupted between the bulk commit
/// and settlement): the rejected window reports Uncertain with its
/// durable marked claim preserved and its nonce retained.
#[test]
fn hide_batch_cleanup_commit_failure_preserves_marked_claim() {
    let owner = owner();
    let c = claim(10061, 5161, false);
    let dir = open_store("cleanup-fail", &owner, Vec::new());
    let store = reopen(&dir);
    register(10061, 5161, true, false, false);
    let ledger_path = dir.join(LEDGER_FILE_NAME);
    let gate = move |_check: &BatchGateCheck| {
        std::fs::write(&ledger_path, b"not json").expect("corrupt ledger");
        BatchGateVerdict::Allow
    };
    let mut ctx = BatchHideContext::new(&dir);
    ctx.gate = Some(&gate);
    let outcomes = hide_claims_batch(&store, &owner, &hide_reqs(&[c]), ctx);
    let BatchHideOutcome::Uncertain(marked) = &outcomes[0] else {
        panic!("cleanup failure must report uncertain: {:?}", outcomes[0]);
    };
    assert!(marked.hide_uncertain, "durable marked claim preserved");
    assert_eq!(marked.hwnd, 10061);
    assert_eq!(
        fake::with(10061, |w| w.nonce.clone()),
        Some(Some(tag(10061))),
        "nonce retained while the marked row stands"
    );
    assert_eq!(fake::post_modes(), vec![(10061, true, true)]);
    cleanup(&dir);
}

/// Cleanup failure rewrites `HookPending` to `Uncertain`.
#[test]
fn hide_batch_hook_pending_cleanup_failure_reports_uncertain() {
    let owner = owner();
    let c = claim(10091, 5191, false);
    let dir = open_store("hook-pending-cleanup-fail", &owner, Vec::new());
    let store = reopen(&dir);
    register(10091, 5191, true, true, false);
    let ledger_path = dir.join(LEDGER_FILE_NAME);
    let gate = move |_check: &BatchGateCheck| {
        std::fs::write(&ledger_path, b"not json").expect("corrupt ledger");
        BatchGateVerdict::HookPending
    };
    let mut ctx = BatchHideContext::new(&dir);
    ctx.gate = Some(&gate);
    let outcomes = hide_claims_batch(&store, &owner, &hide_reqs(&[c]), ctx);
    let BatchHideOutcome::Uncertain(marked) = &outcomes[0] else {
        panic!("cleanup failure must report uncertain: {:?}", outcomes[0]);
    };
    assert!(marked.hide_uncertain, "durable marked claim preserved");
    assert!(
        fake::post_modes().is_empty(),
        "interrupted window never posts"
    );
    assert_eq!(
        fake::with(10091, |w| w.nonce.clone()),
        Some(Some(tag(10091))),
        "nonce retained while the marked row stands"
    );
    cleanup(&dir);
}

/// Exact pending rows skip without a post; same-HWND collisions
/// refuse without a post or a write.
#[test]
fn hide_batch_already_pending_and_collision_skip_posts() {
    let owner = owner();
    let pending = claim(10071, 5171, true);
    let mut collision_seed = claim(10072, 5172, false);
    collision_seed.tag = "ffffffffffffffff".to_owned();
    let collision_input = claim(10072, 5172, false);
    let dir = open_store(
        "pending-collision",
        &owner,
        vec![pending.clone(), collision_seed],
    );
    let store = reopen(&dir);
    register(10071, 5171, true, true, false);
    register(10072, 5172, true, true, false);
    let outcomes = hide_claims_batch(
        &store,
        &owner,
        &hide_reqs(&[pending, collision_input]),
        BatchHideContext::new(&dir),
    );
    let BatchHideOutcome::AlreadyPending(row) = &outcomes[0] else {
        panic!("marked exact row skips unposted: {:?}", outcomes[0]);
    };
    assert!(row.hide_uncertain);
    assert!(matches!(
        outcomes[1],
        BatchHideOutcome::Refused("ledger-collision")
    ));
    assert!(
        fake::post_modes().is_empty(),
        "neither window posts: {:?}",
        fake::post_modes()
    );
    assert_eq!(raw_mark(&dir, 10071), Some(true), "pending row untouched");
    cleanup(&dir);
}

/// Lifetime end proven at settlement (window destroyed after its
/// post) retires the accepted row as Absent.
#[test]
fn hide_batch_lifetime_end_at_settle_retires_row() {
    let clock = FakeDeadline::new();
    let owner = owner();
    let c = claim(10081, 5181, false);
    let dir = open_store("lifetime-settle", &owner, Vec::new());
    let store = reopen(&dir);
    register(10081, 5181, true, true, true);
    let waiter = ScriptedWaiter::new(vec![WaitAction::Kill(10081)]);
    let mut ctx = BatchHideContext::new(&dir);
    ctx.waiter = Some(&waiter);
    let outcomes = hide_claims_batch(&store, &owner, &hide_reqs(&[c]), ctx);
    assert!(
        matches!(outcomes[0], BatchHideOutcome::Absent),
        "proven lifetime end retires: {:?}",
        outcomes[0]
    );
    assert!(
        committed_rows(&store).is_empty(),
        "accepted row retired by the settlement commit"
    );
    assert_eq!(
        clock.elapsed(),
        Duration::ZERO,
        "prompt kill wake blocks nothing"
    );
    cleanup(&dir);
}

/// Lifetime end proven at the pre-post recheck for a RE-ARMED row:
/// the primer's gate kills the target after the bulk commit re-armed
/// its exact row and before the target's recheck/post. The row must
/// be removed (not merely unwound) and no post may run for it.
#[test]
fn hide_batch_rearmed_prepost_lifetime_end_removes_row_without_posting() {
    let owner = owner();
    let primer = claim(10301, 5301, false);
    let mut target_seed = claim(10302, 5302, false);
    target_seed.show.minimized = true;
    let target = claim(10302, 5302, false);
    let dir = open_store("rearmed-prepost-lifetime", &owner, vec![target_seed]);
    let store = reopen(&dir);
    register(10301, 5301, true, true, false);
    register(10302, 5302, true, true, false);
    let gate = |check: &BatchGateCheck| {
        if check.hwnd == 10301 {
            fake::with_mut(10302, |w| w.alive = false);
        }
        BatchGateVerdict::Allow
    };
    let mut ctx = BatchHideContext::new(&dir);
    ctx.gate = Some(&gate);
    let outcomes = hide_claims_batch(&store, &owner, &hide_reqs(&[primer, target]), ctx);
    assert!(
        matches!(outcomes[0], BatchHideOutcome::Confirmed(_)),
        "primer hides normally: {:?}",
        outcomes[0]
    );
    assert!(
        matches!(outcomes[1], BatchHideOutcome::Absent),
        "proven pre-post lifetime end retires the re-armed row: {:?}",
        outcomes[1]
    );
    assert_eq!(
        fake::post_modes(),
        vec![(10301, true, true)],
        "the dead re-armed target never posts"
    );
    let rows = committed_rows(&store);
    assert!(
        rows.iter().all(|w| w.hwnd != 10302),
        "re-armed row removed, not unwound and left standing: {rows:?}"
    );
    assert!(
        rows.iter().any(|w| w.hwnd == 10301),
        "primer row retained: {rows:?}"
    );
    cleanup(&dir);
}

/// Batch trace accounting: rows record the actual API with zero
/// per-row poll/ledger times; the shared wait and bulk ledger costs
/// sit once on the accumulator.
#[test]
fn hide_batch_trace_shared_poll_accounting() {
    let owner = owner();
    let claims = [claim(10091, 5191, false), claim(10092, 5192, false)];
    let dir = open_store("trace", &owner, Vec::new());
    let store = reopen(&dir);
    register(10091, 5191, true, true, false);
    register(10092, 5192, true, true, false);
    let mut sink = super::super::VisibilityPostTrace::default();
    let mut ctx = BatchHideContext::new(&dir);
    ctx.sink = Some(&mut sink);
    let outcomes = hide_claims_batch(&store, &owner, &hide_reqs(&claims), ctx);
    assert!(
        outcomes
            .iter()
            .all(|o| matches!(o, BatchHideOutcome::Confirmed(_)))
    );
    assert_eq!(sink.total, 2);
    assert_eq!(sink.rows.len(), 2);
    for row in &sink.rows {
        assert_eq!(row.api, super::super::VIEW_POST_API_SHOW);
        assert!(row.hide && row.posted);
        assert_eq!(
            row.poll_outcome, "batch",
            "shared poll labelled, not per-row"
        );
        assert_eq!(row.poll_wait_ms, 0, "no fabricated per-window poll time");
        assert_eq!(row.poll_sleeps, 0);
        assert_eq!(row.ledger_ms, 0, "bulk ledger cost is batch-level");
    }
    assert_eq!(sink.batch_polls.len(), 1, "shared wait recorded once");
    let shared = sink.batch_polls[0];
    assert_eq!(shared.poll.outcome, "batch-observed");
    assert_eq!(
        (shared.first_ordinal, shared.count, shared.hide),
        (0, 2, true),
        "join range covers exactly this phase's posts"
    );
    cleanup(&dir);
}
/// Two batches sharing one sink in a single drained pass: each batch
/// records its own shared poll note (never overwritten by the next),
/// and every row of both batches carries the shared "batch" poll
/// label with zero fabricated per-row poll time.
#[test]
fn hide_batches_share_sink_without_overwriting_poll_notes() {
    let owner = owner();
    let first = [claim(10211, 5211, false), claim(10212, 5212, false)];
    let second = [claim(10213, 5213, false), claim(10214, 5214, false)];
    let dir = open_store("trace-two-batches", &owner, Vec::new());
    let store = reopen(&dir);
    for c in first.iter().chain(&second) {
        register(c.hwnd, c.process.pid, true, true, false);
    }
    let mut sink = super::super::VisibilityPostTrace::default();
    for batch in [&first, &second] {
        let mut ctx = BatchHideContext::new(&dir);
        ctx.sink = Some(&mut sink);
        let outcomes = hide_claims_batch(&store, &owner, &hide_reqs(batch), ctx);
        assert!(
            outcomes
                .iter()
                .all(|o| matches!(o, BatchHideOutcome::Confirmed(_)))
        );
    }
    assert_eq!(sink.rows.len(), 4, "both batches recorded their rows");
    assert_eq!(
        sink.batch_polls.len(),
        2,
        "one shared poll note per batch, in batch order"
    );
    assert!(
        sink.batch_polls
            .iter()
            .all(|note| note.poll.outcome == "batch-observed")
    );
    assert_eq!(
        (
            sink.batch_polls[0].first_ordinal,
            sink.batch_polls[0].count,
            sink.batch_polls[0].hide
        ),
        (0, 2, true),
        "first same-direction batch joins rows 0..2"
    );
    assert_eq!(
        (
            sink.batch_polls[1].first_ordinal,
            sink.batch_polls[1].count,
            sink.batch_polls[1].hide
        ),
        (2, 2, true),
        "second same-direction batch joins rows 2..4, not the first batch's"
    );
    let ledger_sum: u64 = sink.batch_polls.iter().map(|note| note.ledger_ms).sum();
    assert_eq!(
        ledger_sum, sink.batch_ledger_ms,
        "every bulk commit lands on exactly one join note"
    );
    assert!(
        sink.rows.iter().all(|row| row.poll_outcome == "batch"
            && row.poll_wait_ms == 0
            && row.poll_sleeps == 0
            && row.ledger_ms == 0),
        "shared poll/ledger stay batch-level on every row: {:?}",
        sink.rows
    );
    cleanup(&dir);
}

/// Rejection-only batch drained in production order (`take()` before
/// `take_batch()`, as in `drain_visibility_posts`): no post was
/// accepted, so no shared poll ran and the open phase finalizes as
/// `not-run`. The note must keep its range/count over the rejected
/// rows instead of reading a zeroed total.
#[test]
fn hide_batch_all_rejected_trace_drain_order_keeps_not_run_note() {
    let owner = owner();
    let claims = [claim(10311, 5311, false), claim(10312, 5312, false)];
    let dir = open_store("trace-all-rejected", &owner, Vec::new());
    let store = reopen(&dir);
    register(10311, 5311, true, false, false);
    register(10312, 5312, true, false, false);
    let mut sink = super::super::VisibilityPostTrace::default();
    let mut ctx = BatchHideContext::new(&dir);
    ctx.sink = Some(&mut sink);
    let outcomes = hide_claims_batch(&store, &owner, &hide_reqs(&claims), ctx);
    assert!(
        outcomes
            .iter()
            .all(|o| matches!(o, BatchHideOutcome::PostFailed)),
        "every post rejected: {outcomes:?}"
    );
    let (rows, total) = sink.take();
    let (batch_polls, _ledger_ms) = sink.take_batch();
    assert_eq!(total, 2, "both rejected posts counted");
    assert_eq!(rows.len(), 2, "both rejected rows retained");
    assert!(
        rows.iter()
            .all(|row| row.hide && !row.posted && row.poll_outcome == "not-run"),
        "rejected rows carry no poll: {rows:?}"
    );
    assert_eq!(
        batch_polls.len(),
        1,
        "unnoted batch still finalizes one not-run note"
    );
    let note = batch_polls[0];
    assert_eq!(
        (note.first_ordinal, note.count, note.hide),
        (0, 2, true),
        "not-run range covers exactly the rejected posts"
    );
    assert_eq!(note.poll.outcome, "not-run");
    assert_eq!((note.poll.wait_ms, note.poll.sleeps), (0, 0));
    cleanup(&dir);
}

/// Mixed reveal batch: revealed / already-visible / retired /
/// pending-hold / genuine-error in input order, one retirement
/// commit trimming exactly the proved rows.
#[test]
fn reveal_batch_mixed_outcomes_and_retirement() {
    let owner = owner();
    let revealed = claim(10101, 5201, false);
    let visible = claim(10102, 5202, false);
    let hold = claim(10103, 5203, true);
    let absent = claim(10104, 5204, false);
    let genuine = claim(10105, 5205, false);
    let seed_rows = vec![
        revealed.clone(),
        visible.clone(),
        hold.clone(),
        absent.clone(),
        genuine.clone(),
    ];
    let dir = open_store("reveal-mixed", &owner, seed_rows.clone());
    let store = reopen(&dir);
    register(10101, 5201, false, true, false);
    register(10102, 5202, true, true, false);
    register(10103, 5203, true, true, false);
    register_full(10104, 5204, false, true, false, false);
    register(10105, 5205, false, false, false);
    let requests: Vec<BatchRevealRequest> = seed_rows
        .iter()
        .map(|c| BatchRevealRequest {
            claim: c.clone(),
            minimized: c.show.minimized,
        })
        .collect();
    let outcomes = reveal_claims_batch(&store, &owner, &requests, BatchRevealContext::default());
    assert_eq!(outcomes.len(), 5);
    assert!(matches!(outcomes[0], BatchRevealOutcome::Revealed(_)));
    assert!(matches!(outcomes[1], BatchRevealOutcome::AlreadyVisible(_)));
    assert!(
        matches!(outcomes[2], BatchRevealOutcome::PendingHold(_)),
        "marked+visible is a pending hold: {:?}",
        outcomes[2]
    );
    assert!(
        matches!(outcomes[3], BatchRevealOutcome::Retired(_)),
        "absent outcome: {:?}",
        outcomes[3]
    );
    assert!(
        matches!(outcomes[4], BatchRevealOutcome::PostFailed(_)),
        "definite post refusal is distinct yet genuine: {:?}",
        outcomes[4]
    );
    assert!(outcomes[2].is_pending_hold());
    assert!(
        !outcomes[2].is_genuine_unresolved(),
        "holds are not genuine"
    );
    assert!(outcomes[4].is_genuine_unresolved());
    let remaining: Vec<u64> = committed_rows(&store).iter().map(|w| w.hwnd).collect();
    assert_eq!(
        remaining,
        vec![10103, 10105],
        "only hold + genuine rows remain"
    );
    assert_eq!(fake::with(10101, |w| w.nonce.clone()), Some(None));
    assert_eq!(fake::with(10102, |w| w.nonce.clone()), Some(None));
    assert_eq!(
        fake::with(10103, |w| w.nonce.clone()),
        Some(Some(tag(10103))),
        "hold keeps its nonce"
    );
    assert_eq!(
        fake::with(10105, |w| w.nonce.clone()),
        Some(Some(tag(10105))),
        "genuine row keeps its nonce"
    );
    assert_eq!(
        fake::post_modes(),
        vec![(10101, false, true), (10105, false, true)],
        "hold/already-visible/absent never post"
    );
    cleanup(&dir);
}

/// A marked claim hidden at preparation that reads visible at the
/// pre-post recheck is a pending hold, not already-visible: the
/// queued hide may yet land, so nonce and row stay and nothing posts
/// for it. The primer's gate flips the marked window visible after
/// preparation (its own recheck already passed) and before the
/// marked claim's recheck.
#[test]
fn reveal_batch_marked_visible_at_recheck_holds_without_removing_nonce() {
    let owner = owner();
    let primer = claim(10151, 5251, false);
    let marked = claim(10152, 5252, true);
    let dir = open_store(
        "reveal-recheck-hold",
        &owner,
        vec![primer.clone(), marked.clone()],
    );
    let store = reopen(&dir);
    register(10151, 5251, false, true, false);
    register(10152, 5252, false, true, false);
    let gate = |check: &BatchGateCheck| {
        if check.hwnd == 10151 {
            fake::with_mut(10152, |w| w.visible = true);
        }
        BatchGateVerdict::Allow
    };
    let ctx = BatchRevealContext {
        gate: Some(&gate),
        ..Default::default()
    };
    let requests = vec![
        BatchRevealRequest {
            claim: primer,
            minimized: false,
        },
        BatchRevealRequest {
            claim: marked,
            minimized: false,
        },
    ];
    let outcomes = reveal_claims_batch(&store, &owner, &requests, ctx);
    assert!(
        matches!(outcomes[0], BatchRevealOutcome::Revealed(_)),
        "primer reveals normally: {:?}",
        outcomes[0]
    );
    assert!(
        matches!(outcomes[1], BatchRevealOutcome::PendingHold(_)),
        "marked + visible at recheck is a pending hold: {:?}",
        outcomes[1]
    );
    assert!(
        !outcomes[1].is_genuine_unresolved(),
        "a pending hold is expected residue, not a failure"
    );
    assert_eq!(
        fake::with(10152, |w| w.nonce.clone()),
        Some(Some(tag(10152))),
        "recheck hold keeps its nonce"
    );
    let remaining: Vec<u64> = committed_rows(&store).iter().map(|w| w.hwnd).collect();
    assert_eq!(remaining, vec![10152], "only the held row remains");
    assert_eq!(
        fake::post_modes(),
        vec![(10151, false, true)],
        "the held window never posts"
    );
    cleanup(&dir);
}

/// Nonce removal precedes the batched retirement commit: when that
/// commit fails (ledger corrupted during the wait), the revealed
/// window's nonce is already gone and the outcome is genuine
/// Uncertain with the row retained in the corrupt file.
#[test]
fn reveal_batch_nonce_removed_before_failed_retirement_commit() {
    let clock = FakeDeadline::new();
    let owner = owner();
    let c = claim(10111, 5211, false);
    let dir = open_store("reveal-nonce-order", &owner, vec![c.clone()]);
    let store = reopen(&dir);
    register(10111, 5211, false, true, true);
    let waiter = ScriptedWaiter::new(vec![WaitAction::LandAndCorrupt(
        10111,
        dir.join(LEDGER_FILE_NAME),
    )]);
    let ctx = BatchRevealContext {
        waiter: Some(&waiter),
        ..Default::default()
    };
    let requests = vec![BatchRevealRequest {
        claim: c,
        minimized: false,
    }];
    let outcomes = reveal_claims_batch(&store, &owner, &requests, ctx);
    assert!(
        matches!(outcomes[0], BatchRevealOutcome::Uncertain(_)),
        "failed retirement commit is genuine: {:?}",
        outcomes[0]
    );
    assert!(outcomes[0].is_genuine_unresolved());
    assert_eq!(
        fake::with(10111, |w| w.nonce.clone()),
        Some(None),
        "nonce removal ran before the failing ledger commit"
    );
    assert_eq!(
        clock.elapsed(),
        Duration::ZERO,
        "prompt wake blocks nothing"
    );
    cleanup(&dir);
}

/// Window disappears between the reveal post and the finish: the
/// exact recheck proves lifetime end, so the outcome is `Retired`
/// and the row is removed even though the pid fence trips.
#[test]
fn reveal_batch_disappears_between_post_and_finish_retires_row() {
    let clock = FakeDeadline::new();
    let owner = owner();
    let c = claim(10161, 5261, false);
    let dir = open_store("reveal-disappears", &owner, vec![c.clone()]);
    let store = reopen(&dir);
    register(10161, 5261, false, true, true);
    let waiter = ScriptedWaiter::new(vec![WaitAction::Kill(10161)]);
    let ctx = BatchRevealContext {
        waiter: Some(&waiter),
        ..Default::default()
    };
    let requests = vec![BatchRevealRequest {
        claim: c,
        minimized: false,
    }];
    let outcomes = reveal_claims_batch(&store, &owner, &requests, ctx);
    assert!(
        matches!(outcomes[0], BatchRevealOutcome::Retired(_)),
        "proven lifetime end at finish retires: {:?}",
        outcomes[0]
    );
    assert!(
        committed_rows(&store).is_empty(),
        "dead row removed by the retirement commit"
    );
    assert_eq!(
        clock.elapsed(),
        Duration::ZERO,
        "prompt kill wake blocks nothing"
    );
    cleanup(&dir);
}

/// Live window whose pid fence broke during settlement (identity
/// and nonce still exact, now visible): the finish stays
/// `Uncertain`, the row and nonce are kept, and no nonce removal
/// runs before the fence verdict.
#[test]
fn reveal_batch_live_failed_fence_at_finish_stays_uncertain() {
    let clock = FakeDeadline::new();
    let owner = owner();
    let c = claim(10162, 5262, false);
    let dir = open_store("reveal-fence-fail", &owner, vec![c.clone()]);
    let store = reopen(&dir);
    register(10162, 5262, false, true, true);
    let waiter = ScriptedWaiter::new(vec![WaitAction::Repid(10162, 9999)]);
    let ctx = BatchRevealContext {
        waiter: Some(&waiter),
        ..Default::default()
    };
    let requests = vec![BatchRevealRequest {
        claim: c,
        minimized: false,
    }];
    let outcomes = reveal_claims_batch(&store, &owner, &requests, ctx);
    assert!(
        matches!(outcomes[0], BatchRevealOutcome::Uncertain(_)),
        "live failed fence is genuine uncertain: {:?}",
        outcomes[0]
    );
    assert!(outcomes[0].is_genuine_unresolved());
    assert_eq!(
        committed_rows(&store).len(),
        1,
        "row kept on a live failed fence"
    );
    assert_eq!(
        fake::with(10162, |w| w.nonce.clone()),
        Some(Some(tag(10162))),
        "nonce untouched before the fence verdict"
    );
    assert_eq!(
        clock.elapsed(),
        Duration::ZERO,
        "prompt wake blocks nothing"
    );
    cleanup(&dir);
}

/// Hookless reveal on a delayed landing confirms promptly.
#[test]
fn reveal_all_product_hookless_delayed_readback() {
    let clock = FakeDeadline::new();
    let owner = owner();
    let c = claim(10121, 5221, false);
    let dir = open_store("reveal-hookless", &owner, vec![c]);
    let store = reopen(&dir);
    register(10121, 5221, false, true, true);
    fake::schedule_queued_land_after_visibility_reads(10121, 3);
    let (outcomes, genuine) = crate::product_hide::sys::reveal_all_product(&store, &owner);
    assert!(matches!(
        outcomes.as_slice(),
        [crate::product_hide::ProductTeardown::Revealed]
    ));
    assert!(genuine.is_empty(), "no watcher needed for a proven reveal");
    assert_eq!(
        clock.elapsed(),
        Duration::from_millis(50),
        "landing observed after two 25 ms hookless slices"
    );
    assert!(committed_rows(&store).is_empty(), "row retired");
    cleanup(&dir);
}

/// Nonactivating reveal preserves semantics per window: plain shows
/// post SetWindowPos, minimized restores keep the pumped
/// ShowWindowAsync SW_SHOWMINNOACTIVE, and traces name the API that
/// actually ran.
#[test]
fn reveal_batch_nonactivating_minimized_semantics_and_trace() {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWMINNOACTIVE;
    let owner = owner();
    let mut minimized_claim = claim(10131, 5231, false);
    minimized_claim.show.minimized = true;
    let plain = claim(10132, 5232, false);
    let dir = open_store(
        "reveal-na",
        &owner,
        vec![minimized_claim.clone(), plain.clone()],
    );
    let store = reopen(&dir);
    register(10131, 5231, false, true, false);
    register(10132, 5232, false, true, false);
    let requests = vec![
        BatchRevealRequest {
            claim: minimized_claim,
            minimized: false,
        },
        BatchRevealRequest {
            claim: plain,
            minimized: false,
        },
    ];
    let mut sink = super::super::VisibilityPostTrace::default();
    let ctx = BatchRevealContext {
        mode: VisibilityMode::NonactivatingPos,
        sink: Some(&mut sink),
        ..Default::default()
    };
    let outcomes = reveal_claims_batch(&store, &owner, &requests, ctx);
    assert!(
        outcomes
            .iter()
            .all(|o| matches!(o, BatchRevealOutcome::Revealed(_)))
    );
    assert_eq!(sink.rows.len(), 2);
    assert_eq!(sink.rows[0].api, super::super::VIEW_POST_API_SHOW);
    assert_eq!(sink.rows[0].cmd, Some(SW_SHOWMINNOACTIVE));
    assert_eq!(sink.rows[1].api, super::super::VIEW_POST_API_POS);
    assert_eq!(sink.rows[1].flags, Some(super::super::NA_POS_SHOW_FLAGS));
    cleanup(&dir);
}

/// Mixed rehide batch under one shared deadline: instant confirm,
/// already-marked skip (no post), rejected post unwound (exact row
/// kept), and a never-landing post stays Pending marked. The fake
/// deadline expires the budget regardless of preparation time.
#[test]
fn rehide_batch_mixed_outcomes() {
    let clock = FakeDeadline::new();
    let owner = owner();
    let h1 = claim(10141, 5241, false);
    let h2 = claim(10142, 5242, true);
    let h3 = claim(10143, 5243, false);
    let h4 = claim(10144, 5244, false);
    let dir = open_store(
        "rehide-mixed",
        &owner,
        vec![h1.clone(), h2.clone(), h3.clone(), h4.clone()],
    );
    let store = reopen(&dir);
    register(10141, 5241, true, true, false);
    register(10142, 5242, true, true, false);
    register(10143, 5243, true, false, false);
    register(10144, 5244, true, true, true);
    let outcomes = rehide_claims_batch_with_deadline(
        &store,
        &owner,
        &[h1, h2, h3, h4],
        BatchRehideContext::default(),
        Duration::from_millis(150),
    );
    assert_eq!(outcomes.len(), 4);
    let BatchRehideOutcome::Confirmed(confirmed) = &outcomes[0] else {
        panic!("instant rehide confirms: {:?}", outcomes[0]);
    };
    assert!(!confirmed.hide_uncertain, "returned claim reads cleared");
    let BatchRehideOutcome::Pending(skipped) = &outcomes[1] else {
        panic!("already-marked rehide skips pending: {:?}", outcomes[1]);
    };
    assert!(skipped.hide_uncertain);
    let BatchRehideOutcome::Rejected(unwound) = &outcomes[2] else {
        panic!("rejected rehide unwinds: {:?}", outcomes[2]);
    };
    assert!(!unwound.hide_uncertain, "rejected claim reads unmarked");
    let BatchRehideOutcome::Pending(pending) = &outcomes[3] else {
        panic!("unlanded rehide stays pending: {:?}", outcomes[3]);
    };
    assert!(pending.hide_uncertain, "timeout keeps the durable mark");
    assert_eq!(
        fake::post_modes(),
        vec![
            (10141, true, true),
            (10143, true, true),
            (10144, true, true)
        ],
        "already-marked window never posts again"
    );
    assert_eq!(raw_mark(&dir, 10141), Some(true), "disk conservative mark");
    assert_eq!(raw_mark(&dir, 10142), Some(true), "pending row untouched");
    assert_eq!(raw_mark(&dir, 10143), Some(false), "rejected mark unwound");
    assert_eq!(raw_mark(&dir, 10144), Some(true), "timeout mark retained");
    assert_eq!(committed_rows(&store).len(), 4, "no exact row deleted");
    assert_eq!(
        clock.elapsed(),
        Duration::from_millis(150),
        "the never-landing post waited out the one shared budget"
    );
    cleanup(&dir);
}
