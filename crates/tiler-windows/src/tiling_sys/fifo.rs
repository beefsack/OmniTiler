#![forbid(unsafe_code)]
//! Press-order FIFO dispatch over the single hook queue.
//!
//! One ordered event stream replaces the former per-family buckets: every
//! consumed chord dispatches in press order, and consecutive implicit-
//! subject commands pressed on the same raw nonzero foreground HWND
//! under the same break epoch (with no foreground event drained this
//! turn) merge into one snapshot-only cut: one shared observation, one
//! checked prepared ingress carrying strictly increasing sequences
//! (128 maximum), one native apply of the final incorporated reply, and
//! one correlated disposition per entry. Host-only segments (launcher,
//! workspace-tiling toggle) split the stream at their exact position;
//! the tiling toggle resolves from the core logical view updated by any
//! preceding cut. A cut whose head press no longer verifies against the
//! live foreground (and is not a verified cross-turn continuation)
//! refuses whole with `foreground-changed` logs and never falls back to
//! an explicit subject. A cut the owner refuses or the core rejects
//! drops whole (logged per entry by the command leg); later cuts
//! continue. No current-turn foreground event may merge presses: the
//! turn drain flag forces singleton cuts.
use super::world_tick::WorldCommandOutcome;
use super::*;
use crate::snapkey::{
    PressStamp, QueuedSnapEvent, SnapOp, SnapOrigin, WorkspaceHistoryOp, WorkspaceOp,
};
use tiler_core::directional::Direction;
use tiler_core::world_report::{CommandResult, WorldCommand};

mod finish;
mod prepare;

use finish::finish_entry;
use prepare::prepare_entry;

/// Maximum dispatchable core commands admitted in one cut (the checked
/// prepared-ingress cap).
const MAX_CUT_COMMANDS: usize = 128;

/// One segment of the press-order stream: a run of ordinary entries, or
/// one host-only entry splitting the stream at its position.
enum Segment {
    Cut(Vec<QueuedSnapEvent>),
    Launch(crate::snapkey::QueuedLaunchIntent),
    Tiling(crate::snapkey::QueuedWorkspaceTilingIntent),
}

/// Per-segment shared context for cut preparation and finishing.
struct CutCtx<'a> {
    state: &'a mut TileLoop,
    me: &'a ProcessIdentity,
    store: &'a LedgerStore,
    dir: &'a Path,
    fulls: &'a [Rect],
    areas: &'a [MonitorArea],
}

/// Shared observation products for one cut, captured once before any
/// entry prepares: the observed/retained inventories, the seam
/// foreground read, and the fresh origin set published from them.
struct CutObs {
    observed: Vec<ObservedWindow>,
    retained: Vec<RetainedRow>,
    foreground_hwnd: u64,
    fresh: Vec<SnapOrigin>,
}

/// One prepared cut entry: either a core command with its finish
/// context, or a deferred log emitted in entry position.
enum Prepared {
    Command {
        command: WorldCommand,
        ctx: Box<FinishCtx>,
    },
    Deferred(serde_json::Value),
    /// Trace-only entry with trace off: settles silently, in place.
    TraceOnly,
}

/// Finish context for one dispatched entry: the settled tick/correlation
/// plus the variant data its existing log vocabulary needs.
enum FinishCtx {
    Directional {
        tick: u64,
        correlation: String,
        op: SnapOp,
        direction: Direction,
        edge: crate::snapkey::SnapEdge,
        origin_token: Option<String>,
        from: Option<String>,
        continued: bool,
        member_key: Option<crate::native_guards::WindowKey>,
        /// Singleton/drained cut: the command named its window explicitly,
        /// so `from` is the execution-time subject and may settle a move
        /// when no correlated result names the mover.
        explicit: bool,
        /// An earlier command in this cut already prepared: `from` is the
        /// pre-cut stamped window, not necessarily the execution subject.
        trailing: bool,
    },
    NoFocus {
        tick: u64,
        correlation: String,
        direction: Direction,
        edge: crate::snapkey::SnapEdge,
    },
    Maximize {
        tick: u64,
        correlation: String,
        edge: crate::snapkey::SnapEdge,
        origin_token: String,
        from: Option<String>,
        explicit: bool,
    },
    Fullscreen {
        tick: u64,
        correlation: String,
        edge: crate::snapkey::SnapEdge,
        origin_token: String,
        from: Option<String>,
        explicit: bool,
    },
    Float {
        tick: u64,
        correlation: String,
        edge: crate::snapkey::SnapEdge,
        origin_token: String,
        from: Option<String>,
        explicit: bool,
        is_float: Option<bool>,
    },
    Orientation {
        tick: u64,
        correlation: String,
        edge: crate::snapkey::SnapEdge,
        origin_token: String,
        from: Option<String>,
        explicit: bool,
    },
    Sticky {
        tick: u64,
        correlation: String,
        edge: crate::snapkey::SnapEdge,
        origin_token: String,
        from: Option<String>,
        explicit: bool,
    },
    Resize {
        tick: u64,
        correlation: String,
        edge: crate::snapkey::SnapEdge,
        direction: Direction,
        mode: crate::snapkey::ResizeMode,
        origin_token: String,
        from: Option<String>,
        explicit: bool,
        press_index: u32,
    },
    Select {
        tick: u64,
        op: WorkspaceOp,
        index: u8,
        edge: crate::snapkey::SnapEdge,
        before: std::collections::HashMap<String, String>,
    },
    SendNumbered {
        tick: u64,
        index: u8,
        edge: crate::snapkey::SnapEdge,
    },
    SendRelative {
        tick: u64,
        delta: i32,
        edge: crate::snapkey::SnapEdge,
    },
    SendDirectional {
        tick: u64,
        direction: Direction,
        edge: crate::snapkey::SnapEdge,
        follow: bool,
        origin_token: Option<String>,
    },
    History {
        tick: u64,
        op: WorkspaceHistoryOp,
        edge: crate::snapkey::SnapEdge,
        before: std::collections::HashMap<String, String>,
    },
    Migrate {
        tick: u64,
        direction: Direction,
        edge: crate::snapkey::SnapEdge,
    },
}

