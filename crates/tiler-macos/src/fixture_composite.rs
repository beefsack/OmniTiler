#![forbid(unsafe_code)]

//! Signed qualification only. Each invocation exercises one append candidate
//! and leaves Space removal and Desktop 1 restoration to `LiveLeg::finish`.
//! Even a would-post verdict has no gesture capability in this controller.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::composite_readback::{
    AppendProvenance, AxNamespace, COMPOSITE_FRESHNESS_MS, COMPOSITE_MIN_MACOS_MAJOR,
    COMPOSITE_SAMPLE_INTERVAL_MS, CgPresentation, CompositeCandidate, CompositeRefusal,
    ProcessIdentity, composite_would_post, presentation_for_pid,
};
use crate::fixture_leg::{CompositeKind, CompositeLeg};
use crate::live_leg::{FixtureRecord, LegTransport, LiveLeg, LiveLegTransport};
use crate::mc_lifecycle::{await_create_effect, live};
use crate::mc_probe::{ActionBudget, McSurface, TopologySnapshot};

const SAMPLE_INTERVAL: Duration = Duration::from_millis(COMPOSITE_SAMPLE_INTERVAL_MS);
/// Readback bound (2 s): same bound as the Mission Control group poll
/// (`MC_GROUP_POLL_MS`) elsewhere. Expiry stops the sampler / refuses
/// the close proof; it never replays a press.
const READBACK_BOUND: Duration = Duration::from_secs(2);
/// Closed-baseline count: 20 consecutive absent samples at the nominal
/// tick must all read exact absence with unchanged topology before the
/// append is armed, so one transient absent read cannot arm the fence.
const BASELINE_SAMPLES: usize = 20;

#[derive(Clone, Copy)]
struct Route {
    major: u32,
    cgid: u32,
    identity: ProcessIdentity,
}

struct Sample {
    started: Instant,
    completed: Instant,
    topology: Option<TopologySnapshot>,
    ax: AxNamespace,
    cg: CgPresentation,
}

impl Route {
    /// One fresh sample set. Runs on the sampler thread as well as the
    /// leg thread, so every read here must be sampler-safe: SLS topology
    /// snapshot, fresh AX traversal, and the complete CG inventory. No
    /// `NSWorkspace` running-application table read (`running_apps`) may
    /// enter this path; the WindowManager identity is captured once at
    /// preflight on the leg thread and fenced per sample by the single
    /// post-read continuity check below.
    fn sample(self) -> Sample {
        let started = Instant::now();
        let topology = live::fresh_snapshot().ok();
        let ax = live::windowmanager_ax_namespace_traverse(self.identity, self.cgid);
        let cg_list = crate::ffi::cg_window_list_complete();
        // Single post-read identity fence for the joined sample: the AX
        // traversal above stamps the captured identity without checking
        // it, so a PID reused mid-sample would traverse the replacement
        // process. If the captured incarnation no longer resolves now,
        // both sources collapse to unreadable/incomplete and the joint
        // sample refuses.
        let (ax, cg) = if !live::windowmanager_identity_continues(self.identity) {
            (AxNamespace::Unreadable, CgPresentation::Incomplete)
        } else {
            let cg = match cg_list {
                Ok(list) if list.skipped == 0 => presentation_for_pid(
                    self.identity,
                    list.windows.iter().map(|w| (w.pid, w.layer)),
                ),
                _ => CgPresentation::Incomplete,
            };
            (ax, cg)
        };
        Sample {
            started,
            completed: Instant::now(),
            topology,
            ax,
            cg,
        }
    }
}

fn milliseconds(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos().div_ceil(1_000_000)).unwrap_or(u64::MAX)
}

impl Sample {
    fn age(&self, decision: Instant) -> u64 {
        milliseconds(decision.duration_since(self.started))
    }

    fn verdict(
        &self,
        route: Route,
        pressed: Instant,
        candidate: &CompositeCandidate,
        decision: Instant,
    ) -> Result<(), CompositeRefusal> {
        let started = self
            .started
            .checked_duration_since(pressed)
            .ok_or(CompositeRefusal::SampleOrder)?;
        let start_ms = milliseconds(started);
        composite_would_post(
            Some(route.major),
            candidate,
            &self.ax,
            &self.cg,
            self.topology
                .as_ref()
                .ok_or(CompositeRefusal::TopologyDrift)?,
            start_ms,
            start_ms + self.age(decision),
        )
    }
}

fn verdict_token(verdict: Result<(), CompositeRefusal>) -> &'static str {
    verdict.map_or_else(CompositeRefusal::reason, |()| "would-post")
}

