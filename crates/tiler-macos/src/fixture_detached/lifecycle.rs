//! Fullscreen exit and recovery for the detached fullscreen fixture.
//!
//! A retired surface is accepted only after the positive windowed-exit
//! proof; a continued surface is Fallback restoration evidence and still
//! fails the run. Every recovery Mission Control step runs only after the
//! exact product absence is proved, and only from a staged current that the
//! exact member map accepts.

use std::path::Path;

use serde_json::{Value, json};

use crate::ffi::{self, SlsSpaceType};
use crate::fixture_post::{FixtureDriver, LiveTransport};
use crate::live_leg::{FixtureFullscreenExit, LiveLeg, LiveLegTransport};
use crate::mc_probe::TopologySnapshot;
use crate::space_probe::NativeSpaces;

use super::Prepared;
use super::native::*;
use crate::fixture_shared::*;

/// The exact window/Space that proves a pinned recovery source, or the
/// proved-empty fixture-owned trailing target (which carries no window).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PinnedRecovery {
    Window { wid: u32, space: u64 },
    Empty,
}

impl PinnedRecovery {
    pub(super) const fn member(self) -> Option<(u32, u64)> {
        match self {
            Self::Window { wid, space } => Some((wid, space)),
            Self::Empty => None,
        }
    }
}

/// Pure pinned-source oracle for a recovery Mission Control switch. Only the
/// exact staged currents are accepted: the detached surface, home, away, and
/// the staged trailing target. `w0`/`w1`/`w3` carry each window's actual
/// singleton Space so a moved or unreadable member fails closed instead of
/// proving the wrong source.
#[allow(clippy::too_many_arguments)] // one ordered source input per owned window
pub(super) fn pinned_recovery(
    current: Option<u64>,
    surface: u64,
    home: u64,
    away: u64,
    pin_target: Option<u64>,
    w0: (u32, u64),
    w1: (u32, u64),
    w3: Option<(u32, u64)>,
) -> Result<PinnedRecovery, String> {
    let window = |(wid, space): (u32, u64), expected: u64, label: &str| {
        if space == expected {
            Ok(PinnedRecovery::Window { wid, space })
        } else {
            Err(format!(
                "{label} window is on Space {space}, not its exact current {expected}"
            ))
        }
    };
    match current {
        Some(sid) if sid == surface => window(w0, surface, "surface"),
        Some(sid) if sid == home => {
            if w0.1 == home {
                Ok(PinnedRecovery::Window {
                    wid: w0.0,
                    space: home,
                })
            } else {
                // w0 remains the detached member on the surface; w3 is the
                // only window on home.
                match w3 {
                    Some((wid, space)) if space == home => {
                        Ok(PinnedRecovery::Window { wid, space })
                    }
                    _ => Err("home current has no exact member window".to_owned()),
                }
            }
        }
        Some(sid) if sid == away => window(w1, away, "away"),
        Some(sid) if Some(sid) == pin_target => Ok(PinnedRecovery::Empty),
        Some(sid) => Err(format!(
            "pinned current {sid} is not a fixture-owned recovery Space"
        )),
        None => Err("pinned current is unreadable; refusing recovery".to_owned()),
    }
}

pub(super) fn resolve_pinned_recovery(
    setup: &Prepared,
    current: Option<u64>,
    surface: u64,
) -> Result<PinnedRecovery, String> {
    let w0 = (setup.w0.1, singleton_window_space(setup.w0.1)?);
    let w1 = (setup.w1.1, singleton_window_space(setup.w1.1)?);
    let w3: Option<(u32, u64)> = match &setup.trail {
        Some(trail) => Some((trail.w3.1, singleton_window_space(trail.w3.1)?)),
        None => None,
    };
    pinned_recovery(
        current,
        surface,
        setup.home,
        setup.away,
        setup.trail.as_ref().map(|trail| trail.pin_target),
        w0,
        w1,
        w3,
    )
}

