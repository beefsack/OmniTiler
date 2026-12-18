#![forbid(unsafe_code)]
//! Bounded parallel transport for hint queries: `WORKER_COUNT` detached
//! workers run `super::minmax::query_hint` off the owner thread, so at
//! most that many independent native IPCs run at once and no lock is
//! held across a query. Outstanding work (queued + in-flight +
//! undrained results) caps at `MAX_OUTSTANDING`; `try_submit` hands
//! excess requests back for the owner to retain and retry after the
//! next completion wake. A worker pushes its result, releases the
//! lock, then signals the auto-reset completion event, so a consumed
//! wake always drains at least that result; coalesced signals stay
//! latched until a wait consumes them. Causal ownership: every
//! accepted submission terminates in exactly one owner-visible
//! completion carrying its ticket, including cancellation while
//! queued (retires without invoking the responder) or running
//! (discards its result); only that terminal may retire the owner's
//! in-flight ticket, after which coalesced latest work dispatches.
//! Drop is the one exception: the group closes and never signals
//! again. Identity and freshness fences live in `query_hint`. Drop
//! also sets the shared closed atomic (below) before workers exit
//! so a detached worker still inside `query_hint` stops before its
//! process open/send; it is never joined.

use std::collections::{HashSet, VecDeque};
use std::os::windows::io::OwnedHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use super::hints::HintOutcome;
use super::minmax::{HintRequest, HintResult, query_hint};

/// Worker threads in the fixed group (max independent native IPCs).
pub const WORKER_COUNT: usize = 4;

/// Maximum outstanding requests: queued + in-flight + undrained results.
pub const MAX_OUTSTANDING: usize = 16;

type Responder = fn(HintRequest) -> HintResult;

#[derive(Default)]
struct State {
    queue: VecDeque<HintRequest>,
    results: Vec<HintResult>,
    in_flight: usize,
    closed: bool,
    /// HWNDs with queued or in-flight work: at most one job per HWND
    /// (old-to-new key moves included) is ever submitted at once.
    /// Freed only when the job's terminal completion lands here.
    busy: HashSet<u64>,
}

impl State {
    fn outstanding(&self) -> usize {
        self.queue.len() + self.in_flight + self.results.len()
    }
}

struct Shared {
    state: Mutex<State>,
    work_available: Condvar,
    completion: OwnedHandle,
    /// Shared closed atomic (N3): set in `cancel` before the queue
    /// is cleared, so every queued/running request carrying a clone
    /// observes teardown inside `query_hint` before its open/send.
    closed_flag: Arc<AtomicBool>,
}

fn lock_state(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn cancel(shared: &Shared) {
    // Set the shared closed atomic first: a worker inside
    // `query_hint` must stop before its next native fence even if it
    // never re-takes the state lock.
    shared.closed_flag.store(true, Ordering::SeqCst);
    {
        let mut state = lock_state(&shared.state);
        state.closed = true;
        state.queue.clear();
        state.results.clear();
        state.busy.clear();
    }
    shared.work_available.notify_all();
}

fn worker_loop(shared: Arc<Shared>, responder: Responder) {
    loop {
        let request = {
            let mut state = lock_state(&shared.state);
            loop {
                if state.closed {
                    return;
                }
                if let Some(request) = state.queue.pop_front() {
                    state.in_flight += 1;
                    break request;
                }
                state = shared
                    .work_available
                    .wait(state)
                    .unwrap_or_else(|poison| poison.into_inner());
            }
        };
        let generation = request.generation;
        let ticket = request.ticket;
        let hwnd = request.sample.key.hwnd;
        let sample = request.sample.clone();
        let cancelled_flag = Arc::clone(&request.cancelled);
        let closed_flag = request.closed.clone();
        // Cancellation is checked before invoking the responder:
        // superseded queued work retires here without native work,
        // but still terminates in its one owner-visible completion.
        let mut result = if cancelled_flag.load(Ordering::SeqCst)
            || closed_flag
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::SeqCst))
        {
            HintResult::cancelled_terminal(sample, generation, ticket)
        } else {
            // Every job runs under a verified PMv2 thread context:
            // worker threads inherit the process context only when
            // the owner set it, so wrap each call and refuse (never
            // run unverified) when Windows will not grant it here.
            let result = match crate::ffi::with_pm_v2(|| responder(request)) {
                Some(result) => result,
                None => HintResult {
                    sample,
                    hints: tiler_core::size_hints::WindowSizeHints::none(),
                    outcome: HintOutcome::Invalid,
                    generation,
                    ticket,
                    cancelled: false,
                },
            };
            // Cancellation while running discards the outcome: the
            // terminal carries the ticket, never usable hints.
            if cancelled_flag.load(Ordering::SeqCst) {
                HintResult::cancelled_terminal(result.sample, generation, ticket)
            } else {
                result
            }
        };
        // The transport stamps the submitted generation and ticket
        // authoritatively, whatever the responder echoed.
        result.generation = generation;
        result.ticket = ticket;
        let signal = {
            let mut state = lock_state(&shared.state);
            state.in_flight -= 1;
            state.busy.remove(&hwnd);
            if state.closed {
                false
            } else {
                state.results.push(result);
                true
            }
        };
        if signal {
            let _ = crate::ffi::signal_event(&shared.completion);
        }
    }
}

