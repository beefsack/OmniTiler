//! Product-log slicing and exact proof oracles for the detached fullscreen
//! fixture.
//!
//! Everything here is pure over captured text except the bounded awaits,
//! which re-read the product log each poll. Only newline-terminated lines
//! are records, so a mid-flush tail can never satisfy a proof.

use std::path::Path;

use serde_json::{Value, json};

use super::Prepared;
use crate::fixture_shared::*;

pub(super) const DISPATCH_PREFIX: &str = "tiler-macos fixture detached-select dispatch ";
pub(super) const ACTION_PREFIX: &str = "tiler-macos dev select action=";
pub(super) const INDICATOR_PREFIX: &str = "tiler-macos dev indicator ";

/// One output's rows from the product's post-rebuild trace: the current
/// kind (`desktop` from a pager current row, `detached` from the model's
/// typed detached-home marker, `unknown` when nothing is current), its
/// current ordinal (`0` when unknown), and the visible/selectable ordinals.
/// `detached` names the model's proof, never pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OutputGroup {
    pub(super) output: String,
    pub(super) kind: &'static str,
    pub(super) current: u32,
    pub(super) visible: Vec<u32>,
    pub(super) selectable: Vec<u32>,
}

/// One complete product indicator record: a hidden render (no rows) or an
/// applied rebuild with its per-output groups. Incomplete lines are not
/// records; a complete line this parser cannot read is a hard error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum IndicatorRecord {
    Hidden { reason: String },
    Render { groups: Vec<OutputGroup> },
}

pub(super) fn parse_ordinals(raw: &str) -> Result<Vec<u32>, String> {
    if raw == "-" {
        return Ok(Vec::new());
    }
    let mut ordinals = Vec::new();
    for token in raw.split(',') {
        let ordinal: u32 = token
            .parse()
            .map_err(|_| format!("ordinal token '{token}' is not decimal"))?;
        // Ordinal 0 is parseable: the slotless born-fullscreen segment
        // renders with ordinal 0 in the visible/selectable lists. Exact
        // kind/current proof checks downstream still gate acceptance.
        if ordinals.contains(&ordinal) {
            return Err(format!("ordinal {ordinal} is duplicated"));
        }
        ordinals.push(ordinal);
    }
    Ok(ordinals)
}

pub(super) fn parse_group(item: &str) -> Result<OutputGroup, String> {
    let parts: Vec<&str> = item.split(':').collect();
    let [output, kind, current, visible, selectable] = parts.as_slice() else {
        return Err(format!(
            "group '{item}' is not output:kind:current:visible:selectable"
        ));
    };
    if output.is_empty() {
        return Err("group output is empty".to_owned());
    }
    let kind = match *kind {
        "desktop" => "desktop",
        "detached" => "detached",
        "unknown" => "unknown",
        other => {
            return Err(format!(
                "group kind '{other}' is not desktop|detached|unknown"
            ));
        }
    };
    let current: u32 = current
        .parse()
        .map_err(|_| format!("group current '{current}' is not decimal"))?;
    // Ordinal 0 is current only for `unknown` or for the slotless born
    // segment, which renders `desktop:0` (`detached_current` false); a
    // homed `detached` current always carries its home ordinal.
    if (kind == "unknown" && current != 0) || (kind == "detached" && current == 0) {
        return Err(format!(
            "group kind {kind} does not match current ordinal {current}"
        ));
    }
    let visible = parse_ordinals(visible)?;
    let selectable = parse_ordinals(selectable)?;
    if current != 0 && !visible.contains(&current) {
        return Err(format!("current ordinal {current} is not visible"));
    }
    if let Some(ordinal) = selectable
        .iter()
        .find(|ordinal| !visible.contains(*ordinal))
    {
        return Err(format!("selectable ordinal {ordinal} is not visible"));
    }
    Ok(OutputGroup {
        output: (*output).to_owned(),
        kind,
        current,
        visible,
        selectable,
    })
}

