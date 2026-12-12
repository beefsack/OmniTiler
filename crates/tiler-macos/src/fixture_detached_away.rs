#![forbid(unsafe_code)]

//! Detached fullscreen controller fixture.
//!
//! One role-parameterized arm proves the same contract on either side of a
//! two-display join: both roles stage owned Desktops and placed fixture
//! windows on exactly two extended displays, drive the product into one
//! detached fullscreen entry, prove the Redundant/Away/Return legs, retire
//! the surface through the windowed exit, and prove the displays and windows
//! returned to their staged state.
//!
//! The display role only selects which joined display is pinned and whether
//! the non-main trailing reuse legs are staged: the main case pins the main
//! display and runs no trailing leg, while the non-main case pins the
//! non-main display and proves both trailing `select-0` reuse targets in the
//! same controller lifetime. Joining, placement, entry, the measured legs,
//! retirement, and the post-exit checks are the same code for both roles.
//!
//! The generic waits, log slicing, display joins, pinned switches, owned
//! window placement and exit/recovery gate live in [`crate::fixture_shared`];
//! the child modules below hold only this arm's proof selectors and staged
//! sequencing. Nothing here writes a fullscreen member's window state
//! outside the product's owned routes.

#[path = "fixture_detached/born.rs"]
pub(crate) mod born;
#[path = "fixture_detached/directional_stay.rs"]
mod directional_stay;
#[path = "fixture_detached/entry.rs"]
mod entry;
#[path = "fixture_detached/lifecycle.rs"]
mod lifecycle;
#[path = "fixture_detached/measure.rs"]
mod measure;
#[path = "fixture_detached/native.rs"]
mod native;
#[path = "fixture_detached/oracle.rs"]
mod oracle;

use std::path::Path;

use core_graphics::display::CGDisplay;
use serde_json::{Value, json};

use crate::config::ProbeModifier;
use crate::ffi;
use crate::fixture_leg::{DetachedDisplayRole, FOCUS_SETTLE_MS};
use crate::fixture_post::{FixtureDriver, LiveTransport};
use crate::input_policy::InputPreset;
use crate::live_leg::{LiveLeg, LiveLegTransport};

use crate::fixture_shared::*;
use measure::*;
use native::*;

/// Owned Desktops a display role needs on the pinned display, and whether it
/// stages the other display's source/target pair for trailing reuse. The
/// main role needs `home` and `away`; the non-main role additionally appends
/// its pinned trailing target (3) and stages two Desktops on its untouched
/// sibling (the main display) for the two trailing legs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OwnedPlan {
    pub(super) pinned_extra: usize,
    pub(super) other_source: bool,
}

/// The pure role-to-ownership plan shared by `prepare` and its tests.
pub(super) const fn owned_plan(role: DetachedDisplayRole) -> OwnedPlan {
    match role {
        DetachedDisplayRole::Main => OwnedPlan {
            pinned_extra: 2,
            other_source: false,
        },
        DetachedDisplayRole::NonMain => OwnedPlan {
            pinned_extra: 3,
            other_source: true,
        },
    }
}

/// The other display's staged Desktops before any trailing window is placed.
/// Only the non-main role has one.
struct Staged {
    pin_target: u64,
    other_source: u64,
    other_target: u64,
    other_baseline: crate::mc_probe::TopologySnapshot,
}

/// The non-main trailing plan: the pinned trailing target and the main
/// display's owned source/target, plus the two fixture windows placed on the
/// main display. The joined displays are `Prepared`'s.
struct TrailingPrepared {
    pin_target: u64,
    other_source: u64,
    other_target: u64,
    w2: (String, u32),
    w3: (String, u32),
}

