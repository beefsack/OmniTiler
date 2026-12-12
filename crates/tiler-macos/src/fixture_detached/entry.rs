//! Exact fullscreen entry for the detached fullscreen fixture: the native
//! surface/member/output arrival, the product's retained-absence or
//! live-member context, and the entry foreground report.

use std::path::Path;

use serde_json::{Value, json};

use crate::config::ProbeModifier;
use crate::ffi::{self, SlsSpaceType};
use crate::fixture_gate::FixtureDetachedRegistration;
use crate::fixture_post::{FixtureDriver, LiveTransport};
use crate::input_policy::InputPreset;
use crate::live_leg::{FixtureFullscreenExit, LiveLeg, LiveLegTransport};
use crate::mc_probe::TopologySnapshot;

use super::Prepared;
use super::native::*;
use super::oracle::*;
use crate::fixture_shared::*;

/// What the entry sequence establishes for the measured legs and the
/// trailing reuse sequence.
pub(super) struct EntryProof {
    pub(super) surface: u64,
    pub(super) entry_bounds: ffi::CgBounds,
    pub(super) indicator: IndicatorBaseline,
    pub(super) output: String,
}

/// The fixture's own readback of the live member on the detached surface:
/// the pinned display is on the surface, the surface is typed fullscreen,
/// the member is its singleton window, its CG window row belongs to the
/// product, and its retained AX element is a fullscreen window. Taken in the
/// same poll as the log proof so a stale log cannot accept a gone member.
pub(super) fn live_member_present(
    setup: &Prepared,
    pid: u32,
    surface: u64,
) -> Result<bool, String> {
    let now = snapshot()?;
    let row = now
        .displays
        .get(setup.pin.row)
        .ok_or("pinned display absent")?;
    if row.current != Some(surface) {
        return Ok(false);
    }
    if ffi::sls_space_type(surface).map_err(|e| e.to_string())? != SlsSpaceType::Fullscreen {
        return Ok(false);
    }
    if ffi::sls_spaces_for_window(setup.w0.1)
        .map_err(|e| e.to_string())?
        .as_slice()
        != [surface].as_slice()
    {
        return Ok(false);
    }
    if !ffi::cg_window_list_basic()
        .map_err(|e| e.to_string())?
        .iter()
        .any(|window| window.wid == setup.w0.1 && window.pid == pid)
    {
        return Ok(false);
    }
    let member = match read_member(&setup.retained) {
        Ok(member) => member,
        Err(_) => return Ok(false),
    };
    Ok(member.fullscreen && member.valid())
}

pub(super) fn await_context(
    path: &Path,
    audit_start: u64,
    pid: u32,
    setup: &Prepared,
    surface: u64,
) -> Result<EntryContextProof, String> {
    let output = crate::topology::output_key(setup.pin.cg_id);
    wait("detached entry context", CONTEXT_WAIT_MS, || {
        let raw = read_stderr(path)?;
        if (raw.len() as u64) < audit_start {
            return Err("product stderr shrank".to_owned());
        }
        let span = raw
            .get(audit_start as usize..)
            .ok_or_else(|| "product stderr audit start is not a char boundary".to_owned())?;
        let Some(proof) = entry_context_proved(
            span,
            &raw,
            pid,
            setup.w0.1,
            surface,
            &output,
            setup.home,
            setup.home_ordinal,
            true,
        )?
        else {
            return Ok(Probe::Pending);
        };
        Ok(match proof.branch {
            EntryContextBranch::RetainedAbsence => Probe::Ready(proof),
            EntryContextBranch::LiveMember => match live_member_present(setup, pid, surface) {
                Ok(true) => Probe::Ready(proof),
                Ok(false) => Probe::Pending,
                Err(error) => Probe::Transient(error),
            },
        })
    })
}