/// The sibling's recovery state: already on the restore target, or on one of
/// the two staged trailing currents and therefore needing one exact switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OtherRecovery {
    InPlace,
    Switch,
}

pub(super) fn other_recovery(
    current: Option<u64>,
    target: u64,
    staged_source: u64,
    staged_target: u64,
) -> Result<OtherRecovery, String> {
    match current {
        Some(current) if current == target => Ok(OtherRecovery::InPlace),
        Some(current) if current == staged_source || current == staged_target => {
            Ok(OtherRecovery::Switch)
        }
        Some(current) => Err(format!(
            "other current {current} is neither the restore target nor a staged current"
        )),
        None => Err("other display current is unreadable; refusing recovery".to_owned()),
    }
}

/// Every non-pinned display must still match the captured baseline identity
/// and ordered rows before any recovery Mission Control step. Its current may
/// legitimately be the staged empty target, which `other_recovery` decides.
pub(super) fn foreign_topology_holds(
    setup: &Prepared,
    now: &TopologySnapshot,
) -> Result<(), String> {
    if now.displays.len() != setup.other.displays.len() {
        return Err("display count changed; refusing recovery".to_owned());
    }
    for (index, (row, base)) in now.displays.iter().zip(&setup.other.displays).enumerate() {
        if index != setup.pin.row
            && (row.identifier != base.identifier || row.spaces != base.spaces)
        {
            return Err(format!(
                "foreign display {index} topology changed; refusing recovery"
            ));
        }
    }
    Ok(())
}

/// Every original display current must be exact before a Fallback handoff.
pub(super) fn baseline_currents_hold(
    baseline: &[(usize, u64)],
    now: &TopologySnapshot,
) -> Result<(), String> {
    if now.displays.len() != baseline.len() {
        return Err("display count changed; baseline currents unproved".to_owned());
    }
    for (index, current) in baseline {
        if now.displays.get(*index).and_then(|row| row.current) != Some(*current) {
            return Err(format!(
                "display {index} current is not the pre-leg baseline"
            ));
        }
    }
    Ok(())
}

/// Restore the staged sibling to `target`: the staged source for a Retired
/// handoff, the original pre-leg current for Fallback. Only the exact target
/// and the two staged currents are accepted. The pinned display must already
/// be a user Desktop and product absence is re-proved before Mission Control.
pub(super) fn restore_other_current(
    leg: &mut LiveLeg<LiveLegTransport>,
    setup: &Prepared,
    recovery: &mut RecoveryGate,
    target: u64,
) -> Result<(), String> {
    let Some(trail) = &setup.trail else {
        return Ok(());
    };
    let now = snapshot()?;
    foreign_topology_holds(setup, &now)?;
    let row = now
        .displays
        .get(setup.other_pin.row)
        .ok_or("other display absent")?;
    if other_recovery(row.current, target, trail.other_source, trail.other_target)?
        == OtherRecovery::Switch
    {
        let pinned = now
            .displays
            .get(setup.pin.row)
            .and_then(|row| row.current)
            .ok_or("pinned current unreadable; refusing sibling recovery")?;
        if ffi::sls_space_type(pinned).map_err(|e| e.to_string())? != SlsSpaceType::User {
            return Err(
                "pinned current is not a user Desktop; refusing sibling recovery".to_owned(),
            );
        }
        recovery.ensure(leg)?;
        goto(WaitMode::Recovery, &setup.other_pin, target, &now, None)?;
    }
    if snapshot()?
        .displays
        .get(setup.other_pin.row)
        .and_then(|row| row.current)
        != Some(target)
    {
        return Err("other display did not return to the restore target".to_owned());
    }
    Ok(())
}