impl FinishCtx {
    fn is_select(&self) -> bool {
        matches!(self, FinishCtx::Select { .. })
    }
    fn is_history(&self) -> bool {
        matches!(self, FinishCtx::History { .. })
    }
}

/// Whether an entry carries a dispatchable (consumed, announced) chord.
fn dispatchable(event: &QueuedSnapEvent) -> bool {
    match event {
        QueuedSnapEvent::Mask(_) => false,
        QueuedSnapEvent::Intent(intent) => intent.consumed && intent.announce,
        QueuedSnapEvent::Resize(intent) => intent.consumed && intent.announce,
        QueuedSnapEvent::Workspace(intent) => intent.consumed && intent.announce,
        QueuedSnapEvent::WorkspaceSend(intent) => intent.consumed && intent.announce,
        QueuedSnapEvent::WorkspaceOutput(intent) => intent.consumed && intent.announce,
        QueuedSnapEvent::WorkspaceMigrate(intent) => intent.consumed && intent.announce,
        QueuedSnapEvent::WorkspaceHistory(intent) => intent.consumed && intent.announce,
        QueuedSnapEvent::Maximize(intent) => intent.consumed && intent.announce,
        QueuedSnapEvent::Fullscreen(intent) => intent.consumed && intent.announce,
        QueuedSnapEvent::Float(intent) => intent.consumed && intent.announce,
        QueuedSnapEvent::Sticky(intent) => intent.consumed && intent.announce,
        QueuedSnapEvent::Orientation(intent) => intent.consumed && intent.announce,
        QueuedSnapEvent::WorkspaceTiling(intent) => intent.consumed && intent.announce,
        QueuedSnapEvent::Launch(intent) => intent.consumed && intent.announce,
    }
}

/// Press stamp beside each entry (`Mask` carries none and never merges).
fn stamp_of(event: &QueuedSnapEvent) -> Option<PressStamp> {
    match event {
        QueuedSnapEvent::Mask(_) => None,
        QueuedSnapEvent::Intent(intent) => Some(intent.stamp),
        QueuedSnapEvent::Resize(intent) => Some(intent.stamp),
        QueuedSnapEvent::Workspace(intent) => Some(intent.stamp),
        QueuedSnapEvent::WorkspaceSend(intent) => Some(intent.stamp),
        QueuedSnapEvent::WorkspaceOutput(intent) => Some(intent.stamp),
        QueuedSnapEvent::WorkspaceMigrate(intent) => Some(intent.stamp),
        QueuedSnapEvent::WorkspaceHistory(intent) => Some(intent.stamp),
        QueuedSnapEvent::Maximize(intent) => Some(intent.stamp),
        QueuedSnapEvent::Fullscreen(intent) => Some(intent.stamp),
        QueuedSnapEvent::Float(intent) => Some(intent.stamp),
        QueuedSnapEvent::Sticky(intent) => Some(intent.stamp),
        QueuedSnapEvent::Orientation(intent) => Some(intent.stamp),
        QueuedSnapEvent::WorkspaceTiling(intent) => Some(intent.stamp),
        QueuedSnapEvent::Launch(intent) => Some(intent.stamp),
    }
}

