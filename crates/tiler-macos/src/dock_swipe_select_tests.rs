#![forbid(unsafe_code)]

//! Offline tests for the pinned Dock-swipe selector: injected topology,
//! poster, latch, gate, and deadline seams only — never a WindowServer
//! post, never a live read. Latch fixtures drive notifications and
//! cancellation deterministically through clones; short injected deadlines
//! keep event tests fast (no 3 s waits from tests).

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::dock_swipe_select::{
    FullRow, GateReads, McCreateEffect, McExitGate, OwnerSelectBackend, PairsPosted,
    SELECT_ARRIVAL_DEADLINE_MS, SwipePoster, SwipeRequest, SwipeSeams, SwipeTopology,
    assemble_pinned_row, execute_dock_swipe_select,
};
use crate::ffi::{LatchWait, SlsDisplayRow, SlsSpaceType, SpaceSelectLatch, SpaceSelectWake};
use crate::runtime_types::ClaimedSelect;
use crate::workspace_select::{
    DispatchError, SelectGates, SelectionBackend, SelectionSnapshot, SelectionState,
    drain_claimed_select_with,
};
use tiler_core::world_report::FrameSetter;

/// Producer-shaped display identity fixture (managed-UUID shape, never a
/// machine UUID).
const FIX_UUID: &str = "550E8400-E29B-41D4-A716-446655440000";
const FIX_DISPLAY: &str = "550E8400-E29B-41D4-A716-446655440000";

struct FakeTopo {
    counts: VecDeque<Result<usize, String>>,
    rows: VecDeque<Result<FullRow, String>>,
    revisions: VecDeque<Option<u64>>,
    /// (read index, latch) pairs: the latch notifies when the indexed
    /// `fresh_full_row` call runs, deterministically interleaving a
    /// notification mid-execution on one thread.
    notify_on_read: Vec<(usize, crate::ffi::SpaceSelectLatch)>,
    reads: usize,
}

impl FakeTopo {
    fn row(display_id: &str, order: &[u64], current: u64) -> FullRow {
        FullRow {
            detached: None,
            display_id: display_id.to_owned(),
            full_order: order.to_vec(),
            user_spaces: order.to_vec(),
            current,
        }
    }
}

impl SwipeTopology for FakeTopo {
    fn display_count(&mut self) -> Result<usize, String> {
        self.counts.pop_front().expect("scripted display count")
    }

    fn fresh_full_row(&mut self) -> Result<FullRow, String> {
        self.reads += 1;
        for (index, latch) in &self.notify_on_read {
            if *index == self.reads {
                latch.notify();
            }
        }
        self.rows.pop_front().expect("scripted full row")
    }

    fn revision(&mut self) -> Option<u64> {
        self.revisions.pop_front().flatten()
    }
}

struct FakePoster {
    reports: VecDeque<PairsPosted>,
    releases: VecDeque<Result<(), String>>,
    posted: Vec<(f64, usize)>,
    released: Vec<f64>,
}

impl SwipePoster for FakePoster {
    fn post_pairs(&mut self, sign: f64, pairs: usize) -> PairsPosted {
        self.posted.push((sign, pairs));
        self.reports.pop_front().expect("scripted post report")
    }

    fn release(&mut self, sign: f64) -> Result<(), String> {
        self.released.push(sign);
        self.releases.pop_front().unwrap_or(Ok(()))
    }

    fn fence(&mut self, _display_id: &str) -> Result<(), String> {
        Ok(())
    }
}

/// Poster fixture that can script either the classic pair dispatch or the
/// one-shot macOS 27 hook. Records which consumer route ran, so routing and
/// no-replay tests need no live proof harness.
struct ScriptedPoster {
    replies: VecDeque<Result<(), DispatchError>>,
    reports: VecDeque<PairsPosted>,
    targeted_calls: Arc<std::sync::Mutex<Vec<(u64, u64)>>>,
    on_targeted: Option<Box<dyn FnMut() + Send>>,
    posted: Vec<(f64, usize)>,
    released: Vec<f64>,
}

impl ScriptedPoster {
    fn targeted(reply: Result<(), DispatchError>) -> Self {
        Self::targeted_on(reply, || {})
    }

    /// The one-shot hook runs `on_targeted` after recording its call, so a
    /// test can flip a cancellation signal at that exact seam.
    fn targeted_on(
        reply: Result<(), DispatchError>,
        on_targeted: impl FnMut() + Send + 'static,
    ) -> Self {
        Self {
            replies: VecDeque::from([reply]),
            reports: VecDeque::new(),
            targeted_calls: Arc::new(std::sync::Mutex::new(Vec::new())),
            on_targeted: Some(Box::new(on_targeted)),
            posted: Vec::new(),
            released: Vec::new(),
        }
    }

    fn classic(pairs: usize) -> Self {
        Self {
            replies: VecDeque::new(),
            reports: VecDeque::from([PairsPosted {
                began_posted: pairs,
                ended_posted: pairs,
                pending_sign: None,
                error: None,
            }]),
            targeted_calls: Arc::new(std::sync::Mutex::new(Vec::new())),
            on_targeted: None,
            posted: Vec::new(),
            released: Vec::new(),
        }
    }
}

impl SwipePoster for ScriptedPoster {
    fn post_pairs(&mut self, sign: f64, pairs: usize) -> PairsPosted {
        self.posted.push((sign, pairs));
        self.reports.pop_front().expect("scripted post report")
    }

    fn release(&mut self, sign: f64) -> Result<(), String> {
        self.released.push(sign);
        Ok(())
    }

    fn fence(&mut self, _display_id: &str) -> Result<(), String> {
        Ok(())
    }

    fn post_targeted_27(
        &mut self,
        job: &crate::dock_swipe_select::TargetedSwipeJob<'_>,
        _topo: &mut dyn SwipeTopology,
        _latch: &SpaceSelectLatch,
        _cancel: &AtomicBool,
    ) -> Result<(), DispatchError> {
        self.targeted_calls
            .lock()
            .expect("targeted call log")
            .push((job.before.current, job.target));
        if let Some(on_targeted) = &mut self.on_targeted {
            on_targeted();
        }
        self.replies.pop_front().expect("scripted targeted reply")
    }

    fn live_targeted_route(&self) -> bool {
        true
    }
}

struct FakeGates {
    gates: VecDeque<SelectGates>,
}

impl GateReads for FakeGates {
    fn read_gates(&mut self) -> SelectGates {
        self.gates.pop_front().expect("scripted gates")
    }
}

/// Shared order log proving the exit watch arms BEFORE the append runs.
type EventLog = std::rc::Rc<std::cell::RefCell<Vec<String>>>;

/// Scripted pinned-create leg plus a shared order log proving the exit
/// watch arms BEFORE the append runs. Never opens Mission Control.
struct FakeCreate {
    results: VecDeque<Result<(), String>>,
    log: EventLog,
    calls: Vec<(usize, u32, String)>,
}

impl McCreateEffect for FakeCreate {
    // These fixtures model Dock-owned appends. Unknown ownership is
    // exercised separately with ScriptedCreate.
    fn create_append(
        &mut self,
        display: usize,
        cgid: u32,
        uuid: &str,
        route: crate::dock_swipe_select::CreateRoute,
        _budget: &mut crate::mc_probe::ActionBudget,
    ) -> Result<crate::dock_swipe_select::CreateOutcome, DispatchError> {
        self.calls.push((display, cgid, uuid.to_owned()));
        self.log.borrow_mut().push("append".to_owned());
        self.results
            .pop_front()
            .expect("scripted create result")
            .map_err(DispatchError::threw)
            .map(|()| crate::dock_swipe_select::CreateOutcome {
                owner: route
                    .hooked
                    .then_some(crate::mc_lifecycle::PinnedActualOwner::Dock),
            })
    }
}

/// Scripted hooked creator for the post-append CompositeReadback
/// backend tests: scripts the libproc identity acquisition and the
/// actual owner classified at the press, without live reads.
struct ScriptedCreate {
    identity: VecDeque<Option<crate::composite_readback::ProcessIdentity>>,
    owners: VecDeque<Result<Option<crate::mc_lifecycle::PinnedActualOwner>, String>>,
    log: EventLog,
}

impl McCreateEffect for ScriptedCreate {
    fn composite_identity(&mut self) -> Option<crate::composite_readback::ProcessIdentity> {
        self.identity.pop_front().unwrap_or(None)
    }

    fn create_append(
        &mut self,
        _display: usize,
        _cgid: u32,
        _uuid: &str,
        _route: crate::dock_swipe_select::CreateRoute,
        _budget: &mut crate::mc_probe::ActionBudget,
    ) -> Result<crate::dock_swipe_select::CreateOutcome, DispatchError> {
        self.log.borrow_mut().push("append".to_owned());
        self.owners
            .pop_front()
            .expect("scripted create owner")
            .map_err(DispatchError::threw)
            .map(|owner| crate::dock_swipe_select::CreateOutcome { owner })
    }
}

/// Scripted MC-exit gate: records arm/await/disarm calls plus the
/// cancellation flag observed at await time. Awaits mirror the production
/// one-shot shape only in counting (the fake never pumps a runloop).
struct FakeExitGate {
    arm_results: VecDeque<Result<(), String>>,
    await_results: VecDeque<Result<(), String>>,
    log: EventLog,
    saw_cancel_at_await: Vec<bool>,
    arms: usize,
    awaits: usize,
    disarms: usize,
}

impl FakeExitGate {
    fn new(log: EventLog) -> Self {
        Self {
            arm_results: VecDeque::new(),
            await_results: VecDeque::new(),
            log,
            saw_cancel_at_await: Vec::new(),
            arms: 0,
            awaits: 0,
            disarms: 0,
        }
    }
}

impl McExitGate for FakeExitGate {
    fn arm(&mut self) -> Result<(), crate::workspace_select::DispatchError> {
        self.arms += 1;
        self.log.borrow_mut().push("arm".to_owned());
        self.arm_results
            .pop_front()
            .expect("scripted arm result")
            .map_err(DispatchError::refused)
    }

    fn await_exit(
        &mut self,
        cancel: &AtomicBool,
    ) -> Result<(), crate::workspace_select::DispatchError> {
        self.awaits += 1;
        self.log.borrow_mut().push("await".to_owned());
        let flag = cancel.load(Ordering::SeqCst);
        self.saw_cancel_at_await.push(flag);
        // Mirror the production contract: post-arm cancellation or an
        // unobserved exit holds (nothing dispatched, MC state unproven —
        // never a proven refusal) without consuming a scripted outcome, so
        // the test proves the backend actually threads its cancel flag to
        // the gate.
        if flag {
            return Err(DispatchError::threw(
                "trailing post-create select unproven: cancelled while awaiting Mission Control exit; created Space retained with proof; no gesture dispatched",
            ));
        }
        self.await_results
            .pop_front()
            .expect("scripted await result")
            .map_err(DispatchError::threw)
    }

    fn disarm(&mut self) {
        self.disarms += 1;
        self.log.borrow_mut().push("disarm".to_owned());
    }
}

fn open_gates() -> SelectGates {
    SelectGates {
        session_unlocked: true,
        secure_active: false,
        lock_screen: false,
    }
}

fn topo_row(order: &[u64], current: u64) -> FakeTopo {
    FakeTopo {
        counts: vec![Ok(1)].into(),
        rows: vec![Ok(FakeTopo::row(FIX_DISPLAY, order, current))].into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    }
}

fn seams<'a>(
    topo: &'a mut FakeTopo,
    poster: &'a mut FakePoster,
    latch: &'a crate::ffi::SpaceSelectLatch,
    cancel: &'a AtomicBool,
    gates: &'a SelectGates,
) -> SwipeSeams<'a> {
    SwipeSeams {
        topo: topo as &mut dyn SwipeTopology,
        poster: poster as &mut dyn SwipePoster,
        latch,
        cancel,
        gates,
    }
}

fn request<'a>(
    target: u64,
    before: Option<&'a SelectionSnapshot>,
    op: Option<&'a str>,
    deadline_ms: u64,
) -> SwipeRequest<'a> {
    SwipeRequest {
        target,
        os_major: Some(26),
        before,
        op,
        t_base: Instant::now(),
        deadline: Duration::from_millis(deadline_ms),
    }
}

fn before_row(spaces: &[u64], current: u64) -> SelectionSnapshot {
    SelectionSnapshot {
        detached: None,
        display: FIX_DISPLAY.to_owned(),
        spaces: spaces.to_vec(),
        current,
    }
}

/// Exercise the real classic dispatch guard, post audit, and arrival path
/// against one scripted user row. No system calls or timer waits.
#[cfg(target_os = "macos")]
pub(crate) fn classic_trace_leg(
    operation: &str,
    output: &str,
    permit: crate::select_actuator::SelectIssuePermit,
    current: u64,
    target: u64,
) {
    let order = [1, 277];
    let mut topo = FakeTopo {
        counts: VecDeque::from([Ok(1), Ok(1)]),
        rows: VecDeque::from([
            Ok(FakeTopo::row(FIX_DISPLAY, &order, current)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, current)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, target)),
        ]),
        revisions: VecDeque::new(),
        notify_on_read: vec![],
        reads: 0,
    };
    let wake = SpaceSelectWake::new();
    let latch = Arc::new(wake.subscribe());
    let cancel = Arc::new(AtomicBool::new(false));
    let gates = open_gates();
    let mut poster = FakePoster {
        reports: VecDeque::from([PairsPosted {
            began_posted: 1,
            ended_posted: 1,
            pending_sign: None,
            error: None,
        }]),
        releases: VecDeque::new(),
        posted: Vec::new(),
        released: Vec::new(),
    };
    let before = before_row(&order, current);
    crate::mc_presentation_trace::begin_select(Some(operation), None, Some(output));
    crate::select_main_context::during_job(
        None,
        Arc::clone(&latch),
        Arc::clone(&cancel),
        Some(permit),
        || {
            assert!(
                execute_dock_swipe_select(
                    request(
                        target,
                        Some(&before),
                        Some(operation),
                        SELECT_ARRIVAL_DEADLINE_MS
                    ),
                    seams(&mut topo, &mut poster, &latch, &cancel, &gates),
                )
                .expect("scripted route confirms exact arrival")
            );
        },
    );
    crate::mc_presentation_trace::end_select();
    assert_eq!(poster.posted.len(), 1);
}

#[test]
fn nonadjacent_both_directions_settle_on_exact_current() {
    for (order, current, target, sign, pairs) in [
        (vec![1001, 1002, 1003], 1001, 1003, 1.0, 2),
        (vec![1001, 1002, 1003], 1003, 1001, -1.0, 2),
    ] {
        // Call sequence: entry row, pre-post row (target already there),
        // so arrival proves with zero posts... instead script the
        // wake-driven path: pre-post still at source, loop reads target.
        let mut topo = FakeTopo {
            counts: vec![Ok(1), Ok(1)].into(),
            rows: vec![
                Ok(FakeTopo::row(FIX_DISPLAY, &order, current)),
                Ok(FakeTopo::row(FIX_DISPLAY, &order, current)),
                Ok(FakeTopo::row(FIX_DISPLAY, &order, target)),
            ]
            .into(),
            revisions: vec![].into(),
            notify_on_read: vec![],
            reads: 0,
        };
        let mut poster = FakePoster {
            reports: vec![PairsPosted {
                began_posted: pairs,
                ended_posted: pairs,
                pending_sign: None,
                error: None,
            }]
            .into(),
            releases: vec![].into(),
            posted: vec![],
            released: vec![],
        };
        let wake = SpaceSelectWake::new();
        let latch = wake.subscribe();
        let cancel = AtomicBool::new(false);
        let gates = open_gates();
        let before = before_row(&order, current);
        let changed = execute_dock_swipe_select(
            request(
                target,
                Some(&before),
                Some("op-1"),
                SELECT_ARRIVAL_DEADLINE_MS,
            ),
            seams(&mut topo, &mut poster, &latch, &cancel, &gates),
        )
        .expect("settles");
        assert!(changed);
        assert_eq!(poster.posted, vec![(sign, pairs)]);
        assert!(poster.released.is_empty());
    }
}

#[test]
fn intermediate_notification_then_final_arrival_confirms() {
    // Genuine event-driven path: loop read 1 misses, a notification fires
    // mid-execution, loop read 2 confirms. No deadline consumed.
    let order = vec![1001, 1002, 1003];
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let mut topo = FakeTopo {
        counts: vec![Ok(1), Ok(1)].into(),
        rows: vec![
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1003)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![(3, latch.clone())],
        reads: 0,
    };
    let mut poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 2,
            ended_posted: 2,
            pending_sign: None,
            error: None,
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&order, 1001);
    let t0 = Instant::now();
    let changed = execute_dock_swipe_select(
        request(
            1003,
            Some(&before),
            Some("op-2"),
            SELECT_ARRIVAL_DEADLINE_MS,
        ),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect("event-driven arrival confirms");
    assert!(changed);
    assert!(t0.elapsed() < Duration::from_secs(3));
    assert_eq!(poster.posted, vec![(1.0, 2)]);
}