pub(super) fn prove_baseline(
    leg: &mut LiveLeg<LiveLegTransport>,
    setup: &Prepared,
    pid: u32,
    sid: u64,
    recovery: &mut RecoveryGate,
) -> Result<(), String> {
    // Fallback hands teardown currents that must equal the pre-leg baseline,
    // not the staged fixture currents.
    let baseline: Vec<(usize, u64)> = leg
        .baseline()
        .native
        .displays
        .iter()
        .map(|row| (row.index, row.current))
        .collect();
    let now = snapshot()?;
    foreign_topology_holds(setup, &now)?;
    let current = now.displays.get(setup.pin.row).and_then(|row| row.current);
    if current != Some(setup.starting) {
        if current == Some(sid)
            && !crate::space_synthetic_gate::detached_surface_exact(sid, pid, setup.w0.1)?
        {
            return Err("baseline fallback: current fullscreen owner is unproved".to_owned());
        }
        let source = resolve_pinned_recovery(setup, current, sid)?;
        recovery.ensure(leg)?;
        goto(
            WaitMode::Recovery,
            &setup.pin,
            setup.starting,
            &now,
            source.member(),
        )?;
    }
    if setup.trail.is_none() {
        baseline_currents_hold(&baseline, &snapshot()?)?;
        return Ok(());
    }
    let original = baseline
        .iter()
        .find(|(index, _)| *index == setup.other_pin.row)
        .map(|(_, current)| *current)
        .ok_or("baseline lacks the other display current")?;
    // The pinned row is a user Desktop now, so the sibling takes at most one
    // ordinary switch back to its original pre-leg current.
    restore_other_current(leg, setup, recovery, original)?;
    baseline_currents_hold(&baseline, &snapshot()?)
}

/// Retired-route exit proof: wait for the pinned windowed retirement, restore
/// the sibling to the staged source that route proves, then re-prove the full
/// bracketed exit. Ordering matters: the ordinary sibling switch cannot run
/// while the detached surface is the pinned current.
pub(super) fn await_windowed_exit(
    leg: &mut LiveLeg<LiveLegTransport>,
    setup: &Prepared,
    pid: u32,
    sid: u64,
    recovery: &mut RecoveryGate,
) -> Result<AxMember, String> {
    await_exit_proof("windowed exit", EXIT_WAIT_MS, || {
        windowed_exit_member(setup, pid, sid, ExitScope::Pinned)
    })?;
    if let Some(trail) = &setup.trail {
        restore_other_current(leg, setup, recovery, trail.other_source)?;
    }
    await_exit_proof("windowed exit", EXIT_WAIT_MS, || {
        windowed_exit_member(setup, pid, sid, ExitScope::Full)
    })
}

pub(super) fn exit_fallback(
    leg: &mut LiveLeg<LiveLegTransport>,
    setup: &Prepared,
    pid: u32,
    sid: u64,
    recovery: &mut RecoveryGate,
) -> Result<(&'static str, bool), String> {
    let proved_windowed = || match windowed_exit_member(setup, pid, sid, ExitScope::Full) {
        Ok(Some(_)) => Ok(true),
        Ok(None) => Ok(false),
        Err(error) => Err(error),
    };
    if !snapshot()?.all_sids().contains(&sid) {
        return match await_windowed_exit(leg, setup, pid, sid, recovery) {
            Ok(_) => {
                leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Retired);
                Ok(("retired", false))
            }
            Err(error) => {
                let note = format!("surface retired without a proved windowed member: {error}");
                leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Unsafe(note.clone()));
                Err(note)
            }
        };
    }
    if let Err(error) = prove_baseline(leg, setup, pid, sid, recovery) {
        leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Unsafe(error.clone()));
        return Err(error);
    }
    let outcome = if !snapshot()?.all_sids().contains(&sid) {
        match proved_windowed() {
            Ok(true) => ("retired", false),
            Ok(false) | Err(_) => {
                let error = "surface retired without a proved windowed member".to_owned();
                leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Unsafe(error.clone()));
                return Err(error);
            }
        }
    } else {
        ("fallback", true)
    };
    leg.note_fixture_fullscreen_exit(if outcome.0 == "retired" {
        FixtureFullscreenExit::Retired
    } else {
        FixtureFullscreenExit::Fallback
    });
    Ok(outcome)
}