/// Chord origin beside each entry (`Mask` carries none).
fn origin_of(event: &QueuedSnapEvent) -> Option<&SnapOrigin> {
    match event {
        QueuedSnapEvent::Mask(_) => None,
        QueuedSnapEvent::Intent(intent) => intent.origin.as_ref(),
        QueuedSnapEvent::Resize(intent) => intent.origin.as_ref(),
        QueuedSnapEvent::Workspace(intent) => intent.origin.as_ref(),
        QueuedSnapEvent::WorkspaceSend(intent) => intent.origin.as_ref(),
        QueuedSnapEvent::WorkspaceOutput(intent) => intent.origin.as_ref(),
        QueuedSnapEvent::WorkspaceMigrate(intent) => intent.origin.as_ref(),
        QueuedSnapEvent::WorkspaceHistory(intent) => intent.origin.as_ref(),
        QueuedSnapEvent::Maximize(intent) => intent.origin.as_ref(),
        QueuedSnapEvent::Fullscreen(intent) => intent.origin.as_ref(),
        QueuedSnapEvent::Float(intent) => intent.origin.as_ref(),
        QueuedSnapEvent::Sticky(intent) => intent.origin.as_ref(),
        QueuedSnapEvent::Orientation(intent) => intent.origin.as_ref(),
        QueuedSnapEvent::WorkspaceTiling(intent) => intent.origin.as_ref(),
        QueuedSnapEvent::Launch(intent) => intent.origin.as_ref(),
    }
}

/// Trace-only log line for a key-up/passed entry, in the exact vocabulary
/// of its former per-family tick. `None` when the entry dispatches (or
/// trace is off and the entry is trace-only).
fn trace_line(state: &TileLoop, event: &QueuedSnapEvent) -> Option<serde_json::Value> {
    match event {
        QueuedSnapEvent::Mask(mask) => Some(serde_json::json!({
            "event": "snap-mask",
            "mask": crate::snapkey::sys::mask_evidence(mask),
        })),
        QueuedSnapEvent::Intent(intent) => {
            if !state.trace {
                return None;
            }
            Some(serde_json::json!({
                "event": "snap",
                "tick": state.tick,
                "op": intent.op.as_str(),
                "direction": direction_name(intent.direction),
                "edge": intent.edge.as_str(),
                "disposition": if intent.consumed { "consumed" } else { "passed" },
                "outcome": if intent.consumed { "key-up" } else { "passed" },
            }))
        }
        QueuedSnapEvent::Resize(intent) => {
            if !state.trace {
                return None;
            }
            Some(serde_json::json!({
                "event": "resize",
                "tick": state.tick,
                "mode": intent.mode.as_str(),
                "direction": direction_name(intent.direction),
                "edge": intent.edge.as_str(),
                "disposition": if intent.consumed { "consumed" } else { "passed" },
                "outcome": if intent.consumed { "key-up" } else { "passed" },
            }))
        }
        QueuedSnapEvent::Workspace(intent) => {
            if !state.trace {
                return None;
            }
            Some(serde_json::json!({
                "event": "workspace",
                "tick": state.tick,
                "op": intent.op.as_str(),
                "index": intent.index,
                "edge": intent.edge.as_str(),
                "disposition": if intent.consumed { "consumed" } else { "passed" },
                "outcome": "key-up",
            }))
        }
        QueuedSnapEvent::WorkspaceSend(intent) => {
            if !state.trace {
                return None;
            }
            Some(serde_json::json!({
                "event": "workspace-send",
                "tick": state.tick,
                "delta": intent.delta,
                "follow": intent.follow,
                "edge": intent.edge.as_str(),
                "disposition": if intent.consumed { "consumed" } else { "passed" },
                "outcome": "key-up",
            }))
        }
        QueuedSnapEvent::WorkspaceOutput(intent) => {
            if !state.trace {
                return None;
            }
            Some(serde_json::json!({
                "event": "workspace-output",
                "tick": state.tick,
                "direction": direction_name(intent.direction),
                "follow": intent.follow,
                "edge": intent.edge.as_str(),
                "disposition": if intent.consumed { "consumed" } else { "passed" },
                "outcome": "key-up",
            }))
        }
        QueuedSnapEvent::WorkspaceMigrate(intent) => {
            if !state.trace {
                return None;
            }
            Some(serde_json::json!({
                "event": "workspace-migrate",
                "tick": state.tick,
                "direction": direction_name(intent.direction),
                "edge": intent.edge.as_str(),
                "disposition": if intent.consumed { "consumed" } else { "passed" },
                "outcome": "key-up",
            }))
        }
        QueuedSnapEvent::WorkspaceHistory(intent) => {
            if !state.trace {
                return None;
            }
            Some(serde_json::json!({
                "event": "workspace-history",
                "tick": state.tick,
                "op": intent.op.as_str(),
                "edge": intent.edge.as_str(),
                "disposition": if intent.consumed { "consumed" } else { "passed" },
                "outcome": "key-up",
            }))
        }
        QueuedSnapEvent::Maximize(intent) => {
            if !state.trace {
                return None;
            }
            Some(serde_json::json!({
                "event": "maximize-toggle",
                "tick": state.tick,
                "edge": intent.edge.as_str(),
                "disposition": if intent.consumed { "consumed" } else { "passed" },
                "outcome": if intent.consumed { "key-up" } else { "passed" },
            }))
        }
        QueuedSnapEvent::Fullscreen(intent) => {
            if !state.trace {
                return None;
            }
            Some(serde_json::json!({
                "event": "fullscreen-toggle",
                "tick": state.tick,
                "edge": intent.edge.as_str(),
                "disposition": if intent.consumed { "consumed" } else { "passed" },
                "outcome": if intent.consumed { "key-up" } else { "passed" },
            }))
        }
        QueuedSnapEvent::Float(intent) => {
            if !state.trace {
                return None;
            }
            Some(serde_json::json!({
                "event": "float-toggle",
                "tick": state.tick,
                "edge": intent.edge.as_str(),
                "disposition": if intent.consumed { "consumed" } else { "passed" },
                "outcome": if intent.consumed { "key-up" } else { "passed" },
            }))
        }
        QueuedSnapEvent::Sticky(intent) => {
            if !state.trace {
                return None;
            }
            Some(serde_json::json!({
                "event": "sticky-toggle",
                "tick": state.tick,
                "edge": intent.edge.as_str(),
                "disposition": if intent.consumed { "consumed" } else { "passed" },
                "outcome": if intent.consumed { "key-up" } else { "passed" },
            }))
        }
        QueuedSnapEvent::Orientation(intent) => {
            if !state.trace {
                return None;
            }
            Some(serde_json::json!({
                "event": "orientation-toggle",
                "tick": state.tick,
                "edge": intent.edge.as_str(),
                "disposition": if intent.consumed { "consumed" } else { "passed" },
                "outcome": if intent.consumed { "key-up" } else { "passed" },
            }))
        }
        QueuedSnapEvent::WorkspaceTiling(intent) => {
            if !state.trace {
                return None;
            }
            Some(serde_json::json!({
                "event": "workspace-tiling-toggle",
                "tick": state.tick,
                "edge": intent.edge.as_str(),
                "disposition": if intent.consumed { "consumed" } else { "passed" },
                "outcome": if intent.consumed { "key-up" } else { "passed" },
            }))
        }
        QueuedSnapEvent::Launch(intent) => {
            if !state.trace {
                return None;
            }
            Some(serde_json::json!({
                "event": "launch",
                "tick": state.tick,
                "kind": intent.kind.as_str(),
                "edge": intent.edge.as_str(),
                "disposition": if intent.consumed { "consumed" } else { "passed" },
                "outcome": if intent.consumed { "key-up" } else { "passed" },
            }))
        }
    }
}