/// One prepared controller lifetime. Every role has the same pinned display,
/// owned Desktops, fixture windows, retained AX elements, entry row, and
/// untouched other-display baseline; `trail` exists only for the non-main
/// role.
pub(crate) struct Prepared {
    role: DetachedDisplayRole,
    focus_stay: bool,
    join: JoinedDisplays,
    pin: DisplayPin,
    other_pin: DisplayPin,
    home: u64,
    away: u64,
    home_ordinal: u32,
    away_ordinal: u32,
    w0: (String, u32),
    w1: (String, u32),
    retained: ffi::AxElement,
    w1_retained: ffi::AxElement,
    entry_row: Vec<u64>,
    other: crate::mc_probe::TopologySnapshot,
    starting: u64,
    trail: Option<TrailingPrepared>,
}

impl Prepared {
    pub(crate) fn owned_sids(&self) -> Vec<u64> {
        let mut sids = vec![self.home, self.away];
        if let Some(trail) = &self.trail {
            sids.extend([trail.pin_target, trail.other_source, trail.other_target]);
        }
        sids
    }
    pub(crate) const fn starting_sid(&self) -> u64 {
        self.starting
    }
    pub(crate) fn select_chord(&self) -> String {
        format!("select-{}", self.home_ordinal)
    }
}