fn readback_error(stage: &str, error: impl std::fmt::Display, evidence: Value) -> (i32, String) {
    (1, json!({"proof": "CompositeReadback", "stage": stage, "error": error.to_string(), "evidence": evidence, "posts": 0}).to_string())
}

/// A sent add retains its exact SID before reporting close failure or any
/// later proof deficit. If no tail ever settles, report the observed row
/// and leave ambiguous resources alone; neither the press nor removal is
/// replayed by this arm.
fn append(
    leg: &mut LiveLeg<LiveLegTransport>,
    route: Route,
    pin: &crate::fixture_shared::DisplayPin,
    before: &TopologySnapshot,
    on_press: impl FnOnce(&mut LiveLeg<LiveLegTransport>, Instant),
) -> Result<u64, String> {
    let (_, count) =
        crate::mc_lifecycle::display_cgid_of_pinned(before, pin.row, pin.cg_id, &pin.uuid)
            .map_err(|error| error.to_string())?;
    if count >= 9 {
        return Err(
            "append requires a free Desktop ordinal through 9 on the pinned display".to_owned(),
        );
    }
    if !live::windowmanager_identity_continues(route.identity) {
        return Err("WindowManager identity changed before append".to_owned());
    }
    let mut pressed_pid = None;
    // One-leg 45 s budget: `ActionBudget` holds back a 15 s cleanup
    // reserve, leaving a 30 s main-phase window for this append leg;
    // expiry refuses before dispatch. Same shape as the shared fixture add.
    let outcome = live::fixture_add_space_observed(
        before,
        pin.row,
        pin.cg_id,
        &pin.uuid,
        route.identity,
        &mut ActionBudget::new(45),
        |pid| {
            pressed_pid = Some(pid);
            on_press(leg, Instant::now());
        },
    )
    .map_err(|error| error.to_string())?;
    let (_, sid) = await_create_effect(before, pin.row)
        .or_else(|| await_create_effect(before, pin.row))
        .ok_or_else(|| format!("accepted AX add press, but exact tail never settled; current topology {:?}; no guessed ownership", live::fresh_snapshot().ok()))?;
    // Ownership is recorded before any later failure below (close
    // shortfall or identity change), so teardown removes exactly the
    // accepted append on the pinned row.
    leg.note_owned_space(pin.row, sid);
    if let Some(error) = outcome.close_error {
        return Err(format!(
            "append tracked; Mission Control close unproven: {error}"
        ));
    }
    if pressed_pid != Some(route.identity.pid)
        || !live::windowmanager_identity_continues(route.identity)
    {
        return Err("append tracked; WindowManager identity changed at press".to_owned());
    }
    Ok(sid)
}

fn close_unrelated(
    leg: &mut LiveLeg<LiveLegTransport>,
    fixture: &FixtureRecord,
    route: Route,
    wid: u32,
) -> Result<Sample, String> {
    use crate::fixture_post::{FixtureTransport, LiveTransport};
    LiveTransport.session_gates()?;
    let identity =
        crate::ffi::ns_app_identity_for_pid(i32::try_from(fixture.pid).map_err(|e| e.to_string())?);
    if identity.exe.as_deref() != Some(&fixture.exe)
        || identity.launch_date.as_deref() != Some(&fixture.launch)
    {
        return Err("unrelated fixture lifetime changed before close".to_owned());
    }
    let open = route.sample();
    if open.ax
        != (AxNamespace::Present {
            identity: route.identity,
        })
    {
        return Err(format!(
            "no exact open WindowManager tree before unrelated close ({})",
            open.ax.token()
        ));
    }
    let owner = (fixture.pid, wid);
    let inventory = crate::ffi::cg_window_list_complete()?;
    if inventory.skipped != 0 || !inventory.windows.iter().any(|w| (w.pid, w.wid) == owner) {
        return Err("unrelated window no longer joins the signed fixture PID".to_owned());
    }
    leg.transport_mut()
        .close_fixture_window("d2-close", fixture.pid, wid)?;
    let deadline = Instant::now() + READBACK_BOUND;
    loop {
        if crate::ffi::cg_window_list_complete().is_ok_and(|list| {
            list.skipped == 0 && !list.windows.iter().any(|w| (w.pid, w.wid) == owner)
        }) {
            leg.forget_owned_window("d2-close");
            return Ok(route.sample());
        }
        if Instant::now() >= deadline {
            return Err(
                "owned fixture close accepted but exact CG disappearance unproved".to_owned(),
            );
        }
        thread::sleep(SAMPLE_INTERVAL);
    }
}