/// Split one ordinary segment into cuts. Consecutive dispatchable
/// entries merge only on identical nonzero stamps within one break
/// epoch, never across a drained foreground event, never in singleton
/// mode, and never past the 128-command cap. Trace-only entries attach
/// to the current cut as deferred evidence.
pub(super) fn split_cuts(
    entries: Vec<QueuedSnapEvent>,
    foreground_drained: bool,
    force_singleton: bool,
) -> Vec<Vec<QueuedSnapEvent>> {
    let mut cuts: Vec<Vec<QueuedSnapEvent>> = Vec::new();
    let mut current: Vec<QueuedSnapEvent> = Vec::new();
    let mut current_stamp: Option<PressStamp> = None;
    let mut current_count = 0usize;
    for event in entries {
        if !dispatchable(&event) {
            current.push(event);
            continue;
        }
        let stamp = stamp_of(&event);
        let merges = !force_singleton
            && !foreground_drained
            && current_count > 0
            && current_stamp.is_some()
            && stamp.is_some()
            && stamp.unwrap().hwnd != 0
            && current_stamp == stamp
            && current_count < MAX_CUT_COMMANDS;
        if merges {
            current.push(event);
            current_count += 1;
        } else {
            if !current.is_empty() {
                cuts.push(std::mem::take(&mut current));
            }
            current_stamp = stamp;
            current_count = 1;
            current.push(event);
        }
    }
    if !current.is_empty() {
        cuts.push(current);
    }
    cuts
}

