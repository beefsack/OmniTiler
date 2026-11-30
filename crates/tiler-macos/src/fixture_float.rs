#![forbid(unsafe_code)]

//! Bounded same-window float evidence through the fixture tap.
//!
//! The controller-owned `float-placement` arm proves a write-free first
//! float in place and a retained-geometry re-float after retile/rotate.
//!
//! Every frame claim is a real AX plus CG readback. Setter counts come from
//! the product's own `tile frame-set` lines in its run-directory stderr log,
//! never from a controller guess. All waits are bounded.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use tiler_core::geometry::Rect;

use crate::config::ProbeModifier;
use crate::fixture_leg::settle_hold;
use crate::fixture_post::{FixtureDriver, LiveTransport};

const SETTLE_MS: u64 = 1_500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Observed {
    ax: Rect,
    cg: Rect,
}

impl Observed {
    fn json(self) -> serde_json::Value {
        serde_json::json!({"ax": rect_json(self.ax), "cg": rect_json(self.cg)})
    }
}

fn rect_json(rect: Rect) -> serde_json::Value {
    serde_json::json!({"x": rect.x, "y": rect.y, "w": rect.w, "h": rect.h})
}

fn integral(value: f64) -> Option<i32> {
    let rounded = value.round();
    if (value - rounded).abs() > 1e-6 {
        return None;
    }
    if rounded < f64::from(i32::MIN) || rounded > f64::from(i32::MAX) {
        return None;
    }
    Some(rounded as i32)
}

fn frame_from_parts(x: f64, y: f64, w: f64, h: f64) -> Option<Rect> {
    Some(Rect {
        x: integral(x)?,
        y: integral(y)?,
        w: integral(w)?,
        h: integral(h)?,
    })
}

fn frame(pid: u32, wid: u32) -> Result<Observed, (i32, String)> {
    let ax = crate::fixture_sample::read_joined_frame(pid, wid)
        .map_err(|e| (1, e))?
        .frame;
    let ax = frame_from_parts(ax.x, ax.y, ax.w, ax.h).ok_or_else(|| {
        (
            1,
            format!("fixture float evidence AX frame is not integral: {ax:?}"),
        )
    })?;
    let cg = crate::ffi::cg_window_list_basic()
        .map_err(|e| (1, e))?
        .into_iter()
        .find(|entry| entry.wid == wid && entry.pid == pid && entry.onscreen)
        .ok_or_else(|| (1, "fixture float evidence CG join is absent".to_owned()))?;
    let cg =
        frame_from_parts(cg.bounds.x, cg.bounds.y, cg.bounds.w, cg.bounds.h).ok_or_else(|| {
            (
                1,
                "fixture float evidence CG frame is not integral".to_owned(),
            )
        })?;
    Ok(Observed { ax, cg })
}

fn parse_requested(line: &str) -> Option<Rect> {
    let raw = line.split_once("requested=(")?.1.split_once(')')?.0;
    let mut parts = raw.split(',').map(|part| part.trim().parse::<i32>().ok());
    Some(Rect {
        x: parts.next()??,
        y: parts.next()??,
        w: parts.next()??,
        h: parts.next()??,
    })
}

#[derive(Debug, Clone, Copy, Default)]
struct Attempts {
    subject: usize,
    sibling: usize,
    subject_requested: Option<Rect>,
}

/// Count target and sibling frame-set lines after `start`, retaining the
/// first subject-requested rectangle from those fresh lines.
fn frame_attempts(
    log: &mut File,
    start: u64,
    pid: u32,
    wid: u32,
    sibling: u32,
) -> std::io::Result<Attempts> {
    let end = log.metadata()?.len();
    let Some(len) = end.checked_sub(start) else {
        return Err(std::io::Error::other("fixture product log was truncated"));
    };
    log.seek(SeekFrom::Start(start))?;
    let subject_prefix = format!("tiler-macos tile frame-set pid={pid} wid={wid} ");
    let sibling_prefix = format!("tiler-macos tile frame-set pid={pid} wid={sibling} ");
    let mut reader = BufReader::new(log.take(len));
    let mut line = String::new();
    let mut counted = Attempts::default();
    while reader.read_line(&mut line)? != 0 {
        if line.starts_with(&subject_prefix) {
            counted.subject += 1;
            if counted.subject_requested.is_none() {
                counted.subject_requested = parse_requested(&line);
            }
        }
        counted.sibling += usize::from(line.starts_with(&sibling_prefix));
        line.clear();
    }
    Ok(counted)
}

