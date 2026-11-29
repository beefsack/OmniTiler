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

fn pump_for(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        ffi::pump_runloop_once(POLL_MS);
    }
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

fn wait<T>(label: &str, ms: u64, mut read: impl FnMut() -> Result<Probe<T>, String>) -> Result<T, String> {
    let end = Instant::now() + Duration::from_millis(ms);
    let mut last = None;
    loop {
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
    let mut latest = None;
    for line in complete_lines(span) {
        if let Some(record) = indicator_record(line)? {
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

fn latest_record_since(path: &Path, start: u64) -> Result<Option<IndicatorRecord>, String> {
    let raw = read_stderr(path)?;
    if (raw.len() as u64) < start {
        return Err("product stderr shrank".to_owned());
    }
    let end = complete_len(&raw);
    if end < start {
        return Err("product stderr rewound to a partial line".to_owned());
    }
    let span = raw
        .get(start as usize..end as usize)
        .ok_or_else(|| "product stderr slice is not a char boundary".to_owned())?;
    latest_indicator_record(span)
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

/// A later observation of the same member proves it is still on the same
/// detached surface; a later prune of that exact window, or any retained
/// verdict other than `proved` on the same surface, invalidates the earlier
/// proof before the close path completes. Unrelated members' records never
/// invalidate this one.
fn invalidates_member_proof(
    line: &str,
    pid: &str,
    wid: &str,
    surface: &str,
    generation: &str,
) -> bool {
    let window = format!("{pid}_{wid}");
    let same_member_pruned = line.starts_with("tiler-diag stage=close-pruned ")
        && field_value(line, "pid") == Some(pid)
        && field_value(line, "gen") == Some(generation)
        && field_value(line, "id") == Some(window.as_str());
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
fn entry_foreground_proved(span: &str, pid: u32, wid: u32, output: &str, sid: u64) -> bool {
    let Some(report) = complete_lines(span)
        .filter(|line| line.starts_with("tiler-diag stage=report "))
        .last()
    else {
        return false;
    };
    let foreground = format!("{pid}_{wid}");
    if field_value(report, "known") != Some("1")
        || field_value(report, "foreground") != Some(foreground.as_str())
        || field_value(report, "inventory_complete") != Some("1")
        || field_value(report, "gap") != Some("0")
    {
        return false;
    }
    let Some(obs) = field_value(report, "obs") else {
        return false;
    };
    let surface = format!("{output}/fullscreen-{sid}");
    complete_lines(span).any(|line| {
        line.starts_with("tiler-macos dev detached-apply ")
            && field_value(line, "obs") == Some(obs)
            && field_value(line, "out") == Some(output)
            && field_value(line, "current_known") == Some("true")
            && field_value(line, "desktop") == Some("-")
            && field_value(line, "detached") == Some(surface.as_str())
    })
}

fn await_entry_foreground(
    path: &Path,
    start: u64,
    pid: u32,
    wid: u32,
    output: &str,
    sid: u64,
) -> Result<(), String> {
    wait("entry foreground report", ENTRY_WAIT_MS, || {
        let raw = read_stderr(path)?;
        if (raw.len() as u64) < start {
            return Err("product stderr shrank".to_owned());
        }
        let end = complete_len(&raw);
        if end < start {
            return Err("product stderr rewound to a partial line".to_owned());
        }
        let span = raw
            .get(start as usize..end as usize)
            .ok_or_else(|| "product stderr slice is not a char boundary".to_owned())?;
        Ok(if entry_foreground_proved(span, pid, wid, output, sid) {
            Probe::Ready(())
        } else {
            Probe::Pending
        })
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
        if lines[index + 1..close_index]
            .iter()
            .any(|between| invalidates_member_proof(between, &pid_text, &wid_text, &surface_text, generation))
        {
            continue;
        }
        let tail = &lines[close_index + 1..];
        if tail.iter().any(|later| complete_report(later, dispatch, obs, req)) { return true; }
        if correlated_controlled_reply(tail, &pid_text, generation, dispatch, obs, req) { return true; }
    }
    false
}

fn await_context(path: &Path, audit_start: u64, pid: u32, wid: u32, surface: u64) -> Result<(), String> {
    wait("retained detached context", CONTEXT_WAIT_MS, || {
        let raw = read_stderr(path)?;
        if (raw.len() as u64) < audit_start { return Err("product stderr shrank".to_owned()); }
        let span = raw.get(audit_start as usize..)
            .ok_or_else(|| "product stderr audit start is not a char boundary".to_owned())?;
        Ok(if context_proved(span, pid, wid, surface) { Probe::Ready(()) } else { Probe::Pending })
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

/// Positive windowed-exit proof for a retired surface: the exact surface is
/// absent from every row/current, the pinned display is on the exact home
/// Desktop with `w0` its singleton member, the current-Space AX enumeration
/// lists the exact WID, and its `AXFullScreen` read is an actual `Ok(false)`.
/// An unreadable attribute is not a windowed reading. SLS is re-read after
/// the AX proof so a concurrent current/Space change cannot stand in for it.
fn windowed_exit_member(setup: &Prepared, pid: u32, sid: u64) -> Result<Option<AxMember>, String> {
    let before = snapshot()?;
    if before.all_sids().contains(&sid) || check_topology(setup, &before, setup.home, None).is_err() {
        return Ok(None);
    }
    let member = match retain_element(pid, setup.w0.1) {
        Ok(element) => read_member(&element)?,
        Err(_) => return Ok(None),
    };
    if member.wid != setup.w0.1 || member.fullscreen || !member.valid() {
        return Ok(None);
    }
    match check_topology(setup, &snapshot()?, setup.home, None) {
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
    fn read(entry: &TopologySnapshot) -> Result<Self, String> {
        let display = CGDisplay::main();
        if !display.is_builtin() { return Err("the pinned CG display is not built-in".to_owned()); }
        let uuid = ffi::cg_display_uuid(display.id).ok_or("built-in display UUID unreadable")?;
        let matching: Vec<usize> = entry.displays.iter().enumerate()
            .filter(|(_, row)| row.identifier.as_deref() == Some(uuid.as_str())).map(|(index, _)| index).collect();
        let [row] = matching.as_slice() else { return Err("native rows do not uniquely pin the built-in display".to_owned()); };
        Ok(Self { row: *row, cg_id: display.id, uuid })
    }
}

fn goto(_leg: &mut LiveLeg<LiveLegTransport>, pin: &DisplayPin, target: u64, prior: &TopologySnapshot, member: Option<(u32, u64)>) -> Result<(), String> {
    let source = prior.displays.get(pin.row).and_then(|row| row.current).ok_or("pinned source current unreadable")?;
    let check_source = || {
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
    wait("pinned switch", GOTO_WAIT_MS, || {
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

fn check_topology(setup: &Prepared, now: &TopologySnapshot, current: u64, fullscreen: Option<u64>) -> Result<(), String> {
    other_equal(&setup.other, now, setup.pin.row)?;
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

fn bracket_focus(setup: &Prepared, pid: u32, wid: u32, current: u64, fullscreen: Option<u64>, activate: bool) -> Result<Value, String> {
    check_topology(setup, &snapshot()?, current, fullscreen)?;
    let agreement = await_focus(pid, wid, activate)?;
    check_topology(setup, &snapshot()?, current, fullscreen)?;
    Ok(json!({"ax_pid": agreement.ax_pid, "ax_wid": agreement.ax_wid, "cg_owned": agreement.cg_wid_owned, "route": agreement.evidence_route}))
}

pub(crate) struct Prepared {
    pin: DisplayPin, home: u64, away: u64, home_ordinal: u32, away_ordinal: u32,
    w0: (String, u32), w1: (String, u32), retained: ffi::AxElement, w1_retained: ffi::AxElement,
    entry_row: Vec<u64>, other: TopologySnapshot, starting: u64,
}

impl Prepared {
    pub(crate) fn owned_sids(&self) -> Vec<u64> { vec![self.home, self.away] }
    pub(crate) const fn starting_sid(&self) -> u64 { self.starting }
    pub(crate) fn select_chord(&self) -> String { format!("select-{}", self.home_ordinal) }
}

fn create_owned(leg: &mut LiveLeg<LiveLegTransport>, display: usize, before: &[u64]) -> Result<u64, String> {
    let created = leg.transport_mut().space_create(display).map_err(|e| format!("owned Desktop creation refused ({e})"))?;
    leg.note_owned_space(display, created.sid);
    if let Some(shortfall) = created.mc.shortfall_text("detached-away owned Desktop create") { return Err(shortfall); }
    leg.transport_mut().space_require_empty(created.sid).map_err(|e| format!("new owned Desktop is not empty ({e})"))?;
    let after = snapshot()?;
    let row = &after.displays.get(display).ok_or("pinned display absent after owned creation")?.spaces;
    let ordinary: Vec<u64> = row.iter().copied().filter(|sid| *sid != created.sid).collect();
    if row.iter().filter(|sid| **sid == created.sid).count() != 1 || ordinary != before {
        return Err("owned Desktop was not exactly one ordered append".to_owned());
    }
    Ok(created.sid)
}

fn spawn_single(leg: &mut LiveLeg<LiveLegTransport>, pid: u32, socket: &str, nonce: &str, caller: &str, sid: u64) -> Result<(String, u32), String> {
    let callers = [caller.to_owned()];
    spawn_owned_windows(socket, nonce, &callers)?;
    let joined = join_fixture_windows(pid, socket, nonce, &callers)?;
    let [(joined_caller, wid)] = joined.as_slice() else { return Err(format!("fixture window {caller} did not join uniquely")); };
    leg.note_owned_window(joined_caller, pid, *wid);
    wait("fixture window placement", ENTRY_WAIT_MS, || {
        match ffi::sls_spaces_for_window(*wid) {
            Ok(spaces) => Ok(if spaces.as_slice() == [sid].as_slice() { Probe::Ready(()) } else { Probe::Pending }),
            Err(error) => Ok(Probe::Transient(error.to_string())),
        }
    })?;
    Ok((joined_caller.clone(), *wid))
}

pub(crate) fn prepare(leg: &mut LiveLeg<LiveLegTransport>, pid: u32, socket: &str, nonce: &str, announcement: &str, signer: &str) -> Result<Prepared, (i32, String)> {
    let fail = |stage: &str, error: String| (1, format!("detached-away {stage}: {error}"));
    let snap = |stage: &str| snapshot().map_err(|e| fail(stage, e));
    let pin = DisplayPin::read(&snap("pin")?).map_err(|e| fail("pin", e))?;
    leg.prove_return_on(pin.row).map_err(|(code, error)| (code, format!("detached-away return probe: {error}")))?;
    let start = snap("start")?;
    let start_row = start.displays.get(pin.row).ok_or_else(|| fail("start", "pinned display absent".to_owned()))?;
    let starting = start_row.current.ok_or_else(|| fail("start", "starting current unreadable".to_owned()))?;
    if start_row.spaces.len() + 2 > 9 {
        return Err(fail("start", format!("{} user Desktops leave no room for two owned Desktops", start_row.spaces.len())));
    }
    let home = create_owned(leg, pin.row, &start_row.spaces).map_err(|e| fail("home", e))?;
    let away = create_owned(leg, pin.row, &snap("away")?.displays[pin.row].spaces).map_err(|e| fail("away", e))?;
    goto(leg, &pin, home, &snap("home-goto")?, None).map_err(|e| fail("home-goto", e))?;
    let w0 = spawn_single(leg, pid, socket, nonce, "w0", home).map_err(|e| fail("w0", e))?;
    goto(leg, &pin, away, &snap("away-goto")?, Some((w0.1, home))).map_err(|e| fail("away-goto", e))?;
    let w1 = spawn_single(leg, pid, socket, nonce, "w1", away).map_err(|e| fail("w1", e))?;
    {
        let admission = leg.admit(pid, None).map_err(|(_, error)| fail("w1-focus", error))?;
        FixtureDriver::bind(&LiveTransport, announcement, nonce, signer, admission).map_err(|e| fail("w1-focus", e.1))?
            .focus(&w1.0, w1.1).map_err(|(_, error)| fail("w1-focus", error))?;
        crate::fixture_leg::settle_hold(FOCUS_SETTLE_MS).map_err(|(_, error)| fail("w1-focus", error))?;
    }
    let w1_retained = retain_element(pid, w1.1).map_err(|e| fail("w1-retain", e))?;
    goto(leg, &pin, home, &snap("home-return")?, Some((w1.1, away))).map_err(|e| fail("home-return", e))?;
    await_focus(pid, w0.1, true).map_err(|e| fail("home-focus", e))?;
    let pre_entry = snap("pre-entry")?;
    let entry_row = pre_entry.displays.get(pin.row).ok_or_else(|| fail("pre-entry", "pinned display absent".to_owned()))?.spaces.clone();
    let mut expected = start_row.spaces.clone();
    expected.extend([home, away]);
    if entry_row != expected { return Err(fail("pre-entry", format!("owned Desktops are not the exact ordered append {entry_row:?} != {expected:?}"))); }
    let home_ordinal = ordinal(&entry_row, home).map_err(|e| fail("pre-entry", e))?;
    let away_ordinal = ordinal(&entry_row, away).map_err(|e| fail("pre-entry", e))?;
    let retained = retain_element(pid, w0.1).map_err(|e| fail("retain", e))?;
    if read_member(&retained).map_err(|e| fail("retain", e))?.fullscreen {
        return Err(fail("retain", "subject is already fullscreen while home".to_owned()));
    }
    other_equal(&start, &pre_entry, pin.row).map_err(|e| fail("pre-entry", e))?;
    Ok(Prepared { pin, home, away, home_ordinal, away_ordinal, w0, w1, retained, w1_retained, entry_row, other: start, starting })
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

fn await_segment(path: &Path, offset: &mut u64, kind: LegKind, expect: &Expect) -> Result<(usize, String), String> {
    let end = Instant::now() + Duration::from_millis(TERMINAL_WAIT_MS);
    loop {
        let raw = read_stderr(path)?;
        if (raw.len() as u64) < *offset { return Err("product stderr shrank".to_owned()); }
        let segment = raw.get(*offset as usize..)
            .ok_or_else(|| "product stderr leg start is not a char boundary".to_owned())?;
        // Away/Return refuse at once on any complete action refusal,
        // including a submit-time refusal before any operation exists. The
        // redundant leg keeps its exact one refusal as acceptance evidence,
        // validated by `classify`.
        if kind != LegKind::Redundant
            && let Some(line) = complete_refusal(segment)
        {
            return Err(format!("{} leg action refused: {line}", kind.name()));
        }
        let complete = if kind == LegKind::Redundant {
            complete_refusal(segment).is_some()
        } else {
            let op = complete_lines(segment)
                .find_map(|line| line.strip_prefix(DISPATCH_PREFIX))
                .and_then(|rest| rest.strip_prefix("op="))
                .and_then(|rest| rest.split_once(' ').map(|(op, _)| op));
            op.is_some_and(|op| complete_lines(segment).any(|line| {
                line.starts_with(&format!("{ACTION_PREFIX}{op} changed=")) && line.ends_with(" complete=true")
            }))
        };
        if complete {
            pump_for(TERMINAL_SETTLE_MS);
            let settled = read_stderr(path)?;
            if (settled.len() as u64) < *offset { return Err("product stderr shrank".to_owned()); }
            let end = complete_len(&settled);
            if end < *offset { return Err("product stderr rewound to a partial line".to_owned()); }
            let segment = settled.get(*offset as usize..end as usize)
                .ok_or_else(|| "product stderr segment range is not a char boundary".to_owned())?.to_owned();
            let dispatches = expect.classify(kind, &segment)?;
            *offset = end;
            return Ok((dispatches, segment));
        }
        if Instant::now() >= end { return Err(format!("{} leg terminal absent", kind.name())); }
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
    run.driver.post(leg.caller, leg.wid, &leg.chord, run.modifier).map_err(|(_, error)| format!("{} post refused: {error}", leg.kind.name()))?;
    let (dispatches, segment) = await_segment(run.stderr, run.offset, leg.kind, &expect)?;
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

fn prove_baseline(leg: &mut LiveLeg<LiveLegTransport>, setup: &Prepared, pid: u32, sid: u64, recovery: &mut RecoveryGate) -> Result<(), String> {
    let now = snapshot()?;
    other_equal(&setup.other, &now, setup.pin.row)?;
    let current = now.displays.get(setup.pin.row).and_then(|row| row.current);
    if current != Some(setup.starting) {
        let member = match current {
            Some(s) if s == sid => {
                if !crate::space_synthetic_gate::detached_surface_exact(sid, pid, setup.w0.1)? {
                    return Err("baseline fallback: current fullscreen owner is unproved".to_owned());
                }
                Some((setup.w0.1, sid))
            }
            Some(s) if s == setup.away => Some((setup.w1.1, setup.away)),
            Some(s) if s == setup.home => Some((setup.w0.1, setup.home)),
            _ => return Err(format!("baseline fallback: current {current:?} is neither the surface nor an owned Desktop")),
        };
        recovery.ensure(leg)?;
        goto(leg, &setup.pin, setup.starting, &now, member)?;
    }
    let after = snapshot()?;
    if after.displays.get(setup.pin.row).and_then(|row| row.current) != Some(setup.starting)
        || after.displays.iter().zip(&setup.other.displays).any(|(now, base)| now.current != base.current) {
        return Err("baseline fallback: starting Desktop or a display current did not match".to_owned());
    }
    Ok(())
}

fn exit_fallback(leg: &mut LiveLeg<LiveLegTransport>, setup: &Prepared, pid: u32, sid: u64, recovery: &mut RecoveryGate) -> Result<(&'static str, bool), String> {
    let proved_windowed = || match windowed_exit_member(setup, pid, sid) {
        Ok(Some(_)) => Ok(true),
        Ok(None) => Ok(false),
        Err(error) => Err(error),
    };
    if !snapshot()?.all_sids().contains(&sid) {
        return match proved_windowed() {
            Ok(true) => {
                leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Retired);
                Ok(("retired", false))
            }
            Ok(false) | Err(_) => {
                let error = "surface retired without a proved windowed member".to_owned();
                leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Unsafe(error.clone()));
                Err(error)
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
    let windowed = || match windowed_exit_member(setup, pid, sid) {
        Ok(Some(member)) => Ok(Probe::Ready(member)),
        Ok(None) => Ok(Probe::Pending),
        Err(error) => Ok(Probe::Transient(error)),
    };
    let now = snapshot()?;
    if !now.all_sids().contains(&sid) {
        return match wait("windowed exit", EXIT_WAIT_MS, windowed) {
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
    if !exact {
        let member = if current == Some(setup.away) { Some((setup.w1.1, setup.away)) }
            else if current == Some(setup.home) { Some((setup.w0.1, setup.home)) } else { None };
        let Some(member) = member else { return exit_fallback(leg, setup, pid, sid, recovery); };
        if recovery.ensure(leg).is_ok() && goto(leg, &setup.pin, sid, &now, Some(member)).is_ok() {
            exact = snapshot()?.displays.get(setup.pin.row).and_then(|row| row.current) == Some(sid) && w0_on_sid()?;
        }
    }
    if !exact { return exit_fallback(leg, setup, pid, sid, recovery); }
    if let Err(error) = driver.set_probe_fullscreen(&setup.w0, false) { eprintln!("detached-away windowed request refused: {error}"); }
    let retired = wait("windowed exit", EXIT_WAIT_MS, windowed);
    if retired.is_ok() {
        leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Retired);
        return Ok(("retired", false));
    }
    if !snapshot()?.all_sids().contains(&sid) {
        let error = format!("surface retired without a proved windowed member: {}", retired.err().unwrap_or_default());
        leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Unsafe(error.clone()));
        return Err(error);
    }
    exit_fallback(leg, setup, pid, sid, recovery)
}

#[allow(clippy::too_many_lines)]
pub(crate) fn run(leg: &mut LiveLeg<LiveLegTransport>, driver: &FixtureDriver<'_, LiveTransport>, pid: u32,
    setup: &Prepared, product_dir: &Path, modifier: ProbeModifier, preset: InputPreset) -> Result<Value, (i32, String)> {
    let stderr = product_dir.join("stderr.log");
    let mut phases = Phases::start();
    let mut report = json!({
        "arm": "detached-away", "fixture_pid": pid, "home": setup.home, "away": setup.away,
        "home_ordinal": setup.home_ordinal, "away_ordinal": setup.away_ordinal, "starting_sid": setup.starting,
        "output": crate::topology::output_key(setup.pin.cg_id), "readiness_verified": false,
        "entry": Value::Null, "legs": [], "exit": Value::Null, "no_member_writes": Value::Null,
        "windows": {"w0": {"caller": setup.w0.0, "wid": setup.w0.1}, "w1": {"caller": setup.w1.0, "wid": setup.w1.1}},
    });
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
        // M2: wait for the product's exact retained detached context record
        // for this member and surface plus its completed inventory or
        // controlled reply, instead of a blind settle sleep.
        await_context(&stderr, audit_start, pid, setup.w0.1, surface)?;
        phases.mark("product-context")?;
        // Entry must wait for the product's own completed report naming the
        // exact member as the known foreground with a complete inventory.
        // That report proves the active focus was applied; the detached
        // render may already be the newest frame when the state is
        // unchanged and the product deduplicates it.
        await_entry_foreground(&stderr, audit_start, pid, setup.w0.1, &output, surface)?;
        phases.mark("entry-foreground")?;
        // Entry: only a completed render newer than the pre-request audit
        // start can prove the detached current; the native topology brackets
        // the candidate so a concurrent change cannot stand in for it.
        check_topology(setup, &snapshot()?, surface, Some(surface))?;
        let entry_groups = await_phase("detached entry render", &stderr, audit_start, &indicator, &output, "detached", setup.home_ordinal)?;
        check_topology(setup, &snapshot()?, surface, Some(surface))?;
        report["indicator"]["entry"] = groups_json(&entry_groups);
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
    let windowed = windowed_exit_member(setup, pid, surface).map_err(|e| (1, e))?;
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
        // A mid-flush following line is not a record.
        let partial = format!("{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{}", RUN4_REPORT.trim_end());
        assert!(!context_proved(&partial, 37809, 11328, 351));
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
        assert!(entry_foreground_proved(&span, 37809, 11328, "macos-display-1", 351));
        // The newest complete report is authoritative: a later report with
        // another/unknown foreground never lets the older match stand.
        let newer_other = format!(
            "{span}{}",
            report.replace("foreground=37809_11328", "foreground=37809_11329")
        );
        assert!(!entry_foreground_proved(&newer_other, 37809, 11328, "macos-display-1", 351));
        let newer_unknown = format!("{span}{}", report.replace("known=1", "known=0"));
        assert!(!entry_foreground_proved(&newer_unknown, 37809, 11328, "macos-display-1", 351));
        // The report must be the exact focused member with a complete,
        // gapless inventory.
        assert!(!entry_foreground_proved(&span, 37809, 11329, "macos-display-1", 351));
        assert!(!entry_foreground_proved(&span.replace("known=1", "known=0"), 37809, 11328, "macos-display-1", 351));
        assert!(!entry_foreground_proved(&span.replace("foreground=37809_11328", "foreground=-"), 37809, 11328, "macos-display-1", 351));
        assert!(!entry_foreground_proved(&span.replace("inventory_complete=1", "inventory_complete=0"), 37809, 11328, "macos-display-1", 351));
        assert!(!entry_foreground_proved(&span.replace("gap=0", "gap=1"), 37809, 11328, "macos-display-1", 351));
        // The apply must corroborate the report's exact observation and
        // the pinned output's exact detached surface.
        assert!(!entry_foreground_proved(&format!("{report}{}", apply.replace("obs=9", "obs=10")), 37809, 11328, "macos-display-1", 351));
        assert!(!entry_foreground_proved(&format!("{report}{}", apply.replace("fullscreen-351", "fullscreen-352")), 37809, 11328, "macos-display-1", 351));
        assert!(!entry_foreground_proved(&format!("{report}{}", apply.replace("out=macos-display-1", "out=macos-display-2")), 37809, 11328, "macos-display-1", 351));
        assert!(!entry_foreground_proved(&format!("{report}{}", apply.replace("desktop=-", "desktop=space-21")), 37809, 11328, "macos-display-1", 351));
        assert!(!entry_foreground_proved(report, 37809, 11328, "macos-display-1", 351));
        // A mid-flush tail or a different stage is not an entry report.
        assert!(!entry_foreground_proved(span.trim_end(), 37809, 11328, "macos-display-1", 351));
        assert!(!entry_foreground_proved(&span.replace("stage=report", "stage=close-report"), 37809, 11328, "macos-display-1", 351));
        assert!(!entry_foreground_proved("", 37809, 11328, "macos-display-1", 351));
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
}