/// One staging failure: the sibling stage name plus its error text.
type StageFailure = (&'static str, String);

/// The placed window pair from `stage_window_pair`: `w0` homed, `w1`
/// away, and `w1`'s retained AX element.
struct StagedPair {
    w0: (String, u32),
    w1: (String, u32),
    w1_retained: ffi::AxElement,
}

/// The proved pre-entry row from `staged_entry_row`.
struct StagedRow {
    pre_entry: crate::mc_probe::TopologySnapshot,
    entry_row: Vec<u64>,
    home_ordinal: u32,
    away_ordinal: u32,
}

/// Place the owned window pair shared by every detached lifetime (homed
/// roles and the born-fullscreen arm alike): switch to home, spawn `w0`
/// through the nonce-gated setter, switch to away, spawn `w1`, focus and
/// retain `w1`, return to home, and prove `w0` foreground. The caller
/// binds the driver and owns any trailing staging afterward. Errors carry
/// the sibling stage names so each caller maps them through its own
/// failure prefix unchanged.
#[allow(clippy::too_many_arguments)]
fn stage_window_pair(
    leg: &mut LiveLeg<LiveLegTransport>,
    pid: u32,
    socket: &str,
    nonce: &str,
    driver: &FixtureDriver<'_, LiveTransport>,
    pinned: &JoinedDisplay,
    other: &JoinedDisplay,
    pin: &DisplayPin,
    home: u64,
    away: u64,
    other_current: u64,
) -> Result<StagedPair, StageFailure> {
    goto_fresh(WaitMode::Forward, pin, home, None).map_err(|e| ("home-goto", e))?;
    let position = placement_on(pinned, other)
        .ok_or_else(|| ("w0", "no safe placement on the pinned display".to_owned()))?;
    let w0 = spawn_join_placed(
        leg,
        pid,
        socket,
        nonce,
        "w0",
        home,
        position,
        driver,
        || placement_fence(pinned, home, other, other_current, &[]),
    )
    .map_err(|e| ("w0", e))?;
    goto_fresh(WaitMode::Forward, pin, away, Some((w0.1, home))).map_err(|e| ("away-goto", e))?;
    let w1 = spawn_join_placed(
        leg,
        pid,
        socket,
        nonce,
        "w1",
        away,
        position,
        driver,
        || placement_fence(pinned, away, other, other_current, &[(w0.1, home)]),
    )
    .map_err(|e| ("w1", e))?;
    driver
        .focus(&w1.0, w1.1)
        .map_err(|(_, error)| ("w1-focus", error))?;
    crate::fixture_leg::settle_hold(FOCUS_SETTLE_MS).map_err(|(_, error)| ("w1-focus", error))?;
    let w1_retained = retain_element(pid, w1.1).map_err(|e| ("w1-retain", e))?;
    goto_fresh(WaitMode::Forward, pin, home, Some((w1.1, away))).map_err(|e| ("home-return", e))?;
    await_focus(pid, w0.1, true).map_err(|e| ("home-focus", e))?;
    Ok(StagedPair {
        w0,
        w1,
        w1_retained,
    })
}

/// Prove the exact pre-entry row: the pinned display's spaces are the
/// starting row plus the owned appends `[home, away, ...]` in order, and
/// return the snapshot with the home/away ordinals. Shared by the homed
/// roles and the born-fullscreen arm (whose entry row is the
/// pre-fullscreen ordinary row).
fn staged_entry_row(
    pin: &DisplayPin,
    start_spaces: &[u64],
    appended: &[u64],
) -> Result<StagedRow, StageFailure> {
    let pre_entry = snapshot().map_err(|e| ("pre-entry", e))?;
    let entry_row = pre_entry
        .displays
        .get(pin.row)
        .ok_or(("pre-entry", "pinned display absent".to_owned()))?
        .spaces
        .clone();
    let mut expected = start_spaces.to_vec();
    expected.extend_from_slice(appended);
    if entry_row != expected {
        return Err((
            "pre-entry",
            format!(
                "owned Desktops are not the exact ordered append {entry_row:?} != {expected:?}"
            ),
        ));
    }
    let home_ordinal = ordinal(&entry_row, appended[0]).map_err(|e| ("pre-entry", e))?;
    let away_ordinal = ordinal(&entry_row, appended[1]).map_err(|e| ("pre-entry", e))?;
    Ok(StagedRow {
        pre_entry,
        entry_row,
        home_ordinal,
        away_ordinal,
    })
}

/// Stage the exact controller lifetime for `role`: join two displays, prove
/// both returns, create the role's owned Desktops, place the fixture windows,
/// and snapshot the untouched other display. Both roles join two displays,
/// always bind the fixture driver, and always place windows through the
/// nonce-gated setter; the non-main role additionally stages the pinned
/// trailing target and the main display's source/target pair.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare(
    leg: &mut LiveLeg<LiveLegTransport>,
    pid: u32,
    socket: &str,
    nonce: &str,
    announcement: &str,
    signer: &str,
    role: DetachedDisplayRole,
    focus_stay: bool,
) -> Result<Prepared, (i32, String)> {
    let fail = |stage: &str, error: String| {
        (
            1,
            format!("detached-fullscreen {} {stage}: {error}", role.name()),
        )
    };
    let snap = |stage: &str| snapshot().map_err(|e| fail(stage, e));
    let first_rows = ffi::sls_display_rows().map_err(|e| fail("join", e))?;
    let screens = ffi::ns_display_snapshot().map_err(|e| fail("join", e))?;
    let join = join_two_displays(
        &first_rows,
        &screens,
        ffi::ns_separate_spaces(),
        CGDisplay::main().id,
    )
    .map_err(|e| fail("join", e))?;
    if focus_stay {
        if role != DetachedDisplayRole::Main {
            return Err(fail(
                "join",
                "directional stay requires main display".to_owned(),
            ));
        }
        directional_stay::require_no_vertical_neighbor(&join).map_err(|e| fail("join", e))?;
    }
    let (pinned, other) = join.split(role);
    let pin = DisplayPin::from_joined(pinned);
    let other_pin = DisplayPin::from_joined(other);
    // Both roles keep their existing return-on-hop route on the pinned row.
    // Only the non-main lifetime posts a trailing select on the main
    // display, so only it needs and proves that row's return route too.
    leg.prove_return_on(pin.row).map_err(|(code, error)| {
        (
            code,
            format!(
                "detached-fullscreen {} pinned return probe: {error}",
                role.name()
            ),
        )
    })?;
    if role == DetachedDisplayRole::NonMain {
        leg.prove_return_on(other_pin.row)
            .map_err(|(code, error)| {
                (
                    code,
                    format!(
                        "detached-fullscreen {} main return probe: {error}",
                        role.name()
                    ),
                )
            })?;
    }
    let start = snap("start")?;
    let start_row = start
        .displays
        .get(pin.row)
        .ok_or_else(|| fail("start", "pinned display absent".to_owned()))?;
    let starting = start_row
        .current
        .ok_or_else(|| fail("start", "starting current unreadable".to_owned()))?;
    let plan = owned_plan(role);
    if start_row.spaces.len() + plan.pinned_extra > 9 {
        return Err(fail(
            "start",
            format!(
                "{} user Desktops leave no room for the owned Desktops",
                start_row.spaces.len()
            ),
        ));
    }
    let home = create_owned(leg, pin.row, &start_row.spaces).map_err(|e| fail("home", e))?;
    let away = create_owned(leg, pin.row, &snap("away")?.displays[pin.row].spaces)
        .map_err(|e| fail("away", e))?;
    let mut staged = None;
    if plan.other_source {
        // Pinned trailing target: appended after away, last ordinary Desktop.
        let pin_before = snap("pin-target")?;
        let pin_target = create_owned(leg, pin.row, &pin_before.displays[pin.row].spaces)
            .map_err(|e| fail("pin-target", e))?;
        require_last_empty(leg, pin.row, pin_target, "pinned trailing")
            .map_err(|e| fail("pin-target", e))?;
        // Main display: owned source, then the trailing target last.
        let other_before = snap("other-source")?;
        let other_row = other_before
            .displays
            .get(other_pin.row)
            .ok_or_else(|| fail("other-source", "main display absent".to_owned()))?;
        let other_source = create_owned(leg, other_pin.row, &other_row.spaces)
            .map_err(|e| fail("other-source", e))?;
        let other_before = snap("other-target")?;
        let other_target = create_owned(
            leg,
            other_pin.row,
            &other_before.displays[other_pin.row].spaces,
        )
        .map_err(|e| fail("other-target", e))?;
        require_last_empty(leg, other_pin.row, other_target, "main trailing")
            .map_err(|e| fail("other-target", e))?;
        let other_after = snap("other-target-readback")?;
        for (label, sid) in [("source", other_source), ("target", other_target)] {
            let position = ordinal(&other_after.displays[other_pin.row].spaces, sid)
                .map_err(|e| fail("other-target", e))?;
            if position > 9 {
                return Err(fail(
                    "other-target",
                    format!("main {label} Desktop is past Desktop-9"),
                ));
            }
        }
        let mut distinct = std::collections::BTreeSet::new();
        for (label, sid) in [
            ("home", home),
            ("away", away),
            ("pin_trail", pin_target),
            ("other_source", other_source),
            ("other_target", other_target),
        ] {
            if !distinct.insert(sid) {
                return Err(fail(
                    "targets",
                    format!("owned Desktop {label} repeats {sid}"),
                ));
            }
        }
        // Switch the main display to its owned source before any window
        // spawn, so every later spawn/post sees the intended current.
        goto_fresh(WaitMode::Forward, &other_pin, other_source, None)
            .map_err(|e| fail("other-goto", e))?;
        let other_baseline = snap("other-baseline")?;
        staged = Some(Staged {
            pin_target,
            other_source,
            other_target,
            other_baseline,
        });
    }
    // The placement fence's untouched-display current is the starting current
    // for the main role, and the staged source for the non-main role.
    let other_current = match &staged {
        Some(staged) => staged.other_source,
        None => start
            .displays
            .get(other_pin.row)
            .and_then(|row| row.current)
            .ok_or_else(|| fail("start", "other starting current unreadable".to_owned()))?,
    };
    // Place owned windows on the exact current Desktop with the fixture
    // frame setter. The chord uses the joined focused output because this
    // arm runs without cursor sampling; do not move the real pointer.
    let admission = leg
        .admit(pid, None)
        .map_err(|(_, error)| fail("driver", error))?;
    let driver = FixtureDriver::bind(&LiveTransport, announcement, nonce, signer, admission)
        .map_err(|e| fail("driver", e.1))?;
    let StagedPair {
        w0,
        w1,
        w1_retained,
    } = stage_window_pair(
        leg,
        pid,
        socket,
        nonce,
        &driver,
        pinned,
        other,
        &pin,
        home,
        away,
        other_current,
    )
    .map_err(|(stage, error)| fail(stage, error))?;
    let mut trailing_windows = None;
    if let Some(staged) = &staged {
        // Pinned-display reuse window first, then the main display's reuse
        // window; both prove the joined currents before the nonce-gated
        // frame write.
        let position = placement_on(pinned, other)
            .ok_or_else(|| fail("w3", "no safe placement on the pinned display".to_owned()))?;
        let w3 = spawn_join_placed(
            leg,
            pid,
            socket,
            nonce,
            "w3",
            home,
            position,
            &driver,
            || {
                placement_fence(
                    pinned,
                    home,
                    other,
                    staged.other_source,
                    &[(w0.1, home), (w1.1, away)],
                )
            },
        )
        .map_err(|e| fail("w3", e))?;
        let position = placement_on(other, pinned)
            .ok_or_else(|| fail("w2", "no safe placement on the main display".to_owned()))?;
        let w2 = spawn_join_placed(
            leg,
            pid,
            socket,
            nonce,
            "w2",
            staged.other_source,
            position,
            &driver,
            || {
                placement_fence(
                    pinned,
                    home,
                    other,
                    staged.other_source,
                    &[(w0.1, home), (w1.1, away)],
                )
            },
        )
        .map_err(|e| fail("w2", e))?;
        // Re-establish the exact entry foreground after placing w2.
        driver
            .focus(&w0.0, w0.1)
            .map_err(|(_, error)| fail("w0-focus", error))?;
        crate::fixture_leg::settle_hold(FOCUS_SETTLE_MS)
            .map_err(|(_, error)| fail("w0-focus", error))?;
        await_focus(pid, w0.1, false).map_err(|e| fail("w0-focus", e))?;
        trailing_windows = Some((w2, w3));
    }
    let appended: Vec<u64> = match &staged {
        Some(staged) => vec![home, away, staged.pin_target],
        None => vec![home, away],
    };
    let StagedRow {
        pre_entry,
        entry_row,
        home_ordinal,
        away_ordinal,
    } = staged_entry_row(&pin, &start_row.spaces, &appended)
        .map_err(|(stage, error)| fail(stage, error))?;
    let retained = retain_element(pid, w0.1).map_err(|e| fail("retain", e))?;
    if read_member(&retained)
        .map_err(|e| fail("retain", e))?
        .fullscreen
    {
        return Err(fail(
            "retain",
            "subject is already fullscreen while home".to_owned(),
        ));
    }
    let other = match &staged {
        Some(staged) => staged.other_baseline.clone(),
        None => start.clone(),
    };
    other_equal(&other, &pre_entry, pin.row).map_err(|e| fail("pre-entry", e))?;
    let trail = match (staged, trailing_windows) {
        (Some(staged), Some((w2, w3))) => Some(TrailingPrepared {
            pin_target: staged.pin_target,
            other_source: staged.other_source,
            other_target: staged.other_target,
            w2,
            w3,
        }),
        (None, None) => None,
        _ => {
            return Err(fail(
                "pre-entry",
                "trailing staging is inconsistent".to_owned(),
            ));
        }
    };
    Ok(Prepared {
        role,
        focus_stay,
        join,
        pin,
        other_pin,
        home,
        away,
        home_ordinal,
        away_ordinal,
        w0,
        w1,
        retained,
        w1_retained,
        entry_row,
        other,
        starting,
        trail,
    })
}

