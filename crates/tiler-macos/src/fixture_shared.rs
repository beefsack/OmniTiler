#![forbid(unsafe_code)]

//! Generic primitives composed by the signed `fixture-leg` arms.
//!
//! Everything here is independent of an arm's staged proof type: bounded,
//! interruptible waits; complete-line product-log slicing and terminal
//! segments; exact display identity joins and pinned Mission Control
//! switches; owned-window spawn/join plus exact placement waits; and the safe
//! fullscreen exit/recovery gate. Arm-specific proof selectors stay with
//! their oracle in the arm module.
//!
//! The shared spawn path binds each joined window to the live leg before the
//! caller can place or post, and the placement wait refuses any membership
//! that is not the exact singleton. Recovery waits deliberately stop treating
//! an operator interrupt as a stop; exact teardown must still run.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::ffi;
use crate::fixture_post::{FixtureDriver, LiveTransport};
use crate::live_leg::{LiveLeg, LiveLegTransport};
use crate::mc_probe::{ActionBudget, TopologySnapshot};
use crate::space_probe::NativeSpaces;

pub(crate) const POLL_MS: u64 = 25;
pub(crate) const READY_WAIT_MS: u64 = 15_000;
pub(crate) const ENTRY_WAIT_MS: u64 = 8_000;
pub(crate) const GOTO_WAIT_MS: u64 = 4_000;
/// The product's native owner job runs under a 30 s budget
/// (`select_owner.rs:519`), so the harness terminal bound must cover the
/// whole job plus its publish/settle margin; a shorter bound would record a
/// legal slow leg as failure and race the harness's own recovery.
pub(crate) const TERMINAL_WAIT_MS: u64 = 35_000;
pub(crate) const FOCUS_WAIT_MS: u64 = 3_000;
/// Retained detached context (`close-absence ... retained=proved`) normally
/// lands with the first post-entry observation; the bound covers a slow
/// initial reread without ever accepting a blind sleep.
pub(crate) const CONTEXT_WAIT_MS: u64 = 8_000;
/// One startup frame transaction is one `frame-set` line; the quiet window
/// then only has to outlast the next observation cadence so a second plan
/// cannot land inside the audited span.
pub(crate) const STARTUP_QUIET_MS: u64 = 400;
pub(crate) const TERMINAL_SETTLE_MS: u64 = 200;
pub(crate) const EXIT_WAIT_MS: u64 = 8_000;

pub(crate) const FRAME_SET_PREFIX: &str = "tiler-macos tile frame-set ";
pub(crate) const NATIVE_WRITE_PREFIX: &str = crate::runtime_log::NATIVE_WINDOW_WRITE_PREFIX;

pub(crate) fn check_interrupted() -> Result<(), String> {
    if crate::space_drag_diag_live::diag_interrupted() {
        return Err("detached fixture interrupted".to_owned());
    }
    Ok(())
}

pub(crate) fn pump_for(ms: u64) -> Result<(), String> {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        check_interrupted()?;
        ffi::pump_runloop_once(POLL_MS);
    }
    check_interrupted()
}

/// One poll of a bounded wait. `Transient` keeps the last unreadable or
/// not-yet-exact observation for the timeout report while the wait keeps
/// polling; a hard `Err` from the closure still ends the wait at once so an
/// identity or topology fence is never relaxed into a transient.
pub(crate) enum Probe<T> {
    Ready(T),
    Pending,
    Transient(String),
}

#[derive(Clone, Copy)]
pub(crate) enum WaitMode {
    Forward,
    // An already-latched signal stops the experiment, not exact teardown.
    Recovery,
}

impl WaitMode {
    pub(crate) fn check(self) -> Result<(), String> {
        match self {
            Self::Forward => check_interrupted(),
            Self::Recovery => Ok(()),
        }
    }
}

pub(crate) fn wait<T>(
    label: &str,
    ms: u64,
    read: impl FnMut() -> Result<Probe<T>, String>,
) -> Result<T, String> {
    wait_in(WaitMode::Forward, label, ms, read)
}

pub(crate) fn wait_in<T>(
    mode: WaitMode,
    label: &str,
    ms: u64,
    mut read: impl FnMut() -> Result<Probe<T>, String>,
) -> Result<T, String> {
    let end = Instant::now() + Duration::from_millis(ms);
    let mut last = None;
    loop {
        mode.check()?;
        match read()? {
            Probe::Ready(value) => return Ok(value),
            Probe::Pending => {}
            Probe::Transient(error) => last = Some(error),
        }
        if Instant::now() >= end {
            return Err(match last {
                Some(error) => format!("{label} unproven within {ms}ms (last transient: {error})"),
                None => format!("{label} unproven within {ms}ms"),
            });
        }
        ffi::pump_runloop_once(POLL_MS);
    }
}

/// Bounded recovery wait for one positive exit proof. Recovery mode keeps
/// exact teardown running after an operator interrupt; a `None` observation
/// is still pending, never a proof.
pub(crate) fn await_exit_proof<E>(
    label: &str,
    ms: u64,
    mut prove: impl FnMut() -> Result<Option<E>, String>,
) -> Result<E, String> {
    wait_in(WaitMode::Recovery, label, ms, || match prove() {
        Ok(Some(value)) => Ok(Probe::Ready(value)),
        Ok(None) => Ok(Probe::Pending),
        Err(error) => Ok(Probe::Transient(error)),
    })
}

pub(crate) fn complete_lines(raw: &str) -> impl Iterator<Item = &str> {
    raw.split_inclusive('\n')
        .filter_map(|line| line.strip_suffix('\n'))
}

/// Byte length through the last complete line, so an audit span or leg
/// segment never starts in the middle of a record.
pub(crate) fn complete_len(raw: &str) -> u64 {
    raw.rfind('\n').map_or(0, |index| index as u64 + 1)
}

pub(crate) fn field_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split_whitespace().find_map(|token| {
        let (name, value) = token.split_once('=')?;
        (name == key).then_some(value)
    })
}

