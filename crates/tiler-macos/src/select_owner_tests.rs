#![forbid(unsafe_code)]

//! Offline integration tests for the serialized selection owner: injected
//! job executors and cleanup seams only — never a live Space effect. The
//! owner thread, lane serialization, history-note FIFO, cancellation
//! recovery, failure-carried proofs, and shutdown settlement all run on
//! real threads with scripted work, so no main or engine thread ever
//! blocks. Controller-level submit tests (caffeinate companion) are
//! macOS-only; thread/handoff/shutdown coverage is portable.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::ffi::SpaceSelectWake;
use crate::runtime_types::{ClaimedSelect, InputSemanticAction};
#[cfg(target_os = "macos")]
use crate::select_owner::SelectSubmit;
use crate::select_owner::{SelectCompletion, SelectController, SelectJob, SelectThread};
use crate::workspace_select::{
    SelectFailure, SelectGates, SelectSuccess, SelectionBackend, SelectionEffect,
    SelectionSnapshot, SelectionState, TrailingAppendProof, TrailingLifecycle,
};

const FIX_UUID: &str = "550E8400-E29B-41D4-A716-446655440000";

fn displays() -> Vec<crate::topology::DisplayGeometry> {
    vec![crate::topology::DisplayGeometry {
        cg_id: 7,
        uuid: Some(FIX_UUID.to_owned()),
        cg_bounds: None,
        visible: None,
        scale: 2.0,
    }]
}

fn tap_claim(action: InputSemanticAction, op: &str) -> ClaimedSelect {
    let mut claim = ClaimedSelect::tap(action);
    claim.operation_id = Some(op.to_owned());
    claim
}

#[cfg(target_os = "macos")]
fn submit_legs<'a>(
    wake: &'a SpaceSelectWake,
    published: &'a [crate::topology::DisplayGeometry],
    trailing: bool,
) -> SelectSubmit<'a> {
    SelectSubmit {
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: FIX_UUID,
        published_displays: published,
        published_separate: Some(true),
        trailing_enabled: trailing,
        membership: None,
        wake,
        fullscreen_labels: None,
    }
}

fn effect(from: u64, target: u64) -> SelectSuccess {
    SelectSuccess {
        effect: SelectionEffect {
            from,
            target,
            created: None,
            changed: from != target,
            baseline: None,
        },
        setter: tiler_core::world_report::FrameSetter::Accepted,
        pre: Some(crate::runtime_types::SelectPhysical::Desktop(from)),
        post: Some(crate::runtime_types::SelectPhysical::Desktop(target)),
        post_member: None,
        creation: None,
        attempt_ms: 0,
    }
}

fn refusal(reason: &str) -> SelectFailure {
    SelectFailure {
        reason: reason.to_owned(),
        setter: tiler_core::world_report::FrameSetter::Refused,
        pre: None,
        post: None,
        baseline: None,
        creation: None,
        attempt_ms: 0,
        superseded: false,
    }
}

fn proof(sid: u64) -> TrailingAppendProof {
    TrailingAppendProof {
        display_id: FIX_UUID.to_owned(),
        before: vec![1001, 1002],
        after: vec![1001, 1002, sid],
        created: sid,
    }
}

/// Scripted job outcome queue shared with an injected owner executor.
#[derive(Clone)]
struct Script {
    outcomes: Arc<std::sync::Mutex<VecDeque<ScriptedOutcome>>>,
    executed_ops: Arc<std::sync::Mutex<Vec<String>>>,
}

struct ScriptedOutcome {
    result: Result<SelectSuccess, SelectFailure>,
    proof: Option<TrailingAppendProof>,
}

