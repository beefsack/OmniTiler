//! Measured selection legs for the detached fullscreen fixture: the exact
//! Redundant/Away/Return oracle and the trailing `select-0` reuse proof.

use std::path::Path;

use serde_json::{Value, json};

use crate::config::ProbeModifier;
use crate::ffi::{self, SlsSpaceType};
use crate::fixture_leg::{DetachedDisplayRole, FOCUS_SETTLE_MS};
use crate::fixture_post::{FixtureDriver, LiveTransport};
use crate::live_leg::{LiveLeg, LiveLegTransport};
use crate::mc_probe::TopologySnapshot;
use crate::space_probe::NativeSpaces;

use super::Prepared;
use super::native::*;
use super::oracle::*;
use crate::fixture_shared::*;

pub(super) struct Leg {
    pub(super) kind: LegKind,
    pub(super) chord: String,
    pub(super) caller: &'static str,
    pub(super) wid: u32,
    pub(super) source: u64,
    pub(super) target: u64,
}

pub(super) struct MeasureRun<'a, 'd> {
    pub(super) driver: &'a FixtureDriver<'d, LiveTransport>,
    pub(super) pid: u32,
    pub(super) setup: &'a Prepared,
    pub(super) stderr: &'a Path,
    pub(super) audit_start: u64,
    pub(super) offset: &'a mut u64,
    pub(super) phases: &'a mut Phases,
    pub(super) modifier: ProbeModifier,
    pub(super) sid: u64,
    /// The pinned output's render witness while the surface is current:
    /// homed arms paint `detached:<home_ordinal>`; the slotless born arm
    /// paints the exact ordinal-0 `desktop:0`.
    pub(super) detached_witness: (&'static str, u32),
    pub(super) entry_bounds: ffi::CgBounds,
    pub(super) indicator: &'a IndicatorBaseline,
    pub(super) output: &'a str,
}

/// One measured leg with its selection press supplied by the caller: the
/// homed arm posts a fixture chord through the driver; the born arm
/// waits for the operator's prompted physical click. Every fence, segment
/// oracle, indicator phase, and AX/CG readback after the press is this
/// one code path. The press may return evidence recorded verbatim under
/// `press`.
pub(super) fn measure_leg_with(
    run: &mut MeasureRun<'_, '_>,
    leg: &Leg,
    press: &mut dyn FnMut(&Leg) -> Result<Option<Value>, String>,
) -> Result<Value, String> {
    let expect = Expect::new(run.setup, run.pid, run.sid, leg.source, leg.target);
    run.phases.mark(&format!("{}-start", leg.kind.name()))?;
    check_topology(run.setup, &snapshot()?, leg.source, Some(run.sid))?;
    if leg.kind == LegKind::Return {
        let sibling = crate::focus::read_agreement(run.pid, run.setup.w1.1);
        if !sibling.is_ok_and(|agreement| focus_matches(&agreement, run.pid, run.setup.w1.1)) {
            run.driver
                .focus(&run.setup.w1.0, run.setup.w1.1)
                .map_err(|(_, error)| format!("away sibling focus refused ({error})"))?;
            crate::fixture_leg::settle_hold(FOCUS_SETTLE_MS)
                .map_err(|(_, error)| format!("away sibling focus settle: {error}"))?;
        }
        bracket_focus(
            run.setup,
            run.pid,
            run.setup.w1.1,
            leg.source,
            Some(run.sid),
            false,
        )?;
    } else {
        bracket_focus(
            run.setup,
            run.pid,
            run.setup.w0.1,
            leg.source,
            Some(run.sid),
            false,
        )?;
        wait(
            "retained fullscreen member",
            ENTRY_WAIT_MS,
            || match read_member(&run.setup.retained) {
                Ok(member) => Ok(if member.fullscreen && member.valid() {
                    Probe::Ready(())
                } else {
                    Probe::Pending
                }),
                Err(error) => Ok(Probe::Transient(error)),
            },
        )?;
    }
    if leg.kind != LegKind::Return && cg_bounds(run.setup.w0.1)? != run.entry_bounds {
        return Err(format!(
            "{}: fullscreen bounds changed before the press",
            leg.kind.name()
        ));
    }
    *run.offset = complete_len(&read_stderr(run.stderr)?);
    let leg_start = *run.offset;
    check_interrupted()?;
    let press_evidence = press(leg)?;
    let (dispatches, segment) =
        await_segment(run.stderr, run.offset, Segment::Detached(leg.kind, &expect))?;
    check_topology(run.setup, &snapshot()?, leg.target, Some(run.sid))?;
    // Away/Return read only the NEWEST completed render in the slice that
    // starts immediately before this exact chord, so a record from an
    // earlier phase (or an older matching render) can never satisfy the
    // leg. Redundant has no state change to paint, so it re-reads the
    // newest completed record since the audit start (dedup accepted, but a
    // newer hidden/one-group/mismatched record still fails). Native
    // topology is read again after the wait: it brackets the candidate
    // render check just like the other readbacks.
    let indicator = match leg.kind {
        LegKind::Redundant => {
            // The redundant select must change nothing. An unchanged frame
            // may be deduplicated, so the newest completed record can
            // predate this leg; a newer hidden, one-group, or mismatched
            // record still wins because only the newest is consulted.
            let record = latest_record_since(run.stderr, run.audit_start)?
                .ok_or_else(|| "redundant leg has no completed indicator record".to_owned())?;
            let groups = run.indicator.phase(
                &record,
                run.output,
                run.detached_witness.0,
                run.detached_witness.1,
            )?;
            Some(groups_json(&groups))
        }
        LegKind::Away => Some(groups_json(&await_phase(
            "away indicator render",
            run.stderr,
            leg_start,
            run.indicator,
            run.output,
            "desktop",
            run.setup.away_ordinal,
        )?)),
        LegKind::Return => Some(groups_json(&await_phase(
            "return indicator render",
            run.stderr,
            leg_start,
            run.indicator,
            run.output,
            run.detached_witness.0,
            run.detached_witness.1,
        )?)),
    };
    check_topology(run.setup, &snapshot()?, leg.target, Some(run.sid))?;
    if cg_bounds(run.setup.w0.1)? != run.entry_bounds {
        return Err(format!(
            "{}: fullscreen bounds changed after the press",
            leg.kind.name()
        ));
    }
    let ax = match leg.kind {
        LegKind::Redundant => {
            if !read_member(&run.setup.retained)?.fullscreen {
                return Err("redundant refusal left fullscreen".to_owned());
            }
            json!({"fullscreen": true})
        }
        LegKind::Away => {
            let row = read_member(&run.setup.w1_retained)?;
            if row.wid != run.setup.w1.1 || row.fullscreen {
                return Err("away sibling is not the exact windowed member".to_owned());
            }
            json!({"sibling": row})
        }
        LegKind::Return => {
            // Poll the exact AXWindows listing instead of reading once; the
            // retained readback, SLS/CG topology and independent direct
            // focus stay required. A transient AX read keeps polling.
            let row = wait(
                "return AXWindows member",
                ENTRY_WAIT_MS,
                || match read_rows(run.pid, &[run.setup.w0.1]) {
                    Ok(rows) => match row_of(&rows, run.setup.w0.1) {
                        Some(row) if row.fullscreen => Ok(Probe::Ready(row.clone())),
                        Some(_) => Ok(Probe::Transient(
                            "returned member AXFullScreen is not true".to_owned(),
                        )),
                        None => Ok(Probe::Transient(
                            "return AXWindows does not list the member".to_owned(),
                        )),
                    },
                    Err(error) => Ok(Probe::Transient(error)),
                },
            )?;
            let retained = read_member(&run.setup.retained)?;
            if retained.wid != run.setup.w0.1 || !retained.fullscreen || !retained.valid() {
                return Err(
                    "return retained readback is not the exact fullscreen member".to_owned(),
                );
            }
            let focus = bracket_focus(
                run.setup,
                run.pid,
                run.setup.w0.1,
                leg.target,
                Some(run.sid),
                false,
            )?;
            json!({"wid": row.wid, "role": row.role, "subrole": row.subrole, "fullscreen": row.fullscreen,
                "frame": [row.frame.0, row.frame.1, row.frame.2, row.frame.3], "focus": focus})
        }
    };
    check_topology(run.setup, &snapshot()?, leg.target, Some(run.sid))?;
    if cg_bounds(run.setup.w0.1)? != run.entry_bounds {
        return Err(format!("{}: bounds moved after AX reads", leg.kind.name()));
    }
    run.phases.mark(&format!("{}-end", leg.kind.name()))?;
    let mut evidence = json!({"leg": leg.kind.name(), "chord": leg.chord, "dispatch": dispatches, "segment_bytes": segment.len(), "ax": ax, "indicator": indicator});
    if let Some(press) = press_evidence {
        evidence["press"] = press;
    }
    Ok(evidence)
}

/// The exact three selection legs every display role proves, in order:
/// redundant Home (zero dispatch), Away, then Return from the focused
/// sibling. The only role-independent ordering decision in the arm.
pub(super) fn measure_legs(run: &mut MeasureRun<'_, '_>, report: &mut Value) -> Result<(), String> {
    let setup = run.setup;
    let driver = run.driver;
    let modifier = run.modifier;
    let home_chord = format!("select-{}", setup.home_ordinal);
    let away_chord = format!("select-{}", setup.away_ordinal);
    measure_legs_with(run, report, home_chord, away_chord, &mut |leg| {
        driver
            .post(leg.caller, leg.wid, &leg.chord, modifier)
            .map_err(|(_, error)| format!("{} post refused: {error}", leg.kind.name()))?;
        Ok(None)
    })
}

/// The exact three selection legs with caller-supplied chord labels and
/// press (see [`measure_leg_with`]); each completed leg is persisted into
/// the report before the next leg's press.
pub(super) fn measure_legs_with(
    run: &mut MeasureRun<'_, '_>,
    report: &mut Value,
    home_chord: String,
    away_chord: String,
    press: &mut dyn FnMut(&Leg) -> Result<Option<Value>, String>,
) -> Result<(), String> {
    let setup = run.setup;
    let sid = run.sid;
    let mut measured = Vec::with_capacity(3);
    for leg in [
        Leg {
            kind: LegKind::Redundant,
            chord: home_chord.clone(),
            caller: "w0",
            wid: setup.w0.1,
            source: sid,
            target: sid,
        },
        Leg {
            kind: LegKind::Away,
            chord: away_chord,
            caller: "w0",
            wid: setup.w0.1,
            source: sid,
            target: setup.away,
        },
        Leg {
            kind: LegKind::Return,
            chord: home_chord,
            caller: "w1",
            wid: setup.w1.1,
            source: setup.away,
            target: sid,
        },
    ] {
        let value = measure_leg_with(run, &leg, press)?;
        // Persist the completed leg before the next leg's product effect so
        // a later failure keeps every earlier proof in the report.
        let evidence = value["indicator"].clone();
        if !evidence.is_null() {
            report["indicator"][leg.kind.name()] = evidence;
        }
        measured.push(value);
        report["legs"] = json!(measured.clone());
    }
    Ok(())
}

/// One trailing `select-0` reuse target: the main display or the pinned
/// display. Only the non-main role stages and proves these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrailingTarget {
    Main,
    Pinned,
}