/// Born entry context: the member was fullscreen before this product
/// started, so there is no retained windowed home to ground the legacy
/// context. The born proof is the live-member join in its slotless shape
/// ([`born_member_proved`]: newest complete foreground report, close-path
/// join, complete roster, exact born apply shape, ordinal-0 render
/// witness) taken in the same poll as the fixture's own native
/// topology/member readback. The caller separately proves each click and
/// its disposition.
pub(super) fn await_born_context(
    path: &Path,
    pid: u32,
    setup: &Prepared,
    surface: u64,
) -> Result<(), String> {
    let output = crate::topology::output_key(setup.pin.cg_id);
    wait("born entry context", CONTEXT_WAIT_MS, || {
        let raw = read_stderr(path)?;
        let present = match live_member_present(setup, pid, surface) {
            Ok(present) => present,
            Err(error) => return Ok(Probe::Transient(error)),
        };
        if !present {
            return Ok(Probe::Pending);
        }
        Ok(
            if born_member_proved(
                &raw,
                pid,
                setup.w0.1,
                surface,
                &output,
                setup.home_ordinal,
                setup.away_ordinal,
                true,
            )? {
                Probe::Ready(())
            } else {
                Probe::Pending
            },
        )
    })
}

/// The retained-member entry readback shared by the homed entry and the
/// born entry: wait for the exact fullscreen member, take its AX row and
/// CG bounds bracketed by native topology, bracket focus, and write the
/// entry report fields. Returns the proved entry bounds.
pub(super) fn entry_readback(
    setup: &Prepared,
    pid: u32,
    surface: u64,
    report: &mut Value,
) -> Result<ffi::CgBounds, String> {
    let member = wait("retained fullscreen", ENTRY_WAIT_MS, || {
        match read_member(&setup.retained) {
            Ok(member) => Ok(if member.fullscreen && member.valid() {
                Probe::Ready(member)
            } else {
                Probe::Pending
            }),
            Err(error) => Ok(Probe::Transient(error)),
        }
    })?;
    let (entry_ax, proxy) = entry_member(&member, &read_rows(pid, &[])?, setup.w0.1)?;
    let entry_bounds = cg_bounds(setup.w0.1)?;
    check_topology(setup, &snapshot()?, surface, Some(surface))?;
    if cg_bounds(setup.w0.1)? != entry_bounds {
        return Err("entry: fullscreen bounds moved after AX reads".to_owned());
    }
    report["entry_focus"] = bracket_focus(setup, pid, setup.w0.1, surface, Some(surface), false)?;
    report["entry"] = json!({"surface": surface, "ax": entry_ax, "proxy_ignored": proxy, "cg_bounds": entry_bounds});
    Ok(entry_bounds)
}

pub(super) fn await_entry(
    leg: &mut LiveLeg<LiveLegTransport>,
    pid: u32,
    setup: &Prepared,
    before: &TopologySnapshot,
) -> Result<u64, String> {
    let pre = before
        .displays
        .get(setup.pin.row)
        .ok_or("pre-entry snapshot lacks the pinned display")?;
    wait("fullscreen entry", ENTRY_WAIT_MS, || {
        let now = match snapshot() {
            Ok(now) => now,
            Err(error) => return Ok(Probe::Transient(error)),
        };
        let row = now
            .displays
            .get(setup.pin.row)
            .ok_or("pinned display absent from entry snapshot")?;
        let added: Vec<u64> = row
            .spaces
            .iter()
            .copied()
            .filter(|sid| !pre.spaces.contains(sid))
            .collect();
        let [sid] = added.as_slice() else {
            return Ok(Probe::Pending);
        };
        let typed = match ffi::sls_space_type(*sid) {
            Ok(typed) => typed == SlsSpaceType::Fullscreen,
            Err(error) => return Ok(Probe::Transient(error.to_string())),
        };
        let joined = match ffi::sls_spaces_for_window(setup.w0.1) {
            Ok(spaces) => spaces.as_slice() == [*sid].as_slice(),
            Err(error) => return Ok(Probe::Transient(error.to_string())),
        };
        let cg = match ffi::cg_window_list_basic() {
            Ok(windows) => windows
                .iter()
                .any(|window| window.wid == setup.w0.1 && window.pid == pid),
            Err(error) => return Ok(Probe::Transient(error.to_string())),
        };
        if !(row.current == Some(*sid) && typed && joined && cg) {
            return Ok(Probe::Pending);
        }
        // Identity and topology fences stay hard: a proved entry snapshot
        // that disagrees is a contract failure, never a transient read.
        other_equal(&setup.other, &now, setup.pin.row)?;
        row_order(&row.spaces, &setup.entry_row, Some(*sid))?;
        leg.note_fixture_fullscreen(*sid);
        Ok(Probe::Ready(*sid))
    })
}