/// Owner of the fixed worker group. All methods are non-blocking; the
/// owner waits only on `completion_handle`.
pub struct HintWorker {
    shared: Arc<Shared>,
    // Read only through the cfg(test) accessor (fixture fast-path gate).
    #[allow(dead_code)]
    injected: bool,
}

impl HintWorker {
    /// Spawn the group running `query_hint`; `None` when the event or
    /// any worker cannot start (spawned workers are cancelled, detached).
    #[must_use]
    pub fn try_new() -> Option<Self> {
        Self::with_responder(query_hint, false)
    }

    fn with_responder(responder: Responder, injected: bool) -> Option<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            work_available: Condvar::new(),
            completion: crate::ffi::create_auto_reset_event()?,
            closed_flag: Arc::new(AtomicBool::new(false)),
        });
        for index in 0..WORKER_COUNT {
            let worker_shared = Arc::clone(&shared);
            let spawned = std::thread::Builder::new()
                .name(format!("omnitiler-hints-{index}"))
                .spawn(move || worker_loop(worker_shared, responder));
            if spawned.is_err() {
                cancel(&shared);
                return None;
            }
            // JoinHandle dropped on purpose: detached, never joined.
        }
        Some(Self { shared, injected })
    }

    /// Test seam: same transport with an injected responder. The
    /// responder must not panic (its slot would never reconcile).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn try_new_with_responder(responder: fn(HintRequest) -> HintResult) -> Option<Self> {
        Self::with_responder(responder, true)
    }

    /// True for the injected-responder test transport: the owner
    /// fixture fast-path (synthetic proof) stays out of its way so
    /// async hold/merge regressions drive the real worker.
    #[cfg(test)]
    pub(crate) fn is_injected(&self) -> bool {
        self.injected
    }

    /// Offer one request without blocking: `None` when accepted,
    /// `Some(request)` unchanged at `MAX_OUTSTANDING` for retry after
    /// the next completion wake.
    pub fn try_submit(&mut self, mut request: HintRequest) -> Option<HintRequest> {
        // Open the request onto this group's shared closed flag so
        // teardown `Drop` is observable inside `query_hint` (before
        // open/send) without a lock in the query path.
        request.closed = Some(Arc::clone(&self.shared.closed_flag));
        let hwnd = request.sample.key.hwnd;
        let accepted = {
            let mut state = lock_state(&self.shared.state);
            if state.closed || state.outstanding() >= MAX_OUTSTANDING || state.busy.contains(&hwnd)
            {
                return Some(request);
            }
            state.busy.insert(hwnd);
            state.queue.push_back(request);
            true
        };
        if accepted {
            self.shared.work_available.notify_one();
        }
        None
    }

    /// Drain all finished results (empty without allocating when none).
    #[must_use]
    pub fn take_results(&mut self) -> Vec<HintResult> {
        let mut state = lock_state(&self.shared.state);
        if state.results.is_empty() {
            return Vec::new();
        }
        std::mem::take(&mut state.results)
    }

    /// True when finished results await draining; consumes nothing.
    #[must_use]
    pub fn has_results(&self) -> bool {
        !lock_state(&self.shared.state).results.is_empty()
    }

    /// Auto-reset completion event, signaled after every finished result.
    #[must_use]
    pub fn completion_handle(&self) -> &OwnedHandle {
        &self.shared.completion
    }

    /// Test seam: a clone of the shared closed flag, so a test can
    /// prove `query_hint` stops before its fences without racing the
    /// detached workers.
    #[cfg(test)]
    pub(crate) fn closed_flag_clone(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shared.closed_flag)
    }
}

impl Drop for HintWorker {
    fn drop(&mut self) {
        cancel(&self.shared);
    }
}

#[cfg(test)]
mod tests {
    use super::super::hints::{HintOutcome, HintTicket};
    use super::*;
    use std::sync::LazyLock;
    use tiler_core::size_hints::WindowSizeHints;

    struct Gate {
        released: bool,
    }