/// The trailing reuse targets for one display role, in execution order. The
/// union of both roles is exactly the two displays; the main case repeats no
/// trailing test, and the non-main case proves both.
pub(super) const fn trailing_targets(role: DetachedDisplayRole) -> &'static [TrailingTarget] {
    match role {
        DetachedDisplayRole::Main => &[],
        DetachedDisplayRole::NonMain => &[TrailingTarget::Main, TrailingTarget::Pinned],
    }
}

/// The exact trailing spec for one staged target. Only called when the
/// non-main role staged `TrailingPrepared`.
pub(super) fn trailing_spec(
    setup: &Prepared,
    target: TrailingTarget,
    surface: u64,
) -> Result<TrailingSpec, String> {
    let trail = setup
        .trail
        .as_ref()
        .ok_or("trailing target has no staged trail plan")?;
    Ok(match target {
        TrailingTarget::Main => TrailingSpec {
            name: "trailing-main",
            target_row: setup.other_pin.row,
            target_identifier: setup.other_pin.uuid.clone(),
            source: trail.other_source,
            target: trail.other_target,
            other_row: setup.pin.row,
            other_identifier: setup.pin.uuid.clone(),
            other_current: setup.home,
            surface,
            surface_row: setup.pin.row,
            output: crate::topology::output_key(setup.join.main.cg_id),
            caller: "w2",
            wid: trail.w2.1,
        },
        TrailingTarget::Pinned => TrailingSpec {
            name: "trailing-pinned",
            target_row: setup.pin.row,
            target_identifier: setup.pin.uuid.clone(),
            source: setup.home,
            target: trail.pin_target,
            other_row: setup.other_pin.row,
            other_identifier: setup.other_pin.uuid.clone(),
            other_current: trail.other_source,
            surface,
            surface_row: setup.pin.row,
            output: crate::topology::output_key(setup.pin.cg_id),
            caller: "w3",
            wid: trail.w3.1,
        },
    })
}