/// Drain the press-order stream: takeover-off workspace-family entries
/// settle stale first (their existing lines), a blocked turn tallies
/// every family stale and dispatches nothing, and a live turn runs
/// segments in press order. `force_singleton` (the legacy keyboard
/// route) never merges.
#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_fifo(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
    events: Vec<QueuedSnapEvent>,
    blocked: Option<&'static str>,
    foreground_drained: bool,
    force_singleton: bool,
) {
    let log_path = state.log_path.clone();
    // Takeover-off: the workspace family settles stale here, in the
    // buckets' canonical order, exactly as their ticks logged it. The
    // snap family keeps its per-dispatch fences (resize/launch/tiling
    // checks live in their prepares and segment executors).
    // On a blocked turn the blocked branch below owns every family's
    // tally and cause; the takeover-off pre-filter must not steal the
    // workspace family's cause first.
    let events = if state.keyboard.takeover || blocked.is_some() {
        events
    } else {
        let mut kept: Vec<QueuedSnapEvent> = Vec::new();
        let mut workspace = 0u32;
        let mut send = 0u32;
        let mut output = 0u32;
        let mut migrate = 0u32;
        let mut history = 0u32;
        for event in events {
            match event {
                QueuedSnapEvent::Workspace(_) => workspace += 1,
                QueuedSnapEvent::WorkspaceSend(_) => send += 1,
                QueuedSnapEvent::WorkspaceOutput(_) => output += 1,
                QueuedSnapEvent::WorkspaceMigrate(_) => migrate += 1,
                QueuedSnapEvent::WorkspaceHistory(_) => history += 1,
                other => kept.push(other),
            }
        }
        for (event_name, dropped) in [
            ("workspace-stale", workspace),
            ("workspace-send-stale", send),
            ("workspace-output-stale", output),
            ("workspace-migrate-stale", migrate),
            ("workspace-history-stale", history),
        ] {
            if dropped > 0 {
                log_json_at(
                    &log_path,
                    serde_json::json!({"event": event_name, "cause": "takeover-off", "dropped": dropped}),
                );
            }
        }
        kept
    };
    if let Some(cause) = blocked {
        // Suspension and gestures invalidate any own-focus chain: the
        // next batch starts without continuation.
        state.snap_advance = None;
        let mut snap = 0u32;
        let mut workspace = 0u32;
        let mut send = 0u32;
        let mut output = 0u32;
        let mut migrate = 0u32;
        let mut history = 0u32;
        for event in &events {
            match event {
                QueuedSnapEvent::Mask(mask) => {
                    log_json_at(
                        &log_path,
                        serde_json::json!({
                            "event": "snap-mask",
                            "mask": crate::snapkey::sys::mask_evidence(mask),
                        }),
                    );
                }
                QueuedSnapEvent::Intent(_)
                | QueuedSnapEvent::Resize(_)
                | QueuedSnapEvent::Maximize(_)
                | QueuedSnapEvent::Orientation(_)
                | QueuedSnapEvent::Fullscreen(_)
                | QueuedSnapEvent::Float(_)
                | QueuedSnapEvent::Sticky(_)
                | QueuedSnapEvent::WorkspaceTiling(_)
                | QueuedSnapEvent::Launch(_) => snap += 1,
                QueuedSnapEvent::Workspace(_) => workspace += 1,
                QueuedSnapEvent::WorkspaceSend(_) => send += 1,
                QueuedSnapEvent::WorkspaceOutput(_) => output += 1,
                QueuedSnapEvent::WorkspaceMigrate(_) => migrate += 1,
                QueuedSnapEvent::WorkspaceHistory(_) => history += 1,
            }
        }
        for (event_name, dropped) in [
            ("snap-stale", snap),
            ("workspace-stale", workspace),
            ("workspace-send-stale", send),
            ("workspace-output-stale", output),
            ("workspace-migrate-stale", migrate),
            ("workspace-history-stale", history),
        ] {
            if dropped > 0 {
                log_json_at(
                    &log_path,
                    serde_json::json!({"event": event_name, "cause": cause, "dropped": dropped}),
                );
            }
        }
        return;
    }
    // Segment the stream at host-only entries, preserving press order.
    let mut segments: Vec<Segment> = Vec::new();
    let mut current: Vec<QueuedSnapEvent> = Vec::new();
    for event in events {
        match event {
            QueuedSnapEvent::Launch(intent) if intent.consumed && intent.announce => {
                if !current.is_empty() {
                    segments.push(Segment::Cut(std::mem::take(&mut current)));
                }
                segments.push(Segment::Launch(intent));
            }
            QueuedSnapEvent::WorkspaceTiling(intent) if intent.consumed && intent.announce => {
                if !current.is_empty() {
                    segments.push(Segment::Cut(std::mem::take(&mut current)));
                }
                segments.push(Segment::Tiling(intent));
            }
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        segments.push(Segment::Cut(current));
    }
    for segment in segments {
        match segment {
            Segment::Cut(entries) => {
                for cut in split_cuts(entries, foreground_drained, force_singleton) {
                    run_cut(state, me, store, dir, fulls, areas, cut);
                }
            }
            Segment::Launch(intent) => {
                let gate = crate::tiling::toggle_gate_outcome(
                    suspend_read(state, me, fulls).veto.block,
                    foreground_elevated(me),
                );
                dispatch_launch_intent(state, intent, &SystemLaunchBackend, gate);
            }
            Segment::Tiling(intent) => {
                dispatch_workspace_tiling_intent(state, me, store, dir, fulls, areas, intent);
            }
        }
    }
}

/// Run one cut: shared observation, head verification, per-entry
/// preparation, one batched admission, and per-entry finishing in
/// entry order.
#[allow(clippy::too_many_arguments)]
fn run_cut(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
    entries: Vec<QueuedSnapEvent>,
) {
    let log_path = state.log_path.clone();
    let dispatchable_count = entries.iter().filter(|e| dispatchable(e)).count();
    // Trace-only cuts (key-ups, passed chords, masks) settle without
    // paying for an observation, exactly as the former routes did.
    if dispatchable_count == 0 {
        for entry in &entries {
            if let Some(line) = trace_line(state, entry) {
                log_json_at(&log_path, line);
            }
        }
        return;
    }
    // One shared observation for the whole cut (enumeration failure is
    // per-entry settled by the prepares, exactly as each former tick
    // settled its own failure).
    let obs = {
        let mut skipped: Vec<(String, String)> = Vec::new();
        let mut retained: Vec<RetainedRow> = Vec::new();
        match state.observe(me, fulls, &mut skipped, &mut retained) {
            Some(mut observed) => {
                publish_managed(state, me, &observed, &retained);
                ensure_workspace_assignments(state, me, &mut observed, &retained, areas);
                let fresh: Vec<SnapOrigin> = state.snap_origins.values().cloned().collect();
                Some(CutObs {
                    observed,
                    retained,
                    foreground_hwnd: live_foreground_window(),
                    fresh,
                })
            }
            None => None,
        }
    };
    // Head verification, for every cut: a head press stamped on a
    // window that is no longer foreground refuses the whole cut with
    // per-family `foreground-changed` settles, never an
    // explicit-subject fallback. The one raw-mismatch exception is an
    // owned continuation: `resolve_origin`'s Dispatch revalidates the
    // advance window's fresh lifetime (and needs an origin to match
    // against, so origin-None heads can never continue). A stamped
    // `Some(origin)` head is fresh-verified by exact `resolve_origin`
    // even when the raw HWND still matches, so a recycled HWND whose
    // fresh triple no longer matches cannot carry later cut entries.
    // An origin-`None` head uses the raw check, and then every later
    // dispatchable `Some(origin)` entry is fresh-verified by
    // `resolve_origin` as cut-wide press-authority evidence - stamp
    // identity only, never stamped-window eligibility - so a recycled
    // managed stamp cannot hide behind the raw-matching head. With a
    // fresh `Some(origin)` head there is no per-trailing provenance
    // re-check: trailing entries ride `CurrentFocus` after this fence.
    // Zero-stamp (CLI/test) heads keep the baseline per-entry guards.
    if let Some(obs) = obs.as_ref()
        && let Some(head) = entries.iter().find(|e| dispatchable(e))
        && let Some(stamp) = stamp_of(head)
        && stamp.hwnd != 0
    {
        let verified = match origin_of(head) {
            Some(origin) => matches!(
                crate::snapkey::resolve_origin(
                    origin,
                    Some(obs.foreground_hwnd),
                    &obs.fresh,
                    state.snap_advance.as_ref(),
                ),
                crate::snapkey::OriginVerdict::Dispatch { .. }
            ),
            None => {
                stamp.hwnd == obs.foreground_hwnd
                    && entries
                        .iter()
                        .filter(|entry| dispatchable(entry))
                        .all(|entry| match origin_of(entry) {
                            Some(origin) => matches!(
                                crate::snapkey::resolve_origin(
                                    origin,
                                    Some(obs.foreground_hwnd),
                                    &obs.fresh,
                                    state.snap_advance.as_ref(),
                                ),
                                crate::snapkey::OriginVerdict::Dispatch { .. }
                            ),
                            None => true,
                        })
            }
        };
        if !verified {
            state.snap_advance = None;
            for entry in &entries {
                if dispatchable(entry) {
                    state.tick += 1;
                    let line = head_refusal_line(state, state.tick, entry);
                    log_json_at(&log_path, line);
                } else if let Some(line) = trace_line(state, entry) {
                    log_json_at(&log_path, line);
                }
            }
            return;
        }
    }
    let merged = dispatchable_count >= 2;
    let mut ctx = CutCtx {
        state,
        me,
        store,
        dir,
        fulls,
        areas,
    };
    // Prepare every entry against the shared observation. `trailing`
    // marks entries after an earlier prepared command in this cut: their
    // execution-time subject is whatever the preceding commands leave
    // focused, so they go straight to `CurrentFocus` after the cut
    // fence above - no pre-cut stamped-window policy veto (the head was
    // already verified, with the raw-head provenance fence).
    let mut items: Vec<Prepared> = Vec::new();
    let mut seen_command = false;
    // Whether the last dispatchable entry prepared as a directional
    // focus/move command: only that finish may leave a verified owned
    // advance standing (see the post-finish clear below).
    let mut final_directional_candidate = false;
    for entry in &entries {
        if !dispatchable(entry) {
            match trace_line(ctx.state, entry) {
                Some(line) => items.push(Prepared::Deferred(line)),
                None => items.push(Prepared::TraceOnly),
            }
            continue;
        }
        let prepared = prepare_entry(&mut ctx, entry, obs.as_ref(), merged, seen_command);
        final_directional_candidate = matches!(
            &prepared,
            Prepared::Command { ctx: finish_ctx, .. }
                if matches!(
                    **finish_ctx,
                    FinishCtx::Directional { .. } | FinishCtx::NoFocus { .. }
                )
        );
        if matches!(prepared, Prepared::Command { .. }) {
            seen_command = true;
        }
        items.push(prepared);
    }
    // Indices of command items, for final-entry and later-select logic.
    let command_positions: Vec<usize> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| match item {
            Prepared::Command { .. } => Some(index),
            _ => None,
        })
        .collect();
    if command_positions.is_empty() {
        for item in items {
            if let Prepared::Deferred(line) = item {
                log_json_at(&log_path, line);
            }
        }
        // Every dispatchable entry was unadmitted at prepare: no final
        // directional target verified, so no owned advance survives.
        ctx.state.snap_advance = None;
        return;
    }
    let commands: Vec<WorldCommand> = items
        .iter()
        .filter_map(|item| match item {
            Prepared::Command { command, .. } => Some(command.clone()),
            _ => None,
        })
        .collect();
    let cursor = super::observation::sample_cursor();
    // Cut sequences allocate contiguously from the owner's next command
    // sequence at dispatch (checked up front in the sequencer), so slot
    // `i` carries sequence `base + i` whenever an outcome exists.
    let seq_base = ctx.state.world.next_command_seq();
    let outcomes = match obs.as_ref() {
        Some(obs) => super::world_tick::run_world_command_batched(
            ctx.state,
            ctx.me,
            ctx.store,
            ctx.dir,
            &obs.observed,
            &obs.retained,
            ctx.areas,
            obs.foreground_hwnd,
            ctx.fulls,
            commands,
            cursor,
        ),
        None => None,
    };
    let outcome_slots: Vec<Option<WorldCommandOutcome>> = match outcomes {
        Some(slots) => slots,
        None => (0..command_positions.len()).map(|_| None).collect(),
    };
    // Later-select / later-history flags per position, for superseded
    // semantics inside the cut. A later slot supersedes only when its
    // own correlated outcome slot was admitted and not typed-Rejected:
    // a refused later select/history never supersedes its predecessor.
    let mut later_select = vec![false; items.len()];
    let mut later_history = vec![false; items.len()];
    let mut seen_select = false;
    let mut seen_history = false;
    for (cmd_index, &position) in command_positions.iter().enumerate().rev() {
        later_select[position] = seen_select;
        later_history[position] = seen_history;
        if let Prepared::Command { ctx, .. } = &items[position]
            && outcome_slots
                .get(cmd_index)
                .and_then(Option::as_ref)
                .is_some_and(|outcome| {
                    !matches!(
                        outcome.result.as_ref(),
                        Some(CommandResult::Rejected { .. })
                    )
                })
        {
            seen_select |= ctx.is_select();
            seen_history |= ctx.is_history();
        }
    }
    // Finish in entry order: deferred logs emit in place; each command
    // settles against its own correlated outcome slot.
    let mut command_index = 0usize;
    for (position, item) in items.into_iter().enumerate() {
        match item {
            Prepared::TraceOnly => {}
            Prepared::Deferred(line) => log_json_at(&log_path, line),
            Prepared::Command {
                ctx: finish_ctx, ..
            } => {
                let slot = outcome_slots.get(command_index);
                let outcome = slot.as_ref().and_then(|slot| slot.as_ref());
                let cmd_seq = seq_base + command_index as u64;
                command_index += 1;
                let is_final = command_positions.last() == Some(&position);
                finish_entry(
                    &mut ctx,
                    obs.as_ref(),
                    *finish_ctx,
                    outcome,
                    Some(cmd_seq),
                    is_final,
                    later_select[position],
                    later_history[position],
                );
            }
        }
    }
    // Only a final directional focus/move finish may leave a verified
    // owned advance standing: any other final family (or an unadmitted
    // final entry) clears it, so a stale continuation cannot arm the
    // next turn. A directional final that verified already set the
    // advance in its finish; one that did not already cleared it.
    if !final_directional_candidate {
        ctx.state.snap_advance = None;
    }
}

