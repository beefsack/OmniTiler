#![forbid(unsafe_code)]

//! Guarded rapid workspace-selection sequences for `fixture-leg`.
//!
//! Five controller-created Desktops are staged on display row 0 under a
//! pin captured at staging (exact cursor point/display plus every
//! display row; tap selects resolve implicit output cursor-first).
//! The pin is re-read fresh before every rapid down and refuses on any
//! drift — current outside the staged owned SIDs, cursor/row/display
//! drift, or another display row changed — while never conditioning an
//! emergency key-up (it runs only before a post call, never while a key
//! is held; pointer proof at teardown remains leg evidence). Only rapid
//! arms launch the signed fixture with `--all-desktops` (wired in
//! `fixture_leg`); the exact window's multi-membership/non-singleton
//! coverage of the five owned SIDs is qualified by native reads before
//! any reliance, and membership is never foreground evidence. The
//! `rapid-right-once` calibration additionally qualifies native
//! foreground on every owned Desktop through guarded `space_goto`
//! probes before product launch (one focus, no refocus between probes),
//! returning to owned position 1 so fresh product Previous history is
//! unchanged. Staging reuses the shared post-only
//! establishment (proved return route, fresh occupancy): its append is
//! ring SID 1, four more appends follow, all registered for teardown.
//! Actual appended ordinals are bound, never literal user Desktops.
//! The product launches with every staged SID gated and the raw trace
//! on; one focus, one wait for the first exact-output `issue`, then
//! guarded back-to-back posts (`rapid-right-once` measures only the first
//! hop). The pure oracle separates timing failures
//! (`stimulus-not-established`: no unique first issue/arrival or missed
//! ack window) from established-stimulus deviations (`mismatch`: missing
//! or early converging issue, stale or wasted dispatch, or wrong
//! target/output/final). A timing refusal can return before checking
//! convergence. Audit the complete trace and independent final row/current
//! separately before using a late run as convergence evidence.
//!
//! In signed evidence, numbered (three runs) and Right ×3 (one) reached the
//! exact final Desktop with zero intermediate, stale, or wasted dispatches,
//! but neither established the issued-before-arrival schedule. Late Previous
//! stayed at position 2 rather than returning to 1; the burst arms were not
//! run. The first numbered follow-up's final proof included a 21 ms
//! `AXWindows` read, and removing that cost alone would still have left it
//! late. Do not weaken live proof or treat late convergence as coalescing
//! evidence. See the live macOS testing guide for the measurement limits.
//!
//! Intermediate resolved
//! targets are simulation inference (the producer emits no target on
//! `issue`); first/converging targets are genuine records. Delayed
//! effects after the settled span remain an explicit limitation — the
//! product still runs at classification, so no EOF fence is claimed.
//! Unissued and cross-display variants are not run (see `not_run`).

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Select(usize),
    RelNext,
    PrevToggle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RapidKind {
    Numbered,
    RightX3,
    RightOnce,
    PreviousIssued,
    Burst13First5,
    Burst13First4,
}

#[cfg(target_os = "macos")]
const BLOCKED_UNISSUED: &str = "unissued variants are not strictly controllable: no park/release primitive holds a press in core before its native issue";
#[cfg(target_os = "macos")]
const BLOCKED_CROSS_DISPLAY: &str = "cross-display interleave needs supported independent routing plus a deterministic rendezvous (per-display focus/ordering); this arm covers one owned row with every other display row pinned unchanged when present, and interleave remains not run";

/// One captured display row: its in-row managed-display identifier,
/// exact Space list, and current SID. Rows are compared ordered; the
/// staged row is additionally rejoined by UUID (see
/// [`pin_down_verdict`]) so a stale row index can never attribute the
/// staged current to the wrong display.
#[cfg(target_os = "macos")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RapidPinRow {
    pub(crate) identifier: Option<String>,
    pub(crate) spaces: Vec<u64>,
    pub(crate) current: u64,
}

/// Fresh pin captured at staging: the exact cursor point, the staged
/// display's managed UUID, and every display row (staged plus
/// inactive/other rows) in order. A rapid down is refused when any
/// part drifts (see [`pin_down_verdict`]); the pin runs inside the
/// driver's down commit path (after the blocking full/selected reads,
/// before final foreground sampling and before the down post), never
/// on the up path, so the driver's unconditional emergency key-up
/// stays unconditioned on it.
#[cfg(target_os = "macos")]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RapidPin {
    pub(crate) cursor: (f64, f64),
    /// Managed-display UUID of the staged display (row binding).
    pub(crate) staged_uuid: String,
    /// Row index at capture (evidence/`space_goto` display only; fresh
    /// verdicts rejoin by UUID, never by this index).
    pub(crate) staged_row: usize,
    /// Every display row at capture, in order.
    pub(crate) rows: Vec<RapidPinRow>,
    /// The five staged owned SIDs, in ring order.
    pub(crate) owned: Vec<u64>,
}

/// One fresh read of the pin's live counterparts: the exact cursor
/// point plus every display row from a single `sls_display_rows` read.
#[cfg(target_os = "macos")]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PinSnapshot {
    pub(crate) cursor: (f64, f64),
    pub(crate) rows: Vec<RapidPinRow>,
}

/// Which staged-current values a rapid down may start from: the exact
/// sequence start (position 1, the simulated empty-history origin) for
/// the first down, or any staged owned SID for follow-ups (the native
/// switch may or may not have landed inside the owned ring yet).
#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PinCurrentRule {
    Exact(u64),
    InOwned,
}

/// Refuse a rapid down when the fresh pin read drifted: cursor point
/// changed, the ordered display rows/identifiers reconfigured, the
/// staged row (rejoined by managed UUID, never by capture index)
/// changed, any other display row changed (spaces or current), or the
/// staged current violates `rule`. Pure; unit-tested.
#[cfg(target_os = "macos")]
pub(crate) fn pin_down_verdict(
    pin: &RapidPin,
    fresh: &PinSnapshot,
    rule: PinCurrentRule,
) -> Result<(), String> {
    if pin.owned.is_empty() || pin.owned.contains(&0) || pin.staged_row >= pin.rows.len() {
        return Err("rapid pin: captured pin is malformed (empty/zero owned scope or staged row out of range); refusing".to_owned());
    }
    if !fresh.cursor.0.is_finite() || !fresh.cursor.1.is_finite() || fresh.cursor != pin.cursor {
        return Err(format!(
            "rapid pin: cursor drifted from {:?} to {:?}; refusing rapid down (never moved here)",
            pin.cursor, fresh.cursor
        ));
    }
    rows_unchanged_verdict(pin, &fresh.rows, rule)
}

#[cfg(target_os = "macos")]
fn pin_rows_as_sls(rows: &[RapidPinRow]) -> Vec<crate::ffi::SlsDisplayRow> {
    rows.iter()
        .map(|row| crate::ffi::SlsDisplayRow {
            identifier: row.identifier.clone(),
            spaces: row.spaces.clone(),
            current: Some(row.current),
        })
        .collect()
}

/// Row half of the pin, from the one fresh `sls_display_rows` read:
/// same display count and ordered identifiers, the staged row rejoined
/// by managed UUID with spaces exact, every other row (spaces and
/// current) exact, and the staged current per `rule`.
#[cfg(target_os = "macos")]
fn rows_unchanged_verdict(
    pin: &RapidPin,
    fresh_rows: &[RapidPinRow],
    rule: PinCurrentRule,
) -> Result<(), String> {
    if fresh_rows.len() != pin.rows.len() {
        return Err(format!(
            "rapid pin: display row count changed ({} captured, {} fresh); refusing",
            pin.rows.len(),
            fresh_rows.len()
        ));
    }
    let fresh_ids: Vec<Option<&str>> = fresh_rows
        .iter()
        .map(|row| row.identifier.as_deref())
        .collect();
    let pin_ids: Vec<Option<&str>> = pin
        .rows
        .iter()
        .map(|row| row.identifier.as_deref())
        .collect();
    if fresh_ids != pin_ids {
        return Err(format!(
            "rapid pin: ordered display identifiers changed (topology reconfigured; captured {pin_ids:?}, fresh {fresh_ids:?}); refusing"
        ));
    }
    let staged_index =
        crate::topology::unique_row_for_display(&pin_rows_as_sls(fresh_rows), &pin.staged_uuid)
            .map_err(|e| format!("rapid pin: staged row rejoin refused ({e}); refusing"))?;
    let pin_staged = pin
        .rows
        .iter()
        .find(|row| row.identifier.as_deref() == Some(pin.staged_uuid.as_str()))
        .ok_or_else(|| {
            "rapid pin: captured pin has no row for the staged UUID; refusing".to_owned()
        })?;
    let fresh_staged = &fresh_rows[staged_index];
    if fresh_staged.spaces != pin_staged.spaces {
        return Err(format!(
            "rapid pin: staged row changed (captured {:?}, fresh {:?}); refusing",
            pin_staged.spaces, fresh_staged.spaces
        ));
    }
    for (index, (fresh_row, pin_row)) in fresh_rows.iter().zip(pin.rows.iter()).enumerate() {
        if index != staged_index && fresh_row != pin_row {
            return Err(format!(
                "rapid pin: another display row changed (row {index} captured {:?}/current {}, fresh {:?}/current {}); refusing",
                pin_row.spaces, pin_row.current, fresh_row.spaces, fresh_row.current
            ));
        }
    }
    let staged_current = fresh_staged.current;
    match rule {
        PinCurrentRule::Exact(want) if staged_current == want => Ok(()),
        PinCurrentRule::Exact(want) => Err(format!(
            "rapid pin: staged current {staged_current} is not the sequence-start SID {want}; refusing rapid down"
        )),
        PinCurrentRule::InOwned if pin.owned.contains(&staged_current) => Ok(()),
        PinCurrentRule::InOwned => Err(format!(
            "rapid pin: staged current {staged_current} is outside the staged owned SIDs {:?}; refusing rapid down",
            pin.owned
        )),
    }
}