pub(super) fn indicator_record(line: &str) -> Result<Option<IndicatorRecord>, String> {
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
        return Err(format!(
            "indicator record is neither a render nor hidden ({rest})"
        ));
    }
    field_value(line, "generation")
        .filter(|value| value.parse::<u64>().is_ok())
        .ok_or_else(|| "indicator render lacks a decimal generation".to_owned())?;
    let raw =
        field_value(line, "groups").ok_or_else(|| "indicator render lacks groups".to_owned())?;
    let groups = if raw == "-" {
        Vec::new()
    } else {
        raw.split(';')
            .map(parse_group)
            .collect::<Result<Vec<_>, _>>()?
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

pub(super) fn latest_indicator_record(span: &str) -> Result<Option<IndicatorRecord>, String> {
    latest_indicator_after(complete_lines(span), 0)
}

pub(super) fn latest_indicator_after<'a>(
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
pub(super) struct IndicatorBaseline {
    pub(super) groups: Vec<OutputGroup>,
    home: u32,
    away: u32,
}

impl IndicatorBaseline {
    pub(super) fn read(
        record: &IndicatorRecord,
        output: &str,
        displays: usize,
        home: u32,
        away: u32,
    ) -> Result<Self, String> {
        Self::read_typed(record, output, displays, home, away, "desktop", home)
    }

    /// Born-fullscreen baseline: the member was already native fullscreen
    /// before the product started and is held slotless (ordinal 0,
    /// `detached_current` false), so the truthful render witness is
    /// `desktop:0`, never `detached:<home>`. Same exactness as
    /// [`Self::read`] otherwise; the born arm completes this witness with
    /// native topology/member proof and the actual operator click
    /// dispositions.
    pub(super) fn read_born(
        record: &IndicatorRecord,
        output: &str,
        displays: usize,
        home: u32,
        away: u32,
    ) -> Result<Self, String> {
        Self::read_typed(record, output, displays, home, away, "desktop", 0)
    }

    fn read_typed(
        record: &IndicatorRecord,
        output: &str,
        displays: usize,
        home: u32,
        away: u32,
        kind: &'static str,
        current: u32,
    ) -> Result<Self, String> {
        let IndicatorRecord::Render { groups } = record else {
            let IndicatorRecord::Hidden { reason } = record else {
                unreachable!()
            };
            return Err(format!("newest render is hidden ({reason})"));
        };
        if groups.len() != displays {
            return Err(format!(
                "{} groups do not match {displays} native displays",
                groups.len()
            ));
        }
        let matching: Vec<&OutputGroup> = groups
            .iter()
            .filter(|group| group.output == output)
            .collect();
        let [pinned] = matching.as_slice() else {
            return Err(format!("pinned output {output} is not exactly one group"));
        };
        if pinned.kind != kind || pinned.current != current {
            return Err(format!(
                "pinned output is {}:{} not {kind}:{current}",
                pinned.kind, pinned.current
            ));
        }
        for ordinal in [home, away] {
            if !pinned.selectable.contains(&ordinal) {
                return Err(format!(
                    "owned Desktop {ordinal} is not visible and selectable"
                ));
            }
        }
        Ok(Self {
            groups: groups.clone(),
            home,
            away,
        })
    }

    /// One measured phase: the newest render must keep the exact group set,
    /// the pinned output's typed current and both owned Desktops visible and
    /// selectable, and every other output's own current ordinal and rows
    /// exactly unchanged. Extra pinned rows (legitimate spare/ring
    /// evolution) are recorded, never refused.
    pub(super) fn phase(
        &self,
        record: &IndicatorRecord,
        output: &str,
        kind: &'static str,
        current: u32,
    ) -> Result<Vec<OutputGroup>, String> {
        let IndicatorRecord::Render { groups } = record else {
            let IndicatorRecord::Hidden { reason } = record else {
                unreachable!()
            };
            return Err(format!("newest render is hidden ({reason})"));
        };
        if groups.len() != self.groups.len() {
            return Err(format!(
                "{} groups are not the baseline {}",
                groups.len(),
                self.groups.len()
            ));
        }
        let matching: Vec<&OutputGroup> = groups
            .iter()
            .filter(|group| group.output == output)
            .collect();
        let [pinned] = matching.as_slice() else {
            return Err(format!("pinned output {output} is not exactly one group"));
        };
        if pinned.kind != kind || pinned.current != current {
            return Err(format!(
                "pinned output is {}:{} not {kind}:{current}",
                pinned.kind, pinned.current
            ));
        }
        for ordinal in [self.home, self.away] {
            if !pinned.visible.contains(&ordinal) {
                return Err(format!(
                    "owned Desktop {ordinal} disappeared from the pinned output"
                ));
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
                return Err(format!(
                    "output {} current {} is not the baseline {}",
                    before.output, after.current, before.current
                ));
            }
            if after.visible != before.visible {
                return Err(format!(
                    "output {} rows changed from the baseline",
                    before.output
                ));
            }
        }
        Ok(groups.clone())
    }
}

pub(super) fn groups_json(groups: &[OutputGroup]) -> Value {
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

pub(super) fn latest_record_since(
    path: &Path,
    start: u64,
) -> Result<Option<IndicatorRecord>, String> {
    latest_indicator_record(complete_span(&read_stderr(path)?, start)?.0)
}

/// Bounded baseline: wait only until the newest completed record is a
/// visible render (startup hidden records are not proof), then take that
/// newest render exactly as read. A completed render that contradicts the
/// native windowed-Home topology fails at once; an older matching record is
/// never retried into acceptance, and a later hidden render never masks it.
pub(super) fn await_baseline(
    stderr: &Path,
    output: &str,
    displays: usize,
    home: u32,
    away: u32,
) -> Result<IndicatorBaseline, String> {
    wait(
        "home indicator baseline",
        CONTEXT_WAIT_MS,
        || match latest_record_since(stderr, 0)? {
            None | Some(IndicatorRecord::Hidden { .. }) => Ok(Probe::Pending),
            Some(record) => {
                IndicatorBaseline::read(&record, output, displays, home, away).map(Probe::Ready)
            }
        },
    )
}

/// Bounded born-fullscreen baseline: wait only until the newest completed
/// record is a visible render, then take that newest render exactly as
/// read. A completed render that contradicts the born detached topology
/// fails at once, mirroring [`await_baseline`].
pub(super) fn await_born_baseline(
    stderr: &Path,
    output: &str,
    displays: usize,
    home: u32,
    away: u32,
) -> Result<IndicatorBaseline, String> {
    wait(
        "born detached indicator baseline",
        CONTEXT_WAIT_MS,
        || match latest_record_since(stderr, 0)? {
            None | Some(IndicatorRecord::Hidden { .. }) => Ok(Probe::Pending),
            Some(record) => IndicatorBaseline::read_born(&record, output, displays, home, away)
                .map(Probe::Ready),
        },
    )
}

/// Bounded phase wait: only the NEWEST completed record in `[start, EOF)`
/// can satisfy the phase, so an old matching record cannot stand in for a
/// newer hidden/nonmatching one; every intermediate mismatch stays a
/// transient until the product renders the settled state.
pub(super) fn await_phase(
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LegKind {
    Redundant,
    Away,
    Return,
}

impl LegKind {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Redundant => "redundant",
            Self::Away => "away",
            Self::Return => "return",
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Expect {
    pub(super) output: String,
    pub(super) surface: u64,
    pub(super) source: u64,
    pub(super) target: u64,
    pub(super) pid: u32,
    pub(super) wid: u32,
}

impl Expect {
    pub(super) fn new(setup: &Prepared, pid: u32, sid: u64, source: u64, target: u64) -> Self {
        Self {
            output: crate::topology::output_key(setup.pin.cg_id),
            surface: sid,
            source,
            target,
            pid,
            wid: setup.w0.1,
        }
    }
    pub(super) fn tail(&self) -> String {
        let kind = |sid: u64| {
            if sid == self.surface {
                "fullscreen"
            } else {
                "user"
            }
        };
        format!(
            "output={} source={} source_kind={} target={} target_kind={} member={}_{} surface={}",
            self.output,
            self.source,
            kind(self.source),
            self.target,
            kind(self.target),
            self.pid,
            self.wid,
            self.surface
        )
    }
    pub(super) fn reason(&self) -> String {
        format!(
            "redundant-select surface={} member={}_{}",
            self.surface, self.pid, self.wid
        )
    }
    pub(super) fn classify(&self, kind: LegKind, raw: &str) -> Result<usize, String> {
        let dispatches: Vec<&str> = raw
            .lines()
            .filter(|line| line.starts_with(DISPATCH_PREFIX))
            .collect();
        if kind == LegKind::Redundant {
            let suffix = format!(" refused reason={} complete=false", self.reason());
            let mut terminals = raw
                .lines()
                .filter_map(|line| line.strip_prefix(ACTION_PREFIX))
                .filter(|rest| {
                    !rest.split_once(' ').is_some_and(|(_, phase)| {
                        (phase.starts_with("submitted route=")
                            && phase.ends_with(" complete=false"))
                            || (phase.starts_with("observed route=")
                                && phase
                                    .rsplit_once(" complete=false observed_ms=")
                                    .is_some_and(|(_, ms)| ms.parse::<u64>().is_ok()))
                    })
                });
            let valid = match (dispatches.as_slice(), terminals.next(), terminals.next()) {
                ([], Some(line), None) => line
                    .strip_suffix(&suffix)
                    .and_then(|op| op.strip_prefix("op-"))
                    .is_some_and(|id| id.parse::<u64>().is_ok_and(|id| id != 0)),
                _ => false,
            };
            return valid.then_some(0).ok_or_else(|| {
                "redundant leg needs zero dispatch and one exact op refusal".to_owned()
            });
        }
        // Away/Return never refuse. The wait sees a refusal that lands
        // first, but a refusal appended after the success terminal still
        // rides the settled segment: reject either here.
        if let Some(line) = complete_refusal(raw) {
            return Err(format!("{} leg action refused: {line}", kind.name()));
        }
        let [line] = dispatches.as_slice() else {
            return Err(format!(
                "{} leg dispatched {}, want one",
                kind.name(),
                dispatches.len()
            ));
        };
        let Some((op, tail)) = line
            .strip_prefix(DISPATCH_PREFIX)
            .and_then(|rest| rest.strip_prefix("op="))
            .and_then(|rest| rest.split_once(' '))
        else {
            return Err("dispatch line is malformed".to_owned());
        };
        if tail != self.tail() {
            return Err(format!("{} dispatch tail does not match", kind.name()));
        }
        let applied: Vec<(&str, bool)> = raw.lines().filter_map(applied).collect();
        match applied.as_slice() {
            [(action, true)] if *action == op => Ok(1),
            _ => Err(format!(
                "{} leg lacks one changed applied terminal",
                kind.name()
            )),
        }
    }
}

pub(super) fn applied(line: &str) -> Option<(&str, bool)> {
    let rest = line.strip_prefix(ACTION_PREFIX)?;
    let (op, rest) = rest.split_once(' ')?;
    let (changed, rest) = rest.strip_prefix("changed=")?.split_once(' ')?;
    let rest = rest.strip_prefix("caffeinate_reaped=")?.split_once(' ')?.1;
    if rest != "complete=true" {
        return None;
    }
    match changed {
        "true" => Some((op, true)),
        "false" => Some((op, false)),
        _ => None,
    }
}

pub(super) fn readiness_ordinals(line: &str, head: &str) -> Result<Vec<u8>, String> {
    let mut tokens = line
        .strip_prefix(head)
        .ok_or("readiness fields do not match")?
        .split(' ');
    let count: usize = tokens
        .next()
        .and_then(|t| t.strip_prefix("count="))
        .and_then(|v| v.parse().ok())
        .ok_or("readiness count malformed")?;
    let ordinals: Vec<u8> = tokens
        .map(|t| {
            t.strip_prefix("ordinal=")
                .and_then(|v| v.parse().ok())
                .filter(|o| (1..=9).contains(o))
                .ok_or("readiness ordinal malformed")
        })
        .collect::<Result<_, _>>()?;
    (ordinals.len() == count)
        .then_some(ordinals)
        .ok_or_else(|| "readiness count does not match its ordinals".to_owned())
}

pub(super) fn await_ready(
    path: &Path,
    preset: &str,
    role: &str,
    home: u32,
    away: u32,
) -> Result<Value, String> {
    let head = format!(
        "{}preset={preset} role={role} gate=owned detached=armed ",
        crate::workspace_select::FIXTURE_SELECT_READINESS_PREFIX
    );
    wait("product readiness", READY_WAIT_MS, || {
        let raw = read_stderr(path)?;
        let mut lines = complete_lines(&raw).filter(|line| {
            line.starts_with(crate::workspace_select::FIXTURE_SELECT_READINESS_PREFIX)
        });
        let Some(line) = lines.next() else {
            return Ok(Probe::Pending);
        };
        if lines.next().is_some() {
            return Err("product emitted more than one readiness line".to_owned());
        }
        let ordinals = readiness_ordinals(line, &head)?;
        if !ordinals.contains(&(home as u8)) || !ordinals.contains(&(away as u8)) {
            return Err("readiness ordinals do not prove both owned Desktops".to_owned());
        }
        Ok(Probe::Ready(
            json!({"preset": preset, "role": role, "detached": "armed", "ordinals": ordinals}),
        ))
    })
}

pub(super) fn close_absence(line: &str, pid: &str, wid: &str, surface: &str) -> bool {
    line.starts_with("tiler-diag stage=close-absence ")
        && field_value(line, "pid") == Some(pid)
        && field_value(line, "wid") == Some(wid)
        && field_value(line, "detached") == Some(surface)
        && field_value(line, "retained") == Some("proved")
}

/// The pinned output's logical view bound to the fixture's independently
/// proved home Desktop in a windowed observation.
///
/// A windowed `detached-apply` record carries the applied pager binding
/// and native `space-<home_sid>` together for that output and observation,
/// even when inventory is complete and no scope holds. The fixture
/// independently proved the subject was the singleton of that home before
/// entry. A detached proof cannot provide its own expected logical home;
/// conflicting windowed mappings refuse.
pub(super) fn retained_home_logical<'a>(
    span: &'a str,
    output: &str,
    home_sid: u64,
) -> Result<Option<&'a str>, String> {
    let home = format!("space-{home_sid}");
    let mut logical = None;
    for line in complete_lines(span) {
        if !line.starts_with("tiler-macos dev detached-apply ")
            || field_value(line, "out") != Some(output)
            || !field_value(line, "obs").is_some_and(|obs| obs.parse::<u64>().is_ok())
            || field_value(line, "current_known") != Some("true")
            || field_value(line, "desktop") != Some(home.as_str())
            || field_value(line, "detached") != Some("-/-")
            || field_value(line, "proof") != Some("-")
        {
            continue;
        }
        let Some(view) =
            field_value(line, "logical").filter(|view| !view.is_empty() && *view != "unavailable")
        else {
            continue;
        };
        match logical {
            None => logical = Some(view),
            Some(existing) if existing == view => {}
            Some(_) => {
                return Err("conflicting logical homes for the fixture home Desktop".to_owned());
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
pub(super) fn live_member_proved(
    span: &str,
    pid: u32,
    wid: u32,
    surface: u64,
    output: &str,
    home: &str,
    home_ordinal: u32,
    member_present: bool,
) -> Result<bool, String> {
    live_member_typed(
        span,
        pid,
        wid,
        surface,
        output,
        LiveWitness::Homed { home, home_ordinal },
        (home_ordinal, home_ordinal),
        member_present,
    )
}

/// Born live-member context: the same close/report/roster join as
/// [`live_member_proved`], but the member was never windowed under this
/// product, so there is no retained logical home: the apply record must
/// be the exact slotless born shape (no current Desktop, no homed
/// detached proof) and the render witness after the report is the exact
/// ordinal-0 `desktop:0` group with both owned Desktops selectable. The
/// caller brackets this with native topology/member readback and proves
/// the click dispositions in the measured legs.
#[allow(clippy::too_many_arguments)] // Exact fixture identity and independent witnesses.
pub(super) fn born_member_proved(
    span: &str,
    pid: u32,
    wid: u32,
    surface: u64,
    output: &str,
    home_ordinal: u32,
    away_ordinal: u32,
    member_present: bool,
) -> Result<bool, String> {
    live_member_typed(
        span,
        pid,
        wid,
        surface,
        output,
        LiveWitness::Born,
        (home_ordinal, away_ordinal),
        member_present,
    )
}

enum LiveWitness<'a> {
    Homed { home: &'a str, home_ordinal: u32 },
    Born,
}

#[allow(clippy::too_many_arguments)] // Exact fixture identity and independent witnesses.
fn live_member_typed(
    span: &str,
    pid: u32,
    wid: u32,
    surface: u64,
    output: &str,
    witness: LiveWitness<'_>,
    ordinals: (u32, u32),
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
    let apply_proved = match &witness {
        LiveWitness::Homed { home, .. } => detached_apply_seen(span, obs, output, surface, home),
        LiveWitness::Born => born_apply_seen(span, obs, output, surface),
    };
    if !apply_proved {
        return Ok(false);
    }
    // The newest completed render is the detached Home phase: the pinned
    // output is detached on the fixture's home ordinal, and that ordinal is
    // both visible and selectable.
    let Some(IndicatorRecord::Render { groups }) = render else {
        return Ok(false);
    };
    let matching: Vec<&OutputGroup> = groups
        .iter()
        .filter(|group| group.output == output)
        .collect();
    let [pinned] = matching.as_slice() else {
        return Ok(false);
    };
    Ok(match &witness {
        LiveWitness::Homed { home_ordinal, .. } => {
            pinned.kind == "detached"
                && pinned.current == *home_ordinal
                && pinned.visible.contains(home_ordinal)
                && pinned.selectable.contains(home_ordinal)
        }
        LiveWitness::Born => {
            pinned.kind == "desktop"
                && pinned.current == 0
                && pinned.visible.contains(&ordinals.0)
                && pinned.visible.contains(&ordinals.1)
                && pinned.selectable.contains(&ordinals.0)
                && pinned.selectable.contains(&ordinals.1)
        }
    })
}

/// A later observation of the same member proves it is still on the same
/// detached surface; a later prune of that exact window, or any retained
/// verdict other than `proved` on the same surface, invalidates the earlier
/// proof even after the close path completes. Unrelated members' records never
/// invalidate this one.
pub(super) fn invalidates_member_proof(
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
pub(super) fn close_report_fields<'a>(
    line: &'a str,
    pid: &str,
    generation: &str,
) -> Option<(&'a str, &'a str, &'a str)> {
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
pub(super) fn complete_report(line: &str, dispatch: &str, obs: &str, req: &str) -> bool {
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
pub(super) fn correlated_controlled_reply(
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

pub(super) fn complete_foreground_obs<'a>(report: &'a str, foreground: &str) -> Option<&'a str> {
    if field_value(report, "known") == Some("1")
        && field_value(report, "foreground") == Some(foreground)
        && field_value(report, "inventory_complete") == Some("1")
        && field_value(report, "gap") == Some("0")
    {
        return field_value(report, "obs");
    }
    None
}

pub(super) fn detached_apply_seen(
    span: &str,
    obs: &str,
    output: &str,
    sid: u64,
    home: &str,
) -> bool {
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

/// Born apply shape: the same observation's apply record for the pinned
/// output names no current Desktop (`desktop=-`) and no homed detached
/// proof (`proof=-`), with the detached field either the exact surface
/// form or the slotless `-/-`. A homed apply (a current Desktop or a
/// `proof_home`) never satisfies the born shape.
pub(super) fn born_apply_seen(span: &str, obs: &str, output: &str, sid: u64) -> bool {
    let surface = format!("{output}/fullscreen-{sid}");
    complete_lines(span).any(|line| {
        line.starts_with("tiler-macos dev detached-apply ")
            && field_value(line, "obs") == Some(obs)
            && field_value(line, "out") == Some(output)
            && field_value(line, "current_known") == Some("true")
            && field_value(line, "desktop") == Some("-")
            && (field_value(line, "detached") == Some("-/-")
                || field_value(line, "detached") == Some(surface.as_str()))
            && field_value(line, "proof") == Some("-")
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
pub(super) fn entry_foreground_proved(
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

pub(super) fn await_entry_foreground(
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
pub(super) fn context_proved(span: &str, pid: u32, wid: u32, surface: u64) -> bool {
    let (pid_text, wid_text, surface_text) =
        (pid.to_string(), wid.to_string(), surface.to_string());
    let lines: Vec<&str> = complete_lines(span).collect();
    for (index, line) in lines.iter().enumerate() {
        if !close_absence(line, &pid_text, &wid_text, &surface_text) {
            continue;
        }
        let Some(generation) = field_value(line, "gen") else {
            continue;
        };
        let Some(close_offset) = lines[index + 1..]
            .iter()
            .position(|later| later.starts_with("tiler-diag stage=close-report "))
        else {
            continue;
        };
        let close_index = index + 1 + close_offset;
        let Some((dispatch, obs, req)) =
            close_report_fields(lines[close_index], &pid_text, generation)
        else {
            continue;
        };
        if lines[index + 1..].iter().any(|later| {
            invalidates_member_proof(later, &pid_text, &wid_text, &surface_text, generation)
        }) {
            continue;
        }
        let tail = &lines[close_index + 1..];
        if tail
            .iter()
            .any(|later| complete_report(later, dispatch, obs, req))
        {
            return true;
        }
        if correlated_controlled_reply(tail, &pid_text, generation, dispatch, obs, req) {
            return true;
        }
    }
    false
}

/// Which evidence the product actually published for the entry snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EntryContextBranch {
    /// The member is absent from the Desktop while retained on the detached
    /// surface, joined to a completed report or controlled reply.
    RetainedAbsence,
    /// The member is the live known foreground of the detached surface,
    /// joined to its complete roster, apply and indicator render.
    LiveMember,
}

impl EntryContextBranch {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::RetainedAbsence => "retained-absence",
            Self::LiveMember => "live-member",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EntryContextProof {
    pub(super) branch: EntryContextBranch,
    pub(super) home: Option<String>,
}

/// Evidence-selected entry context. The retained-absence proof keeps
/// priority: when the product published a real same-member absence joined to
/// a completed report or controlled reply, that exact chain is the proof.
/// Only otherwise may the live-member chain stand, and then only with its
/// own complete report/roster/apply/indicator join and the fixture's live
/// presence readback.
#[allow(clippy::too_many_arguments)]
pub(super) fn entry_context_proved(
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

pub(super) fn complete_refusal(segment: &str) -> Option<&str> {
    complete_lines(segment).find(|line| {
        line.starts_with(ACTION_PREFIX)
            && line.contains(" refused reason=")
            && line.ends_with(" complete=false")
    })
}

/// Trailing submit contract: exactly one `select-0` submission on the
/// multi-display pinned keyboard route for the expected output, exactly one
/// observed `dock-swipe` completion for one `op-<positive>`, and exactly one
/// changed terminal for that same operation. Zero detached dispatches, zero
/// refusals, zero creation probes.
pub(super) fn classify_trailing(segment: &str, expected_output: &str) -> Result<usize, String> {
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
        let Some(rest) = line.strip_prefix(ACTION_PREFIX) else {
            continue;
        };
        if rest.starts_with("workspace-select-") {
            let Some(tail) =
                rest.strip_prefix("workspace-select-0 submitted route=dock-swipe-pinned output=")
            else {
                return Err(
                    "trailing submit is not select-0 on the pinned keyboard route".to_owned(),
                );
            };
            let Some(output) = tail.strip_suffix(" complete=false") else {
                return Err("trailing submit is not an incomplete submission record".to_owned());
            };
            submits.push(output);
            continue;
        }
        let Some((action, tail)) = rest.split_once(' ') else {
            continue;
        };
        if let Some(ms) = tail.strip_prefix("observed route=dock-swipe complete=true observed_ms=")
        {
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
        return Err(format!(
            "trailing select observed {} operations, want one",
            observed.len()
        ));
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
        _ => Err(
            "trailing select lacks exactly one changed terminal for its observed operation"
                .to_owned(),
        ),
    }
}

#[derive(Clone, Copy)]
pub(super) enum Segment<'a> {
    Detached(LegKind, &'a Expect),
    Trailing(&'a str),
}

impl Segment<'_> {
    pub(super) fn ready(self, span: &str) -> Result<bool, String> {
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

pub(super) fn await_segment(
    path: &Path,
    offset: &mut u64,
    lane: Segment<'_>,
) -> Result<(usize, String), String> {
    let label = match lane {
        Segment::Detached(kind, _) => format!("{} leg", kind.name()),
        Segment::Trailing(_) => "trailing select".to_owned(),
    };
    let (span, end) = await_complete_segment(path, *offset, &label, |span| lane.ready(span))?;
    *offset = end;
    let dispatches = match lane {
        Segment::Detached(kind, expect) => expect.classify(kind, &span)?,
        Segment::Trailing(output) => {
            if let Some(line) = complete_refusal(&span) {
                return Err(format!("trailing select refused: {line}"));
            }
            classify_trailing(&span, output)?
        }
    };
    Ok((dispatches, span))
}