/// Prove the exact surface is current (returning to it when the measured legs
/// left an owned Desktop current) after the product is quiesced, then request
/// windowed mode. Retirement requires the positive windowed-exit proof; a
/// continued surface is only Fallback after the exact starting Desktop and
/// every display current are proved. Anything else is Unsafe and holds
/// teardown. No recovery Mission Control step runs without proved product
/// absence.
pub(super) fn exit_detached(
    leg: &mut LiveLeg<LiveLegTransport>,
    driver: &FixtureDriver<'_, LiveTransport>,
    setup: &Prepared,
    pid: u32,
    sid: u64,
    recovery: &mut RecoveryGate,
) -> Result<(&'static str, bool), String> {
    let now = snapshot()?;
    if !now.all_sids().contains(&sid) {
        return match await_windowed_exit(leg, setup, pid, sid, recovery) {
            Ok(_) => {
                leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Retired);
                Ok(("retired", false))
            }
            Err(error) => {
                let note = format!("surface retired without a proved windowed member: {error}");
                leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Unsafe(note.clone()));
                Err(note)
            }
        };
    }
    let current = now.displays.get(setup.pin.row).and_then(|row| row.current);
    let w0_on_sid = || -> Result<bool, String> {
        Ok(ffi::sls_spaces_for_window(setup.w0.1)
            .map_err(|e| e.to_string())?
            .as_slice()
            == [sid].as_slice())
    };
    let mut exact = current == Some(sid) && w0_on_sid()?;
    if !exact
        && foreign_topology_holds(setup, &now).is_ok()
        && let Ok(source) = resolve_pinned_recovery(setup, current, sid)
        && recovery.ensure(leg).is_ok()
        && goto(WaitMode::Recovery, &setup.pin, sid, &now, source.member()).is_ok()
    {
        exact = snapshot()?
            .displays
            .get(setup.pin.row)
            .and_then(|row| row.current)
            == Some(sid)
            && w0_on_sid()?;
    }
    if !exact {
        return exit_fallback(leg, setup, pid, sid, recovery);
    }
    if let Err(error) = driver.set_probe_fullscreen(&setup.w0, false) {
        eprintln!("detached-fullscreen windowed request refused: {error}");
    }
    match await_windowed_exit(leg, setup, pid, sid, recovery) {
        Ok(_) => {
            leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Retired);
            Ok(("retired", false))
        }
        Err(error) => {
            if snapshot()?.all_sids().contains(&sid) {
                exit_fallback(leg, setup, pid, sid, recovery)
            } else {
                let note = format!("surface retired without a proved windowed member: {error}");
                leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Unsafe(note.clone()));
                Err(note)
            }
        }
    }
}