/// Born entry proof: readiness, the ordinal-0 baseline, shared member
/// readback, and born live-member context. The surface needs no request
/// or staging here — it was native before the product
/// started — and no windowed-home foreground gate exists to wait for.
#[allow(clippy::too_many_arguments)]
pub(super) fn measure_born(
    pid: u32,
    setup: &Prepared,
    stderr: &Path,
    preset: InputPreset,
    modifier: ProbeModifier,
    phases: &mut Phases,
    report: &mut Value,
    surface: u64,
) -> Result<EntryProof, String> {
    report["readiness"] = await_ready(
        stderr,
        preset.as_str(),
        modifier.as_str(),
        setup.home_ordinal,
        setup.away_ordinal,
    )?;
    report["readiness_verified"] = json!(true);
    phases.mark("product-ready")?;
    check_topology(setup, &snapshot()?, surface, Some(surface))?;
    let output = crate::topology::output_key(setup.pin.cg_id);
    let indicator =
        await_born_baseline(stderr, &output, 1, setup.home_ordinal, setup.away_ordinal)?;
    check_topology(setup, &snapshot()?, surface, Some(surface))?;
    report["indicator"] = json!({"output": output, "baseline": groups_json(&indicator.groups)});
    let entry_bounds = entry_readback(setup, pid, surface, report)?;
    phases.mark("born-entry")?;
    await_born_context(stderr, pid, setup, surface)?;
    report["entry_context"] = json!({
        "branch": "born-live-member",
        "witness": "desktop:0",
        "sid_binding": "same-poll native live_member_present",
    });
    phases.mark("product-context")?;
    check_topology(setup, &snapshot()?, surface, Some(surface))?;
    let entry_groups = indicator.phase(
        &latest_record_since(stderr, 0)?
            .ok_or_else(|| "born entry has no completed indicator record".to_owned())?,
        &output,
        "desktop",
        0,
    )?;
    check_topology(setup, &snapshot()?, surface, Some(surface))?;
    report["indicator"]["entry"] = groups_json(&entry_groups);
    Ok(EntryProof {
        surface,
        entry_bounds,
        indicator,
        output,
    })
}