/// The report head shared by both roles; only the roles that staged trailing
/// reuse add the trailing section.
fn report_head(setup: &Prepared) -> Value {
    let main = &setup.join.main;
    let mut report = json!({
        "arm": "detached-fullscreen",
        "display_role": setup.role.name(),
        "display_join": {
            "main_cg_id": main.cg_id,
            "pinned": {"row": setup.pin.row, "cg_id": setup.pin.cg_id, "uuid": setup.pin.uuid},
            "other": {"row": setup.other_pin.row, "cg_id": setup.other_pin.cg_id, "uuid": setup.other_pin.uuid},
            "separate_spaces": true,
            "owned_sids": setup.owned_sids(),
        },
        "home": setup.home, "away": setup.away,
        "home_ordinal": setup.home_ordinal, "away_ordinal": setup.away_ordinal, "starting_sid": setup.starting,
        "output": crate::topology::output_key(setup.pin.cg_id), "readiness_verified": false,
        "entry": Value::Null, "legs": [], "exit": Value::Null, "no_member_writes": Value::Null,
        "windows": {"w0": {"caller": setup.w0.0, "wid": setup.w0.1}, "w1": {"caller": setup.w1.0, "wid": setup.w1.1}},
    });
    if let Some(trail) = &setup.trail {
        report["windows"]["w2"] = json!({"caller": trail.w2.0, "wid": trail.w2.1});
        report["windows"]["w3"] = json!({"caller": trail.w3.0, "wid": trail.w3.1});
        report["trailing"] = json!({
            "legs": [],
            "targets": {
                "main": {"display": setup.other_pin.row, "source": trail.other_source, "target": trail.other_target},
                "pinned": {"display": setup.pin.row, "source": setup.home, "target": trail.pin_target},
            },
        });
    }
    report
}