#[test]
fn early_notify_before_immediate_read_proves_without_posting() {
    // The notification landed before the first settlement read: the
    // already-there target proves with zero posts.
    let order = vec![1001, 1002];
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    latch.notify();
    assert!(latch.generation() > 0);
    let mut topo = FakeTopo {
        counts: vec![Ok(1)].into(),
        rows: vec![
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1002)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let mut poster = FakePoster {
        reports: vec![].into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&order, 1001);
    let changed = execute_dock_swipe_select(
        request(1002, Some(&before), None, SELECT_ARRIVAL_DEADLINE_MS),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect("early arrival proves without posting");
    assert!(!changed);
    assert!(poster.posted.is_empty());
}

#[test]
fn mixed_space_types_traverse_fullscreen_inserts() {
    // Fullscreen SID 9001 sits between user Spaces in native order: the
    // plan walks the full order (2 pairs) while the target still resolves
    // from the user row.
    let order = vec![1001, 9001, 1003];
    let mut topo = FakeTopo {
        counts: vec![Ok(1), Ok(1)].into(),
        rows: vec![
            Ok(FullRow {
                detached: None,
                display_id: FIX_DISPLAY.to_owned(),
                full_order: order.clone(),
                user_spaces: vec![1001, 1003],
                current: 1001,
            }),
            Ok(FullRow {
                detached: None,
                display_id: FIX_DISPLAY.to_owned(),
                full_order: order.clone(),
                user_spaces: vec![1001, 1003],
                current: 1001,
            }),
            Ok(FullRow {
                detached: None,
                display_id: FIX_DISPLAY.to_owned(),
                full_order: order.clone(),
                user_spaces: vec![1001, 1003],
                current: 1003,
            }),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let mut poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 2,
            ended_posted: 2,
            pending_sign: None,
            error: None,
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&[1001, 1003], 1001);
    execute_dock_swipe_select(
        request(1003, Some(&before), None, SELECT_ARRIVAL_DEADLINE_MS),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect("cross-fullscreen settles");
    assert_eq!(poster.posted, vec![(1.0, 2)]);
}

#[test]
fn noop_posts_nothing() {
    let mut topo = topo_row(&[1001, 1002], 1001);
    topo.rows = vec![
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002], 1001)),
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002], 1001)),
    ]
    .into();
    let mut poster = FakePoster {
        reports: vec![].into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&[1001, 1002], 1001);
    let changed = execute_dock_swipe_select(
        request(1001, Some(&before), None, SELECT_ARRIVAL_DEADLINE_MS),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect("noop settles");
    assert!(!changed);
    assert!(poster.posted.is_empty());
}

#[test]
fn classic_selector_marker_tracks_actual_posts() {
    // The view-called marker sets only when gesture phases actually
    // post: a posted settle is called, while the exact-current no-op
    // and a pre-post drift refusal stay uncalled (their permits may
    // still be spent by an earlier creation/toggle leg — the marker,
    // not `was_issued`, carries the selector truth).
    fn run(
        topo: &mut FakeTopo,
        poster: &mut FakePoster,
        before: &SelectionSnapshot,
        target: u64,
    ) -> (Result<bool, DispatchError>, bool) {
        let wake = SpaceSelectWake::new();
        let latch = Arc::new(wake.subscribe());
        let cancel = Arc::new(AtomicBool::new(false));
        let gates = open_gates();
        crate::select_main_context::during_job(
            None,
            Arc::clone(&latch),
            Arc::clone(&cancel),
            None,
            || {
                let outcome = execute_dock_swipe_select(
                    request(
                        target,
                        Some(before),
                        Some("op-marker"),
                        SELECT_ARRIVAL_DEADLINE_MS,
                    ),
                    seams(topo, poster, &latch, &cancel, &gates),
                );
                (outcome, crate::select_main_context::job_view_called())
            },
        )
    }

    // Posted settle: called.
    let order = vec![1001, 1002];
    let mut topo = FakeTopo {
        counts: vec![Ok(1), Ok(1)].into(),
        rows: vec![
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1002)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let mut poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 1,
            ended_posted: 1,
            pending_sign: None,
            error: None,
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let before = before_row(&order, 1001);
    let (outcome, called) = run(&mut topo, &mut poster, &before, 1002);
    assert!(outcome.expect("posted settle"), "changed");
    assert!(called, "actual posts mark the selector called");
    assert_eq!(poster.posted, vec![(1.0, 1)]);

    // Exact-current no-op: uncalled.
    let mut topo = topo_row(&order, 1001);
    topo.rows = vec![
        Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
        Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
    ]
    .into();
    let mut poster = FakePoster {
        reports: vec![].into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let (outcome, called) = run(&mut topo, &mut poster, &before, 1001);
    assert!(!outcome.expect("no-op settles"), "unchanged");
    assert!(!called, "zero posts never mark");
    assert!(poster.posted.is_empty());

    // Pre-post entry drift refusal: uncalled.
    let mut topo = FakeTopo {
        counts: vec![Ok(1)].into(),
        rows: vec![Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1003], 1001))].into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let mut poster = FakePoster {
        reports: vec![].into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let (outcome, called) = run(&mut topo, &mut poster, &before, 1002);
    assert!(outcome.is_err(), "drift refuses");
    assert!(!called, "pre-post refusal never marks");
    assert!(poster.posted.is_empty());
}

#[test]
fn entry_drift_against_before_refuses_without_posting() {
    // Claim-time row names [1001, 1002] but the fresh row moved on: refuse
    // before any post, never a stale ordinal.
    let mut topo = FakeTopo {
        counts: vec![Ok(1)].into(),
        rows: vec![Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1003], 1001))].into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let mut poster = FakePoster {
        reports: vec![].into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&[1001, 1002], 1001);
    let err = execute_dock_swipe_select(
        request(1003, Some(&before), None, SELECT_ARRIVAL_DEADLINE_MS),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect_err("entry drift refuses");
    assert!(err.reason.starts_with("dock-swipe refused:"));
    assert!(poster.posted.is_empty());
}

#[test]
fn source_moved_pre_post_refuses_without_posting() {
    // Plan source 1001, but the pre-post read shows 1002 (something else
    // moved us): refuse rather than posting a stale distance.
    let order = vec![1001, 1002, 1003];
    let mut topo = FakeTopo {
        counts: vec![Ok(1)].into(),
        rows: vec![
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1002)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let mut poster = FakePoster {
        reports: vec![].into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&order, 1001);
    let err = execute_dock_swipe_select(
        request(1003, Some(&before), None, SELECT_ARRIVAL_DEADLINE_MS),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect_err("moved source refuses");
    assert!(err.reason.contains("moved"));
    assert!(poster.posted.is_empty());
}

#[test]
fn multi_display_refuses_before_any_post() {
    let mut topo = FakeTopo {
        counts: vec![Ok(2)].into(),
        rows: vec![].into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let mut poster = FakePoster {
        reports: vec![].into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let err = execute_dock_swipe_select(
        request(1002, None, None, SELECT_ARRIVAL_DEADLINE_MS),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect_err("multi-display refuses");
    assert!(err.reason.contains("exactly one native display"));
    assert!(poster.posted.is_empty());
}

#[test]
fn wrong_sid_arrival_is_unproven_without_replay() {
    // Both pairs posted, but reads keep showing other SIDs through the
    // short injected deadline: unproven, exactly one post call, no replay.
    let order = vec![1001, 1002, 1003];
    let mut topo = FakeTopo {
        counts: vec![Ok(1)].into(),
        rows: vec![
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1002)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let mut poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 2,
            ended_posted: 2,
            pending_sign: None,
            error: None,
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&order, 1001);
    let t0 = Instant::now();
    let err = execute_dock_swipe_select(
        request(1003, Some(&before), None, 120),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect_err("wrong SID is unproven");
    assert!(err.reason.starts_with("dock-swipe unproven:"));
    assert!(t0.elapsed() < Duration::from_secs(5));
    assert_eq!(poster.posted.len(), 1);
    assert!(poster.released.is_empty());
}

#[test]
fn multiple_wrong_then_deadline_takes_final_read() {
    // A notification per wrong SID still never confirms: the deadline
    // takes one final read and refuses unproven.
    let order = vec![1001, 1002, 1003];
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let mut topo = FakeTopo {
        counts: vec![Ok(1)].into(),
        rows: vec![
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1002)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1002)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![(3, latch.clone()), (4, latch.clone())],
        reads: 0,
    };
    let mut poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 2,
            ended_posted: 2,
            pending_sign: None,
            error: None,
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&order, 1001);
    let err = execute_dock_swipe_select(
        request(1003, Some(&before), None, 150),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect_err("deadline after wrong SIDs is unproven");
    assert!(err.reason.starts_with("dock-swipe unproven:"));
    assert_eq!(poster.posted.len(), 1);
}

#[test]
fn no_event_final_read_is_unproven_within_injected_deadline() {
    // No notification ever arrives: the injected deadline bounds the wait
    // (fast deterministic test, no 3 s consumption) and the final read
    // still misses — unproven, no replay.
    let mut topo = topo_row(&[1001, 1002], 1001);
    topo.rows = vec![
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002], 1001)),
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002], 1001)),
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002], 1001)),
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002], 1001)),
    ]
    .into();
    let mut poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 1,
            ended_posted: 1,
            pending_sign: None,
            error: None,
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&[1001, 1002], 1001);
    let t0 = Instant::now();
    let err = execute_dock_swipe_select(
        request(1002, Some(&before), None, 100),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect_err("deadline expiry is unproven");
    assert!(err.reason.starts_with("dock-swipe unproven:"));
    assert!(t0.elapsed() < Duration::from_secs(5));
    assert_eq!(poster.posted.len(), 1);
}

#[test]
fn partial_began_without_ended_releases_once_and_never_replays() {
    let mut topo = topo_row(&[1001, 1002, 1003], 1001);
    topo.rows = vec![
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002, 1003], 1001)),
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002, 1003], 1001)),
    ]
    .into();
    let mut poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 1,
            ended_posted: 0,
            pending_sign: Some(1.0),
            error: Some("ended event creation returned null".to_owned()),
        }]
        .into(),
        releases: vec![Ok(())].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&[1001, 1002, 1003], 1001);
    let err = execute_dock_swipe_select(
        request(1003, Some(&before), None, SELECT_ARRIVAL_DEADLINE_MS),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect_err("partial is unproven");
    assert!(err.reason.contains("began-without-ended"));
    assert_eq!(poster.posted.len(), 1);
    assert_eq!(poster.released, vec![1.0]);
}

#[test]
fn zero_posted_pairs_refuse_proven_while_partial_holds() {
    // Nothing posted (first Began creation failed): proven refusal — the
    // desktop is untouched. A partially posted multi-pair dispatch is
    // ambiguous output and holds without replay.
    let mut topo = topo_row(&[1001, 1002, 1003], 1001);
    topo.rows = vec![
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002, 1003], 1001)),
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002, 1003], 1001)),
    ]
    .into();
    let mut poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 0,
            ended_posted: 0,
            pending_sign: None,
            error: Some("began event creation returned null".to_owned()),
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&[1001, 1002, 1003], 1001);
    let err = execute_dock_swipe_select(
        request(1003, Some(&before), None, SELECT_ARRIVAL_DEADLINE_MS),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect_err("zero posted refuses");
    assert!(err.reason.starts_with("dock-swipe refused:"));

    let mut topo = topo_row(&[1001, 1002, 1003], 1001);
    topo.rows = vec![
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002, 1003], 1001)),
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002, 1003], 1001)),
    ]
    .into();
    let mut poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 1,
            ended_posted: 1,
            pending_sign: None,
            error: None,
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let err = execute_dock_swipe_select(
        request(1003, Some(&before), None, SELECT_ARRIVAL_DEADLINE_MS),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect_err("partial posting holds");
    assert!(err.reason.starts_with("dock-swipe unproven:"));
    assert_eq!(poster.posted.len(), 1);
    assert!(poster.released.is_empty());
}

#[test]
fn cancelled_job_refuses_without_posting() {
    let mut topo = topo_row(&[1001, 1002], 1001);
    let mut poster = FakePoster {
        reports: vec![].into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(true);
    let gates = open_gates();
    let before = before_row(&[1001, 1002], 1001);
    let err = execute_dock_swipe_select(
        request(1002, Some(&before), None, SELECT_ARRIVAL_DEADLINE_MS),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect_err("cancel refuses");
    assert!(err.reason.contains("cancelled"));
    assert!(poster.posted.is_empty());
}

#[test]
fn cancellation_wake_settles_promptly_without_deadline() {
    // A cancellation pulsed mid-wait returns promptly: far inside the
    // generous injected deadline, with no replay and no history advance.
    let mut topo = topo_row(&[1001, 1002], 1001);
    topo.rows = vec![
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002], 1001)),
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002], 1001)),
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002], 1001)),
    ]
    .into();
    let mut poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 1,
            ended_posted: 1,
            pending_sign: None,
            error: None,
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let canceller = latch.clone();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        canceller.cancel();
    });
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&[1001, 1002], 1001);
    let t0 = Instant::now();
    let err = execute_dock_swipe_select(
        request(1002, Some(&before), None, 30_000),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect_err("cancellation wake refuses");
    assert!(err.reason.contains("cancelled"));
    assert!(t0.elapsed() < Duration::from_secs(10));
    assert_eq!(poster.posted.len(), 1);
    let _ = handle.join();
}