/// Drive the product to the exact detached fullscreen entry for this role's
/// pinned display, writing the entry report fields, and return everything the
/// measured legs and trailing reuse need. `requested` is set before the
/// request is emitted so teardown can hold destructive steps after any entry
/// failure.
#[allow(clippy::too_many_arguments)] // one ordered proof input each
pub(super) fn measure(
    leg: &mut LiveLeg<LiveLegTransport>,
    driver: &FixtureDriver<'_, LiveTransport>,
    pid: u32,
    setup: &Prepared,
    product_dir: &Path,
    stderr: &Path,
    preset: InputPreset,
    modifier: ProbeModifier,
    phases: &mut Phases,
    report: &mut Value,
    requested: &mut bool,
    audit_start: &mut u64,
    sid: &mut Option<u64>,
) -> Result<EntryProof, String> {
    report["readiness"] = await_ready(
        stderr,
        preset.as_str(),
        modifier.as_str(),
        setup.home_ordinal,
        setup.away_ordinal,
    )?;
    report["readiness_verified"] = json!(true);
    phases.mark("product-ready")?;
    check_topology(setup, &snapshot()?, setup.home, None)?;
    report["home_focus"] = bracket_focus(setup, pid, setup.w0.1, setup.home, None, true)?;
    phases.mark("home-observed")?;
    // B1: the product tiles windowed w0 once on startup. Its frame
    // transaction is finished only when `frame-set` is printed; wait for
    // that record plus a quiet window with no later member record before
    // the audited span opens, so a legitimate windowed startup write can
    // never land inside the no-write audit.
    await_startup_settled(stderr, pid, setup.w0.1)?;
    phases.mark("startup-settled")?;
    let before_entry = snapshot()?;
    let output = crate::topology::output_key(setup.pin.cg_id);
    // Baseline: the newest completed render must already show the
    // windowed Home Desktop on the pinned output, with both owned Desktops
    // visible and selectable. The native readback brackets the candidate
    // record; a completed contradiction fails at once.
    check_topology(setup, &before_entry, setup.home, None)?;
    let indicator = await_baseline(
        stderr,
        &output,
        before_entry.displays.len(),
        setup.home_ordinal,
        setup.away_ordinal,
    )?;
    check_topology(setup, &snapshot()?, setup.home, None)?;
    report["indicator"] = json!({"output": output, "baseline": groups_json(&indicator.groups)});
    *audit_start = complete_len(&read_stderr(stderr)?);
    let audit_start = *audit_start;
    check_interrupted()?;
    *requested = true;
    // Mark Unsafe before the request is emitted: a request error or an
    // entry timeout has no exit proof, so teardown must hold every
    // destructive fixture step. No off-current AX read is used as a
    // recovery probe.
    leg.note_fullscreen_entry_requested();
    if let Err(error) = driver.set_probe_fullscreen(&setup.w0, true) {
        let note = format!("fullscreen entry request refused ({error})");
        leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Unsafe(note.clone()));
        return Err(note);
    }
    phases.mark("fullscreen-request")?;
    let surface = match await_entry(leg, pid, setup, &before_entry) {
        Ok(surface) => surface,
        Err(error) => {
            let note = format!("fullscreen entry: {error}");
            leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Unsafe(note.clone()));
            return Err(note);
        }
    };
    // Record the proved surface before any later step can fail: teardown
    // still owns an active exit for a requested entry that the product
    // already completed, even when registration/AX/context later refuse.
    *sid = Some(surface);
    phases.mark("fullscreen-entry")?;
    FixtureDetachedRegistration {
        surface,
        member: setup.w0.1,
        pid,
        output: crate::topology::output_key(setup.pin.cg_id),
    }
    .publish(product_dir)
    .map_err(|error| format!("detached registration publish refused ({error})"))?;
    phases.mark("registration")?;
    check_topology(setup, &snapshot()?, surface, Some(surface))?;
    let entry_bounds = entry_readback(setup, pid, surface, report)?;
    // Wait for exact product evidence for this member and surface,
    // either retained absence or a complete live foreground observation.
    let entry_context = await_context(stderr, audit_start, pid, setup, surface)?;
    report["entry_context"] = json!({
        "branch": entry_context.branch.name(),
        "home": entry_context.home,
    });
    phases.mark("product-context")?;
    // Entry must wait for the product's own completed report naming the
    // exact member as the known foreground with a complete inventory.
    // That report proves the active focus was applied; the detached
    // render may already be the newest frame when the state is
    // unchanged and the product deduplicates it.
    await_entry_foreground(stderr, audit_start, pid, setup, &output, surface)?;
    phases.mark("entry-foreground")?;
    // Entry: only a completed render newer than the pre-request audit
    // start can prove the detached current; the native topology brackets
    // the candidate so a concurrent change cannot stand in for it.
    check_topology(setup, &snapshot()?, surface, Some(surface))?;
    let entry_groups = await_phase(
        "detached entry render",
        stderr,
        audit_start,
        &indicator,
        &output,
        "detached",
        setup.home_ordinal,
    )?;
    check_topology(setup, &snapshot()?, surface, Some(surface))?;
    report["indicator"]["entry"] = groups_json(&entry_groups);
    if entry_context.branch == EntryContextBranch::LiveMember {
        // The live observation lists the member in the product inventory.
        // Refuse before the first chord if the product wrote to it
        // during entry. The shutdown audit still covers the whole run.
        let raw = read_stderr(stderr)?;
        let span = raw
            .get(audit_start as usize..complete_len(&raw) as usize)
            .ok_or_else(|| "live entry no-write audit boundary invalid".to_owned())?;
        let audit = scan_writes(span, pid, setup.w0.1)?;
        report["entry_context"]["member_write_records"] = json!(audit.records);
    }
    Ok(EntryProof {
        surface,
        entry_bounds,
        indicator,
        output,
    })
}