fn run_trial(
    leg: &mut LiveLeg<LiveLegTransport>,
    mode: CompositeLeg,
    route: Route,
    pin: &crate::fixture_shared::DisplayPin,
    expected: &TopologySnapshot,
    fixture_window: Option<(&FixtureRecord, u32)>,
) -> Result<Value, (i32, String)> {
    let before =
        live::fresh_snapshot().map_err(|e| readback_error("pre-append", e, Value::Null))?;
    // Never adopt unplanned drift: the trial-entry topology must equal
    // the fenced baseline exactly, or that baseline plus precisely the
    // staged unrelated-close owned append (current on the pinned row,
    // siblings unchanged) when that branch staged one.
    if before != *expected {
        return Err(readback_error(
            "pre-append",
            "trial-entry topology does not exactly match the fenced baseline; refusing unplanned drift",
            json!({
                "expected": expected.ordered_layouts(),
                "observed": before.ordered_layouts(),
            }),
        ));
    }
    let source_sid = before.displays[pin.row]
        .current
        .ok_or_else(|| readback_error("pre-append", "current source unavailable", Value::Null))?;
    let stop = Arc::new(AtomicBool::new(false));
    let mut capture = None;
    let mut unrelated = None;
    let created = append(leg, route, pin, &before, |leg, pressed| {
        let stop = Arc::clone(&stop);
        capture = Some((
            pressed,
            thread::spawn(move || {
                let mut samples = Vec::new();
                while !stop.load(Ordering::Relaxed) && pressed.elapsed() < READBACK_BOUND {
                    samples.push(route.sample());
                    thread::sleep(SAMPLE_INTERVAL);
                }
                samples
            }),
        ));
        // The initial add press leaves Mission Control displayed until
        // this hook returns. Do not replace that causal context with a reopen.
        unrelated = fixture_window.map(|(fixture, wid)| close_unrelated(leg, fixture, route, wid));
    });
    stop.store(true, Ordering::Relaxed);
    let captured = capture.map(|(pressed, worker)| worker.join().map(|samples| (pressed, samples)));
    let sid = created.map_err(|e| readback_error("append", e, Value::Null))?;
    let (pressed, mut samples) = captured
        .and_then(Result::ok)
        .ok_or_else(|| readback_error("sample", "append sampler unavailable", Value::Null))?;
    let candidate = CompositeCandidate {
        provenance: AppendProvenance {
            surface: McSurface::WindowManager,
            identity: route.identity,
        },
        display: pin.row,
        source_sid,
        appended_sid: sid,
        original: before,
        first_sample_ms: 0,
    };
    let fresh = route.sample();
    let decision = Instant::now();
    let initial = fresh.verdict(route, pressed, &candidate, decision);
    let first_would_post = samples.iter().chain([&fresh]).find_map(|s| {
        s.verdict(route, pressed, &candidate, s.completed)
            .is_ok()
            .then(|| milliseconds(s.completed.duration_since(pressed)))
    });
    samples.push(fresh);
    let mut report = json!({
        "proof": "CompositeReadback", "posts": 0, "samples": samples.len(),
        "display_row": pin.row, "secondary_target": mode.secondary,
        "transient_cg_present_refusals": samples.iter().filter(|s| s.verdict(route, pressed, &candidate, s.completed) == Err(CompositeRefusal::CgPresent)).count(),
        "first_would_post_after_press_ms": first_would_post, "fresh_verdict": verdict_token(initial),
        "fresh_sample_to_decision_ms": samples.last().map(|s| s.age(decision)),
        "freshness_limit_ms": COMPOSITE_FRESHNESS_MS,
    });
    if let Err(reason) = initial {
        return Err(readback_error("post-append", reason.reason(), report));
    }
    match mode.kind {
        CompositeKind::Normal => return Ok(report),
        CompositeKind::UnexpectedRow => {
            let row = live::fresh_snapshot()
                .map_err(|e| readback_error("unexpected-row", e, report.clone()))?;
            append(leg, route, pin, &row, |_, _| {})
                .map_err(|e| readback_error("unexpected-row", e, report.clone()))?;
        }
        CompositeKind::Reopen => {
            if !live::mc_open().map_err(|e| readback_error("reopen", e, report.clone()))? {
                return Err(readback_error("reopen", "did not own the reopen", report));
            }
            report["reopen_after_closed_proof_ms"] = json!(milliseconds(decision.elapsed()));
        }
        CompositeKind::UnrelatedClose => {}
    }
    let (negative, checked_at) = if matches!(mode.kind, CompositeKind::UnrelatedClose) {
        let negative = unrelated
            .ok_or_else(|| {
                readback_error(
                    "unrelated-close",
                    "no owned window for stimulus",
                    report.clone(),
                )
            })?
            .map_err(|e| readback_error("unrelated-close", e, report.clone()))?;
        let checked_at = negative.completed;
        report["owned_window_closed_and_cg_absent"] = json!(true);
        (negative, checked_at)
    } else {
        (route.sample(), Instant::now())
    };
    let refusal = negative.verdict(route, pressed, &candidate, checked_at);
    report["negative_verdict"] = json!(verdict_token(refusal));
    report["negative_sample_to_decision_ms"] = json!(negative.age(checked_at));
    if matches!(mode.kind, CompositeKind::Reopen) {
        live::mc_close().map_err(|e| readback_error("reopen-cleanup", e, report.clone()))?;
    }
    let expected_refusal = match mode.kind {
        CompositeKind::UnexpectedRow => CompositeRefusal::TopologyDrift,
        _ => CompositeRefusal::AxPresent,
    };
    if refusal != Err(expected_refusal) {
        return Err(readback_error(
            "negative",
            expected_refusal.reason(),
            report,
        ));
    }
    Ok(report)
}