#[test]
fn cancel_during_settlement_refuses_without_history() {
    // Cancel lands after the post-phase check but before settlement
    // completes: even a confirming final read refuses, so history never
    // advances on a cancelled job.
    struct CancellingTopo {
        reads: usize,
        cancel: Arc<AtomicBool>,
    }
    impl SwipeTopology for CancellingTopo {
        fn display_count(&mut self) -> Result<usize, String> {
            Ok(1)
        }

        fn fresh_full_row(&mut self) -> Result<FullRow, String> {
            self.reads += 1;
            let current = match self.reads {
                1 | 2 => 1001,
                _ => {
                    self.cancel.store(true, Ordering::SeqCst);
                    1001
                }
            };
            Ok(FullRow {
                detached: None,
                display_id: FIX_DISPLAY.to_owned(),
                full_order: vec![1001, 1002],
                user_spaces: vec![1001, 1002],
                current,
            })
        }
    }
    struct FullPoster;
    impl SwipePoster for FullPoster {
        fn post_pairs(&mut self, _sign: f64, pairs: usize) -> PairsPosted {
            PairsPosted {
                began_posted: pairs,
                ended_posted: pairs,
                pending_sign: None,
                error: None,
            }
        }

        fn release(&mut self, _sign: f64) -> Result<(), String> {
            Ok(())
        }

        fn fence(&mut self, _display_id: &str) -> Result<(), String> {
            Ok(())
        }
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let mut topo = CancellingTopo {
        reads: 0,
        cancel: Arc::clone(&cancel),
    };
    let mut poster = FullPoster;
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let gates = open_gates();
    let before = before_row(&[1001, 1002], 1001);
    // The flip lands on the third read (first settlement-loop read);
    // shrink the deadline so the test stays fast either way.
    let err = execute_dock_swipe_select(
        request(1002, Some(&before), None, 200),
        SwipeSeams {
            topo: &mut topo as &mut dyn SwipeTopology,
            poster: &mut poster as &mut dyn SwipePoster,
            latch: &latch,
            cancel: &cancel,
            gates: &gates,
        },
    )
    .expect_err("cancel during settlement refuses");
    assert!(err.reason.contains("cancelled"));
}

#[test]
fn pre_post_fullscreen_insert_refuses_without_posting() {
    // A fullscreen insert lands between the entry and pre-post reads while
    // the current SID is unchanged: the computed ordinal distance is stale,
    // so the dispatch refuses with zero posts.
    let row0_order = vec![1001, 1002, 1003];
    let pre_order = vec![1001, 9001, 1002, 1003];
    let mut topo = FakeTopo {
        counts: vec![Ok(1)].into(),
        rows: vec![
            Ok(FullRow {
                detached: None,
                display_id: FIX_DISPLAY.to_owned(),
                full_order: row0_order.clone(),
                user_spaces: row0_order.clone(),
                current: 1001,
            }),
            Ok(FullRow {
                detached: None,
                display_id: FIX_DISPLAY.to_owned(),
                full_order: pre_order,
                user_spaces: row0_order.clone(),
                current: 1001,
            }),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let mut poster = FakePoster {
        reports: vec![].into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&row0_order, 1001);
    let err = execute_dock_swipe_select(
        request(1003, Some(&before), None, SELECT_ARRIVAL_DEADLINE_MS),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect_err("fullscreen insert pre-post refuses");
    assert!(err.reason.contains("drifted pre-post"), "{err}");
    assert!(poster.posted.is_empty());
}

#[test]
fn pre_post_identity_and_user_row_drift_refuse_without_posting() {
    // Same current SID, but the display identity or the user row moved
    // under the plan: stale ordinal, zero posts either way.
    for (display_id, user_spaces) in [
        (
            "DEADBEEF-DEAD-BEEF-DEAD-DEADBEEFDEAD",
            vec![1001, 1002, 1003],
        ),
        (FIX_DISPLAY, vec![1001, 1002, 1004]),
    ] {
        let order = vec![1001, 1002, 1003];
        let mut topo = FakeTopo {
            counts: vec![Ok(1)].into(),
            rows: vec![
                Ok(FakeTopo::row(FIX_DISPLAY, &order, 1001)),
                Ok(FullRow {
                    detached: None,
                    display_id: display_id.to_owned(),
                    full_order: order.clone(),
                    user_spaces: user_spaces.clone(),
                    current: 1001,
                }),
            ]
            .into(),
            revisions: vec![].into(),
            notify_on_read: vec![],
            reads: 0,
        };
        let mut poster = FakePoster {
            reports: vec![].into(),
            releases: vec![].into(),
            posted: vec![],
            released: vec![],
        };
        let wake = SpaceSelectWake::new();
        let latch = wake.subscribe();
        let cancel = AtomicBool::new(false);
        let gates = open_gates();
        let before = before_row(&order, 1001);
        let err = execute_dock_swipe_select(
            request(1003, Some(&before), None, SELECT_ARRIVAL_DEADLINE_MS),
            seams(&mut topo, &mut poster, &latch, &cancel, &gates),
        )
        .expect_err("identity/user-row drift pre-post refuses");
        assert!(err.reason.contains("drifted pre-post"), "{err}");
        assert!(poster.posted.is_empty());
    }
}

#[test]
fn target_arrival_under_drifted_topology_refuses_without_posting() {
    // The current already reads the target, but the full order moved
    // underneath: no-post proof is only honest on unchanged topology.
    let mut topo = FakeTopo {
        counts: vec![Ok(1)].into(),
        rows: vec![
            Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002], 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002, 1003], 1002)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let mut poster = FakePoster {
        reports: vec![].into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&[1001, 1002], 1001);
    let err = execute_dock_swipe_select(
        request(1002, Some(&before), None, SELECT_ARRIVAL_DEADLINE_MS),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect_err("drifted no-post arrival refuses");
    assert!(err.reason.contains("drifted"), "{err}");
    assert!(poster.posted.is_empty());
}

#[test]
fn version_gate_refuses_without_posting() {
    // The executor consults the shared version gate over the resolved
    // major: >= 27 (and unreadable) refuse with zero posts; < 27 runs.
    // Both branches scripted — no live OS version read from tests.
    for major in [Some(27), Some(28), None] {
        let mut topo = topo_row(&[1001, 1002], 1001);
        let mut poster = FakePoster {
            reports: vec![].into(),
            releases: vec![].into(),
            posted: vec![],
            released: vec![],
        };
        let wake = SpaceSelectWake::new();
        let latch = wake.subscribe();
        let cancel = AtomicBool::new(false);
        let gates = open_gates();
        let req = SwipeRequest {
            target: 1002,
            os_major: major,
            before: None,
            op: None,
            t_base: Instant::now(),
            deadline: Duration::from_millis(100),
        };
        let err =
            execute_dock_swipe_select(req, seams(&mut topo, &mut poster, &latch, &cancel, &gates))
                .expect_err("new payload refuses");
        assert!(err.reason.starts_with("dock-swipe refused:"));
        assert!(poster.posted.is_empty());
    }
    let mut topo = topo_row(&[1001, 1002], 1001);
    topo.rows = vec![
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002], 1001)),
        Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002], 1002)),
    ]
    .into();
    let mut poster = FakePoster {
        reports: vec![].into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let outcome = execute_dock_swipe_select(
        request(1002, None, None, SELECT_ARRIVAL_DEADLINE_MS),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    );
    assert!(outcome.is_ok());
}

#[test]
fn confirmation_topology_change_after_posting_holds_without_replay() {
    // The current reads the target, but the full order moved underneath
    // (a concurrent create): posted yet unproven, history unchanged, no
    // replay. The drain holds under `Accepted` with the genuine post read
    // (never an invented refusal).
    let mut topo = FakeTopo {
        counts: vec![Ok(1), Ok(1)].into(),
        rows: vec![
            Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002], 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002], 1001)),
            Ok(FakeTopo::row(FIX_DISPLAY, &[1001, 1002, 1003], 1002)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let mut poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 1,
            ended_posted: 1,
            pending_sign: None,
            error: None,
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let cancel = AtomicBool::new(false);
    let gates = open_gates();
    let before = before_row(&[1001, 1002], 1001);
    let err = execute_dock_swipe_select(
        request(1002, Some(&before), None, SELECT_ARRIVAL_DEADLINE_MS),
        seams(&mut topo, &mut poster, &latch, &cancel, &gates),
    )
    .expect_err("confirmation topology change holds");
    assert_eq!(err.setter, FrameSetter::Accepted);
    assert!(
        err.reason.contains("topology changed after posting"),
        "{err}"
    );
    assert!(err.reason.contains("no replay"), "{err}");
    assert_eq!(poster.posted.len(), 1);
    assert!(poster.released.is_empty(), "no replay posts a release");
}

#[test]
fn session_version_gates_reject_unknown_and_new_payloads() {
    use crate::space_switch_edges::gesture_payload_allowed;
    assert!(gesture_payload_allowed(Some(15)).is_ok());
    assert!(gesture_payload_allowed(Some(26)).is_ok());
    assert!(gesture_payload_allowed(Some(27)).is_err());
    assert!(gesture_payload_allowed(None).is_err());
}

#[test]
fn swipe_plan_mapping_is_native_order_not_user_row() {
    use crate::space_switch_edges::swipe_plan;
    // The count walks native order (fullscreen 9001 included); a
    // user-row-only distance would miscount it as adjacent.
    assert_eq!(swipe_plan(&[1001, 9001, 1003], 1001, 1003), Ok((1.0, 2)));
    assert_eq!(swipe_plan(&[1001, 9001, 1003], 1003, 1001), Ok((-1.0, 2)));
}

#[test]
fn own_switch_tag_bypass_contract_holds_for_key_shapes() {
    // The gesture route carries the own-switch tag for parity (the tap
    // observes key chords only, so gestures pass by construction); the
    // key-chord own-switch pass itself stays exact.
    assert_ne!(crate::input_match::OWN_SWITCH_USER_DATA, 0);
    assert!(crate::input_match::is_own_switch_chord(
        crate::input_match::OWN_SWITCH_USER_DATA,
        crate::input_match::TapKeyKind::KeyDown,
        crate::input_match::SWITCH_CTRL_BIT,
        i64::from(crate::input_match::SWITCH_KEY_RIGHT),
    ));
    assert!(!crate::input_match::is_own_switch_chord(
        0,
        crate::input_match::TapKeyKind::KeyDown,
        crate::input_match::SWITCH_CTRL_BIT,
        i64::from(crate::input_match::SWITCH_KEY_RIGHT),
    ));
    // Route pins: the multi-pair poster emits through the session tap
    // with the tagged pinned branch (source-shape pin, never a live
    // post from tests).
    let source = include_str!("space_switch_edges.rs");
    assert!(source.contains("SessionEventTap"));
    assert!(source.contains("post_gesture_pairs"));
    assert!(source.contains("OWN_SWITCH_USER_DATA"));
}

/// Producer-shaped SLS row fixture: managed-identifier UUID shape, native
/// order mixing user, fullscreen, and system Spaces, realistic SID scale.
fn producer_row() -> SlsDisplayRow {
    SlsDisplayRow {
        identifier: Some(FIX_UUID.to_owned()),
        spaces: vec![48201, 48202, 91500, 48203, 70001],
        current: Some(48201),
    }
}

fn producer_type(sid: u64) -> Result<SlsSpaceType, String> {
    match sid {
        48201..=48203 => Ok(SlsSpaceType::User),
        91500 => Ok(SlsSpaceType::Fullscreen),
        70001 => Ok(SlsSpaceType::System),
        _ => Ok(SlsSpaceType::Other(-1)),
    }
}

#[test]
fn pinned_row_assembly_proves_identity_order_and_types() {
    let row = producer_row();
    let full = assemble_pinned_row(
        &row.spaces,
        row.current,
        row.identifier.as_deref(),
        &producer_type,
        0,
        7,
        FIX_UUID,
    )
    .expect("producer row assembles");
    assert_eq!(full.display_id, FIX_UUID);
    assert_eq!(full.full_order, vec![48201, 48202, 91500, 48203, 70001]);
    assert_eq!(full.user_spaces, vec![48201, 48202, 48203]);
    assert_eq!(full.current, 48201);
}

#[test]
fn pinned_row_assembly_refuses_every_unpinned_shape() {
    let row = producer_row();
    // Zero CG ID.
    assert!(
        assemble_pinned_row(
            &row.spaces,
            row.current,
            row.identifier.as_deref(),
            &producer_type,
            0,
            0,
            FIX_UUID
        )
        .is_err()
    );
    // Stale publication (identifier mismatch).
    assert!(
        assemble_pinned_row(
            &row.spaces,
            row.current,
            row.identifier.as_deref(),
            &producer_type,
            0,
            7,
            "DEADBEEF-DEAD-BEEF-DEAD-DEADBEEFDEAD"
        )
        .is_err()
    );
    // Missing identity, empty order, missing current, current outside
    // order, unreadable type, and user-empty rows all refuse.
    assert!(
        assemble_pinned_row(
            &row.spaces,
            row.current,
            None,
            &producer_type,
            0,
            7,
            FIX_UUID
        )
        .is_err()
    );
    assert!(
        assemble_pinned_row(
            &[],
            Some(48201),
            row.identifier.as_deref(),
            &producer_type,
            0,
            7,
            FIX_UUID
        )
        .is_err()
    );
    assert!(
        assemble_pinned_row(
            &row.spaces,
            None,
            row.identifier.as_deref(),
            &producer_type,
            0,
            7,
            FIX_UUID
        )
        .is_err()
    );
    assert!(
        assemble_pinned_row(
            &row.spaces,
            Some(99999),
            row.identifier.as_deref(),
            &producer_type,
            0,
            7,
            FIX_UUID
        )
        .is_err()
    );
    assert!(
        assemble_pinned_row(
            &row.spaces,
            row.current,
            row.identifier.as_deref(),
            &|_| Err::<SlsSpaceType, String>("type symbols unavailable".to_owned()),
            0,
            7,
            FIX_UUID
        )
        .is_err()
    );
    assert!(
        assemble_pinned_row(
            &[91500, 70001],
            Some(91500),
            row.identifier.as_deref(),
            &producer_type,
            0,
            7,
            FIX_UUID
        )
        .is_err()
    );
}

#[test]
fn owner_backend_select_wires_before_gates_and_seams() {
    // Numbered select through the owner backend with every seam scripted:
    // the `before` row fences entry, owner-fresh gates authorize, and the
    // swipe settles on the exact SID.
    let order = vec![48201, 48202, 48203];
    let topo = FakeTopo {
        counts: vec![Ok(1), Ok(1)].into(),
        rows: vec![
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 48201)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 48201)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 48203)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 2,
            ended_posted: 2,
            pending_sign: None,
            error: None,
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = Arc::new(wake.subscribe());
    let cancel = Arc::new(AtomicBool::new(false));
    let legs = crate::dock_swipe_select::PinnedLegs {
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: FIX_UUID.to_owned(),
        published_displays: vec![],
        published_separate: None,
        settle_deadline: Duration::from_millis(3000),
    };
    let mut backend = OwnerSelectBackend::pinned_with(crate::dock_swipe_select::OwnerBackendArgs {
        legs,
        latch,
        cancel,
        budget_secs: 30,
        os_major: Some(26),
        gate_reads: Box::new(FakeGates {
            gates: vec![open_gates()].into(),
        }),
        creator: Box::new(FakeCreate {
            results: VecDeque::new(),
            log: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
            calls: Vec::new(),
        }),
        exit_gate: Box::new(FakeExitGate::new(std::rc::Rc::new(
            std::cell::RefCell::new(Vec::new()),
        ))),
        topo,
        poster,
        op: Some("op-9".to_owned()),
        t_base: Instant::now(),
        fixture_gate: None,
    });
    backend.test_force_os_major(26);
    let before = before_row(&order, 48201);
    backend
        .select(&before, 48203)
        .expect("owner backend select settles");
}

#[test]
fn owner_backend_create_refuses_cancelled_and_locked_without_touch() {
    // Cancellation and owner-fresh locked gates refuse the create leg
    // before any topology or MC touch (empty scripted queues would panic
    // on any read).
    for gates in [
        None,
        Some(SelectGates {
            session_unlocked: false,
            secure_active: false,
            lock_screen: false,
        }),
        Some(SelectGates {
            session_unlocked: true,
            secure_active: true,
            lock_screen: false,
        }),
        Some(SelectGates {
            session_unlocked: true,
            secure_active: false,
            lock_screen: true,
        }),
    ] {
        let topo = FakeTopo {
            counts: vec![].into(),
            rows: vec![].into(),
            revisions: vec![].into(),
            notify_on_read: vec![],
            reads: 0,
        };
        let poster = FakePoster {
            reports: vec![].into(),
            releases: vec![].into(),
            posted: vec![],
            released: vec![],
        };
        let wake = SpaceSelectWake::new();
        let latch = Arc::new(wake.subscribe());
        let cancel = Arc::new(AtomicBool::new(gates.is_none()));
        let legs = crate::dock_swipe_select::PinnedLegs {
            display_index: 0,
            pinned_cgid: 7,
            pinned_uuid: FIX_UUID.to_owned(),
            published_displays: vec![],
            published_separate: None,
            settle_deadline: Duration::from_millis(100),
        };
        let mut backend =
            OwnerSelectBackend::pinned_with(crate::dock_swipe_select::OwnerBackendArgs {
                legs,
                latch,
                cancel,
                budget_secs: 30,
                os_major: Some(26),
                gate_reads: Box::new(FakeGates {
                    gates: gates.map(|g| vec![g]).unwrap_or_default().into(),
                }),
                creator: Box::new(FakeCreate {
                    results: VecDeque::new(),
                    log: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
                    calls: Vec::new(),
                }),
                exit_gate: Box::new(FakeExitGate::new(std::rc::Rc::new(
                    std::cell::RefCell::new(Vec::new()),
                ))),
                topo,
                poster,
                op: None,
                t_base: Instant::now(),
                fixture_gate: None,
            });
        backend.test_force_os_major(26);
        let before = before_row(&[48201], 48201);
        assert!(
            backend.create(&before).is_err(),
            "cancelled/locked create refuses without touch"
        );
    }
}