pub(crate) fn complete_span(raw: &str, start: u64) -> Result<(&str, u64), String> {
    if (raw.len() as u64) < start {
        return Err("product stderr shrank".to_owned());
    }
    let end = complete_len(raw);
    if end < start {
        return Err("product stderr rewound to a partial line".to_owned());
    }
    let span = raw
        .get(start as usize..end as usize)
        .ok_or_else(|| "product stderr slice is not a char boundary".to_owned())?;
    Ok((span, end))
}

/// Read the whole product stderr log as strict UTF-8. A lossy decode would
/// let a replacement character change the byte length, so recorded span
/// offsets could stop matching the file and a later slice could panic;
/// strict bytes keep string indices equal to file bytes. The product logs
/// only ASCII tokens, counts and hyphenated reasons, so invalid UTF-8 is
/// real corruption and fails closed.
pub(crate) fn read_stderr(path: &Path) -> Result<String, String> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map_err(|error| format!("product stderr is not valid UTF-8 ({error})")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("product stderr unreadable ({e})")),
    }
}

/// Bounded terminal segment over complete records only: wait until the
/// caller's lane predicate is satisfied, pump the settle window, then return
/// the settled complete span and its end offset. A refusal from the predicate
/// ends the wait at once; nothing is retried into acceptance.
pub(crate) fn await_complete_segment(
    path: &Path,
    offset: u64,
    label: &str,
    ready: impl Fn(&str) -> Result<bool, String>,
) -> Result<(String, u64), String> {
    let deadline = Instant::now() + Duration::from_millis(TERMINAL_WAIT_MS);
    loop {
        check_interrupted()?;
        let raw = read_stderr(path)?;
        let (span, _) = complete_span(&raw, offset)?;
        if ready(span)? {
            pump_for(TERMINAL_SETTLE_MS)?;
            let settled = read_stderr(path)?;
            let (span, end) = complete_span(&settled, offset)?;
            return Ok((span.to_owned(), end));
        }
        if Instant::now() >= deadline {
            return Err(format!("{label} terminal absent"));
        }
        ffi::pump_runloop_once(50);
    }
}

pub(crate) struct WriteAudit {
    pub(crate) records: usize,
    pub(crate) fenced: usize,
    pub(crate) kinds: Vec<&'static str>,
}

/// The audited no-write criterion: over `[audit_start, EOF)` no
/// `native-window-write` record naming the exact member may report `called`.
/// A `fenced-no-call` is a proved no-call: the product announced the fence
/// without entering a setter, so it is counted (and warned) rather than
/// refused. A prefix-bearing line whose grammar or token fails refuses when
/// it proves the member identity or leaves the identity ambiguous (truncated,
/// reordered, non-decimal, extra fields); only a fully proved foreign window
/// is ignored. The span must be non-empty, start on a line boundary, and end
/// on a complete record, so a missing or truncated log can never pass as a
/// vacuous audit.
pub(crate) fn scan_writes(span: &str, pid: u32, wid: u32) -> Result<WriteAudit, String> {
    use crate::runtime_log::{NativeWindowWriteLine, NativeWriteOutcome};
    if span.is_empty() {
        return Err("no-write audit span is empty".to_owned());
    }
    if !span.ends_with('\n') {
        return Err("no-write audit span ends in an incomplete record".to_owned());
    }
    let mut audit = WriteAudit {
        records: 0,
        fenced: 0,
        kinds: Vec::new(),
    };
    for line in complete_lines(span) {
        match crate::runtime_log::classify_native_window_write(line) {
            NativeWindowWriteLine::NotRecord => {}
            NativeWindowWriteLine::Record(record) if record.pid == pid && record.wid == wid => {
                audit.records += 1;
                match record.outcome {
                    NativeWriteOutcome::Called => {
                        return Err(format!(
                            "product native setter call names the member (kind={})",
                            record.kind.as_str()
                        ));
                    }
                    NativeWriteOutcome::FencedNoCall => {
                        audit.fenced += 1;
                        audit.kinds.push(record.kind.as_str());
                    }
                }
            }
            NativeWindowWriteLine::Record(_) => {}
            NativeWindowWriteLine::Refused {
                pid: line_pid,
                wid: line_wid,
                reason,
            } => {
                if line_pid == Some(pid) && line_wid == Some(wid) {
                    return Err(format!("refused audit record names the member ({reason})"));
                }
                if line_pid.is_none() || line_wid.is_none() {
                    return Err(format!("ambiguous audit record ({reason})"));
                }
            }
        }
    }
    Ok(audit)
}

/// Accepted audit terminal evidence: the product's own exit body proves a
/// clean shutdown and zero worker failures. Absence itself is proved
/// separately by the quiesce gate; this checks the product did not hide a
/// post-announcement crash or failed worker behind a clean-looking stderr.
pub(crate) fn terminal_clean(body: &Value) -> Result<(), String> {
    if body.get("shutdown_clean") != Some(&Value::Bool(true)) {
        return Err("product terminal evidence is not shutdown_clean:true".to_owned());
    }
    if body.get("workers_failed").and_then(Value::as_u64) != Some(0) {
        return Err("product terminal evidence does not prove workers_failed:0".to_owned());
    }
    Ok(())
}

/// Accepted terminal evidence: the quiesce gate retains the owned run
/// directory until fixture shutdown, so the product's own `outcome.json`
/// body is still readable here. A body is accepted only with
/// `shutdown_clean:true` and `workers_failed:0`.
pub(crate) fn read_terminal(product_dir: &Path) -> Result<Value, String> {
    let raw = std::fs::read_to_string(product_dir.join("outcome.json"))
        .map_err(|e| format!("product terminal evidence unreadable ({e})"))?;
    let body: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("product terminal evidence is not JSON ({e})"))?;
    terminal_clean(&body)?;
    Ok(body)
}