pub(crate) fn run(
    leg: &mut LiveLeg<LiveLegTransport>,
    mode: CompositeLeg,
    fixture: &FixtureRecord,
    nonce: &str,
) -> Result<Value, (i32, String)> {
    let setup = |error: String| readback_error("preflight", error, Value::Null);
    let major = crate::ffi::macos_major()
        .filter(|&major| major >= COMPOSITE_MIN_MACOS_MAJOR)
        .ok_or_else(|| setup("requires macOS 27+".to_owned()))?;
    let rows = crate::ffi::sls_display_rows().map_err(setup)?;
    let initial = TopologySnapshot::from_rows(&rows);
    let pin =
        crate::fixture_shared::bind_composite_display(&rows, mode.secondary).map_err(setup)?;
    let identity = live::fixture_windowmanager_identity().map_err(|e| setup(e.to_string()))?;
    let route = Route {
        major,
        cgid: pin.cg_id,
        identity,
    };
    let baseline_start = Instant::now();
    for index in 0..BASELINE_SAMPLES {
        let sample = route.sample();
        if sample.ax
            != (AxNamespace::Absent {
                identity: route.identity,
            })
            || sample.cg
                != (CgPresentation::Absent {
                    identity: route.identity,
                })
            || sample.topology.as_ref() != Some(&initial)
        {
            return Err(readback_error(
                "closed-baseline",
                "expected exact WindowManager AX and global CG absence with unchanged topology",
                json!({"samples": index + 1, "ax": sample.ax.token(), "cg": sample.cg.token()}),
            ));
        }
        if index + 1 < BASELINE_SAMPLES {
            thread::sleep(SAMPLE_INTERVAL);
        }
    }
    let baseline_ms = milliseconds(baseline_start.elapsed());
    leg.prove_return_on(pin.row)?;
    // `prove_return_on` restores the leg-begin baseline, which may
    // predate this preflight: immediately re-fence the exact preflight
    // topology and never adopt any drift it left behind.
    let after_return = live::fresh_snapshot().map_err(|e| setup(e.to_string()))?;
    if after_return != initial {
        return Err(readback_error(
            "preflight",
            "return proof did not restore the exact preflight topology; refusing unplanned baseline drift",
            json!({
                "expected": initial.ordered_layouts(),
                "observed": after_return.ordered_layouts(),
            }),
        ));
    }
    let mut expected = initial;
    let owned_window = if matches!(mode.kind, CompositeKind::UnrelatedClose) {
        let owned = crate::fixture_owned_space::append_post_only_owned_space_on(leg, pin.row)?;
        // The staging append on the pinned row is the only permitted
        // deviation from the baseline; all sibling rows must stay exact.
        let row = &mut expected.displays[pin.row];
        row.spaces.push(owned.sid);
        row.current = Some(owned.sid);
        let joined = crate::fixture_leg::spawn_join_owned_windows(
            leg,
            fixture.pid,
            &fixture.socket_path,
            nonce,
            &["d2-close".to_owned()],
        )
        .map_err(setup)?;
        let [(_, wid)] = joined.as_slice() else {
            return Err(setup(
                "expected exactly one joined unrelated fixture window".to_owned(),
            ));
        };
        crate::fixture_owned_space::await_window_on_owned_space(
            *wid,
            owned.sid,
            "CompositeReadback unrelated fixture",
            2_000,
        )
        .map_err(setup)?;
        Some((fixture, *wid))
    } else {
        None
    };
    let mut report = run_trial(leg, mode, route, &pin, &expected, owned_window)?;
    report["closed_baseline"] =
        json!({"samples": BASELINE_SAMPLES, "all_absent": true, "duration_ms": baseline_ms});
    Ok(report)
}