/// Measure one controller lifetime. Both roles run the identical entry,
/// leg, and retirement sequence; the only role difference is that the
/// non-main case additionally runs the two staged trailing reuse legs
/// (`trailing_targets`), whose union with the main case covers both
/// displays exactly once.
pub(crate) fn run(
    leg: &mut LiveLeg<LiveLegTransport>,
    driver: &FixtureDriver<'_, LiveTransport>,
    pid: u32,
    setup: &Prepared,
    product_dir: &Path,
    modifier: ProbeModifier,
    preset: InputPreset,
) -> Result<Value, (i32, String)> {
    let stderr = product_dir.join("stderr.log");
    let mut phases = Phases::start();
    let mut report = report_head(setup);
    if setup.focus_stay {
        report["arm"] = json!("detached-focus-stay");
        report["display_join"]["main_bounds"] = json!(setup.join.main.bounds);
        report["display_join"]["non_main_bounds"] = json!(setup.join.non_main.bounds);
    }
    let mut requested = false;
    let mut audit_start = 0u64;
    let mut sid = None;
    let mut offset = 0u64;
    let measured = (|| -> Result<(), String> {
        let proof = entry::measure(
            leg,
            driver,
            pid,
            setup,
            product_dir,
            &stderr,
            preset,
            modifier,
            &mut phases,
            &mut report,
            &mut requested,
            &mut audit_start,
            &mut sid,
        )?;
        let mut run = MeasureRun {
            driver,
            pid,
            setup,
            stderr: &stderr,
            audit_start,
            offset: &mut offset,
            phases: &mut phases,
            modifier,
            sid: proof.surface,
            detached_witness: ("detached", setup.home_ordinal),
            entry_bounds: proof.entry_bounds,
            indicator: &proof.indicator,
            output: &proof.output,
        };
        if setup.focus_stay {
            return directional_stay::measure_stay(&mut run, &mut report);
        }
        measure_legs(&mut run, &mut report)?;
        measure_trailing_targets(
            leg,
            driver,
            pid,
            setup,
            &stderr,
            &mut offset,
            &mut phases,
            modifier,
            proof.entry_bounds,
            proof.surface,
            &mut report,
        )?;
        Ok(())
    })();
    lifecycle::finish(
        leg,
        driver,
        pid,
        setup,
        product_dir,
        &stderr,
        audit_start,
        requested,
        sid,
        &mut phases,
        &mut report,
        measured,
    )?;
    Ok(report)
}

#[cfg(test)]
#[path = "fixture_detached/tests.rs"]
mod tests;