/// Final-readback half of the pin: staged spaces exact with the exact
/// expected final current, and every other display row still exact.
/// Cursor state is deliberately not judged here (pointer proof remains
/// leg-teardown evidence). Pure; unit-tested.
#[cfg(target_os = "macos")]
pub(crate) fn final_rows_verdict(
    pin: &RapidPin,
    fresh_rows: &[RapidPinRow],
    expected_final_sid: u64,
) -> Result<(), String> {
    if pin.staged_row >= pin.rows.len() {
        return Err("rapid pin: captured pin staged row out of range; refusing".to_owned());
    }
    rows_unchanged_verdict(pin, fresh_rows, PinCurrentRule::Exact(expected_final_sid))
        .map_err(|e| format!("rapid final pin: {e}"))
}

impl RapidKind {
    pub(crate) fn from_chord(chord: &str) -> Option<Self> {
        Some(match chord {
            "rapid-numbered" => Self::Numbered,
            "rapid-right-x3" => Self::RightX3,
            "rapid-right-once" => Self::RightOnce,
            "rapid-previous" => Self::PreviousIssued,
            "rapid-burst13-first5" => Self::Burst13First5,
            "rapid-burst13-first4" => Self::Burst13First4,
            _ => return None,
        })
    }
    pub(crate) fn modifier(self) -> crate::config::ProbeModifier {
        use crate::config::ProbeModifier;
        match self {
            Self::RightOnce | Self::RightX3 => ProbeModifier::Ctrl,
            Self::Numbered | Self::PreviousIssued | Self::Burst13First5 | Self::Burst13First4 => {
                ProbeModifier::Meta
            }
        }
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn arm(self) -> &'static str {
        match self {
            Self::Numbered => "rapid-numbered",
            Self::RightX3 => "rapid-right-x3",
            Self::RightOnce => "rapid-right-once",
            Self::PreviousIssued => "rapid-previous",
            Self::Burst13First5 => "rapid-burst13-first5",
            Self::Burst13First4 => "rapid-burst13-first4",
        }
    }
    #[cfg(target_os = "macos")]
    fn sequence(self) -> Vec<Step> {
        use Step::{PrevToggle as P, RelNext as R, Select as S};
        let burst = |first: usize| {
            let mut steps = vec![S(first)];
            for _ in 0..4 {
                steps.extend([S(2), S(3), S(4)]);
            }
            steps
        };
        match self {
            Self::Numbered => vec![S(5), S(2), S(3), S(4)],
            Self::RightX3 => vec![R; 3],
            Self::RightOnce => vec![R],
            Self::PreviousIssued => vec![S(2), P],
            Self::Burst13First5 => burst(5),
            Self::Burst13First4 => burst(4),
        }
    }
    #[cfg(target_os = "macos")]
    fn expected_final_abstract(self) -> usize {
        matched_targets(self).last().copied().unwrap_or(1)
    }
    /// Last press posts its own switch unless a distinct converging
    /// press is superseded because the first issued destination
    /// already is the final abstract position. The one-press arm's
    /// last press is its first, so it still posts exactly once.
    #[cfg(target_os = "macos")]
    fn expect_final_post(self) -> bool {
        self != Self::Burst13First4
    }
}

/// Abstract position each press resolves to, simulated from fresh
/// start 1 with empty previous history. Intermediate positions are
/// inference; first/converging positions are record-bound by classify.
#[cfg(target_os = "macos")]
fn matched_targets(kind: RapidKind) -> Vec<usize> {
    let (mut current, mut history, mut targets) = (1usize, vec![1usize], Vec::new());
    for step in kind.sequence() {
        current = match step {
            Step::Select(p) => p,
            Step::RelNext => current + 1,
            Step::PrevToggle => history
                .iter()
                .rev()
                .find(|&&p| p != current)
                .copied()
                .unwrap_or(current),
        };
        history.push(current);
        targets.push(current);
    }
    targets
}

/// Contiguous five-Desktop range above `first_ordinal`, within the
/// Desktop-9 holder mapping. Pure; unit-tested.
#[cfg(target_os = "macos")]
pub(crate) fn plan_range(first_ordinal: usize) -> Result<std::ops::RangeInclusive<usize>, String> {
    if first_ordinal == 0 || first_ordinal + 4 > 9 {
        return Err(format!(
            "fixture-leg rapid: first owned ordinal {first_ordinal} leaves no contiguous five-Desktop ring within Desktop-9; refusing"
        ));
    }
    Ok(first_ordinal..=first_ordinal + 4)
}

/// CG id whose bounds solely contain `point`; zero/several refuse.
#[cfg(target_os = "macos")]
pub(crate) fn cursor_display_id(
    point: (f64, f64),
    displays: &[crate::topology::DisplayGeometry],
) -> Option<u32> {
    let (x, y) = point;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let mut found = None;
    for d in displays {
        let Some(b) = &d.cg_bounds else { continue };
        if b.w > 0.0
            && b.h > 0.0
            && b.x.is_finite()
            && b.y.is_finite()
            && x >= b.x
            && x < b.x + b.w
            && y >= b.y
            && y < b.y + b.h
        {
            if found.is_some() {
                return None;
            }
            found = Some(d.cg_id);
        }
    }
    found
}

/// Actual driver chords for a ring at `base_ordinal`. Pure; unit-tested.
#[cfg(target_os = "macos")]
pub(crate) fn actual_chords(kind: RapidKind, base: usize) -> Result<Vec<String>, String> {
    plan_range(base)?;
    Ok(kind
        .sequence()
        .iter()
        .map(|s| match s {
            Step::Select(p) => format!("select-{}", base + p - 1),
            Step::RelNext => "rel-next".to_owned(),
            Step::PrevToggle => "prev-toggle".to_owned(),
        })
        .collect())
}

#[cfg(target_os = "macos")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TraceRecord {
    pub(crate) op: String,
    pub(crate) event: String,
    pub(crate) us: u64,
    pub(crate) out: Option<String>,
    pub(crate) target: Option<u64>,
    pub(crate) outcome: Option<String>,
    pub(crate) input_us: Option<u64>,
}

#[cfg(target_os = "macos")]
const TRACE_EVENTS: [&str; 5] = [
    "core-select-ack",
    "issue",
    "post",
    "arrival-verified",
    "stale-refusal",
];

/// Parse rapid-relevant records over complete lines only; a trailing
/// partial line is never a record. Pure; unit-tested.
#[cfg(target_os = "macos")]
pub(crate) fn parse_trace(text: &str) -> Vec<TraceRecord> {
    use crate::fixture_shared::{complete_lines, field_value};
    complete_lines(text)
        .filter(|line| field_value(line, "stage") == Some("mc-presentation"))
        .filter_map(|line| {
            let (op, event, us) = (
                field_value(line, "op")?,
                field_value(line, "event")?,
                field_value(line, "us")?.parse::<u64>().ok()?,
            );
            TRACE_EVENTS.contains(&event).then(|| TraceRecord {
                op: op.to_owned(),
                event: event.to_owned(),
                us,
                out: field_value(line, "out").map(str::to_owned),
                target: field_value(line, "target").and_then(|v| v.parse().ok()),
                outcome: field_value(line, "outcome").map(str::to_owned),
                input_us: field_value(line, "input_us").and_then(|v| v.parse().ok()),
            })
        })
        .collect()
}

/// Armed numbered ordinals on one product readiness line. Pure.
#[cfg(target_os = "macos")]
pub(crate) fn readiness_ordinals(line: &str) -> Option<Vec<u8>> {
    line.contains(crate::workspace_select::FIXTURE_SELECT_READINESS_PREFIX)
        .then(|| {
            line.split_whitespace()
                .filter_map(|t| t.strip_prefix("ordinal="))
                .filter_map(|v| v.parse().ok())
                .collect()
        })
}

#[cfg(target_os = "macos")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Classification {
    pub(crate) outcome: &'static str,
    pub(crate) reason: String,
    pub(crate) stale_refusals: usize,
    pub(crate) wasted_posts: usize,
    pub(crate) ack_ops: Vec<String>,
    pub(crate) dispatch_per_target: Vec<usize>,
    pub(crate) ack_to_issue_us: Option<u64>,
    pub(crate) issue_to_arrival_us: Option<u64>,
    pub(crate) last_ack_to_issue_us: Option<u64>,
    pub(crate) last_issue_to_arrival_us: Option<u64>,
    pub(crate) intermediate_post_ops: Vec<String>,
}