/// One trailing `select-0` reuse leg: its display rows, owned source and
/// last-ordinary target, the exact surface on the pinned row, and the
/// source window that stays the focused singleton member of `source`.
#[derive(Debug, Clone)]
pub(super) struct TrailingSpec {
    pub(super) name: &'static str,
    pub(super) target_row: usize,
    pub(super) target_identifier: String,
    pub(super) source: u64,
    pub(super) target: u64,
    pub(super) other_row: usize,
    pub(super) other_identifier: String,
    pub(super) other_current: u64,
    pub(super) surface: u64,
    pub(super) surface_row: usize,
    pub(super) output: String,
    pub(super) caller: &'static str,
    pub(super) wid: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrailingArrival {
    Pending,
    Arrived,
}

/// Pure precondition oracle for one trailing reuse leg: exactly two
/// identified rows, the source current on the target display, the target
/// exactly once and last among that row's ordinary Desktops, the target
/// absent from the other display, the other display on its expected owned
/// current, and the single typed surface entry on the pinned row.
pub(super) fn trailing_precondition(
    pre: &TopologySnapshot,
    spec: &TrailingSpec,
) -> Result<(), String> {
    if pre.displays.len() != 2 {
        return Err("trailing select needs exactly two display rows".to_owned());
    }
    let target_row = pre
        .displays
        .get(spec.target_row)
        .ok_or("trailing target display absent")?;
    let other_row = pre
        .displays
        .get(spec.other_row)
        .ok_or("trailing other display absent")?;
    if spec.target_row == spec.other_row {
        return Err("trailing target and other display rows repeat".to_owned());
    }
    if target_row.identifier.as_deref() != Some(spec.target_identifier.as_str()) {
        return Err("trailing target display identity changed".to_owned());
    }
    if other_row.identifier.as_deref() != Some(spec.other_identifier.as_str()) {
        return Err("trailing other display identity changed".to_owned());
    }
    if target_row.current != Some(spec.source) {
        return Err("trailing source is not current on its display".to_owned());
    }
    if other_row.current != Some(spec.other_current) {
        return Err("trailing other display is not on its expected owned Desktop".to_owned());
    }
    if spec.target == spec.source {
        return Err("trailing target equals its source".to_owned());
    }
    if target_row
        .spaces
        .iter()
        .filter(|sid| **sid == spec.target)
        .count()
        != 1
    {
        return Err("trailing target is not exactly one entry of its display row".to_owned());
    }
    if other_row.spaces.contains(&spec.target) {
        return Err("trailing target is present on the other display".to_owned());
    }
    let target_surface = target_row
        .spaces
        .iter()
        .filter(|sid| **sid == spec.surface)
        .count();
    let other_surface = other_row
        .spaces
        .iter()
        .filter(|sid| **sid == spec.surface)
        .count();
    if spec.surface_row != spec.target_row && spec.surface_row != spec.other_row {
        return Err("trailing surface row is not one of the two displays".to_owned());
    }
    let expected = if spec.surface_row == spec.target_row {
        (1, 0)
    } else {
        (0, 1)
    };
    if (target_surface, other_surface) != expected {
        return Err(
            "the detached surface is not exactly one entry of its row and absent from the other"
                .to_owned(),
        );
    }
    let ordinary: Vec<u64> = target_row
        .spaces
        .iter()
        .copied()
        .filter(|sid| *sid != spec.surface)
        .collect();
    if ordinary.last() != Some(&spec.target) {
        return Err("trailing target is not the last ordinary Desktop of its row".to_owned());
    }
    Ok(())
}

/// Pure arrival oracle for one trailing reuse leg. Ordered Space rows never
/// change (a synthetic creation or removal is a hard failure), foreign
/// display currents never change, and the target display's current is either
/// still the source (pending) or exactly the target (arrived). Any third
/// current is a hard failure.
pub(super) fn trailing_arrival(
    pre: &TopologySnapshot,
    now: &TopologySnapshot,
    spec: &TrailingSpec,
) -> Result<TrailingArrival, String> {
    if now.displays.len() != pre.displays.len() {
        return Err("display count changed during the trailing select".to_owned());
    }
    for (index, (before, after)) in pre.displays.iter().zip(&now.displays).enumerate() {
        if before.identifier != after.identifier {
            return Err(format!(
                "display {index} identity changed during the trailing select"
            ));
        }
        if after.spaces != before.spaces {
            return Err(format!(
                "display {index} ordered Space row changed during the trailing select (creation or removal)"
            ));
        }
        if index != spec.target_row && after.current != before.current {
            return Err(format!(
                "foreign display {index} current changed during the trailing select"
            ));
        }
    }
    let row = now
        .displays
        .get(spec.target_row)
        .ok_or("trailing target display absent")?;
    match row.current {
        Some(current) if current == spec.target => Ok(TrailingArrival::Arrived),
        Some(current) if Some(current) == pre.displays[spec.target_row].current => {
            Ok(TrailingArrival::Pending)
        }
        other => Err(format!(
            "trailing select current is {other:?}, neither the source nor the exact target"
        )),
    }
}

/// Native bracket around a trailing arrival: the typed surface, the exact
/// singleton memberships (surface, sibling, focused source window), the
/// retained fullscreen AX read, and unchanged fullscreen bounds.
pub(super) fn trailing_native_holds(
    setup: &Prepared,
    spec: &TrailingSpec,
    entry_bounds: ffi::CgBounds,
) -> Result<(), String> {
    if ffi::sls_space_type(spec.surface).map_err(|e| e.to_string())? != SlsSpaceType::Fullscreen {
        return Err("the detached surface is not typed fullscreen".to_owned());
    }
    let member = |wid: u32, space: u64| -> Result<(), String> {
        if ffi::sls_spaces_for_window(wid)
            .map_err(|e| e.to_string())?
            .as_slice()
            != [space]
        {
            return Err(format!(
                "window {wid} is not the exact member of Space {space}"
            ));
        }
        Ok(())
    };
    member(setup.w0.1, spec.surface)?;
    member(setup.w1.1, setup.away)?;
    member(spec.wid, spec.source)?;
    if !read_member(&setup.retained)?.fullscreen {
        return Err("subject is not the exact fullscreen member".to_owned());
    }
    if cg_bounds(setup.w0.1)? != entry_bounds {
        return Err("fullscreen bounds changed during the trailing leg".to_owned());
    }
    Ok(())
}

pub(super) struct TrailingRun<'a, 'b, 'd> {
    pub(super) leg: &'a mut LiveLeg<'b, LiveLegTransport>,
    pub(super) driver: &'a FixtureDriver<'d, LiveTransport>,
    pub(super) setup: &'a Prepared,
    pub(super) pid: u32,
    pub(super) stderr: &'a Path,
    pub(super) offset: &'a mut u64,
    pub(super) phases: &'a mut Phases,
    pub(super) modifier: ProbeModifier,
    pub(super) entry_bounds: ffi::CgBounds,
}