/// Whole-cut refusal settle for one entry: its family's existing
/// settle shape with the `foreground-changed` outcome.
fn head_refusal_line(state: &TileLoop, tick: u64, event: &QueuedSnapEvent) -> serde_json::Value {
    let correlation = state.correlation();
    let origin_token = origin_of(event).map(|o| o.token.clone());
    let with_origin = |mut line: serde_json::Value| {
        if let Some(token) = origin_token {
            line["origin"] = serde_json::Value::from(token);
        }
        line
    };
    match event {
        QueuedSnapEvent::Intent(intent) => with_origin(serde_json::json!({
            "event": "snap",
            "tick": tick,
            "correlation": correlation.as_str(),
            "op": intent.op.as_str(),
            "direction": direction_name(intent.direction),
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "foreground-changed",
        })),
        QueuedSnapEvent::Resize(intent) => with_origin(serde_json::json!({
            "event": "resize",
            "tick": tick,
            "correlation": correlation.as_str(),
            "mode": intent.mode.as_str(),
            "direction": direction_name(intent.direction),
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "foreground-changed",
        })),
        QueuedSnapEvent::Maximize(intent) => with_origin(serde_json::json!({
            "event": "maximize-toggle",
            "tick": tick,
            "correlation": correlation.as_str(),
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "foreground-changed",
        })),
        QueuedSnapEvent::Fullscreen(intent) => with_origin(serde_json::json!({
            "event": "fullscreen-toggle",
            "tick": tick,
            "correlation": correlation.as_str(),
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "foreground-changed",
        })),
        QueuedSnapEvent::Float(intent) => with_origin(serde_json::json!({
            "event": "float-toggle",
            "tick": tick,
            "correlation": correlation.as_str(),
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "foreground-changed",
        })),
        QueuedSnapEvent::Sticky(intent) => with_origin(serde_json::json!({
            "event": "sticky-toggle",
            "tick": tick,
            "correlation": correlation.as_str(),
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "foreground-changed",
        })),
        QueuedSnapEvent::Orientation(intent) => with_origin(serde_json::json!({
            "event": "orientation-toggle",
            "tick": tick,
            "correlation": correlation.as_str(),
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "foreground-changed",
        })),
        QueuedSnapEvent::Workspace(intent) => workspace_log(
            state,
            tick,
            intent.op.as_str(),
            intent.index,
            intent.edge.as_str(),
            "foreground-changed",
        ),
        QueuedSnapEvent::WorkspaceHistory(intent) => history_log_line(
            state,
            tick,
            intent.op.as_str(),
            intent.edge.as_str(),
            "foreground-changed",
        ),
        QueuedSnapEvent::WorkspaceSend(intent) => with_origin(serde_json::json!({
            "event": "workspace-send",
            "tick": tick,
            "correlation": correlation.as_str(),
            "delta": intent.delta,
            "follow": intent.follow,
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "foreground-changed",
        })),
        QueuedSnapEvent::WorkspaceOutput(intent) => with_origin(serde_json::json!({
            "event": "workspace-output",
            "tick": tick,
            "correlation": correlation.as_str(),
            "direction": direction_name(intent.direction),
            "follow": intent.follow,
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "foreground-changed",
        })),
        QueuedSnapEvent::WorkspaceMigrate(intent) => with_origin(serde_json::json!({
            "event": "workspace-migrate",
            "tick": tick,
            "correlation": correlation.as_str(),
            "direction": direction_name(intent.direction),
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "foreground-changed",
        })),
        // Launch/tiling segments never ride a cut, and Mask is never
        // dispatchable; the bare shape only guards future variants.
        _ => serde_json::json!({"event": "snap", "tick": tick, "outcome": "foreground-changed"}),
    }
}