/// Startup progress over complete records: whether the exact member has a
/// completed `frame-set` line (any terminal outcome) and how many member
/// frame records and setter records exist. The caller resets its quiet clock
/// whenever the count grows.
pub(crate) fn startup_progress(raw: &str, pid: u32, wid: u32) -> (bool, usize) {
    let (pid_text, wid_text) = (pid.to_string(), wid.to_string());
    let (mut frame_set, mut records) = (false, 0);
    for line in complete_lines(raw) {
        if field_value(line, "pid") != Some(pid_text.as_str())
            || field_value(line, "wid") != Some(wid_text.as_str())
        {
            continue;
        }
        if line.starts_with(FRAME_SET_PREFIX) {
            frame_set = true;
            records += 1;
        } else if line.starts_with(NATIVE_WRITE_PREFIX) {
            records += 1;
        }
    }
    (frame_set, records)
}

/// B1: one complete startup `frame-set` for the exact member, then a short
/// window with no later member frame or setter record (each one resets the
/// clock). `frame-set` is printed only after the whole fenced transaction
/// returns, so its presence proves the startup write is over; the quiet
/// window keeps a second plan from landing inside the audited span.
pub(crate) fn await_startup_settled(path: &Path, pid: u32, wid: u32) -> Result<(), String> {
    wait("startup frame-set", ENTRY_WAIT_MS, || {
        let raw = read_stderr(path)?;
        Ok(if startup_progress(&raw, pid, wid).0 {
            Probe::Ready(())
        } else {
            Probe::Pending
        })
    })?;
    let deadline = Instant::now() + Duration::from_millis(ENTRY_WAIT_MS);
    let mut records = startup_progress(&read_stderr(path)?, pid, wid).1;
    let mut quiet_since = Instant::now();
    loop {
        check_interrupted()?;
        let raw = read_stderr(path)?;
        let (frame_set, count) = startup_progress(&raw, pid, wid);
        if !frame_set {
            return Err("startup frame-set record disappeared".to_owned());
        }
        if count < records {
            return Err("startup member records rewound".to_owned());
        }
        if count > records {
            records = count;
            quiet_since = Instant::now();
        }
        if quiet_since.elapsed() >= Duration::from_millis(STARTUP_QUIET_MS) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "startup frame did not settle within {ENTRY_WAIT_MS}ms"
            ));
        }
        ffi::pump_runloop_once(POLL_MS);
    }
}

pub(crate) struct Phases {
    start: Instant,
    last: u128,
    entries: Vec<Value>,
}

impl Phases {
    pub(crate) fn start() -> Self {
        Self {
            start: Instant::now(),
            last: 0,
            entries: Vec::new(),
        }
    }
    pub(crate) fn mark(&mut self, name: &str) -> Result<(), String> {
        let at = self.start.elapsed().as_millis();
        if at < self.last {
            return Err(format!("phase {name} is not monotonic"));
        }
        self.last = at;
        self.entries.push(json!({"phase": name, "at_ms": at}));
        Ok(())
    }
    pub(crate) fn value(&self) -> Value {
        Value::Array(self.entries.clone())
    }
}

pub(crate) fn snapshot() -> Result<TopologySnapshot, String> {
    crate::mc_lifecycle::live::fresh_snapshot().map_err(|e| e.to_string())
}

pub(crate) fn other_equal(
    start: &TopologySnapshot,
    now: &TopologySnapshot,
    pinned: usize,
) -> Result<(), String> {
    if start.displays.len() != now.displays.len() {
        return Err("display count changed".to_owned());
    }
    for (index, (before, after)) in start.displays.iter().zip(&now.displays).enumerate() {
        if index != pinned
            && (before.identifier != after.identifier
                || before.spaces != after.spaces
                || before.current != after.current)
        {
            return Err(format!("foreign display {index} changed"));
        }
    }
    Ok(())
}

pub(crate) fn row_order(
    row: &[u64],
    expected: &[u64],
    fullscreen: Option<u64>,
) -> Result<(), String> {
    if let Some(fs) = fullscreen
        && row.iter().filter(|sid| **sid == fs).count() != 1
    {
        return Err(format!("fullscreen surface {fs} is not one row entry"));
    }
    let ordinary: Vec<u64> = row
        .iter()
        .copied()
        .filter(|sid| Some(*sid) != fullscreen)
        .collect();
    (ordinary == expected)
        .then_some(())
        .ok_or_else(|| format!("ordinary order {ordinary:?} is not {expected:?}"))
}

pub(crate) fn ordinal(row: &[u64], sid: u64) -> Result<u32, String> {
    let ordinal = row
        .iter()
        .position(|entry| *entry == sid)
        .map(|index| index as u32 + 1)
        .ok_or_else(|| format!("Space {sid} is absent"))?;
    (1..=9)
        .contains(&ordinal)
        .then_some(ordinal)
        .ok_or_else(|| format!("Space {sid} ordinal {ordinal} is past Desktop-9"))
}

pub(crate) fn singleton_window_space(wid: u32) -> Result<u64, String> {
    match ffi::sls_spaces_for_window(wid)
        .map_err(|e| e.to_string())?
        .as_slice()
    {
        [space] => Ok(*space),
        spaces => Err(format!(
            "window {wid} is not a singleton Space member ({spaces:?})"
        )),
    }
}

pub(crate) fn require_last_empty(
    leg: &mut LiveLeg<LiveLegTransport>,
    display: usize,
    target: u64,
    label: &str,
) -> Result<(), String> {
    let now = snapshot()?;
    let row = now
        .displays
        .get(display)
        .ok_or_else(|| format!("{label} display absent"))?;
    if row.spaces.last() != Some(&target) {
        return Err(format!("{label} target {target} is not the last Desktop"));
    }
    if row.spaces.iter().filter(|sid| **sid == target).count() != 1 {
        return Err(format!(
            "{label} target {target} is not exactly one row entry"
        ));
    }
    leg.transport_mut()
        .space_require_empty(target)
        .map_err(|e| format!("{label} target is not empty ({e})"))?;
    Ok(())
}