impl Script {
    fn new(outcomes: Vec<ScriptedOutcome>) -> Self {
        Self {
            outcomes: Arc::new(std::sync::Mutex::new(outcomes.into())),
            executed_ops: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    fn executor(&self) -> crate::select_owner::SelectExecutor {
        let outcomes = Arc::clone(&self.outcomes);
        let executed = Arc::clone(&self.executed_ops);
        Box::new(move |job: &SelectJob, _state: &mut SelectionState| {
            executed
                .lock()
                .unwrap()
                .push(job.claim.operation_id.clone().unwrap_or_default());
            let out = outcomes
                .lock()
                .unwrap()
                .pop_front()
                .expect("scripted job outcome");
            SelectCompletion {
                operation_id: job.claim.operation_id.clone(),
                target_output: job
                    .claim
                    .select_target_output
                    .clone()
                    .map(tiler_core::directional::OutputId),
                result: out.result,
                proof: out.proof,
                base: job.submitted_at,
                target_workspace: None,
                superseded: false,
                issue_permit: None,
                view_called: false,
                #[cfg(target_os = "macos")]
                detached_view: false,
            }
        })
    }
}

fn poll_block(thread: &SelectThread) -> SelectCompletion {
    let t0 = Instant::now();
    loop {
        if let Some(done) = thread.poll_completion() {
            return done;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "owner completion never staged"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn serialized_admission_frees_only_on_poll() {
    let wake = SpaceSelectWake::new();
    let published = displays();
    let script = Script::new(vec![ScriptedOutcome {
        result: Ok(effect(1001, 1002)),
        proof: None,
    }]);
    let thread = SelectThread::spawn_with(script.executor());
    let job = |op: &str| SelectJob {
        claim: tap_claim(InputSemanticAction::WorkspaceSelect { index: 2 }, op),
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: FIX_UUID.to_owned(),
        published_displays: published.clone(),
        published_separate: Some(true),
        trailing_enabled: true,
        fixture_gate: None,
        membership: None,
        latch: Arc::new(wake.subscribe()),
        wake: wake.clone(),
        cancel: Arc::new(AtomicBool::new(false)),
        submitted_at: Instant::now(),
        issue_permit: None,
    };
    thread.submit(job("op-1")).expect("first submits");
    assert!(thread.is_busy());
    assert_eq!(
        thread.submit(job("op-2")).expect_err("overlap refuses"),
        "select-busy"
    );
    let done = poll_block(&thread);
    assert_eq!(done.operation_id.as_deref(), Some("op-1"));
    assert!(!thread.is_busy());
    // A later request after the terminal completion submits cleanly.
    thread.submit(job("op-2")).expect("lane free after poll");
    assert!(thread.is_busy());
}

#[test]
fn settle_wake_sets_once_clears_on_poll_and_covers_refusals() {
    // A staged terminal completion wakes the host-woken main loop (early
    // cadence run) instead of waiting for the next 250 ms tick: the wake
    // poke behind each stage returns the park on the event. The wake is
    // coalesced (one bit, not a count), consumed at most once, and
    // cleared by the poll take - so steady state never quickens and a
    // promptly reconciled settle causes no spurious extra run. Ambiguous
    // (refused) terminals wake exactly like arrivals: recovery readback
    // runs on the event, never on the 1 s backstop.
    let wake = SpaceSelectWake::new();
    let published = displays();
    let script = Script::new(vec![
        ScriptedOutcome {
            result: Ok(effect(1001, 1002)),
            proof: None,
        },
        ScriptedOutcome {
            result: Err(refusal("injected ambiguous")),
            proof: None,
        },
    ]);
    let thread = SelectThread::spawn_with(script.executor());
    assert!(!thread.take_settled(), "idle owner wakes nothing");
    let job = |op: &str| SelectJob {
        claim: tap_claim(InputSemanticAction::WorkspaceSelect { index: 2 }, op),
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: FIX_UUID.to_owned(),
        published_displays: published.clone(),
        published_separate: Some(true),
        trailing_enabled: true,
        fixture_gate: None,
        membership: None,
        latch: Arc::new(wake.subscribe()),
        wake: wake.clone(),
        cancel: Arc::new(AtomicBool::new(false)),
        submitted_at: Instant::now(),
        issue_permit: None,
    };
    thread.submit(job("op-1")).expect("first submits");
    // Bounded wait for the owner to stage (5 ms sleeps like poll_block).
    let t0 = Instant::now();
    while !thread.take_settled() {
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "owner settle never woke"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!thread.take_settled(), "wake consumed at most once");
    let done = thread.poll_completion().expect("completion staged");
    assert_eq!(done.operation_id.as_deref(), Some("op-1"));
    assert!(done.result.is_ok());
    assert!(!thread.take_settled(), "no residual wake after poll");
    // An ambiguous terminal stages and wakes the same way; this cycle
    // never touches the flag before the poll, so the false below proves
    // the poll take clears it (the staging path sets it unconditionally,
    // as the first cycle proved).
    thread.submit(job("op-2")).expect("lane free after poll");
    let done = poll_block(&thread);
    assert_eq!(done.operation_id.as_deref(), Some("op-2"));
    assert!(done.result.is_err(), "refused terminal still stages");
    assert!(
        !thread.take_settled(),
        "poll take clears even a refused settle"
    );
}

#[test]
fn terminal_finish_pokes_installed_main_wake() {
    // Production terminal publisher through the real owner thread: with
    // the main wake installed, the owner's terminal `finish` bumps the
    // shared generation exactly once (flag-set then signal), so the
    // parked main thread returns on the completion. Generation snapshot
    // precedes submit, so no interleaving can skew the count; the sticky
    // settle flag stages regardless. Deterministic: state only, no timing.
    let wake = SpaceSelectWake::new();
    let published = displays();
    let script = Script::new(vec![ScriptedOutcome {
        result: Ok(effect(1001, 1002)),
        proof: None,
    }]);
    let thread = SelectThread::spawn_with(script.executor());
    let signal = crate::ffi::MainWakeSignal::detached();
    thread.set_wake(signal.clone());
    let before = signal.generation();
    let job = SelectJob {
        claim: tap_claim(InputSemanticAction::WorkspaceSelect { index: 2 }, "op-wake"),
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: FIX_UUID.to_owned(),
        published_displays: published.clone(),
        published_separate: Some(true),
        trailing_enabled: true,
        fixture_gate: None,
        membership: None,
        latch: Arc::new(wake.subscribe()),
        wake: wake.clone(),
        cancel: Arc::new(AtomicBool::new(false)),
        submitted_at: Instant::now(),
        issue_permit: None,
    };
    thread.submit(job).expect("submits");
    // Causal wait on the installed main wake (flag-set then signal):
    // the owner's terminal `finish` advances the generation, so this
    // returns on the completion instead of a sleep quantum. The bound
    // only fails a wedged owner, never proves promptness.
    assert!(
        signal.wait_for_advance(before, Duration::from_secs(10)),
        "owner settle never staged"
    );
    assert!(thread.take_settled(), "sticky settle flag staged");
    assert_eq!(
        signal.generation(),
        before + 1,
        "terminal finish pokes the installed wake exactly once"
    );
    let done = thread.poll_completion().expect("completion staged");
    assert_eq!(done.operation_id.as_deref(), Some("op-wake"));
}

#[test]
fn reply_plan_previous_actuates_bound_target() {
    // Reply-driven previous toggle: the claim carries the core-resolved
    // target plus its live binding and baseline (no owner history). The
    // drain looks the binding up live and actuates it once.
    struct ScriptBackend {
        current: u64,
    }
    impl SelectionBackend for ScriptBackend {
        fn snapshot(&mut self) -> Result<SelectionSnapshot, String> {
            Ok(SelectionSnapshot {
                detached: None,
                display: FIX_UUID.to_owned(),
                spaces: vec![4242, 7777],
                current: self.current,
            })
        }

        fn display_count(&mut self) -> Result<usize, String> {
            Ok(1)
        }

        fn check_output(&mut self, output: &str) -> Result<(), String> {
            if output == "macos-display-7" {
                Ok(())
            } else {
                Err(format!(
                    "product select refuses: reply target output {output} is not the pinned display macos-display-7; no actuation"
                ))
            }
        }

        fn empty(&mut self, _sid: u64) -> Result<bool, String> {
            Ok(true)
        }

        fn create(
            &mut self,
            _before: &SelectionSnapshot,
        ) -> Result<(), crate::workspace_select::DispatchError> {
            Err(crate::workspace_select::DispatchError::refused(
                "no create in this test",
            ))
        }

        fn select(
            &mut self,
            _before: &SelectionSnapshot,
            sid: u64,
        ) -> Result<(), crate::workspace_select::DispatchError> {
            self.current = sid;
            Ok(())
        }
    }
    let wake = SpaceSelectWake::new();
    let published = displays();
    let thread =
        SelectThread::spawn_with(Box::new(|job: &SelectJob, state: &mut SelectionState| {
            let mut backend = ScriptBackend { current: 7777 };
            let result = crate::workspace_select::drain_claimed_select_with(
                state,
                &mut backend,
                job.claim.clone(),
                &SelectGates {
                    session_unlocked: true,
                    secure_active: false,
                    lock_screen: false,
                },
                true,
            );
            let proof = state.take_trailing_proof();
            SelectCompletion {
                operation_id: job.claim.operation_id.clone(),
                target_output: job
                    .claim
                    .select_target_output
                    .clone()
                    .map(tiler_core::directional::OutputId),
                result,
                proof,
                base: job.submitted_at,
                target_workspace: None,
                superseded: false,
                issue_permit: None,
                view_called: false,
                #[cfg(target_os = "macos")]
                detached_view: false,
            }
        }));
    // Core-resolved previous target rides the reply plan (binding plus
    // baseline); no history note is applied anywhere on this path.
    let mut claim = tap_claim(InputSemanticAction::WorkspacePrevious, "op-prev");
    claim.select_target_output = Some("macos-display-7".to_owned());
    claim.select_target_workspace = Some("ws-prev".to_owned());
    claim.select_native_binding = Some("space-4242".to_owned());
    claim.select_baseline = Some(crate::runtime_types::SelectPhysical::Desktop(7777));
    let job = SelectJob {
        claim,
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: FIX_UUID.to_owned(),
        published_displays: published,
        published_separate: Some(true),
        trailing_enabled: true,
        fixture_gate: None,
        membership: None,
        latch: Arc::new(wake.subscribe()),
        wake: wake.clone(),
        cancel: Arc::new(AtomicBool::new(false)),
        submitted_at: Instant::now(),
        issue_permit: None,
    };
    thread.submit(job).expect("previous submits");
    let done = poll_block(&thread);
    let settled = done.result.expect("previous actuates the bound SID");
    assert_eq!(settled.effect.target, 4242);
    assert_eq!(settled.effect.from, 7777);
    assert_eq!(
        settled.effect.baseline,
        Some(crate::runtime_types::SelectPhysical::Desktop(7777))
    );
}

#[test]
fn cancelled_job_terminal_completes_without_actuation_and_frees_lane() {
    let wake = SpaceSelectWake::new();
    let published = displays();
    let actuated = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&actuated);
    let (cancelled_tx, cancelled_rx) = std::sync::mpsc::channel();
    let thread = SelectThread::spawn_with(Box::new(
        move |job: &SelectJob, _state: &mut SelectionState| {
            let reason = if job.claim.operation_id.as_deref() == Some("op-cancel") {
                // Pickup may occur before cancel. Fence the fake effect
                // until the caller has requested it, as a live executor
                // would check cancellation at its own effect boundary.
                cancelled_rx
                    .recv_timeout(Duration::from_secs(10))
                    .expect("caller must request cancellation before the fake effect");
                if job.cancel.load(Ordering::SeqCst) || job.latch.cancelled() {
                    "cancelled before dispatch"
                } else {
                    flag.store(true, Ordering::SeqCst);
                    "executor attempted to actuate a cancelled job"
                }
            } else {
                "scripted follow-up refusal"
            };
            SelectCompletion {
                operation_id: job.claim.operation_id.clone(),
                target_output: job
                    .claim
                    .select_target_output
                    .clone()
                    .map(tiler_core::directional::OutputId),
                result: Err(refusal(reason)),
                proof: None,
                base: job.submitted_at,
                target_workspace: None,
                superseded: false,
                issue_permit: None,
                view_called: false,
                #[cfg(target_os = "macos")]
                detached_view: false,
            }
        },
    ));
    thread
        .submit(SelectJob {
            claim: tap_claim(
                InputSemanticAction::WorkspaceSelect { index: 1 },
                "op-cancel",
            ),
            display_index: 0,
            pinned_cgid: 7,
            pinned_uuid: FIX_UUID.to_owned(),
            published_displays: published.clone(),
            published_separate: Some(true),
            trailing_enabled: true,
            fixture_gate: None,
            membership: None,
            latch: Arc::new(wake.subscribe()),
            wake: wake.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            submitted_at: Instant::now(),
            issue_permit: None,
        })
        .expect("submits");
    assert!(thread.cancel());
    cancelled_tx
        .send(())
        .expect("release the fake effect fence");
    let done = poll_block(&thread);
    assert_eq!(done.operation_id.as_deref(), Some("op-cancel"));
    assert!(
        done.result
            .expect_err("cancelled")
            .reason
            .contains("cancelled")
    );
    assert!(
        !actuated.load(Ordering::SeqCst),
        "cancelled job never actuates under either pickup order"
    );
    assert!(!thread.is_busy());
    // A later request after the cancelled terminal completion submits.
    thread
        .submit(SelectJob {
            claim: tap_claim(
                InputSemanticAction::WorkspaceSelect { index: 1 },
                "op-after",
            ),
            display_index: 0,
            pinned_cgid: 7,
            pinned_uuid: FIX_UUID.to_owned(),
            published_displays: published,
            published_separate: Some(true),
            trailing_enabled: true,
            fixture_gate: None,
            membership: None,
            latch: Arc::new(wake.subscribe()),
            wake: wake.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            submitted_at: Instant::now(),
            issue_permit: None,
        })
        .expect("lane free after cancel");
}

#[test]
fn cancelled_inflight_job_settles_promptly_through_latch() {
    let wake = SpaceSelectWake::new();
    let published = displays();
    let started = Arc::new(AtomicBool::new(false));
    let gate = Arc::clone(&started);
    let thread = SelectThread::spawn_with(Box::new(
        move |job: &SelectJob, _state: &mut SelectionState| {
            gate.store(true, Ordering::SeqCst);
            // Bounded scripted effect: honor the job latch promptly.
            let t0 = Instant::now();
            while !job.latch.cancelled() && !job.cancel.load(Ordering::SeqCst) {
                assert!(
                    t0.elapsed() < Duration::from_secs(10),
                    "scripted effect must observe cancel"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            SelectCompletion {
                operation_id: job.claim.operation_id.clone(),
                target_output: job
                    .claim
                    .select_target_output
                    .clone()
                    .map(tiler_core::directional::OutputId),
                result: Err(refusal(
                    "dock-swipe unproven: cancelled during settlement; no replay",
                )),
                proof: None,
                base: job.submitted_at,
                target_workspace: None,
                superseded: false,
                issue_permit: None,
                view_called: false,
                #[cfg(target_os = "macos")]
                detached_view: false,
            }
        },
    ));
    thread
        .submit(SelectJob {
            claim: tap_claim(
                InputSemanticAction::WorkspaceSelect { index: 1 },
                "op-flight",
            ),
            display_index: 0,
            pinned_cgid: 7,
            pinned_uuid: FIX_UUID.to_owned(),
            published_displays: published,
            published_separate: Some(true),
            trailing_enabled: true,
            fixture_gate: None,
            membership: None,
            latch: Arc::new(wake.subscribe()),
            wake: wake.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            submitted_at: Instant::now(),
            issue_permit: None,
        })
        .expect("submits");
    let t0 = Instant::now();
    while !started.load(Ordering::SeqCst) {
        assert!(t0.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(thread.cancel());
    let t0 = Instant::now();
    let done = poll_block(&thread);
    assert!(
        done.result
            .expect_err("cancelled")
            .reason
            .contains("cancelled")
    );
    // Prompt: far inside any production deadline.
    assert!(t0.elapsed() < Duration::from_secs(5));
    assert!(!thread.is_busy());
}

#[test]
fn failure_carries_proof_and_later_request_succeeds() {
    let wake = SpaceSelectWake::new();
    let published = displays();
    let script = Script::new(vec![
        ScriptedOutcome {
            result: Err(refusal(
                "dock-swipe unproven: posted 1 pairs but native current reads None",
            )),
            proof: Some(proof(555)),
        },
        ScriptedOutcome {
            result: Ok(effect(1001, 1002)),
            proof: None,
        },
    ]);
    let thread = SelectThread::spawn_with(script.executor());
    let job = |op: &str| SelectJob {
        claim: tap_claim(InputSemanticAction::WorkspaceSelect { index: 2 }, op),
        display_index: 0,
        pinned_cgid: 7,
        pinned_uuid: FIX_UUID.to_owned(),
        published_displays: published.clone(),
        published_separate: Some(true),
        trailing_enabled: true,
        fixture_gate: None,
        membership: None,
        latch: Arc::new(wake.subscribe()),
        wake: wake.clone(),
        cancel: Arc::new(AtomicBool::new(false)),
        submitted_at: Instant::now(),
        issue_permit: None,
    };
    thread.submit(job("op-fail")).expect("submits");
    let failed = poll_block(&thread);
    assert!(failed.result.is_err());
    // The append proof survives the failed select for lifecycle adoption.
    assert_eq!(failed.proof.as_ref().map(|p| p.created), Some(555));
    thread.submit(job("op-ok")).expect("later request submits");
    let done = poll_block(&thread);
    assert!(done.result.is_ok());
}

#[test]
fn busy_poll_is_nonblocking_while_owner_runs() {
    // The main/engine side never blocks: a 300 ms scripted effect still
    // polls `None` instantly until staged.
    let wake = SpaceSelectWake::new();
    let published = displays();
    let thread =
        SelectThread::spawn_with(Box::new(|job: &SelectJob, _state: &mut SelectionState| {
            std::thread::sleep(Duration::from_millis(300));
            SelectCompletion {
                operation_id: job.claim.operation_id.clone(),
                target_output: job
                    .claim
                    .select_target_output
                    .clone()
                    .map(tiler_core::directional::OutputId),
                result: Ok(effect(1001, 1002)),
                proof: None,
                base: job.submitted_at,
                target_workspace: None,
                superseded: false,
                issue_permit: None,
                view_called: false,
                #[cfg(target_os = "macos")]
                detached_view: false,
            }
        }));
    thread
        .submit(SelectJob {
            claim: tap_claim(InputSemanticAction::WorkspaceSelect { index: 2 }, "op-slow"),
            display_index: 0,
            pinned_cgid: 7,
            pinned_uuid: FIX_UUID.to_owned(),
            published_displays: published,
            published_separate: Some(true),
            trailing_enabled: true,
            fixture_gate: None,
            membership: None,
            latch: Arc::new(wake.subscribe()),
            wake: wake.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            submitted_at: Instant::now(),
            issue_permit: None,
        })
        .expect("submits");
    let t0 = Instant::now();
    assert!(thread.poll_completion().is_none());
    assert!(
        t0.elapsed() < Duration::from_millis(100),
        "busy poll must not block"
    );
    let done = poll_block(&thread);
    assert!(done.result.is_ok());
}

/// Nonblocking terminal poll mirroring the tile shutdown drain (minus the
/// runloop pump, which has no headless equivalent): poll until the
/// terminal completion stages or the bound expires.
fn drain_block(thread: &SelectThread) -> SelectCompletion {
    let t0 = Instant::now();
    loop {
        if let Some(done) = thread.poll_completion() {
            return done;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "drained completion never staged"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Nonblocking reap mirroring the tile shutdown drain: spin until the
/// stop-signalled owner finishes or the bound expires.
fn reap_block(thread: &mut SelectThread) -> bool {
    let t0 = Instant::now();
    loop {
        if let Some(had) = thread.try_reap() {
            return had;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "stop-signalled owner never finished"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn shutdown_pending_job_terminal_completes_without_actuation() {
    // Shutdown races the owner take: either the pending job
    // terminal-completes cancelled without the executor running, or the
    // owner takes it first and the executor observes the shutdown cancel
    // before actuating. Both orders settle exactly one honest cancelled
    // completion with no proof and no actuation, and the stop-signalled
    // owner reaps.
    let wake = SpaceSelectWake::new();
    let published = displays();
    let actuated = Arc::new(AtomicBool::new(false));
    let act = Arc::clone(&actuated);
    let release = Arc::new(AtomicBool::new(false));
    let go = Arc::clone(&release);
    let mut thread = SelectThread::spawn_with(Box::new(
        move |job: &SelectJob, _state: &mut SelectionState| {
            // Wait for the test's shutdown (or a deadline) before even
            // checking cancellation, so both take orders are settled
            // without actuating under either.
            let t0 = Instant::now();
            while !go.load(Ordering::SeqCst)
                && !job.cancel.load(Ordering::SeqCst)
                && !job.latch.cancelled()
            {
                assert!(
                    t0.elapsed() < Duration::from_secs(10),
                    "shutdown never arrived at the taken job"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            if job.cancel.load(Ordering::SeqCst) || job.latch.cancelled() {
                return SelectCompletion {
                    operation_id: job.claim.operation_id.clone(),
                    target_output: job
                        .claim
                        .select_target_output
                        .clone()
                        .map(tiler_core::directional::OutputId),
                    result: Err(refusal("select refused: cancelled before dispatch")),
                    proof: None,
                    base: job.submitted_at,
                    target_workspace: None,
                    superseded: false,
                    issue_permit: None,
                    view_called: false,
                    #[cfg(target_os = "macos")]
                    detached_view: false,
                };
            }
            act.store(true, Ordering::SeqCst);
            SelectCompletion {
                operation_id: job.claim.operation_id.clone(),
                target_output: job
                    .claim
                    .select_target_output
                    .clone()
                    .map(tiler_core::directional::OutputId),
                result: Err(refusal("executor actuated a shutdown job")),
                proof: None,
                base: job.submitted_at,
                target_workspace: None,
                superseded: false,
                issue_permit: None,
                view_called: false,
                #[cfg(target_os = "macos")]
                detached_view: false,
            }
        },
    ));
    thread
        .submit(SelectJob {
            claim: tap_claim(
                InputSemanticAction::WorkspaceSelect { index: 1 },
                "op-pending",
            ),
            display_index: 0,
            pinned_cgid: 7,
            pinned_uuid: FIX_UUID.to_owned(),
            published_displays: published.clone(),
            published_separate: Some(true),
            trailing_enabled: true,
            fixture_gate: None,
            membership: None,
            latch: Arc::new(wake.subscribe()),
            wake: wake.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            submitted_at: Instant::now(),
            issue_permit: None,
        })
        .expect("submits");
    thread.request_shutdown();
    release.store(true, Ordering::SeqCst);
    let done = drain_block(&thread);
    assert_eq!(done.operation_id.as_deref(), Some("op-pending"));
    assert!(
        done.result
            .expect_err("shutdown-pending")
            .reason
            .contains("cancelled")
    );
    assert!(done.proof.is_none());
    assert!(
        !actuated.load(Ordering::SeqCst),
        "shutdown job never actuates under either take order"
    );
    reap_block(&mut thread);
    assert!(!thread.is_busy());
}

#[test]
fn shutdown_inflight_failure_proof_adopts_as_owned_residue() {
    // Live owner mid-effect at shutdown: the stop signal cancels the lane,
    // the terminal completion still carries the failure proof, and adoption
    // into the real lifecycle owns the late append — an occupied late SID
    // then plans as explicit residue (never silently lost), with no
    // off-main remover anywhere on the path.
    let wake = SpaceSelectWake::new();
    let published = displays();
    let started = Arc::new(AtomicBool::new(false));
    let gate = Arc::clone(&started);
    let mut thread = SelectThread::spawn_with(Box::new(
        move |job: &SelectJob, _state: &mut SelectionState| {
            gate.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(200));
            SelectCompletion {
                operation_id: job.claim.operation_id.clone(),
                target_output: job
                    .claim
                    .select_target_output
                    .clone()
                    .map(tiler_core::directional::OutputId),
                result: Err(refusal(
                    "dock-swipe unproven: posted 1 pairs but native current reads None",
                )),
                proof: Some(proof(888)),
                base: job.submitted_at,
                target_workspace: None,
                superseded: false,
                issue_permit: None,
                view_called: false,
                #[cfg(target_os = "macos")]
                detached_view: false,
            }
        },
    ));
    thread
        .submit(SelectJob {
            claim: tap_claim(InputSemanticAction::WorkspaceSelect { index: 0 }, "op-res"),
            display_index: 0,
            pinned_cgid: 7,
            pinned_uuid: FIX_UUID.to_owned(),
            published_displays: published,
            published_separate: Some(true),
            trailing_enabled: true,
            fixture_gate: None,
            membership: None,
            latch: Arc::new(wake.subscribe()),
            wake: wake.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            submitted_at: Instant::now(),
            issue_permit: None,
        })
        .expect("submits");
    // Shutdown only after the owner took the job inflight so the scripted
    // failure (with proof) is what settles — not a pending cancel.
    let t0 = Instant::now();
    while !started.load(Ordering::SeqCst) {
        assert!(t0.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    thread.request_shutdown();
    let done = drain_block(&thread);
    assert!(done.result.is_err());
    let proof = done.proof.as_ref().expect("failure carries the late proof");
    assert_eq!(proof.created, 888);
    let mut lifecycle = TrailingLifecycle::new(&[1001, 1002]);
    lifecycle
        .adopt_created(proof.created)
        .expect("adopt late append");
    assert_eq!(lifecycle.owned(), &[888]);
    let (removable, residue) = lifecycle.cleanup_plan(&[1001, 1002, 888], 1001, &|_| Ok(false));
    assert!(removable.is_empty());
    assert!(
        residue
            .iter()
            .any(|(sid, reason)| *sid == 888 && reason.contains("occupied")),
        "{residue:?}"
    );
    reap_block(&mut thread);
}

#[test]
fn shutdown_after_create_proof_terminal_orders_cleanup_newest_first() {
    // Success completion carrying the after-create proof: adoption then
    // planning orders the empty late append removable ahead of older owned
    // residue — the exact order the main-thread cleanup consumes.
    let wake = SpaceSelectWake::new();
    let published = displays();
    let started = Arc::new(AtomicBool::new(false));
    let gate = Arc::clone(&started);
    let mut thread = SelectThread::spawn_with(Box::new(
        move |job: &SelectJob, _state: &mut SelectionState| {
            gate.store(true, Ordering::SeqCst);
            // The shutdown cancel lands mid-flight; the scripted success
            // ignores it and settles terminally with its proof either way.
            std::thread::sleep(Duration::from_millis(200));
            SelectCompletion {
                operation_id: job.claim.operation_id.clone(),
                target_output: job
                    .claim
                    .select_target_output
                    .clone()
                    .map(tiler_core::directional::OutputId),
                result: Ok(effect(1001, 2003)),
                proof: Some(proof(2003)),
                base: job.submitted_at,
                target_workspace: None,
                superseded: false,
                issue_permit: None,
                view_called: false,
                #[cfg(target_os = "macos")]
                detached_view: false,
            }
        },
    ));
    thread
        .submit(SelectJob {
            claim: tap_claim(InputSemanticAction::WorkspaceSelect { index: 0 }, "op-ok"),
            display_index: 0,
            pinned_cgid: 7,
            pinned_uuid: FIX_UUID.to_owned(),
            published_displays: published,
            published_separate: Some(true),
            trailing_enabled: true,
            fixture_gate: None,
            membership: None,
            latch: Arc::new(wake.subscribe()),
            wake: wake.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            submitted_at: Instant::now(),
            issue_permit: None,
        })
        .expect("submits");
    // Shutdown only after the owner took the job inflight so the scripted
    // success (with proof) is what settles — not a pending cancel.
    let t0 = Instant::now();
    while !started.load(Ordering::SeqCst) {
        assert!(t0.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(5));
    }
    thread.request_shutdown();
    let done = drain_block(&thread);
    assert!(done.result.is_ok());
    let mut lifecycle = TrailingLifecycle::new(&[1001, 1002]);
    lifecycle.adopt_created(2001).expect("adopt older append");
    let proof = done.proof.as_ref().expect("success carries the proof");
    lifecycle
        .adopt_created(proof.created)
        .expect("adopt late append");
    assert_eq!(proof.created, 2003);
    let (removable, residue) =
        lifecycle.cleanup_plan(&[1001, 1002, 2001, 2003], 1001, &|sid| Ok(sid == 2003));
    assert_eq!(removable, vec![2003]);
    assert!(
        residue
            .iter()
            .any(|(sid, reason)| *sid == 2001 && reason.contains("occupied")),
        "{residue:?}"
    );
    lifecycle
        .release_removed(2003)
        .expect("release verified removal");
    assert_eq!(lifecycle.owned(), &[2001]);
    reap_block(&mut thread);
}

#[test]
fn controller_shutdown_request_reaps_idle() {
    // Idle shutdown (never selected) reaps trivially without spawning work.
    let mut idle = SelectController::new();
    assert!(!idle.is_busy());
    idle.request_shutdown();
    assert!(idle.is_finished());
    assert_eq!(idle.try_reap(), Some(false));
}

#[cfg(target_os = "macos")]
fn refusing_controller() -> SelectController {
    SelectController::with_test_executor(Box::new(|job, _| SelectCompletion {
        operation_id: job.claim.operation_id.clone(),
        target_output: None,
        target_workspace: None,
        result: Err(crate::workspace_select::SelectFailure {
            reason: "scripted owner refusal".to_owned(),
            setter: tiler_core::world_report::FrameSetter::Refused,
            pre: None,
            post: None,
            baseline: None,
            creation: None,
            attempt_ms: 0,
            superseded: false,
        }),
        proof: None,
        base: job.submitted_at,
        superseded: false,
        issue_permit: job.issue_permit.clone(),
        view_called: false,
        #[cfg(target_os = "macos")]
        detached_view: false,
    }))
}

/// Exercise the real controller and serialized lane without a WindowServer
/// or a main-thread AppKit request from the test worker.
#[cfg(target_os = "macos")]
#[test]
fn controller_submit_poll_refusal_then_resubmit() {
    let wake = SpaceSelectWake::new();
    let published = displays();
    let mut controller = refusing_controller();
    assert!(!controller.is_busy());
    controller
        .submit(
            &tap_claim(InputSemanticAction::WorkspacePrevious, "op-prev"),
            submit_legs(&wake, &published, true),
        )
        .expect("first submits");
    assert!(controller.is_busy());
    let t0 = Instant::now();
    let (completion, _reaped) = loop {
        if let Some(done) = controller.poll() {
            break done;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "controller completion never staged"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(completion.operation_id.as_deref(), Some("op-prev"));
    assert!(
        completion.result.is_err(),
        "terminal owner refusal reaches the controller"
    );
    assert!(completion.proof.is_none());
    assert!(!controller.is_busy());
    controller
        .submit(
            &tap_claim(InputSemanticAction::WorkspacePrevious, "op-prev2"),
            submit_legs(&wake, &published, true),
        )
        .expect("lane free after refusal poll");
}

/// The stored issue permit attaches to the NEXT successful submit
/// only: an early busy error retains it, and the submit that finally
/// queues consumes it (the following submit carries none).
#[cfg(target_os = "macos")]
#[test]
fn issue_permit_attaches_to_next_submit_only_and_survives_early_error() {
    let wake = SpaceSelectWake::new();
    let published = displays();
    let mut controller = refusing_controller();
    let poll_one = |controller: &mut SelectController| {
        let t0 = Instant::now();
        loop {
            if let Some((completion, _reaped)) = controller.poll() {
                break completion;
            }
            assert!(
                t0.elapsed() < Duration::from_secs(5),
                "controller completion never staged"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let permit = |id: u64, op: &str| {
        crate::select_actuator::SelectIssuePermit::new(
            id,
            op.to_owned(),
            tiler_core::directional::OutputId("macos-display-1".to_owned()),
            0,
            None,
        )
    };
    controller.set_issue_permit(Some(permit(5, "op-permit-1")));
    controller
        .submit(
            &tap_claim(InputSemanticAction::WorkspacePrevious, "op-permit-1"),
            submit_legs(&wake, &published, true),
        )
        .expect("first submits");
    // Busy-submit errors before any job queues: the next permit set
    // here must survive that error and attach to the following submit.
    controller.set_issue_permit(Some(permit(6, "op-permit-2")));
    assert!(
        controller
            .submit(
                &tap_claim(InputSemanticAction::WorkspacePrevious, "op-permit-busy"),
                submit_legs(&wake, &published, true),
            )
            .is_err(),
        "busy lane refuses the second submit"
    );
    let first = poll_one(&mut controller);
    assert_eq!(
        first.issue_permit.as_ref().map(|p| p.id()),
        Some(5),
        "first submit carried the first permit"
    );
    controller
        .submit(
            &tap_claim(InputSemanticAction::WorkspacePrevious, "op-permit-2"),
            submit_legs(&wake, &published, true),
        )
        .expect("retained permit attaches to the retry submit");
    let second = poll_one(&mut controller);
    assert_eq!(
        second.issue_permit.as_ref().map(|p| p.id()),
        Some(6),
        "retry submit carried the retained permit"
    );
    controller
        .submit(
            &tap_claim(InputSemanticAction::WorkspacePrevious, "op-permit-3"),
            submit_legs(&wake, &published, true),
        )
        .expect("third submits");
    let third = poll_one(&mut controller);
    assert!(
        third.issue_permit.is_none(),
        "consumed permit is never carried by a later submit"
    );
}

fn geometry(cg_id: u32, uuid: Option<&str>) -> crate::topology::DisplayGeometry {
    crate::topology::DisplayGeometry {
        cg_id,
        uuid: uuid.map(str::to_owned),
        cg_bounds: None,
        visible: None,
        scale: 2.0,
    }
}

fn sls_row(uuid: Option<&str>, spaces: &[u64], current: Option<u64>) -> crate::ffi::SlsDisplayRow {
    crate::ffi::SlsDisplayRow {
        identifier: uuid.map(str::to_owned),
        spaces: spaces.to_vec(),
        current,
    }
}

#[test]
fn multi_indicator_submit_pins_the_exact_clicked_output() {
    let published = crate::runtime_shared::PublishedDisplayInputs {
        displays: vec![
            geometry(7, Some("display-a")),
            geometry(2, Some("display-b")),
        ],
        separate: Some(true),
    };
    // Fresh SLS rows are deliberately shuffled against display order:
    // display A is row 0, so a display-0 pin cannot pass this test.
    let rows = vec![
        sls_row(Some("display-a"), &[11, 12], Some(11)),
        sls_row(Some("display-b"), &[31, 32], Some(31)),
    ];
    let mut claim = tap_claim(
        InputSemanticAction::IndicatorSelectWorkspace {
            output: "macos-display-2".to_owned(),
            workspace: "ws-32".to_owned(),
        },
        "op-indicator",
    );
    claim.select_target_output = Some("macos-display-2".to_owned());
    claim.select_target_workspace = Some("ws-32".to_owned());
    assert_eq!(
        crate::select_owner::multi_indicator_submit_display(&claim, &published, &rows),
        Ok((1, 2, "display-b".to_owned())),
        "the clicked output pins its own fresh row (1), never display 0"
    );
    // The claim's reply-bound target must name the clicked id.
    let mut moved = claim.clone();
    moved.select_target_workspace = Some("ws-other".to_owned());
    assert!(
        crate::select_owner::multi_indicator_submit_display(&moved, &published, &rows).is_err()
    );
    // Unified or unreadable separate-Spaces mode refuses the grouped route.
    let mut unified = published.clone();
    unified.separate = Some(false);
    assert!(crate::select_owner::multi_indicator_submit_display(&claim, &unified, &rows).is_err());
    let mut unknown_mode = published.clone();
    unknown_mode.separate = None;
    assert!(
        crate::select_owner::multi_indicator_submit_display(&claim, &unknown_mode, &rows).is_err()
    );
    // Single-display publications never take this route.
    let single = crate::runtime_shared::PublishedDisplayInputs {
        displays: vec![geometry(2, Some("display-b"))],
        separate: Some(true),
    };
    assert!(crate::select_owner::multi_indicator_submit_display(&claim, &single, &rows).is_err());
    // Duplicate fresh rows for the clicked UUID refuse ambiguity.
    let duplicate_rows = vec![
        sls_row(Some("display-b"), &[31], Some(31)),
        sls_row(Some("display-b"), &[32], Some(32)),
    ];
    assert!(
        crate::select_owner::multi_indicator_submit_display(&claim, &published, &duplicate_rows)
            .is_err()
    );
    // An unknown output or unreadable UUID cannot join.
    let unknown_output = tap_claim(
        InputSemanticAction::IndicatorSelectWorkspace {
            output: "macos-display-3".to_owned(),
            workspace: "ws-32".to_owned(),
        },
        "op-indicator",
    );
    assert!(
        crate::select_owner::multi_indicator_submit_display(&unknown_output, &published, &rows)
            .is_err()
    );
}

#[test]
fn multi_keyboard_submit_pins_the_exact_reply_target_output_on_any_display_count() {
    let published = crate::runtime_shared::PublishedDisplayInputs {
        displays: vec![
            geometry(7, Some("display-a")),
            geometry(2, Some("display-b")),
        ],
        separate: Some(true),
    };
    // Shuffled against display order: display B is fresh row 1, so a
    // positional guess cannot pass.
    let rows = vec![
        sls_row(Some("display-a"), &[11, 12], Some(11)),
        sls_row(Some("display-b"), &[31, 32], Some(31)),
    ];
    // The pure gate admits any count on separate Spaces and has no macOS
    // major input: only separate-Spaces proof matters.
    for count in [1, 2, 3, 4] {
        assert!(
            crate::select_owner::pinned_keyboard_route_allowed(count, Some(true)),
            "{count} separate display(s) admit"
        );
        for separate in [Some(false), None] {
            assert!(
                !crate::select_owner::pinned_keyboard_route_allowed(count, separate),
                "{count}/{separate:?} refuses"
            );
        }
    }
    assert!(!crate::select_owner::pinned_keyboard_route_allowed(
        0,
        Some(true)
    ));
    // Numbered, relative, and previous keyboard shapes pin the exact
    // reply-bound output's own fresh row.
    for action in [
        InputSemanticAction::WorkspaceSelect { index: 2 },
        InputSemanticAction::WorkspaceRelative { prev: true },
        InputSemanticAction::WorkspaceRelative { prev: false },
        InputSemanticAction::WorkspacePrevious,
    ] {
        let mut claim = tap_claim(action.clone(), "op-k");
        claim.select_target_output = Some("macos-display-2".to_owned());
        claim.select_target_workspace = Some("ws-32".to_owned());
        claim.select_native_binding = Some("space-32".to_owned());
        assert_eq!(
            crate::select_owner::multi_keyboard_submit_display(&claim, &published, &rows),
            Ok((1, 2, "display-b".to_owned())),
            "{action:?}"
        );
    }
    let mut claim = tap_claim(InputSemanticAction::WorkspaceSelect { index: 2 }, "op-k");
    claim.select_target_output = Some("macos-display-2".to_owned());
    claim.select_target_workspace = Some("ws-32".to_owned());
    claim.select_native_binding = Some("space-32".to_owned());
    // A creation desire never qualifies, even with a malformed simultaneous
    // binding: Space creation stays single-display.
    let mut created = claim.clone();
    created.select_creation_operation = Some("op-native-1".to_owned());
    assert!(
        crate::select_owner::multi_keyboard_submit_display(&created, &published, &rows)
            .is_err_and(|reason| reason.contains("creation stays single-display")),
        "creation desire never rides the pinned route"
    );
    // A bound trailing index-0 reuse takes the same exact join; the same
    // shape without its binding (or with a creation desire) refuses.
    let mut reuse = tap_claim(InputSemanticAction::WorkspaceSelect { index: 0 }, "op-k");
    reuse.select_target_output = Some("macos-display-2".to_owned());
    reuse.select_target_workspace = Some("ws-32".to_owned());
    reuse.select_native_binding = Some("space-32".to_owned());
    assert_eq!(
        crate::select_owner::multi_keyboard_submit_display(&reuse, &published, &rows),
        Ok((1, 2, "display-b".to_owned())),
        "bound trailing reuse pins its exact output row"
    );
    let mut reuse_created = reuse.clone();
    reuse_created.select_creation_operation = Some("op-native-2".to_owned());
    assert!(
        crate::select_owner::multi_keyboard_submit_display(&reuse_created, &published, &rows)
            .is_err_and(|reason| reason.contains("creation stays single-display"))
    );
    let mut reuse_unbound = reuse.clone();
    reuse_unbound.select_native_binding = None;
    assert!(
        crate::select_owner::multi_keyboard_submit_display(&reuse_unbound, &published, &rows)
            .is_err_and(|reason| reason.contains("existing Space"))
    );
    // Unified or unreadable separate-Spaces mode refuses.
    let mut unified = published.clone();
    unified.separate = Some(false);
    assert!(crate::select_owner::multi_keyboard_submit_display(&claim, &unified, &rows).is_err());
    let mut unknown_mode = published.clone();
    unknown_mode.separate = None;
    assert!(
        crate::select_owner::multi_keyboard_submit_display(&claim, &unknown_mode, &rows).is_err()
    );
    // One display, two displays, and three-plus displays take the same exact
    // join, and fresh SLS rows may be ordered differently from the CG
    // publication: neither position nor publication order is inferred.
    let single = crate::runtime_shared::PublishedDisplayInputs {
        displays: vec![geometry(2, Some("display-b"))],
        separate: Some(true),
    };
    assert_eq!(
        crate::select_owner::multi_keyboard_submit_display(&claim, &single, &rows),
        Ok((1, 2, "display-b".to_owned()))
    );
    let three = crate::runtime_shared::PublishedDisplayInputs {
        displays: vec![
            geometry(3, Some("display-c")),
            geometry(7, Some("display-a")),
            geometry(2, Some("display-b")),
        ],
        separate: Some(true),
    };
    let three_rows = vec![
        sls_row(Some("display-b"), &[31, 32], Some(31)),
        sls_row(Some("display-c"), &[41, 42], Some(41)),
    ];
    let mut third = claim.clone();
    third.select_target_output = Some("macos-display-3".to_owned());
    third.select_target_workspace = Some("ws-42".to_owned());
    third.select_native_binding = Some("space-42".to_owned());
    assert_eq!(
        crate::select_owner::multi_keyboard_submit_display(&third, &three, &three_rows),
        Ok((1, 3, "display-c".to_owned())),
        "the third published display is fresh row 1, never a positional guess"
    );
    // An ambiguous or missing join refuses at every count.
    for (variant, rows) in [
        (&single, rows.clone()),
        (&published, rows.clone()),
        (&three, three_rows.clone()),
    ] {
        let ambiguous = [rows.clone(), rows].concat();
        assert!(
            crate::select_owner::multi_keyboard_submit_display(&claim, variant, &ambiguous)
                .is_err(),
            "a duplicated target row refuses"
        );
        assert!(
            crate::select_owner::multi_keyboard_submit_display(&claim, variant, &[]).is_err(),
            "a missing target row refuses"
        );
    }
    // An unbound trailing select-or-create, indicator rows, and sends never
    // take the keyboard route (creation/cross-output stay closed); a
    // reply-bound trailing reuse is covered above.
    for action in [
        InputSemanticAction::WorkspaceSelect { index: 0 },
        InputSemanticAction::IndicatorSelectWorkspace {
            output: "macos-display-2".to_owned(),
            workspace: "ws-32".to_owned(),
        },
        InputSemanticAction::WorkspaceSend {
            index: 1,
            follow: true,
        },
    ] {
        let mut other = tap_claim(action.clone(), "op-k");
        other.select_target_output = Some("macos-display-2".to_owned());
        other.select_target_workspace = Some("ws-32".to_owned());
        assert!(
            crate::select_owner::multi_keyboard_submit_display(&other, &published, &rows).is_err(),
            "{action:?} refuses the keyboard route"
        );
    }
    // A claim without the reply target output/workspace refuses; an
    // unknown output or duplicate fresh rows refuse ambiguity.
    let mut unbound = claim.clone();
    unbound.select_target_output = None;
    assert!(
        crate::select_owner::multi_keyboard_submit_display(&unbound, &published, &rows).is_err()
    );
    let mut no_binding = claim.clone();
    no_binding.select_native_binding = None;
    assert!(
        crate::select_owner::multi_keyboard_submit_display(&no_binding, &published, &rows,)
            .is_err()
    );
    let mut no_workspace = claim.clone();
    no_workspace.select_target_workspace = None;
    assert!(
        crate::select_owner::multi_keyboard_submit_display(&no_workspace, &published, &rows,)
            .is_err()
    );
    let mut unknown_output = claim.clone();
    unknown_output.select_target_output = Some("macos-display-3".to_owned());
    assert!(
        crate::select_owner::multi_keyboard_submit_display(&unknown_output, &published, &rows,)
            .is_err()
    );
    let duplicate_rows = vec![
        sls_row(Some("display-b"), &[31], Some(31)),
        sls_row(Some("display-b"), &[32], Some(32)),
    ];
    assert!(
        crate::select_owner::multi_keyboard_submit_display(&claim, &published, &duplicate_rows,)
            .is_err()
    );
}

#[test]
fn multi_submit_routes_admit_only_the_exact_redundant_detached_marker() {
    let published = crate::runtime_shared::PublishedDisplayInputs {
        displays: vec![
            geometry(7, Some("display-a")),
            geometry(2, Some("display-b")),
        ],
        separate: Some(true),
    };
    let rows = vec![
        sls_row(Some("display-a"), &[156], Some(156)),
        sls_row(Some("display-b"), &[1, 317, 320, 319], Some(320)),
    ];
    let mut marker = tap_claim(
        InputSemanticAction::WorkspaceSelect { index: 1 },
        "op-marker",
    );
    marker.select_target_output = Some("macos-display-2".to_owned());
    marker.select_detached_enabled = true;
    marker.select_detached_surface = Some(320);
    marker.select_detached_member = Some(crate::runtime_types::DetachedSelectMember {
        window: tiler_core::directional::WindowId("12168_10747".to_owned()),
        generation: 3,
    });
    marker.select_baseline = Some(crate::runtime_types::SelectPhysical::Detached(320));
    let as_indicator = |claim: &crate::runtime_types::ClaimedSelect| {
        let mut claim = claim.clone();
        claim.action = InputSemanticAction::IndicatorSelectWorkspace {
            output: "macos-display-2".to_owned(),
            workspace: "ws-317".to_owned(),
        };
        claim
    };
    // Exactly the core blackboard marker shape is admitted so the drain's
    // own exact redundant refusal is reachable; the pinned row is derived
    // from the reply output exactly like every other keyboard select.
    assert_eq!(
        crate::select_owner::multi_keyboard_submit_display(&marker, &published, &rows),
        Ok((1, 2, "display-b".to_owned()))
    );
    assert_eq!(
        crate::select_owner::multi_indicator_submit_display(
            &as_indicator(&marker),
            &published,
            &rows
        ),
        Ok((1, 2, "display-b".to_owned()))
    );
    // Every deviation leaves the marker shape and keeps the existing
    // workspace-plus-binding requirements (so it refuses here).
    let mut desktop_baseline = marker.clone();
    desktop_baseline.select_baseline = Some(crate::runtime_types::SelectPhysical::Desktop(319));
    let mut wrong_surface = marker.clone();
    wrong_surface.select_detached_surface = Some(321);
    let mut zero_surface = marker.clone();
    zero_surface.select_detached_surface = Some(0);
    let mut no_member = marker.clone();
    no_member.select_detached_member = None;
    let mut disabled = marker.clone();
    disabled.select_detached_enabled = false;
    let mut with_workspace = marker.clone();
    with_workspace.select_target_workspace = Some("ws-319".to_owned());
    let mut with_binding = marker.clone();
    with_binding.select_native_binding = Some("space-319".to_owned());
    let mut creation = marker.clone();
    creation.select_creation_operation = Some("op-create".to_owned());
    let mut trailing = marker.clone();
    trailing.action = InputSemanticAction::WorkspaceSelect { index: 0 };
    let indicator = as_indicator(&marker);
    let mut no_output = marker.clone();
    no_output.select_target_output = None;
    let mut wrong_output = marker.clone();
    wrong_output.select_target_output = Some("macos-display-99".to_owned());
    for (label, claim) in [
        ("desktop baseline", &desktop_baseline),
        ("wrong surface", &wrong_surface),
        ("zero surface", &zero_surface),
        ("missing member", &no_member),
        ("capability off", &disabled),
        ("logical workspace", &with_workspace),
        ("native binding", &with_binding),
        ("creation desire", &creation),
        ("wrong output", &wrong_output),
        ("no output", &no_output),
    ] {
        assert!(
            crate::select_owner::multi_keyboard_submit_display(claim, &published, &rows).is_err(),
            "{label} must refuse"
        );
        assert!(
            crate::select_owner::multi_indicator_submit_display(
                &as_indicator(claim),
                &published,
                &rows
            )
            .is_err(),
            "{label} must refuse indicator too"
        );
    }
    for claim in [&trailing, &indicator] {
        assert!(
            crate::select_owner::multi_keyboard_submit_display(claim, &published, &rows).is_err()
        );
    }
    let mut wrong_clicked_output = as_indicator(&marker);
    wrong_clicked_output.select_target_output = Some("macos-display-7".to_owned());
    assert!(
        crate::select_owner::multi_indicator_submit_display(
            &wrong_clicked_output,
            &published,
            &rows,
        )
        .is_err()
    );
    // The marker shape shares the count-independent separate-Spaces gate:
    // one display through three-plus, never a positional join.
    let mut single_marker = published.clone();
    single_marker.displays = vec![geometry(2, Some("display-b"))];
    let single_rows = vec![sls_row(Some("display-b"), &[1, 317, 320, 319], Some(320))];
    assert_eq!(
        crate::select_owner::multi_keyboard_submit_display(&marker, &single_marker, &single_rows),
        Ok((0, 2, "display-b".to_owned()))
    );
    let mut three_marker = published.clone();
    three_marker.displays = vec![
        geometry(3, Some("display-c")),
        geometry(7, Some("display-a")),
        geometry(2, Some("display-b")),
    ];
    let three_rows = vec![
        sls_row(Some("display-b"), &[1, 317, 320, 319], Some(320)),
        sls_row(Some("display-c"), &[9], Some(9)),
    ];
    assert_eq!(
        crate::select_owner::multi_keyboard_submit_display(&marker, &three_marker, &three_rows),
        Ok((0, 2, "display-b".to_owned())),
        "the marker joins its published output row, not the publication index"
    );
    for (variant, variant_rows) in [(&single_marker, &single_rows), (&three_marker, &three_rows)] {
        let mut unified = (*variant).clone();
        unified.separate = Some(false);
        assert!(
            crate::select_owner::multi_keyboard_submit_display(&marker, &unified, variant_rows)
                .is_err(),
            "unified Spaces refuses the marker at {} displays",
            variant.displays.len()
        );
    }
    let mut unified = published.clone();
    unified.separate = Some(false);
    assert!(crate::select_owner::multi_keyboard_submit_display(&marker, &unified, &rows).is_err());
    assert!(
        crate::select_owner::multi_indicator_submit_display(&indicator, &unified, &rows).is_err()
    );
}

#[test]
fn multi_select_arrival_requires_target_and_untouched_non_targets() {
    use crate::mc_probe::{DisplaySpaces, TopologySnapshot};
    let spaces = |uuid: &str, spaces: &[u64], current: u64| DisplaySpaces {
        identifier: Some(uuid.to_owned()),
        spaces: spaces.to_vec(),
        current: Some(current),
    };
    let pre = TopologySnapshot {
        displays: vec![
            spaces("display-a", &[11, 12], 11),
            spaces("display-b", &[31, 32], 31),
        ],
    };
    let arrived = TopologySnapshot {
        displays: vec![
            spaces("display-a", &[11, 12], 11),
            spaces("display-b", &[31, 32], 32),
        ],
    };
    crate::select_owner::multi_select_arrived(&pre, &arrived, 32, "display-b")
        .expect("target arrived and the other display stayed untouched");
    // The target must actually be current after the direct MC press.
    let not_arrived = TopologySnapshot {
        displays: vec![
            spaces("display-a", &[11, 12], 11),
            spaces("display-b", &[31, 32], 31),
        ],
    };
    assert!(
        crate::select_owner::multi_select_arrived(&pre, &not_arrived, 32, "display-b").is_err()
    );
    // A non-target current move is not a successful pinned select.
    let moved = TopologySnapshot {
        displays: vec![
            spaces("display-a", &[11, 12], 12),
            spaces("display-b", &[31, 32], 32),
        ],
    };
    assert!(crate::select_owner::multi_select_arrived(&pre, &moved, 32, "display-b").is_err());
    // A rehome/membership change is unproven even when the target current
    // matches.
    let rehomed = TopologySnapshot {
        displays: vec![
            spaces("display-a", &[11, 12], 11),
            spaces("display-b", &[31, 32, 40], 32),
        ],
    };
    assert!(crate::select_owner::multi_select_arrived(&pre, &rehomed, 32, "display-b").is_err());
    // The target must belong to the pinned display's pre row.
    assert!(crate::select_owner::multi_select_arrived(&pre, &arrived, 99, "display-b").is_err());
    // A duplicated/vanished display identity is ambiguous.
    let duplicated = TopologySnapshot {
        displays: vec![
            spaces("display-a", &[11, 12], 11),
            spaces("display-b", &[31, 32], 32),
            spaces("display-b", &[31, 32], 32),
        ],
    };
    assert!(crate::select_owner::multi_select_arrived(&pre, &duplicated, 32, "display-b").is_err());
    let vanished = TopologySnapshot {
        displays: vec![spaces("display-a", &[11, 12], 11)],
    };
    assert!(crate::select_owner::multi_select_arrived(&pre, &vanished, 32, "display-b").is_err());
}

// -- Unhomed fullscreen slot submit resolver --------------------------------

fn fullscreen_claim(sid: u64) -> ClaimedSelect {
    use tiler_core::directional::OutputId;
    let output = "macos-display-7";
    let out = OutputId(output.to_owned());
    let destination = crate::runtime_types::detached_ref(out.clone(), sid);
    let mut claim = ClaimedSelect::indicator(
        InputSemanticAction::IndicatorSelectFullscreenSlot {
            output: output.to_owned(),
            surface: format!("fullscreen-{sid}"),
            rendered_generation: "gen-fs".to_owned(),
            rendered_revision: 4,
            rendered_observation_seq: 2,
        },
        sid,
        5,
        9,
    );
    claim.select_target_output = Some(output.to_owned());
    claim.select_baseline = Some(crate::runtime_types::SelectPhysical::Desktop(21));
    claim.select_detached_enabled = true;
    claim.select_detached_surface = crate::runtime_types::detached_sid(&destination);
    claim.select_detached_member = Some(crate::runtime_types::DetachedSelectMember {
        window: tiler_core::directional::WindowId("4242_7".to_owned()),
        generation: 1,
    });
    claim
}

fn fullscreen_published() -> crate::runtime_shared::PublishedDisplayInputs {
    crate::runtime_shared::PublishedDisplayInputs {
        displays: displays(),
        separate: Some(true),
    }
}

fn fullscreen_row(spaces: &[u64], current: u64) -> crate::ffi::SlsDisplayRow {
    crate::ffi::SlsDisplayRow {
        identifier: Some(FIX_UUID.to_owned()),
        spaces: spaces.to_vec(),
        current: Some(current),
    }
}

#[test]
fn detached_fullscreen_submit_pins_the_exact_bound_display() {
    let claim = fullscreen_claim(900);
    let published = fullscreen_published();
    let rows = vec![fullscreen_row(&[21, 900, 22], 21)];
    assert_eq!(
        crate::select_owner::detached_fullscreen_submit_display(&claim, &published, &rows),
        Ok((0, 7, FIX_UUID.to_owned()))
    );
}

#[test]
fn detached_fullscreen_submit_refuses_every_identity_or_scope_gap() {
    let published = fullscreen_published();
    let rows = vec![fullscreen_row(&[21, 900, 22], 21)];

    // The bound destination must name exactly the claimed output/surface.
    let mut wrong_destination = fullscreen_claim(900);
    wrong_destination.select_detached_surface =
        crate::runtime_types::detached_sid(&crate::runtime_types::detached_ref(
            tiler_core::directional::OutputId("macos-display-7".to_owned()),
            901,
        ));
    assert!(
        crate::select_owner::detached_fullscreen_submit_display(
            &wrong_destination,
            &published,
            &rows
        )
        .is_err()
    );
    // No reply-bound detached destination never routes.
    let mut unauthorized = fullscreen_claim(900);
    unauthorized.select_detached_enabled = false;
    assert!(
        crate::select_owner::detached_fullscreen_submit_display(&unauthorized, &published, &rows)
            .is_err()
    );
    // The rendered SID must equal the reply-bound destination SID.
    let mut wrong_sid = fullscreen_claim(900);
    wrong_sid.expected_sid = Some(901);
    assert!(
        crate::select_owner::detached_fullscreen_submit_display(&wrong_sid, &published, &rows)
            .is_err()
    );
    // A non-fullscreen action never takes this route.
    let mut wrong_action = fullscreen_claim(900);
    wrong_action.action = InputSemanticAction::WorkspaceSelect { index: 2 };
    assert!(
        crate::select_owner::detached_fullscreen_submit_display(&wrong_action, &published, &rows)
            .is_err()
    );
    // Separate-Spaces mode must be proven on even for one display.
    let mut no_separate = fullscreen_published();
    no_separate.separate = Some(false);
    assert!(
        crate::select_owner::detached_fullscreen_submit_display(
            &fullscreen_claim(900),
            &no_separate,
            &rows
        )
        .is_err()
    );
    let mut unknown_separate = fullscreen_published();
    unknown_separate.separate = None;
    assert!(
        crate::select_owner::detached_fullscreen_submit_display(
            &fullscreen_claim(900),
            &unknown_separate,
            &rows
        )
        .is_err()
    );
    // The destination must still be exactly one live Space on the joined
    // display.
    for spaces in [vec![21, 22], vec![21, 900, 900, 22]] {
        let exited = vec![fullscreen_row(&spaces, 21)];
        assert!(
            crate::select_owner::detached_fullscreen_submit_display(
                &fullscreen_claim(900),
                &published,
                &exited
            )
            .is_err(),
            "spaces {spaces:?} must refuse"
        );
    }
    // A fresh row whose managed UUID is not the published UUID cannot join.
    let wrong_uuid = vec![crate::ffi::SlsDisplayRow {
        identifier: Some("00000000-0000-0000-0000-000000000000".to_owned()),
        spaces: vec![21, 900, 22],
        current: Some(21),
    }];
    assert!(
        crate::select_owner::detached_fullscreen_submit_display(
            &fullscreen_claim(900),
            &published,
            &wrong_uuid
        )
        .is_err()
    );
    // A published display set that names no matching output refuses too.
    let mut other_display = fullscreen_published();
    other_display.displays[0].cg_id = 8;
    assert!(
        crate::select_owner::detached_fullscreen_submit_display(
            &fullscreen_claim(900),
            &other_display,
            &[fullscreen_row(&[21, 900, 22], 21)]
        )
        .is_err()
    );
}