/// Shared settle-line builder for the chord toggles (maximize,
/// fullscreen, float, orientation, sticky, resize): the former
/// dispatchers' local `settle` closures, spelled once per event name.
fn chord_settle(
    event: &str,
    tick: u64,
    correlation: &str,
    edge: crate::snapkey::SnapEdge,
    outcome: &str,
) -> serde_json::Value {
    serde_json::json!({
        "event": event,
        "tick": tick,
        "correlation": correlation,
        "edge": edge.as_str(),
        "disposition": "consumed",
        "outcome": outcome,
    })
}

/// History log line in `workspace_history_log`'s exact shape (that
/// helper is private to its module; position reads stay read-only).
fn history_log_line(
    state: &TileLoop,
    tick: u64,
    op: &str,
    edge: &str,
    outcome: &str,
) -> serde_json::Value {
    let (output, workspace) = if state.active_output.is_empty() {
        ("o?".to_owned(), "ws?".to_owned())
    } else {
        let output = state.active_output.clone();
        let workspace = state
            .output_tokens
            .get(&state.active_output)
            .and_then(|wire| state.world.engine().logical_view(wire))
            .unwrap_or_else(|| "ws?".to_owned());
        (output, workspace)
    };
    serde_json::json!({
        "event": "workspace-history",
        "tick": tick,
        "output": output,
        "workspace": workspace,
        "op": op,
        "edge": edge,
        "outcome": outcome,
    })
}
