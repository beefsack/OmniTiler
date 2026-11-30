#![forbid(unsafe_code)]

//! Development-only detached-fullscreen selection arm: one signed fixture
//! lifetime over two controller-owned Desktops (home `w0`, away `w1`) on the
//! pinned built-in display. Both exist before launch and `w0` never receives
//! a focus write. The subject enters native fullscreen through the fixture's
//! nonce path, the exact surface/member/output registration is published, and
//! three `select-N` posts are measured: redundant home (zero dispatch, exact
//! refusal), home-to-away (one typed fullscreen-to-user dispatch and same-op
//! terminal), and away-to-home from a focused sibling (one typed
//! user-to-fullscreen dispatch, terminal, and the exact native
//! `AXFocusedWindow` route on `w0`). AX on `w0` is read only while its Space
//! is current. Failure after a proved entry exits through the fixture's
//! windowed request and hands teardown `Retired`/`Fallback`/`Unsafe`; a
//! fallback is restoration evidence only and still fails the run, and a
//! request without a proved windowed transition is never reported as
//! success. Recovery Mission Control steps wait for proved product absence.
//!
//! The opt-in `detached-away-any` arm stages the same three posts on a
//! non-main extended display joined exactly by public CG id, UUID and fresh
//! SLS row (never position), then proves a trailing `select-0` reuse on each
//! of the two displays in the same controller lifetime: one on the untouched
//! main display and one on the pinned display, each arriving on its last
//! ordinary empty Desktop with unchanged ordered rows, unchanged foreign
//! current, zero member writes and no creation.

use std::path::Path;
use std::time::{Duration, Instant};

use core_graphics::display::CGDisplay;
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::ProbeModifier;
use crate::ffi::{self, SlsSpaceType};
use crate::fixture_gate::FixtureDetachedRegistration;
use crate::fixture_leg::{FOCUS_SETTLE_MS, join_fixture_windows, spawn_owned_windows};
use crate::fixture_post::{FixtureDriver, LiveTransport};
use crate::input_policy::InputPreset;
use crate::live_leg::{FixtureFullscreenExit, LiveLeg, LiveLegTransport};
use crate::mc_lifecycle::live;
use crate::mc_probe::{ActionBudget, TopologySnapshot};
use crate::runtime_log::{NativeWindowWriteLine, NativeWriteOutcome};
use crate::space_probe::NativeSpaces;

const POLL_MS: u64 = 25;
const READY_WAIT_MS: u64 = 15_000;
const ENTRY_WAIT_MS: u64 = 8_000;
const GOTO_WAIT_MS: u64 = 4_000;
/// The product's native owner job runs under a 30 s budget
/// (`select_owner.rs:519`), so the harness terminal bound must cover the
/// whole job plus its publish/settle margin; a shorter bound would record a
/// legal slow leg as failure and race the harness's own recovery.
const TERMINAL_WAIT_MS: u64 = 35_000;
const FOCUS_WAIT_MS: u64 = 3_000;
/// Retained detached context (`close-absence ... retained=proved`) normally
/// lands with the first post-entry observation; the bound covers a slow
/// initial reread without ever accepting a blind sleep.
const CONTEXT_WAIT_MS: u64 = 8_000;
/// One startup frame transaction is one `frame-set` line; the quiet window
/// then only has to outlast the next observation cadence so a second plan
/// cannot land inside the audited span.
const STARTUP_QUIET_MS: u64 = 400;
const TERMINAL_SETTLE_MS: u64 = 200;
const EXIT_WAIT_MS: u64 = 8_000;
const DISPATCH_PREFIX: &str = "tiler-macos fixture detached-select dispatch ";
const ACTION_PREFIX: &str = "tiler-macos dev select action=";
const DIRECT_FOCUS_ROUTE: &str = "slps-front-direct-focused";
const FRAME_SET_PREFIX: &str = "tiler-macos tile frame-set ";
const NATIVE_WRITE_PREFIX: &str = crate::runtime_log::NATIVE_WINDOW_WRITE_PREFIX;
const INDICATOR_PREFIX: &str = "tiler-macos dev indicator ";

fn check_interrupted() -> Result<(), String> {
    if crate::space_drag_diag_live::diag_interrupted() {
        return Err("detached fixture interrupted".to_owned());
    }
    Ok(())
}

fn pump_for(ms: u64) -> Result<(), String> {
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
enum Probe<T> {
    Ready(T),
    Pending,
    Transient(String),
}

#[derive(Clone, Copy)]
enum WaitMode {
    Forward,
    // An already-latched signal stops the experiment, not exact teardown.
    Recovery,
}

impl WaitMode {
    fn check(self) -> Result<(), String> {
        match self {
            Self::Forward => check_interrupted(),
            Self::Recovery => Ok(()),
        }
    }
}

fn wait<T>(
    label: &str,
    ms: u64,
    read: impl FnMut() -> Result<Probe<T>, String>,
) -> Result<T, String> {
    wait_in(WaitMode::Forward, label, ms, read)
}

fn wait_in<T>(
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

/// Only newline-terminated lines are records: a mid-flush tail is not one.
fn complete_lines(raw: &str) -> impl Iterator<Item = &str> {
    raw.split_inclusive('\n').filter_map(|line| line.strip_suffix('\n'))
}

/// Byte length through the last complete line, so an audit span or leg
/// segment never starts in the middle of a record.
fn complete_len(raw: &str) -> u64 {
    raw.rfind('\n').map_or(0, |index| index as u64 + 1)
}

fn field_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split_whitespace().find_map(|token| {
        let (name, value) = token.split_once('=')?;
        (name == key).then_some(value)
    })
}

/// One output's rows from the product's post-rebuild trace: the current
/// kind (`desktop` from a pager current row, `detached` from the model's
/// typed detached-home marker, `unknown` when nothing is current), its
/// current ordinal (`0` when unknown), and the visible/selectable ordinals.
/// `detached` names the model's proof, never pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OutputGroup {
    output: String,
    kind: &'static str,
    current: u32,
    visible: Vec<u32>,
    selectable: Vec<u32>,
}

/// One complete product indicator record: a hidden render (no rows) or an
/// applied rebuild with its per-output groups. Incomplete lines are not
/// records; a complete line this parser cannot read is a hard error.
#[derive(Debug, Clone, PartialEq, Eq)]
enum IndicatorRecord {
    Hidden { reason: String },
    Render { groups: Vec<OutputGroup> },
}

fn parse_ordinals(raw: &str) -> Result<Vec<u32>, String> {
    if raw == "-" {
        return Ok(Vec::new());
    }
    let mut ordinals = Vec::new();
    for token in raw.split(',') {
        let ordinal: u32 = token
            .parse()
            .map_err(|_| format!("ordinal token '{token}' is not decimal"))?;
        if ordinal == 0 {
            return Err("ordinal 0 is not a rendered row".to_owned());
        }
        if ordinals.contains(&ordinal) {
            return Err(format!("ordinal {ordinal} is duplicated"));
        }
        ordinals.push(ordinal);
    }
    Ok(ordinals)
}

fn parse_group(item: &str) -> Result<OutputGroup, String> {
    let parts: Vec<&str> = item.split(':').collect();
    let [output, kind, current, visible, selectable] = parts.as_slice() else {
        return Err(format!("group '{item}' is not output:kind:current:visible:selectable"));
    };
    if output.is_empty() {
        return Err("group output is empty".to_owned());
    }
    let kind = match *kind {
        "desktop" => "desktop",
        "detached" => "detached",
        "unknown" => "unknown",
        other => return Err(format!("group kind '{other}' is not desktop|detached|unknown")),
    };
    let current: u32 = current
        .parse()
        .map_err(|_| format!("group current '{current}' is not decimal"))?;
    if (kind == "unknown") != (current == 0) {
        return Err(format!("group kind {kind} does not match current ordinal {current}"));
    }
    let visible = parse_ordinals(visible)?;
    let selectable = parse_ordinals(selectable)?;
    if current != 0 && !visible.contains(&current) {
        return Err(format!("current ordinal {current} is not visible"));
    }
    if let Some(ordinal) = selectable.iter().find(|ordinal| !visible.contains(*ordinal)) {
        return Err(format!("selectable ordinal {ordinal} is not visible"));
    }
    Ok(OutputGroup { output: (*output).to_owned(), kind, current, visible, selectable })
}

fn indicator_record(line: &str) -> Result<Option<IndicatorRecord>, String> {
    let Some(rest) = line.strip_prefix(INDICATOR_PREFIX) else {
        return Ok(None);
    };
    if field_value(line, "complete") != Some("true") {
        return Ok(None);
    }
    if rest.starts_with("hidden ") {
        return Ok(Some(IndicatorRecord::Hidden {
            reason: field_value(line, "reason").unwrap_or("unknown").to_owned(),
        }));
    }
    if !rest.starts_with("rows=") {
        return Err(format!("indicator record is neither a render nor hidden ({rest})"));
    }
    field_value(line, "generation")
        .filter(|value| value.parse::<u64>().is_ok())
        .ok_or_else(|| "indicator render lacks a decimal generation".to_owned())?;
    let raw = field_value(line, "groups")
        .ok_or_else(|| "indicator render lacks groups".to_owned())?;
    let groups = if raw == "-" {
        Vec::new()
    } else {
        raw.split(';').map(parse_group).collect::<Result<Vec<_>, _>>()?
    };
    let mut outputs: Vec<&str> = Vec::with_capacity(groups.len());
    for group in &groups {
        if outputs.contains(&group.output.as_str()) {
            return Err(format!("output {} is grouped twice", group.output));
        }
        outputs.push(group.output.as_str());
    }
    Ok(Some(IndicatorRecord::Render { groups }))
}

fn latest_indicator_record(span: &str) -> Result<Option<IndicatorRecord>, String> {
    latest_indicator_after(complete_lines(span), 0)
}

fn latest_indicator_after<'a>(
    lines: impl Iterator<Item = &'a str>,
    start: usize,
) -> Result<Option<IndicatorRecord>, String> {
    let mut latest = None;
    for (index, line) in lines.enumerate() {
        if let Some(record) = indicator_record(line)?
            && index >= start
        {
            latest = Some(record);
        }
    }
    Ok(latest)
}

/// Baseline windowed-Home render: the newest complete render must name the
/// exact native display count, the exact pinned output key, a Desktop
/// current at the home ordinal, and both owned Desktops visible and
/// selectable.
#[derive(Debug, Clone)]
struct IndicatorBaseline {
    groups: Vec<OutputGroup>,
    home: u32,
    away: u32,
}

impl IndicatorBaseline {
    fn read(record: &IndicatorRecord, output: &str, displays: usize, home: u32, away: u32) -> Result<Self, String> {
        let IndicatorRecord::Render { groups } = record else {
            let IndicatorRecord::Hidden { reason } = record else { unreachable!() };
            return Err(format!("newest render is hidden ({reason})"));
        };
        if groups.len() != displays {
            return Err(format!("{} groups do not match {displays} native displays", groups.len()));
        }
        let matching: Vec<&OutputGroup> = groups.iter().filter(|group| group.output == output).collect();
        let [pinned] = matching.as_slice() else {
            return Err(format!("pinned output {output} is not exactly one group"));
        };
        if pinned.kind != "desktop" || pinned.current != home {
            return Err(format!("pinned output is {}:{} not desktop:{home}", pinned.kind, pinned.current));
        }
        for ordinal in [home, away] {
            if !pinned.selectable.contains(&ordinal) {
                return Err(format!("owned Desktop {ordinal} is not visible and selectable"));
            }
        }
        Ok(Self { groups: groups.clone(), home, away })
    }

    /// One measured phase: the newest render must keep the exact group set,
    /// the pinned output's typed current and both owned Desktops visible and
    /// selectable, and every other output's own current ordinal and rows
    /// exactly unchanged. Extra pinned rows (legitimate spare/ring
    /// evolution) are recorded, never refused.
    fn phase(&self, record: &IndicatorRecord, output: &str, kind: &'static str, current: u32) -> Result<Vec<OutputGroup>, String> {
        let IndicatorRecord::Render { groups } = record else {
            let IndicatorRecord::Hidden { reason } = record else { unreachable!() };
            return Err(format!("newest render is hidden ({reason})"));
        };
        if groups.len() != self.groups.len() {
            return Err(format!("{} groups are not the baseline {}", groups.len(), self.groups.len()));
        }
        let matching: Vec<&OutputGroup> = groups.iter().filter(|group| group.output == output).collect();
        let [pinned] = matching.as_slice() else {
            return Err(format!("pinned output {output} is not exactly one group"));
        };
        if pinned.kind != kind || pinned.current != current {
            return Err(format!("pinned output is {}:{} not {kind}:{current}", pinned.kind, pinned.current));
        }
        for ordinal in [self.home, self.away] {
            if !pinned.visible.contains(&ordinal) {
                return Err(format!("owned Desktop {ordinal} disappeared from the pinned output"));
            }
            if !pinned.selectable.contains(&ordinal) {
                return Err(format!("owned Desktop {ordinal} is no longer selectable"));
            }
        }
        for before in self.groups.iter().filter(|group| group.output != output) {
            let Some(after) = groups.iter().find(|group| group.output == before.output) else {
                return Err(format!("output {} disappeared", before.output));
            };
            if after.current != before.current {
                return Err(format!("output {} current {} is not the baseline {}", before.output, after.current, before.current));
            }
            if after.visible != before.visible {
                return Err(format!("output {} rows changed from the baseline", before.output));
            }
        }
        Ok(groups.clone())
    }
}

fn groups_json(groups: &[OutputGroup]) -> Value {
    let rows: Vec<Value> = groups
        .iter()
        .map(|group| {
            json!({
                "output": group.output,
                "kind": group.kind,
                "current": group.current,
                "visible": group.visible,
                "visible_count": group.visible.len(),
                "selectable": group.selectable,
            })
        })
        .collect();
    json!({"count": groups.len(), "rows": rows})
}

fn complete_span(raw: &str, start: u64) -> Result<(&str, u64), String> {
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

fn latest_record_since(path: &Path, start: u64) -> Result<Option<IndicatorRecord>, String> {
    latest_indicator_record(complete_span(&read_stderr(path)?, start)?.0)
}

/// Bounded baseline: wait only until the newest completed record is a
/// visible render (startup hidden records are not proof), then take that
/// newest render exactly as read. A completed render that contradicts the
/// native windowed-Home topology fails at once; an older matching record is
/// never retried into acceptance, and a later hidden render never masks it.
fn await_baseline(stderr: &Path, output: &str, displays: usize, home: u32, away: u32) -> Result<IndicatorBaseline, String> {
    wait("home indicator baseline", CONTEXT_WAIT_MS, || {
        match latest_record_since(stderr, 0)? {
            None | Some(IndicatorRecord::Hidden { .. }) => Ok(Probe::Pending),
            Some(record) => IndicatorBaseline::read(&record, output, displays, home, away).map(Probe::Ready),
        }
    })
}

/// Bounded phase wait: only the NEWEST completed record in `[start, EOF)`
/// can satisfy the phase, so an old matching record cannot stand in for a
/// newer hidden/nonmatching one; every intermediate mismatch stays a
/// transient until the product renders the settled state.
fn await_phase(
    label: &str,
    stderr: &Path,
    start: u64,
    baseline: &IndicatorBaseline,
    output: &str,
    kind: &'static str,
    current: u32,
) -> Result<Vec<OutputGroup>, String> {
    wait(label, CONTEXT_WAIT_MS, || {
        let Some(record) = latest_record_since(stderr, start)? else {
            return Ok(Probe::Pending);
        };
        match baseline.phase(&record, output, kind, current) {
            Ok(groups) => Ok(Probe::Ready(groups)),
            Err(error) => Ok(Probe::Transient(error)),
        }
    })
}

fn snapshot() -> Result<TopologySnapshot, String> { live::fresh_snapshot().map_err(|e| e.to_string()) }

fn cg_bounds(wid: u32) -> Result<ffi::CgBounds, String> {
    ffi::cg_window_list_basic().map_err(|e| format!("CG inventory unreadable ({e})"))?
        .into_iter().find(|row| row.wid == wid).map(|row| row.bounds)
        .ok_or_else(|| format!("CG row for member {wid} is absent"))
}

/// Read the whole product stderr log as strict UTF-8. A lossy decode would
/// let a replacement character change the byte length, so recorded span
/// offsets could stop matching the file and a later slice could panic;
/// strict bytes keep string indices equal to file bytes. The product logs
/// only ASCII tokens, counts and hyphenated reasons, so invalid UTF-8 is
/// real corruption and fails closed.
fn read_stderr(path: &Path) -> Result<String, String> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map_err(|error| format!("product stderr is not valid UTF-8 ({error})")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("product stderr unreadable ({e})")),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LegKind { Redundant, Away, Return }

impl LegKind {
    const fn name(self) -> &'static str {
        match self { Self::Redundant => "redundant", Self::Away => "away", Self::Return => "return" }
    }
}

#[derive(Debug, Clone)]
struct Expect { output: String, surface: u64, source: u64, target: u64, pid: u32, wid: u32 }

impl Expect {
    fn new(setup: &Prepared, pid: u32, sid: u64, source: u64, target: u64) -> Self {
        Self { output: crate::topology::output_key(setup.pin.cg_id), surface: sid, source, target, pid, wid: setup.w0.1 }
    }
    fn tail(&self) -> String {
        let kind = |sid: u64| if sid == self.surface { "fullscreen" } else { "user" };
        format!("output={} source={} source_kind={} target={} target_kind={} member={}_{} surface={}",
            self.output, self.source, kind(self.source), self.target, kind(self.target), self.pid, self.wid, self.surface)
    }
    fn reason(&self) -> String {
        format!("redundant-select surface={} member={}_{}", self.surface, self.pid, self.wid)
    }
    fn classify(&self, kind: LegKind, raw: &str) -> Result<usize, String> {
        let dispatches: Vec<&str> = raw.lines().filter(|line| line.starts_with(DISPATCH_PREFIX)).collect();
        if kind == LegKind::Redundant {
            let suffix = format!(" refused reason={} complete=false", self.reason());
            let mut terminals = raw.lines().filter_map(|line| line.strip_prefix(ACTION_PREFIX)).filter(|rest| {
                !rest.split_once(' ').is_some_and(|(_, phase)|
                    (phase.starts_with("submitted route=") && phase.ends_with(" complete=false"))
                        || (phase.starts_with("observed route=") && phase.rsplit_once(" complete=false observed_ms=")
                            .is_some_and(|(_, ms)| ms.parse::<u64>().is_ok())))
            });
            let valid = match (dispatches.as_slice(), terminals.next(), terminals.next()) {
                ([], Some(line), None) => line.strip_suffix(&suffix)
                    .and_then(|op| op.strip_prefix("op-"))
                    .is_some_and(|id| id.parse::<u64>().is_ok_and(|id| id != 0)),
                _ => false,
            };
            return valid.then_some(0).ok_or_else(|| "redundant leg needs zero dispatch and one exact op refusal".to_owned());
        }
        // Away/Return never refuse. The wait sees a refusal that lands
        // first, but a refusal appended after the success terminal still
        // rides the settled segment: reject either here.
        if let Some(line) = complete_refusal(raw) {
            return Err(format!("{} leg action refused: {line}", kind.name()));
        }
        let [line] = dispatches.as_slice() else { return Err(format!("{} leg dispatched {}, want one", kind.name(), dispatches.len())) };
        let Some((op, tail)) = line.strip_prefix(DISPATCH_PREFIX).and_then(|rest| rest.strip_prefix("op=")).and_then(|rest| rest.split_once(' ')) else {
            return Err("dispatch line is malformed".to_owned());
        };
        if tail != self.tail() { return Err(format!("{} dispatch tail does not match", kind.name())); }
        let applied: Vec<(&str, bool)> = raw.lines().filter_map(applied).collect();
        match applied.as_slice() {
            [(action, true)] if *action == op => Ok(1),
            _ => Err(format!("{} leg lacks one changed applied terminal", kind.name())),
        }
    }
}

fn applied(line: &str) -> Option<(&str, bool)> {
    let rest = line.strip_prefix(ACTION_PREFIX)?;
    let (op, rest) = rest.split_once(' ')?;
    let (changed, rest) = rest.strip_prefix("changed=")?.split_once(' ')?;
    let rest = rest.strip_prefix("caffeinate_reaped=")?.split_once(' ')?.1;
    if rest != "complete=true" { return None; }
    match changed { "true" => Some((op, true)), "false" => Some((op, false)), _ => None }
}

fn readiness_ordinals(line: &str, head: &str) -> Result<Vec<u8>, String> {
    let mut tokens = line.strip_prefix(head).ok_or("readiness fields do not match")?.split(' ');
    let count: usize = tokens.next().and_then(|t| t.strip_prefix("count=")).and_then(|v| v.parse().ok()).ok_or("readiness count malformed")?;
    let ordinals: Vec<u8> = tokens.map(|t| t.strip_prefix("ordinal=").and_then(|v| v.parse().ok()).filter(|o| (1..=9).contains(o)).ok_or("readiness ordinal malformed")).collect::<Result<_, _>>()?;
    (ordinals.len() == count).then_some(ordinals).ok_or_else(|| "readiness count does not match its ordinals".to_owned())
}

fn await_ready(path: &Path, preset: &str, role: &str, home: u32, away: u32) -> Result<Value, String> {
    let head = format!("{}preset={preset} role={role} gate=owned detached=armed ", crate::workspace_select::FIXTURE_SELECT_READINESS_PREFIX);
    wait("product readiness", READY_WAIT_MS, || {
        let raw = read_stderr(path)?;
        let mut lines = complete_lines(&raw).filter(|line| line.starts_with(crate::workspace_select::FIXTURE_SELECT_READINESS_PREFIX));
        let Some(line) = lines.next() else { return Ok(Probe::Pending) };
        if lines.next().is_some() { return Err("product emitted more than one readiness line".to_owned()); }
        let ordinals = readiness_ordinals(line, &head)?;
        if !ordinals.contains(&(home as u8)) || !ordinals.contains(&(away as u8)) {
            return Err("readiness ordinals do not prove both owned Desktops".to_owned());
        }
        Ok(Probe::Ready(json!({"preset": preset, "role": role, "detached": "armed", "ordinals": ordinals})))
    })
}