pub(super) fn measure_trailing(
    run: &mut TrailingRun<'_, '_, '_>,
    spec: &TrailingSpec,
) -> Result<Value, String> {
    run.phases.mark(&format!("{}-start", spec.name))?;
    let pre = snapshot()?;
    trailing_precondition(&pre, spec)?;
    trailing_native_holds(run.setup, spec, run.entry_bounds)?;
    if !read_member(&run.setup.retained)?.fullscreen {
        return Err(format!(
            "{}: subject is not the fullscreen member before the post",
            spec.name
        ));
    }
    run.driver
        .focus(spec.caller, spec.wid)
        .map_err(|(_, error)| format!("{} source focus refused ({error})", spec.name))?;
    crate::fixture_leg::settle_hold(FOCUS_SETTLE_MS)
        .map_err(|(_, error)| format!("{} source focus settle: {error}", spec.name))?;
    let agreement = await_focus(run.pid, spec.wid, false)?;
    // Bracket the post with the exact native contract; an external change
    // between focus and post is a hard failure, never a relaxed read.
    trailing_precondition(&snapshot()?, spec)?;
    trailing_native_holds(run.setup, spec, run.entry_bounds)?;
    run.leg
        .transport_mut()
        .space_require_empty(spec.target)
        .map_err(|e| format!("{} target is not empty before the post ({e})", spec.name))?;
    *run.offset = complete_len(&read_stderr(run.stderr)?);
    let leg_start = *run.offset;
    check_interrupted()?;
    run.driver
        .post(spec.caller, spec.wid, "select-0", run.modifier)
        .map_err(|(_, error)| format!("{} post refused: {error}", spec.name))?;
    let (dispatches, segment) =
        await_segment(run.stderr, run.offset, Segment::Trailing(&spec.output))?;
    wait("trailing arrival", GOTO_WAIT_MS, || {
        let now = match snapshot() {
            Ok(now) => now,
            Err(error) => return Ok(Probe::Transient(error)),
        };
        match trailing_arrival(&pre, &now, spec)? {
            TrailingArrival::Pending => Ok(Probe::Pending),
            TrailingArrival::Arrived => {
                match trailing_native_holds(run.setup, spec, run.entry_bounds) {
                    Ok(()) => Ok(Probe::Ready(())),
                    Err(error) => Ok(Probe::Transient(error)),
                }
            }
        }
    })?;
    if trailing_arrival(&pre, &snapshot()?, spec)? != TrailingArrival::Arrived {
        return Err(format!(
            "{}: target did not stay current after arrival",
            spec.name
        ));
    }
    trailing_native_holds(run.setup, spec, run.entry_bounds)?;
    run.leg
        .transport_mut()
        .space_require_empty(spec.target)
        .map_err(|e| format!("{} target is not empty after the post ({e})", spec.name))?;
    // Reject a late refusal or detached dispatch appended after the
    // terminal, and scan the whole leg span for member writes.
    let settled = read_stderr(run.stderr)?;
    let (tail, end) = complete_span(&settled, *run.offset)?;
    if let Some(line) = complete_refusal(tail) {
        return Err(format!("{} late refusal: {line}", spec.name));
    }
    if complete_lines(tail).any(|line| line.starts_with(DISPATCH_PREFIX)) {
        return Err(format!("{} late detached dispatch", spec.name));
    }
    let span = settled
        .get(leg_start as usize..end as usize)
        .ok_or_else(|| "trailing leg span is not a char boundary".to_owned())?;
    let audit = scan_writes(span, run.pid, run.setup.w0.1)?;
    *run.offset = end;
    run.phases.mark(&format!("{}-end", spec.name))?;
    Ok(json!({
        "leg": spec.name,
        "display": spec.target_row,
        "source": spec.source,
        "target": spec.target,
        "output": spec.output,
        "dispatch": dispatches,
        "member_write_records": audit.records,
        "fenced_no_calls": audit.fenced,
        "segment_bytes": segment.len(),
        "target_empty_after": true,
        "target_existing": true,
        "target_created_by_select": false,
        "rows_unchanged": true,
        "other_display_unchanged": true,
        "focus": {"ax_pid": agreement.ax_pid, "ax_wid": agreement.ax_wid,
            "cg_owned": agreement.cg_wid_owned, "route": agreement.evidence_route},
    }))
}

