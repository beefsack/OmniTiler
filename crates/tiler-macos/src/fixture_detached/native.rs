//! Exact AX window selectors for the detached fullscreen fixture.
//!
//! The AX readbacks, the bracketed windowed-exit proof, and the pinned/full
//! topology selectors stay with this arm's oracle. Generic display joins,
//! pinned switches, placement fences, waits and log slicing live in
//! [`crate::fixture_shared`].

use serde::Serialize;
use serde_json::{Value, json};

use crate::ffi::{self, SlsSpaceType};
use crate::mc_probe::TopologySnapshot;

use super::Prepared;
use crate::fixture_shared::*;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct AxMember {
    pub(super) wid: u32,
    pub(super) role: String,
    pub(super) subrole: String,
    pub(super) fullscreen: bool,
    pub(super) frame: (f64, f64, f64, f64),
}

impl AxMember {
    pub(super) fn valid(&self) -> bool {
        self.frame.0.is_finite()
            && self.frame.1.is_finite()
            && self.frame.2 > 0.0
            && self.frame.3 > 0.0
    }
}

pub(super) fn retain_element(pid: u32, wid: u32) -> Result<ffi::AxElement, String> {
    let app = ffi::AxElement::application(
        i32::try_from(pid).map_err(|_| "fixture pid out of range".to_owned())?,
    )
    .ok_or("no AX application element")?;
    let _ = ffi::ax_set_messaging_timeout(&app, 2.0);
    app.windows()
        .map_err(|code| format!("AXWindows unreadable ({code})"))?
        .into_iter()
        .find(|element| ffi::ax_window_id(element) == Some(wid))
        .ok_or_else(|| format!("window {wid} absent from current-Space AXWindows"))
}

pub(super) fn read_member(element: &ffi::AxElement) -> Result<AxMember, String> {
    let wid = ffi::ax_window_id(element).ok_or("AX element has no window id")?;
    let frame =
        ffi::ax_get_frame(element).map_err(|code| format!("AX frame unreadable ({code})"))?;
    Ok(AxMember {
        wid,
        role: ffi::ax_string_attribute(element, "AXRole")
            .ok()
            .flatten()
            .unwrap_or_default(),
        subrole: ffi::ax_string_attribute(element, "AXSubrole")
            .ok()
            .flatten()
            .unwrap_or_default(),
        fullscreen: ffi::ax_fullscreen_state(element)
            .map_err(|code| format!("AXFullScreen unreadable ({code})"))?,
        frame: (frame.x, frame.y, frame.w, frame.h),
    })
}

/// Enumerate identity only; attribute-read just the `only` windows (empty
/// means all, valid only where every enumerated window is context-safe).
pub(super) fn read_rows(pid: u32, only: &[u32]) -> Result<Vec<AxMember>, String> {
    let pid = i32::try_from(pid).map_err(|_| "fixture pid out of range".to_owned())?;
    let app = ffi::AxElement::application(pid).ok_or("no AX application element")?;
    let _ = ffi::ax_set_messaging_timeout(&app, 2.0);
    let windows = app
        .windows()
        .map_err(|code| format!("AXWindows unreadable ({code})"))?;
    Ok(windows
        .iter()
        .filter_map(|element| {
            let wid = ffi::ax_window_id(element)?;
            if !only.is_empty() && !only.contains(&wid) {
                return None;
            }
            let frame = ffi::ax_get_frame(element).ok()?;
            Some(AxMember {
                wid,
                role: ffi::ax_string_attribute(element, "AXRole")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                subrole: ffi::ax_string_attribute(element, "AXSubrole")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                fullscreen: ffi::ax_fullscreen_state(element).unwrap_or(false),
                frame: (frame.x, frame.y, frame.w, frame.h),
            })
        })
        .collect())
}

pub(super) fn row_of(rows: &[AxMember], wid: u32) -> Option<&AxMember> {
    rows.iter().find(|row| row.wid == wid)
}

pub(super) fn cg_bounds(wid: u32) -> Result<ffi::CgBounds, String> {
    ffi::cg_window_list_basic()
        .map_err(|e| format!("CG inventory unreadable ({e})"))?
        .into_iter()
        .find(|row| row.wid == wid)
        .map(|row| row.bounds)
        .ok_or_else(|| format!("CG row for member {wid} is absent"))
}