/// Quiesce, audit, retire, and prove restoration for one finished run,
/// writing every acceptance field into `report`. `measured` carries the
/// leg/trailing result so teardown always runs even when a proof failed.
#[allow(clippy::too_many_arguments)] // one completed-proof input each
pub(super) fn finish(
    leg: &mut LiveLeg<LiveLegTransport>,
    driver: &FixtureDriver<'_, LiveTransport>,
    pid: u32,
    setup: &Prepared,
    product_dir: &Path,
    stderr: &Path,
    audit_start: u64,
    requested: bool,
    sid: Option<u64>,
    phases: &mut Phases,
    report: &mut Value,
    measured: Result<(), String>,
) -> Result<(), (i32, String)> {
    let mut recovery = RecoveryGate::new();
    macro_rules! refuse {
        ($value:expr) => {{
            report["product_absence"] = recovery.evidence();
            report["error"] = json!($value);
            report["phases"] = phases.value();
            return Err((1, report.to_string()));
        }};
    }
    let mut failure = match measured {
        Ok(()) => None,
        Err(error) => {
            report["error"] = json!(error);
            // Keep an explicit stop boundary before any recovery effect so
            // the failed leg's elapsed evidence ends at the stop, not after
            // recovery.
            if let Err(phase_error) = phases.mark("stop-boundary") {
                report["phase_error"] = json!(phase_error);
            }
            Some(error)
        }
    };
    // E2: one quiesce of the exact product on both success and failure
    // paths, before the EOF audit and before any exit effect. The gate caches
    // this independent absence proof; a refusal blocks every later recovery
    // Mission Control step.
    let quiesced = recovery.attempt(|| leg.quiesce_detached_product());
    if let Err(phase_error) = phases.mark("quiesce")
        && failure.is_none()
    {
        report["error"] = json!(phase_error);
        failure = Some(phase_error);
    }
    // A requested entry is audited through EOF even when a leg failed: the
    // original error is kept, and any surfaced write is recorded without
    // overwriting it.
    let mut audit_failure = None;
    if requested {
        match read_stderr(stderr) {
            Ok(full) => {
                let terminal = read_terminal(product_dir);
                let scan = if !quiesced {
                    Err(match recovery.failure() {
                        Some(error) => format!("product quiesce failed: {error}"),
                        None => "product absence unproved; no EOF audit".to_owned(),
                    })
                } else if (full.len() as u64) < audit_start {
                    Err("product stderr shrank before the EOF audit".to_owned())
                } else if !full.ends_with('\n') {
                    Err("product stderr ends in an incomplete record".to_owned())
                } else {
                    // `audit_start` is a complete-line boundary, so the span
                    // begins on a record and runs to EOF after quiesce.
                    full.get(audit_start as usize..)
                        .ok_or_else(|| {
                            "product stderr audit start is not a char boundary".to_owned()
                        })
                        .and_then(|span| scan_writes(span, pid, setup.w0.1))
                };
                match (scan, terminal) {
                    (Ok(audit), Ok(terminal)) => {
                        let warning = (audit.fenced > 0).then(|| {
                            format!("{} fenced-no-call record(s) name the member", audit.fenced)
                        });
                        report["no_member_writes"] = json!({
                            "proved": true,
                            "span_start": audit_start,
                            "span_end": full.len(),
                            "span_bytes": full.len() as u64 - audit_start,
                            "member_records": audit.records,
                            "fenced_no_calls": audit.fenced,
                            "fenced_kinds": audit.kinds,
                            "terminal": {
                                "shutdown_clean": terminal.get("shutdown_clean").cloned(),
                                "workers_failed": terminal.get("workers_failed").cloned(),
                            },
                            "warning": warning,
                        });
                    }
                    (scan, terminal) => {
                        let error = match (scan.err(), terminal.err()) {
                            (Some(scan), Some(terminal)) => format!(
                                "write audit failed ({scan}); terminal evidence failed ({terminal})"
                            ),
                            (Some(scan), None) => scan,
                            (None, Some(terminal)) => terminal,
                            (None, None) => "write audit failed".to_owned(),
                        };
                        report["no_member_writes"] = json!({
                            "proved": false, "error": error,
                            "span_start": audit_start, "span_end": full.len(),
                        });
                        audit_failure = Some(error);
                    }
                }
            }
            Err(error) => {
                report["no_member_writes"] =
                    json!({"proved": false, "error": error, "span_start": audit_start});
                audit_failure = Some(error);
            }
        }
    }
    if let Some(error) = audit_failure
        && failure.is_none()
    {
        // The audit is acceptance evidence: on an otherwise passing run a
        // missing/truncated/written audit fails the run. The quiesce mark
        // above is the stop boundary; a leg failure already marked its own.
        report["error"] = json!(error);
        failure = Some(error);
    }
    // E2: a windowed-exit request is safe only after the product's absence
    // is proved. Otherwise leave the Unsafe receipt from the entry request
    // in force and let the controller-owned exact teardown handle the
    // residual; never ask a possibly live product's fixture to leave
    // fullscreen behind the harness's back.
    let exit = match active_exit(quiesced, sid) {
        Some(surface) => exit_detached(leg, driver, setup, pid, surface, &mut recovery),
        None if sid.is_some() => Ok(("blocked", false)),
        None => Ok(("none", false)),
    };
    report["product_absence"] = recovery.evidence();
    let mut exited = None;
    match exit {
        Ok(value) => {
            report["exit"] = json!({"outcome": value.0, "sid_lingering": value.1});
            exited = Some(value);
        }
        Err(error) => {
            if failure.is_none() {
                report["error"] = json!(error);
                failure = Some(error);
            } else {
                report["exit_error"] = json!(error);
            }
        }
    }
    if failure.is_some() {
        report["phases"] = phases.value();
        return Err((1, report.to_string()));
    }
    let (outcome, lingering) =
        exited.ok_or_else(|| (1, "detached-fullscreen exit produced no outcome".to_owned()))?;
    if let Err(error) = acceptance_exit(outcome, lingering) {
        refuse!(error);
    }
    phases.mark("exit").map_err(|error| (1, error))?;
    let surface = sid.ok_or_else(|| (1, "detached-fullscreen lost its surface".to_owned()))?;
    let after = snapshot().map_err(|error| (1, error))?;
    if let Err(error) = other_equal(&setup.other, &after, setup.pin.row) {
        refuse!(error);
    }
    let row = after
        .displays
        .get(setup.pin.row)
        .ok_or((1, "pinned row absent".to_owned()))?;
    if row.current != Some(setup.home) {
        refuse!("post-exit home current unproved");
    }
    if ffi::sls_spaces_for_window(setup.w0.1)
        .map_err(|e| (1, e.to_string()))?
        .as_slice()
        != [setup.home].as_slice()
    {
        refuse!("post-exit subject membership is not the home Desktop");
    }
    if after.all_sids().contains(&surface) {
        refuse!("fullscreen surface survived its retirement proof");
    }
    if let Err(error) = row_order(&row.spaces, &setup.entry_row, None) {
        refuse!(error);
    }
    if let Some(trail) = &setup.trail {
        let main_row = after
            .displays
            .get(setup.other_pin.row)
            .ok_or((1, "post-exit main row absent".to_owned()))?;
        if main_row.current != Some(trail.other_source) {
            refuse!("post-exit main current is not the owned source Desktop");
        }
        for (label, wid, space) in [
            ("main source", trail.w2.1, trail.other_source),
            ("pinned source", trail.w3.1, setup.home),
        ] {
            if ffi::sls_spaces_for_window(wid)
                .map_err(|e| (1, e.to_string()))?
                .as_slice()
                != [space]
            {
                refuse!(format!("post-exit {label} window membership changed"));
            }
        }
        for (label, row, target) in [
            ("pinned", setup.pin.row, trail.pin_target),
            ("main", setup.other_pin.row, trail.other_target),
        ] {
            let display = after
                .displays
                .get(row)
                .ok_or((1, format!("post-exit {label} row absent")))?;
            if display.spaces.last() != Some(&target) {
                refuse!(format!(
                    "post-exit {label} trailing target is not the last Desktop"
                ));
            }
        }
        leg.transport_mut()
            .space_require_empty(trail.pin_target)
            .map_err(|e| {
                (
                    1,
                    format!("post-exit pinned trailing target not empty ({e})"),
                )
            })?;
        leg.transport_mut()
            .space_require_empty(trail.other_target)
            .map_err(|e| (1, format!("post-exit main trailing target not empty ({e})")))?;
        report["trailing"]["post_exit"] = json!({
            "main_current": trail.other_source,
            "pinned_target_empty": true,
            "main_target_empty": true,
            "w2_space": trail.other_source,
            "w3_space": setup.home,
        });
    }
    let windowed =
        windowed_exit_member(setup, pid, surface, ExitScope::Full).map_err(|e| (1, e))?;
    let Some(windowed) = windowed else {
        refuse!("post-exit windowed AX proof failed")
    };
    report["post_exit"] =
        json!({"ax_fullscreen": false, "role": windowed.role, "subrole": windowed.subrole});
    report["phases"] = phases.value();
    Ok(())
}