pub(crate) fn create_owned(
    leg: &mut LiveLeg<LiveLegTransport>,
    display: usize,
    before: &[u64],
) -> Result<u64, String> {
    check_interrupted()?;
    let created = leg
        .transport_mut()
        .space_create(display)
        .map_err(|e| format!("owned Desktop creation refused ({e})"))?;
    leg.note_owned_space(display, created.sid);
    if let Some(shortfall) = created
        .mc
        .shortfall_text("detached-fullscreen owned Desktop create")
    {
        return Err(shortfall);
    }
    leg.transport_mut()
        .space_require_empty(created.sid)
        .map_err(|e| format!("new owned Desktop is not empty ({e})"))?;
    let after = snapshot()?;
    let row = &after
        .displays
        .get(display)
        .ok_or("display absent after owned creation")?
        .spaces;
    let ordinary: Vec<u64> = row
        .iter()
        .copied()
        .filter(|sid| *sid != created.sid)
        .collect();
    if row.iter().filter(|sid| **sid == created.sid).count() != 1 || ordinary != before {
        return Err("owned Desktop was not exactly one ordered append".to_owned());
    }
    Ok(created.sid)
}

/// One display joined exactly by CG id, public UUID, and its unique fresh
/// SLS Space row. `bounds` are CG/AX top-left points converted from the
/// AppKit frame; `scale` belongs to the same screen.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct JoinedDisplay {
    pub(crate) row: usize,
    pub(crate) cg_id: u32,
    pub(crate) uuid: String,
    pub(crate) bounds: crate::topology::PointsRect,
    pub(crate) scale: f64,
}

/// The exact two-display join, oriented by the CG main display. Roles are
/// selected by the arm, never by row or screen position.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct JoinedDisplays {
    pub(crate) main: JoinedDisplay,
    pub(crate) non_main: JoinedDisplay,
}