#[test]
fn owner_backend_revoked_permit_refuses_create_and_select_without_posts() {
    // A revoked, never-issued permit refuses both effect legs with the
    // typed superseded outcome before any post: the scripted poster and
    // creator queues below are empty tripwires (any post or create call
    // would panic), and the shared creator log must stay empty.
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let topo = FakeTopo {
        counts: vec![Ok(1); 8].into(),
        rows: vec![Ok(FakeTopo::row(FIX_DISPLAY, &[48201, 48203], 48201)); 8].into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let poster = FakePoster {
        reports: vec![].into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let wake = SpaceSelectWake::new();
    let latch = Arc::new(wake.subscribe());
    let cancel = Arc::new(AtomicBool::new(false));
    let legs = crate::dock_swipe_select::PinnedLegs {
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: FIX_UUID.to_owned(),
        published_displays: vec![],
        published_separate: None,
        settle_deadline: Duration::from_millis(100),
    };
    let mut backend = OwnerSelectBackend::pinned_with(crate::dock_swipe_select::OwnerBackendArgs {
        legs,
        latch,
        cancel,
        budget_secs: 30,
        os_major: Some(26),
        gate_reads: Box::new(FakeGates {
            gates: vec![open_gates(); 8].into(),
        }),
        creator: Box::new(FakeCreate {
            results: VecDeque::new(),
            log: std::rc::Rc::clone(&log),
            calls: Vec::new(),
        }),
        exit_gate: Box::new(FakeExitGate::new(std::rc::Rc::new(
            std::cell::RefCell::new(Vec::new()),
        ))),
        topo,
        poster,
        op: Some("op-revoked".to_owned()),
        t_base: Instant::now(),
        fixture_gate: None,
    });
    backend.test_force_os_major(26);
    let permit = crate::select_actuator::SelectIssuePermit::new(
        99,
        "op-revoked".to_owned(),
        tiler_core::directional::OutputId(FIX_DISPLAY.to_owned()),
        0,
        None,
    );
    permit.revoke();
    backend.bind_issue_permit(Some(permit));
    let before = before_row(&[48201, 48203], 48201);
    let create_err = backend.create(&before).expect_err("revoked create refuses");
    assert!(
        create_err.superseded,
        "typed superseded create: {create_err:?}"
    );
    let select_err = backend
        .select(&before, 48203)
        .expect_err("revoked select refuses");
    assert!(
        select_err.superseded,
        "typed superseded select: {select_err:?}"
    );
    assert!(
        log.borrow().is_empty(),
        "creator never called under a revoked permit"
    );
}

// --- Post-create Mission Control exit gate (Dock AXExposeExit) ---
//
// Regression for the reproduced product failure: after a trailing create,
// the two-pair gesture posted while Mission Control was still Dock-active
// had no effect through the 3 s deadline. The AX `mc`-group read the close
// poll uses can report absent while Dock still gates gestures
// (`space_manager_focus_space` refuses under `mission_control_is_active`,
// which clears only on Dock `AXExposeExit` — yabai `dd84572`
// `src/mission_control.c`). These tests drive the production
// `OwnerSelectBackend` create/select legs with scripted topology, poster,
// create, and exit-gate seams: no WindowServer post, no live read.

fn paired_poster(pairs: usize) -> FakePoster {
    FakePoster {
        reports: vec![PairsPosted {
            began_posted: pairs,
            ended_posted: pairs,
            pending_sign: None,
            error: None,
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    }
}

fn trailing_topo() -> FakeTopo {
    // Call order: create drift snapshot ([71,72] cur 72), select entry
    // row ([71,72,73] cur 72), pre-post row (unchanged), settle arrival
    // (target 73 current with identical topology).
    FakeTopo {
        counts: vec![Ok(1), Ok(1)].into(),
        rows: vec![
            Ok(FakeTopo::row(FIX_DISPLAY, &[71, 72], 72)),
            Ok(FakeTopo::row(FIX_DISPLAY, &[71, 72, 73], 72)),
            Ok(FakeTopo::row(FIX_DISPLAY, &[71, 72, 73], 72)),
            Ok(FakeTopo::row(FIX_DISPLAY, &[71, 72, 73], 73)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    }
}

#[allow(clippy::too_many_arguments)]
fn trailing_backend<P: SwipePoster>(
    topo: FakeTopo,
    poster: P,
    gates: Vec<SelectGates>,
    creator_results: Vec<Result<(), String>>,
    arm_results: Vec<Result<(), String>>,
    await_results: Vec<Result<(), String>>,
) -> (OwnerSelectBackend<FakeTopo, P>, EventLog, Arc<AtomicBool>) {
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let wake = SpaceSelectWake::new();
    let latch = Arc::new(wake.subscribe());
    let cancel = Arc::new(AtomicBool::new(false));
    let legs = crate::dock_swipe_select::PinnedLegs {
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: FIX_UUID.to_owned(),
        published_displays: vec![crate::topology::DisplayGeometry {
            cg_id: 7,
            uuid: Some(FIX_UUID.to_owned()),
            cg_bounds: None,
            visible: None,
            scale: 2.0,
        }],
        published_separate: Some(true),
        settle_deadline: Duration::from_millis(100),
    };
    let mut gate = FakeExitGate::new(std::rc::Rc::clone(&log));
    gate.arm_results = arm_results.into();
    gate.await_results = await_results.into();
    let backend = OwnerSelectBackend::pinned_with(crate::dock_swipe_select::OwnerBackendArgs {
        legs,
        latch,
        cancel: Arc::clone(&cancel),
        budget_secs: 30,
        os_major: Some(26),
        gate_reads: Box::new(FakeGates {
            gates: gates.into(),
        }),
        creator: Box::new(FakeCreate {
            results: creator_results.into(),
            log: std::rc::Rc::clone(&log),
            calls: Vec::new(),
        }),
        exit_gate: Box::new(gate),
        topo,
        poster,
        op: Some("op-exit".to_owned()),
        t_base: Instant::now(),
        fixture_gate: None,
    });
    (backend, log, cancel)
}

const EXIT_TIMEOUT: &str = "trailing post-create select unproven: Mission Control exit (Dock AXExposeExit) unobserved within 2000ms (wedged-Dock guard); created Space retained with proof; no gesture dispatched";

#[test]
fn post_create_select_dispatches_no_gesture_until_exit_observed() {
    // Core regression: the exit never arrives, so the select refuses and
    // posts zero gesture pairs — the reproduced no-effect dispatch cannot
    // recur. The shared order log proves the watch armed BEFORE the append.
    let (mut backend, log, _cancel) = trailing_backend(
        trailing_topo(),
        paired_poster(1),
        vec![open_gates(), open_gates()],
        vec![Ok(())],
        vec![Ok(())],
        vec![Err(EXIT_TIMEOUT.to_owned())],
    );
    backend
        .create(&before_row(&[71, 72], 72))
        .expect("scripted append succeeds");
    let err = backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect_err("unobserved exit refuses the post-create select");
    assert!(
        err.reason.contains("no gesture dispatched"),
        "refusal names the no-dispatch contract: {err}"
    );
    assert!(
        backend.test_poster().posted.is_empty(),
        "no gesture pair posts before the exit: {:?}",
        backend.test_poster().posted
    );
    assert!(
        backend.test_poster().released.is_empty(),
        "no release edge posts on the refused path"
    );
    assert_eq!(
        *log.borrow(),
        vec!["arm", "append", "await"],
        "watch arms before the append, await runs at select"
    );
}

#[test]
fn post_create_select_posts_once_exit_observed() {
    // Exact exit delivered: the single-pair gesture posts and the select
    // settles on the fresh target read.
    let (mut backend, log, _cancel) = trailing_backend(
        trailing_topo(),
        paired_poster(1),
        vec![open_gates(), open_gates()],
        vec![Ok(())],
        vec![Ok(())],
        vec![Ok(())],
    );
    backend
        .create(&before_row(&[71, 72], 72))
        .expect("scripted append succeeds");
    backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect("observed exit releases the post-create select");
    assert_eq!(
        backend.test_poster().posted,
        vec![(1.0, 1)],
        "exactly the planned pair posts after the exit"
    );
    assert_eq!(*log.borrow(), vec!["arm", "append", "await"]);
}

#[test]
fn post_create_select_27_uses_targeted_hook_not_classic() {
    // The same post-append consumer routes to the shared macOS 27 hook on
    // 27 (the old classic payload refuses there), with no classic post.
    let (mut backend, log, _cancel) = trailing_backend(
        trailing_topo(),
        ScriptedPoster::targeted(Ok(())),
        vec![open_gates(), open_gates()],
        vec![Ok(())],
        vec![Ok(())],
        vec![Ok(())],
    );
    backend.test_force_os_major(27);
    backend
        .create(&before_row(&[71, 72], 72))
        .expect("scripted append succeeds");
    backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect("the targeted hook settles the select");
    assert_eq!(
        *backend.test_poster().targeted_calls.lock().unwrap(),
        vec![(72, 73)],
        "exactly one shared macOS 27 hook call"
    );
    assert!(
        backend.test_poster().posted.is_empty(),
        "the classic payload does not run on 27"
    );
    assert_eq!(*log.borrow(), vec!["arm", "append", "await"]);
}

#[test]
fn post_create_select_27_accepted_holds_pending_without_classic() {
    // Accepted-after-post is the typed unproven signal: the owner holds the
    // row for the core's append adoption, never replays, and never runs the
    // classic payload.
    let (mut backend, _log, _cancel) = trailing_backend(
        trailing_topo(),
        ScriptedPoster::targeted(Err(DispatchError::accepted(
            "Dock swipe arrival unproven; no replay",
        ))),
        vec![open_gates(), open_gates()],
        vec![Ok(())],
        vec![Ok(())],
        vec![Ok(())],
    );
    backend.test_force_os_major(27);
    backend
        .create(&before_row(&[71, 72], 72))
        .expect("scripted append succeeds");
    let error = backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect_err("an unproven targeted arrival holds");
    assert_eq!(error.setter, FrameSetter::Accepted);
    assert_eq!(
        *backend.test_poster().targeted_calls.lock().unwrap(),
        vec![(72, 73)]
    );
    assert!(
        backend.test_poster().posted.is_empty(),
        "no classic fallback after a posted target"
    );
    let held = backend
        .snapshot()
        .expect_err("the accepted hook keeps the row unproven");
    assert!(
        held.contains("posted Dock swipe lacks exact all-display confirmation"),
        "typed accepted error drives the held state: {held}"
    );
}

#[test]
fn keyboard_targeted_27_accepted_never_falls_back_to_mc() {
    // The keyboard route has an approved zero-post MC fallback; an accepted
    // (posted) error must not take it and must keep the unproven hold.
    let (mut backend, _log, _cancel) = trailing_backend(
        FakeTopo {
            counts: vec![].into(),
            rows: vec![].into(),
            revisions: vec![].into(),
            notify_on_read: vec![],
            reads: 0,
        },
        ScriptedPoster::targeted(Err(DispatchError::accepted(
            "posted targeted keyboard select unproven",
        ))),
        vec![open_gates()],
        vec![],
        vec![],
        vec![],
    );
    backend.test_force_os_major(27);
    backend.bind_claim_routes(&drain_plan(
        crate::runtime_types::InputSemanticAction::WorkspaceSelect { index: 1 },
        "op-keyboard-targeted",
        "space-12",
        11,
    ));
    let error = backend
        .select(&before_row(&[11, 12], 11), 12)
        .expect_err("the posted keyboard attempt holds");
    assert_eq!(error.setter, FrameSetter::Accepted);
    assert_eq!(error.reason, "posted targeted keyboard select unproven");
    assert_eq!(
        *backend.test_poster().targeted_calls.lock().unwrap(),
        vec![(11, 12)],
        "the fallback never dispatches after a post"
    );
    assert!(
        backend.snapshot().is_err(),
        "the accepted error retains the unproven hold"
    );
}

#[test]
fn targeted_27_select_waits_for_exit_before_hook() {
    // Post-append ordering: an unobserved Dock exit refuses before the
    // targeted hook can dispatch, even on 27.
    let (mut backend, log, _cancel) = trailing_backend(
        trailing_topo(),
        ScriptedPoster::targeted(Ok(())),
        vec![open_gates()],
        vec![Ok(())],
        vec![Ok(())],
        vec![Err(EXIT_TIMEOUT.to_owned())],
    );
    backend.test_force_os_major(27);
    backend
        .create(&before_row(&[71, 72], 72))
        .expect("scripted append succeeds");
    let error = backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect_err("unobserved exit refuses before the hook");
    assert!(error.reason.contains("no gesture dispatched"), "{error}");
    assert!(
        backend
            .test_poster()
            .targeted_calls
            .lock()
            .unwrap()
            .is_empty(),
        "the targeted hook never runs before the exit"
    );
    assert_eq!(*log.borrow(), vec!["arm", "append", "await"]);
}

#[test]
fn pre_27_post_create_select_stays_classic_with_targeted_capable_poster() {
    // Version fence: the post-append consumer keeps the classic payload
    // before 27 even when the poster supports the augmented hook.
    let (mut backend, _log, _cancel) = trailing_backend(
        trailing_topo(),
        ScriptedPoster::classic(1),
        vec![open_gates(), open_gates()],
        vec![Ok(())],
        vec![Ok(())],
        vec![Ok(())],
    );
    backend.test_force_os_major(26);
    backend
        .create(&before_row(&[71, 72], 72))
        .expect("scripted append succeeds");
    backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect("classic select settles");
    assert_eq!(
        backend.test_poster().posted,
        vec![(1.0, 1)],
        "pre-27 keeps the proven classic pair payload"
    );
    assert!(
        backend
            .test_poster()
            .targeted_calls
            .lock()
            .unwrap()
            .is_empty(),
        "the macOS 27 hook is fenced off before 27"
    );
}

#[test]
fn exit_watch_arm_failure_refuses_create_pre_effect() {
    // Registration failure refuses BEFORE any append: nothing created,
    // nothing posted, nothing to adopt.
    let (mut backend, log, _cancel) = trailing_backend(
        trailing_topo(),
        paired_poster(1),
        vec![open_gates()],
        vec![],
        vec![Err(
            "exit watch refused pre-effect: AXObserverCreate pid 42: kAXErrorAPIDisabled"
                .to_owned(),
        )],
        vec![],
    );
    let err = backend
        .create(&before_row(&[71, 72], 72))
        .expect_err("failed arm refuses pre-effect");
    assert!(
        err.reason.contains("trailing create refused"),
        "refusal is honest pre-effect: {err}"
    );
    assert_eq!(
        *log.borrow(),
        vec!["arm"],
        "no append runs after a refused arm"
    );
    assert!(
        backend.test_poster().posted.is_empty(),
        "no gesture posts without an append"
    );
}

#[test]
fn create_failure_disarms_unawaited_watch() {
    // The append itself fails after a successful arm: the watch tears down
    // promptly, and the follow-up select runs as an ordinary (unarmed)
    // select — no stale await, no leaked registration.
    let (mut backend, log, _cancel) = trailing_backend(
        trailing_topo(),
        paired_poster(1),
        vec![open_gates(), open_gates()],
        vec![Err("mc gone".to_owned())],
        vec![Ok(())],
        vec![],
    );
    let err = backend
        .create(&before_row(&[71, 72], 72))
        .expect_err("failed append refuses");
    assert_eq!(err.reason, "mc gone");
    backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect("disarmed watch leaves an ordinary select");
    assert_eq!(
        backend.test_poster().posted,
        vec![(1.0, 1)],
        "the ordinary select still posts its pair"
    );
    assert_eq!(
        *log.borrow(),
        vec!["arm", "append", "disarm"],
        "armed-but-never-awaited watch disarms on the create failure"
    );
}

#[test]
fn normal_existing_select_arms_no_exit_watch() {
    // Non-trailing selects never open Mission Control for the create leg,
    // so they arm no watch and pay no wait.
    let topo = FakeTopo {
        counts: vec![Ok(1), Ok(1)].into(),
        rows: vec![
            Ok(FakeTopo::row(FIX_DISPLAY, &[71, 72, 73], 71)),
            Ok(FakeTopo::row(FIX_DISPLAY, &[71, 72, 73], 71)),
            Ok(FakeTopo::row(FIX_DISPLAY, &[71, 72, 73], 73)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let (mut backend, log, _cancel) = trailing_backend(
        topo,
        paired_poster(2),
        vec![open_gates()],
        vec![],
        vec![],
        vec![],
    );
    backend
        .select(&before_row(&[71, 72, 73], 71), 73)
        .expect("existing select settles");
    assert_eq!(backend.test_poster().posted, vec![(1.0, 2)]);
    assert!(
        log.borrow().is_empty(),
        "no arm/await/disarm on the normal path: {:?}",
        *log.borrow()
    );
}

#[test]
fn post_create_exit_wait_answers_cancellation() {
    // The job cancel flag reaches the gate: a cancelled wait refuses
    // promptly with no gesture post.
    let (mut backend, log, cancel) = trailing_backend(
        trailing_topo(),
        paired_poster(1),
        vec![open_gates(), open_gates()],
        vec![Ok(())],
        vec![Ok(())],
        vec![],
    );
    backend
        .create(&before_row(&[71, 72], 72))
        .expect("scripted append succeeds");
    cancel.store(true, Ordering::SeqCst);
    let err = backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect_err("cancelled exit wait refuses");
    assert!(
        err.reason
            .contains("cancelled while awaiting Mission Control exit"),
        "cancellation refuses honestly: {err}"
    );
    assert!(
        backend.test_poster().posted.is_empty(),
        "no gesture posts on the cancelled path"
    );
    assert_eq!(*log.borrow(), vec!["arm", "append", "await"]);
}

// --- Post-append CompositeReadback (macOS >=27 WindowManager route) ---
//
// The committed WindowManager route replaces the Dock `AXExposeExit`
// wait exclusively: no Dock watch arms, the composite gate awaits in
// its place, and the binding rides the targeted job for the final
// fresh check. Every other route keeps the legacy Dock wait.

fn composite_wm_identity() -> crate::composite_readback::ProcessIdentity {
    crate::composite_readback::ProcessIdentity {
        pid: 4242,
        start_sec: 1_700_000_000,
        start_usec: 123_456,
    }
}

fn wm_owner() -> crate::mc_lifecycle::PinnedActualOwner {
    crate::mc_lifecycle::PinnedActualOwner::WindowManager {
        identity: composite_wm_identity(),
        original: crate::mc_probe::TopologySnapshot {
            displays: vec![crate::mc_probe::DisplaySpaces {
                identifier: Some(FIX_UUID.to_owned()),
                spaces: vec![71, 72],
                current: Some(72),
            }],
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn composite_backend<P: SwipePoster>(
    poster: P,
    gates: Vec<SelectGates>,
    identity: Option<crate::composite_readback::ProcessIdentity>,
    creator_results: Vec<Result<Option<crate::mc_lifecycle::PinnedActualOwner>, String>>,
    arm_results: Vec<Result<(), String>>,
    await_results: Vec<Result<(), String>>,
) -> (OwnerSelectBackend<FakeTopo, P>, EventLog) {
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let wake = SpaceSelectWake::new();
    let latch = Arc::new(wake.subscribe());
    let cancel = Arc::new(AtomicBool::new(false));
    let legs = crate::dock_swipe_select::PinnedLegs {
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: FIX_UUID.to_owned(),
        published_displays: vec![crate::topology::DisplayGeometry {
            cg_id: 7,
            uuid: Some(FIX_UUID.to_owned()),
            cg_bounds: None,
            visible: None,
            scale: 2.0,
        }],
        published_separate: Some(true),
        settle_deadline: Duration::from_millis(100),
    };
    let mut gate = FakeExitGate::new(std::rc::Rc::clone(&log));
    gate.arm_results = arm_results.into();
    gate.await_results = await_results.into();
    let backend = OwnerSelectBackend::pinned_with(crate::dock_swipe_select::OwnerBackendArgs {
        legs,
        latch,
        cancel,
        budget_secs: 30,
        os_major: Some(27),
        gate_reads: Box::new(FakeGates {
            gates: gates.into(),
        }),
        creator: Box::new(ScriptedCreate {
            identity: vec![identity].into(),
            owners: creator_results.into(),
            log: std::rc::Rc::clone(&log),
        }),
        exit_gate: Box::new(gate),
        topo: trailing_topo(),
        poster,
        op: Some("op-composite".to_owned()),
        t_base: Instant::now(),
        fixture_gate: None,
    });
    (backend, log)
}

#[test]
fn post_create_27_wm_owned_routes_to_composite_candidate() {
    // WindowManager-owned press on 27: the Dock watch armed first (error
    // retained), the leg classifies the actual owner, and the select
    // tears the unused watch down and carries the composite candidate
    // to the targeted hook - no Dock await ever runs.
    let (mut backend, log) = composite_backend(
        ScriptedPoster::targeted(Ok(())),
        vec![open_gates(), open_gates()],
        Some(composite_wm_identity()),
        vec![Ok(Some(wm_owner()))],
        vec![Ok(())],
        vec![],
    );
    backend
        .create(&before_row(&[71, 72], 72))
        .expect("composite append succeeds");
    backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect("composite candidate releases the post-append select");
    assert_eq!(
        *backend.test_poster().targeted_calls.lock().unwrap(),
        vec![(72, 73)],
        "exactly one shared macOS 27 hook call"
    );
    assert_eq!(
        *log.borrow(),
        vec!["arm", "append", "disarm"],
        "armed first, classified at the press, unused watch torn down; no Dock await"
    );
}

#[test]
fn post_create_27_unproven_owner_throws_closed() {
    // Hooked create with neither an armed Dock watch (arm failed, error
    // retained on 27) nor a WindowManager owner: the select fails
    // closed - the append is retained and nothing dispatches.
    let (mut backend, log) = composite_backend(
        ScriptedPoster::targeted(Ok(())),
        vec![open_gates()],
        Some(composite_wm_identity()),
        vec![Ok(None)],
        vec![Err("no Dock watch available".to_owned())],
        vec![],
    );
    backend
        .create(&before_row(&[71, 72], 72))
        .expect("arm error retained on 27; append still runs");
    let err = backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect_err("unproven exit holds the select");
    assert_eq!(err.setter, FrameSetter::Threw);
    assert!(err.reason.contains("no gesture dispatched"), "{err}");
    assert!(
        backend
            .test_poster()
            .targeted_calls
            .lock()
            .unwrap()
            .is_empty(),
        "no gesture dispatches on an unproven exit"
    );
    assert_eq!(*log.borrow(), vec!["arm", "append", "disarm"]);
}

#[test]
fn post_create_27_unproven_owner_disarms_armed_watch() {
    // Same unclassified outcome, but the Dock watch DID arm: the
    // unproven select must tear it down explicitly - no await will
    // ever consume it on this route.
    let (mut backend, log) = composite_backend(
        ScriptedPoster::targeted(Ok(())),
        vec![open_gates()],
        Some(composite_wm_identity()),
        vec![Ok(None)],
        vec![Ok(())],
        vec![],
    );
    backend
        .create(&before_row(&[71, 72], 72))
        .expect("hooked append succeeds");
    let err = backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect_err("unproven exit holds the select");
    assert_eq!(err.setter, FrameSetter::Threw);
    assert_eq!(
        *log.borrow(),
        vec!["arm", "append", "disarm"],
        "the armed-but-unawaitable watch is torn down on the unproven route"
    );
}

#[test]
fn composite_zero_post_threw_does_not_hold_row_unproven() {
    // A composite-boundary `Threw` (deadline/cancel before the first
    // post) is known zero-post: the row must stay snapshot-readable so
    // the caller records the genuine unchanged post instead of `None`.
    let (mut backend, _log) = composite_backend(
        ScriptedPoster::targeted(Err(DispatchError::threw(
            "trailing post-create select unproven: Mission Control exit (CompositeReadback) unproven within 2000ms; created Space retained with proof; no gesture dispatched",
        ))),
        vec![open_gates()],
        Some(composite_wm_identity()),
        vec![Ok(Some(wm_owner()))],
        vec![Ok(())],
        vec![],
    );
    backend
        .create(&before_row(&[71, 72], 72))
        .expect("composite append succeeds");
    let err = backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect_err("the zero-post boundary throw holds the select");
    assert_eq!(err.setter, FrameSetter::Threw);
    let post = backend
        .snapshot()
        .expect("a known zero-post composite throw must not poison the row");
    assert_eq!(
        post.current, 72,
        "the genuine unchanged post stays readable"
    );
    assert_eq!(post.spaces, vec![71, 72, 73]);
}

#[test]
fn composite_accepted_still_holds_row_unproven() {
    // Contrast: a composite `Accepted` means the gesture posted with
    // an unproven arrival - the uncertain hold (and its unreadable
    // post) is preserved exactly.
    let (mut backend, _log) = composite_backend(
        ScriptedPoster::targeted(Err(DispatchError::accepted(
            "Dock swipe arrival unproven; no replay",
        ))),
        vec![open_gates()],
        Some(composite_wm_identity()),
        vec![Ok(Some(wm_owner()))],
        vec![Ok(())],
        vec![],
    );
    backend
        .create(&before_row(&[71, 72], 72))
        .expect("composite append succeeds");
    let err = backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect_err("the posted composite attempt holds");
    assert_eq!(err.setter, FrameSetter::Accepted);
    assert!(
        backend.snapshot().is_err(),
        "a posted-but-unproven composite attempt keeps the row held"
    );
}

#[test]
fn post_create_27_dock_owned_keeps_dock_route() {
    // Dock-owned press on 27 (no acquired identity): the armed watch
    // awaits exactly as the legacy route - a valid Dock append is never
    // refused for lacking a WindowManager binding.
    let (mut backend, log) = composite_backend(
        ScriptedPoster::targeted(Ok(())),
        vec![open_gates(), open_gates()],
        None,
        vec![Ok(Some(crate::mc_lifecycle::PinnedActualOwner::Dock))],
        vec![Ok(())],
        vec![Ok(())],
    );
    backend
        .create(&before_row(&[71, 72], 72))
        .expect("Dock-owned append succeeds");
    backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect("Dock exit releases the targeted hook");
    assert_eq!(
        *backend.test_poster().targeted_calls.lock().unwrap(),
        vec![(72, 73)]
    );
    assert_eq!(*log.borrow(), vec!["arm", "append", "await"]);
}

#[test]
fn post_create_26_owner_ignored_dock_route_unchanged() {
    // Version fence: before 27 the create runs unhooked, the identity is
    // never acquired, and a scripted owner is ignored; the Dock watch
    // arms, awaits, and settles the classic select exactly as before.
    let (mut backend, log) = composite_backend(
        paired_poster(1),
        vec![open_gates(), open_gates()],
        Some(composite_wm_identity()),
        vec![Ok(Some(wm_owner()))],
        vec![Ok(())],
        vec![Ok(())],
    );
    backend.test_force_os_major(26);
    backend
        .create(&before_row(&[71, 72], 72))
        .expect("legacy append succeeds");
    backend
        .select(&before_row(&[71, 72, 73], 72), 73)
        .expect("Dock exit releases the classic post-create select");
    assert_eq!(backend.test_poster().posted, vec![(1.0, 1)]);
    assert_eq!(
        *log.borrow(),
        vec!["arm", "append", "await"],
        "the original Dock watch route is unchanged"
    );
}

fn loop_candidate() -> crate::composite_readback::CompositeCandidate {
    crate::composite_readback::CompositeCandidate {
        provenance: crate::composite_readback::AppendProvenance {
            surface: crate::mc_probe::McSurface::WindowManager,
            identity: composite_wm_identity(),
        },
        display: 0,
        source_sid: 10,
        appended_sid: 99,
        original: crate::mc_probe::TopologySnapshot {
            displays: vec![crate::mc_probe::DisplaySpaces {
                identifier: Some("D0".to_owned()),
                spaces: vec![10, 11],
                current: Some(10),
            }],
        },
        first_sample_ms: 0,
    }
}

fn loop_topo(spaces: &[u64], current: u64) -> crate::mc_probe::TopologySnapshot {
    crate::mc_probe::TopologySnapshot {
        displays: vec![crate::mc_probe::DisplaySpaces {
            identifier: Some("D0".to_owned()),
            spaces: spaces.to_vec(),
            current: Some(current),
        }],
    }
}

fn loop_sample(
    ax: crate::composite_readback::AxNamespace,
    cg: crate::composite_readback::CgPresentation,
    topology: crate::mc_probe::TopologySnapshot,
    age_ms: u64,
) -> crate::dock_swipe_select::CompositeSample {
    crate::dock_swipe_select::CompositeSample {
        topology: Some(topology),
        ax,
        cg,
        age_ms,
    }
}

fn loop_absent(
    topology: crate::mc_probe::TopologySnapshot,
    age_ms: u64,
) -> crate::dock_swipe_select::CompositeSample {
    use crate::composite_readback::{AxNamespace, CgPresentation};
    loop_sample(
        AxNamespace::Absent {
            identity: composite_wm_identity(),
        },
        CgPresentation::Absent {
            identity: composite_wm_identity(),
        },
        topology,
        age_ms,
    )
}

fn run_boundary_loop(
    samples: Vec<crate::dock_swipe_select::CompositeSample>,
    wait_ms: u64,
    cancel_on_sample: Option<usize>,
    guarded_results: Vec<Result<(), String>>,
) -> (Result<Result<(), String>, DispatchError>, usize, u64) {
    use std::cell::Cell;
    let cancel = Arc::new(AtomicBool::new(false));
    let latch = SpaceSelectLatch::detached();
    let clock = std::rc::Rc::new(Cell::new(0u64));
    let calls = std::rc::Rc::new(Cell::new(0usize));
    let mut queue: std::collections::VecDeque<_> = samples.into();
    let mut last = queue.back().cloned().expect("at least one scripted sample");
    let sample_cancel = Arc::clone(&cancel);
    let sample_calls = std::rc::Rc::clone(&calls);
    let sample = move || {
        let call = sample_calls.get() + 1;
        sample_calls.set(call);
        if cancel_on_sample == Some(call) {
            sample_cancel.store(true, Ordering::SeqCst);
        }
        match queue.pop_front() {
            Some(sample) => {
                last = sample.clone();
                sample
            }
            None => last.clone(),
        }
    };
    let mut guarded_queue: std::collections::VecDeque<_> = guarded_results.into();
    let guarded = move || guarded_queue.pop_front().unwrap_or(Ok(()));
    let clock_read = std::rc::Rc::clone(&clock);
    let clock_ms = move || clock_read.get();
    let park_clock = std::rc::Rc::clone(&clock);
    let park = move |slice: Duration| {
        park_clock.set(park_clock.get() + u64::try_from(slice.as_millis()).unwrap_or(0));
        crate::dock_swipe_select::CompositePark::Continue
    };
    let result = crate::dock_swipe_select::await_composite_boundary(
        &loop_candidate(),
        Some(27),
        &cancel,
        &latch,
        wait_ms,
        Duration::from_millis(1),
        sample,
        guarded,
        clock_ms,
        park,
    );
    (result, calls.get(), clock.get())
}

fn ax_present_sample() -> crate::dock_swipe_select::CompositeSample {
    use crate::composite_readback::{AxNamespace, CgPresentation};
    loop_sample(
        AxNamespace::Present {
            identity: composite_wm_identity(),
        },
        CgPresentation::Absent {
            identity: composite_wm_identity(),
        },
        loop_topo(&[10, 11, 99], 10),
        5,
    )
}

#[test]
fn composite_boundary_accepts_after_transient_ax_present() {
    let (result, calls, elapsed_ms) = run_boundary_loop(
        vec![
            ax_present_sample(),
            loop_absent(loop_topo(&[10, 11, 99], 10), 5),
        ],
        2_000,
        None,
        vec![],
    );
    assert!(
        matches!(result, Ok(Ok(()))),
        "candidate plus guarded checks plus final sample accept together"
    );
    assert_eq!(
        calls, 3,
        "transient candidate, accepting candidate, final sample"
    );
    assert_eq!(elapsed_ms, 1, "one deterministic park slice elapsed");
}

#[test]
fn composite_boundary_ax_present_until_deadline_throws() {
    let (result, calls, _) = run_boundary_loop(vec![ax_present_sample()], 10, None, vec![]);
    let err = result.expect_err("persistent AX presence holds to the deadline");
    assert_eq!(err.setter, FrameSetter::Threw);
    assert!(err.reason.contains("ax-present"), "{err}");
    assert!(err.reason.contains("no gesture dispatched"), "{err}");
    assert!(calls > 1, "kept sampling through the deadline: {calls}");
}

#[test]
fn composite_boundary_cg_present_until_deadline_throws() {
    use crate::composite_readback::{AxNamespace, CgPresentation};
    let sample = loop_sample(
        AxNamespace::Absent {
            identity: composite_wm_identity(),
        },
        CgPresentation::Present {
            identity: composite_wm_identity(),
            windows: 2,
        },
        loop_topo(&[10, 11, 99], 10),
        5,
    );
    let (result, calls, _) = run_boundary_loop(vec![sample], 10, None, vec![]);
    let err = result.expect_err("persistent CG presentation holds");
    assert!(err.reason.contains("cg-present"), "{err}");
    assert!(calls > 1, "kept sampling through the deadline: {calls}");
}

#[test]
fn composite_boundary_identity_mismatch_until_deadline_throws() {
    use crate::composite_readback::{AxNamespace, CgPresentation, ProcessIdentity};
    let other = ProcessIdentity {
        pid: 7777,
        start_sec: 1_700_000_000,
        start_usec: 123_456,
    };
    let sample = loop_sample(
        AxNamespace::Absent { identity: other },
        CgPresentation::Absent {
            identity: composite_wm_identity(),
        },
        loop_topo(&[10, 11, 99], 10),
        5,
    );
    let (result, calls, _) = run_boundary_loop(vec![sample], 10, None, vec![]);
    let err = result.expect_err("a foreign identity holds");
    assert!(err.reason.contains("pid-mismatch"), "{err}");
    assert!(calls > 1, "kept sampling through the deadline: {calls}");
}

#[test]
fn composite_boundary_stale_proof_until_deadline_throws() {
    let (result, calls, _) = run_boundary_loop(
        vec![loop_absent(loop_topo(&[10, 11, 99], 10), 26)],
        10,
        None,
        vec![],
    );
    let err = result.expect_err("an over-age proof never authorizes");
    assert!(err.reason.contains("stale-proof"), "{err}");
    assert!(calls > 1, "kept sampling through the deadline: {calls}");
}

#[test]
fn composite_boundary_cancel_after_final_sample_throws() {
    // Cancellation lands during the final sample, after the guarded
    // checks passed: the post-sample re-check refuses acceptance and
    // the typed Threw survives - no warp, no replay.
    let (result, calls, _) = run_boundary_loop(
        vec![loop_absent(loop_topo(&[10, 11, 99], 10), 5)],
        100_000,
        Some(2),
        vec![],
    );
    let err = result.expect_err("cancel observed after the final sample holds");
    assert_eq!(err.setter, FrameSetter::Threw);
    assert!(err.reason.contains("cancelled"), "{err}");
    assert_eq!(calls, 2, "candidate sample plus final sample, then held");
}

#[test]
fn composite_boundary_guarded_failure_is_immediate_refusal() {
    // Guarded final checks re-run inside the loop just before the final
    // sample: their failure is an ordinary zero-post refusal returned
    // at once, never a deadline Threw and never a pre-wait read.
    let (result, calls, _) = run_boundary_loop(
        vec![loop_absent(loop_topo(&[10, 11, 99], 10), 5)],
        100_000,
        None,
        vec![Err("guard changed".to_owned())],
    );
    assert!(
        matches!(&result, Ok(Err(reason)) if reason == "guard changed"),
        "guarded refusal surfaces verbatim: {result:?}"
    );
    assert_eq!(calls, 1, "guarded checks failed before any final sample");
}

#[cfg(target_os = "macos")]
#[test]
fn live_exit_wait_returns_retained_exit_without_parking() {
    // The create leg may return after Dock already posted the exit: the
    // latch generation is the sticky truth, so the wait returns before
    // entering the host park (no deadline, no gesture delay).
    let latch = SpaceSelectLatch::detached();
    let from = latch.generation();
    assert!(crate::ffi::handle_dock_exit_notification(
        crate::ffi::MC_EXIT_NOTIFICATION,
        &latch
    ));
    let cancel = AtomicBool::new(false);
    let mut parked = false;
    let result = crate::dock_swipe_select::await_mc_exit(
        &latch,
        from,
        &cancel,
        2_000,
        || 0,
        |_seen, _deadline| {
            parked = true;
            crate::ffi::RunloopPark::TimedOut
        },
    );
    assert!(result.is_ok(), "retained exit releases the gate");
    assert!(!parked, "a retained exit never enters the host park");
}

#[cfg(target_os = "macos")]
#[test]
fn live_exit_wait_cancel_pokes_the_park_before_the_deadline() {
    // The job publishes its cancel bit, then cancels the job latch, which
    // must wake the separate exit wait before its deadline.
    let wake = crate::ffi::RunloopWake::install().expect("headless runloop wake");
    let latch = SpaceSelectLatch::detached();
    let job_latch = SpaceSelectLatch::detached();
    job_latch.attach_cancel_wake(wake.signal_handle());
    let from = latch.generation();
    let cancel = Arc::new(AtomicBool::new(false));
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let driver = {
        let cancel = Arc::clone(&cancel);
        std::thread::spawn(move || {
            entered_rx.recv().expect("park entered");
            cancel.store(true, Ordering::SeqCst);
            job_latch.cancel();
        })
    };
    let started = Instant::now();
    let result = crate::dock_swipe_select::await_mc_exit(
        &latch,
        from,
        &cancel,
        10_000,
        || wake.generation(),
        |seen, deadline| {
            let _ = entered_tx.send(());
            wake.park_until(seen, deadline)
        },
    );
    let elapsed = started.elapsed();
    let _ = driver.join();
    let err = result.expect_err("cancelled exit wait holds");
    assert!(
        err.reason
            .contains("cancelled while awaiting Mission Control exit"),
        "cancellation holds honestly: {err}"
    );
    assert!(
        elapsed < Duration::from_millis(5_000),
        "cancel poked the park instead of waiting out the deadline: {elapsed:?}"
    );
}

#[test]
fn live_exit_wait_consumes_latched_exit_after_native_source() {
    // The AX callback sets the sticky generation and the native source
    // returns the park: it does not publish a separate self-pipe poke.
    let latch = SpaceSelectLatch::detached();
    let from = latch.generation();
    let cancel = AtomicBool::new(false);
    let mut parks = 0;
    let result = crate::dock_swipe_select::await_mc_exit(
        &latch,
        from,
        &cancel,
        10_000,
        || 0,
        |_, _| {
            parks += 1;
            assert!(crate::ffi::handle_dock_exit_notification(
                crate::ffi::MC_EXIT_NOTIFICATION,
                &latch
            ));
            crate::ffi::RunloopPark::SourceHandled
        },
    );
    assert!(result.is_ok(), "exit delivery releases the gate");
    assert_ne!(latch.generation(), from, "exit retained");
    assert_eq!(parks, 1, "the latch, not a wake generation, proves exit");
}

#[cfg(target_os = "macos")]
#[test]
fn live_exit_wait_uses_the_genuine_deadline() {
    // Quiet wait: the park receives the absolute bound (no periodic slice)
    // and returns only when that deadline actually elapses, preserving the
    // wedged-Dock hold.
    let wake = crate::ffi::RunloopWake::install().expect("headless runloop wake");
    let latch = SpaceSelectLatch::detached();
    let from = latch.generation();
    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    let result = crate::dock_swipe_select::await_mc_exit(
        &latch,
        from,
        &cancel,
        30,
        || wake.generation(),
        |seen, deadline| wake.park_until(seen, deadline),
    );
    let elapsed = started.elapsed();
    let err = result.expect_err("quiet wait holds at the wedged-Dock bound");
    assert!(
        err.reason
            .contains("unobserved within 30ms (wedged-Dock guard)"),
        "the genuine bound is named: {err}"
    );
    assert!(
        elapsed >= Duration::from_millis(30),
        "the wait spans the real deadline, not a shorter slice: {elapsed:?}"
    );
}

#[test]
fn mc_exit_notification_matches_exact_dock_name_only() {
    // Host-boundary name contract: exactly `AXExposeExit` signals — the
    // yabai show/entry siblings and every other AX name never do.
    assert!(crate::ffi::is_mc_exit_notification("AXExposeExit"));
    for wrong in [
        "AXExposeShowAllWindows",
        "AXExposeShowFrontWindows",
        "AXExposeShowDesktop",
        "AXWindowCreated",
        "AXFocusedWindowChanged",
        "AXMoved",
        "AXUIElementDestroyed",
        "",
        "axexposeexit",
        "AXExposeExit ",
        " AXExposeExit",
        "AXExposeExitX",
    ] {
        assert!(
            !crate::ffi::is_mc_exit_notification(wrong),
            "wrong AX name must not signal: {wrong:?}"
        );
    }
}

#[test]
fn dock_exit_delegate_signals_exact_exit_and_retains_early_delivery() {
    // Injected event stream at the safe host delegate (no live AX): wrong
    // notifications ignored, the exact exit advances the latch, and an
    // exit delivered before the waiter starts is retained (the
    // before-close-returns case needs no re-wait).
    let latch = SpaceSelectLatch::detached();
    let from = latch.generation();
    for wrong in ["AXExposeShowAllWindows", "AXWindowCreated", "AXMoved"] {
        assert!(
            !crate::ffi::handle_dock_exit_notification(wrong, &latch),
            "wrong notification must not signal"
        );
    }
    assert_eq!(
        latch.generation(),
        from,
        "wrong notifications leave the generation untouched"
    );
    assert!(
        crate::ffi::handle_dock_exit_notification("AXExposeExit", &latch),
        "exact exit signals"
    );
    assert_ne!(latch.generation(), from);
    // Early delivery retained: a wait starting after the signal returns
    // at once instead of timing out.
    match latch.wait(from, Duration::from_millis(20)) {
        LatchWait::Advanced(next) => assert_eq!(next, latch.generation()),
        other => panic!("early exit must be retained, got {other:?}"),
    }
    // No delivery: a bounded wait times out (genuine bound, never a hang).
    let quiet = SpaceSelectLatch::detached();
    match quiet.wait(quiet.generation(), Duration::from_millis(20)) {
        LatchWait::TimedOut => {}
        other => panic!("quiet latch must time out, got {other:?}"),
    }
    // Cancellation pulses promptly without faking a delivery.
    let cancelled = SpaceSelectLatch::detached();
    let before = cancelled.generation();
    cancelled.cancel();
    match cancelled.wait(before, Duration::from_millis(20)) {
        LatchWait::Cancelled => {}
        other => panic!("cancelled latch must report cancel, got {other:?}"),
    }
    assert_eq!(cancelled.generation(), before);
}

/// Fully scripted backend proving the shared `execute` contract this fix
/// relies on: a select-phase refusal AFTER a verified append still leaves
/// the exact append proof adoptable (the exit-gate failure shape), so no
/// created Space is ever silently lost.
struct ProofBackend {
    snapshots: VecDeque<SelectionSnapshot>,
    empty_result: bool,
    select_result: Result<(), String>,
    selected: Vec<(SelectionSnapshot, u64)>,
}

impl SelectionBackend for ProofBackend {
    fn snapshot(&mut self) -> Result<SelectionSnapshot, String> {
        Ok(self.snapshots.pop_front().expect("scripted snapshot"))
    }

    fn display_count(&mut self) -> Result<usize, String> {
        Ok(1)
    }

    fn revision(&mut self) -> Option<u64> {
        None
    }

    fn check_output(&mut self, output: &str) -> Result<(), String> {
        if output == "macos-display-1" {
            Ok(())
        } else {
            Err(format!(
                "product select refuses: reply target output {output} is not the live display macos-display-1; no actuation"
            ))
        }
    }

    fn empty(&mut self, _sid: u64) -> Result<bool, String> {
        Ok(self.empty_result)
    }

    fn create(
        &mut self,
        _before: &SelectionSnapshot,
    ) -> Result<(), crate::workspace_select::DispatchError> {
        Ok(())
    }

    fn select(
        &mut self,
        before: &SelectionSnapshot,
        sid: u64,
    ) -> Result<(), crate::workspace_select::DispatchError> {
        self.selected.push((before.clone(), sid));
        // Post-actuation ambiguity (the exit gate never proved MC exit
        // after a verified append): holds, never a proven refusal.
        self.select_result.clone().map_err(DispatchError::threw)
    }
}

#[test]
fn execute_preserves_append_proof_when_post_create_select_refuses() {
    use crate::runtime_types::{ClaimedSelect, InputSemanticAction};
    use crate::workspace_select::{SelectionState, TrailingAppendProof};

    let mut state = SelectionState::default();
    let mut backend = ProofBackend {
        snapshots: vec![
            before_row(&[71, 72], 72),
            before_row(&[71, 72, 73], 72),
            before_row(&[71, 72, 73], 72),
            before_row(&[71, 72, 73], 72),
        ]
        .into(),
        empty_result: false,
        select_result: Err(EXIT_TIMEOUT.to_owned()),
        selected: Vec::new(),
    };
    // Reply plan authorizes the trailing creation (unbound target plus
    // explicit desire); the post-create select then refuses via the
    // scripted exit-gate failure. The verified append proof must still be
    // adoptable.
    let mut claim = ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 0 });
    claim.operation_id = Some("op-9".to_owned());
    claim.select_target_output = Some("macos-display-1".to_owned());
    claim.select_target_workspace = Some("ws-new".to_owned());
    claim.select_native_binding = None;
    claim.select_creation_operation = Some("op-native-1".to_owned());
    claim.select_creation_logical = Some("ws-new".to_owned());
    claim.select_creation_output = Some("macos-display-1".to_owned());
    claim.select_baseline = Some(crate::runtime_types::SelectPhysical::Desktop(72));
    let failure = crate::workspace_select::drain_claimed_select_with(
        &mut state,
        &mut backend,
        claim,
        &crate::workspace_select::SelectGates {
            session_unlocked: true,
            secure_active: false,
            lock_screen: false,
        },
        true,
    )
    .expect_err("exit-gate refusal fails the select");
    assert!(
        failure.reason.contains("created SID Some(73)"),
        "refusal carries the created SID for adoption: {}",
        failure.reason
    );
    assert_eq!(
        failure.setter,
        tiler_core::world_report::FrameSetter::Threw,
        "ambiguous post-actuation output holds, never a proven refusal"
    );
    assert_eq!(
        failure.pre,
        Some(crate::runtime_types::SelectPhysical::Desktop(72))
    );
    assert_eq!(
        failure.baseline,
        Some(crate::runtime_types::SelectPhysical::Desktop(72))
    );
    // The creation leg itself verified: its report rides the failure.
    let creation = failure.creation.expect("append proof rides the failure");
    assert_eq!(creation.operation_id, "op-native-1");
    assert_eq!(
        creation.setter,
        tiler_core::world_report::FrameSetter::Accepted
    );
    assert_eq!(creation.order_after, vec![71, 72, 73]);
    assert_eq!(creation.created, Some(73));
    assert_eq!(
        backend.selected,
        vec![(before_row(&[71, 72, 73], 72), 73)],
        "the refused select still targeted the exact append"
    );
    assert_eq!(
        state.take_trailing_proof(),
        Some(TrailingAppendProof {
            display_id: FIX_DISPLAY.to_owned(),
            before: vec![71, 72],
            after: vec![71, 72, 73],
            created: 73,
        }),
        "append proof survives the select-phase refusal for lifecycle adoption"
    );
}

/// Reply-plan claim for the async drain tests below: the engine would bind
/// these from the accepted reply; tests inject them directly.
fn drain_plan(
    action: crate::runtime_types::InputSemanticAction,
    op: &str,
    binding: &str,
    baseline: u64,
) -> ClaimedSelect {
    let mut claim = ClaimedSelect::tap(action);
    claim.operation_id = Some(op.to_owned());
    claim.select_target_output = Some("macos-display-7".to_owned());
    claim.select_target_workspace = Some("ws-async".to_owned());
    claim.select_native_binding = Some(binding.to_owned());
    claim.select_baseline = Some(crate::runtime_types::SelectPhysical::Desktop(baseline));
    claim
}

/// Async drain backend over scripted seams: pinned to CG display 7
/// (`macos-display-7`), so the output fence passes for the async plans.
fn async_backend(
    topo: FakeTopo,
    poster: FakePoster,
    deadline_ms: u64,
) -> (OwnerSelectBackend<FakeTopo, FakePoster>, Arc<AtomicBool>) {
    let wake = SpaceSelectWake::new();
    let latch = Arc::new(wake.subscribe());
    let cancel = Arc::new(AtomicBool::new(false));
    let legs = crate::dock_swipe_select::PinnedLegs {
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: FIX_UUID.to_owned(),
        published_displays: vec![],
        published_separate: None,
        settle_deadline: Duration::from_millis(deadline_ms),
    };
    let backend = OwnerSelectBackend::pinned_with(crate::dock_swipe_select::OwnerBackendArgs {
        legs,
        latch,
        cancel: Arc::clone(&cancel),
        budget_secs: 30,
        os_major: Some(26),
        gate_reads: Box::new(FakeGates {
            gates: vec![open_gates(), open_gates()].into(),
        }),
        creator: Box::new(FakeCreate {
            results: VecDeque::new(),
            log: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
            calls: Vec::new(),
        }),
        exit_gate: Box::new(FakeExitGate::new(std::rc::Rc::new(
            std::cell::RefCell::new(Vec::new()),
        ))),
        topo,
        poster,
        op: Some("op-async".to_owned()),
        t_base: Instant::now(),
        fixture_gate: None,
    });
    (backend, cancel)
}

fn async_row(order: &[u64], current: u64) -> FullRow {
    FakeTopo::row(FIX_DISPLAY, order, current)
}

#[test]
fn drain_delayed_arrival_settles_accepted_without_replay() {
    // Slow WindowServer: the target appears only on a later settlement
    // read, after the bounded wait times out once. The production drain
    // still settles Accepted with genuine reads and posts exactly once -
    // never an invented Threw, never a replay.
    let order = vec![1001, 1002, 1003];
    let topo = FakeTopo {
        counts: vec![Ok(1), Ok(1), Ok(1)].into(),
        rows: vec![
            Ok(async_row(&order, 1001)),
            Ok(async_row(&order, 1001)),
            Ok(async_row(&order, 1001)),
            Ok(async_row(&order, 1001)),
            Ok(async_row(&order, 1003)),
            Ok(async_row(&order, 1003)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 2,
            ended_posted: 2,
            pending_sign: None,
            error: None,
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let (mut backend, _cancel) = async_backend(topo, poster, 150);
    let mut state = SelectionState::default();
    let success = drain_claimed_select_with(
        &mut state,
        &mut backend,
        drain_plan(
            crate::runtime_types::InputSemanticAction::WorkspaceSelect { index: 3 },
            "op-async-1",
            "space-1003",
            1001,
        ),
        &open_gates(),
        true,
    )
    .expect("delayed arrival settles");
    assert_eq!(success.setter, FrameSetter::Accepted);
    assert_eq!(
        (success.pre, success.post),
        (
            Some(crate::runtime_types::SelectPhysical::Desktop(1001)),
            Some(crate::runtime_types::SelectPhysical::Desktop(1003))
        )
    );
    assert_eq!(success.effect.target, 1003);
    assert!(success.effect.changed);
    assert_eq!(backend.test_poster().posted, vec![(1.0, 2)]);
    assert!(backend.test_poster().released.is_empty());
    assert!(state.take_trailing_proof().is_none());
}

#[test]
fn drain_intermediate_notification_confirms_without_replay() {
    // A non-target intermediate current is normal on nonadjacent swipes:
    // the notification wakes the settlement loop and the later target
    // read confirms. One post, no replay.
    let order = vec![1001, 1002, 1003];
    let wake = SpaceSelectWake::new();
    let latch = wake.subscribe();
    let topo = FakeTopo {
        counts: vec![Ok(1), Ok(1), Ok(1)].into(),
        rows: vec![
            Ok(async_row(&order, 1001)),
            Ok(async_row(&order, 1001)),
            Ok(async_row(&order, 1001)),
            Ok(async_row(&order, 1002)),
            Ok(async_row(&order, 1003)),
            Ok(async_row(&order, 1003)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![(4, latch.clone())],
        reads: 0,
    };
    let poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 2,
            ended_posted: 2,
            pending_sign: None,
            error: None,
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    // Rebuild with the notifying latch wired into the backend seam: the
    // topo notifies a clone of the SAME latch the backend waits on
    // (clones share the latch state; a second subscription would never
    // observe the notification).
    let cancel = Arc::new(AtomicBool::new(false));
    let legs = crate::dock_swipe_select::PinnedLegs {
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: FIX_UUID.to_owned(),
        published_displays: vec![],
        published_separate: None,
        settle_deadline: Duration::from_millis(500),
    };
    let mut backend = OwnerSelectBackend::pinned_with(crate::dock_swipe_select::OwnerBackendArgs {
        legs,
        latch: Arc::new(latch.clone()),
        cancel,
        budget_secs: 30,
        os_major: Some(26),
        gate_reads: Box::new(FakeGates {
            gates: vec![open_gates()].into(),
        }),
        creator: Box::new(FakeCreate {
            results: VecDeque::new(),
            log: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
            calls: Vec::new(),
        }),
        exit_gate: Box::new(FakeExitGate::new(std::rc::Rc::new(
            std::cell::RefCell::new(Vec::new()),
        ))),
        topo,
        poster,
        op: Some("op-async".to_owned()),
        t_base: Instant::now(),
        fixture_gate: None,
    });
    backend.test_force_os_major(26);
    let mut state = SelectionState::default();
    let success = drain_claimed_select_with(
        &mut state,
        &mut backend,
        drain_plan(
            crate::runtime_types::InputSemanticAction::WorkspaceSelect { index: 3 },
            "op-async-2",
            "space-1003",
            1001,
        ),
        &open_gates(),
        true,
    )
    .expect("intermediate notification still confirms");
    assert_eq!(success.setter, FrameSetter::Accepted);
    assert_eq!(
        (success.pre, success.post),
        (
            Some(crate::runtime_types::SelectPhysical::Desktop(1001)),
            Some(crate::runtime_types::SelectPhysical::Desktop(1003))
        )
    );
    assert_eq!(backend.test_poster().posted, vec![(1.0, 2)]);
}

#[test]
fn drain_partial_post_holds_unknown_without_replay() {
    // Began-without-ended partial posting is ambiguous mid-actuation
    // output: hold as Threw with the genuine pre-write read and an
    // unreadable post - never a proven refusal, never a replay.
    let order = vec![1001, 1002, 1003];
    let topo = FakeTopo {
        counts: vec![Ok(1), Ok(1), Ok(1)].into(),
        rows: vec![
            Ok(async_row(&order, 1001)),
            Ok(async_row(&order, 1001)),
            Ok(async_row(&order, 1001)),
            Err("post snapshot unreadable".to_owned()),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 2,
            ended_posted: 1,
            pending_sign: Some(1.0),
            error: Some("ended event creation returned null".to_owned()),
        }]
        .into(),
        releases: vec![Ok(())].into(),
        posted: vec![],
        released: vec![],
    };
    let (mut backend, _cancel) = async_backend(topo, poster, 100);
    let mut state = SelectionState::default();
    let failure = drain_claimed_select_with(
        &mut state,
        &mut backend,
        drain_plan(
            crate::runtime_types::InputSemanticAction::WorkspaceSelect { index: 3 },
            "op-async-3",
            "space-1003",
            1001,
        ),
        &open_gates(),
        true,
    )
    .expect_err("partial posting holds");
    assert_eq!(failure.setter, FrameSetter::Threw);
    assert_eq!(
        failure.pre,
        Some(crate::runtime_types::SelectPhysical::Desktop(1001))
    );
    assert_eq!(failure.post, None, "unreadable post stays unknown");
    assert_eq!(
        failure.baseline,
        Some(crate::runtime_types::SelectPhysical::Desktop(1001))
    );
    assert_eq!(
        backend.test_poster().posted.len(),
        1,
        "posted once, never replayed"
    );
    assert!(state.take_trailing_proof().is_none());
}

#[test]
fn drain_newer_switch_supersedes_without_replay() {
    // Newer input supersedes: the second drain reads the first drain's
    // arrival as its fresh pre-image and actuates exactly once more. Each
    // dispatch posts exactly one gesture pair; nothing replays.
    let topo = FakeTopo {
        counts: vec![Ok(1), Ok(1), Ok(1), Ok(1), Ok(1), Ok(1)].into(),
        rows: vec![
            Ok(async_row(&[1001, 1002], 1001)),
            Ok(async_row(&[1001, 1002], 1001)),
            Ok(async_row(&[1001, 1002], 1001)),
            Ok(async_row(&[1001, 1002], 1002)),
            Ok(async_row(&[1001, 1002], 1002)),
            Ok(async_row(&[1001, 1002], 1002)),
            Ok(async_row(&[1001, 1002], 1002)),
            Ok(async_row(&[1001, 1002], 1002)),
            Ok(async_row(&[1001, 1002], 1001)),
            Ok(async_row(&[1001, 1002], 1001)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let poster = FakePoster {
        reports: vec![
            PairsPosted {
                began_posted: 1,
                ended_posted: 1,
                pending_sign: None,
                error: None,
            },
            PairsPosted {
                began_posted: 1,
                ended_posted: 1,
                pending_sign: None,
                error: None,
            },
        ]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let (mut backend, _cancel) = async_backend(topo, poster, 100);
    let mut state = SelectionState::default();
    let first = drain_claimed_select_with(
        &mut state,
        &mut backend,
        drain_plan(
            crate::runtime_types::InputSemanticAction::WorkspaceSelect { index: 2 },
            "op-async-4",
            "space-1002",
            1001,
        ),
        &open_gates(),
        true,
    )
    .expect("first switch actuates");
    assert_eq!(
        (first.pre, first.post),
        (
            Some(crate::runtime_types::SelectPhysical::Desktop(1001)),
            Some(crate::runtime_types::SelectPhysical::Desktop(1002))
        )
    );
    let second = drain_claimed_select_with(
        &mut state,
        &mut backend,
        drain_plan(
            crate::runtime_types::InputSemanticAction::WorkspaceSelect { index: 1 },
            "op-async-5",
            "space-1001",
            1002,
        ),
        &open_gates(),
        true,
    )
    .expect("newer switch supersedes");
    // The newer drain observed the older arrival as its pre-image: exact
    // supersession, no stale actuation, no replay.
    assert_eq!(
        (second.pre, second.post),
        (
            Some(crate::runtime_types::SelectPhysical::Desktop(1002)),
            Some(crate::runtime_types::SelectPhysical::Desktop(1001))
        )
    );
    assert_eq!(
        backend.test_poster().posted,
        vec![(1.0, 1), (-1.0, 1)],
        "each switch posts exactly once, in order"
    );
}

/// Development-only fixture-owned Space gate over the owner backend: a
/// denied SID (or a create while gated) produces ZERO delegate actuator
/// calls (no topology read, no create append, no exit-arm, no gesture
/// post, no release) and a truthful pre-dispatch `Refused`; an owned SID
/// delegates exactly once.
fn gated_backend(
    topo: FakeTopo,
    poster: FakePoster,
    gate: Option<crate::fixture_gate::FixtureSpaceGate>,
) -> (OwnerSelectBackend<FakeTopo, FakePoster>, EventLog) {
    let wake = SpaceSelectWake::new();
    let latch = Arc::new(wake.subscribe());
    let cancel = Arc::new(AtomicBool::new(false));
    let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let legs = crate::dock_swipe_select::PinnedLegs {
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: FIX_UUID.to_owned(),
        published_displays: vec![],
        published_separate: None,
        settle_deadline: Duration::from_millis(3000),
    };
    let mut backend = OwnerSelectBackend::pinned_with(crate::dock_swipe_select::OwnerBackendArgs {
        legs,
        latch,
        cancel,
        budget_secs: 30,
        os_major: Some(26),
        gate_reads: Box::new(FakeGates {
            gates: vec![open_gates()].into(),
        }),
        creator: Box::new(FakeCreate {
            results: VecDeque::new(),
            log: std::rc::Rc::clone(&log),
            calls: Vec::new(),
        }),
        exit_gate: Box::new(FakeExitGate::new(std::rc::Rc::clone(&log))),
        topo,
        poster,
        op: Some("op-gate".to_owned()),
        t_base: Instant::now(),
        fixture_gate: gate,
    });
    backend.test_force_os_major(26);
    // The shared order log records every "append"/"arm"/"await"/"disarm":
    // empty scripted result queues panic on any delegate call, so an empty
    // log plus no panic proves zero actuator calls.
    (backend, log)
}

#[test]
fn fixture_gate_denied_select_produces_zero_actuator_calls_and_truthful_refused() {
    // Empty scripted queues: ANY topology read, create, exit-arm, or post
    // panics. The gate must refuse before all of them.
    let topo = FakeTopo {
        counts: vec![].into(),
        rows: vec![].into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let poster = FakePoster {
        reports: vec![].into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let gate =
        crate::fixture_gate::FixtureSpaceGate::new(&[48202], Some(48201)).expect("gate builds");
    let (mut backend, log) = gated_backend(topo, poster, Some(gate));
    let before = before_row(&[48201, 48202], 48201);
    let failure = backend
        .select(&before, 48201)
        .expect_err("baseline SID refuses while gated");
    assert_eq!(failure.setter, FrameSetter::Refused);
    assert!(
        failure.reason.contains("fixture gate"),
        "truthful gate reason: {reason}",
        reason = failure.reason
    );
    assert!(
        backend.test_poster().posted.is_empty(),
        "zero gesture posts on the denied path"
    );
    assert!(
        backend.test_poster().released.is_empty(),
        "zero releases on the denied path"
    );
    assert!(
        log.borrow().is_empty(),
        "zero create/exit effects on the denied path: {:?}",
        log.borrow()
    );
    // Creates refuse while gated with the same zero-effect shape.
    let failure = backend
        .create(&before)
        .expect_err("create refuses while gated");
    assert_eq!(failure.setter, FrameSetter::Refused);
    assert!(
        failure.reason.contains("fixture gate"),
        "{reason}",
        reason = failure.reason
    );
    assert!(
        log.borrow().is_empty(),
        "zero create/exit effects on the gated create path: {:?}",
        log.borrow()
    );
}

#[test]
fn fixture_gate_owned_select_delegates_exactly_once() {
    // Scripted success path (mirrors `owner_backend_select_wires...`):
    // the owned SID settles with exactly one gesture post.
    let order = vec![48201, 48202, 48203];
    let topo = FakeTopo {
        counts: vec![Ok(1), Ok(1)].into(),
        rows: vec![
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 48201)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 48201)),
            Ok(FakeTopo::row(FIX_DISPLAY, &order, 48203)),
        ]
        .into(),
        revisions: vec![].into(),
        notify_on_read: vec![],
        reads: 0,
    };
    let poster = FakePoster {
        reports: vec![PairsPosted {
            began_posted: 2,
            ended_posted: 2,
            pending_sign: None,
            error: None,
        }]
        .into(),
        releases: vec![].into(),
        posted: vec![],
        released: vec![],
    };
    let gate =
        crate::fixture_gate::FixtureSpaceGate::new(&[48203], Some(48201)).expect("gate builds");
    let (mut backend, _) = gated_backend(topo, poster, Some(gate));
    let before = before_row(&order, 48201);
    backend.select(&before, 48203).expect("owned SID delegates");
    assert_eq!(
        backend.test_poster().posted,
        vec![(1.0, 2)],
        "legitimate owned SID delegates exactly once"
    );
}

#[test]
fn owner_backend_capability_and_creation_are_multi_display_explicit() {
    // The shared drain permits several displays only when the owner backend
    // advertises the exact pinned route; the same backend refuses native
    // spare creation on multi (single-display MX6 stays on the old path).
    let wake = SpaceSelectWake::new();
    let latch = Arc::new(wake.subscribe());
    let mut backend = OwnerSelectBackend::<FakeTopo, FakePoster>::pinned_with(
        crate::dock_swipe_select::OwnerBackendArgs {
            legs: crate::dock_swipe_select::PinnedLegs {
                display_index: 1,
                pinned_cgid: 9,
                pinned_uuid: "display-b".to_owned(),
                published_displays: vec![
                    crate::topology::DisplayGeometry {
                        cg_id: 7,
                        uuid: Some("display-a".to_owned()),
                        cg_bounds: None,
                        visible: None,
                        scale: 2.0,
                    },
                    crate::topology::DisplayGeometry {
                        cg_id: 9,
                        uuid: Some("display-b".to_owned()),
                        cg_bounds: None,
                        visible: None,
                        scale: 2.0,
                    },
                ],
                published_separate: Some(true),
                settle_deadline: Duration::from_millis(250),
            },
            latch,
            cancel: Arc::new(AtomicBool::new(false)),
            budget_secs: 30,
            os_major: Some(26),
            gate_reads: Box::new(FakeGates {
                gates: VecDeque::new(),
            }),
            creator: Box::new(FakeCreate {
                results: VecDeque::new(),
                log: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
                calls: Vec::new(),
            }),
            exit_gate: Box::new(FakeExitGate::new(std::rc::Rc::new(
                std::cell::RefCell::new(Vec::new()),
            ))),
            topo: FakeTopo {
                counts: VecDeque::new(),
                rows: VecDeque::new(),
                revisions: VecDeque::new(),
                notify_on_read: Vec::new(),
                reads: 0,
            },
            poster: FakePoster {
                reports: VecDeque::new(),
                releases: VecDeque::new(),
                posted: Vec::new(),
                released: Vec::new(),
            },
            op: Some("op-multi".to_owned()),
            t_base: Instant::now(),
            fixture_gate: None,
        },
    );
    assert!(
        backend.multi_display_output_select(),
        "two published displays advertise the exact output-pinned route"
    );
    assert!(
        backend.check_output("macos-display-9").is_ok(),
        "the pinned published display passes its own exact output fence"
    );
    assert!(
        backend.check_output("macos-display-7").is_err(),
        "the owner never accepts the other display's output"
    );
    let before = SelectionSnapshot {
        detached: None,
        display: "display-b".to_owned(),
        spaces: vec![31, 32],
        current: 31,
    };
    let err = backend
        .create(&before)
        .expect_err("native spare creation is single-display only");
    assert_eq!(err.setter, FrameSetter::Refused);
    assert!(
        err.reason.contains("native spare creation"),
        "{}",
        err.reason
    );
}

#[test]
fn owner_backend_empty_fails_closed_without_native_probe() {
    // Only main-thread cleanup can prove emptiness. The owner reports
    // the query as unknown rather than reading AppKit bundle identities.
    let mut backend = pinned_gate_backend(1, Some(true), 7);
    match backend.empty(4242) {
        Err(reason) => assert!(
            reason.contains("select owner"),
            "fail-closed emptiness must name the owner boundary: {reason}"
        ),
        Ok(empty) => panic!("owner emptiness must fail closed, got Ok({empty})"),
    }
}

/// Scripted pinned backend for route-advertisement and gate tests: no
/// topology reads are scripted, so an accidental read panics rather than
/// succeeding.
fn pinned_gate_backend(
    displays: usize,
    separate: Option<bool>,
    pinned_cgid: u32,
) -> OwnerSelectBackend<FakeTopo, FakePoster> {
    let wake = SpaceSelectWake::new();
    let published_displays = (0..displays)
        .map(|index| crate::topology::DisplayGeometry {
            cg_id: if index == 0 {
                pinned_cgid
            } else {
                100 + index as u32
            },
            uuid: Some(format!("display-{index}")),
            cg_bounds: None,
            visible: None,
            scale: 2.0,
        })
        .collect();
    OwnerSelectBackend::pinned_with(crate::dock_swipe_select::OwnerBackendArgs {
        legs: crate::dock_swipe_select::PinnedLegs {
            display_index: 0,
            pinned_cgid,
            pinned_uuid: "display-0".to_owned(),
            published_displays,
            published_separate: separate,
            settle_deadline: Duration::from_millis(250),
        },
        latch: Arc::new(wake.subscribe()),
        cancel: Arc::new(AtomicBool::new(false)),
        budget_secs: 30,
        os_major: Some(26),
        gate_reads: Box::new(FakeGates {
            // One open read is scripted for a regression test that exercises
            // the old classic branch; other callers never read it.
            gates: vec![open_gates()].into(),
        }),
        creator: Box::new(FakeCreate {
            results: VecDeque::new(),
            log: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
            calls: Vec::new(),
        }),
        exit_gate: Box::new(FakeExitGate::new(std::rc::Rc::new(
            std::cell::RefCell::new(Vec::new()),
        ))),
        topo: FakeTopo {
            // One display count is scripted for a regression test that
            // exercises the old classic branch; other callers never read it.
            counts: vec![Ok(1)].into(),
            rows: VecDeque::new(),
            revisions: VecDeque::new(),
            notify_on_read: Vec::new(),
            reads: 0,
        },
        poster: FakePoster {
            reports: VecDeque::new(),
            releases: VecDeque::new(),
            posted: Vec::new(),
            released: Vec::new(),
        },
        op: Some("op-pinned".to_owned()),
        t_base: Instant::now(),
        fixture_gate: None,
    })
}

#[test]
fn pinned_keyboard_advertisement_ignores_dock_swipe_limits() {
    // Pinned admission is separate-Spaces-scoped on every count and has no
    // macOS-major or targeted-route dependency: one, two, or three-plus
    // displays all advertise while separate Spaces is proven on.
    for displays in [1usize, 2, 3] {
        let mut backend = pinned_gate_backend(displays, Some(true), 7);
        backend.test_force_pinned_keyboard(true, displays == 1);
        for major in [26u32, 27, 28] {
            backend.test_force_os_major(major);
            assert!(
                backend.multi_display_keyboard_select(),
                "{displays} separate display(s) on macOS {major} advertise the pinned route"
            );
        }
        let mut unified = pinned_gate_backend(displays, Some(false), 7);
        unified.test_force_pinned_keyboard(true, false);
        assert!(
            !unified.multi_display_keyboard_select(),
            "{displays} unified display(s) refuse the pinned route"
        );
        let mut unknown = pinned_gate_backend(displays, None, 7);
        unknown.test_force_pinned_keyboard(true, false);
        assert!(
            !unknown.multi_display_keyboard_select(),
            "{displays} unknown separate mode refuses the pinned route"
        );
    }
    // An unpinned CG display id or a non-keyboard claim never advertises.
    let mut unpinned = pinned_gate_backend(1, Some(true), 0);
    unpinned.test_force_pinned_keyboard(true, false);
    assert!(!unpinned.multi_display_keyboard_select());
    let mut non_keyboard = pinned_gate_backend(2, Some(true), 7);
    non_keyboard.test_force_pinned_keyboard(false, false);
    assert!(!non_keyboard.multi_display_keyboard_select());
}

#[test]
fn dock_swipe_retains_its_evidence_scoped_gates() {
    // The targeted macOS 27 Dock swipe keeps the signed E1 one-or-two
    // display cap; the pinned route above intentionally has none.
    for count in [1usize, 2] {
        assert!(crate::dock_swipe_select::targeted_swipe_display_count_allowed(count));
    }
    for count in [0usize, 3, 4] {
        assert!(!crate::dock_swipe_select::targeted_swipe_display_count_allowed(count));
    }
    // The classic pre-27 payload still refuses macOS 27+ and unknown.
    for major in [Some(15), Some(26)] {
        assert!(crate::space_switch_edges::gesture_payload_allowed(major).is_ok());
    }
    for major in [Some(27), Some(28), None] {
        assert!(crate::space_switch_edges::gesture_payload_allowed(major).is_err());
    }
}

#[test]
fn pinned_desktop_fallback_needs_bound_select_and_no_pre_27_payload() {
    // A bound single-display existing-Desktop select falls back to pinned
    // Mission Control exactly when the classic pre-27 payload cannot run.
    for major in [Some(27), Some(28), None] {
        assert!(
            crate::dock_swipe_select::pinned_desktop_fallback(true, major),
            "{major:?} falls back"
        );
    }
    for major in [Some(15), Some(26)] {
        assert!(
            !crate::dock_swipe_select::pinned_desktop_fallback(true, major),
            "{major:?} keeps the classic swipe"
        );
    }
    // Non-reuse selects (creation or ordinary numbered) never fall back.
    for major in [Some(27), None] {
        assert!(!crate::dock_swipe_select::pinned_desktop_fallback(
            false, major
        ));
    }
}

#[test]
fn pinned_select_requires_separate_spaces_on_one_display() {
    // The ordinary single-display Dock route is untouched; the pinned and
    // detached route requires separate Spaces even for one display.
    let mut backend = pinned_gate_backend(1, Some(false), 7);
    let before = SelectionSnapshot {
        detached: None,
        display: "display-0".to_owned(),
        spaces: vec![11, 12],
        current: 11,
    };
    let error = backend
        .select_detached_view(&before, crate::runtime_types::SelectPhysical::Desktop(12))
        .expect_err("unified Spaces refuses the pinned route");
    assert_eq!(error.setter, FrameSetter::Refused);
    assert!(error.reason.contains("separate-Spaces"), "{}", error.reason);
}

#[test]
fn single_display_indicator_desktop_uses_pinned_mc() {
    // A separate-Spaces indicator click bound to an existing Desktop Space
    // on ONE published display cannot ride the classic Dock payload on macOS
    // 27+. It must take pinned Mission Control instead of the single-display
    // Dock refusal. The deliberate `before.display` mismatch (not the pinned
    // `display-0`) proves the route: pinned Mission Control refuses at its
    // exact pinned UUID check before any FFI or gesture post, while the old
    // classic branch refused on the 27 payload after reading gates and the
    // display count.
    let mut backend = pinned_gate_backend(1, Some(true), 7);
    backend.test_force_os_major(27);
    let claim = drain_plan(
        crate::runtime_types::InputSemanticAction::IndicatorSelectWorkspace {
            output: "macos-display-7".to_owned(),
            workspace: "ws-async".to_owned(),
        },
        "op-indicator-desktop",
        "space-12",
        11,
    );
    backend.bind_claim_routes(&claim);
    let before = SelectionSnapshot {
        detached: None,
        display: "display-9".to_owned(),
        spaces: vec![11, 12],
        current: 11,
    };
    let error = backend
        .select(&before, 12)
        .expect_err("the bound indicator must reach pinned Mission Control");
    assert_eq!(error.setter, FrameSetter::Refused);
    assert!(
        error
            .reason
            .contains("fresh row names display-9 not the pinned display-0"),
        "pinned UUID mismatch proves the pinned route: {}",
        error.reason
    );
    assert!(
        backend.test_poster().posted.is_empty(),
        "no Dock swipe posted on the pinned refusal"
    );
}
// --- Pinned Mission Control safety fences and cancellation ---
//
// The pinned MC route runs only on the owner thread, but its gates and both
// cancellation signals must be re-read owner-fresh before the targeted
// poster, before the MC closed probe, and at the final pre-press fence after
// the asynchronous open. Empty topology queues make any accidental native
// read panic instead of touching the machine.

/// One published pinned display with separate Spaces, on the macOS 27
/// pinned route.
fn pinned_route_legs() -> crate::dock_swipe_select::PinnedLegs {
    crate::dock_swipe_select::PinnedLegs {
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: FIX_UUID.to_owned(),
        published_displays: vec![crate::topology::DisplayGeometry {
            cg_id: 7,
            uuid: Some(FIX_UUID.to_owned()),
            cg_bounds: None,
            visible: None,
            scale: 2.0,
        }],
        published_separate: Some(true),
        settle_deadline: Duration::from_millis(100),
    }
}

fn pinned_route_before() -> SelectionSnapshot {
    SelectionSnapshot {
        detached: None,
        display: FIX_UUID.to_owned(),
        spaces: vec![11, 12],
        current: 11,
    }
}

fn pinned_route_backend_on_latch<P: SwipePoster>(
    gates: Box<dyn GateReads>,
    poster: P,
    cancel: Arc<AtomicBool>,
    latch: Arc<SpaceSelectLatch>,
) -> (OwnerSelectBackend<FakeTopo, P>, Arc<SpaceSelectLatch>) {
    let mut backend = OwnerSelectBackend::pinned_with(crate::dock_swipe_select::OwnerBackendArgs {
        legs: pinned_route_legs(),
        latch: Arc::clone(&latch),
        cancel,
        budget_secs: 30,
        os_major: Some(27),
        gate_reads: gates,
        creator: Box::new(FakeCreate {
            results: VecDeque::new(),
            log: std::rc::Rc::new(std::cell::RefCell::new(Vec::new())),
            calls: Vec::new(),
        }),
        exit_gate: Box::new(FakeExitGate::new(std::rc::Rc::new(
            std::cell::RefCell::new(Vec::new()),
        ))),
        topo: FakeTopo {
            counts: VecDeque::new(),
            rows: VecDeque::new(),
            revisions: VecDeque::new(),
            notify_on_read: Vec::new(),
            reads: 0,
        },
        poster,
        op: Some("op-pinned-safety".to_owned()),
        t_base: Instant::now(),
        fixture_gate: None,
    });
    backend.test_force_os_major(27);
    backend.test_force_pinned_keyboard(true, false);
    (backend, latch)
}

fn pinned_route_backend<P: SwipePoster>(
    gates: Box<dyn GateReads>,
    poster: P,
    cancel: Arc<AtomicBool>,
) -> (OwnerSelectBackend<FakeTopo, P>, Arc<SpaceSelectLatch>) {
    pinned_route_backend_on_latch(
        gates,
        poster,
        cancel,
        Arc::new(SpaceSelectWake::new().subscribe()),
    )
}

#[derive(Clone, Copy)]
enum Signal {
    Flag,
    Latch,
}

impl Signal {
    fn apply(self, cancel: &Arc<AtomicBool>, latch: &Arc<SpaceSelectLatch>) {
        match self {
            Self::Flag => cancel.store(true, Ordering::SeqCst),
            Self::Latch => latch.cancel(),
        }
    }
}

/// Gate reader that flips the job cancel flag while the owner reads gates:
/// cancellation must be observed after the read, before any native read.
struct CancelOnGateRead {
    cancel: Arc<AtomicBool>,
}

impl GateReads for CancelOnGateRead {
    fn read_gates(&mut self) -> SelectGates {
        self.cancel.store(true, Ordering::SeqCst);
        open_gates()
    }
}

#[test]
fn pinned_select_gate_reads_refuse_before_any_mc_read() {
    // Owner-fresh session gates are required directly inside the pinned MC
    // selector, and cancellation is re-checked after the read. Each case
    // refuses after the plain-data identity checks but before the first
    // live snapshot, Mission Control read, open, or press; empty topology
    // queues prove the refusal precedes every native read.
    enum GateCase {
        Closed(SelectGates),
        CancelDuringRead,
    }
    let closed = |session_unlocked: bool, secure_active: bool, lock_screen: bool| {
        GateCase::Closed(SelectGates {
            session_unlocked,
            secure_active,
            lock_screen,
        })
    };
    for case in [
        (closed(false, false, false), "session not unlocked"),
        (closed(true, true, false), "Secure Input active"),
        (closed(true, false, true), "lock screen"),
        (GateCase::CancelDuringRead, "cancelled during gate read"),
    ] {
        let needle = case.1;
        let cancel = Arc::new(AtomicBool::new(false));
        let gates: Box<dyn GateReads> = match case.0 {
            GateCase::Closed(gates) => Box::new(FakeGates {
                gates: vec![gates].into(),
            }),
            GateCase::CancelDuringRead => Box::new(CancelOnGateRead {
                cancel: Arc::clone(&cancel),
            }),
        };
        let (mut backend, _latch) = pinned_route_backend(gates, ScriptedPoster::classic(1), cancel);
        let error = backend
            .select_detached_view(
                &pinned_route_before(),
                crate::runtime_types::SelectPhysical::Desktop(12),
            )
            .expect_err("a closed gate or mid-read cancellation refuses the pinned select");
        assert_eq!(error.setter, FrameSetter::Refused);
        assert!(error.reason.contains(needle), "{}", error.reason);
        assert!(
            backend.test_poster().posted.is_empty(),
            "no classic gesture posts on the gate refusal"
        );
    }
}

#[test]
fn targeted_select_cancels_before_poster_or_fallback_probe() {
    // Both cancellation signals fence the targeted poster and the MC closed
    // probe: a token set before the request never calls the hook, while one
    // set inside the hook's zero-post refusal is observed before the live
    // closed probe, so the fallback never reaches Mission Control.
    #[derive(Clone, Copy)]
    enum Point {
        BeforePoster,
        DuringPoster,
    }
    for (point, signal) in [
        (Point::BeforePoster, Signal::Flag),
        (Point::BeforePoster, Signal::Latch),
        (Point::DuringPoster, Signal::Flag),
        (Point::DuringPoster, Signal::Latch),
    ] {
        let cancel = Arc::new(AtomicBool::new(false));
        let latch = Arc::new(SpaceSelectWake::new().subscribe());
        let gates = match point {
            Point::BeforePoster => {
                signal.apply(&cancel, &latch);
                VecDeque::new()
            }
            Point::DuringPoster => vec![open_gates()].into(),
        };
        let poster = match point {
            Point::BeforePoster => ScriptedPoster::targeted(Ok(())),
            Point::DuringPoster => {
                let post_cancel = Arc::clone(&cancel);
                let post_latch = Arc::clone(&latch);
                ScriptedPoster::targeted_on(
                    Err(DispatchError::refused(
                        "scripted zero-post targeted refusal",
                    )),
                    move || signal.apply(&post_cancel, &post_latch),
                )
            }
        };
        let (mut backend, _latch) = pinned_route_backend_on_latch(
            Box::new(FakeGates { gates }),
            poster,
            Arc::clone(&cancel),
            latch,
        );
        backend.bind_claim_routes(&drain_plan(
            crate::runtime_types::InputSemanticAction::WorkspaceSelect { index: 1 },
            "op-targeted-cancel",
            "space-12",
            11,
        ));
        let error = backend
            .select(&pinned_route_before(), 12)
            .expect_err("a cancelled targeted select refuses");
        assert_eq!(error.setter, FrameSetter::Refused);
        assert!(error.reason.contains("cancelled"), "{}", error.reason);
        let calls = backend.test_poster().targeted_calls.lock().unwrap().clone();
        match point {
            Point::BeforePoster => {
                assert!(
                    calls.is_empty(),
                    "the targeted hook never runs after cancellation"
                );
                assert!(
                    backend.test_poster().posted.is_empty(),
                    "no classic pair posts after cancellation"
                );
            }
            Point::DuringPoster => {
                assert_eq!(calls, vec![(11, 12)]);
                assert!(
                    error.reason.contains("Mission Control fallback probe"),
                    "{}",
                    error.reason
                );
            }
        }
    }
}

#[test]
fn pinned_mc_fallback_observes_the_callers_cancel_token() {
    // The one-shot fallback uses the caller's cancellation token rather
    // than constructing a fresh false flag. An already-cancelled caller
    // refuses before any native snapshot or MC dispatch.
    let wake = SpaceSelectWake::new();
    let error = crate::dock_swipe_select::pinned_mc_select_fallback(
        pinned_route_legs(),
        wake.subscribe(),
        None,
        &pinned_route_before(),
        12,
        Arc::new(AtomicBool::new(true)),
    )
    .expect_err("the pinned fallback honors the caller's cancellation token");
    assert_eq!(error.setter, FrameSetter::Refused);
    assert!(error.reason.contains("cancelled"), "{}", error.reason);
}