/// Classify one measured sequence against the exact `(op, out)` records
/// plus the independent final readback. Pure; unit-tested.
#[cfg(target_os = "macos")]
pub(crate) fn classify(
    kind: RapidKind,
    records: &[TraceRecord],
    ring: &[u64],
    expected_out: &str,
    pinned_row: &[u64],
    final_read: Option<(u64, &[u64])>,
) -> Classification {
    const TIMING: &str = "stimulus-not-established";
    let targets = matched_targets(kind);
    let sid = |pos: usize| ring.get(pos - 1).copied().unwrap_or(0);
    let (first_sid, final_sid) = (sid(targets[0]), sid(*targets.last().unwrap()));
    let exact = |event: &str, op: &str| {
        records
            .iter()
            .filter(|r| r.event == event && r.op == op && r.out.as_deref() == Some(expected_out))
            .collect::<Vec<_>>()
    };
    let genuine = |op: &str, target: u64| {
        exact("arrival-verified", op)
            .into_iter()
            .filter(|r| r.target == Some(target) && r.outcome.as_deref() == Some("arrived"))
            .collect::<Vec<_>>()
    };
    let wrong_arrived = |op: &str, target: u64| {
        exact("arrival-verified", op)
            .iter()
            .any(|r| r.target != Some(target) && r.outcome.as_deref() == Some("arrived"))
    };
    let acks: Vec<&TraceRecord> = records
        .iter()
        .filter(|r| r.event == "core-select-ack")
        .collect();
    let ack_ops: Vec<String> = acks.iter().map(|a| a.op.clone()).collect();
    let posts: Vec<&TraceRecord> = records.iter().filter(|r| r.event == "post").collect();
    let post_count = |op: &str| posts.iter().filter(|p| p.op == op).count();
    let first_op = ack_ops.first().map(String::as_str).unwrap_or_default();
    let last_op = ack_ops.last().map(String::as_str).unwrap_or_default();
    let intermediate: Vec<String> = if ack_ops.len() > 2 {
        ack_ops[1..ack_ops.len() - 1].to_vec()
    } else {
        Vec::new()
    };
    let intermediate_post_ops: Vec<String> = intermediate
        .iter()
        .filter(|op| post_count(op) > 0)
        .cloned()
        .collect();
    let issues_first = exact("issue", first_op);
    let issues_last = exact("issue", last_op);
    let first_arrived = genuine(first_op, first_sid);
    let last_arrived = genuine(last_op, final_sid);
    let span = |a: Option<u64>, b: Option<u64>| match (a, b) {
        (Some(a), Some(b)) => b.checked_sub(a),
        _ => None,
    };
    let stale_total = records
        .iter()
        .filter(|r| r.event == "stale-refusal")
        .count();
    let verdict = Classification {
        outcome: TIMING,
        reason: String::new(),
        stale_refusals: stale_total,
        wasted_posts: intermediate_post_ops.iter().map(|op| post_count(op)).sum(),
        ack_ops: ack_ops.clone(),
        dispatch_per_target: ring
            .iter()
            .map(|s| posts.iter().filter(|p| p.target == Some(*s)).count())
            .collect(),
        ack_to_issue_us: span(
            acks.first().map(|a| a.us),
            issues_first.first().map(|r| r.us),
        ),
        issue_to_arrival_us: span(
            issues_first.first().map(|r| r.us),
            first_arrived.first().map(|r| r.us),
        ),
        last_ack_to_issue_us: span(acks.last().map(|a| a.us), issues_last.first().map(|r| r.us)),
        last_issue_to_arrival_us: span(
            issues_last.first().map(|r| r.us),
            last_arrived.first().map(|r| r.us),
        ),
        intermediate_post_ops: intermediate_post_ops.clone(),
    };
    fn finish(mut v: Classification, outcome: &'static str, reason: String) -> Classification {
        v.outcome = outcome;
        v.reason = reason;
        v
    }
    // Timing establishment: ordered-unique acks, exactly one first
    // issue and one genuine first arrival, strict ack < issue <
    // arrival, every follow-up ack inside that window.
    if ring.len() != 5 || ack_ops.len() != kind.sequence().len() {
        return finish(
            verdict,
            TIMING,
            format!(
                "core executed {} of {} presses (acks {ack_ops:?})",
                ack_ops.len(),
                kind.sequence().len()
            ),
        );
    }
    if ack_ops
        .iter()
        .collect::<std::collections::HashSet<_>>()
        .len()
        != ack_ops.len()
        || acks.windows(2).any(|w| w[1].us <= w[0].us)
    {
        return finish(
            verdict,
            TIMING,
            format!("core acknowledgements not ordered-unique by op/stamp (acks {ack_ops:?})"),
        );
    }
    if issues_first.len() != 1 {
        return finish(
            verdict,
            TIMING,
            format!(
                "matching unique first issue count {}; issued stimulus not established",
                issues_first.len()
            ),
        );
    }
    if wrong_arrived(first_op, first_sid) {
        return finish(
            verdict,
            "mismatch",
            format!("first verified arrival named a wrong target (expected SID {first_sid})"),
        );
    }
    if first_arrived.len() != 1 {
        return finish(
            verdict,
            TIMING,
            format!(
                "genuine first arrival count {}; stimulus not established",
                first_arrived.len()
            ),
        );
    }
    let (issue1, arrival1) = (issues_first[0], first_arrived[0]);
    if !(acks[0].us < issue1.us && issue1.us < arrival1.us)
        || acks[1..]
            .iter()
            .any(|a| a.us <= issue1.us || a.us >= arrival1.us)
    {
        return finish(verdict, TIMING, "follow-up acknowledgement outside the (first issue, first verified arrival) window; before-arrival stimulus not established".to_owned());
    }
    // Stimulus established: converging issue, stale and wasted dispatch
    // deviations are mismatches, never not-established. In a single-hop
    // calibration the first and last op are the same, not two issues.
    let want_last = usize::from(kind.expect_final_post());
    if issues_last.len() != want_last {
        return finish(
            verdict,
            "mismatch",
            format!(
                "converging issue count {}; expected {want_last}",
                issues_last.len()
            ),
        );
    }
    if first_op != last_op
        && issues_last
            .first()
            .is_some_and(|issue| issue.us <= arrival1.us)
    {
        return finish(verdict, "mismatch", "converging issue at/before the verified predecessor arrival; exactly one after required".to_owned());
    }
    if let Some(op) = intermediate
        .iter()
        .find(|op| !exact("issue", op).is_empty())
    {
        return finish(
            verdict,
            "mismatch",
            format!("intermediate operation {op} issued despite supersession"),
        );
    }
    // One native dispatch audit over every post in the span.
    for post in &posts {
        if post.out.as_deref() != Some(expected_out)
            || !ack_ops.contains(&post.op)
            || !post.target.is_some_and(|t| ring.contains(&t))
        {
            return finish(
                verdict,
                "mismatch",
                format!(
                    "post by {} out={:?} target={:?} violates exact output/joined-op/ring audit",
                    post.op, post.out, post.target
                ),
            );
        }
    }
    if !intermediate_post_ops.is_empty() {
        return finish(
            verdict,
            "mismatch",
            format!(
                "intermediate operation(s) {intermediate_post_ops:?} posted despite supersession (wasted)"
            ),
        );
    }
    let got_last = post_count(last_op);
    if post_count(first_op) != 1 || got_last != want_last {
        return finish(
            verdict,
            "mismatch",
            format!(
                "dispatch counts initial={} converging={} (required 1/{want_last})",
                post_count(first_op),
                got_last
            ),
        );
    }
    let target_of = |op: &str| posts.iter().find(|p| p.op == op).and_then(|p| p.target);
    if target_of(first_op) != Some(first_sid)
        || (kind.expect_final_post() && target_of(last_op) != Some(final_sid))
    {
        return finish(
            verdict,
            "mismatch",
            format!(
                "dispatch targets initial={:?} converging={:?} (required {first_sid}/{final_sid})",
                target_of(first_op),
                target_of(last_op)
            ),
        );
    }
    if wrong_arrived(last_op, final_sid)
        || last_arrived.len() != want_last
        || issues_last
            .first()
            .zip(last_arrived.first())
            .is_some_and(|(issue, arrival)| arrival.us <= issue.us)
    {
        return finish(
            verdict,
            "mismatch",
            "converging arrival did not match the expected native issue and target".to_owned(),
        );
    }
    if verdict.stale_refusals > 0 {
        return finish(
            verdict,
            "mismatch",
            format!("{stale_total} stale refusal(s); zero required"),
        );
    }
    match final_read {
        None => finish(verdict, TIMING, "independent final current unreadable; match not established".to_owned()),
        Some((_, row)) if row != pinned_row => finish(verdict, "mismatch", format!("independent row {row:?} != pinned row {pinned_row:?}")),
        Some((current, _)) if current != final_sid => finish(verdict, "mismatch", format!("independent final current SID {current} != expected final SID {final_sid}")),
        Some(_) => finish(verdict, "match", "timed stimulus established; exact dispatch, no stale/wasted; independent final current and pinned row match".to_owned()),
    }
}