impl JoinedDisplays {
    /// The role-selected pinned display and its untouched sibling. Only the
    /// arm knows its role; the join itself stays role-agnostic.
    pub(crate) fn split(
        &self,
        role: crate::fixture_leg::DetachedDisplayRole,
    ) -> (&JoinedDisplay, &JoinedDisplay) {
        use crate::fixture_leg::DetachedDisplayRole::{Main, NonMain};
        match role {
            Main => (&self.main, &self.non_main),
            NonMain => (&self.non_main, &self.main),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DisplayPin {
    pub(crate) row: usize,
    pub(crate) cg_id: u32,
    pub(crate) uuid: String,
}

impl DisplayPin {
    pub(crate) fn from_joined(display: &JoinedDisplay) -> Self {
        Self {
            row: display.row,
            cg_id: display.cg_id,
            uuid: display.uuid.clone(),
        }
    }
}

/// Join exactly two extended displays to their SLS rows: two NSScreens, two
/// SLS rows, separate Spaces, unique non-zero CG ids and public UUIDs, and an
/// exact UUID-to-row join on both sides through
/// [`crate::topology::unique_row_for_display`]. Never positional.
pub(crate) fn join_two_displays(
    rows: &[ffi::SlsDisplayRow],
    screens: &[ffi::NsDisplay],
    separate: Option<bool>,
    main_cg_id: u32,
) -> Result<JoinedDisplays, String> {
    if separate != Some(true) {
        return Err("the two-display fixture needs Displays-have-separate-Spaces".to_owned());
    }
    if rows.len() != 2 {
        return Err(format!(
            "the two-display fixture needs exactly two SLS Space rows (read {})",
            rows.len()
        ));
    }
    if screens.len() != 2 {
        return Err(format!(
            "the two-display fixture needs exactly two NSScreens (read {})",
            screens.len()
        ));
    }
    if main_cg_id == 0 {
        return Err("the CG main display id is unreadable".to_owned());
    }
    let geometry = crate::topology::join_displays(screens);
    let mut seen_cg = std::collections::BTreeSet::new();
    let mut seen_uuid = std::collections::BTreeSet::new();
    let mut joined = Vec::with_capacity(geometry.len());
    for display in &geometry {
        if display.cg_id == 0 || !seen_cg.insert(display.cg_id) {
            return Err("native display identity is absent or repeats".to_owned());
        }
        let uuid = display
            .uuid
            .clone()
            .ok_or("a native display UUID is unreadable")?;
        if !seen_uuid.insert(uuid.clone()) {
            return Err("native display UUID repeats".to_owned());
        }
        let bounds = display
            .cg_bounds
            .ok_or("a native display has no converted CG bounds")?;
        if !(bounds.w.is_finite()
            && bounds.h.is_finite()
            && bounds.x.is_finite()
            && bounds.y.is_finite()
            && bounds.w > 0.0
            && bounds.h > 0.0)
        {
            return Err("a native display has degenerate CG bounds".to_owned());
        }
        let row = crate::topology::unique_row_for_display(rows, &uuid)?;
        if rows[row].spaces.is_empty() {
            return Err("a joined SLS row has no Desktops".to_owned());
        }
        joined.push(JoinedDisplay {
            row,
            cg_id: display.cg_id,
            uuid,
            bounds,
            scale: display.scale,
        });
    }
    let Ok([first, second]) = <[JoinedDisplay; 2]>::try_from(joined) else {
        return Err("display join did not produce two displays".to_owned());
    };
    let (main, non_main) = match (first.cg_id == main_cg_id, second.cg_id == main_cg_id) {
        (true, false) => (first, second),
        (false, true) => (second, first),
        _ => return Err("the main CG display is not exactly one of the two displays".to_owned()),
    };
    if main.row == non_main.row {
        return Err("the two displays join to the same SLS row".to_owned());
    }
    Ok(JoinedDisplays { main, non_main })
}

/// Join exactly one display — the CG main — to its SLS row for the
/// born-fullscreen arm: one NSScreen, one SLS row, a non-zero CG id equal
/// to main, a public UUID, finite converted bounds with Desktops, and an
/// exact UUID-to-row join. Never positional.
pub(crate) fn join_one_display(
    rows: &[ffi::SlsDisplayRow],
    screens: &[ffi::NsDisplay],
    main_cg_id: u32,
) -> Result<JoinedDisplay, String> {
    if rows.len() != 1 {
        return Err(format!(
            "born-detached needs exactly one SLS Space row (read {})",
            rows.len()
        ));
    }
    if screens.len() != 1 {
        return Err(format!(
            "born-detached needs exactly one NSScreen (read {})",
            screens.len()
        ));
    }
    if main_cg_id == 0 {
        return Err("the CG main display id is unreadable".to_owned());
    }
    let geometry = crate::topology::join_displays(screens);
    let [display] = geometry.as_slice() else {
        return Err("single-display geometry unreadable".to_owned());
    };
    if display.cg_id == 0 || display.cg_id != main_cg_id {
        return Err("the sole display is not the CG main display".to_owned());
    }
    let uuid = display
        .uuid
        .clone()
        .ok_or("a native display UUID is unreadable")?;
    let bounds = display
        .cg_bounds
        .ok_or("the sole display has no converted CG bounds")?;
    if !(bounds.w.is_finite()
        && bounds.h.is_finite()
        && bounds.x.is_finite()
        && bounds.y.is_finite()
        && bounds.w > 0.0
        && bounds.h > 0.0)
    {
        return Err("the sole display has degenerate CG bounds".to_owned());
    }
    let row = crate::topology::unique_row_for_display(rows, &uuid)?;
    if rows[row].spaces.is_empty() {
        return Err("the joined SLS row has no Desktops".to_owned());
    }
    Ok(JoinedDisplay {
        row,
        cg_id: display.cg_id,
        uuid,
        bounds,
        scale: display.scale,
    })
}

pub(crate) fn bind_composite_display(
    rows: &[ffi::SlsDisplayRow],
    secondary: bool,
) -> Result<DisplayPin, String> {
    use core_graphics::display::CGDisplay;

    let screens = ffi::ns_display_snapshot()?;
    let mut active =
        CGDisplay::active_displays().map_err(|_| "active CG display set unreadable")?;
    let mut joined: Vec<_> = screens.iter().map(|screen| screen.cg_id).collect();
    active.sort_unstable();
    joined.sort_unstable();
    if active != joined
        || active
            .iter()
            .any(|&id| CGDisplay::new(id).is_in_mirror_set())
    {
        return Err("qualification requires an exact join of non-mirrored displays".to_owned());
    }
    pin_display(
        rows,
        &screens,
        ffi::ns_separate_spaces(),
        CGDisplay::main().id,
        secondary,
    )
}

/// Pin the signed CompositeReadback qualification target display by its
/// exact `(row, CG id, UUID)` triple, never by position. The default
/// target is the CG main display; `secondary` selects the unique
/// non-main display and refuses unless exactly two extended displays
/// are joined; an explicit secondary target never falls back to main.
/// This is an exact ID/UUID join only (screen CG id + UUID against the
/// SLS rows); display geometry is not consulted. Every joined display
/// must join uniquely to an SLS row by UUID, every captured row must be
/// first/current (Desktop 1 current), and a multi-display pin
/// additionally requires Displays-have-separate-Spaces (no unified or
/// mirrored session; the live preflight further refuses any display in
/// a mirror set). The retained single-display procedure (one row,
/// Desktop 1 current) pins through this same path. Unsupported or
/// ambiguously joined topologies refuse before any append.
pub(crate) fn pin_display(
    rows: &[ffi::SlsDisplayRow],
    screens: &[ffi::NsDisplay],
    separate_spaces: Option<bool>,
    main_cg_id: u32,
    secondary: bool,
) -> Result<DisplayPin, String> {
    if screens.is_empty() || rows.is_empty() {
        return Err("composite pin requires at least one joined display and SLS row".to_owned());
    }
    if screens.len() != rows.len() {
        return Err(format!(
            "composite pin requires an exact display/row join (read {} displays and {} SLS rows); refusing ambiguous attribution",
            screens.len(),
            rows.len()
        ));
    }
    if main_cg_id == 0 {
        return Err("CG main display id is unreadable; refusing composite pin".to_owned());
    }
    if screens.len() > 1 && separate_spaces != Some(true) {
        return Err(
            "multi-display composite pin needs Displays-have-separate-Spaces (no unified/mirrored session)"
                .to_owned(),
        );
    }
    let mut seen_cg = std::collections::BTreeSet::new();
    let mut seen_uuid = std::collections::BTreeSet::new();
    for display in screens {
        if display.cg_id == 0 || !seen_cg.insert(display.cg_id) {
            return Err("native display identity is absent or repeats".to_owned());
        }
        let uuid = display
            .uuid
            .as_deref()
            .ok_or("a native display UUID is unreadable; refusing composite pin")?;
        if uuid.is_empty() || !seen_uuid.insert(uuid) {
            return Err("native display UUID is absent or repeats".to_owned());
        }
    }
    for row in rows {
        if row.identifier.is_none()
            || row.spaces.is_empty()
            || row.current != row.spaces.first().copied()
        {
            return Err(
                "composite pin requires every captured row first/current (Desktop 1 current)"
                    .to_owned(),
            );
        }
    }
    // Exact-join every sibling too, so an ambiguously joined non-target
    // row refuses here rather than slipping into the preserved-rows proof.
    for display in screens {
        if let Some(uuid) = display.uuid.as_deref() {
            crate::topology::unique_row_for_display(rows, uuid)?;
        }
    }
    let main_index = screens
        .iter()
        .position(|display| display.cg_id == main_cg_id)
        .ok_or("CG main display is not one of the joined displays; refusing composite pin")?;
    let target_index = if secondary {
        if screens.len() != 2 {
            return Err(
                "secondary composite pin requires exactly two extended displays; refusing without fallback"
                    .to_owned(),
            );
        }
        if main_index == 0 { 1 } else { 0 }
    } else {
        main_index
    };
    let target = &screens[target_index];
    let uuid = target
        .uuid
        .as_deref()
        .ok_or("a native display UUID is unreadable; refusing composite pin")?;
    let row = crate::topology::unique_row_for_display(rows, uuid)?;
    Ok(DisplayPin {
        row,
        cg_id: target.cg_id,
        uuid: uuid.to_owned(),
    })
}

/// Scale-safe placement from the historical targeted Dock swipe fixture: winit
/// converts runtime positions with the window's current scale, so the
/// integer origin must fit inside the display under BOTH joined scales with
/// the 400x300 window plus a 160-point slack. `None` when it does not fit.
pub(crate) fn place_position(
    bounds: &crate::topology::PointsRect,
    scales: (f64, f64),
    window: (f64, f64),
) -> Option<[i32; 2]> {
    if !(bounds.x.is_finite()
        && bounds.y.is_finite()
        && bounds.w.is_finite()
        && bounds.h.is_finite()
        && scales.0.is_finite()
        && scales.1.is_finite())
    {
        return None;
    }
    let axis = |origin: f64, size: f64, window: f64| {
        let lo = (origin * scales.0).max(origin * scales.1).ceil();
        let hi = ((origin + size) * scales.0)
            .min((origin + size) * scales.1)
            .floor();
        (hi - lo >= window + 160.0).then_some((lo + (hi - lo - window) / 2.0) as i32)
    };
    Some([
        axis(bounds.x, bounds.w, window.0)?,
        axis(bounds.y, bounds.h, window.1)?,
    ])
}

/// The E1 scale-safe placement origin for a window on `target`, with the
/// window's current scale possibly coming from either joined display.
pub(crate) fn placement_on(target: &JoinedDisplay, other: &JoinedDisplay) -> Option<[i32; 2]> {
    place_position(&target.bounds, (target.scale, other.scale), (400.0, 300.0))
}

/// Prove a display is still the exact joined display with the requested
/// current Desktop and its joined row still holds it. Geometry (CG bounds
/// and scale) is re-read at every fence so a re-arrangement refuses.
pub(crate) fn joined_fence(
    display: &JoinedDisplay,
    current: u64,
    expected_displays: usize,
) -> Result<(), String> {
    let fresh = crate::ffi::ns_display_snapshot()?;
    let geometry = crate::topology::join_displays(&fresh);
    // Count is explicit by identity: the caller names the expected
    // display count (1 for the single-display arm, 2 otherwise) and any
    // drift refuses — the display is then found uniquely by CG id.
    if geometry.len() != expected_displays {
        return Err(format!(
            "display count changed during the fixture (read {}, want {expected_displays})",
            geometry.len()
        ));
    }
    let mut matches = geometry.iter().filter(|g| g.cg_id == display.cg_id);
    let joined = match (matches.next(), matches.next()) {
        (Some(joined), None) => joined,
        _ => {
            return Err(format!("display {} is not uniquely present", display.cg_id));
        }
    };
    if joined.uuid.as_deref() != Some(display.uuid.as_str())
        || joined.cg_bounds != Some(display.bounds)
        || joined.scale != display.scale
    {
        return Err(format!(
            "display {} geometry or identity changed",
            display.cg_id
        ));
    }
    let rows = crate::ffi::sls_display_rows()?;
    let row = crate::topology::unique_row_for_display(&rows, &display.uuid)?;
    if row != display.row || rows[row].current != Some(current) {
        return Err(format!(
            "display {} is not current on its joined Desktop {current}",
            display.cg_id
        ));
    }
    Ok(())
}

/// Placement precondition: the target display is on its owned source Space,
/// the other display is untouched, and the subject/sibling/other window are
/// exact singleton members. Read-only.
pub(crate) fn placement_fence(
    target: &JoinedDisplay,
    target_current: u64,
    other: &JoinedDisplay,
    other_current: u64,
    members: &[(u32, u64)],
) -> Result<(), String> {
    // One physical display joined as both sides (born arm): fence it once
    // against the target current; the "other" expectation is the target's
    // own current, never a distinct starting Desktop.
    if other.cg_id == target.cg_id {
        if other.uuid != target.uuid
            || other.row != target.row
            || other.bounds != target.bounds
            || other.scale != target.scale
        {
            return Err("single-display fence identity mismatch".to_owned());
        }
        joined_fence(target, target_current, 1)?;
    } else {
        joined_fence(target, target_current, 2)?;
        joined_fence(other, other_current, 2)?;
    }
    for (wid, sid) in members {
        if crate::ffi::sls_spaces_for_window(*wid)
            .map_err(|e| e.to_string())?
            .as_slice()
            != [*sid]
        {
            return Err(format!(
                "owned window {wid} is not the exact member of its source Desktop"
            ));
        }
    }
    Ok(())
}

/// Spawn one fixture window through the shared spawn/join path, place it
/// through the nonce-gated frame setter, and prove it is the exact singleton
/// member of `sid`. The placement precondition runs inside the setter exactly
/// before the frame write.
#[allow(clippy::too_many_arguments)] // one ordered spawn+place input each
pub(crate) fn spawn_join_placed(
    leg: &mut LiveLeg<LiveLegTransport>,
    pid: u32,
    socket: &str,
    nonce: &str,
    caller: &str,
    sid: u64,
    position: [i32; 2],
    driver: &FixtureDriver<'_, LiveTransport>,
    require: impl FnOnce() -> Result<(), String>,
) -> Result<(String, u32), String> {
    check_interrupted()?;
    let callers = [caller.to_owned()];
    let joined = crate::fixture_leg::spawn_join_owned_windows(leg, pid, socket, nonce, &callers)?;
    let [window] = joined.as_slice() else {
        return Err(format!("fixture window {caller} did not join uniquely"));
    };
    check_interrupted()?;
    driver.place_window(window, position, || {
        check_interrupted()?;
        require()
    })?;
    crate::fixture_owned_space::await_window_on_owned_space(
        window.1,
        sid,
        "fixture window placement",
        ENTRY_WAIT_MS,
    )?;
    check_interrupted()?;
    Ok(joined.into_iter().next().expect("one joined window"))
}

pub(crate) fn goto(
    mode: WaitMode,
    pin: &DisplayPin,
    target: u64,
    prior: &TopologySnapshot,
    member: Option<(u32, u64)>,
) -> Result<(), String> {
    let source = prior
        .displays
        .get(pin.row)
        .and_then(|row| row.current)
        .ok_or("pinned source current unreadable")?;
    let check_source = || {
        mode.check()?;
        let fresh = snapshot()?;
        if fresh.displays.get(pin.row).and_then(|row| row.current) != Some(source) {
            return Err("pinned source current moved".to_owned());
        }
        if let Some((wid, sid)) = member
            && ffi::sls_spaces_for_window(wid)
                .map_err(|e| e.to_string())?
                .as_slice()
                != [sid].as_slice()
        {
            return Err("pinned source member left its exact Space".to_owned());
        }
        Ok(())
    };
    let mut budget = ActionBudget::new(45);
    let outcome = crate::mc_lifecycle::live::fixture_acceptance_goto_pinned(
        target,
        (pin.row, pin.cg_id, pin.uuid.as_str()),
        prior,
        &mut budget,
        check_source,
    )
    .map_err(|e| e.to_string())?;
    if outcome.mc_open || outcome.close_error.is_some() {
        return Err("pinned switch left Mission Control open".to_owned());
    }
    wait_in(mode, "pinned switch", GOTO_WAIT_MS, || {
        let fresh = match snapshot() {
            Ok(fresh) => fresh,
            Err(error) => return Ok(Probe::Transient(error)),
        };
        let settled = fresh.displays.get(pin.row).and_then(|row| row.current) == Some(target)
            && crate::mc_probe::validate_goto_effect(prior, &fresh, pin.row, target).is_ok();
        Ok(if settled {
            Probe::Ready(())
        } else {
            Probe::Pending
        })
    })
}

/// One pinned switch from a fresh prior snapshot. Composition for callers
/// with no earlier snapshot to prove against.
pub(crate) fn goto_fresh(
    mode: WaitMode,
    pin: &DisplayPin,
    target: u64,
    member: Option<(u32, u64)>,
) -> Result<(), String> {
    goto(mode, pin, target, &snapshot()?, member)
}

pub(crate) const DIRECT_FOCUS_ROUTE: &str = "slps-front-direct-focused";

pub(crate) fn focus_matches(agreement: &crate::focus::FocusAgreement, pid: u32, wid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    agreement.workspace_pid == pid
        && agreement.ax_pid == pid
        && agreement.ax_wid == Some(wid)
        && agreement.cg_wid_owned
        && agreement.evidence_route == DIRECT_FOCUS_ROUTE
}

pub(crate) fn await_focus(
    pid: u32,
    wid: u32,
    activate: bool,
) -> Result<crate::focus::FocusAgreement, String> {
    let mut activated = !activate;
    wait("natural member focus", FOCUS_WAIT_MS, || {
        match crate::focus::read_agreement(pid, wid) {
            Ok(agreement) if focus_matches(&agreement, pid, wid) => Ok(Probe::Ready(agreement)),
            // The exact AXFocusedWindow route is the only accepted proof;
            // any other route observation is transient and keeps polling.
            Ok(agreement) => Ok(Probe::Transient(format!(
                "focus route {} is not the exact AXFocusedWindow route",
                agreement.evidence_route
            ))),
            Err(error) => {
                if !activated {
                    activated = true;
                    if let Ok(pid) = i32::try_from(pid) {
                        let _ = ffi::activate_app(pid);
                    }
                }
                Ok(Probe::Transient(error.to_string()))
            }
        }
    })
}

/// One controller recovery Mission-Control step is allowed only after the
/// exact product absence is proved. The gate stops the product once and
/// caches that proof; a refused proof refuses every later recovery step
/// without retrying the stop, so no MC is mutated on an unproved absence.
pub(crate) struct RecoveryGate {
    state: Option<Result<(), String>>,
}

impl RecoveryGate {
    pub(crate) const fn new() -> Self {
        Self { state: None }
    }
    /// Run the quiesce proof at most once and report whether it succeeded.
    pub(crate) fn attempt(&mut self, quiesce: impl FnOnce() -> Result<(), String>) -> bool {
        self.state.get_or_insert_with(quiesce).is_ok()
    }
    pub(crate) fn ensure(&mut self, leg: &mut LiveLeg<LiveLegTransport>) -> Result<(), String> {
        self.attempt(|| leg.quiesce_detached_product());
        match &self.state {
            Some(Ok(())) => Ok(()),
            Some(Err(error)) => Err(format!("recovery MC refused: {error}")),
            None => Err("recovery MC refused: product absence unproved".to_owned()),
        }
    }
    pub(crate) fn evidence(&self) -> Value {
        match &self.state {
            None => json!({"required": false}),
            Some(Ok(())) => json!({"required": true, "proved": true}),
            Some(Err(error)) => json!({"required": true, "proved": false, "error": error}),
        }
    }
    pub(crate) fn failure(&self) -> Option<&str> {
        match &self.state {
            Some(Err(error)) => Some(error.as_str()),
            None | Some(Ok(())) => None,
        }
    }
}

/// The only acceptance-success exit is a proved windowed retirement. A
/// fallback is restoration evidence only and fails the run even when every
/// measured leg passed.
pub(crate) fn acceptance_exit(outcome: &str, lingering: bool) -> Result<(), String> {
    if lingering || outcome != "retired" {
        return Err(format!(
            "windowed exit outcome '{outcome}' (lingering={lingering}) is not a proved retirement; detached acceptance not proved"
        ));
    }
    Ok(())
}

/// The exit a finished lifetime may attempt. A requested entry that already
/// proved its surface keeps the SID across a later entry or measurement
/// failure; only the product-absence quiesce gates the active exit.
pub(crate) const fn active_exit(quiesced: bool, sid: Option<u64>) -> Option<u64> {
    match sid {
        Some(surface) if quiesced => Some(surface),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ns(cg_id: u32, uuid: &str, x: f64, y: f64) -> ffi::NsDisplay {
        ffi::NsDisplay {
            cg_id,
            uuid: Some(uuid.to_owned()),
            frame: ffi::DisplayRect {
                x,
                y,
                w: 1440.0,
                h: 900.0,
            },
            visible: ffi::DisplayRect {
                x,
                y,
                w: 1440.0,
                h: 900.0,
            },
            scale: 2.0,
        }
    }

    fn row(identifier: Option<&str>, spaces: &[u64], current: Option<u64>) -> ffi::SlsDisplayRow {
        ffi::SlsDisplayRow {
            identifier: identifier.map(str::to_owned),
            spaces: spaces.to_vec(),
            current,
        }
    }

    #[test]
    fn pin_display_is_uuid_exact_for_main_secondary_and_single() {
        // Rows shuffled against screen order: the pin follows the UUID
        // join, never the row position. Main (cg 1) is row 1 here.
        let screens = vec![ns(1, "u1", 0.0, 0.0), ns(2, "u2", 1440.0, 0.0)];
        let rows = vec![
            row(Some("u2"), &[21, 22], Some(21)),
            row(Some("u1"), &[11, 12], Some(11)),
        ];
        assert_eq!(
            pin_display(&rows, &screens, Some(true), 1, false).unwrap(),
            DisplayPin {
                row: 1,
                cg_id: 1,
                uuid: "u1".to_owned(),
            }
        );
        assert_eq!(
            pin_display(&rows, &screens, Some(true), 1, true).unwrap(),
            DisplayPin {
                row: 0,
                cg_id: 2,
                uuid: "u2".to_owned(),
            }
        );
        // The retained single-display procedure still pins the sole main
        // display without a separate-Spaces reading, and an explicit
        // secondary target refuses there instead of falling back to main.
        let single = vec![ns(7, "u7", 0.0, 0.0)];
        let single_rows = vec![row(Some("u7"), &[71], Some(71))];
        assert_eq!(
            pin_display(&single_rows, &single, None, 7, false)
                .unwrap()
                .row,
            0
        );
        assert!(pin_display(&single_rows, &single, None, 7, true).is_err());
        // Main stays uniquely pinned across three extended displays; a
        // secondary target is ambiguous there and refuses without fallback.
        let three = vec![
            ns(1, "u1", 0.0, 0.0),
            ns(2, "u2", 1440.0, 0.0),
            ns(3, "u3", 2880.0, 0.0),
        ];
        let three_rows = vec![
            row(Some("u3"), &[31], Some(31)),
            row(Some("u1"), &[11], Some(11)),
            row(Some("u2"), &[21], Some(21)),
        ];
        assert_eq!(
            pin_display(&three_rows, &three, Some(true), 1, false)
                .unwrap()
                .row,
            1
        );
        assert!(pin_display(&three_rows, &three, Some(true), 1, true).is_err());
    }

    #[test]
    fn pin_display_refuses_ambiguous_or_unsupported_topologies() {
        let screens = vec![ns(1, "u1", 0.0, 0.0), ns(2, "u2", 1440.0, 0.0)];
        let rows = vec![
            row(Some("u1"), &[11], Some(11)),
            row(Some("u2"), &[21], Some(21)),
        ];
        // Multi-display needs separate Spaces: unified/mirrored refuses.
        for separate in [None, Some(false)] {
            assert!(pin_display(&rows, &screens, separate, 1, false).is_err());
            assert!(pin_display(&rows, &screens, separate, 1, true).is_err());
        }
        // Exact join only: mirrored/unified row counts and an absent or
        // zero main id never pin positionally.
        assert!(pin_display(&rows[..1], &screens, Some(true), 1, false).is_err());
        assert!(pin_display(&rows, &screens, Some(true), 99, false).is_err());
        assert!(pin_display(&rows, &screens, Some(true), 0, false).is_err());
        // Duplicate CG ids, duplicate UUIDs, and a missing UUID are ambiguous.
        let dup_cg = vec![ns(1, "u1", 0.0, 0.0), ns(1, "u2", 1440.0, 0.0)];
        assert!(pin_display(&rows, &dup_cg, Some(true), 1, false).is_err());
        let dup_uuid = vec![ns(1, "u1", 0.0, 0.0), ns(2, "u1", 1440.0, 0.0)];
        assert!(pin_display(&rows, &dup_uuid, Some(true), 1, false).is_err());
        let mut no_uuid = ns(2, "u2", 1440.0, 0.0);
        no_uuid.uuid = None;
        let missing_uuid = vec![ns(1, "u1", 0.0, 0.0), no_uuid];
        assert!(pin_display(&rows, &missing_uuid, Some(true), 1, false).is_err());
        // A duplicate row identifier makes the sibling join ambiguous too.
        let dup_rows = vec![
            row(Some("u1"), &[11], Some(11)),
            row(Some("u1"), &[12], Some(12)),
        ];
        assert!(pin_display(&dup_rows, &screens, Some(true), 1, false).is_err());
        // Every captured row must be first/current, sibling rows included.
        let drifted = vec![
            row(Some("u1"), &[11], Some(11)),
            row(Some("u2"), &[21, 22], Some(22)),
        ];
        assert!(pin_display(&drifted, &screens, Some(true), 1, false).is_err());
        assert!(pin_display(&drifted, &screens, Some(true), 1, true).is_err());
        // A zero CG id refuses.
        let zero_cg = vec![ns(0, "u1", 0.0, 0.0)];
        assert!(pin_display(&rows[..1], &zero_cg, None, 0, false).is_err());
    }
}