/// Prove the role's trailing `select-0` reuse targets in order, restoring
/// each display's staged source current between legs and the pinned surface
/// after the last one. The main role has no targets and no goto; the
/// non-main role stages both and never repeats a target.
#[allow(clippy::too_many_arguments)] // one ordered measurement input each
pub(super) fn measure_trailing_targets(
    leg: &mut LiveLeg<LiveLegTransport>,
    driver: &FixtureDriver<'_, LiveTransport>,
    pid: u32,
    setup: &Prepared,
    stderr: &Path,
    offset: &mut u64,
    phases: &mut Phases,
    modifier: ProbeModifier,
    entry_bounds: ffi::CgBounds,
    surface: u64,
    report: &mut Value,
) -> Result<(), String> {
    let Some(trail) = &setup.trail else {
        return Ok(());
    };
    // Ordinary pinned Mission Control requires every display's current Space
    // to be a Desktop. Keep w0 fullscreen but take its surface off-current
    // before either trailing leg.
    phases.mark("trailing-desktop-source")?;
    goto(
        WaitMode::Forward,
        &setup.pin,
        setup.home,
        &snapshot()?,
        Some((setup.w0.1, surface)),
    )?;
    check_topology(setup, &snapshot()?, setup.home, Some(surface))?;
    let mut measured = Vec::new();
    for target in trailing_targets(setup.role) {
        let spec = trailing_spec(setup, *target, surface)?;
        let mut run = TrailingRun {
            leg: &mut *leg,
            driver,
            setup,
            pid,
            stderr,
            offset,
            phases,
            modifier,
            entry_bounds,
        };
        measured.push(measure_trailing(&mut run, &spec)?);
        // Persist the completed leg before the inter-leg restore so a later
        // restore/leg failure keeps the trailing proof already earned.
        report["trailing"]["legs"] = json!(measured.clone());
        match target {
            TrailingTarget::Main => {
                // Restore the main display's owned source so the detached
                // baseline holds again before the pinned leg.
                phases.mark("trailing-main-restore")?;
                goto(
                    WaitMode::Forward,
                    &setup.other_pin,
                    trail.other_source,
                    &snapshot()?,
                    Some((trail.w2.1, trail.other_source)),
                )?;
                check_topology(setup, &snapshot()?, setup.home, Some(surface))?;
            }
            TrailingTarget::Pinned => {
                // Return the pinned display to its surface for the existing
                // retirement proof.
                phases.mark("trailing-pinned-restore")?;
                goto(
                    WaitMode::Forward,
                    &setup.pin,
                    surface,
                    &snapshot()?,
                    Some((setup.w1.1, setup.away)),
                )?;
                check_topology(setup, &snapshot()?, surface, Some(surface))?;
            }
        }
    }
    Ok(())
}