    fn gate() -> &'static (Mutex<Gate>, Condvar) {
        static GATE: LazyLock<(Mutex<Gate>, Condvar)> =
            LazyLock::new(|| (Mutex::new(Gate { released: false }), Condvar::new()));
        &GATE
    }

    fn blocking_responder(request: HintRequest) -> HintResult {
        let (lock, available) = gate();
        let mut state = lock.lock().unwrap();
        while !state.released {
            state = available.wait(state).unwrap();
        }
        HintResult {
            sample: request.sample,
            hints: WindowSizeHints::none(),
            outcome: HintOutcome::NoHint,
            generation: request.generation,
            ticket: request.ticket,
            cancelled: false,
        }
    }

    fn request(hwnd: u64) -> HintRequest {
        HintRequest::new(
            super::super::minmax::HintSample {
                key: crate::native_guards::WindowKey {
                    hwnd,
                    pid: 4242,
                    creation: "proc-gate".to_owned(),
                },
                token: "w-gate".to_owned(),
                tag: "tag-gate".to_owned(),
                dpi_target: 96,
                dpi_owner: 96,
                style: Some(0x16cf_0000),
                exstyle: Some(0),
                outer_size: (800, 600),
                visible_size: (800, 600),
                insets: crate::tiling::FrameInsets::default(),
                maximized: false,
                fullscreen: false,
                minimized: false,
                shown: true,
            },
            0,
        )
    }

    #[test]
    fn injected_responder_bounds_outstanding_and_wakes_on_completion() {
        // The blocked responder proves the transport contract offline:
        // no results while queries are gated, saturation hands requests
        // back unchanged, and releasing the gate completes every
        // accepted job exactly once (owner drains, capacity recovers).
        let (lock, available) = gate();
        lock.lock().unwrap().released = false;
        let mut worker =
            HintWorker::try_new_with_responder(blocking_responder).expect("worker spawns");
        for index in 0..MAX_OUTSTANDING {
            let rejected = worker.try_submit(request(700_000 + index as u64));
            assert!(rejected.is_none(), "job {index} must be accepted");
        }
        let overflow = worker
            .try_submit(request(700_999))
            .expect("saturated transport hands the request back");
        assert_eq!(overflow.sample.key.hwnd, 700_999);
        assert!(!worker.has_results(), "gated queries produce no results");
        {
            let mut state = lock.lock().unwrap();
            state.released = true;
            available.notify_all();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut drained = Vec::new();
        while drained.len() < MAX_OUTSTANDING {
            assert!(
                std::time::Instant::now() < deadline,
                "worker completion timed out with {} drained",
                drained.len()
            );
            drained.extend(worker.take_results());
            if drained.len() < MAX_OUTSTANDING {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        assert_eq!(drained.len(), MAX_OUTSTANDING);
        assert!(
            drained
                .iter()
                .all(|result| result.outcome == HintOutcome::NoHint),
            "every accepted job completes once"
        );
        assert!(
            worker.try_submit(request(701_000)).is_none(),
            "drained capacity accepts new work"
        );
    }

    struct ExclGate {
        released: Mutex<bool>,
        available: Condvar,
        entered: Mutex<Vec<(u64, u64)>>,
    }

    fn excl_gate() -> &'static ExclGate {
        static GATE: LazyLock<ExclGate> = LazyLock::new(|| ExclGate {
            released: Mutex::new(false),
            available: Condvar::new(),
            entered: Mutex::new(Vec::new()),
        });
        &GATE
    }

    fn excl_responder(request: HintRequest) -> HintResult {
        let gate = excl_gate();
        let (lock, available, entered) = (&gate.released, &gate.available, &gate.entered);
        entered
            .lock()
            .unwrap()
            .push((request.sample.key.hwnd, request.generation));
        let mut released = lock.lock().unwrap();
        while !*released {
            released = available.wait(released).unwrap();
        }
        HintResult {
            sample: request.sample,
            hints: WindowSizeHints::none(),
            outcome: HintOutcome::NoHint,
            generation: request.generation,
            ticket: request.ticket,
            cancelled: false,
        }
    }

    fn request_gen(hwnd: u64, generation: u64) -> HintRequest {
        let mut request = request(hwnd);
        request.generation = generation;
        request
    }

    fn drain_until(worker: &mut HintWorker, want: usize) -> Vec<HintResult> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut drained = Vec::new();
        while drained.len() < want {
            assert!(
                std::time::Instant::now() < deadline,
                "worker drain timed out with {} results",
                drained.len()
            );
            drained.extend(worker.take_results());
            if drained.len() < want {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        drained
    }

    #[test]
    fn same_hwnd_never_overlaps_and_cancel_emits_terminal() {
        let gate = excl_gate();
        let (lock, available, entered) = (&gate.released, &gate.available, &gate.entered);
        *lock.lock().unwrap() = false;
        entered.lock().unwrap().clear();
        let mut worker = HintWorker::try_new_with_responder(excl_responder).expect("worker spawns");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let first = request_gen(710_001, 0);
        let first_ticket = HintTicket::new(first.ticket, std::sync::Arc::clone(&first.cancelled));
        assert!(
            worker.try_submit(first).is_none(),
            "first job for the HWND accepted"
        );
        // Backlog the other workers too so the queue slot is provably held.
        for hwnd in 710_002..710_005 {
            assert!(worker.try_submit(request_gen(hwnd, 0)).is_none());
        }
        while entered.lock().unwrap().len() < WORKER_COUNT {
            assert!(
                std::time::Instant::now() < deadline,
                "workers never entered"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(
            worker.try_submit(request_gen(710_001, 1)).is_some(),
            "second job for a busy HWND is retained, never overlapped"
        );
        let queued = request_gen(710_099, 0);
        let queued_ticket =
            HintTicket::new(queued.ticket, std::sync::Arc::clone(&queued.cancelled));
        assert!(
            worker.try_submit(queued).is_none(),
            "queued job for a free HWND accepted"
        );
        // Causal cancellation: queued work stays queued and retires
        // without entering the responder; running work discards its
        // outcome. Both still terminate in exactly one completion.
        queued_ticket.cancel();
        first_ticket.cancel();
        {
            let mut released = lock.lock().unwrap();
            *released = true;
            available.notify_all();
        }
        // Terminals: 710_001 cancelled-in-flight, 710_002..710_004
        // normal, 710_099 cancelled-queued = 5 owner-visible results.
        let drained = drain_until(&mut worker, 5);
        let cancelled_hwnds: Vec<u64> = drained
            .iter()
            .filter(|result| result.cancelled)
            .map(|result| result.sample.key.hwnd)
            .collect();
        assert_eq!(
            cancelled_hwnds.len(),
            2,
            "both cancelled submissions terminate visibly, got {cancelled_hwnds:?}"
        );
        assert!(cancelled_hwnds.contains(&710_001));
        assert!(cancelled_hwnds.contains(&710_099));
        assert!(
            drained
                .iter()
                .filter(|result| result.cancelled)
                .all(|result| result.outcome == HintOutcome::Invalid
                    && result.hints == WindowSizeHints::none()),
            "cancelled terminals carry no usable hints"
        );
        assert!(
            !entered
                .lock()
                .unwrap()
                .iter()
                .any(|&(hwnd, _)| hwnd == 710_099),
            "cancelled queued job never ran"
        );
        // The HWND slot is free again: the coalesced latest submits
        // (its finisher may still be discarding, so retry briefly).
        loop {
            if worker.try_submit(request_gen(710_001, 1)).is_none() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "HWND slot never freed"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let drained = drain_until(&mut worker, 1);
        assert_eq!(drained[0].sample.key.hwnd, 710_001);
        assert_eq!(drained[0].generation, 1);
    }

    fn immediate_responder(request: HintRequest) -> HintResult {
        HintResult {
            sample: request.sample,
            hints: WindowSizeHints::none(),
            outcome: HintOutcome::NoHint,
            generation: request.generation,
            ticket: request.ticket,
            cancelled: false,
        }
    }

    #[test]
    fn drop_opens_submitted_requests_onto_the_shared_closed_flag() {
        // N3 transport half: submit opens the request onto the group's
        // shared closed atomic, so `Drop` (setting it first in
        // `cancel`) is observable inside `query_hint` before any
        // process open/send. A returned (saturated) request keeps the
        // same flag, so a retained retry after teardown still stops.
        // The immediate responder needs no shared gate: saturation is
        // forced by the busy bound and the outstanding cap alone.
        let mut worker =
            HintWorker::try_new_with_responder(immediate_responder).expect("worker spawns");
        let probe = worker.closed_flag_clone();
        assert!(!probe.load(Ordering::SeqCst), "a live group is not closed");
        // One busy HWND held by gated backlog is racy here, so saturate
        // on capacity instead: offers hand back once outstanding hits
        // the cap even as the immediate workers drain, by refilling
        // in a short bounded loop.
        let mut retained = None;
        for index in 0..(MAX_OUTSTANDING * 4) {
            if let Some(returned) = worker.try_submit(request(720_100 + index as u64)) {
                retained = Some(returned);
                break;
            }
        }
        let retained = retained.expect("saturated transport hands a request back");
        assert!(
            retained
                .closed
                .as_ref()
                .is_some_and(|flag| std::sync::Arc::ptr_eq(flag, &probe)),
            "a retained retry stays opened onto the group flag"
        );
        drop(worker);
        assert!(
            probe.load(Ordering::SeqCst),
            "Drop sets the shared closed atomic before workers exit"
        );
    }
}