fn log_error(error: std::io::Error) -> (i32, String) {
    (1, format!("fixture float evidence log: {error}"))
}

/// Observe the first float in place, then rotate the tiled scene before
/// re-floating the same lifetime so its remembered and tiled frames differ.
pub(crate) fn run(
    driver: &FixtureDriver<'_, LiveTransport>,
    pid: u32,
    (caller, wid): (&str, u32),
    sibling: u32,
    modifier: ProbeModifier,
    product_log: &Path,
) -> Result<serde_json::Value, (i32, String)> {
    let mut log = File::open(product_log).map_err(log_error)?;
    let post = |chord| -> Result<serde_json::Value, (i32, String)> {
        let raw = driver.post(caller, wid, chord, modifier)?;
        settle_hold(SETTLE_MS)?;
        serde_json::from_str(&raw).map_err(|e| (1, e.to_string()))
    };
    settle_hold(SETTLE_MS)?;
    let base = frame(pid, wid)?;
    let sibling_before = frame(pid, sibling)?;
    let first_start = log.metadata().map_err(log_error)?.len();
    let first = post("float-g")?;
    let floated = frame(pid, wid)?;
    let sibling_after = frame(pid, sibling)?;
    let first_attempts =
        frame_attempts(&mut log, first_start, pid, wid, sibling).map_err(log_error)?;
    let untile_proved = sibling_before != sibling_after && first_attempts.sibling > 0;
    if !untile_proved || floated != base || first_attempts.subject != 0 {
        return Ok(serde_json::json!({
            "outcome": "float-placement-unproved", "first_press": first,
            "base": base.json(), "floated": floated.json(),
            "sibling_before": sibling_before.json(), "sibling_after": sibling_after.json(),
            "subject_frame_attempts": first_attempts.subject,
            "sibling_frame_attempts": first_attempts.sibling,
        }));
    }
    let retile = post("float-g")?;
    let rotate = post("orientation-o")?;
    let rotated = frame(pid, wid)?;
    let rotated_sibling = frame(pid, sibling)?;
    let refloat_start = log.metadata().map_err(log_error)?.len();
    let refloat = post("float-g")?;
    let remembered = frame(pid, wid)?;
    let refloat_sibling = frame(pid, sibling)?;
    let refloat_attempts =
        frame_attempts(&mut log, refloat_start, pid, wid, sibling).map_err(log_error)?;
    let restored = rotated != base && remembered == base && refloat_attempts.subject == 1;
    let sibling_reflowed = refloat_sibling != rotated_sibling && refloat_attempts.sibling > 0;
    Ok(serde_json::json!({
        "outcome": if restored && sibling_reflowed { "float-placement" } else { "float-placement-unproved" },
        "caller": caller, "wid": wid,
        "first_press": first, "retile_press": retile, "rotate_press": rotate,
        "refloat_press": refloat, "base": base.json(), "floated": floated.json(),
        "sibling_before": sibling_before.json(), "sibling_after": sibling_after.json(),
        "subject_frame_attempts": first_attempts.subject,
        "sibling_frame_attempts": first_attempts.sibling,
        "rotated_tile": rotated.json(),
        "refloat": remembered.json(), "refloat_sibling_reflowed": sibling_reflowed,
        "refloat_subject_frame_attempts": refloat_attempts.subject,
        "refloat_sibling_frame_attempts": refloat_attempts.sibling,
        "remembered_frame_restored": restored,
    }))
}