#[cfg(target_os = "macos")]
mod live {
    use super::*;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};

    use crate::fixture_leg::{FOCUS_SETTLE_MS, settle_hold};
    use crate::fixture_owned_space::{PostOnlyOwnedSpace, establish_post_only_owned_space_on};
    use crate::fixture_post::{FixtureDriver, LiveTransport};
    use crate::fixture_shared::{check_interrupted, complete_lines, complete_span, read_stderr};
    use crate::live_leg::{LiveLeg, LiveLegTransport};
    use crate::space_probe::NativeSpaces;

    const ISSUE_WAIT_MS: u64 = 10_000;
    /// First-issue observation poll interval. The prior proof's
    /// issue→arrival window was ~56 ms; a 25 ms poll could consume
    /// nearly half of it before follow-ups post, destroying the rapid
    /// stimulus. 5 ms keeps observation loss under a tenth of that
    /// window. Same deadline, same oracle — only the sampling cadence
    /// tightens.
    const FIRST_ISSUE_POLL_MS: u64 = 5;
    const SETTLE_WAIT_MS: u64 = 20_000;

    pub(crate) struct RapidSetup {
        kind: RapidKind,
        sids: Vec<u64>,
        ordinals: Vec<usize>,
        starting_sid: u64,
        staged_cg_id: u32,
        staged_uuid: String,
        staged_row: usize,
        expected_out: String,
        pinned_row: Vec<u64>,
        pin: RapidPin,
        first_evidence: PostOnlyOwnedSpace,
        chords: Vec<String>,
        expected_final_sid: u64,
        membership: Option<Value>,
        calibration: Option<Value>,
    }

    impl RapidSetup {
        pub(crate) fn sids(&self) -> &[u64] {
            &self.sids
        }
        pub(crate) fn starting_sid(&self) -> u64 {
            self.starting_sid
        }
        pub(crate) fn first_chord(&self) -> &str {
            &self.chords[0]
        }
        pub(crate) fn first_evidence(&self) -> PostOnlyOwnedSpace {
            self.first_evidence.clone()
        }
        pub(crate) fn is_right_once(&self) -> bool {
            self.kind == RapidKind::RightOnce
        }
        /// Record the latest qualified exact-WID membership read (the leg
        /// calls this only after the covering poll succeeds; the mode is
        /// recomputed from the same pure verdict, never assumed).
        pub(crate) fn note_membership(&mut self, wid: u32, observed: &[u64]) {
            let (mode, qualification) = match crate::fixture_owned_space::membership_cover(
                observed, &self.sids,
            ) {
                Ok(cover) => (
                    cover.token(),
                    if cover == crate::fixture_owned_space::MembershipCover::UnhomedUnknownHome {
                        "unhomed (unknown home): no singleton; this read alone proves no coverage — coverage is proven independently by calibration foreground probes"
                    } else {
                        "explicit membership names every owned SID"
                    },
                ),
                Err(_) => (
                    "unqualified",
                    "membership did not qualify; refusing reliance",
                ),
            };
            self.membership = Some(json!({
                "wid": wid, "spaces": observed, "mode": mode,
                "qualification": qualification,
            }));
        }
        fn membership_evidence(&self) -> Value {
            self.membership.clone().unwrap_or(Value::Null)
        }
        pub(crate) fn attach_calibration(&mut self, report: Value) {
            self.calibration = Some(report);
        }
        fn calibration_evidence(&self) -> Value {
            self.calibration.clone().unwrap_or(Value::Null)
        }
        fn pin_evidence(&self) -> Value {
            json!({
                "cursor": self.pin.cursor, "staged_uuid": self.pin.staged_uuid,
                "staged_row_at_capture": self.pin.staged_row, "owned_sids": self.pin.owned,
                "rows": self.pin.rows.iter().map(|row| json!({"identifier": row.identifier, "spaces": row.spaces, "current": row.current})).collect::<Vec<_>>(),
                "checked_before_each_down": "inside the driver down commit path, after blocking full/selected reads and before final foreground sampling; one sls_display_rows read per check, staged row rejoined by UUID",
                "emergency_key_up": "unconditioned: the pin never runs on the up path or while a key is held; the driver bypass release never consults it",
            })
        }
        fn evidence(&self) -> Value {
            json!({"created_sids": self.sids, "ordinals": self.ordinals,
                "starting_sid": self.starting_sid, "cg_id": self.staged_cg_id,
                "uuid": self.staged_uuid, "out": self.expected_out,
                "first_append": self.first_evidence.evidence()})
        }
    }

    fn fresh_row(leg: &mut LiveLeg<LiveLegTransport>) -> Result<(Vec<u64>, u64), (i32, String)> {
        let top = leg
            .transport_mut()
            .space_snapshot()
            .map_err(|e| (1, format!("fixture-leg rapid: fresh row unreadable ({e})")))?;
        let row = top
            .displays
            .first()
            .ok_or_else(|| (1, "fixture-leg rapid: fresh row has no display".to_owned()))?;
        Ok((row.spaces.clone(), row.current))
    }

    fn append_one(leg: &mut LiveLeg<LiveLegTransport>) -> Result<u64, (i32, String)> {
        let created = leg
            .transport_mut()
            .space_create(0)
            .map_err(|e| (1, format!("fixture-leg rapid: owned append refused ({e})")))?;
        leg.note_owned_space(0, created.sid);
        if let Some(s) = created.mc.shortfall_text("rapid owned append create") {
            return Err((1, s));
        }
        leg.transport_mut()
            .space_require_empty(created.sid)
            .map_err(|e| {
                (
                    1,
                    format!(
                        "fixture-leg rapid: appended Space {} not empty ({e})",
                        created.sid
                    ),
                )
            })?;
        Ok(created.sid)
    }

    /// Cursor pin, capacity check, shared establishment (first ring
    /// SID + proved return), four more appends, exact row verification.
    pub(crate) fn stage(
        leg: &mut LiveLeg<LiveLegTransport>,
        kind: RapidKind,
    ) -> Result<RapidSetup, (i32, String)> {
        let refuse =
            |stage: &str, error: String| (1, json!({"stage": stage, "error": error}).to_string());
        let pointer = crate::synth::cursor_position().ok_or_else(|| {
            refuse(
                "rapid-cursor-pin",
                "cursor position unreadable; refusing".to_owned(),
            )
        })?;
        leg.require_unchanged_pointer(pointer);
        let screens = crate::ffi::ns_display_snapshot().map_err(|e| {
            (
                1,
                format!("fixture-leg rapid: display snapshot unreadable ({e})"),
            )
        })?;
        let rows = crate::ffi::sls_display_rows().map_err(|e| {
            (
                1,
                format!("fixture-leg rapid: display rows unreadable ({e})"),
            )
        })?;
        let targets = crate::fixture_presentation::join_targets(&rows, &screens)
            .map_err(|e| (1, format!("fixture-leg rapid: display pin refused ({e})")))?;
        let staged = targets.iter().find(|t| t.row == 0).ok_or_else(|| {
            (
                1,
                "fixture-leg rapid: staged display row 0 absent".to_owned(),
            )
        })?;
        if cursor_display_id(pointer, &crate::topology::join_displays(&screens))
            != Some(staged.cg_id)
        {
            return Err(refuse(
                "rapid-cursor-pin",
                format!(
                    "cursor not on staged display cg {}; refusing (never moved here)",
                    staged.cg_id
                ),
            ));
        }
        let (spaces_before, _) = fresh_row(leg)?;
        let base = spaces_before.len() + 1;
        let range = plan_range(base).map_err(|e| (1, e))?;
        let established = establish_post_only_owned_space_on(leg, 0)?;
        let (first_evidence, first_sid, starting_sid) = (
            established.evidence,
            established.sid,
            established.starting_sid,
        );
        let mut sids = vec![first_sid];
        for _ in 1..5 {
            sids.push(append_one(leg).map_err(|(c, m)| {
                (c, json!({"stage": "rapid-stage", "error": m, "first_append": first_evidence.evidence()}).to_string())
            })?);
        }
        let mut expected_row = spaces_before.clone();
        expected_row.extend_from_slice(&sids);
        let (after, current) = fresh_row(leg)?;
        if after != expected_row || current != first_sid {
            return Err((1, json!({"stage": "rapid-stage", "error": format!("row/current mismatch after staging (row {after:?}, current {current})"), "first_append": first_evidence.evidence()}).to_string()));
        }
        // Capture the fresh pin over every display row (staged row plus
        // inactive/other rows) from one `sls_display_rows` read,
        // independently of the row-0 snapshot read above: the staged
        // row is rejoined by managed UUID and must read back exact
        // here too, and every other row is pinned as captured now.
        let capture_rows = crate::ffi::sls_display_rows().map_err(|e| {
            (
                1,
                format!("fixture-leg rapid: pin display rows unreadable ({e})"),
            )
        })?;
        let pin_rows = pin_rows_from_sls(&capture_rows).map_err(|e| {
            (
                1,
                json!({"stage": "rapid-stage", "error": e, "first_append": first_evidence.evidence()}).to_string(),
            )
        })?;
        let staged_row = staged.row;
        let rejoined = crate::topology::unique_row_for_display(&capture_rows, &staged.uuid)
            .map_err(|e| {
                (
                    1,
                    json!({"stage": "rapid-stage", "error": format!("pin capture staged-row rejoin refused ({e})"), "first_append": first_evidence.evidence()}).to_string(),
                )
            })?;
        if rejoined != staged_row {
            return Err((1, json!({"stage": "rapid-stage", "error": format!("pin capture UUID rejoin {rejoined} disagrees with staged row {staged_row}; refusing"), "first_append": first_evidence.evidence()}).to_string()));
        }
        match pin_rows.get(staged_row) {
            Some(row) if row.spaces == expected_row && row.current == first_sid => {}
            other => {
                return Err((1, json!({"stage": "rapid-stage", "error": format!("pin capture mismatch for staged row {staged_row} (other {other:?})"), "first_append": first_evidence.evidence()}).to_string()));
            }
        }
        if pin_rows.len() != targets.len() {
            return Err((1, json!({"stage": "rapid-stage", "error": format!("pin capture holds {} rows for {} joined displays; refusing", pin_rows.len(), targets.len()), "first_append": first_evidence.evidence()}).to_string()));
        }
        let pin = RapidPin {
            cursor: pointer,
            staged_uuid: staged.uuid.clone(),
            staged_row,
            rows: pin_rows,
            owned: sids.clone(),
        };
        let chords = actual_chords(kind, base).map_err(|e| (1, e))?;
        Ok(RapidSetup {
            expected_final_sid: sids[kind.expected_final_abstract() - 1],
            kind,
            sids,
            ordinals: range.collect(),
            starting_sid,
            staged_cg_id: staged.cg_id,
            staged_uuid: staged.uuid.clone(),
            staged_row,
            expected_out: crate::topology::output_key(staged.cg_id),
            pinned_row: after,
            pin,
            first_evidence,
            chords,
            membership: None,
            calibration: None,
        })
    }

    fn span_records(log: &Path, from: u64) -> Vec<TraceRecord> {
        read_stderr(log)
            .ok()
            .and_then(|raw| complete_span(&raw, from).ok().map(|(s, _)| parse_trace(s)))
            .unwrap_or_default()
    }

    fn await_first_issue(log: &Path, from: u64, out: &str) -> Result<(), (i32, String)> {
        let deadline = Instant::now() + Duration::from_millis(ISSUE_WAIT_MS);
        loop {
            check_interrupted().map_err(|e| {
                (
                    1,
                    format!("fixture-leg rapid: interrupted awaiting first issue ({e})"),
                )
            })?;
            let records = span_records(log, from);
            if let Some(ack) = records
                .iter()
                .find(|record| record.event == "core-select-ack")
                && records.iter().any(|record| {
                    record.event == "issue"
                        && record.op == ack.op
                        && record.out.as_deref() == Some(out)
                })
            {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err((
                    1,
                    format!(
                        "fixture-leg rapid: no issue on exact output {out} within {ISSUE_WAIT_MS}ms; refusing follow-ups"
                    ),
                ));
            }
            std::thread::sleep(Duration::from_millis(FIRST_ISSUE_POLL_MS));
        }
    }

    /// Readiness without settings: chords resolve, numbered ordinals
    /// armed in the current Compatible catalogue and confirmed on the
    /// running product's actual readiness line.
    fn readiness(
        log: &Path,
        chords: &[String],
        modifier: crate::config::ProbeModifier,
    ) -> Result<Value, (i32, String)> {
        for chord in chords {
            if crate::fixture_post::resolve_fixture_chord(chord).is_none()
                && crate::fixture_post::resolve_fixture_bound(chord).is_none()
            {
                return Err((
                    1,
                    format!(
                        "fixture-leg rapid: chord {chord} unresolved in current catalogue; refusing before posting"
                    ),
                ));
            }
        }
        let needed: Vec<u8> = chords
            .iter()
            .filter_map(|c| c.strip_prefix("select-"))
            .filter_map(|d| d.parse().ok())
            .collect();
        let local = crate::workspace_select::numbered_select_ordinals(
            &crate::input_policy::effective_bindings(
                crate::input_policy::InputPreset::Compatible,
                modifier,
                &crate::tile::product_catalogue(),
            ),
        );
        let raw = read_stderr(log).map_err(|e| (1, e))?;
        let Some((line_text, armed)) =
            complete_lines(&raw).find_map(|l| readiness_ordinals(l).map(|a| (l.to_owned(), a)))
        else {
            return Err((
                1,
                "fixture-leg rapid: product readiness line absent; refusing before posting"
                    .to_owned(),
            ));
        };
        let missing = |pool: &[u8]| {
            needed
                .iter()
                .copied()
                .filter(|n| !pool.contains(n))
                .collect::<Vec<_>>()
        };
        let (ml, mp) = (missing(&local), missing(&armed));
        if !ml.is_empty() || !mp.is_empty() {
            return Err((
                1,
                format!(
                    "fixture-leg rapid: numbered readiness gap (local {ml:?}, product {mp:?}); refusing before posting"
                ),
            ));
        }
        Ok(
            json!({"needed": needed, "catalogue_local": local, "product_armed": armed, "product_line": line_text}),
        )
    }

    fn final_readback(leg: &mut LiveLeg<LiveLegTransport>) -> Option<(u64, Vec<u64>)> {
        let top = leg.transport_mut().space_snapshot().ok()?;
        let row = top.displays.first()?;
        Some((row.current, row.spaces.clone()))
    }

    /// Convert one `sls_display_rows` read into pin rows. A row whose
    /// current is unknown refuses the whole read: the pin never guesses
    /// a current.
    fn pin_rows_from_sls(rows: &[crate::ffi::SlsDisplayRow]) -> Result<Vec<RapidPinRow>, String> {
        rows.iter()
            .map(|row| {
                let current = row.current.ok_or_else(|| {
                    "rapid pin: display row current unknown; refusing pin read".to_owned()
                })?;
                Ok(RapidPinRow {
                    identifier: row.identifier.clone(),
                    spaces: row.spaces.clone(),
                    current,
                })
            })
            .collect()
    }

    /// Every display row from one fresh `sls_display_rows` read (the
    /// independent counterpart of the captured pin; no second topology
    /// read).
    fn fresh_pin_rows() -> Result<Vec<RapidPinRow>, String> {
        let rows = crate::ffi::sls_display_rows()
            .map_err(|e| format!("fresh display rows unreadable ({e})"))?;
        pin_rows_from_sls(&rows)
    }

    /// One fresh pin read: exact cursor point plus every display row
    /// from a single `sls_display_rows` read.
    fn fresh_pin_snapshot() -> Result<PinSnapshot, String> {
        let cursor = crate::synth::cursor_position()
            .ok_or_else(|| "cursor position unreadable".to_owned())?;
        Ok(PinSnapshot {
            cursor,
            rows: fresh_pin_rows()?,
        })
    }

    /// Fresh pin check for calibration and the driver's down commit.
    fn require_pin(pin: &RapidPin, rule: PinCurrentRule) -> Result<(), String> {
        let fresh = fresh_pin_snapshot()?;
        pin_down_verdict(pin, &fresh, rule)
    }

    /// `rapid-right-once` calibration, before any product launch: focus
    /// the exact all-desktops window once, then on every owned Desktop
    /// (reached by the existing guarded `space_goto`) prove native
    /// foreground without refocusing — full/selected/frontmost-commit
    /// via the driver, an onscreen CG read for the exact `(pid, wid)`,
    /// and the covering membership read for that same WID recorded as
    /// evidence only (never as foreground). Returns to owned position
    /// 1 by `space_goto` and re-reads the pin there, so the fresh
    /// product launch that follows starts with unchanged Previous
    /// history (controller gotos are not product selects). Every wait
    /// is bounded by the reused primitives (focus agreement, goto
    /// budget, pin reads); nothing here polls or retries a proof.
    pub(crate) fn calibrate_right_once(
        leg: &mut LiveLeg<LiveLegTransport>,
        driver: &FixtureDriver<'_, LiveTransport>,
        setup: &RapidSetup,
        joined: &[(String, u32)],
        fixture_pid: u32,
    ) -> Result<Value, (i32, String)> {
        let refuse = |error: String| {
            (
                1,
                json!({"arm": setup.kind.arm(), "stage": "rapid-right-once-calibration", "error": error})
                    .to_string(),
            )
        };
        if !setup.is_right_once() {
            return Err(refuse(
                "calibration runs only for rapid-right-once; refusing".to_owned(),
            ));
        }
        if joined.len() != 1 {
            return Err(refuse(format!(
                "calibration joins exactly one owned window, got {}",
                joined.len()
            )));
        }
        let (caller, wid) = &joined[0];
        let first_sid = setup.sids[0];
        require_pin(&setup.pin, PinCurrentRule::Exact(first_sid)).map_err(|e| {
            refuse(format!(
                "calibration start pin refused before focus ({e}); refusing"
            ))
        })?;
        let focus_report: Value = {
            let raw = driver
                .focus(caller, *wid)
                .map_err(|e| refuse(format!("calibration focus refused ({})", e.1)))?;
            serde_json::from_str(&raw).unwrap_or(Value::Null)
        };
        settle_hold(FOCUS_SETTLE_MS).map_err(|e| refuse(e.1))?;
        let mut probes = Vec::new();
        for (index, sid) in setup.sids.iter().copied().enumerate() {
            let route = if index == 0 {
                "already-current"
            } else {
                let mc = leg
                    .transport_mut()
                    .space_goto(setup.staged_row, sid)
                    .map_err(|e| {
                        refuse(format!(
                            "guarded space_goto to owned Desktop {} (SID {sid}) refused ({e})",
                            index + 1
                        ))
                    })?;
                if let Some(shortfall) = mc.shortfall_text("right-once calibration goto") {
                    return Err(refuse(shortfall));
                }
                "space_goto"
            };
            require_pin(&setup.pin, PinCurrentRule::Exact(sid)).map_err(|e| {
                refuse(format!(
                    "pin refused on owned Desktop {} (SID {sid}) by {route} ({e})",
                    index + 1
                ))
            })?;
            let observed = crate::ffi::sls_spaces_for_window(*wid).map_err(|e| {
                refuse(format!(
                    "membership unreadable on owned Desktop {} (SID {sid}) ({e})",
                    index + 1
                ))
            })?;
            let cover = crate::fixture_owned_space::membership_cover(&observed, &setup.sids)
                .map_err(|e| {
                    refuse(format!(
                        "membership does not cover the owned SIDs on owned Desktop {} (SID {sid}) ({e})",
                        index + 1
                    ))
                })?;
            let cg = crate::ffi::cg_window_list_basic().map_err(|e| {
                refuse(format!(
                    "CG inventory unreadable on owned Desktop {} (SID {sid}) ({e})",
                    index + 1
                ))
            })?;
            let entry = cg.iter().find(|window| window.wid == *wid);
            match entry {
                Some(entry) if entry.pid == fixture_pid && entry.onscreen => {}
                other => {
                    return Err(refuse(format!(
                        "exact window is not the onscreen CG window of fixture pid {fixture_pid} on owned Desktop {} (SID {sid}) (observed {})",
                        index + 1,
                        match other {
                            Some(entry) => format!("pid {} onscreen {}", entry.pid, entry.onscreen),
                            None => "absent".to_owned(),
                        }
                    )));
                }
            }
            let qualified = driver.qualify_foreground(caller, *wid).map_err(|e| {
                refuse(format!(
                    "native foreground not qualified on owned Desktop {} (SID {sid}) without refocus ({})",
                    index + 1,
                    e.1
                ))
            })?;
            probes.push(json!({
                "ordinal": index + 1, "sid": sid, "route": route,
                "membership": {"spaces": observed, "mode": cover.token()},
                "onscreen": true,
                "foreground": serde_json::from_str::<Value>(&qualified).unwrap_or(Value::Null),
            }));
        }
        let mc = leg
            .transport_mut()
            .space_goto(setup.staged_row, first_sid)
            .map_err(|e| {
                refuse(format!(
                    "guarded space_goto return to owned position 1 (SID {first_sid}) refused ({e})"
                ))
            })?;
        if let Some(shortfall) = mc.shortfall_text("right-once calibration return") {
            return Err(refuse(shortfall));
        }
        require_pin(&setup.pin, PinCurrentRule::Exact(first_sid)).map_err(|e| {
            refuse(format!(
                "pin refused after return to owned position 1 ({e}); refusing before product launch"
            ))
        })?;
        Ok(json!({
            "arm": setup.kind.arm(), "focus_count": 1, "focus_report": focus_report,
            "probes": probes, "returned_to_position_1_sid": first_sid,
            "previous_history": "fresh product launch follows this return; controller space_goto visits are not product selects and do not enter product Previous history",
            "note": "foreground qualified on every owned Desktop with no refocus between probes; membership recorded per Desktop but never used as foreground evidence; probes are single-shot (no retry, no poll)",
        }))
    }

    /// Focus once, readiness, first post, one exact issue wait,
    /// back-to-back follow-ups, stability-sampled settle (diagnostic
    /// only, deadline-bound on every path), classify. Refusals stop
    /// without retry. The fresh pin runs inside the driver's down
    /// commit path — after blocking full/selected reads, before final
    /// foreground sampling and before the down post, never on the up
    /// path — so it never conditions the emergency key-up.
    pub(crate) fn run(
        leg: &mut LiveLeg<LiveLegTransport>,
        driver: &FixtureDriver<'_, LiveTransport>,
        setup: &RapidSetup,
        joined: &[(String, u32)],
        product_dir: &Path,
        modifier: crate::config::ProbeModifier,
    ) -> Result<Value, (i32, String)> {
        let log = product_dir.join("stderr.log");
        let refuse = |error: String| {
            (1, json!({"arm": setup.kind.arm(), "stage": "rapid", "error": error, "product_log": log.display().to_string()}).to_string())
        };
        if joined.len() != 1 {
            return Err(refuse(format!(
                "rapid arm joins exactly one owned window, got {}",
                joined.len()
            )));
        }
        let (caller, wid) = &joined[0];
        let (mut focus_report, mut ready, mut posts, mut post_errors, mut failure) = (
            None::<Value>,
            None::<Value>,
            Vec::with_capacity(setup.chords.len()),
            Vec::<String>::new(),
            None::<(i32, String)>,
        );
        let mut trace_from = crate::fixture_burst::trace_offset(&log);
        'drive: {
            match driver.focus(caller, *wid) {
                Ok(raw) => {
                    focus_report = serde_json::from_str(&raw).ok();
                    if let Err(e) = settle_hold(FOCUS_SETTLE_MS) {
                        failure = Some(e);
                        break 'drive;
                    }
                }
                Err(e) => {
                    failure = Some(e);
                    break 'drive;
                }
            }
            trace_from = crate::fixture_burst::trace_offset(&log);
            ready = match readiness(&log, &setup.chords, modifier) {
                Ok(v) => Some(v),
                Err(e) => {
                    failure = Some(e);
                    break 'drive;
                }
            };
            let post_at = |index: usize,
                           posts: &mut Vec<crate::fixture_post::FixturePostReport>,
                           errors: &mut Vec<String>|
             -> Result<(), (i32, String)> {
                if check_interrupted().is_err() {
                    return Err((
                        1,
                        "fixture-leg rapid: interrupted before a post; restoring".to_owned(),
                    ));
                }
                // Follow-up presses may run on either side of the first
                // arrival, but never outside the owned Desktop ring.
                let rule = if index == 0 {
                    PinCurrentRule::Exact(setup.sids[0])
                } else {
                    PinCurrentRule::InOwned
                };
                match driver.post_pinned(caller, *wid, &setup.chords[index], modifier, &|| {
                    require_pin(&setup.pin, rule)
                }) {
                    Ok(report) => {
                        posts.push(report);
                        Ok(())
                    }
                    Err(e) => {
                        errors.push(format!("{}: {}", setup.chords[index], e.1));
                        Err(e)
                    }
                }
            };
            if let Err(e) = post_at(0, &mut posts, &mut post_errors) {
                failure = Some(e);
                break 'drive;
            }
            if let Err(e) = await_first_issue(&log, trace_from, &setup.expected_out) {
                failure = Some(e);
                break 'drive;
            }
            for index in 1..setup.chords.len() {
                if let Err(e) = post_at(index, &mut posts, &mut post_errors) {
                    failure = Some(e);
                    break 'drive;
                }
            }
            let deadline = Instant::now() + Duration::from_millis(SETTLE_WAIT_MS);
            let mut stable: Option<(usize, u64)> = None;
            loop {
                if check_interrupted().is_err() {
                    failure = Some((
                        1,
                        "fixture-leg rapid: interrupted during settle; restoring".to_owned(),
                    ));
                    break 'drive;
                }
                let records_now = span_records(&log, trace_from);
                let settled = final_readback(leg)
                    .is_some_and(|(c, _)| c == setup.expected_final_sid)
                    && (!setup.kind.expect_final_post()
                        || records_now.iter().any(|r| {
                            r.event == "arrival-verified"
                                && r.out.as_deref() == Some(setup.expected_out.as_str())
                                && r.target == Some(setup.expected_final_sid)
                                && r.outcome.as_deref() == Some("arrived")
                        }));
                if settled {
                    // The deadline binds this path too: a continually
                    // changing stability signature must never turn the
                    // settle into an unbounded pre-classification wait.
                    if Instant::now() >= deadline {
                        break;
                    }
                    let sig = (records_now.len(), crate::fixture_burst::trace_offset(&log));
                    if stable == Some(sig) {
                        break;
                    }
                    stable = Some(sig);
                    std::thread::sleep(Duration::from_millis(300));
                    continue;
                }
                stable = None;
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let records = span_records(&log, trace_from);
        let final_read = final_readback(leg);
        // Independent final pin read over every row: staged spaces and
        // the exact final current, plus every other display row still
        // pinned unchanged. A drift here refuses a would-be match.
        let final_pin: Result<(), String> = match fresh_pin_rows() {
            Ok(rows) => final_rows_verdict(&setup.pin, &rows, setup.expected_final_sid),
            Err(error) => Err(error),
        };
        let verdict = classify(
            setup.kind,
            &records,
            &setup.sids,
            &setup.expected_out,
            &setup.pinned_row,
            final_read.as_ref().map(|(c, r)| (*c, r.as_slice())),
        );
        let mut report = json!({
            "arm": setup.kind.arm(), "preset": "compatible", "product_log": log.display().to_string(),
            "staging": setup.evidence(), "chords": setup.chords,
            "expected_final": {"abstract": setup.kind.expected_final_abstract(), "sid": setup.expected_final_sid},
            "readiness": ready, "cursor_checked_before_dispatch": true,
            "pin": setup.pin_evidence(),
            "membership": setup.membership_evidence(),
            "foreground_calibration": setup.calibration_evidence(),
            "final_pin": match &final_pin {
                Ok(()) => json!({"outcome": "unchanged rows read back exact"}),
                Err(error) => json!({"outcome": "refused", "error": error}),
            },
            "pointer_proof": "leg teardown only; not claimed here",
            "focus": {"caller": caller, "wid": wid, "report": focus_report},
            "posts": {"posted": posts.len(), "reports": posts, "errors": post_errors},
            "trace_from": trace_from, "trace_done": crate::fixture_burst::trace_offset(&log),
            "records": records.iter().map(|r| json!({"op": r.op, "event": r.event, "us": r.us, "out": r.out, "target": r.target, "outcome": r.outcome, "input_us": r.input_us})).collect::<Vec<_>>(),
            "classification": {"outcome": verdict.outcome, "reason": verdict.reason,
                "stale_refusals": verdict.stale_refusals, "wasted_posts": verdict.wasted_posts,
                "ack_ops": verdict.ack_ops,
                "dispatch_per_target": setup.sids.iter().enumerate().map(|(i, sid)| json!({"sid": sid, "posts": verdict.dispatch_per_target.get(i).copied().unwrap_or(0)})).collect::<Vec<_>>(),
                "intervals_us": {"first_ack_to_issue": verdict.ack_to_issue_us, "first_issue_to_arrival": verdict.issue_to_arrival_us, "last_ack_to_issue": verdict.last_ack_to_issue_us, "last_issue_to_arrival": verdict.last_issue_to_arrival_us},
                "intermediate_post_ops": verdict.intermediate_post_ops},
            "final_current": match &final_read {
                Some((c, row)) => json!({"sid": c, "spaces": row, "row_matches_pinned": row == &setup.pinned_row}),
                None => json!({"error": "independent final current unreadable"}),
            },
            "previous_history": "empty at fresh launch; nothing posted before the sequence",
            "delayed_effects": "explicit limitation: settled span + independent readback while product runs; no EOF fence claimed; stability sample is diagnostic only",
            "not_run": [{"variant": "unissued", "blocker": BLOCKED_UNISSUED}, {"variant": "cross-display", "blocker": BLOCKED_CROSS_DISPLAY}],
        });
        if let Some((code, message)) = failure {
            report["error"] = serde_json::from_str::<Value>(&message)
                .unwrap_or_else(|_| Value::String(message.clone()));
            return Err((code, report.to_string()));
        }
        if verdict.outcome == "match"
            && let Err(error) = &final_pin
        {
            report["error"] = serde_json::json!({
                "stage": "rapid-final-pin",
                "error": format!("independent final row readback refused a match ({error})"),
            });
            return Err((1, report.to_string()));
        }
        if verdict.outcome == "match" {
            Ok(report)
        } else {
            Err((1, report.to_string()))
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use live::{RapidSetup, calibrate_right_once, run, stage};

#[cfg(all(target_os = "macos", test))]
mod tests {
    use super::*;

    fn rec(op: &str, event: &str, us: u64, extra: &str) -> String {
        format!(
            "tiler-diag stage=mc-presentation ms={} us={us} op={op} event={event}{extra}",
            us / 1000
        )
    }
    fn out_rec(op: &str, event: &str, us: u64, extra: &str) -> String {
        format!(
            "tiler-diag stage=mc-presentation ms={} us={us} op={op} out=macos-display-1 event={event}{extra}",
            us / 1000
        )
    }

    const RING: [u64; 5] = [50, 51, 52, 53, 54];
    const PINNED: [u64; 9] = [10, 11, 12, 13, 50, 51, 52, 53, 54];
    fn classify_with(
        kind: RapidKind,
        records: &[TraceRecord],
        final_sid: Option<u64>,
    ) -> Classification {
        classify(
            kind,
            records,
            &RING,
            "macos-display-1",
            &PINNED,
            final_sid.map(|s| (s, PINNED.as_slice())),
        )
    }

    /// Established numbered run: acks in (issue, arrival), first +
    /// converging issue/post/arrival only, ring SIDs 50..54.
    fn numbered_trace() -> String {
        let mut lines = vec![
            rec("op-1", "core-select-ack", 100, " input_us=90"),
            out_rec("op-1", "post", 160, " route=r target=54 events=1"),
            out_rec("op-1", "issue", 150, " route=r"),
            rec("op-2", "core-select-ack", 200, " input_us=190"),
            rec("op-3", "core-select-ack", 300, " input_us=290"),
            rec("op-4", "core-select-ack", 400, " input_us=390"),
            out_rec(
                "op-1",
                "arrival-verified",
                500,
                " route=r target=54 outcome=arrived",
            ),
            out_rec("op-4", "issue", 550, " route=r"),
            out_rec("op-4", "post", 600, " route=r target=53 events=1"),
            out_rec(
                "op-4",
                "arrival-verified",
                900,
                " route=r target=53 outcome=arrived",
            ),
        ];
        lines.push(String::new());
        lines.join("\n")
    }

    #[test]
    fn rapid_chords_exact_and_near_misses_refuse() {
        for (chord, kind) in [
            ("rapid-numbered", RapidKind::Numbered),
            ("rapid-right-x3", RapidKind::RightX3),
            ("rapid-right-once", RapidKind::RightOnce),
            ("rapid-previous", RapidKind::PreviousIssued),
            ("rapid-burst13-first5", RapidKind::Burst13First5),
            ("rapid-burst13-first4", RapidKind::Burst13First4),
        ] {
            assert_eq!(RapidKind::from_chord(chord), Some(kind));
            assert_eq!(kind.arm(), chord);
        }
        for chord in [
            "rapid",
            "rapid-right-x4",
            "rapid-right",
            "rapid-right-once-x",
            "rapid-burst13-first6",
            "rapid-cross-display",
            "select-5",
        ] {
            assert!(RapidKind::from_chord(chord).is_none(), "{chord}");
        }
    }

    #[test]
    fn rapid_plan_and_actual_chords_bind_appended_ordinals() {
        assert_eq!(plan_range(1).unwrap(), 1..=5);
        assert_eq!(plan_range(5).unwrap(), 5..=9);
        assert!(plan_range(6).is_err() && plan_range(0).is_err());
        assert_eq!(
            actual_chords(RapidKind::Numbered, 4).unwrap(),
            ["select-8", "select-5", "select-6", "select-7"]
        );
        assert_eq!(
            actual_chords(RapidKind::RightX3, 4).unwrap(),
            ["rel-next"; 3]
        );
        assert_eq!(
            actual_chords(RapidKind::RightOnce, 4).unwrap(),
            ["rel-next"]
        );
        assert_eq!(
            actual_chords(RapidKind::PreviousIssued, 4).unwrap(),
            ["select-5", "prev-toggle"]
        );
        let f5 = actual_chords(RapidKind::Burst13First5, 4).unwrap();
        assert_eq!(
            (f5.len(), f5[0].as_str(), f5[12].as_str()),
            (13, "select-8", "select-7")
        );
        assert!(actual_chords(RapidKind::Numbered, 6).is_err());
    }

    #[test]
    fn rapid_classify_established_matches() {
        let records = parse_trace(&numbered_trace());
        let v = classify_with(RapidKind::Numbered, &records, Some(53));
        assert_eq!(v.outcome, "match", "{v:?}");
        assert_eq!(v.ack_ops, ["op-1", "op-2", "op-3", "op-4"]);
        assert_eq!(v.ack_to_issue_us, Some(50));
        assert_eq!(v.issue_to_arrival_us, Some(350));
        assert_eq!(v.last_ack_to_issue_us, Some(150));
        assert_eq!(v.last_issue_to_arrival_us, Some(350));
        assert_eq!(v.dispatch_per_target, [0, 0, 0, 1, 1]);
        assert_eq!((v.stale_refusals, v.wasted_posts), (0, 0));

        // Previous: select abstract-2 issues, prev-toggle returns to 1.
        let text = [
            rec("op-1", "core-select-ack", 100, " input_us=90"),
            out_rec("op-1", "post", 160, " route=r target=51 events=1"),
            out_rec("op-1", "issue", 150, " route=r"),
            rec("op-2", "core-select-ack", 200, " input_us=190"),
            out_rec(
                "op-1",
                "arrival-verified",
                500,
                " route=r target=51 outcome=arrived",
            ),
            out_rec("op-2", "issue", 550, " route=r"),
            out_rec("op-2", "post", 600, " route=r target=50 events=1"),
            out_rec(
                "op-2",
                "arrival-verified",
                900,
                " route=r target=50 outcome=arrived",
            ),
            String::new(),
        ]
        .join("\n");
        let v = classify_with(RapidKind::PreviousIssued, &parse_trace(&text), Some(50));
        assert_eq!(v.outcome, "match", "{v:?}");

        // Burst13-first4: the current target needs no second native issue.
        let mut lines = vec![
            rec("op-1", "core-select-ack", 100, " input_us=90"),
            out_rec("op-1", "post", 160, " route=r target=53 events=1"),
            out_rec("op-1", "issue", 150, " route=r"),
        ];
        for i in 2..=13u64 {
            lines.push(rec(
                &format!("op-{i}"),
                "core-select-ack",
                140 + i * 10,
                " input_us=90",
            ));
        }
        lines.push(out_rec(
            "op-1",
            "arrival-verified",
            500,
            " route=r target=53 outcome=arrived",
        ));
        let v = classify_with(
            RapidKind::Burst13First4,
            &parse_trace(&format!("{}\n", lines.join("\n"))),
            Some(53),
        );
        assert_eq!(v.outcome, "match", "{v:?}");
        assert_eq!(v.dispatch_per_target, [0, 0, 0, 1, 0]);
        lines.push(out_rec("op-13", "issue", 600, " route=r"));
        lines.push(String::new());
        let v = classify_with(
            RapidKind::Burst13First4,
            &parse_trace(&lines.join("\n")),
            Some(53),
        );
        assert_eq!(v.outcome, "mismatch", "{v:?}");
    }

    #[test]
    fn rapid_right_once_single_hop_exact_final_no_second_post() {
        let one_hop = |extra: &[String]| {
            let mut lines = vec![
                rec("op-1", "core-select-ack", 100, " input_us=90"),
                out_rec("op-1", "issue", 150, " route=r"),
                out_rec("op-1", "post", 160, " route=r target=51 events=1"),
                out_rec(
                    "op-1",
                    "arrival-verified",
                    500,
                    " route=r target=51 outcome=arrived",
                ),
            ];
            lines.extend(extra.iter().cloned());
            lines.push(String::new());
            parse_trace(&lines.join("\n"))
        };

        // Exact native final: the sole hop lands on ring SID 51 (next
        // after source 50), with exactly one post and no stale/waste.
        // First and last are the same press, so there is no distinct
        // converging hop to require after the first arrival.
        let records = one_hop(&[]);
        let v = classify_with(RapidKind::RightOnce, &records, Some(51));
        assert_eq!(v.outcome, "match", "{v:?}");
        assert_eq!(v.ack_ops, ["op-1"]);
        assert_eq!(v.dispatch_per_target, [0, 1, 0, 0, 0]);
        assert_eq!((v.stale_refusals, v.wasted_posts), (0, 0));
        assert_eq!(v.ack_to_issue_us, Some(50));
        assert_eq!(v.issue_to_arrival_us, Some(350));
        assert_eq!(v.last_ack_to_issue_us, v.ack_to_issue_us);
        assert_eq!(v.last_issue_to_arrival_us, v.issue_to_arrival_us);

        // No second post: a duplicate dispatch by the sole op is a
        // mismatch, not another converging hop.
        let records = one_hop(&[out_rec("op-1", "post", 170, " route=r target=51 events=1")]);
        let v = classify_with(RapidKind::RightOnce, &records, Some(51));
        assert_eq!(v.outcome, "mismatch", "{v:?}");

        // A post by any other op also fails the exact post audit.
        let records = one_hop(&[out_rec("op-2", "post", 170, " route=r target=51 events=1")]);
        let v = classify_with(RapidKind::RightOnce, &records, Some(51));
        assert_eq!(v.outcome, "mismatch", "{v:?}");

        // Stale refusal on the sole press, and landing back on the
        // source SID 50 instead of the next SID 51, are mismatches.
        let records = one_hop(&[out_rec("op-1", "stale-refusal", 510, " route=r")]);
        let v = classify_with(RapidKind::RightOnce, &records, Some(51));
        assert_eq!(v.outcome, "mismatch", "{v:?}");
        let v = classify_with(RapidKind::RightOnce, &one_hop(&[]), Some(50));
        assert_eq!(v.outcome, "mismatch", "{v:?}");
    }

    #[test]
    fn rapid_classify_timing_failures_are_not_established() {
        let numbers = numbered_trace();
        let case = |text: String, why: &str| {
            let v = classify_with(RapidKind::Numbered, &parse_trace(&text), Some(53));
            assert_eq!(v.outcome, "stimulus-not-established", "{why}: {v:?}");
        };
        case(
            numbers.replace(&rec("op-4", "core-select-ack", 400, " input_us=390"), ""),
            "missing ack",
        );
        case(
            numbers.replace(
                &rec("op-2", "core-select-ack", 200, " input_us=190"),
                &rec("op-1", "core-select-ack", 200, " input_us=190"),
            ),
            "duplicate ack op",
        );
        case(
            numbers.replace("us=300", "us=550"),
            "follow-up after arrival",
        );
        case(
            numbers.replace(&out_rec("op-1", "issue", 150, " route=r"), ""),
            "no first issue",
        );
        case(
            numbers.replace("target=54 outcome=arrived", "target=54 outcome=noop"),
            "noop arrival",
        );
    }

    #[test]
    fn rapid_classify_established_deviations_are_mismatches() {
        let numbers = numbered_trace();
        let case = |text: String, why: &str| {
            let v = classify_with(RapidKind::Numbered, &parse_trace(&text), Some(53));
            assert_eq!(v.outcome, "mismatch", "{why}: {v:?}");
        };
        case(
            numbers.replace(&out_rec("op-4", "issue", 550, " route=r"), ""),
            "missing converging issue",
        );
        case(
            numbers.replace("us=550", "us=450"),
            "early converging issue",
        );
        case(
            format!("{numbers}{}\n", out_rec("op-2", "issue", 700, " route=r")),
            "intermediate issue",
        );
        case(
            format!(
                "{numbers}{}\n",
                out_rec("op-2", "post", 700, " route=r target=51 events=1")
            ),
            "wasted post",
        );
        case(
            format!(
                "{numbers}{}\n",
                out_rec("op-3", "stale-refusal", 710, " route=r")
            ),
            "stale refusal",
        );
        case(
            format!(
                "{numbers}{}\n",
                out_rec("op-99", "post", 950, " route=r target=53 events=1")
            ),
            "foreign op",
        );
        case(
            format!(
                "{numbers}{}\n",
                out_rec("op-1", "post", 170, " route=r target=54 events=1")
            ),
            "duplicate initial post",
        );
        case(numbers.replace(&out_rec("op-4", "post", 600, " route=r target=53 events=1"), "tiler-diag stage=mc-presentation ms=0 us=600 op=op-4 out=macos-display-2 event=post route=r target=53 events=1"), "wrong output");
        case(
            numbers.replace("target=54 events=1", "target=52 events=1"),
            "wrong initial target",
        );
        case(
            numbers.replace("target=53 events=1", "target=99 events=1"),
            "off-ring target",
        );
        // Wrong independent final current and changed pinned row.
        let records = parse_trace(&numbers);
        let v = classify_with(RapidKind::Numbered, &records, Some(52));
        assert_eq!(v.outcome, "mismatch", "{v:?}");
        let v = classify(
            RapidKind::Numbered,
            &records,
            &RING,
            "macos-display-1",
            &PINNED,
            Some((53, &PINNED[..8])),
        );
        assert_eq!(v.outcome, "mismatch", "{v:?}");
    }

    #[test]
    fn rapid_pin_refuses_down_on_scope_cursor_row_and_display_drift() {
        let row = |identifier: &str, spaces: Vec<u64>, current: u64| RapidPinRow {
            identifier: Some(identifier.to_owned()),
            spaces,
            current,
        };
        let pin = RapidPin {
            cursor: (500.0, 400.0),
            staged_uuid: "D1".to_owned(),
            staged_row: 0,
            rows: vec![
                row("D1", vec![10, 11, 50, 51, 52, 53, 54], 50),
                row("D2", vec![90, 91], 90),
            ],
            owned: RING.to_vec(),
        };
        let fresh = |rows: Vec<RapidPinRow>| PinSnapshot {
            cursor: (500.0, 400.0),
            rows,
        };
        let exact = fresh(pin.rows.clone());
        // Happy paths: exact sequence start, and any in-owned current
        // for a follow-up down (the switch may have landed in-ring).
        assert!(pin_down_verdict(&pin, &exact, PinCurrentRule::Exact(50)).is_ok());
        let mut moved = exact.clone();
        moved.rows[0].current = 53;
        assert!(pin_down_verdict(&pin, &moved, PinCurrentRule::InOwned).is_ok());
        // Inside the owned ring but not the sequence start refuses the
        // first down, and a user Space outside the ring refuses both.
        let err = pin_down_verdict(&pin, &moved, PinCurrentRule::Exact(50)).unwrap_err();
        assert!(err.contains("sequence-start"), "{err}");
        let mut outside = exact.clone();
        outside.rows[0].current = 11;
        for rule in [PinCurrentRule::Exact(50), PinCurrentRule::InOwned] {
            let err = pin_down_verdict(&pin, &outside, rule).unwrap_err();
            assert!(
                err.contains("outside the staged owned SIDs") || err.contains("sequence-start"),
                "{err}"
            );
        }
        // Cursor point drift refuses.
        let mut drifted = exact.clone();
        drifted.cursor = (501.0, 400.0);
        let err = pin_down_verdict(&pin, &drifted, PinCurrentRule::Exact(50)).unwrap_err();
        assert!(err.contains("cursor drifted"), "{err}");
        // Ordered identifiers reconfigured (rows swapped, or the staged
        // UUID rebound) refuse before any index-based attribution.
        let mut drifted = exact.clone();
        drifted.rows.swap(0, 1);
        let err = pin_down_verdict(&pin, &drifted, PinCurrentRule::Exact(50)).unwrap_err();
        assert!(err.contains("ordered display identifiers"), "{err}");
        let mut drifted = exact.clone();
        drifted.rows[0].identifier = Some("D3".to_owned());
        let err = pin_down_verdict(&pin, &drifted, PinCurrentRule::Exact(50)).unwrap_err();
        assert!(err.contains("ordered display identifiers"), "{err}");
        // Staged row spaces changed and display count changed refuse.
        let mut drifted = exact.clone();
        drifted.rows[0].spaces.retain(|sid| *sid != 54);
        let err = pin_down_verdict(&pin, &drifted, PinCurrentRule::Exact(50)).unwrap_err();
        assert!(err.contains("staged row changed"), "{err}");
        let mut drifted = exact.clone();
        drifted.rows.pop();
        let err = pin_down_verdict(&pin, &drifted, PinCurrentRule::Exact(50)).unwrap_err();
        assert!(err.contains("row count changed"), "{err}");
        // Another display row changed (current, then spaces) refuses.
        let mut drifted = exact.clone();
        drifted.rows[1].current = 91;
        let err = pin_down_verdict(&pin, &drifted, PinCurrentRule::Exact(50)).unwrap_err();
        assert!(err.contains("another display row changed"), "{err}");
        let mut drifted = exact.clone();
        drifted.rows[1].spaces.push(92);
        let err = pin_down_verdict(&pin, &drifted, PinCurrentRule::Exact(50)).unwrap_err();
        assert!(err.contains("another display row changed"), "{err}");
    }

    #[test]
    fn rapid_final_rows_require_exact_final_and_unchanged_other_rows() {
        let row = |identifier: &str, spaces: Vec<u64>, current: u64| RapidPinRow {
            identifier: Some(identifier.to_owned()),
            spaces,
            current,
        };
        let pin = RapidPin {
            cursor: (500.0, 400.0),
            staged_uuid: "D1".to_owned(),
            staged_row: 0,
            rows: vec![
                row("D1", vec![10, 11, 50, 51, 52, 53, 54], 50),
                row("D2", vec![90, 91], 90),
            ],
            owned: RING.to_vec(),
        };
        let mut rows = pin.rows.clone();
        rows[0].current = 53;
        // Staged spaces exact, final current exact, other row exact.
        assert!(final_rows_verdict(&pin, &rows, 53).is_ok());
        // Wrong final current refuses.
        let err = final_rows_verdict(&pin, &rows, 54).unwrap_err();
        assert!(err.contains("final pin"), "{err}");
        // Another row drifting during the sequence refuses the match.
        let mut drifted = rows.clone();
        drifted[1].current = 91;
        let err = final_rows_verdict(&pin, &drifted, 53).unwrap_err();
        assert!(err.contains("another display row changed"), "{err}");
        // Staged spaces drifting refuses too.
        let mut drifted = rows.clone();
        drifted[0].spaces.push(99);
        let err = final_rows_verdict(&pin, &drifted, 53).unwrap_err();
        assert!(err.contains("staged row changed"), "{err}");
        // A capture with no other display pins cleanly on one row.
        let single = RapidPin {
            rows: vec![pin.rows[0].clone()],
            ..pin.clone()
        };
        assert!(final_rows_verdict(&single, &rows[..1], 53).is_ok());
    }

    #[test]
    fn rapid_cursor_display_requires_exactly_one_container() {
        let display = |cg_id: u32, x: f64, w: f64| crate::topology::DisplayGeometry {
            cg_id,
            uuid: None,
            cg_bounds: Some(crate::topology::PointsRect {
                x,
                y: 0.0,
                w,
                h: 800.0,
            }),
            visible: None,
            scale: 2.0,
        };
        let pair = [display(1, 0.0, 1000.0), display(2, 1000.0, 1000.0)];
        assert_eq!(cursor_display_id((500.0, 400.0), &pair), Some(1));
        assert_eq!(cursor_display_id((1500.0, 400.0), &pair), Some(2));
        assert_eq!(cursor_display_id((2500.0, 400.0), &pair), None);
        let mirrored = [display(1, 0.0, 1000.0), display(2, 0.0, 1000.0)];
        assert_eq!(cursor_display_id((500.0, 400.0), &mirrored), None);
        assert_eq!(cursor_display_id((f64::NAN, 400.0), &pair), None);
    }

    #[test]
    fn rapid_parse_complete_lines_and_readiness() {
        let text = format!(
            "foreign\n{}\n{}",
            rec("op-1", "core-select-ack", 123456, " input_us=123000"),
            rec("op-2", "core-select-ack", 200, "")
        );
        let records = parse_trace(&text);
        assert_eq!(records.len(), 1, "trailing partial line dropped");
        assert_eq!(records[0].input_us, Some(123000));
        let line = "tiler-macos fixture readiness select-bindings preset=compatible role=ctrl gate=owned detached=armed count=3 ordinal=8 ordinal=5 ordinal=7";
        assert_eq!(readiness_ordinals(line), Some(vec![8, 5, 7]));
        assert_eq!(readiness_ordinals("unrelated"), None);
    }
}