struct WriteAudit { records: usize, fenced: usize, kinds: Vec<&'static str> }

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
fn scan_writes(span: &str, pid: u32, wid: u32) -> Result<WriteAudit, String> {
    if span.is_empty() { return Err("no-write audit span is empty".to_owned()); }
    if !span.ends_with('\n') { return Err("no-write audit span ends in an incomplete record".to_owned()); }
    let mut audit = WriteAudit { records: 0, fenced: 0, kinds: Vec::new() };
    for line in complete_lines(span) {
        match crate::runtime_log::classify_native_window_write(line) {
            NativeWindowWriteLine::NotRecord => {}
            NativeWindowWriteLine::Record(record) if record.pid == pid && record.wid == wid => {
                audit.records += 1;
                match record.outcome {
                    NativeWriteOutcome::Called => {
                        return Err(format!("product native setter call names the member (kind={})", record.kind.as_str()));
                    }
                    NativeWriteOutcome::FencedNoCall => {
                        audit.fenced += 1;
                        audit.kinds.push(record.kind.as_str());
                    }
                }
            }
            NativeWindowWriteLine::Record(_) => {}
            NativeWindowWriteLine::Refused { pid: line_pid, wid: line_wid, reason } => {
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
fn terminal_clean(body: &Value) -> Result<(), String> {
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
fn read_terminal(product_dir: &Path) -> Result<Value, String> {
    let raw = std::fs::read_to_string(product_dir.join("outcome.json"))
        .map_err(|e| format!("product terminal evidence unreadable ({e})"))?;
    let body: Value = serde_json::from_str(&raw).map_err(|e| format!("product terminal evidence is not JSON ({e})"))?;
    terminal_clean(&body)?;
    Ok(body)
}

/// Startup progress over complete records: whether the exact member has a
/// completed `frame-set` line (any terminal outcome) and how many member
/// frame records and setter records exist. The caller resets its quiet clock
/// whenever the count grows.
fn startup_progress(raw: &str, pid: u32, wid: u32) -> (bool, usize) {
    let (pid_text, wid_text) = (pid.to_string(), wid.to_string());
    let (mut frame_set, mut records) = (false, 0);
    for line in complete_lines(raw) {
        if field_value(line, "pid") != Some(pid_text.as_str()) || field_value(line, "wid") != Some(wid_text.as_str()) {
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
fn await_startup_settled(path: &Path, pid: u32, wid: u32) -> Result<(), String> {
    wait("startup frame-set", ENTRY_WAIT_MS, || {
        let raw = read_stderr(path)?;
        Ok(if startup_progress(&raw, pid, wid).0 { Probe::Ready(()) } else { Probe::Pending })
    })?;
    let deadline = Instant::now() + Duration::from_millis(ENTRY_WAIT_MS);
    let mut records = startup_progress(&read_stderr(path)?, pid, wid).1;
    let mut quiet_since = Instant::now();
    loop {
        check_interrupted()?;
        let raw = read_stderr(path)?;
        let (frame_set, count) = startup_progress(&raw, pid, wid);
        if !frame_set { return Err("startup frame-set record disappeared".to_owned()); }
        if count < records { return Err("startup member records rewound".to_owned()); }
        if count > records {
            records = count;
            quiet_since = Instant::now();
        }
        if quiet_since.elapsed() >= Duration::from_millis(STARTUP_QUIET_MS) { return Ok(()); }
        if Instant::now() >= deadline { return Err(format!("startup frame did not settle within {ENTRY_WAIT_MS}ms")); }
        ffi::pump_runloop_once(POLL_MS);
    }
}

fn close_absence(line: &str, pid: &str, wid: &str, surface: &str) -> bool {
    line.starts_with("tiler-diag stage=close-absence ")
        && field_value(line, "pid") == Some(pid)
        && field_value(line, "wid") == Some(wid)
        && field_value(line, "detached") == Some(surface)
        && field_value(line, "retained") == Some("proved")
}

/// The pinned output's logical view bound to the fixture's independently
/// proved home Desktop in a windowed observation.
///
/// The product publishes this mapping only while a scope is held: the
/// `stage=hold` line names the output's retained `logical` view and the
/// `detached-apply` line of the *same observation* names `space-<home_sid>`
/// as that output's current native Desktop with no detached surface. The
/// fixture separately proved (before the entry request) that the member is
/// the singleton of `home_sid`, so this is the logical home the product
/// itself bound to the member's retained Desktop. Conflicting mappings for
/// the same home are refused rather than resolved.
fn retained_home_logical<'a>(
    span: &'a str,
    output: &str,
    home_sid: u64,
) -> Result<Option<&'a str>, String> {
    let home = format!("space-{home_sid}");
    let lines: Vec<&str> = complete_lines(span).collect();
    let windowed_apply = |obs: &str| {
        lines.iter().any(|line| {
            line.starts_with("tiler-macos dev detached-apply ")
                && field_value(line, "out") == Some(output)
                && field_value(line, "obs") == Some(obs)
                && field_value(line, "current_known") == Some("true")
                && field_value(line, "desktop") == Some(home.as_str())
                && field_value(line, "detached") == Some("-/-")
                && field_value(line, "proof") == Some("-")
        })
    };
    let mut logical = None;
    for line in &lines {
        if !line.starts_with("tiler-diag stage=hold ") || field_value(line, "out") != Some(output) {
            continue;
        }
        let (Some(obs), Some(view)) = (field_value(line, "obs"), field_value(line, "logical")) else {
            continue;
        };
        if view.is_empty() || view == "unavailable" || !windowed_apply(obs) {
            continue;
        }
        match logical {
            None => logical = Some(view),
            Some(existing) if existing == view => {}
            Some(_) => {
                return Err(
                    "conflicting logical homes for the fixture home Desktop".to_owned(),
                );
            }
        }
    }
    Ok(logical)
}

/// Live-member detached context for one entry snapshot.
///
/// The member is not absent from the Desktop: it is the exact known
/// foreground of the newest completed report, whose observation is joined to
/// a close path, whose roster is complete and readable, and whose
/// `detached-apply` names the pinned output, the exact surface SID and the
/// independently established retained logical home. The newest completed
/// indicator render must paint that same output as detached on the home
/// ordinal after the report. Any close-absence or prune for the same member
/// in the entry span refutes the branch. `member_present` is the fixture's
/// own live readback (current surface, member membership and ownership,
/// and AX fullscreen), taken in the same poll.
#[allow(clippy::too_many_arguments)] // Exact fixture identity and independent witnesses.
fn live_member_proved(
    span: &str,
    pid: u32,
    wid: u32,
    surface: u64,
    output: &str,
    home: &str,
    home_ordinal: u32,
    member_present: bool,
) -> Result<bool, String> {
    if !member_present {
        return Ok(false);
    }
    let (pid_text, wid_text) = (pid.to_string(), wid.to_string());
    let lines: Vec<&str> = complete_lines(span).collect();
    let report = lines
        .iter()
        .enumerate()
        .rfind(|(_, line)| line.starts_with("tiler-diag stage=report "));
    let render = latest_indicator_after(
        lines.iter().copied(),
        report.map_or(lines.len(), |(index, _)| index + 1),
    )?;
    if lines.iter().any(|line| {
        field_value(line, "pid") == Some(pid_text.as_str())
            && (line.starts_with("tiler-diag stage=close-absence ")
                && field_value(line, "wid") == Some(wid_text.as_str())
                || line.starts_with("tiler-diag stage=close-pruned ")
                    && field_value(line, "id").and_then(|id| id.split_once('_'))
                        == Some((pid_text.as_str(), wid_text.as_str())))
    }) {
        return Ok(false);
    }
    let Some((report_index, report)) = report else {
        return Ok(false);
    };
    let foreground = format!("{pid}_{wid}");
    let (Some(dispatch), Some(obs), Some(req)) = (
        field_value(report, "dispatch"),
        complete_foreground_obs(report, &foreground),
        field_value(report, "req"),
    ) else {
        return Ok(false);
    };
    // The report belongs to the observation whose close path carries the
    // exact same dispatch/observation/request triple and app generation.
    let Some((close_index, _)) = lines
        .iter()
        .enumerate()
        .take(report_index)
        .rfind(|(_, line)| {
            line.starts_with("tiler-diag stage=close-report ")
                && field_value(line, "pid") == Some(pid_text.as_str())
                && field_value(line, "gen").is_some_and(|value| {
                    value.parse::<u64>().is_ok_and(|generation| generation > 0)
                })
                && field_value(line, "dispatch") == Some(dispatch)
                && field_value(line, "obs") == Some(obs)
                && field_value(line, "req") == Some(req)
        })
    else {
        return Ok(false);
    };
    if lines[close_index + 1..report_index]
        .iter()
        .any(|line| line.starts_with("tiler-diag stage=close-report "))
    {
        return Ok(false);
    }
    // Scope the roster witness to this observation snapshot.
    let batch_start = lines[..close_index]
        .iter()
        .rposition(|line| line.starts_with("tiler-diag stage=close-report "))
        .map_or(0, |index| index + 1);
    let batch_end = lines[report_index + 1..]
        .iter()
        .position(|line| line.starts_with("tiler-diag stage=close-report "))
        .map_or(lines.len(), |index| report_index + 1 + index);
    let batch = &lines[batch_start..batch_end];
    let roster_proved = batch.iter().any(|line| {
        line.starts_with("tiler-diag stage=hold-cover ")
            && field_value(line, "obs") == Some(obs)
            && field_value(line, "reply") == Some(dispatch)
            && field_value(line, "req") == Some(req)
            && field_value(line, "fg") == Some(foreground.as_str())
            && field_value(line, "gap") == Some("0")
            && field_value(line, "members_readable")
                .is_some_and(|count| count.parse::<usize>().is_ok_and(|count| count > 0))
            && field_value(line, "members_unreadable") == Some("0")
            && field_value(line, "unreadable") == Some("none")
            && field_value(line, "skipped") == Some("none")
            && field_value(line, "roster") == Some("complete")
    });
    if !roster_proved {
        return Ok(false);
    }
    if !detached_apply_seen(span, obs, output, surface, home) {
        return Ok(false);
    }
    // The newest completed render is the detached Home phase: the pinned
    // output is detached on the fixture's home ordinal, and that ordinal is
    // both visible and selectable.
    let Some(IndicatorRecord::Render { groups }) = render else {
        return Ok(false);
    };
    let matching: Vec<&OutputGroup> = groups.iter().filter(|group| group.output == output).collect();
    let [pinned] = matching.as_slice() else {
        return Ok(false);
    };
    Ok(pinned.kind == "detached"
        && pinned.current == home_ordinal
        && pinned.visible.contains(&home_ordinal)
        && pinned.selectable.contains(&home_ordinal))
}

/// A later observation of the same member proves it is still on the same
/// detached surface; a later prune of that exact window, or any retained
/// verdict other than `proved` on the same surface, invalidates the earlier
/// proof even after the close path completes. Unrelated members' records never
/// invalidate this one.
fn invalidates_member_proof(
    line: &str,
    pid: &str,
    wid: &str,
    surface: &str,
    generation: &str,
) -> bool {
    let same_member_pruned = line.starts_with("tiler-diag stage=close-pruned ")
        && field_value(line, "pid") == Some(pid)
        && field_value(line, "gen") == Some(generation)
        && field_value(line, "id").and_then(|id| id.split_once('_')) == Some((pid, wid));
    let same_member_absence = line.starts_with("tiler-diag stage=close-absence ")
        && field_value(line, "pid") == Some(pid)
        && field_value(line, "gen") == Some(generation)
        && field_value(line, "wid") == Some(wid)
        && !(field_value(line, "detached") == Some(surface)
            && field_value(line, "retained") == Some("proved"));
    same_member_pruned || same_member_absence
}

/// The close path join line for the same app generation: `(dispatch, obs,
/// req)`. Its `obs` is the core observation clock, which is not the
/// `close-absence` observation clock, so the two are never compared.
fn close_report_fields<'a>(line: &'a str, pid: &str, generation: &str) -> Option<(&'a str, &'a str, &'a str)> {
    if !line.starts_with("tiler-diag stage=close-report ")
        || field_value(line, "pid") != Some(pid)
        || field_value(line, "gen") != Some(generation)
    {
        return None;
    }
    Some((
        field_value(line, "dispatch")?,
        field_value(line, "obs")?,
        field_value(line, "req")?,
    ))
}

/// Exact report join for the close path: the same dispatch/observation/
/// request triple with a complete inventory and no coverage gap.
fn complete_report(line: &str, dispatch: &str, obs: &str, req: &str) -> bool {
    line.starts_with("tiler-diag stage=report ")
        && field_value(line, "dispatch") == Some(dispatch)
        && field_value(line, "obs") == Some(obs)
        && field_value(line, "req") == Some(req)
        && field_value(line, "inventory_complete") == Some("1")
        && field_value(line, "gap") == Some("0")
}

/// Alternative accepted close: the reply join echoes the same dispatch/
/// observation/request triple, then the applied reply reports the
/// `controlled` authority for that exact dispatch under the same app
/// generation. Nothing weaker stands in for the complete report.
fn correlated_controlled_reply(
    tail: &[&str],
    pid: &str,
    generation: &str,
    dispatch: &str,
    obs: &str,
    req: &str,
) -> bool {
    let Some(reply_index) = tail.iter().position(|line| {
        line.starts_with("tiler-diag stage=close-reply ")
            && field_value(line, "dispatch") == Some(dispatch)
            && field_value(line, "obs") == Some(obs)
            && field_value(line, "req") == Some(req)
    }) else {
        return false;
    };
    tail[reply_index + 1..].iter().any(|line| {
        line.starts_with("tiler-log ")
            && field_value(line, "pid") == Some(pid)
            && field_value(line, "gen") == Some(generation)
            && field_value(line, "ref") == Some(dispatch)
            && field_value(line, "kind") == Some("diag-reply")
            && field_value(line, "outcome") == Some("controlled")
    })
}

fn complete_foreground_obs<'a>(report: &'a str, foreground: &str) -> Option<&'a str> {
    if field_value(report, "known") == Some("1")
        && field_value(report, "foreground") == Some(foreground)
        && field_value(report, "inventory_complete") == Some("1")
        && field_value(report, "gap") == Some("0")
    {
        return field_value(report, "obs");
    }
    None
}

fn detached_apply_seen(span: &str, obs: &str, output: &str, sid: u64, home: &str) -> bool {
    let surface = format!("{output}/fullscreen-{sid}");
    let sid = sid.to_string();
    complete_lines(span).any(|line| {
        line.starts_with("tiler-macos dev detached-apply ")
            && field_value(line, "obs") == Some(obs)
            && field_value(line, "out") == Some(output)
            && field_value(line, "current_known") == Some("true")
            && field_value(line, "desktop") == Some("-")
            && field_value(line, "detached") == Some(surface.as_str())
            && field_value(line, "proof_sid") == Some(sid.as_str())
            && field_value(line, "proof_home") == Some(home)
    })
}

/// Entry focus proof: the NEWEST completed `stage=report` names the exact
/// member as the known foreground with a complete, gapless inventory, and
/// its `obs` is corroborated by the product's own `detached-apply` record
/// for the pinned output's exact detached surface. `stage=report` is
/// ingress evidence emitted before the core accepts the same observation,
/// so the newest report is authoritative (an older matching report never
/// masks a newer other/unknown foreground), and the apply record proves the
/// surface was accepted and applied. A render may already describe the
/// same state (unchanged frames are deduplicated), so callers validate the
/// newest completed render separately instead of requiring a new paint
/// after the report.
fn entry_foreground_proved(
    span: &str,
    pid: u32,
    wid: u32,
    output: &str,
    sid: u64,
    home: &str,
) -> bool {
    let Some(report) = complete_lines(span)
        .filter(|line| line.starts_with("tiler-diag stage=report "))
        .last()
    else {
        return false;
    };
    let foreground = format!("{pid}_{wid}");
    complete_foreground_obs(report, &foreground)
        .is_some_and(|obs| detached_apply_seen(span, obs, output, sid, home))
}

fn await_entry_foreground(
    path: &Path,
    start: u64,
    pid: u32,
    setup: &Prepared,
    output: &str,
    sid: u64,
) -> Result<(), String> {
    wait("entry foreground report", ENTRY_WAIT_MS, || {
        let raw = read_stderr(path)?;
        let (span, _) = complete_span(&raw, start)?;
        let Some(home) = retained_home_logical(&raw, output, setup.home)? else {
            return Ok(Probe::Pending);
        };
        Ok(
            if entry_foreground_proved(span, pid, setup.w0.1, output, sid, home) {
                Probe::Ready(())
            } else {
                Probe::Pending
            },
        )
    })
}

/// M2: the exact retained detached context record for this member and
/// surface, followed by the *next* `close-report` for the same app
/// generation, then the complete report matched to that close path (or the
/// definitively correlated controlled reply). Only complete records count.
/// An intervening same-member absence that does not prove the same surface
/// fails the candidate closed; so does a next close-report for any other
/// generation or member.
fn context_proved(span: &str, pid: u32, wid: u32, surface: u64) -> bool {
    let (pid_text, wid_text, surface_text) = (pid.to_string(), wid.to_string(), surface.to_string());
    let lines: Vec<&str> = complete_lines(span).collect();
    for (index, line) in lines.iter().enumerate() {
        if !close_absence(line, &pid_text, &wid_text, &surface_text) { continue; }
        let Some(generation) = field_value(line, "gen") else { continue };
        let Some(close_offset) = lines[index + 1..]
            .iter()
            .position(|later| later.starts_with("tiler-diag stage=close-report "))
        else {
            continue;
        };
        let close_index = index + 1 + close_offset;
        let Some((dispatch, obs, req)) = close_report_fields(lines[close_index], &pid_text, generation) else {
            continue;
        };
        if lines[index + 1..].iter().any(|later| {
            invalidates_member_proof(later, &pid_text, &wid_text, &surface_text, generation)
        }) {
            continue;
        }
        let tail = &lines[close_index + 1..];
        if tail.iter().any(|later| complete_report(later, dispatch, obs, req)) { return true; }
        if correlated_controlled_reply(tail, &pid_text, generation, dispatch, obs, req) { return true; }
    }
    false
}

/// Which evidence the product actually published for the entry snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryContextBranch {
    /// The member is absent from the Desktop while retained on the detached
    /// surface, joined to a completed report or controlled reply.
    RetainedAbsence,
    /// The member is the live known foreground of the detached surface,
    /// joined to its complete roster, apply and indicator render.
    LiveMember,
}

impl EntryContextBranch {
    const fn name(self) -> &'static str {
        match self {
            Self::RetainedAbsence => "retained-absence",
            Self::LiveMember => "live-member",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EntryContextProof {
    branch: EntryContextBranch,
    home: Option<String>,
}

/// Evidence-selected entry context. The retained-absence proof keeps
/// priority: when the product published a real same-member absence joined to
/// a completed report or controlled reply, that exact chain is the proof.
/// Only otherwise may the live-member chain stand, and then only with its
/// own complete report/roster/apply/indicator join and the fixture's live
/// presence readback.
#[allow(clippy::too_many_arguments)]
fn entry_context_proved(
    span: &str,
    home_span: &str,
    pid: u32,
    wid: u32,
    surface: u64,
    output: &str,
    home_sid: u64,
    home_ordinal: u32,
    member_present: bool,
) -> Result<Option<EntryContextProof>, String> {
    let home = retained_home_logical(home_span, output, home_sid)?;
    if context_proved(span, pid, wid, surface) {
        latest_indicator_record(span)?;
        return Ok(Some(EntryContextProof {
            branch: EntryContextBranch::RetainedAbsence,
            home: None,
        }));
    }
    let Some(home) = home else {
        latest_indicator_record(span)?;
        return Ok(None);
    };
    let proved = live_member_proved(
        span,
        pid,
        wid,
        surface,
        output,
        home,
        home_ordinal,
        member_present,
    )?;
    Ok(proved.then(|| EntryContextProof {
        branch: EntryContextBranch::LiveMember,
        home: Some(home.to_owned()),
    }))
}

/// The fixture's own readback of the live member on the detached surface:
/// the pinned display is on the surface, the surface is typed fullscreen,
/// the member is its singleton window, its CG window row belongs to the
/// product, and its retained AX element is a fullscreen window. Taken in the
/// same poll as the log proof so a stale log cannot accept a gone member.
fn live_member_present(setup: &Prepared, pid: u32, surface: u64) -> Result<bool, String> {
    let now = snapshot()?;
    let row = now.displays.get(setup.pin.row).ok_or("pinned display absent")?;
    if row.current != Some(surface) {
        return Ok(false);
    }
    if ffi::sls_space_type(surface).map_err(|e| e.to_string())? != SlsSpaceType::Fullscreen {
        return Ok(false);
    }
    if ffi::sls_spaces_for_window(setup.w0.1).map_err(|e| e.to_string())?.as_slice()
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

fn await_context(
    path: &Path,
    audit_start: u64,
    pid: u32,
    setup: &Prepared,
    surface: u64,
) -> Result<EntryContextProof, String> {
    let output = crate::topology::output_key(setup.pin.cg_id);
    wait("detached entry context", CONTEXT_WAIT_MS, || {
        let raw = read_stderr(path)?;
        if (raw.len() as u64) < audit_start { return Err("product stderr shrank".to_owned()); }
        let span = raw.get(audit_start as usize..)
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

fn other_equal(start: &TopologySnapshot, now: &TopologySnapshot, pinned: usize) -> Result<(), String> {
    if start.displays.len() != now.displays.len() { return Err("display count changed".to_owned()); }
    for (index, (before, after)) in start.displays.iter().zip(&now.displays).enumerate() {
        if index != pinned && (before.identifier != after.identifier || before.spaces != after.spaces || before.current != after.current) {
            return Err(format!("foreign display {index} changed"));
        }
    }
    Ok(())
}

fn row_order(row: &[u64], expected: &[u64], fullscreen: Option<u64>) -> Result<(), String> {
    if let Some(fs) = fullscreen && row.iter().filter(|sid| **sid == fs).count() != 1 {
        return Err(format!("fullscreen surface {fs} is not one row entry"));
    }
    let ordinary: Vec<u64> = row.iter().copied().filter(|sid| Some(*sid) != fullscreen).collect();
    (ordinary == expected).then_some(()).ok_or_else(|| format!("ordinary order {ordinary:?} is not {expected:?}"))
}

fn ordinal(row: &[u64], sid: u64) -> Result<u32, String> {
    let ordinal = row.iter().position(|entry| *entry == sid).map(|index| index as u32 + 1).ok_or_else(|| format!("Space {sid} is absent"))?;
    (1..=9).contains(&ordinal).then_some(ordinal).ok_or_else(|| format!("Space {sid} ordinal {ordinal} is past Desktop-9"))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct AxMember { wid: u32, role: String, subrole: String, fullscreen: bool, frame: (f64, f64, f64, f64) }

impl AxMember {
    fn valid(&self) -> bool { self.frame.0.is_finite() && self.frame.1.is_finite() && self.frame.2 > 0.0 && self.frame.3 > 0.0 }
}

fn retain_element(pid: u32, wid: u32) -> Result<ffi::AxElement, String> {
    let app = ffi::AxElement::application(i32::try_from(pid).map_err(|_| "fixture pid out of range".to_owned())?)
        .ok_or("no AX application element")?;
    let _ = ffi::ax_set_messaging_timeout(&app, 2.0);
    app.windows().map_err(|code| format!("AXWindows unreadable ({code})"))?
        .into_iter().find(|element| ffi::ax_window_id(element) == Some(wid))
        .ok_or_else(|| format!("window {wid} absent from current-Space AXWindows"))
}

fn read_member(element: &ffi::AxElement) -> Result<AxMember, String> {
    let wid = ffi::ax_window_id(element).ok_or("AX element has no window id")?;
    let frame = ffi::ax_get_frame(element).map_err(|code| format!("AX frame unreadable ({code})"))?;
    Ok(AxMember { wid,
        role: ffi::ax_string_attribute(element, "AXRole").ok().flatten().unwrap_or_default(),
        subrole: ffi::ax_string_attribute(element, "AXSubrole").ok().flatten().unwrap_or_default(),
        fullscreen: ffi::ax_fullscreen_state(element).map_err(|code| format!("AXFullScreen unreadable ({code})"))?,
        frame: (frame.x, frame.y, frame.w, frame.h) })
}

/// Enumerate identity only; attribute-read just the `only` windows (empty
/// means all, valid only where every enumerated window is context-safe).
fn read_rows(pid: u32, only: &[u32]) -> Result<Vec<AxMember>, String> {
    let pid = i32::try_from(pid).map_err(|_| "fixture pid out of range".to_owned())?;
    let app = ffi::AxElement::application(pid).ok_or("no AX application element")?;
    let _ = ffi::ax_set_messaging_timeout(&app, 2.0);
    let windows = app.windows().map_err(|code| format!("AXWindows unreadable ({code})"))?;
    Ok(windows.iter().filter_map(|element| {
        let wid = ffi::ax_window_id(element)?;
        if !only.is_empty() && !only.contains(&wid) { return None; }
        let frame = ffi::ax_get_frame(element).ok()?;
        Some(AxMember { wid,
            role: ffi::ax_string_attribute(element, "AXRole").ok().flatten().unwrap_or_default(),
            subrole: ffi::ax_string_attribute(element, "AXSubrole").ok().flatten().unwrap_or_default(),
            fullscreen: ffi::ax_fullscreen_state(element).unwrap_or(false),
            frame: (frame.x, frame.y, frame.w, frame.h) })
    }).collect())
}

fn row_of(rows: &[AxMember], wid: u32) -> Option<&AxMember> { rows.iter().find(|row| row.wid == wid) }

/// Entry evidence: an exact `w0` row when the current-Space query lists it,
/// otherwise the retained element while the same-owner `AXUnknown` proxy
/// stands in for the off-enumeration window.
fn entry_member(retained: &AxMember, rows: &[AxMember], wid: u32) -> Result<(AxMember, bool), String> {
    if retained.wid != wid || !retained.valid() || !retained.fullscreen {
        return Err("retained AX member is not a valid fullscreen reading".to_owned());
    }
    if let Some(row) = row_of(rows, wid) {
        return row.fullscreen.then(|| (row.clone(), false)).ok_or_else(|| "current-Space AX row is not fullscreen".to_owned());
    }
    Ok((retained.clone(), rows.iter().any(|row| row.role == "AXWindow" && row.subrole == "AXUnknown" && row.wid != wid)))
}

/// Which topology the bracketed windowed proof must hold. Exit recovery first
/// proves only the pinned row (the sibling may still be on its staged empty
/// target), then the full preimage after the sibling is restored.
#[derive(Clone, Copy)]
enum ExitScope {
    Pinned,
    Full,
}

/// Positive windowed-exit proof for a retired surface: the exact surface is
/// absent from every row/current, the pinned display is on the exact home
/// Desktop with `w0` its singleton member, the current-Space AX enumeration
/// lists the exact WID, and its `AXFullScreen` read is an actual `Ok(false)`.
/// An unreadable attribute is not a windowed reading. SLS is re-read after
/// the AX proof so a concurrent current/Space change cannot stand in for it.
fn windowed_exit_member(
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

fn focus_matches(agreement: &crate::focus::FocusAgreement, pid: u32, wid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else { return false; };
    agreement.workspace_pid == pid && agreement.ax_pid == pid && agreement.ax_wid == Some(wid)
        && agreement.cg_wid_owned && agreement.evidence_route == DIRECT_FOCUS_ROUTE
}

struct Phases { start: Instant, last: u128, entries: Vec<Value> }

impl Phases {
    fn start() -> Self { Self { start: Instant::now(), last: 0, entries: Vec::new() } }
    fn mark(&mut self, name: &str) -> Result<(), String> {
        let at = self.start.elapsed().as_millis();
        if at < self.last { return Err(format!("phase {name} is not monotonic")); }
        self.last = at;
        self.entries.push(json!({"phase": name, "at_ms": at}));
        Ok(())
    }
    fn value(&self) -> Value { Value::Array(self.entries.clone()) }
}

struct DisplayPin { row: usize, cg_id: u32, uuid: String }

impl DisplayPin {
    fn join<'a>(
        cg_id: u32,
        uuid: String,
        identifiers: impl Iterator<Item = Option<&'a str>>,
    ) -> Result<Self, String> {
        let mut rows = identifiers
            .enumerate()
            .filter(|(_, id)| *id == Some(uuid.as_str()));
        let row = rows
            .next()
            .map(|(row, _)| row)
            .ok_or("native display UUID has no exact Space row")?;
        if rows.next().is_some() {
            return Err("native display UUID maps to several Space rows".to_owned());
        }
        Ok(Self { row, cg_id, uuid })
    }

    fn read(entry: &TopologySnapshot) -> Result<Self, String> {
        let display = CGDisplay::main();
        if !display.is_builtin() {
            return Err("the pinned CG display is not built-in".to_owned());
        }
        let uuid = ffi::cg_display_uuid(display.id).ok_or("built-in display UUID unreadable")?;
        Self::join(
            display.id,
            uuid,
            entry.displays.iter().map(|row| row.identifier.as_deref()),
        )
    }
}

/// Which detached acceptance arm a signed fixture run measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DetachedArm {
    /// The existing built-in/main proof: redundant, Away and Return posts
    /// with no trailing reuse leg.
    Away,
    /// The opt-in any-display proof: the same three posts on a uniquely
    /// CG/SLS-joined non-main display, then one trailing `select-0` reuse
    /// proof per display in the same controller lifetime.
    Any,
}

impl DetachedArm {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Away => "detached-away",
            Self::Any => "detached-away-any",
        }
    }

    const fn trailing(self) -> bool {
        matches!(self, Self::Any)
    }
}

/// One display joined exactly by CG id, public UUID, and its unique fresh
/// SLS Space row. `bounds` are CG/AX top-left points converted from the
/// AppKit frame; `scale` belongs to the same screen.
#[derive(Debug, Clone, PartialEq)]
struct JoinedDisplay {
    row: usize,
    cg_id: u32,
    uuid: String,
    bounds: crate::topology::PointsRect,
    scale: f64,
}

#[derive(Debug, Clone, PartialEq)]
struct JoinedDisplays {
    /// The non-main extended display the detached proof is staged on.
    pinned: JoinedDisplay,
    /// The CG main display, kept as the untouched baseline plus the second
    /// trailing reuse target.
    other: JoinedDisplay,
}

impl DisplayPin {
    fn from_joined(display: &JoinedDisplay) -> Self {
        Self {
            row: display.row,
            cg_id: display.cg_id,
            uuid: display.uuid.clone(),
        }
    }
}

/// Join exactly two extended displays to their SLS rows: two NSScreens, two
/// SLS rows, separate Spaces, unique non-zero CG ids and public UUIDs, and an
/// exact UUID-to-row join on both sides. The main display is the `other`
/// baseline; the pinned display is the non-main one. Never positional.
fn join_two_displays(
    rows: &[crate::ffi::SlsDisplayRow],
    screens: &[crate::ffi::NsDisplay],
    separate: Option<bool>,
    main_cg_id: u32,
) -> Result<JoinedDisplays, String> {
    if separate != Some(true) {
        return Err("the any-display arm needs Displays-have-separate-Spaces".to_owned());
    }
    if rows.len() != 2 {
        return Err(format!(
            "the any-display arm needs exactly two SLS Space rows (read {})",
            rows.len()
        ));
    }
    if screens.len() != 2 {
        return Err(format!(
            "the any-display arm needs exactly two NSScreens (read {})",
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
        let DisplayPin { row, cg_id, uuid } = DisplayPin::join(
            display.cg_id,
            uuid,
            rows.iter().map(|row| row.identifier.as_deref()),
        )?;
        if rows[row].spaces.is_empty() {
            return Err("a joined SLS row has no Desktops".to_owned());
        }
        joined.push(JoinedDisplay {
            row,
            cg_id,
            uuid,
            bounds,
            scale: display.scale,
        });
    }
    let [first, second] = joined.as_slice() else {
        return Err("display join did not produce two displays".to_owned());
    };
    let (main, pinned) = match (first.cg_id == main_cg_id, second.cg_id == main_cg_id) {
        (true, false) => (first, second),
        (false, true) => (second, first),
        _ => return Err("the main CG display is not exactly one of the two displays".to_owned()),
    };
    if pinned.row == main.row {
        return Err("the two displays join to the same SLS row".to_owned());
    }
    Ok(JoinedDisplays {
        pinned: pinned.clone(),
        other: main.clone(),
    })
}

/// Scale-safe placement from the historical targeted Dock swipe fixture: winit
/// converts runtime positions with the window's current scale, so the
/// integer origin must fit inside the display under BOTH joined scales with
/// the 400x300 window plus a 160-point slack. `None` when it does not fit.
fn place_position(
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
        (hi - lo >= window + 160.0).then(|| (lo + (hi - lo - window) / 2.0) as i32)
    };
    Some([
        axis(bounds.x, bounds.w, window.0)?,
        axis(bounds.y, bounds.h, window.1)?,
    ])
}

/// Prove a display is still the exact joined display with the requested
/// current Desktop and its joined row still holds it. Geometry (CG bounds
/// and scale) is re-read at every fence so a re-arrangement refuses.
fn joined_fence(display: &JoinedDisplay, current: u64) -> Result<(), String> {
    let fresh = crate::ffi::ns_display_snapshot()?;
    let geometry = crate::topology::join_displays(&fresh);
    let [a, b] = geometry.as_slice() else {
        return Err("display count changed during the detached arm".to_owned());
    };
    let joined = a
        .cg_id
        .eq(&display.cg_id)
        .then_some(a)
        .or_else(|| b.cg_id.eq(&display.cg_id).then_some(b))
        .ok_or_else(|| format!("display {} disappeared", display.cg_id))?;
    if joined.uuid.as_deref() != Some(display.uuid.as_str())
        || joined.cg_bounds != Some(display.bounds)
        || joined.scale != display.scale
    {
        return Err(format!("display {} geometry or identity changed", display.cg_id));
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
fn placement_fence(
    target: &JoinedDisplay,
    target_current: u64,
    other: &JoinedDisplay,
    other_current: u64,
    members: &[(u32, u64)],
) -> Result<(), String> {
    joined_fence(target, target_current)?;
    joined_fence(other, other_current)?;
    for (wid, sid) in members {
        if crate::ffi::sls_spaces_for_window(*wid)
            .map_err(|e| e.to_string())?
            .as_slice()
            != [*sid]
        {
            return Err(format!("owned window {wid} is not the exact member of its source Desktop"));
        }
    }
    Ok(())
}

/// Spawn one fixture window, join it, register it as owned, place it through
/// the E1-proved nonce-gated frame setter, and prove its exact singleton
/// Space membership. The placement precondition runs inside the setter
/// exactly before the frame write.
#[allow(clippy::too_many_arguments)] // one ordered spawn+place input each
fn spawn_placed(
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
    spawn_on(leg, pid, socket, nonce, caller, sid, |window| {
        driver.place_window(window, position, || {
            check_interrupted()?;
            require()
        })
    })
}

fn spawn_on(
    leg: &mut LiveLeg<LiveLegTransport>,
    pid: u32,
    socket: &str,
    nonce: &str,
    caller: &str,
    sid: u64,
    place: impl FnOnce(&(String, u32)) -> Result<(), String>,
) -> Result<(String, u32), String> {
    check_interrupted()?;
    let callers = [caller.to_owned()];
    spawn_owned_windows(socket, nonce, &callers)?;
    let joined = join_fixture_windows(pid, socket, nonce, &callers)?;
    let [window] = joined.as_slice() else {
        return Err(format!("fixture window {caller} did not join uniquely"));
    };
    leg.note_owned_window(&window.0, pid, window.1);
    check_interrupted()?;
    place(window)?;
    wait(
        "fixture window placement",
        ENTRY_WAIT_MS,
        || match ffi::sls_spaces_for_window(window.1) {
            Ok(spaces) if spaces.as_slice() == [sid] => Ok(Probe::Ready(())),
            Ok(_) => Ok(Probe::Pending),
            Err(error) => Ok(Probe::Transient(error.to_string())),
        },
    )?;
    Ok(joined.into_iter().next().expect("one joined window"))
}

fn goto(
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
        if fresh.displays.get(pin.row).and_then(|row| row.current) != Some(source) { return Err("pinned source current moved".to_owned()); }
        if let Some((wid, sid)) = member && ffi::sls_spaces_for_window(wid).map_err(|e| e.to_string())?.as_slice() != [sid].as_slice() {
            return Err("pinned source member left its exact Space".to_owned());
        }
        Ok(())
    };
    let mut budget = ActionBudget::new(45);
    let outcome = live::fixture_acceptance_goto_pinned(target, (pin.row, pin.cg_id, pin.uuid.as_str()), prior, &mut budget, check_source).map_err(|e| e.to_string())?;
    if outcome.mc_open || outcome.close_error.is_some() { return Err("pinned switch left Mission Control open".to_owned()); }
    wait_in(mode, "pinned switch", GOTO_WAIT_MS, || {
        let fresh = match snapshot() {
            Ok(fresh) => fresh,
            Err(error) => return Ok(Probe::Transient(error)),
        };
        let settled = fresh.displays.get(pin.row).and_then(|row| row.current) == Some(target)
            && crate::mc_probe::validate_goto_effect(prior, &fresh, pin.row, target).is_ok();
        Ok(if settled { Probe::Ready(()) } else { Probe::Pending })
    })
}

fn await_focus(pid: u32, wid: u32, activate: bool) -> Result<crate::focus::FocusAgreement, String> {
    let mut activated = !activate;
    wait("natural member focus", FOCUS_WAIT_MS, || {
        match crate::focus::read_agreement(pid, wid) {
            Ok(agreement) if focus_matches(&agreement, pid, wid) => Ok(Probe::Ready(agreement)),
            // The exact AXFocusedWindow route is the only accepted proof;
            // any other route observation is transient and keeps polling.
            Ok(agreement) => Ok(Probe::Transient(format!("focus route {} is not the exact AXFocusedWindow route", agreement.evidence_route))),
            Err(error) => {
                if !activated { activated = true; if let Ok(pid) = i32::try_from(pid) { let _ = ffi::activate_app(pid); } }
                Ok(Probe::Transient(error.to_string()))
            }
        }
    })
}

/// The pinned row and its window memberships only. Exit recovery uses this
/// while the sibling display is still on its staged empty target: the sibling
/// must be restored before the full topology (including its current) can
/// hold, and the pinned state is the precondition for that ordinary switch.
fn check_pinned_topology(setup: &Prepared, now: &TopologySnapshot, current: u64, fullscreen: Option<u64>) -> Result<(), String> {
    let row = now.displays.get(setup.pin.row).ok_or("pinned display absent")?;
    if row.current != Some(current) { return Err(format!("pinned current is {:?}, want {current}", row.current)); }
    row_order(&row.spaces, &setup.entry_row, fullscreen)?;
    if let Some(sid) = fullscreen && ffi::sls_space_type(sid).map_err(|e| e.to_string())? != SlsSpaceType::Fullscreen {
        return Err(format!("surface {sid} is not typed fullscreen"));
    }
    let membership = |wid, space| -> Result<bool, String> {
        Ok(ffi::sls_spaces_for_window(wid).map_err(|e| e.to_string())?.as_slice() == [space].as_slice())
    };
    let w0_space = fullscreen.unwrap_or(setup.home);
    if !membership(setup.w0.1, w0_space)? { return Err(format!("subject is not the singleton member of {w0_space}")); }
    if !membership(setup.w1.1, setup.away)? { return Err("sibling is not the singleton member of away".to_owned()); }
    Ok(())
}

fn check_topology(setup: &Prepared, now: &TopologySnapshot, current: u64, fullscreen: Option<u64>) -> Result<(), String> {
    other_equal(&setup.other, now, setup.pin.row)?;
    check_pinned_topology(setup, now, current, fullscreen)
}

fn bracket_focus(setup: &Prepared, pid: u32, wid: u32, current: u64, fullscreen: Option<u64>, activate: bool) -> Result<Value, String> {
    check_topology(setup, &snapshot()?, current, fullscreen)?;
    let agreement = await_focus(pid, wid, activate)?;
    check_topology(setup, &snapshot()?, current, fullscreen)?;
    Ok(json!({"ax_pid": agreement.ax_pid, "ax_wid": agreement.ax_wid, "cg_owned": agreement.cg_wid_owned, "route": agreement.evidence_route}))
}

/// The any-display staging pieces fixed in prepare, before the two extra
/// windows exist. Owned SIDs are created in order: pinned home, away and
/// trailing target; then the main display's source and trailing target.
struct Staging {
    join: JoinedDisplays,
    other_pin: DisplayPin,
    pin_target: u64,
    other_source: u64,
    other_target: u64,
    other_baseline: TopologySnapshot,
}

/// The trailing `select-0` reuse proof staged in the same controller
/// lifetime: one leg on the main display and one on the pinned display.
struct TrailingPrepared {
    join: JoinedDisplays,
    other_pin: DisplayPin,
    pin_target: u64,
    other_source: u64,
    other_target: u64,
    /// Source window on the main display's owned source Desktop.
    w2: (String, u32),
    /// Second subject on the pinned home Desktop (behind w0's surface).
    w3: (String, u32),
}

pub(crate) struct Prepared {
    arm: DetachedArm,
    pin: DisplayPin, home: u64, away: u64, home_ordinal: u32, away_ordinal: u32,
    w0: (String, u32), w1: (String, u32), retained: ffi::AxElement, w1_retained: ffi::AxElement,
    entry_row: Vec<u64>, other: TopologySnapshot, starting: u64,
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
    pub(crate) const fn starting_sid(&self) -> u64 { self.starting }
    pub(crate) fn select_chord(&self) -> String { format!("select-{}", self.home_ordinal) }
}

/// The E1 scale-safe placement origin for a window on `target`, with the
/// window's current scale possibly coming from either joined display.
fn placement_on(target: &JoinedDisplay, other: &JoinedDisplay) -> Option<[i32; 2]> {
    place_position(&target.bounds, (target.scale, other.scale), (400.0, 300.0))
}

/// The trailing target must be the last Desktop of its row and provably
/// empty before it can be selected by `select-0`.
fn require_last_empty(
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
        return Err(format!("{label} target {target} is not exactly one row entry"));
    }
    leg.transport_mut()
        .space_require_empty(target)
        .map_err(|e| format!("{label} target is not empty ({e})"))?;
    Ok(())
}

fn create_owned(leg: &mut LiveLeg<LiveLegTransport>, display: usize, before: &[u64]) -> Result<u64, String> {
    check_interrupted()?;
    let created = leg.transport_mut().space_create(display).map_err(|e| format!("owned Desktop creation refused ({e})"))?;
    leg.note_owned_space(display, created.sid);
    if let Some(shortfall) = created.mc.shortfall_text("detached-away owned Desktop create") { return Err(shortfall); }
    leg.transport_mut().space_require_empty(created.sid).map_err(|e| format!("new owned Desktop is not empty ({e})"))?;
    let after = snapshot()?;
    let row = &after.displays.get(display).ok_or("display absent after owned creation")?.spaces;
    let ordinary: Vec<u64> = row.iter().copied().filter(|sid| *sid != created.sid).collect();
    if row.iter().filter(|sid| **sid == created.sid).count() != 1 || ordinary != before {
        return Err("owned Desktop was not exactly one ordered append".to_owned());
    }
    Ok(created.sid)
}

fn spawn_single(
    leg: &mut LiveLeg<LiveLegTransport>,
    pid: u32,
    socket: &str,
    nonce: &str,
    caller: &str,
    sid: u64,
) -> Result<(String, u32), String> {
    spawn_on(leg, pid, socket, nonce, caller, sid, |_| Ok(()))
}

pub(crate) fn prepare(leg: &mut LiveLeg<LiveLegTransport>, pid: u32, socket: &str, nonce: &str, announcement: &str, signer: &str, arm: DetachedArm) -> Result<Prepared, (i32, String)> {
    let fail = |stage: &str, error: String| (1, format!("{} {stage}: {error}", arm.name()));
    let snap = |stage: &str| snapshot().map_err(|e| fail(stage, e));
    let pin_snapshot = snap("pin")?;
    let (pin, joined_any) = match arm {
        DetachedArm::Away => (DisplayPin::read(&pin_snapshot).map_err(|e| fail("pin", e))?, None),
        DetachedArm::Any => {
            let screens = crate::ffi::ns_display_snapshot().map_err(|e| fail("displays", e))?;
            let separate = crate::ffi::ns_separate_spaces();
            let rows: Vec<crate::ffi::SlsDisplayRow> = pin_snapshot.displays.iter().map(|row| crate::ffi::SlsDisplayRow {
                identifier: row.identifier.clone(), spaces: row.spaces.clone(), current: row.current,
            }).collect();
            let joined = join_two_displays(&rows, &screens, separate, CGDisplay::main().id)
                .map_err(|e| fail("displays", e))?;
            let other_pin = DisplayPin::from_joined(&joined.other);
            (DisplayPin::from_joined(&joined.pinned), Some((joined, other_pin)))
        }
    };
    leg.prove_return_on(pin.row).map_err(|(code, error)| (code, format!("{} return probe: {error}", arm.name())))?;
    if let Some((_, other_pin)) = &joined_any {
        leg.prove_return_on(other_pin.row)
            .map_err(|(code, error)| (code, format!("{} main return probe: {error}", arm.name())))?;
    }
    let start = snap("start")?;
    let start_row = start.displays.get(pin.row).ok_or_else(|| fail("start", "pinned display absent".to_owned()))?;
    let starting = start_row.current.ok_or_else(|| fail("start", "starting current unreadable".to_owned()))?;
    let extra = if arm.trailing() { 3 } else { 2 };
    if start_row.spaces.len() + extra > 9 {
        return Err(fail("start", format!("{} user Desktops leave no room for the owned Desktops", start_row.spaces.len())));
    }
    let home = create_owned(leg, pin.row, &start_row.spaces).map_err(|e| fail("home", e))?;
    let away = create_owned(leg, pin.row, &snap("away")?.displays[pin.row].spaces).map_err(|e| fail("away", e))?;
    let mut staging = None;
    if let Some((joined, other_pin)) = joined_any {
        // Pinned trailing target: appended after away, last ordinary Desktop.
        let pin_before = snap("pin-target")?;
        let pin_target = create_owned(leg, pin.row, &pin_before.displays[pin.row].spaces)
            .map_err(|e| fail("pin-target", e))?;
        require_last_empty(leg, pin.row, pin_target, "pinned trailing")
            .map_err(|e| fail("pin-target", e))?;
        // Main display: owned source, then the trailing target last.
        let other_before = snap("other-source")?;
        let other_row = other_before.displays.get(other_pin.row)
            .ok_or_else(|| fail("other-source", "main display absent".to_owned()))?;
        let other_source = create_owned(leg, other_pin.row, &other_row.spaces)
            .map_err(|e| fail("other-source", e))?;
        let other_before = snap("other-target")?;
        let other_target = create_owned(leg, other_pin.row, &other_before.displays[other_pin.row].spaces)
            .map_err(|e| fail("other-target", e))?;
        require_last_empty(leg, other_pin.row, other_target, "main trailing")
            .map_err(|e| fail("other-target", e))?;
        let other_after = snap("other-target-readback")?;
        for (label, sid) in [("source", other_source), ("target", other_target)] {
            let position = ordinal(&other_after.displays[other_pin.row].spaces, sid)
                .map_err(|e| fail("other-target", e))?;
            if position > 9 {
                return Err(fail("other-target", format!("main {label} Desktop is past Desktop-9")));
            }
        }
        let mut distinct = std::collections::BTreeSet::new();
        for (label, sid) in [("home", home), ("away", away), ("pin_trail", pin_target),
            ("other_source", other_source), ("other_target", other_target)] {
            if !distinct.insert(sid) {
                return Err(fail("targets", format!("owned Desktop {label} repeats {sid}")));
            }
        }
        // Switch the main display to its owned source before any window
        // spawn, so every later spawn/post sees the intended current.
        goto(
            WaitMode::Forward,
            &other_pin,
            other_source,
            &snap("other-goto")?,
            None,
        )
        .map_err(|e| fail("other-goto", e))?;
        let other_baseline = snap("other-baseline")?;
        staging = Some(Staging { join: joined, other_pin, pin_target, other_source, other_target, other_baseline });
    }
    goto(WaitMode::Forward, &pin, home, &snap("home-goto")?, None)
        .map_err(|e| fail("home-goto", e))?;
    // Place owned windows on the exact current Desktop with the fixture
    // frame setter. The chord uses the joined focused output because this
    // arm runs without cursor sampling; do not move the real pointer.
    let driver = if staging.is_some() {
        let admission = leg.admit(pid, None).map_err(|(_, error)| fail("driver", error))?;
        Some(FixtureDriver::bind(&LiveTransport, announcement, nonce, signer, admission)
            .map_err(|e| fail("driver", e.1))?)
    } else {
        None
    };
    macro_rules! any_setup {
        ($stage:literal) => {
            match (&staging, &driver) {
                (Some(staging), Some(driver)) => (staging, driver),
                _ => return Err(fail($stage, "any-display staging and driver are inconsistent".to_owned())),
            }
        };
    }
    let w0 = if staging.is_some() {
        let (staging, driver) = any_setup!("w0");
        let position = placement_on(&staging.join.pinned, &staging.join.other)
            .ok_or_else(|| fail("w0", "no safe placement on the pinned display".to_owned()))?;
        spawn_placed(leg, pid, socket, nonce, "w0", home, position, driver, || {
            placement_fence(&staging.join.pinned, home, &staging.join.other, staging.other_source, &[])
        }).map_err(|e| fail("w0", e))?
    } else {
        spawn_single(leg, pid, socket, nonce, "w0", home).map_err(|e| fail("w0", e))?
    };
    goto(
        WaitMode::Forward,
        &pin,
        away,
        &snap("away-goto")?,
        Some((w0.1, home)),
    )
    .map_err(|e| fail("away-goto", e))?;
    let w1 = if staging.is_some() {
        let (staging, driver) = any_setup!("w1");
        let position = placement_on(&staging.join.pinned, &staging.join.other)
            .ok_or_else(|| fail("w1", "no safe placement on the pinned display".to_owned()))?;
        spawn_placed(leg, pid, socket, nonce, "w1", away, position, driver, || {
            placement_fence(&staging.join.pinned, away, &staging.join.other, staging.other_source, &[(w0.1, home)])
        }).map_err(|e| fail("w1", e))?
    } else {
        spawn_single(leg, pid, socket, nonce, "w1", away).map_err(|e| fail("w1", e))?
    };
    if let Some(driver) = &driver {
        driver.focus(&w1.0, w1.1).map_err(|(_, error)| fail("w1-focus", error))?;
        crate::fixture_leg::settle_hold(FOCUS_SETTLE_MS).map_err(|(_, error)| fail("w1-focus", error))?;
    } else {
        let admission = leg.admit(pid, None).map_err(|(_, error)| fail("w1-focus", error))?;
        FixtureDriver::bind(&LiveTransport, announcement, nonce, signer, admission).map_err(|e| fail("w1-focus", e.1))?
            .focus(&w1.0, w1.1).map_err(|(_, error)| fail("w1-focus", error))?;
        crate::fixture_leg::settle_hold(FOCUS_SETTLE_MS).map_err(|(_, error)| fail("w1-focus", error))?;
    }
    let w1_retained = retain_element(pid, w1.1).map_err(|e| fail("w1-retain", e))?;
    goto(
        WaitMode::Forward,
        &pin,
        home,
        &snap("home-return")?,
        Some((w1.1, away)),
    )
    .map_err(|e| fail("home-return", e))?;
    await_focus(pid, w0.1, true).map_err(|e| fail("home-focus", e))?;
    let mut trailing_windows = None;
    if staging.is_some() {
        let (staging, driver) = any_setup!("w3");
        let position = placement_on(&staging.join.pinned, &staging.join.other)
            .ok_or_else(|| fail("w3", "no safe placement on the pinned display".to_owned()))?;
        let w3 = spawn_placed(leg, pid, socket, nonce, "w3", home, position, driver, || {
            placement_fence(&staging.join.pinned, home, &staging.join.other, staging.other_source, &[(w0.1, home), (w1.1, away)])
        }).map_err(|e| fail("w3", e))?;
        let position = placement_on(&staging.join.other, &staging.join.pinned)
            .ok_or_else(|| fail("w2", "no safe placement on the main display".to_owned()))?;
        let w2 = spawn_placed(leg, pid, socket, nonce, "w2", staging.other_source, position, driver, || {
            placement_fence(&staging.join.pinned, home, &staging.join.other, staging.other_source, &[(w0.1, home), (w1.1, away)])
        }).map_err(|e| fail("w2", e))?;
        // Re-establish the exact entry foreground after placing w2.
        driver.focus(&w0.0, w0.1).map_err(|(_, error)| fail("w0-focus", error))?;
        crate::fixture_leg::settle_hold(FOCUS_SETTLE_MS).map_err(|(_, error)| fail("w0-focus", error))?;
        await_focus(pid, w0.1, false).map_err(|e| fail("w0-focus", e))?;
        trailing_windows = Some((w2, w3));
    }
    let pre_entry = snap("pre-entry")?;
    let entry_row = pre_entry.displays.get(pin.row).ok_or_else(|| fail("pre-entry", "pinned display absent".to_owned()))?.spaces.clone();
    let mut expected = start_row.spaces.clone();
    expected.extend([home, away]);
    if let Some(staging) = &staging { expected.push(staging.pin_target); }
    if entry_row != expected { return Err(fail("pre-entry", format!("owned Desktops are not the exact ordered append {entry_row:?} != {expected:?}"))); }
    let home_ordinal = ordinal(&entry_row, home).map_err(|e| fail("pre-entry", e))?;
    let away_ordinal = ordinal(&entry_row, away).map_err(|e| fail("pre-entry", e))?;
    let retained = retain_element(pid, w0.1).map_err(|e| fail("retain", e))?;
    if read_member(&retained).map_err(|e| fail("retain", e))?.fullscreen {
        return Err(fail("retain", "subject is already fullscreen while home".to_owned()));
    }
    let other = match &staging { Some(staging) => staging.other_baseline.clone(), None => start.clone() };
    other_equal(&other, &pre_entry, pin.row).map_err(|e| fail("pre-entry", e))?;
    let trail = match (staging, trailing_windows) {
        (Some(staging), Some((w2, w3))) => Some(TrailingPrepared {
            join: staging.join, other_pin: staging.other_pin, pin_target: staging.pin_target,
            other_source: staging.other_source, other_target: staging.other_target, w2, w3,
        }),
        (None, None) => None,
        _ => return Err(fail("pre-entry", "any-display staging is inconsistent".to_owned())),
    };
    Ok(Prepared { arm, pin, home, away, home_ordinal, away_ordinal, w0, w1, retained, w1_retained, entry_row, other, starting, trail })
}

fn await_entry(leg: &mut LiveLeg<LiveLegTransport>, pid: u32, setup: &Prepared, before: &TopologySnapshot) -> Result<u64, String> {
    let pre = before.displays.get(setup.pin.row).ok_or("pre-entry snapshot lacks the pinned display")?;
    wait("fullscreen entry", ENTRY_WAIT_MS, || {
        let now = match snapshot() {
            Ok(now) => now,
            Err(error) => return Ok(Probe::Transient(error)),
        };
        let row = now.displays.get(setup.pin.row).ok_or("pinned display absent from entry snapshot")?;
        let added: Vec<u64> = row.spaces.iter().copied().filter(|sid| !pre.spaces.contains(sid)).collect();
        let [sid] = added.as_slice() else { return Ok(Probe::Pending) };
        let typed = match ffi::sls_space_type(*sid) {
            Ok(typed) => typed == SlsSpaceType::Fullscreen,
            Err(error) => return Ok(Probe::Transient(error.to_string())),
        };
        let joined = match ffi::sls_spaces_for_window(setup.w0.1) {
            Ok(spaces) => spaces.as_slice() == [*sid].as_slice(),
            Err(error) => return Ok(Probe::Transient(error.to_string())),
        };
        let cg = match ffi::cg_window_list_basic() {
            Ok(windows) => windows.iter().any(|window| window.wid == setup.w0.1 && window.pid == pid),
            Err(error) => return Ok(Probe::Transient(error.to_string())),
        };
        if !(row.current == Some(*sid) && typed && joined && cg) { return Ok(Probe::Pending); }
        // Identity and topology fences stay hard: a proved entry snapshot
        // that disagrees is a contract failure, never a transient read.
        other_equal(&setup.other, &now, setup.pin.row)?;
        row_order(&row.spaces, &setup.entry_row, Some(*sid))?;
        leg.note_fixture_fullscreen(*sid);
        Ok(Probe::Ready(*sid))
    })
}

fn complete_refusal(segment: &str) -> Option<&str> {
    complete_lines(segment).find(|line| {
        line.starts_with(ACTION_PREFIX) && line.contains(" refused reason=") && line.ends_with(" complete=false")
    })
}

#[derive(Clone, Copy)]
enum Segment<'a> {
    Detached(LegKind, &'a Expect),
    Trailing(&'a str),
}

impl Segment<'_> {
    fn ready(self, span: &str) -> Result<bool, String> {
        let refusal = complete_refusal(span);
        match self {
            Self::Detached(LegKind::Redundant, _) => Ok(refusal.is_some()),
            Self::Trailing(_) => {
                Ok(refusal.is_some() || complete_lines(span).any(|line| applied(line).is_some()))
            }
            Self::Detached(kind, _) => {
                if let Some(line) = refusal {
                    return Err(format!("{} leg action refused: {line}", kind.name()));
                }
                let op = complete_lines(span)
                    .find_map(|line| line.strip_prefix(DISPATCH_PREFIX))
                    .and_then(|rest| rest.strip_prefix("op="))
                    .and_then(|rest| rest.split_once(' ').map(|(op, _)| op));
                Ok(op.is_some_and(|op| {
                    complete_lines(span).any(|line| {
                        line.strip_prefix(ACTION_PREFIX)
                            .and_then(|action| action.strip_prefix(op))
                            .is_some_and(|rest| rest.starts_with(" changed="))
                            && line.ends_with(" complete=true")
                    })
                }))
            }
        }
    }
}

fn await_segment(
    path: &Path,
    offset: &mut u64,
    lane: Segment<'_>,
) -> Result<(usize, String), String> {
    let deadline = Instant::now() + Duration::from_millis(TERMINAL_WAIT_MS);
    loop {
        check_interrupted()?;
        let raw = read_stderr(path)?;
        let (span, _) = complete_span(&raw, *offset)?;
        if lane.ready(span)? {
            pump_for(TERMINAL_SETTLE_MS)?;
            let settled = read_stderr(path)?;
            let (span, end) = complete_span(&settled, *offset)?;
            let dispatches = match lane {
                Segment::Detached(kind, expect) => expect.classify(kind, span)?,
                Segment::Trailing(output) => {
                    *offset = end;
                    if let Some(line) = complete_refusal(span) {
                        return Err(format!("trailing select refused: {line}"));
                    }
                    classify_trailing(span, output)?
                }
            };
            *offset = end;
            return Ok((dispatches, span.to_owned()));
        }
        if Instant::now() >= deadline {
            return Err(match lane {
                Segment::Detached(kind, _) => format!("{} leg terminal absent", kind.name()),
                Segment::Trailing(_) => "trailing select terminal absent".to_owned(),
            });
        }
        ffi::pump_runloop_once(50);
    }
}

/// One controller recovery Mission-Control step is allowed only after the
/// exact product absence is proved. The gate stops the product once and
/// caches that proof; a refused proof refuses every later recovery step
/// without retrying the stop, so no MC is mutated on an unproved absence.
struct RecoveryGate { state: Option<Result<(), String>> }

impl RecoveryGate {
    const fn new() -> Self { Self { state: None } }
    /// Run the quiesce proof at most once and report whether it succeeded.
    fn attempt(&mut self, quiesce: impl FnOnce() -> Result<(), String>) -> bool {
        self.state.get_or_insert_with(quiesce).is_ok()
    }
    fn ensure(&mut self, leg: &mut LiveLeg<LiveLegTransport>) -> Result<(), String> {
        self.attempt(|| leg.quiesce_detached_product());
        match &self.state {
            Some(Ok(())) => Ok(()),
            Some(Err(error)) => Err(format!("recovery MC refused: {error}")),
            None => Err("recovery MC refused: product absence unproved".to_owned()),
        }
    }
    fn evidence(&self) -> Value {
        match &self.state {
            None => json!({"required": false}),
            Some(Ok(())) => json!({"required": true, "proved": true}),
            Some(Err(error)) => json!({"required": true, "proved": false, "error": error}),
        }
    }
    fn failure(&self) -> Option<&str> {
        match &self.state {
            Some(Err(error)) => Some(error.as_str()),
            None | Some(Ok(())) => None,
        }
    }
}

/// The only acceptance-success exit is a proved windowed retirement. A
/// fallback is restoration evidence only and fails the run even when every
/// measured leg passed.
fn acceptance_exit(outcome: &str, lingering: bool) -> Result<(), String> {
    if lingering || outcome != "retired" {
        return Err(format!(
            "windowed exit outcome '{outcome}' (lingering={lingering}) is not a proved retirement; detached acceptance not proved"
        ));
    }
    Ok(())
}

struct Leg { kind: LegKind, chord: String, caller: &'static str, wid: u32, source: u64, target: u64 }

struct MeasureRun<'a, 'd> {
    driver: &'a FixtureDriver<'d, LiveTransport>,
    pid: u32,
    setup: &'a Prepared,
    stderr: &'a Path,
    audit_start: u64,
    offset: &'a mut u64,
    phases: &'a mut Phases,
    modifier: ProbeModifier,
    sid: u64,
    entry_bounds: ffi::CgBounds,
    indicator: &'a IndicatorBaseline,
    output: &'a str,
}

fn measure_leg(run: &mut MeasureRun<'_, '_>, leg: &Leg) -> Result<Value, String> {
    let expect = Expect::new(run.setup, run.pid, run.sid, leg.source, leg.target);
    run.phases.mark(&format!("{}-start", leg.kind.name()))?;
    check_topology(run.setup, &snapshot()?, leg.source, Some(run.sid))?;
    if leg.kind == LegKind::Return {
        let sibling = crate::focus::read_agreement(run.pid, run.setup.w1.1);
        if !sibling.is_ok_and(|agreement| focus_matches(&agreement, run.pid, run.setup.w1.1)) {
            run.driver.focus(&run.setup.w1.0, run.setup.w1.1).map_err(|(_, error)| format!("away sibling focus refused ({error})"))?;
            crate::fixture_leg::settle_hold(FOCUS_SETTLE_MS).map_err(|(_, error)| format!("away sibling focus settle: {error}"))?;
        }
        bracket_focus(run.setup, run.pid, run.setup.w1.1, leg.source, Some(run.sid), false)?;
    } else {
        bracket_focus(run.setup, run.pid, run.setup.w0.1, leg.source, Some(run.sid), false)?;
        wait("retained fullscreen member", ENTRY_WAIT_MS, || {
            match read_member(&run.setup.retained) {
                Ok(member) => Ok(if member.fullscreen && member.valid() { Probe::Ready(()) } else { Probe::Pending }),
                Err(error) => Ok(Probe::Transient(error)),
            }
        })?;
    }
    if leg.kind != LegKind::Return && cg_bounds(run.setup.w0.1)? != run.entry_bounds {
        return Err(format!("{}: fullscreen bounds changed before the post", leg.kind.name()));
    }
    *run.offset = complete_len(&read_stderr(run.stderr)?);
    let leg_start = *run.offset;
    check_interrupted()?;
    run.driver.post(leg.caller, leg.wid, &leg.chord, run.modifier).map_err(|(_, error)| format!("{} post refused: {error}", leg.kind.name()))?;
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
                "detached",
                run.setup.home_ordinal,
            )?;
            Some(groups_json(&groups))
        }
        LegKind::Away => Some(groups_json(&await_phase(
            "away indicator render", run.stderr, leg_start, run.indicator, run.output, "desktop", run.setup.away_ordinal,
        )?)),
        LegKind::Return => Some(groups_json(&await_phase(
            "return indicator render", run.stderr, leg_start, run.indicator, run.output, "detached", run.setup.home_ordinal,
        )?)),
    };
    check_topology(run.setup, &snapshot()?, leg.target, Some(run.sid))?;
    if cg_bounds(run.setup.w0.1)? != run.entry_bounds { return Err(format!("{}: fullscreen bounds changed after the post", leg.kind.name())); }
    let ax = match leg.kind {
        LegKind::Redundant => {
            if !read_member(&run.setup.retained)?.fullscreen { return Err("redundant refusal left fullscreen".to_owned()); }
            json!({"fullscreen": true})
        }
        LegKind::Away => {
            let row = read_member(&run.setup.w1_retained)?;
            if row.wid != run.setup.w1.1 || row.fullscreen { return Err("away sibling is not the exact windowed member".to_owned()); }
            json!({"sibling": row})
        }
        LegKind::Return => {
            // Poll the exact AXWindows listing instead of reading once; the
            // retained readback, SLS/CG topology and independent direct
            // focus stay required. A transient AX read keeps polling.
            let row = wait("return AXWindows member", ENTRY_WAIT_MS, || {
                match read_rows(run.pid, &[run.setup.w0.1]) {
                    Ok(rows) => match row_of(&rows, run.setup.w0.1) {
                        Some(row) if row.fullscreen => Ok(Probe::Ready(row.clone())),
                        Some(_) => Ok(Probe::Transient("returned member AXFullScreen is not true".to_owned())),
                        None => Ok(Probe::Transient("return AXWindows does not list the member".to_owned())),
                    },
                    Err(error) => Ok(Probe::Transient(error)),
                }
            })?;
            let retained = read_member(&run.setup.retained)?;
            if retained.wid != run.setup.w0.1 || !retained.fullscreen || !retained.valid() {
                return Err("return retained readback is not the exact fullscreen member".to_owned());
            }
            let focus = bracket_focus(run.setup, run.pid, run.setup.w0.1, leg.target, Some(run.sid), false)?;
            json!({"wid": row.wid, "role": row.role, "subrole": row.subrole, "fullscreen": row.fullscreen,
                "frame": [row.frame.0, row.frame.1, row.frame.2, row.frame.3], "focus": focus})
        }
    };
    check_topology(run.setup, &snapshot()?, leg.target, Some(run.sid))?;
    if cg_bounds(run.setup.w0.1)? != run.entry_bounds { return Err(format!("{}: bounds moved after AX reads", leg.kind.name())); }
    run.phases.mark(&format!("{}-end", leg.kind.name()))?;
    Ok(json!({"leg": leg.kind.name(), "chord": leg.chord, "dispatch": dispatches, "segment_bytes": segment.len(), "ax": ax, "indicator": indicator}))
}

/// One trailing `select-0` reuse leg: its display rows, owned source and
/// last-ordinary target, the exact surface on the pinned row, and the
/// source window that stays the focused singleton member of `source`.
#[derive(Debug, Clone)]
struct TrailingSpec {
    name: &'static str,
    target_row: usize,
    target_identifier: String,
    source: u64,
    target: u64,
    other_row: usize,
    other_identifier: String,
    other_current: u64,
    surface: u64,
    surface_row: usize,
    output: String,
    caller: &'static str,
    wid: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrailingArrival {
    Pending,
    Arrived,
}

/// Pure precondition oracle for one trailing reuse leg: exactly two
/// identified rows, the source current on the target display, the target
/// exactly once and last among that row's ordinary Desktops, the target
/// absent from the other display, the other display on its expected owned
/// current, and the single typed surface entry on the pinned row.
fn trailing_precondition(pre: &TopologySnapshot, spec: &TrailingSpec) -> Result<(), String> {
    if pre.displays.len() != 2 {
        return Err("trailing select needs exactly two display rows".to_owned());
    }
    let target_row = pre.displays.get(spec.target_row).ok_or("trailing target display absent")?;
    let other_row = pre.displays.get(spec.other_row).ok_or("trailing other display absent")?;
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
    if target_row.spaces.iter().filter(|sid| **sid == spec.target).count() != 1 {
        return Err("trailing target is not exactly one entry of its display row".to_owned());
    }
    if other_row.spaces.contains(&spec.target) {
        return Err("trailing target is present on the other display".to_owned());
    }
    let target_surface = target_row.spaces.iter().filter(|sid| **sid == spec.surface).count();
    let other_surface = other_row.spaces.iter().filter(|sid| **sid == spec.surface).count();
    if spec.surface_row != spec.target_row && spec.surface_row != spec.other_row {
        return Err("trailing surface row is not one of the two displays".to_owned());
    }
    let expected = if spec.surface_row == spec.target_row { (1, 0) } else { (0, 1) };
    if (target_surface, other_surface) != expected {
        return Err("the detached surface is not exactly one entry of its row and absent from the other".to_owned());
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
fn trailing_arrival(
    pre: &TopologySnapshot,
    now: &TopologySnapshot,
    spec: &TrailingSpec,
) -> Result<TrailingArrival, String> {
    if now.displays.len() != pre.displays.len() {
        return Err("display count changed during the trailing select".to_owned());
    }
    for (index, (before, after)) in pre.displays.iter().zip(&now.displays).enumerate() {
        if before.identifier != after.identifier {
            return Err(format!("display {index} identity changed during the trailing select"));
        }
        if after.spaces != before.spaces {
            return Err(format!(
                "display {index} ordered Space row changed during the trailing select (creation or removal)"
            ));
        }
        if index != spec.target_row && after.current != before.current {
            return Err(format!("foreign display {index} current changed during the trailing select"));
        }
    }
    let row = now.displays.get(spec.target_row).ok_or("trailing target display absent")?;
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
fn trailing_native_holds(
    setup: &Prepared,
    spec: &TrailingSpec,
    entry_bounds: ffi::CgBounds,
) -> Result<(), String> {
    if ffi::sls_space_type(spec.surface).map_err(|e| e.to_string())? != SlsSpaceType::Fullscreen {
        return Err("the detached surface is not typed fullscreen".to_owned());
    }
    let member = |wid: u32, space: u64| -> Result<(), String> {
        if ffi::sls_spaces_for_window(wid).map_err(|e| e.to_string())?.as_slice() != [space] {
            return Err(format!("window {wid} is not the exact member of Space {space}"));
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

/// Trailing submit contract: exactly one `select-0` submission on the
/// multi-display pinned keyboard route for the expected output, exactly one
/// observed `dock-swipe` completion for one `op-<positive>`, and exactly one
/// changed terminal for that same operation. Zero detached dispatches, zero
/// refusals, zero creation probes.
fn classify_trailing(segment: &str, expected_output: &str) -> Result<usize, String> {
    if complete_lines(segment).any(|line| line.starts_with(DISPATCH_PREFIX)) {
        return Err("trailing select dispatched a detached switch".to_owned());
    }
    if complete_lines(segment).any(|line| line.contains("phase=trailing-probe")) {
        return Err("trailing select ran a synthetic creation probe".to_owned());
    }
    if let Some(line) = complete_refusal(segment) {
        return Err(format!("trailing select refused: {line}"));
    }
    let mut submits = Vec::new();
    let mut observed = Vec::new();
    for line in complete_lines(segment) {
        let Some(rest) = line.strip_prefix(ACTION_PREFIX) else { continue };
        if rest.starts_with("workspace-select-") {
            let Some(tail) = rest
                .strip_prefix("workspace-select-0 submitted route=dock-swipe-pinned output=")
            else {
                return Err("trailing submit is not select-0 on the pinned keyboard route".to_owned());
            };
            let Some(output) = tail.strip_suffix(" complete=false") else {
                return Err("trailing submit is not an incomplete submission record".to_owned());
            };
            submits.push(output);
            continue;
        }
        let Some((action, tail)) = rest.split_once(' ') else { continue };
        if let Some(ms) = tail.strip_prefix("observed route=dock-swipe complete=true observed_ms=") {
            if ms.parse::<u64>().is_err() {
                return Err("trailing observed_ms is not a u64".to_owned());
            }
            observed.push(action);
        }
    }
    if submits.as_slice() != [expected_output] {
        return Err(format!(
            "trailing select submits {submits:?}, want exactly {expected_output}"
        ));
    }
    let [op] = observed.as_slice() else {
        return Err(format!("trailing select observed {} operations, want one", observed.len()));
    };
    if !op
        .strip_prefix("op-")
        .and_then(|id| id.parse::<u64>().ok())
        .is_some_and(|id| id != 0)
    {
        return Err("trailing observed operation id is not op-<positive>".to_owned());
    }
    let applied_lines: Vec<(&str, bool)> = segment.lines().filter_map(applied).collect();
    match applied_lines.as_slice() {
        [(action, true)] if action == op => Ok(1),
        _ => Err("trailing select lacks exactly one changed terminal for its observed operation".to_owned()),
    }
}

struct TrailingRun<'a, 'b, 'd> {
    leg: &'a mut LiveLeg<'b, LiveLegTransport>,
    driver: &'a FixtureDriver<'d, LiveTransport>,
    setup: &'a Prepared,
    pid: u32,
    stderr: &'a Path,
    offset: &'a mut u64,
    phases: &'a mut Phases,
    modifier: ProbeModifier,
    entry_bounds: ffi::CgBounds,
}

fn measure_trailing(run: &mut TrailingRun<'_, '_, '_>, spec: &TrailingSpec) -> Result<Value, String> {
    run.phases.mark(&format!("{}-start", spec.name))?;
    let pre = snapshot()?;
    trailing_precondition(&pre, spec)?;
    trailing_native_holds(run.setup, spec, run.entry_bounds)?;
    if !read_member(&run.setup.retained)?.fullscreen {
        return Err(format!("{}: subject is not the fullscreen member before the post", spec.name));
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
            TrailingArrival::Arrived => match trailing_native_holds(run.setup, spec, run.entry_bounds) {
                Ok(()) => Ok(Probe::Ready(())),
                Err(error) => Ok(Probe::Transient(error)),
            },
        }
    })?;
    if trailing_arrival(&pre, &snapshot()?, spec)? != TrailingArrival::Arrived {
        return Err(format!("{}: target did not stay current after arrival", spec.name));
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

/// The exact window/Space that proves a pinned recovery source, or the
/// proved-empty fixture-owned trailing target (which carries no window).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PinnedRecovery {
    Window { wid: u32, space: u64 },
    Empty,
}

impl PinnedRecovery {
    const fn member(self) -> Option<(u32, u64)> {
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
fn pinned_recovery(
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

fn singleton_window_space(wid: u32) -> Result<u64, String> {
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

fn resolve_pinned_recovery(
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
enum OtherRecovery {
    InPlace,
    Switch,
}

fn other_recovery(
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
fn foreign_topology_holds(setup: &Prepared, now: &TopologySnapshot) -> Result<(), String> {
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
fn baseline_currents_hold(baseline: &[(usize, u64)], now: &TopologySnapshot) -> Result<(), String> {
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
fn restore_other_current(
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
        .get(trail.other_pin.row)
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
        goto(WaitMode::Recovery, &trail.other_pin, target, &now, None)?;
    }
    if snapshot()?
        .displays
        .get(trail.other_pin.row)
        .and_then(|row| row.current)
        != Some(target)
    {
        return Err("other display did not return to the restore target".to_owned());
    }
    Ok(())
}

fn prove_baseline(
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
    let Some(trail) = &setup.trail else {
        baseline_currents_hold(&baseline, &snapshot()?)?;
        return Ok(());
    };
    let original = baseline
        .iter()
        .find(|(index, _)| *index == trail.other_pin.row)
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
fn await_windowed_exit(
    leg: &mut LiveLeg<LiveLegTransport>,
    setup: &Prepared,
    pid: u32,
    sid: u64,
    recovery: &mut RecoveryGate,
) -> Result<AxMember, String> {
    wait_in(
        WaitMode::Recovery,
        "windowed exit",
        EXIT_WAIT_MS,
        || match windowed_exit_member(setup, pid, sid, ExitScope::Pinned) {
            Ok(Some(_)) => Ok(Probe::Ready(())),
            Ok(None) => Ok(Probe::Pending),
            Err(error) => Ok(Probe::Transient(error)),
        },
    )?;
    if let Some(trail) = &setup.trail {
        restore_other_current(leg, setup, recovery, trail.other_source)?;
    }
    wait_in(
        WaitMode::Recovery,
        "windowed exit",
        EXIT_WAIT_MS,
        || match windowed_exit_member(setup, pid, sid, ExitScope::Full) {
            Ok(Some(member)) => Ok(Probe::Ready(member)),
            Ok(None) => Ok(Probe::Pending),
            Err(error) => Ok(Probe::Transient(error)),
        },
    )
}

fn exit_fallback(leg: &mut LiveLeg<LiveLegTransport>, setup: &Prepared, pid: u32, sid: u64, recovery: &mut RecoveryGate) -> Result<(&'static str, bool), String> {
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
    leg.note_fixture_fullscreen_exit(if outcome.0 == "retired" { FixtureFullscreenExit::Retired } else { FixtureFullscreenExit::Fallback });
    Ok(outcome)
}

/// Prove the exact surface is current (returning to it when the measured legs
/// left an owned Desktop current) after the product is quiesced, then request
/// windowed mode. Retirement requires the positive windowed-exit proof; a
/// continued surface is only Fallback after the exact starting Desktop and
/// every display current are proved. Anything else is Unsafe and holds
/// teardown. No recovery Mission Control step runs without proved product
/// absence.
fn exit_detached(leg: &mut LiveLeg<LiveLegTransport>, driver: &FixtureDriver<'_, LiveTransport>, setup: &Prepared, pid: u32, sid: u64, recovery: &mut RecoveryGate) -> Result<(&'static str, bool), String> {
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
        Ok(ffi::sls_spaces_for_window(setup.w0.1).map_err(|e| e.to_string())?.as_slice() == [sid].as_slice())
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
    if !exact { return exit_fallback(leg, setup, pid, sid, recovery); }
    if let Err(error) = driver.set_probe_fullscreen(&setup.w0, false) { eprintln!("detached-away windowed request refused: {error}"); }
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

#[allow(clippy::too_many_lines)]
pub(crate) fn run(leg: &mut LiveLeg<LiveLegTransport>, driver: &FixtureDriver<'_, LiveTransport>, pid: u32,
    setup: &Prepared, product_dir: &Path, modifier: ProbeModifier, preset: InputPreset) -> Result<Value, (i32, String)> {
    let stderr = product_dir.join("stderr.log");
    let mut phases = Phases::start();
    let mut report = json!({
        "arm": setup.arm.name(), "fixture_pid": pid, "home": setup.home, "away": setup.away,
        "home_ordinal": setup.home_ordinal, "away_ordinal": setup.away_ordinal, "starting_sid": setup.starting,
        "output": crate::topology::output_key(setup.pin.cg_id), "readiness_verified": false,
        "entry": Value::Null, "legs": [], "exit": Value::Null, "no_member_writes": Value::Null,
        "windows": {"w0": {"caller": setup.w0.0, "wid": setup.w0.1}, "w1": {"caller": setup.w1.0, "wid": setup.w1.1}},
    });
    if let Some(trail) = &setup.trail {
        report["display_join"] = json!({
            "main_cg_id": trail.join.other.cg_id,
            "pinned": {"row": setup.pin.row, "cg_id": setup.pin.cg_id, "uuid": setup.pin.uuid},
            "other": {"row": trail.other_pin.row, "cg_id": trail.other_pin.cg_id, "uuid": trail.other_pin.uuid},
            "separate_spaces": true,
            "owned_sids": setup.owned_sids(),
        });
        report["windows"]["w2"] = json!({"caller": trail.w2.0, "wid": trail.w2.1});
        report["windows"]["w3"] = json!({"caller": trail.w3.0, "wid": trail.w3.1});
        report["trailing"] = json!({
            "legs": [],
            "targets": {
                "main": {"display": trail.other_pin.row, "source": trail.other_source, "target": trail.other_target},
                "pinned": {"display": setup.pin.row, "source": setup.home, "target": trail.pin_target},
            },
        });
    }
    let mut sid = None;
    let mut legs = Vec::new();
    let (mut audit_start, mut offset) = (0u64, 0u64);
    let mut requested = false;
    let measured = (|| -> Result<(), String> {
        report["readiness"] = await_ready(&stderr, preset.as_str(), modifier.as_str(), setup.home_ordinal, setup.away_ordinal)?;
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
        await_startup_settled(&stderr, pid, setup.w0.1)?;
        phases.mark("startup-settled")?;
        let before_entry = snapshot()?;
        let output = crate::topology::output_key(setup.pin.cg_id);
        // Baseline: the newest completed render must already show the
        // windowed Home Desktop on the pinned output, with both owned
        // Desktops visible and selectable. The native readback brackets the
        // candidate record; a completed contradiction fails at once.
        check_topology(setup, &before_entry, setup.home, None)?;
        let indicator = await_baseline(&stderr, &output, before_entry.displays.len(), setup.home_ordinal, setup.away_ordinal)?;
        check_topology(setup, &snapshot()?, setup.home, None)?;
        report["indicator"] = json!({"output": output, "baseline": groups_json(&indicator.groups)});
        audit_start = complete_len(&read_stderr(&stderr)?);
        check_interrupted()?;
        requested = true;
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
        sid = Some(surface);
        phases.mark("fullscreen-entry")?;
        FixtureDetachedRegistration { surface, member: setup.w0.1, pid, output: crate::topology::output_key(setup.pin.cg_id) }
            .publish(product_dir).map_err(|error| format!("detached registration publish refused ({error})"))?;
        phases.mark("registration")?;
        check_topology(setup, &snapshot()?, surface, Some(surface))?;
        let member = wait("retained fullscreen", ENTRY_WAIT_MS, || {
            match read_member(&setup.retained) {
                Ok(member) => Ok(if member.fullscreen && member.valid() { Probe::Ready(member) } else { Probe::Pending }),
                Err(error) => Ok(Probe::Transient(error)),
            }
        })?;
        let (entry_ax, proxy) = entry_member(&member, &read_rows(pid, &[])?, setup.w0.1)?;
        let entry_bounds = cg_bounds(setup.w0.1)?;
        check_topology(setup, &snapshot()?, surface, Some(surface))?;
        if cg_bounds(setup.w0.1)? != entry_bounds { return Err("entry: fullscreen bounds moved after AX reads".to_owned()); }
        report["entry_focus"] = bracket_focus(setup, pid, setup.w0.1, surface, Some(surface), false)?;
        report["entry"] = json!({"surface": surface, "ax": entry_ax, "proxy_ignored": proxy, "cg_bounds": entry_bounds});
        // Wait for exact product evidence for this member and surface,
        // either retained absence or a complete live foreground observation.
        let entry_context = await_context(&stderr, audit_start, pid, setup, surface)?;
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
        await_entry_foreground(&stderr, audit_start, pid, setup, &output, surface)?;
        phases.mark("entry-foreground")?;
        // Entry: only a completed render newer than the pre-request audit
        // start can prove the detached current; the native topology brackets
        // the candidate so a concurrent change cannot stand in for it.
        check_topology(setup, &snapshot()?, surface, Some(surface))?;
        let entry_groups = await_phase("detached entry render", &stderr, audit_start, &indicator, &output, "detached", setup.home_ordinal)?;
        check_topology(setup, &snapshot()?, surface, Some(surface))?;
        report["indicator"]["entry"] = groups_json(&entry_groups);
        if entry_context.branch == EntryContextBranch::LiveMember {
            // The live observation lists the member in the product inventory.
            // Refuse before the first chord if the product wrote to it
            // during entry. The shutdown audit still covers the whole run.
            let raw = read_stderr(&stderr)?;
            let span = raw.get(audit_start as usize..complete_len(&raw) as usize)
                .ok_or_else(|| "live entry no-write audit boundary invalid".to_owned())?;
            let audit = scan_writes(span, pid, setup.w0.1)?;
            report["entry_context"]["member_write_records"] = json!(audit.records);
        }
        let home_chord = format!("select-{}", setup.home_ordinal);
        let away_chord = format!("select-{}", setup.away_ordinal);
        {
            let mut measure = MeasureRun {
                driver, pid, setup, stderr: &stderr, audit_start, offset: &mut offset,
                phases: &mut phases, modifier, sid: surface, entry_bounds,
                indicator: &indicator, output: &output,
            };
            for leg in [
                Leg { kind: LegKind::Redundant, chord: home_chord.clone(), caller: "w0", wid: setup.w0.1, source: surface, target: surface },
                Leg { kind: LegKind::Away, chord: away_chord, caller: "w0", wid: setup.w0.1, source: surface, target: setup.away },
                Leg { kind: LegKind::Return, chord: home_chord, caller: "w1", wid: setup.w1.1, source: setup.away, target: surface },
            ] {
                let measured = measure_leg(&mut measure, &leg)?;
                let evidence = measured["indicator"].clone();
                if !evidence.is_null() {
                    report["indicator"][leg.kind.name()] = evidence;
                }
                legs.push(measured);
                report["legs"] = json!(legs.clone());
            }
        }
        if let Some(trail) = &setup.trail {
            let mut trailing = Vec::new();
            // Ordinary pinned Mission Control requires every display's
            // current Space to be a Desktop. Keep w0 fullscreen but take
            // its surface off-current before either trailing leg.
            phases.mark("trailing-desktop-source")?;
            goto(
                WaitMode::Forward,
                &setup.pin,
                setup.home,
                &snapshot()?,
                Some((setup.w0.1, surface)),
            )?;
            check_topology(setup, &snapshot()?, setup.home, Some(surface))?;
            let main_spec = TrailingSpec {
                name: "trailing-main",
                target_row: trail.other_pin.row,
                target_identifier: trail.other_pin.uuid.clone(),
                source: trail.other_source,
                target: trail.other_target,
                other_row: setup.pin.row,
                other_identifier: setup.pin.uuid.clone(),
                other_current: setup.home,
                surface,
                surface_row: setup.pin.row,
                output: crate::topology::output_key(trail.join.other.cg_id),
                caller: "w2",
                wid: trail.w2.1,
            };
            {
                let mut run = TrailingRun {
                    leg: &mut *leg, driver, setup, pid, stderr: &stderr, offset: &mut offset,
                    phases: &mut phases, modifier, entry_bounds,
                };
                trailing.push(measure_trailing(&mut run, &main_spec)?);
            }
            report["trailing"]["legs"] = json!(trailing.clone());
            // Restore the main display's owned source so the detached
            // baseline (other current and rows) holds again.
            phases.mark("trailing-main-restore")?;
            goto(
                WaitMode::Forward,
                &trail.other_pin,
                trail.other_source,
                &snapshot()?,
                Some((trail.w2.1, trail.other_source)),
            )?;
            check_topology(setup, &snapshot()?, setup.home, Some(surface))?;
            // Pinned leg: home is current, w0 stays the fullscreen member
            // of the surface, w3 is the focused source on home.
            let pin_spec = TrailingSpec {
                name: "trailing-pinned",
                target_row: setup.pin.row,
                target_identifier: setup.pin.uuid.clone(),
                source: setup.home,
                target: trail.pin_target,
                other_row: trail.other_pin.row,
                other_identifier: trail.other_pin.uuid.clone(),
                other_current: trail.other_source,
                surface,
                surface_row: setup.pin.row,
                output: crate::topology::output_key(setup.pin.cg_id),
                caller: "w3",
                wid: trail.w3.1,
            };
            {
                let mut run = TrailingRun {
                    leg: &mut *leg, driver, setup, pid, stderr: &stderr, offset: &mut offset,
                    phases: &mut phases, modifier, entry_bounds,
                };
                trailing.push(measure_trailing(&mut run, &pin_spec)?);
            }
            report["trailing"]["legs"] = json!(trailing);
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
        Ok(())
    })();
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
        match read_stderr(&stderr) {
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
                        .ok_or_else(|| "product stderr audit start is not a char boundary".to_owned())
                        .and_then(|span| scan_writes(span, pid, setup.w0.1))
                };
                match (scan, terminal) {
                    (Ok(audit), Ok(terminal)) => {
                        let warning = (audit.fenced > 0)
                            .then(|| format!("{} fenced-no-call record(s) name the member", audit.fenced));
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
                            (Some(scan), Some(terminal)) => format!("write audit failed ({scan}); terminal evidence failed ({terminal})"),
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
                report["no_member_writes"] = json!({"proved": false, "error": error, "span_start": audit_start});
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
    let exit = if !quiesced && sid.is_some() {
        Ok(("blocked", false))
    } else {
        match sid { Some(surface) => exit_detached(leg, driver, setup, pid, surface, &mut recovery), None => Ok(("none", false)) }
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
    let (outcome, lingering) = exited.ok_or_else(|| (1, "detached-away exit produced no outcome".to_owned()))?;
    if let Err(error) = acceptance_exit(outcome, lingering) { refuse!(error); }
    phases.mark("exit").map_err(|error| (1, error))?;
    let surface = sid.ok_or_else(|| (1, "detached-away lost its surface".to_owned()))?;
    let after = snapshot().map_err(|error| (1, error))?;
    if let Err(error) = other_equal(&setup.other, &after, setup.pin.row) { refuse!(error); }
    let row = after.displays.get(setup.pin.row).ok_or((1, "pinned row absent".to_owned()))?;
    if row.current != Some(setup.home) { refuse!("post-exit home current unproved"); }
    if ffi::sls_spaces_for_window(setup.w0.1).map_err(|e| (1, e.to_string()))?.as_slice() != [setup.home].as_slice() {
        refuse!("post-exit subject membership is not the home Desktop");
    }
    if after.all_sids().contains(&surface) { refuse!("fullscreen surface survived its retirement proof"); }
    if let Err(error) = row_order(&row.spaces, &setup.entry_row, None) { refuse!(error); }
    if let Some(trail) = &setup.trail {
        let main_row = after.displays.get(trail.other_pin.row)
            .ok_or((1, "post-exit main row absent".to_owned()))?;
        if main_row.current != Some(trail.other_source) {
            refuse!("post-exit main current is not the owned source Desktop");
        }
        for (label, wid, space) in [
            ("main source", trail.w2.1, trail.other_source),
            ("pinned source", trail.w3.1, setup.home),
        ] {
            if ffi::sls_spaces_for_window(wid).map_err(|e| (1, e.to_string()))?.as_slice() != [space] {
                refuse!(format!("post-exit {label} window membership changed"));
            }
        }
        for (label, row, target) in [
            ("pinned", setup.pin.row, trail.pin_target),
            ("main", trail.other_pin.row, trail.other_target),
        ] {
            let display = after.displays.get(row)
                .ok_or((1, format!("post-exit {label} row absent")))?;
            if display.spaces.last() != Some(&target) {
                refuse!(format!("post-exit {label} trailing target is not the last Desktop"));
            }
        }
        leg.transport_mut().space_require_empty(trail.pin_target)
            .map_err(|e| (1, format!("post-exit pinned trailing target not empty ({e})")))?;
        leg.transport_mut().space_require_empty(trail.other_target)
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
    let Some(windowed) = windowed else { refuse!("post-exit windowed AX proof failed") };
    report["post_exit"] = json!({"ax_fullscreen": false, "role": windowed.role, "subrole": windowed.subrole});
    report["phases"] = phases.value();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mc_probe::{DisplaySpaces, TopologySnapshot};

    fn expect(kind: LegKind) -> Expect {
        Expect { output: "macos-display-1".into(), surface: 320,
            source: if kind == LegKind::Return { 319 } else { 320 },
            target: if kind == LegKind::Away { 319 } else { 320 }, pid: 12168, wid: 10747 }
    }
    fn dispatch(expect: &Expect, op: &str) -> String { format!("{DISPATCH_PREFIX}op={op} {}", expect.tail()) }
    fn applied(op: &str) -> String { format!("{ACTION_PREFIX}{op} changed=true caffeinate_reaped=false complete=true") }
    fn snapshot(rows: &[(&[u64], u64)]) -> TopologySnapshot {
        TopologySnapshot { displays: rows.iter().enumerate().map(|(index, (spaces, current))| DisplaySpaces {
            identifier: Some(format!("display-{index}")), spaces: spaces.to_vec(), current: Some(*current) }).collect() }
    }

    #[test]
    fn capture3_replay_pins_readiness_dispatch_terminals_and_relative_rows() {
        let head = format!("{}preset=authentic role=ctrl gate=owned detached=armed ", crate::workspace_select::FIXTURE_SELECT_READINESS_PREFIX);
        let ready = format!("{head}count=2 ordinal=3 ordinal=4");
        assert_eq!(readiness_ordinals(&ready, &head), Ok(vec![3, 4]));
        assert!(readiness_ordinals(&ready.replace("count=2", "count=3"), &head).is_err());
        assert!(readiness_ordinals(&ready.replace("ordinal=4", "ordinal=0"), &head).is_err());
        assert!(readiness_ordinals(&ready.replace("gate=owned", "gate=none"), &head).is_err());
        let away = expect(LegKind::Away);
        let segment = format!("{}\n{}", dispatch(&away, "select-4"), applied("select-4"));
        assert_eq!(away.classify(LegKind::Away, &segment), Ok(1));
        assert!(away.classify(LegKind::Away, &segment.replace("changed=true", "changed=false")).is_err());
        assert!(away.classify(LegKind::Away, &dispatch(&away, "select-4")).is_err());
        let back = expect(LegKind::Return);
        assert_eq!(back.classify(LegKind::Return, &format!("{}\n{}", dispatch(&back, "select-3"), applied("select-3"))), Ok(1));
        let entry = [1, 317, 319];
        row_order(&[1, 317, 320, 319], &entry, Some(320)).unwrap();
        assert!(row_order(&[1, 319, 317, 320], &entry, Some(320)).is_err());
        assert_eq!(ordinal(&[1, 317, 320, 319], 320), Ok(3));
    }

    #[test]
    fn redundant_refusal_is_exact_and_dispatches_nothing() {
        let expect = Expect { surface: 337, source: 337, target: 337, pid: 32796, wid: 11071, ..expect(LegKind::Redundant) };
        let refusal = format!("{ACTION_PREFIX}op-1 refused reason={} complete=false", expect.reason());
        let segment = format!("{ACTION_PREFIX}workspace-select-2 submitted route=dock-swipe-pinned output=macos-display-1 complete=false\n{ACTION_PREFIX}op-1 observed route=dock-swipe complete=false observed_ms=297\n{refusal}");
        assert_eq!(expect.classify(LegKind::Redundant, &segment), Ok(0));
        assert!(expect.classify(LegKind::Redundant, &refusal.replace("op-1", "select-3")).is_err());
        assert!(expect.classify(LegKind::Redundant, &refusal.replace("op-1", "op-0")).is_err());
        assert!(expect.classify(LegKind::Redundant, &format!("{DISPATCH_PREFIX}op=op-1 {}\n{segment}", expect.tail())).is_err());
        assert!(expect.classify(LegKind::Redundant, &segment.replace("surface=337", "surface=319")).is_err());
        assert!(expect.classify(LegKind::Redundant, &format!("{segment}\n{refusal}")).is_err());
    }

    #[test]
    fn native_axes_pin_singletons_omission_proxy_and_direct_focus() {
        let start = snapshot(&[(&[1], 1), (&[156], 156)]);
        assert!(other_equal(&start, &snapshot(&[(&[1, 317, 320, 319], 320), (&[156], 156)]), 0).is_ok());
        assert!(other_equal(&start, &snapshot(&[(&[1], 1), (&[156, 200], 156)]), 0).is_err());
        let retained = AxMember { wid: 10747, role: "AXWindow".into(), subrole: "AXStandardWindow".into(), fullscreen: true, frame: (0.0, 0.0, 2240.0, 1260.0) };
        let sibling = AxMember { wid: 10808, role: "AXWindow".into(), subrole: "AXStandardWindow".into(), fullscreen: false, frame: (0.0, 0.0, 800.0, 632.0) };
        assert!(row_of(&[sibling], 10747).is_none());
        let proxy = AxMember { wid: 10815, role: "AXWindow".into(), subrole: "AXUnknown".into(), fullscreen: false, frame: (0.0, 0.0, 2240.0, 1260.0) };
        assert!(entry_member(&retained, &[proxy], 10747).unwrap().1);
        assert!(entry_member(&AxMember { fullscreen: false, ..retained.clone() }, std::slice::from_ref(&retained), 10747).is_err());
        let agreement = crate::focus::FocusAgreement { workspace_pid: 12168, workspace_bundle: "io.github.omnitiler.live-fixture".into(),
            ax_pid: 12168, ax_wid: Some(10747), cg_wid_owned: true, evidence_route: DIRECT_FOCUS_ROUTE.into() };
        assert!(focus_matches(&agreement, 12168, 10747));
        assert!(!focus_matches(&crate::focus::FocusAgreement { evidence_route: "slps-front-direct-main".into(), ..agreement }, 12168, 10747));
    }

    fn fenced(pid: u32, wid: u32, kind: &str) -> String {
        format!("tiler-macos tile native-window-write pid={pid} wid={wid} kind={kind} outcome=fenced-no-call\n")
    }
    fn called(pid: u32, wid: u32, kind: &str) -> String {
        format!("tiler-macos tile native-window-write pid={pid} wid={wid} kind={kind} outcome=called\n")
    }
    const RUN4_CLOSE_ABSENCE: &str = "tiler-diag stage=close-absence stamp_us=664815 pid=37809 gen=1 obs=4 wid=11328 cg=owned home=unavailable fate=retained-cg-alive covering=0 detached=351 retained=proved\n";
    const RUN4_CLOSE_REPORT: &str = "tiler-diag stage=close-report stamp_us=665106 dispatch=4 obs=9 req=4 trace=4 pid=37809 gen=1\n";
    const RUN4_REPORT: &str = "tiler-diag stage=report stamp_us=665184 dispatch=4 obs=9 req=4 known=0 foreground=- inventory_complete=1 gap=0\n";
    const RUN4_CLOSE_REPLY: &str = "tiler-diag stage=close-reply stamp_us=666310 dispatch=4 obs=9 req=4\n";
    const RUN4_CONTROLLED: &str = "tiler-log seq=110 t=700ms pid=37809 gen=1 ref=4 kind=diag-reply outcome=controlled count=1\n";
    /// The exact captured action/dispatch records from run 4 (`:206-244`,
    /// `:280-386`, `:427-491`), one line per record and nothing else. The
    /// only translation is the historical redundant prose to the product's
    /// structured token.
    const RUN4_LEG_RECORDS: &str = "\
tiler-macos dev select action=workspace-select-2 submitted route=dock-swipe-pinned output=macos-display-1 complete=false
tiler-macos dev select action=op-1 observed route=dock-swipe complete=false observed_ms=297
tiler-macos dev select action=op-1 refused reason=redundant-select surface=351 member=37809_11328 complete=false
tiler-macos dev select action=workspace-select-3 submitted route=dock-swipe-pinned output=macos-display-1 complete=false
tiler-macos fixture detached-select dispatch op=op-2 output=macos-display-1 source=351 source_kind=fullscreen target=350 target_kind=user member=37809_11328 surface=351
tiler-macos dev select action=op-2 observed route=dock-swipe complete=true observed_ms=949
tiler-macos dev select action=op-2 changed=true caffeinate_reaped=true complete=true
tiler-macos dev select action=workspace-select-2 submitted route=dock-swipe-pinned output=macos-display-1 complete=false
tiler-macos fixture detached-select dispatch op=op-3 output=macos-display-1 source=350 source_kind=user target=351 target_kind=fullscreen member=37809_11328 surface=351
tiler-macos dev select action=op-3 observed route=dock-swipe complete=true observed_ms=581
tiler-macos dev select action=op-3 changed=true caffeinate_reaped=true complete=true";

    fn run4_expect(kind: LegKind) -> Expect {
        Expect { output: "macos-display-1".into(), surface: 351,
            source: if kind == LegKind::Return { 350 } else { 351 },
            target: if kind == LegKind::Away { 350 } else { 351 }, pid: 37809, wid: 11328 }
    }

    #[test]
    fn member_write_audit_counts_fenced_no_calls_and_refuses_calls() {
        let audit = scan_writes(&fenced(12168, 10747, "frame"), 12168, 10747).unwrap();
        assert_eq!((audit.records, audit.fenced, audit.kinds.as_slice()), (1, 1, ["frame"].as_slice()));
        assert!(scan_writes(&called(12168, 10747, "frame-size"), 12168, 10747).is_err());
        assert!(scan_writes(&called(12168, 10747, "frame"), 12168, 10747).is_err());
        assert!(scan_writes(&called(12168, 10747, "focus-public"), 12168, 10747).is_err());
        assert!(scan_writes(&fenced(12168, 10747, "focus-slps"), 12168, 10747).is_ok());
        // A foreign call is not this audit's evidence.
        let mixed = format!("{}{}", called(9, 8, "frame-size"), fenced(12168, 10747, "frame"));
        assert_eq!(scan_writes(&mixed, 12168, 10747).unwrap().records, 1);
    }

    #[test]
    fn member_write_audit_refuses_malformed_unknown_and_incomplete_evidence() {
        let prefix = "tiler-macos tile native-window-write ";
        assert!(scan_writes(&format!("{prefix}pid=12168 wid=10747 kind=frame-warp outcome=fenced-no-call\n"), 12168, 10747).is_err());
        assert!(scan_writes(&format!("{prefix}pid=12168 wid=10747 kind=frame outcome=maybe\n"), 12168, 10747).is_err());
        assert!(scan_writes(&format!("{prefix}pid=12168 wid=10747 kind=frame\n"), 12168, 10747).is_err());
        assert!(scan_writes(&format!("{prefix}pid=12168 wid=not-decimal kind=frame outcome=called\n"), 12168, 10747).is_err());
        // Missing, empty, or truncated logs never pass vacuously.
        assert!(scan_writes("", 12168, 10747).is_err());
        assert!(scan_writes(fenced(12168, 10747, "frame").trim_end(), 12168, 10747).is_err());
        // A bare audit marker and a noncanonical separator are audit
        // evidence, never unrelated lines: fail closed without an identity.
        assert!(scan_writes("tiler-macos tile native-window-write\n", 12168, 10747).is_err());
        assert!(scan_writes(
            "tiler-macos tile native-window-write\tpid=9 wid=8 kind=frame outcome=called\n",
            12168,
            10747
        )
        .is_err());
        // A duplicate member pair after a foreign-looking leading identity
        // makes the target ambiguous: it must refuse, never pass as foreign.
        assert!(scan_writes(
            &format!("{prefix}pid=9 wid=8 kind=frame outcome=called pid=12168 wid=10747\n"),
            12168,
            10747
        )
        .is_err());
        // A fully proved foreign record is ignored even with an unknown token.
        assert!(scan_writes(&format!("{prefix}pid=9 wid=8 kind=frame-warp outcome=called\n"), 12168, 10747).is_ok());
    }

    #[test]
    fn startup_settle_seam_requires_member_frame_set_and_counts_later_records() {
        let frame = "tiler-macos tile frame-set pid=12168 wid=10747 revision=2 requested=(8, 38, 2224, 1123) readback=None outcome=fenced exact=false elapsed_ms=3 now_ms=8\n";
        assert_eq!(startup_progress(frame, 12168, 10747), (true, 1));
        assert_eq!(startup_progress(&format!("{frame}{}", fenced(12168, 10747, "frame")), 12168, 10747), (true, 2));
        assert_eq!(startup_progress(&format!("{frame}{}", fenced(1, 2, "frame")), 12168, 10747), (true, 1));
        // An incomplete tail is not a record and does not satisfy the barrier.
        assert!(!startup_progress("tiler-macos tile frame-set pid=12168 wid=10747 outcome=fen", 12168, 10747).0);
        assert!(!startup_progress(&frame.replace("wid=10747", "wid=10748"), 12168, 10747).0);
    }

    #[test]
    fn context_barrier_requires_exact_retained_proof_then_correlated_close() {
        // The exact run-4 `:149`/`:157`/`:158` chain: the retained absence,
        // the next close-report of the same pid/gen, then the complete
        // report matched to that dispatch. `close-absence obs=4` and the
        // core `obs=9` are different clocks and are never compared.
        let with_report = format!("{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{RUN4_REPORT}");
        let with_controlled =
            format!("{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{RUN4_CLOSE_REPLY}{RUN4_CONTROLLED}");
        assert!(context_proved(&with_report, 37809, 11328, 351));
        assert!(context_proved(&with_controlled, 37809, 11328, 351));
        // The proof needs the correlation chain, not just one line.
        assert!(!context_proved(RUN4_CLOSE_ABSENCE, 37809, 11328, 351));
        assert!(!context_proved(&format!("{RUN4_CLOSE_ABSENCE}{RUN4_REPORT}"), 37809, 11328, 351));
        assert!(!context_proved(
            &format!("{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}"),
            37809,
            11328,
            351
        ));
        assert!(!context_proved(
            &format!("{RUN4_CLOSE_REPORT}{RUN4_REPORT}{RUN4_CLOSE_ABSENCE}"),
            37809,
            11328,
            351
        ));
        // Exact member/surface identity only.
        assert!(!context_proved(&with_report, 37809, 11328, 350));
        assert!(!context_proved(&with_report, 37809, 11329, 351));
        let not_proved = RUN4_CLOSE_ABSENCE.replace("retained=proved", "retained=unknown");
        assert!(!context_proved(
            &format!("{not_proved}{RUN4_CLOSE_REPORT}{RUN4_REPORT}"),
            37809,
            11328,
            351
        ));
        // The next close-report must be the same generation.
        let wrong_generation = format!(
            "{RUN4_CLOSE_ABSENCE}{}{RUN4_REPORT}",
            RUN4_CLOSE_REPORT.replace("gen=1", "gen=2")
        );
        assert!(!context_proved(&wrong_generation, 37809, 11328, 351));
        // A later matching close-report cannot rescue an unrelated one in
        // front of it: the next close-report owns the correlation.
        let unrelated_next = format!(
            "{RUN4_CLOSE_ABSENCE}{}{RUN4_CLOSE_REPORT}{RUN4_REPORT}",
            RUN4_CLOSE_REPORT.replace("gen=1", "gen=2")
        );
        assert!(!context_proved(&unrelated_next, 37809, 11328, 351));
        // The report must match the close-report's dispatch (and clock).
        let wrong_dispatch = format!(
            "{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{}",
            RUN4_REPORT.replace("dispatch=4", "dispatch=5")
        );
        assert!(!context_proved(&wrong_dispatch, 37809, 11328, 351));
        let wrong_obs = format!(
            "{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{}",
            RUN4_REPORT.replace("obs=9", "obs=10")
        );
        assert!(!context_proved(&wrong_obs, 37809, 11328, 351));
        // Inventory completeness and gap are part of the proof.
        let incomplete = format!(
            "{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{}",
            RUN4_REPORT.replace("inventory_complete=1", "inventory_complete=0")
        );
        assert!(!context_proved(&incomplete, 37809, 11328, 351));
        let gapped = format!(
            "{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{}",
            RUN4_REPORT.replace("gap=0", "gap=1")
        );
        assert!(!context_proved(&gapped, 37809, 11328, 351));
        // A controlled reply must correlate to the same dispatch, not merely
        // share the generation.
        let wrong_reply = format!(
            "{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{RUN4_CLOSE_REPLY}{}",
            RUN4_CONTROLLED.replace("ref=4", "ref=5")
        );
        assert!(!context_proved(&wrong_reply, 37809, 11328, 351));
        // An intervening observation of the same member that stops proving
        // this surface invalidates the earlier proof: fail closed.
        let invalidated = format!(
            "{RUN4_CLOSE_ABSENCE}{}{RUN4_CLOSE_REPORT}{RUN4_REPORT}",
            RUN4_CLOSE_ABSENCE.replace("retained=proved", "retained=unknown")
        );
        assert!(!context_proved(&invalidated, 37809, 11328, 351));
        // A prune of the exact member also invalidates it; an unrelated
        // member's prune leaves this proof intact.
        let member_pruned = "tiler-diag stage=close-pruned stamp_us=664900 pid=37809 gen=1 obs=4 id=37809_11328 covering=0\n";
        let pruned = format!("{RUN4_CLOSE_ABSENCE}{member_pruned}{RUN4_CLOSE_REPORT}{RUN4_REPORT}");
        assert!(!context_proved(&pruned, 37809, 11328, 351));
        let foreign_pruned = "tiler-diag stage=close-pruned stamp_us=664900 pid=37809 gen=1 obs=4 id=37809_11329 covering=0\n";
        let untouched = format!("{RUN4_CLOSE_ABSENCE}{foreign_pruned}{RUN4_CLOSE_REPORT}{RUN4_REPORT}");
        assert!(context_proved(&untouched, 37809, 11328, 351));
        for invalidation in [not_proved.as_str(), member_pruned] {
            assert!(!context_proved(
                &format!("{with_report}{invalidation}"),
                37809,
                11328,
                351
            ));
        }
        assert!(context_proved(
            &format!("{with_report}{foreign_pruned}"),
            37809,
            11328,
            351
        ));
        // A mid-flush following line is not a record.
        let partial = format!(
            "{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{}",
            RUN4_REPORT.trim_end()
        );
        assert!(!context_proved(&partial, 37809, 11328, 351));
    }

    // Exact product capture for the any-display entry request: stderr lines
    // 362-422, starting at the first `seq=224` observation and ending at the
    // completed gen-4 indicator render. The only close-absences in it name
    // w3=12963 on an ordinary Desktop (`detached=0`), never w0=12939 on the
    // detached surface 419.
    const ANY_DISPLAY_LIVE: &str = r#"tiler-diag stage=close-absence stamp_us=1459905 pid=84675 gen=1 obs=8 wid=12963 cg=owned home=macos-display-2:space-414 fate=retained-cg-alive covering=1 detached=0 retained=not-attempted
tiler-log seq=225 t=1505ms pid=84675 gen=1 ref=8 kind=domain outcome=topology-adopted count=7
tiler-log seq=226 t=1505ms pid=84675 gen=1 ref=8 kind=observation outcome=applied count=2
tiler-diag stage=close-report stamp_us=1460674 dispatch=8 obs=17 req=8 trace=8 pid=84675 gen=1
tiler-diag stage=report stamp_us=1460812 dispatch=8 obs=17 req=8 known=1 foreground=84675_12939 inventory_complete=1 gap=0
tiler-log seq=227 t=1505ms pid=84675 gen=1 ref=17 kind=diag-report outcome=fg-known-target count=0
tiler-log seq=228 t=1505ms pid=84675 gen=1 ref=17 kind=diag-report-view outcome=complete count=0
tiler-log seq=229 t=1505ms pid=84675 gen=1 ref=17 kind=diag-report-roster outcome=complete count=1
tiler-log seq=230 t=1505ms pid=84675 gen=1 ref=17 kind=diag-close outcome=report-sent count=1460672
tiler-log seq=231 t=1506ms pid=0 gen=0 ref=8 kind=timing-report outcome=host-change count=566
tiler-log seq=232 t=1509ms pid=0 gen=0 ref=8 kind=timing-core outcome=host-change count=2884
tiler-log seq=233 t=1509ms pid=0 gen=0 ref=8 kind=timing-accept outcome=host-change count=45
tiler-diag stage=hold-cover stamp_us=1463969 obs=17 reply=8 req=8 gap=0 fg=84675_12939 members_readable=3 members_unreadable=0 unreadable=none skipped=none roster=complete
tiler-diag stage=close-reply stamp_us=1464248 dispatch=8 obs=17 req=8
tiler-log seq=234 t=1509ms pid=84675 gen=1 ref=8 kind=diag-reply outcome=controlled count=0
tiler-log seq=235 t=1509ms pid=84675 gen=1 ref=8 kind=diag-reply outcome=controlled count=1
tiler-log seq=236 t=1509ms pid=84675 gen=1 ref=8 kind=diag-close outcome=reply-applied count=1464246
tiler-macos dev detached-apply stamp_us=1464388 obs=17 out=macos-display-1 current_known=true desktop=space-417 detached=-/- proof=-
tiler-macos dev detached-apply stamp_us=1464388 obs=17 out=macos-display-2 current_known=true desktop=- detached=macos-display-2/fullscreen-419 proof_sid=419 proof_home=ws-5
tiler-diag stage=batch-queued stamp_us=1464742 dispatch=8 frames=0 ops=0 overlay_skipped=0
tiler-diag stage=focus stamp_us=1464884 id=unavailable cause=positive-close target=unavailable observed=- known=0 report=8 outcome=envelope-absent provenance=retained
tiler-log seq=237 t=1510ms pid=84675 gen=1 ref=8 kind=core-reply outcome=reconcile-accepted count=0
tiler-log seq=238 t=1510ms pid=84675 gen=1 ref=8 kind=close-focus outcome=absent count=0
tiler-log seq=239 t=1510ms pid=0 gen=0 ref=8 kind=diag-focus-close outcome=envelope-absent count=0
tiler-log seq=240 t=1510ms pid=0 gen=0 ref=8 kind=timing-publish outcome=host-change count=1166
tiler-log seq=241 t=1510ms pid=0 gen=0 ref=8 kind=timing-dispatch outcome=applied count=4736
tiler-diag stage=batch-done stamp_us=1477758 pid=84675 worker_obs=8 first=0 cmds=0 readback=snapshot traces=none
tiler-log seq=242 t=1522ms pid=84675 gen=1 ref=0 kind=timing-observe outcome=snapshot count=12872
tiler-log seq=243 t=1543ms pid=84675 gen=1 ref=9 kind=observation outcome=published count=2
tiler-log seq=244 t=1543ms pid=0 gen=0 ref=9 kind=timing-intake outcome=host-change count=0
tiler-log seq=245 t=1543ms pid=0 gen=0 ref=9 kind=timing-queue outcome=host-change count=71
tiler-log seq=246 t=1543ms pid=84675 gen=1 ref=9 kind=observation outcome=non-domain-omitted count=1
tiler-diag stage=close-absence stamp_us=1498807 pid=84675 gen=1 obs=9 wid=12963 cg=owned home=macos-display-2:space-414 fate=retained-cg-alive covering=1 detached=0 retained=not-attempted
tiler-log seq=247 t=1544ms pid=84675 gen=1 ref=9 kind=observation outcome=applied count=2
tiler-diag stage=close-report stamp_us=1499675 dispatch=9 obs=18 req=9 trace=9 pid=84675 gen=1
tiler-diag stage=report stamp_us=1499806 dispatch=9 obs=18 req=9 known=1 foreground=84675_12939 inventory_complete=1 gap=0
tiler-log seq=248 t=1544ms pid=84675 gen=1 ref=18 kind=diag-report outcome=fg-known-target count=0
tiler-log seq=249 t=1544ms pid=84675 gen=1 ref=18 kind=diag-report-view outcome=complete count=0
tiler-log seq=250 t=1544ms pid=84675 gen=1 ref=18 kind=diag-report-roster outcome=complete count=1
tiler-log seq=251 t=1544ms pid=84675 gen=1 ref=18 kind=diag-close outcome=report-sent count=1499673
tiler-log seq=252 t=1545ms pid=0 gen=0 ref=9 kind=timing-report outcome=host-change count=540
tiler-log seq=253 t=1549ms pid=0 gen=0 ref=9 kind=timing-core outcome=host-change count=4170
tiler-diag stage=hold-cover stamp_us=1504316 obs=18 reply=9 req=9 gap=0 fg=84675_12939 members_readable=3 members_unreadable=0 unreadable=none skipped=none roster=complete
tiler-diag stage=close-reply stamp_us=1504544 dispatch=9 obs=18 req=9
tiler-log seq=254 t=1549ms pid=0 gen=0 ref=9 kind=timing-accept outcome=host-change count=121
tiler-macos dev detached-apply stamp_us=1504714 obs=18 out=macos-display-1 current_known=true desktop=space-417 detached=-/- proof=-
tiler-macos dev detached-apply stamp_us=1504714 obs=18 out=macos-display-2 current_known=true desktop=- detached=macos-display-2/fullscreen-419 proof_sid=419 proof_home=ws-5
tiler-log seq=255 t=1549ms pid=84675 gen=1 ref=9 kind=diag-reply outcome=controlled count=0
tiler-log seq=256 t=1549ms pid=84675 gen=1 ref=9 kind=diag-reply outcome=controlled count=1
tiler-log seq=257 t=1549ms pid=84675 gen=1 ref=9 kind=diag-close outcome=reply-applied count=1504521
tiler-diag stage=batch-queued stamp_us=1505039 dispatch=9 frames=0 ops=0 overlay_skipped=0
tiler-diag stage=focus stamp_us=1505246 id=unavailable cause=positive-close target=unavailable observed=- known=0 report=9 outcome=envelope-absent provenance=retained
tiler-log seq=258 t=1550ms pid=84675 gen=1 ref=9 kind=core-reply outcome=reconcile-accepted count=0
tiler-log seq=259 t=1550ms pid=84675 gen=1 ref=9 kind=close-focus outcome=absent count=0
tiler-log seq=260 t=1550ms pid=0 gen=0 ref=9 kind=diag-focus-close outcome=envelope-absent count=0
tiler-log seq=261 t=1550ms pid=0 gen=0 ref=9 kind=timing-publish outcome=host-change count=1129
tiler-log seq=262 t=1550ms pid=0 gen=0 ref=9 kind=timing-dispatch outcome=applied count=6023
tiler-diag stage=batch-done stamp_us=1527632 pid=84675 worker_obs=9 first=0 cmds=0 readback=snapshot traces=none
tiler-log seq=263 t=1572ms pid=84675 gen=1 ref=0 kind=timing-observe outcome=snapshot count=22335
tiler-macos dev detached-projection stamp_us=1606423 output=macos-display-2 sid=419 reason=projection-rendered-detached
tiler-macos dev indicator rows=7 current=2 occupied=2 unknown=0 trailing=0 generation=4 groups=macos-display-2:detached:2:1,2,3,4:1,2,3,4;macos-display-1:desktop:2:1,2,3:1,2,3 complete=true
"#;

    // The product's own windowed hold for the pinned output in the same run:
    // a held scope maps `macos-display-2` to logical `ws-5`, and the same
    // observation applies native Desktop `space-414` (the fixture's proved
    // home) with no detached surface. The fixture independently proved before
    // the entry request that w0 is the singleton of 414.
    const ANY_DISPLAY_HOME_MAPPING: &str = r#"tiler-diag stage=hold stamp_us=895326 index=1 out=macos-display-2 ws=unavailable native=unavailable logical=ws-5 authority=held-incomplete-inventory obs=12 reply=5
tiler-macos dev detached-apply stamp_us=895607 obs=12 out=macos-display-2 current_known=true desktop=space-414 detached=-/- proof=-
"#;

    // Legacy main-display capture (signed-5 product): the retained-absence
    // chain plus a later live foreground chain, so the branch choice is
    // observable on the same span.
    const LEGACY_HOME_MAPPING: &str = r#"tiler-diag stage=hold stamp_us=1028628 index=0 out=macos-display-1 ws=unavailable native=unavailable logical=ws-2 authority=held-incomplete-inventory obs=11 reply=5
tiler-macos dev detached-apply stamp_us=1029203 obs=11 out=macos-display-1 current_known=true desktop=space-403 detached=-/- proof=-
"#;
    const LEGACY_ABSENCE: &str = "tiler-diag stage=close-absence stamp_us=1247421 pid=79768 gen=1 obs=6 wid=12703 cg=owned home=unavailable fate=retained-cg-alive covering=0 detached=405 retained=proved\n";
    const LEGACY_CLOSE_REPORT: &str = "tiler-diag stage=close-report stamp_us=1247676 dispatch=6 obs=13 req=5 trace=6 pid=79768 gen=1\n";
    const LEGACY_REPORT: &str = "tiler-diag stage=report stamp_us=1247743 dispatch=6 obs=13 req=5 known=0 foreground=- inventory_complete=1 gap=0\n";
    const LEGACY_INDICATOR: &str = "tiler-macos dev indicator rows=4 current=1 occupied=1 unknown=0 trailing=0 generation=4 groups=macos-display-2:desktop:1:1:1;macos-display-1:detached:2:1,2,3:1,2,3 complete=true\n";
    const LEGACY_LIVE_CLOSE_REPORT: &str = "tiler-diag stage=close-report stamp_us=2284078 dispatch=7 obs=14 req=6 trace=7 pid=79768 gen=1\n";
    const LEGACY_LIVE_REPORT: &str = "tiler-diag stage=report stamp_us=2284218 dispatch=7 obs=14 req=6 known=1 foreground=79768_12703 inventory_complete=1 gap=0\n";
    const LEGACY_LIVE_HOLD: &str = "tiler-diag stage=hold-cover stamp_us=2286674 obs=14 reply=7 req=6 gap=0 fg=79768_12703 members_readable=1 members_unreadable=0 unreadable=none skipped=none roster=complete\n";
    const LEGACY_LIVE_APPLY: &str = "tiler-macos dev detached-apply stamp_us=2287440 obs=14 out=macos-display-1 current_known=true desktop=- detached=macos-display-1/fullscreen-405 proof_sid=405 proof_home=ws-2\n";

    #[test]
    fn any_display_capture_selects_the_live_member_branch() {
        // No retained-absence chain exists for w0 on the detached surface;
        // the only absences name the unrelated w3.
        assert!(!context_proved(ANY_DISPLAY_LIVE, 84675, 12939, 419));
        assert!(!context_proved(ANY_DISPLAY_LIVE, 84675, 12963, 419));
        assert_eq!(
            retained_home_logical(ANY_DISPLAY_HOME_MAPPING, "macos-display-2", 414),
            Ok(Some("ws-5"))
        );
        assert_eq!(
            entry_context_proved(
                ANY_DISPLAY_LIVE,
                ANY_DISPLAY_HOME_MAPPING,
                84675,
                12939,
                419,
                "macos-display-2",
                414,
                2,
                true
            ),
            Ok(Some(EntryContextProof {
                branch: EntryContextBranch::LiveMember,
                home: Some("ws-5".to_owned()),
            }))
        );
        let live = |span: &str, home: &str, ordinal: u32, present: bool| {
            live_member_proved(span, 84675, 12939, 419, "macos-display-2", home, ordinal, present)
        };
        assert_eq!(live(ANY_DISPLAY_LIVE, "ws-5", 2, true), Ok(true));
        // The fixture's own same-poll readback must see the member.
        assert_eq!(live(ANY_DISPLAY_LIVE, "ws-5", 2, false), Ok(false));
        // `proof_home` must be the fixture's independently established home.
        assert_eq!(live(ANY_DISPLAY_LIVE, "ws-4", 2, true), Ok(false));
        // The indicator must render the detached Home on the home ordinal.
        assert_eq!(live(ANY_DISPLAY_LIVE, "ws-5", 3, true), Ok(false));
        let desktop_indicator =
            ANY_DISPLAY_LIVE.replace("macos-display-2:detached:2", "macos-display-2:desktop:2");
        assert_eq!(live(&desktop_indicator, "ws-5", 2, true), Ok(false));
        let no_indicator = ANY_DISPLAY_LIVE.replace(
            "tiler-macos dev indicator rows=7 current=2 occupied=2 unknown=0 trailing=0 generation=4 groups=macos-display-2:detached:2:1,2,3,4:1,2,3,4;macos-display-1:desktop:2:1,2,3:1,2,3 complete=true\n",
            "",
        );
        assert_eq!(live(&no_indicator, "ws-5", 2, true), Ok(false));
        // Exact foreground only.
        let wrong_foreground =
            ANY_DISPLAY_LIVE.replace("foreground=84675_12939", "foreground=84675_12963");
        assert_eq!(live(&wrong_foreground, "ws-5", 2, true), Ok(false));
        // The joined apply must name the exact surface and home.
        let missing_home = ANY_DISPLAY_LIVE
            .replace("proof_sid=419 proof_home=ws-5", "proof_sid=419");
        assert_eq!(live(&missing_home, "ws-5", 2, true), Ok(false));
        let wrong_sid = ANY_DISPLAY_LIVE.replace("proof_sid=419", "proof_sid=420");
        assert_eq!(live(&wrong_sid, "ws-5", 2, true), Ok(false));
        // A w0 absence inside the live observation snapshot is contradictory
        // even when it claims an ordinary Desktop, so the branches never mix.
        let injected = ANY_DISPLAY_LIVE.replace(
            "tiler-diag stage=close-report stamp_us=1499675 dispatch=9 obs=18 req=9 trace=9 pid=84675 gen=1",
            "tiler-diag stage=close-absence stamp_us=1499000 pid=84675 gen=1 obs=9 wid=12939 cg=owned home=macos-display-2:space-414 fate=retained-cg-alive covering=1 detached=0 retained=not-attempted\ntiler-diag stage=close-report stamp_us=1499675 dispatch=9 obs=18 req=9 trace=9 pid=84675 gen=1",
        );
        assert_eq!(live(&injected, "ws-5", 2, true), Ok(false));
        // Any w0 absence against the detached surface refutes it, whatever
        // its retained verdict.
        let surface_absence = ANY_DISPLAY_LIVE.replace(
            "tiler-macos dev detached-projection",
            "tiler-diag stage=close-absence stamp_us=1600000 pid=84675 gen=1 obs=9 wid=12939 cg=owned home=unavailable fate=retained-cg-alive covering=0 detached=419 retained=not-attempted\ntiler-macos dev detached-projection",
        );
        assert_eq!(live(&surface_absence, "ws-5", 2, true), Ok(false));
        // The unrelated w3 absence cannot stand in for w0: relabelling it as
        // w0 makes this same snapshot contradictory.
        let relabelled = ANY_DISPLAY_LIVE.replace("wid=12963", "wid=12939");
        assert_eq!(live(&relabelled, "ws-5", 2, true), Ok(false));
        // The home mapping is exact and unambiguous.
        assert_eq!(
            retained_home_logical(ANY_DISPLAY_HOME_MAPPING, "macos-display-1", 414),
            Ok(None)
        );
        assert_eq!(
            retained_home_logical(ANY_DISPLAY_HOME_MAPPING, "macos-display-2", 417),
            Ok(None)
        );
        let unavailable = ANY_DISPLAY_HOME_MAPPING.replace("logical=ws-5", "logical=unavailable");
        assert_eq!(
            retained_home_logical(&unavailable, "macos-display-2", 414),
            Ok(None)
        );
        let detached_only = ANY_DISPLAY_HOME_MAPPING.replace(
            "out=macos-display-2 current_known=true desktop=space-414 detached=-/- proof=-",
            "out=macos-display-2 current_known=true desktop=- detached=macos-display-2/fullscreen-419 proof_sid=419 proof_home=ws-5",
        );
        assert_eq!(
            retained_home_logical(&detached_only, "macos-display-2", 414),
            Ok(None)
        );
        let conflicting = format!(
            "{ANY_DISPLAY_HOME_MAPPING}{}",
            ANY_DISPLAY_HOME_MAPPING.replace("logical=ws-5", "logical=ws-2")
        );
        assert!(retained_home_logical(&conflicting, "macos-display-2", 414).is_err());
        let entry = |span: &str, home_span: &str| {
            entry_context_proved(
                span,
                home_span,
                84675,
                12939,
                419,
                "macos-display-2",
                414,
                2,
                true,
            )
        };
        assert_eq!(entry(ANY_DISPLAY_LIVE, ""), Ok(None));
        assert!(entry(ANY_DISPLAY_LIVE, &conflicting).is_err());
        let malformed = format!("{ANY_DISPLAY_LIVE}{INDICATOR_PREFIX}bad complete=true\n");
        assert!(entry(&malformed, ANY_DISPLAY_HOME_MAPPING).is_err());

        for (field, invalid) in [
            ("trace=9 pid=84675 gen=1", "trace=9 pid=84675"),
            ("req=9 gap=0 fg=", "req=9 gap=1 fg="),
            ("members_readable=3", "members_readable=0"),
        ] {
            assert_eq!(
                live(&ANY_DISPLAY_LIVE.replace(field, invalid), "ws-5", 2, true),
                Ok(false)
            );
        }
        let prune =
            "tiler-diag stage=close-pruned pid=84675 gen=1 obs=9 id=84675_12939 covering=0\n";
        assert_eq!(
            live(&format!("{ANY_DISPLAY_LIVE}{prune}"), "ws-5", 2, true),
            Ok(false)
        );
    }

    #[test]
    fn legacy_main_capture_keeps_the_retained_absence_branch() {
        let with_live = [
            LEGACY_ABSENCE,
            LEGACY_CLOSE_REPORT,
            LEGACY_REPORT,
            LEGACY_INDICATOR,
            LEGACY_LIVE_CLOSE_REPORT,
            LEGACY_LIVE_REPORT,
            LEGACY_LIVE_HOLD,
            LEGACY_LIVE_APPLY,
        ]
        .concat();
        assert_eq!(
            entry_context_proved(
                &with_live,
                LEGACY_HOME_MAPPING,
                79768,
                12703,
                405,
                "macos-display-1",
                403,
                2,
                true
            ),
            Ok(Some(EntryContextProof {
                branch: EntryContextBranch::RetainedAbsence,
                home: None,
            }))
        );
        // The later live chain cannot override the published absence.
        assert_eq!(
            live_member_proved(
                &with_live,
                79768,
                12703,
                405,
                "macos-display-1",
                "ws-2",
                2,
                true
            ),
            Ok(false)
        );
        // Without that absence the live report still has only a stale render.
        let without_absence = [
            LEGACY_CLOSE_REPORT,
            LEGACY_REPORT,
            LEGACY_INDICATOR,
            LEGACY_LIVE_CLOSE_REPORT,
            LEGACY_LIVE_REPORT,
            LEGACY_LIVE_HOLD,
            LEGACY_LIVE_APPLY,
        ]
        .concat();
        assert_eq!(
            retained_home_logical(LEGACY_HOME_MAPPING, "macos-display-1", 403),
            Ok(Some("ws-2"))
        );
        assert_eq!(
            live_member_proved(
                &without_absence,
                79768,
                12703,
                405,
                "macos-display-1",
                "ws-2",
                2,
                true
            ),
            Ok(false)
        );
        // A complete post-report render allows the live branch instead.
        let without_absence = format!("{without_absence}{LEGACY_INDICATOR}");
        assert_eq!(
            entry_context_proved(
                &without_absence,
                LEGACY_HOME_MAPPING,
                79768,
                12703,
                405,
                "macos-display-1",
                403,
                2,
                true
            ),
            Ok(Some(EntryContextProof {
                branch: EntryContextBranch::LiveMember,
                home: Some("ws-2".to_owned()),
            }))
        );
    }

    #[test]
    fn away_return_fast_refusal_seam_accepts_only_complete_refusals() {
        assert!(complete_refusal(&format!("{ACTION_PREFIX}op-2 refused reason=x complete=false\n")).is_some());
        assert!(complete_refusal(&format!("{ACTION_PREFIX}op-2 refused reason=x complete=false")).is_none());
        assert!(complete_refusal(&format!("{ACTION_PREFIX}workspace-select-3 submitted route=dock-swipe complete=false\n")).is_none());
        assert!(complete_refusal(&format!("{ACTION_PREFIX}op-2 changed=true caffeinate_reaped=false complete=true\n")).is_none());
        // A complete refusal appended after the first success line still
        // refuses the settled Away/Return segment; the same segment without
        // it classifies.
        let away = expect(LegKind::Away);
        let back = expect(LegKind::Return);
        let refusal = format!("{ACTION_PREFIX}op-9 refused reason=x complete=false\n");
        let away_ok = format!("{}\n{}", dispatch(&away, "select-4"), applied("select-4"));
        let return_ok = format!("{}\n{}", dispatch(&back, "select-3"), applied("select-3"));
        assert_eq!(away.classify(LegKind::Away, &away_ok), Ok(1));
        assert_eq!(back.classify(LegKind::Return, &return_ok), Ok(1));
        assert!(away.classify(LegKind::Away, &format!("{away_ok}\n{refusal}")).is_err());
        assert!(back.classify(LegKind::Return, &format!("{return_ok}\n{refusal}")).is_err());
    }

    #[test]
    fn accepted_audit_requires_clean_terminal_evidence() {
        assert!(terminal_clean(&json!({"shutdown_clean": true, "workers_failed": 0})).is_ok());
        assert!(terminal_clean(&json!({"shutdown_clean": false, "workers_failed": 0})).is_err());
        assert!(terminal_clean(&json!({"shutdown_clean": true, "workers_failed": 1})).is_err());
        assert!(terminal_clean(&json!({"shutdown_clean": true})).is_err());
        assert!(terminal_clean(&json!({})).is_err());
    }

    #[test]
    fn run4_capture_replays_all_three_legs_from_verbatim_records() {
        let lines: Vec<&str> = RUN4_LEG_RECORDS.lines().collect();
        assert_eq!(lines.len(), 11);
        assert_eq!(run4_expect(LegKind::Redundant).classify(LegKind::Redundant, &lines[0..3].join("\n")), Ok(0));
        assert_eq!(run4_expect(LegKind::Away).classify(LegKind::Away, &lines[3..7].join("\n")), Ok(1));
        assert_eq!(run4_expect(LegKind::Return).classify(LegKind::Return, &lines[7..11].join("\n")), Ok(1));
        // The historical prose refusal is no longer the accepted token.
        let prose = lines[0..3].join("\n").replace(
            "redundant-select surface=351 member=37809_11328",
            "redundant detached fullscreen selection: physical current fullscreen surface 351 is the frozen destination and member 37809_11328 is still on it; no dispatch",
        );
        assert!(run4_expect(LegKind::Redundant).classify(LegKind::Redundant, &prose).is_err());
    }

    #[test]
    fn captured_startup_writes_are_fenced_or_excluded_by_the_boundary() {
        // Run 4 `:77-78` is the fenced pair, remapped to the centralized
        // grammar: a proved no-call.
        let run4 = fenced(37809, 11328, "frame");
        let audit = scan_writes(&run4, 37809, 11328).unwrap();
        assert_eq!((audit.records, audit.fenced), (1, 1));
        // Runs 1 and 2 `:72-73` executed a real size leg on windowed w0. The
        // equivalent record refuses inside the span, and the B1 boundary
        // (which starts after the settled startup record) excludes it.
        for (pid, wid) in [(29325, 10945), (32796, 11071)] {
            let startup = called(pid, wid, "frame-size");
            assert!(scan_writes(&startup, pid, wid).is_err(), "a startup size call inside the span must refuse");
            let boundary = complete_len(&startup);
            let raw = format!("{startup}{}", fenced(pid, wid, "frame"));
            assert_eq!(scan_writes(&raw[boundary as usize..], pid, wid).unwrap().fenced, 1);
        }
    }

    #[test]
    fn phases_stay_monotonic() {
        let mut phases = Phases::start();
        phases.mark("a").unwrap();
        phases.mark("b").unwrap();
        assert!(phases.value()[1]["at_ms"].as_u64().unwrap() >= phases.value()[0]["at_ms"].as_u64().unwrap());
    }

    #[test]
    fn fallback_exit_is_never_acceptance_success() {
        // B2: restoration-only fallback fails the run even though every
        // measured leg passed; only a proved retirement is acceptance.
        assert_eq!(acceptance_exit("retired", false), Ok(()));
        assert!(acceptance_exit("fallback", true).is_err());
        assert!(acceptance_exit("fallback", false).is_err());
        assert!(acceptance_exit("none", false).is_err());
    }

    #[test]
    fn recovery_gate_quiesces_once_and_refuses_unproved_absence() {
        // B4: the whole native owner job is bounded at 30 s, and a refused
        // product-absence proof is cached so no later recovery MC can run.
        const { assert!(TERMINAL_WAIT_MS >= 30_000, "terminal bound must cover the owner job") };
        let mut gate = RecoveryGate::new();
        let mut attempts = 0;
        assert!(!gate.attempt(|| {
            attempts += 1;
            Err("owned product still present".to_owned())
        }));
        assert!(!gate.attempt(|| {
            attempts += 1;
            Ok(())
        }), "a cached refusal never retries into a proof");
        assert_eq!(attempts, 1);
        assert_eq!(gate.evidence()["proved"], json!(false));
        let mut proved = RecoveryGate::new();
        assert!(proved.attempt(|| Ok(())));
        assert_eq!(proved.evidence()["proved"], json!(true));
    }

    fn indicator_row(position: usize, ordinal: usize, output: &str, current: bool, detached: bool, selectable: bool) -> crate::workspace_indicator::IndicatorRow {
        crate::workspace_indicator::IndicatorRow {
            position,
            ordinal,
            sid: position as u64,
            current,
            detached_current: detached,
            occupancy: crate::workspace_indicator::SpaceOccupancy::Empty,
            selectable,
            representative: None,
            core: Some(crate::workspace_indicator::CoreRowTarget {
                output: output.to_owned(),
                workspace: format!("workspace-{output}-{ordinal}"),
                native_binding: Some(format!("space-{}", 100 + position)),
                spare: false,
            }),
            fullscreen: None,
        }
    }

    fn two_output_groups(pinned: &str) -> String {
        format!("{pinned};macos-display-2:desktop:1:1:1")
    }

    fn indicator_line(groups: &str) -> String {
        format!("{INDICATOR_PREFIX}rows=5 current=2 occupied=0 unknown=0 trailing=0 generation=7 groups={groups} complete=true\n")
    }

    fn parsed(line: &str) -> IndicatorRecord {
        latest_indicator_record(line).unwrap().expect("one complete record")
    }

    /// Offline replay through the product's own assembly + formatter: the
    /// emitted group grammar must be exactly what the fixture oracle parses.
    #[test]
    fn indicator_groups_trace_replays_through_the_product_renderer() {
        let home = vec![
            indicator_row(1, 1, "macos-display-1", false, false, true),
            indicator_row(2, 2, "macos-display-1", true, false, true),
            indicator_row(3, 3, "macos-display-1", false, false, true),
            indicator_row(4, 4, "macos-display-1", false, false, true),
            indicator_row(5, 1, "macos-display-2", true, false, true),
        ];
        let rendered = crate::tile::assemble_segment_rows(&home, None, &[], &[], 7, 3);
        assert_eq!(
            crate::tile::render_groups(&home, &rendered).to_string(),
            "macos-display-1:desktop:2:1,2,3,4:1,2,3,4;macos-display-2:desktop:1:1:1"
        );
        let detached = vec![
            indicator_row(1, 1, "macos-display-1", false, false, true),
            indicator_row(2, 2, "macos-display-1", true, true, true),
            indicator_row(3, 3, "macos-display-1", false, false, true),
            indicator_row(4, 4, "macos-display-1", false, false, true),
            indicator_row(5, 1, "macos-display-2", true, false, true),
        ];
        let rendered = crate::tile::assemble_segment_rows(&detached, None, &[], &[], 8, 3);
        assert_eq!(
            crate::tile::render_groups(&detached, &rendered).to_string(),
            "macos-display-1:detached:2:1,2,3,4:1,2,3,4;macos-display-2:desktop:1:1:1"
        );
        // A past-nine pinned row stays visible but leaves the selectable list.
        let disabled = vec![
            indicator_row(1, 1, "macos-display-1", true, false, true),
            indicator_row(2, 10, "macos-display-1", false, false, false),
        ];
        let rendered = crate::tile::assemble_segment_rows(&disabled, None, &[], &[], 9, 3);
        assert_eq!(crate::tile::render_groups(&disabled, &rendered).to_string(), "macos-display-1:desktop:1:1,10:1");
        // The emitted record parses back through the oracle grammar.
        let line = indicator_line(&crate::tile::render_groups(&home, &rendered_of(&home)).to_string());
        assert!(matches!(parsed(&line), IndicatorRecord::Render { .. }));
    }

    fn rendered_of(rows: &[crate::workspace_indicator::IndicatorRow]) -> Vec<crate::ffi::SegmentRow> {
        crate::tile::assemble_segment_rows(rows, None, &[], &[], 7, 3)
    }

    #[test]
    fn indicator_oracle_replays_baseline_entry_away_and_return() {
        let baseline = IndicatorBaseline::read(
            &parsed(&indicator_line(&two_output_groups("macos-display-1:desktop:2:1,2,3,4:1,2,3,4"))),
            "macos-display-1",
            2,
            2,
            4,
        )
        .unwrap();
        assert_eq!(baseline.groups.len(), 2);
        for (groups, kind, current) in [
            ("macos-display-1:detached:2:1,2,3,4:1,2,3,4", "detached", 2),
            ("macos-display-1:desktop:4:1,2,3,4:1,2,3,4", "desktop", 4),
            ("macos-display-1:detached:2:1,2,3,4:1,2,3,4", "detached", 2),
        ] {
            let phase = baseline
                .phase(&parsed(&indicator_line(&two_output_groups(groups))), "macos-display-1", kind, current)
                .unwrap();
            assert_eq!(phase.len(), 2);
            let pinned = phase.iter().find(|group| group.output == "macos-display-1").unwrap();
            assert_eq!(pinned.kind, kind);
            assert_eq!(pinned.current, current);
            assert_eq!(pinned.visible, [1, 2, 3, 4]);
        }
        // Legitimate spare/ring evolution may add a pinned row; both owned
        // Desktops stay visible and selectable and the other display is
        // untouched.
        let grown = baseline
            .phase(
                &parsed(&indicator_line(&two_output_groups("macos-display-1:desktop:4:1,2,3,4,5:1,2,3,4,5"))),
                "macos-display-1",
                "desktop",
                4,
            )
            .unwrap();
        assert_eq!(grown[0].visible, vec![1, 2, 3, 4, 5]);
        assert_eq!(groups_json(&grown).get("count"), Some(&json!(2)));
        // Empty/unknown groups never prove a target.
        let empty = parsed(&indicator_line("macos-display-1:unknown:0:-:-;macos-display-2:desktop:1:1:1"));
        assert!(baseline.phase(&empty, "macos-display-1", "detached", 2).is_err());
    }

    #[test]
    fn indicator_oracle_refuses_missing_marker_destination_and_stale_records() {
        let baseline = IndicatorBaseline::read(
            &parsed(&indicator_line(&two_output_groups("macos-display-1:desktop:2:1,2,3,4:1,2,3,4"))),
            "macos-display-1",
            2,
            2,
            4,
        )
        .unwrap();
        let output = "macos-display-1";
        // Missing secondary output, or a baseline whose group count does not
        // match the native displays.
        assert!(baseline
            .phase(&parsed(&indicator_line("macos-display-1:detached:2:1,2,3,4:1,2,3,4")), output, "detached", 2)
            .is_err());
        assert!(IndicatorBaseline::read(
            &parsed(&indicator_line("macos-display-1:desktop:2:1,2,3,4:1,2,3,4")),
            output,
            2,
            2,
            4
        )
        .is_err());
        // Wrong detached marker (a Desktop-backed current cannot satisfy the
        // entry phase).
        assert!(baseline
            .phase(&parsed(&indicator_line(&two_output_groups("macos-display-1:desktop:2:1,2,3,4:1,2,3,4"))), output, "detached", 2)
            .is_err());
        // Lost destination row: nominal current but the owned Desktop is no
        // longer selectable.
        assert!(baseline
            .phase(&parsed(&indicator_line(&two_output_groups("macos-display-1:desktop:4:1,2,3,4:1,2,3"))), output, "desktop", 4)
            .is_err());
        // The other display's own current and rows are pinned to baseline.
        assert!(baseline
            .phase(&parsed(&indicator_line("macos-display-1:detached:2:1,2,3,4:1,2,3,4;macos-display-2:desktop:2:1,2:1")), output, "detached", 2)
            .is_err());
        assert!(baseline
            .phase(&parsed(&indicator_line("macos-display-1:detached:2:1,2,3,4:1,2,3,4;macos-display-2:desktop:1:1,2:1")), output, "detached", 2)
            .is_err());
        // A later hidden completed render masks an older matching one: the
        // newest record is the only candidate.
        let masked = format!(
            "{}{INDICATOR_PREFIX}hidden reason=core-reply-pending complete=true\n",
            indicator_line(&two_output_groups("macos-display-1:detached:2:1,2,3,4:1,2,3,4"))
        );
        assert!(baseline.phase(&parsed(&masked), output, "detached", 2).is_err());
        // A newer completed nonmatching render masks an older matching one
        // just the same.
        let remasked = format!(
            "{}{}",
            indicator_line(&two_output_groups("macos-display-1:detached:2:1,2,3,4:1,2,3,4")),
            indicator_line(&two_output_groups("macos-display-1:desktop:2:1,2,3,4:1,2,3,4"))
        );
        assert!(baseline.phase(&parsed(&remasked), output, "detached", 2).is_err());
        // An incomplete record is not a record; a complete one this grammar
        // cannot read refuses outright, and a truncated tail never counts.
        assert!(indicator_record(&format!("{INDICATOR_PREFIX}rows=2 current=2 complete=true")).is_err());
        assert!(indicator_record(&indicator_line("macos-display-1:detached:2:1,2,3,4:1,2,3,4").replace("complete=true", "complete=false"))
            .unwrap()
            .is_none());
        let truncated = format!(
            "{}tiler-macos dev indicator rows=2 current=2 generation=8 groups=macos-display-1:detached",
            indicator_line(&two_output_groups("macos-display-1:detached:2:1,2,3,4:1,2,3,4"))
        );
        assert!(baseline.phase(&parsed(&truncated), output, "detached", 2).is_ok());
        // Grammar fences: unknown kind/current mismatch, duplicate outputs,
        // and non-superset selectability refuse at parse.
        assert!(parse_group("macos-display-1:off:1:1:1").is_err());
        assert!(parse_group("macos-display-1:unknown:1:1:1").is_err());
        assert!(parse_group("macos-display-1:desktop:2:1,3:1").is_err());
        assert!(parse_group("macos-display-1:desktop:4:1,2,3:1,2,3").is_err());
        assert!(parse_group("macos-display-1:desktop:1:1:1,2").is_err());
        assert!(parse_ordinals("-").unwrap().is_empty());
        assert!(indicator_record(&format!("{INDICATOR_PREFIX}rows=1 current=1 generation=8 groups=a:desktop:1:1:1;a:desktop:1:1:1 complete=true")).is_err());
    }

    #[test]
    fn entry_foreground_report_requires_exact_member_complete_inventory_and_apply() {
        let report = "tiler-diag stage=report stamp_us=1 dispatch=4 obs=9 req=4 known=1 foreground=37809_11328 inventory_complete=1 gap=0\n";
        let apply = "tiler-macos dev detached-apply stamp_us=2 obs=9 out=macos-display-1 current_known=true desktop=- detached=macos-display-1/fullscreen-351 proof_sid=351 proof_home=ws-1\n";
        let span = format!("{report}{apply}");
        let proved = |span: &str| {
            entry_foreground_proved(span, 37809, 11328, "macos-display-1", 351, "ws-1")
        };
        assert!(proved(&span));
        assert!(!entry_foreground_proved(
            &span,
            37809,
            11329,
            "macos-display-1",
            351,
            "ws-1"
        ));
        for (field, invalid) in [
            ("known=1", "known=0"),
            ("foreground=37809_11328", "foreground=-"),
            ("inventory_complete=1", "inventory_complete=0"),
            ("gap=0", "gap=1"),
            ("stage=report", "stage=close-report"),
        ] {
            assert!(!proved(&span.replace(field, invalid)));
        }
        for (field, invalid) in [
            ("obs=9", "obs=10"),
            ("fullscreen-351", "fullscreen-352"),
            ("out=macos-display-1", "out=macos-display-2"),
            ("desktop=-", "desktop=space-21"),
            ("proof_sid=351", "proof_sid=352"),
            ("proof_home=ws-1", "proof_home=ws-2"),
            ("proof_sid=351 proof_home=ws-1", "proof=-"),
        ] {
            assert!(!proved(&format!(
                "{report}{}",
                apply.replace(field, invalid)
            )));
        }
        assert!(!proved(&format!(
            "{span}{}",
            report.replace("known=1", "known=0")
        )));
        assert!(!proved(report));
        assert!(!proved(span.trim_end()));
        assert!(!proved(""));
    }

    #[test]
    fn redundant_indicator_recheck_accepts_dedup_and_never_an_older_match() {
        let baseline = IndicatorBaseline::read(
            &parsed(&indicator_line(&two_output_groups("macos-display-1:desktop:2:1,2,3,4:1,2,3,4"))),
            "macos-display-1",
            2,
            2,
            4,
        )
        .unwrap();
        let entry = indicator_line(&two_output_groups("macos-display-1:detached:2:1,2,3,4:1,2,3,4"));
        // The redundant select can leave an unchanged frame deduplicated:
        // the newest completed record is still the Entry render.
        assert!(baseline.phase(&parsed(&entry), "macos-display-1", "detached", 2).is_ok());
        // A newer hidden/one-group/mismatched record supersedes that older
        // matching render and fails; it is never skipped backwards.
        let hidden = format!("{entry}{INDICATOR_PREFIX}hidden reason=core-reply-pending complete=true\n");
        assert!(baseline.phase(&parsed(&hidden), "macos-display-1", "detached", 2).is_err());
        let one_group = format!("{entry}{}", indicator_line("macos-display-1:detached:2:1,2,3,4:1,2,3,4"));
        assert!(baseline.phase(&parsed(&one_group), "macos-display-1", "detached", 2).is_err());
        let mismatched = format!(
            "{entry}{}",
            indicator_line(&two_output_groups("macos-display-1:desktop:2:1,2,3,4:1,2,3,4"))
        );
        assert!(baseline.phase(&parsed(&mismatched), "macos-display-1", "detached", 2).is_err());
        let other_changed = format!(
            "{entry}{}",
            indicator_line("macos-display-1:detached:2:1,2,3,4:1,2,3,4;macos-display-2:desktop:2:1,2:1")
        );
        assert!(baseline.phase(&parsed(&other_changed), "macos-display-1", "detached", 2).is_err());
        // An incomplete tail is not a newer record; the Entry render stays
        // the newest completed evidence.
        let partial = format!("{entry}{INDICATOR_PREFIX}hidden reason=core-reply-pending complete=fal");
        assert!(baseline.phase(&parsed(&partial), "macos-display-1", "detached", 2).is_ok());
    }

    fn ns_display(cg_id: u32, uuid: &str, x: f64, y: f64, w: f64, h: f64, scale: f64) -> crate::ffi::NsDisplay {
        use crate::ffi::DisplayRect;
        crate::ffi::NsDisplay {
            cg_id,
            uuid: Some(uuid.to_owned()),
            frame: DisplayRect { x, y, w, h },
            visible: DisplayRect { x, y, w, h },
            scale,
        }
    }

    fn sls_row(uuid: &str, spaces: &[u64], current: u64) -> crate::ffi::SlsDisplayRow {
        crate::ffi::SlsDisplayRow {
            identifier: Some(uuid.to_owned()),
            spaces: spaces.to_vec(),
            current: Some(current),
        }
    }

    fn two_display_rows() -> Vec<crate::ffi::SlsDisplayRow> {
        // Deliberately reversed relative to NSScreen order: only the UUID
        // join may pair a display with its Space row.
        vec![sls_row("uuid-pin", &[10, 11, 500], 500), sls_row("uuid-main", &[1, 2], 1)]
    }

    fn two_screens() -> Vec<crate::ffi::NsDisplay> {
        vec![
            ns_display(1, "uuid-main", 0.0, 0.0, 1440.0, 900.0, 2.0),
            ns_display(2, "uuid-pin", 1440.0, 0.0, 1920.0, 1080.0, 1.0),
        ]
    }

    #[test]
    fn join_requires_separate_spaces_unique_uuids_and_exact_rows() {
        let joined = join_two_displays(&two_display_rows(), &two_screens(), Some(true), 1).unwrap();
        assert_eq!(joined.pinned.cg_id, 2);
        assert_eq!(joined.pinned.row, 0);
        assert_eq!(joined.pinned.uuid, "uuid-pin");
        assert_eq!(joined.other.cg_id, 1);
        assert_eq!(joined.other.row, 1);
        assert_eq!(joined.other.uuid, "uuid-main");
        assert_eq!(joined.pinned.scale, 1.0);
        assert_eq!(joined.pinned.bounds, crate::topology::PointsRect { x: 1440.0, y: -180.0, w: 1920.0, h: 1080.0 });
        // Unified Spaces, three displays, duplicate identity, unreadable
        // UUID, missing row and an unknown main id all refuse.
        assert!(join_two_displays(&two_display_rows(), &two_screens(), Some(false), 1).is_err());
        assert!(join_two_displays(&two_display_rows(), &two_screens(), None, 1).is_err());
        let mut three = two_screens();
        three.push(ns_display(3, "uuid-third", 0.0, -1080.0, 1280.0, 720.0, 1.0));
        assert!(join_two_displays(&two_display_rows(), &three, Some(true), 1).is_err());
        let mut duplicate = two_screens();
        duplicate[1].uuid = Some("uuid-main".to_owned());
        assert!(join_two_displays(&two_display_rows(), &duplicate, Some(true), 1).is_err());
        let mut no_uuid = two_screens();
        no_uuid[1].uuid = None;
        assert!(join_two_displays(&two_display_rows(), &no_uuid, Some(true), 1).is_err());
        assert!(join_two_displays(&two_display_rows()[..1], &two_screens(), Some(true), 1).is_err());
        assert!(join_two_displays(&two_display_rows(), &two_screens(), Some(true), 9).is_err());
        // Two rows with the same display identifier refuse ambiguity.
        let mut repeated = two_display_rows();
        repeated[1].identifier = Some("uuid-pin".to_owned());
        assert!(join_two_displays(&repeated, &two_screens(), Some(true), 1).is_err());
    }

    #[test]
    fn placement_fits_under_both_joined_scales() {
        // Left-of-main arrangement (CG x -1920..0) fits the 400x300 window
        // plus the E1 160-point slack under both the 2x and 1x readings.
        let bounds = crate::topology::PointsRect { x: -1920.0, y: -180.0, w: 1920.0, h: 1080.0 };
        assert_eq!(place_position(&bounds, (2.0, 1.0), (400.0, 300.0)), Some([-1160, 210]));
        // Mirrored scale order changes nothing.
        assert_eq!(place_position(&bounds, (1.0, 2.0), (400.0, 300.0)), Some([-1160, 210]));
        // A right-of-main display whose scaled widths differ too much has
        // no origin that keeps the window plus slack inside both readings.
        let right = crate::topology::PointsRect { x: 1440.0, y: -180.0, w: 1920.0, h: 1080.0 };
        assert_eq!(place_position(&right, (2.0, 1.0), (400.0, 300.0)), None);
        let narrow = crate::topology::PointsRect { x: 0.0, y: 0.0, w: 500.0, h: 900.0 };
        assert_eq!(place_position(&narrow, (2.0, 1.0), (400.0, 300.0)), None);
        let degenerate = crate::topology::PointsRect { x: 0.0, y: 0.0, w: f64::NAN, h: 900.0 };
        assert_eq!(place_position(&degenerate, (1.0, 1.0), (400.0, 300.0)), None);
    }

    fn trailing_spec(target_row: usize, other_row: usize, source: u64, target: u64,
        other_current: u64, surface: u64, surface_row: usize) -> TrailingSpec {
        TrailingSpec {
            name: "trailing-test",
            target_row,
            target_identifier: format!("display-{target_row}"),
            source,
            target,
            other_row,
            other_identifier: format!("display-{other_row}"),
            other_current,
            surface,
            surface_row,
            output: "macos-display-1".into(),
            caller: "w2",
            wid: 7,
        }
    }

    #[test]
    fn trailing_oracle_accepts_only_the_exact_last_ordinary_arrival() {
        let pre = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 12, 500], 500)]);
        let main = trailing_spec(0, 1, 400, 401, 500, 500, 1);
        assert_eq!(trailing_precondition(&pre, &main), Ok(()));
        let pending = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 12, 500], 500)]);
        assert_eq!(trailing_arrival(&pre, &pending, &main), Ok(TrailingArrival::Pending));
        let arrived = snapshot(&[(&[1, 400, 401], 401), (&[10, 11, 12, 500], 500)]);
        assert_eq!(trailing_arrival(&pre, &arrived, &main), Ok(TrailingArrival::Arrived));
        // A creation/removal changes an ordered row and fails hard.
        let created = snapshot(&[(&[1, 400, 401, 402], 400), (&[10, 11, 12, 500], 500)]);
        assert!(trailing_arrival(&pre, &created, &main).is_err());
        // Foreign current drift fails; the target display must end exactly
        // on the source or the target.
        let foreign = snapshot(&[(&[1, 400, 401], 401), (&[10, 11, 12, 500], 11)]);
        assert!(trailing_arrival(&pre, &foreign, &main).is_err());
        let third = snapshot(&[(&[1, 400, 401], 402), (&[10, 11, 12, 500], 500)]);
        assert!(trailing_arrival(&pre, &third, &main).is_err());
        let identity = TopologySnapshot {
            displays: vec![
                DisplaySpaces { identifier: Some("other".into()), spaces: vec![1, 400, 401], current: Some(401) },
                DisplaySpaces { identifier: Some("display-1".into()), spaces: vec![10, 11, 12, 500], current: Some(500) },
            ],
        };
        assert!(trailing_arrival(&pre, &identity, &main).is_err());
        // Precondition refusals: wrong current, target not last ordinary,
        // target also on the other display, duplicated surface.
        let wrong_current = snapshot(&[(&[1, 400, 401], 401), (&[10, 11, 12, 500], 500)]);
        assert!(trailing_precondition(&wrong_current, &main).is_err());
        let target_not_last = snapshot(&[(&[1, 400, 401, 402], 400), (&[10, 11, 12, 500], 500)]);
        assert!(trailing_precondition(&target_not_last, &main).is_err());
        let shared_target = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 401, 500], 500)]);
        assert!(trailing_precondition(&shared_target, &main).is_err());
        let doubled_surface = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 12, 500, 500], 500)]);
        assert!(trailing_precondition(&doubled_surface, &main).is_err());
        let missing_surface = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 12], 500)]);
        assert!(trailing_precondition(&missing_surface, &main).is_err());
        // Pinned leg: the target row is also the surface row, so the
        // surface is excluded from the ordinary order.
        let pin_pre = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 12, 13, 500], 11)]);
        let pin = trailing_spec(1, 0, 11, 13, 400, 500, 1);
        assert_eq!(trailing_precondition(&pin_pre, &pin), Ok(()));
        let pin_arrived = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 12, 13, 500], 13)]);
        assert_eq!(trailing_arrival(&pin_pre, &pin_arrived, &pin), Ok(TrailingArrival::Arrived));
        let pin_created = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 12, 13, 14, 500], 11)]);
        assert!(trailing_arrival(&pin_pre, &pin_created, &pin).is_err());
    }

    #[test]
    fn trailing_submit_contract_is_one_pinned_select_zero_and_no_creation() {
        let output = "macos-display-1";
        let valid = format!(
            "{ACTION_PREFIX}workspace-select-0 submitted route=dock-swipe-pinned output={output} complete=false\n\
             {ACTION_PREFIX}op-7 observed route=dock-swipe complete=true observed_ms=297\n{}",
            applied("op-7")
        );
        assert_eq!(classify_trailing(&valid, output), Ok(1));
        assert!(classify_trailing(&valid.replace(output, "macos-display-2"), output).is_err());
        assert!(classify_trailing(&valid.replace("route=dock-swipe-pinned", "route=dock-swipe"), output).is_err());
        assert!(classify_trailing(&valid.replace("changed=true", "changed=false"), output).is_err());
        assert!(classify_trailing(&valid.replace("observed_ms=297", "observed_ms=x"), output).is_err());
        assert!(classify_trailing(&valid.replace("complete=true", "complete=false"), output).is_err());
        let second_observed = format!("{ACTION_PREFIX}op-8 observed route=dock-swipe complete=true observed_ms=1\n");
        assert!(classify_trailing(&format!("{valid}\n{second_observed}"), output).is_err());
        let dispatch_line = format!("{DISPATCH_PREFIX}op=op-9 tail\n");
        assert!(classify_trailing(&format!("{valid}\n{dispatch_line}"), output).is_err());
        let probe = "tiler-macos select route=native phase=trailing-probe sid=401 verdict=empty checked=0 shell_skipped=0 self_pid=1\n";
        assert!(classify_trailing(&format!("{valid}\n{probe}"), output).is_err());
        let refusal = format!("{ACTION_PREFIX}op-7 refused reason=select-0-needs-two-displays complete=false\n");
        assert!(classify_trailing(&refusal, output).is_err());
        let wrong_route = format!("{ACTION_PREFIX}workspace-select-0 submitted route=dock-swipe-pinned output={output} complete=false\n");
        assert!(classify_trailing(&wrong_route.replace("route=dock-swipe-pinned", "route=dock-swipe"), output).is_err());
        let op_zero = format!("{ACTION_PREFIX}op-0 submitted route=dock-swipe-pinned output={output} complete=false\n");
        assert!(classify_trailing(&op_zero, output).is_err());
    }

    #[test]
    fn trailing_submit_contract_rejects_second_submit_and_mismatched_terminal() {
        let output = "macos-display-1";
        let submit = format!("{ACTION_PREFIX}workspace-select-0 submitted route=dock-swipe-pinned output={output} complete=false\n");
        let observed = format!("{ACTION_PREFIX}op-7 observed route=dock-swipe complete=true observed_ms=297\n");
        let terminal = format!("{}\n", applied("op-7"));
        assert!(classify_trailing(&format!("{submit}{submit}{observed}{terminal}"), output).is_err());
        let mismatched = format!("{}\n", applied("op-8"));
        assert!(classify_trailing(&format!("{submit}{observed}{mismatched}"), output).is_err());
        // A bare op terminal without the observed record is not acceptance.
        assert!(classify_trailing(&format!("{submit}{terminal}"), output).is_err());
    }

    fn pinned_with(
        current: Option<u64>,
        pin_target: Option<u64>,
        w0: (u32, u64),
        w1: (u32, u64),
        w3: Option<(u32, u64)>,
    ) -> Result<PinnedRecovery, String> {
        pinned_recovery(current, 500, 400, 401, pin_target, w0, w1, w3)
    }

    fn sibling(current: Option<u64>, target: u64) -> Result<OtherRecovery, String> {
        other_recovery(current, target, 400, 402)
    }

    #[test]
    fn trailing_main_failure_recovers_home_from_w3_and_the_other_current() {
        // trailing-main failed after the pinned display moved to home: w0 is
        // still the surface member, so only w3 proves home.
        assert_eq!(
            pinned_with(Some(400), Some(402), (7, 500), (8, 401), Some((9, 400))),
            Ok(PinnedRecovery::Window { wid: 9, space: 400 })
        );
        // A Retired handoff restores the staged source; both staged currents
        // are accepted.
        assert_eq!(sibling(Some(402), 400), Ok(OtherRecovery::Switch));
        assert_eq!(sibling(Some(400), 400), Ok(OtherRecovery::InPlace));
    }

    #[test]
    fn trailing_pinned_failure_recovers_the_empty_target_without_a_member() {
        // trailing-pinned arrived on pin_target and its restore had not run:
        // the empty target has no window predicate.
        assert_eq!(
            pinned_with(Some(402), Some(402), (7, 500), (8, 401), Some((9, 400))),
            Ok(PinnedRecovery::Empty)
        );
        assert_eq!(PinnedRecovery::Empty.member(), None);
        // Before the post, the pinned leg still fails from home using w3.
        assert_eq!(
            pinned_with(Some(400), Some(402), (7, 500), (8, 401), Some((9, 400))),
            Ok(PinnedRecovery::Window { wid: 9, space: 400 })
        );
        // Legacy arms keep w0 as the home member when no w3 exists.
        assert_eq!(
            pinned_with(Some(400), None, (7, 400), (8, 401), None),
            Ok(PinnedRecovery::Window { wid: 7, space: 400 })
        );
    }

    #[test]
    fn fallback_restores_the_original_sibling_current_not_the_staged_one() {
        // The original pre-leg current differs from both staged currents.
        let original = 11;
        // Fallback accepts already-baseline, staged source, and staged target;
        // all three detours converge on the original current.
        assert_eq!(
            sibling(Some(original), original),
            Ok(OtherRecovery::InPlace)
        );
        for detour in [400, 402] {
            assert_eq!(sibling(Some(detour), original), Ok(OtherRecovery::Switch));
        }
        // Retired keeps the staged source as its restore target instead.
        assert_eq!(sibling(Some(402), 400), Ok(OtherRecovery::Switch));
        assert!(sibling(Some(original), 400).is_err());
        assert!(sibling(Some(999), original).is_err());
        assert!(sibling(None, original).is_err());
    }

    #[test]
    fn fallback_proves_every_original_current() {
        let baseline = [(0, 10), (1, 11)];
        assert!(baseline_currents_hold(&baseline, &snapshot(&[(&[1], 10), (&[2], 11)])).is_ok());
        assert!(baseline_currents_hold(&baseline, &snapshot(&[(&[1], 10), (&[2, 3], 3)])).is_err());
        assert!(baseline_currents_hold(&baseline, &snapshot(&[(&[1], 10)])).is_err());
    }

    #[test]
    fn recovery_refuses_unknown_pinned_currents_and_members() {
        assert!(pinned_with(Some(999), Some(402), (7, 500), (8, 401), Some((9, 400))).is_err());
        assert!(pinned_with(None, Some(402), (7, 500), (8, 401), Some((9, 400))).is_err());
        assert!(pinned_with(Some(400), None, (7, 500), (8, 401), None).is_err());
        assert!(pinned_with(Some(400), Some(402), (7, 500), (8, 401), Some((9, 401))).is_err());
        assert!(pinned_with(Some(500), Some(402), (7, 400), (8, 401), Some((9, 400))).is_err());
        assert!(pinned_with(Some(401), Some(402), (7, 500), (8, 400), Some((9, 400))).is_err());
        assert!(pinned_with(Some(402), None, (7, 400), (8, 401), None).is_err());
    }
}