/// Entry evidence: an exact `w0` row when the current-Space query lists it,
/// otherwise the retained element while the same-owner `AXUnknown` proxy
/// stands in for the off-enumeration window.
pub(super) fn entry_member(
    retained: &AxMember,
    rows: &[AxMember],
    wid: u32,
) -> Result<(AxMember, bool), String> {
    if retained.wid != wid || !retained.valid() || !retained.fullscreen {
        return Err("retained AX member is not a valid fullscreen reading".to_owned());
    }
    if let Some(row) = row_of(rows, wid) {
        return row
            .fullscreen
            .then(|| (row.clone(), false))
            .ok_or_else(|| "current-Space AX row is not fullscreen".to_owned());
    }
    Ok((
        retained.clone(),
        rows.iter()
            .any(|row| row.role == "AXWindow" && row.subrole == "AXUnknown" && row.wid != wid),
    ))
}

/// Which topology the bracketed windowed proof must hold. Exit recovery first
/// proves only the pinned row (the sibling may still be on its staged empty
/// target), then the full preimage after the sibling is restored.
#[derive(Clone, Copy)]
pub(super) enum ExitScope {
    Pinned,
    Full,
}

/// Positive windowed-exit proof for a retired surface: the exact surface is
/// absent from every row/current, the pinned display is on the exact home
/// Desktop with `w0` its singleton member, the current-Space AX enumeration
/// lists the exact WID, and its `AXFullScreen` read is an actual `Ok(false)`.
/// An unreadable attribute is not a windowed reading. SLS is re-read after
/// the AX proof so a concurrent current/Space change cannot stand in for it.
pub(super) fn windowed_exit_member(
    setup: &Prepared,
    pid: u32,
    sid: u64,
    scope: ExitScope,
) -> Result<Option<AxMember>, String> {
    let topology = |now: &TopologySnapshot| match scope {
        ExitScope::Pinned => check_pinned_topology(setup, now, setup.home, None),
        ExitScope::Full => check_topology(setup, now, setup.home, None),
    };
    let before = snapshot()?;
    if before.all_sids().contains(&sid) || topology(&before).is_err() {
        return Ok(None);
    }
    let member = match retain_element(pid, setup.w0.1) {
        Ok(element) => read_member(&element)?,
        Err(_) => return Ok(None),
    };
    if member.wid != setup.w0.1 || member.fullscreen || !member.valid() {
        return Ok(None);
    }
    match topology(&snapshot()?) {
        Ok(()) => Ok(Some(member)),
        Err(_) => Ok(None),
    }
}

/// The pinned row and its window memberships only. Exit recovery uses this
/// while the sibling display is still on its staged empty target: the sibling
/// must be restored before the full topology (including its current) can
/// hold, and the pinned state is the precondition for that ordinary switch.
pub(super) fn check_pinned_topology(
    setup: &Prepared,
    now: &TopologySnapshot,
    current: u64,
    fullscreen: Option<u64>,
) -> Result<(), String> {
    let row = now
        .displays
        .get(setup.pin.row)
        .ok_or("pinned display absent")?;
    if row.current != Some(current) {
        return Err(format!(
            "pinned current is {:?}, want {current}",
            row.current
        ));
    }
    row_order(&row.spaces, &setup.entry_row, fullscreen)?;
    if let Some(sid) = fullscreen
        && ffi::sls_space_type(sid).map_err(|e| e.to_string())? != SlsSpaceType::Fullscreen
    {
        return Err(format!("surface {sid} is not typed fullscreen"));
    }
    let membership = |wid, space| -> Result<bool, String> {
        Ok(ffi::sls_spaces_for_window(wid)
            .map_err(|e| e.to_string())?
            .as_slice()
            == [space].as_slice())
    };
    let w0_space = fullscreen.unwrap_or(setup.home);
    if !membership(setup.w0.1, w0_space)? {
        return Err(format!("subject is not the singleton member of {w0_space}"));
    }
    if !membership(setup.w1.1, setup.away)? {
        return Err("sibling is not the singleton member of away".to_owned());
    }
    Ok(())
}

pub(super) fn check_topology(
    setup: &Prepared,
    now: &TopologySnapshot,
    current: u64,
    fullscreen: Option<u64>,
) -> Result<(), String> {
    other_equal(&setup.other, now, setup.pin.row)?;
    check_pinned_topology(setup, now, current, fullscreen)
}

pub(super) fn bracket_focus(
    setup: &Prepared,
    pid: u32,
    wid: u32,
    current: u64,
    fullscreen: Option<u64>,
    activate: bool,
) -> Result<Value, String> {
    check_topology(setup, &snapshot()?, current, fullscreen)?;
    let agreement = await_focus(pid, wid, activate)?;
    check_topology(setup, &snapshot()?, current, fullscreen)?;
    Ok(
        json!({"ax_pid": agreement.ax_pid, "ax_wid": agreement.ax_wid, "cg_owned": agreement.cg_wid_owned, "route": agreement.evidence_route}),
    )
}
