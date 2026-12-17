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
        from: String,
    },
    Fullscreen {
        tick: u64,
        correlation: String,
        edge: crate::snapkey::SnapEdge,
        origin_token: String,
        from: String,
    },
    Float {
        tick: u64,
        correlation: String,
        edge: crate::snapkey::SnapEdge,
        origin_token: String,
        from: String,
        is_float: bool,
    },
    Orientation {
        tick: u64,
        correlation: String,
        edge: crate::snapkey::SnapEdge,
        origin_token: String,
        from: String,
    },
    Sticky {
        tick: u64,
        correlation: String,
        edge: crate::snapkey::SnapEdge,
        origin_token: String,
        from: String,
    },
    Resize {
        tick: u64,
        correlation: String,
        edge: crate::snapkey::SnapEdge,
        direction: Direction,
        mode: crate::snapkey::ResizeMode,
        origin_token: String,
        from: String,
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
        origin_token: String,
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
    // fresh triple no longer matches cannot carry later cut entries;
    // origin-`None` heads use only the raw check, and zero-stamp
    // (CLI/test) heads keep the baseline per-entry guards.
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
            None => stamp.hwnd == obs.foreground_hwnd,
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
    // Prepare every entry against the shared observation.
    let mut items: Vec<Prepared> = Vec::new();
    for entry in &entries {
        if !dispatchable(entry) {
            match trace_line(ctx.state, entry) {
                Some(line) => items.push(Prepared::Deferred(line)),
                None => items.push(Prepared::TraceOnly),
            }
            continue;
        }
        items.push(prepare_entry(&mut ctx, entry, obs.as_ref(), merged));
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
    // semantics inside the cut.
    let mut later_select = vec![false; items.len()];
    let mut later_history = vec![false; items.len()];
    {
        let mut seen_select = false;
        let mut seen_history = false;
        for index in (0..items.len()).rev() {
            later_select[index] = seen_select;
            later_history[index] = seen_history;
            if let Prepared::Command { ctx, .. } = &items[index] {
                if ctx.is_select() {
                    seen_select = true;
                }
                if ctx.is_history() {
                    seen_history = true;
                }
            }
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
                command_index += 1;
                let is_final = command_positions.last() == Some(&position);
                finish_entry(
                    &mut ctx,
                    obs.as_ref(),
                    *finish_ctx,
                    outcome,
                    is_final,
                    later_select[position],
                    later_history[position],
                );
            }
        }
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

/// Implicit-subject selection for one prepared entry. Discriminator:
/// merged same-stamp cuts ride `CurrentFocus`, which the core resolves
/// against the preceding admitted command's logical effects (rapid
/// input on one raw window, e.g. Right, Right) - but only because the
/// cut head was fresh-verified in `run_cut` (stamp matches live
/// foreground, or an owned continuation revalidated it), so an
/// externally changed foreground refuses the cut instead of silently
/// retargeting. Singleton and drained cuts name their verified window
/// explicitly, continuation included.
fn subject(merged: bool, token: &str) -> tiler_core::directional::WindowSubject {
    if merged {
        tiler_core::directional::WindowSubject::CurrentFocus
    } else {
        tiler_core::directional::WindowSubject::Window(tiler_core::directional::WindowId(
            token.to_owned(),
        ))
    }
}

/// Prepare one dispatchable entry against the shared observation.
/// Mirrors each former per-family dispatcher's gates and command
/// construction exactly; only observation, submission, and finishing
/// moved (shared / batched / per-entry here).
fn prepare_entry(
    ctx: &mut CutCtx<'_>,
    event: &QueuedSnapEvent,
    obs: Option<&CutObs>,
    merged: bool,
) -> Prepared {
    match event {
        QueuedSnapEvent::Intent(intent) => prepare_directional(ctx, intent, obs, merged),
        QueuedSnapEvent::Maximize(intent) => prepare_maximize(ctx, intent, obs, merged),
        QueuedSnapEvent::Fullscreen(intent) => prepare_fullscreen(ctx, intent, obs, merged),
        QueuedSnapEvent::Float(intent) => prepare_float(ctx, intent, obs, merged),
        QueuedSnapEvent::Orientation(intent) => prepare_orientation(ctx, intent, obs, merged),
        QueuedSnapEvent::Sticky(intent) => prepare_sticky(ctx, intent, obs, merged),
        QueuedSnapEvent::Resize(intent) => prepare_resize(ctx, intent, obs, merged),
        QueuedSnapEvent::Workspace(intent) => prepare_workspace(ctx, intent, obs, merged),
        QueuedSnapEvent::WorkspaceHistory(intent) => prepare_history(ctx, intent, obs, merged),
        QueuedSnapEvent::WorkspaceSend(intent) => prepare_send_relative(ctx, intent, obs, merged),
        QueuedSnapEvent::WorkspaceOutput(intent) => {
            prepare_send_directional(ctx, intent, obs, merged)
        }
        QueuedSnapEvent::WorkspaceMigrate(intent) => prepare_migrate(ctx, intent, obs),
        QueuedSnapEvent::Mask(_)
        | QueuedSnapEvent::Launch(_)
        | QueuedSnapEvent::WorkspaceTiling(_) => Prepared::TraceOnly,
    }
}

fn snap_settle(
    tick: u64,
    correlation: &str,
    intent: &crate::snapkey::QueuedIntent,
    outcome: &str,
) -> serde_json::Value {
    serde_json::json!({
        "event": "snap",
        "tick": tick,
        "correlation": correlation,
        "op": intent.op.as_str(),
        "direction": direction_name(intent.direction),
        "edge": intent.edge.as_str(),
        "disposition": "consumed",
        "outcome": outcome,
    })
}

fn prepare_directional(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedIntent,
    obs: Option<&CutObs>,
    merged: bool,
) -> Prepared {
    let state = &mut *ctx.state;
    state.tick += 1;
    let tick = state.tick;
    let correlation = state.correlation().as_str().to_owned();
    let Some(origin) = intent.origin.clone() else {
        if matches!(intent.op, SnapOp::Focus) {
            if obs.is_none() {
                return Prepared::Deferred(snap_settle(
                    tick,
                    &correlation,
                    intent,
                    "observation-failed",
                ));
            }
            return Prepared::Command {
                command: WorldCommand::FocusDirectional {
                    window: tiler_core::world_report::FocusDirectionalSubject::NoFocus,
                    direction: intent.direction,
                },
                ctx: Box::new(FinishCtx::NoFocus {
                    tick,
                    correlation,
                    direction: intent.direction,
                    edge: intent.edge,
                }),
            };
        }
        state.snap_advance = None;
        return Prepared::Deferred(snap_settle(tick, &correlation, intent, "origin-vanished"));
    };
    let Some(obs) = obs else {
        let mut line = snap_settle(tick, &correlation, intent, "observation-failed");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    };
    let (guard, continued) = match crate::snapkey::resolve_origin(
        &origin,
        Some(obs.foreground_hwnd),
        &obs.fresh,
        state.snap_advance.as_ref(),
    ) {
        crate::snapkey::OriginVerdict::Dispatch { continued, guard } => (guard, continued),
        crate::snapkey::OriginVerdict::Reject(reason) => {
            state.snap_advance = None;
            let mut line = snap_settle(tick, &correlation, intent, reason);
            line["origin"] = serde_json::Value::from(origin.token.clone());
            return Prepared::Deferred(line);
        }
    };
    let settled = |outcome: &'static str| {
        let mut line = snap_settle(tick, &correlation, intent, outcome);
        line["origin"] = serde_json::Value::from(origin.token.clone());
        line
    };
    let Some(member_key) = state
        .member_tokens
        .iter()
        .find(|(_, token)| token.as_str() == guard.token.as_str())
        .map(|(key, _)| key.clone())
    else {
        state.snap_advance = None;
        return Prepared::Deferred(settled("unmanaged"));
    };
    if !crate::native_guards::member_matches(&member_key, guard.hwnd, guard.pid, &guard.creation) {
        state.snap_advance = None;
        return Prepared::Deferred(settled("origin-vanished"));
    }
    let from = guard.token.clone();
    let Some(home) = state.member_home(&member_key) else {
        state.snap_advance = None;
        return Prepared::Deferred(settled("unmanaged"));
    };
    if !ctx.areas.iter().any(|a| a.device == home.output) {
        return Prepared::Deferred(settled("unknown-output"));
    }
    if !state.member_tokens.values().any(|token| token == &from) {
        state.snap_advance = None;
        return Prepared::Deferred(settled("unmanaged"));
    }
    let command = match intent.op {
        SnapOp::Focus => WorldCommand::FocusDirectional {
            window: if merged {
                tiler_core::world_report::FocusDirectionalSubject::CurrentFocus
            } else {
                tiler_core::world_report::FocusDirectionalSubject::Window(
                    tiler_core::directional::WindowId(from.clone()),
                )
            },
            direction: intent.direction,
        },
        SnapOp::Move => WorldCommand::MoveDirectional {
            window: subject(merged, &from),
            direction: intent.direction,
            same_axis: same_axis_move_for(state.settings_live.as_ref()),
        },
    };
    Prepared::Command {
        command,
        ctx: Box::new(FinishCtx::Directional {
            tick,
            correlation,
            op: intent.op,
            direction: intent.direction,
            edge: intent.edge,
            origin_token: Some(origin.token.clone()),
            from: Some(from),
            continued,
            member_key: Some(member_key),
        }),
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

fn prepare_maximize(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedMaximizeIntent,
    obs: Option<&CutObs>,
    merged: bool,
) -> Prepared {
    let state = &mut *ctx.state;
    state.tick += 1;
    let tick = state.tick;
    let correlation = state.correlation().as_str().to_owned();
    let settle =
        |outcome: &str| chord_settle("maximize-toggle", tick, &correlation, intent.edge, outcome);
    let Some(origin) = intent.origin.clone() else {
        state.snap_advance = None;
        return Prepared::Deferred(settle("origin-vanished"));
    };
    let Some(obs) = obs else {
        let mut line = settle("observation-failed");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    };
    let guard = match crate::snapkey::resolve_origin(
        &origin,
        Some(obs.foreground_hwnd),
        &obs.fresh,
        state.snap_advance.as_ref(),
    ) {
        crate::snapkey::OriginVerdict::Dispatch { guard, .. } => guard,
        crate::snapkey::OriginVerdict::Reject(reason) => {
            state.snap_advance = None;
            let mut line = settle(reason);
            line["origin"] = serde_json::Value::from(origin.token.clone());
            return Prepared::Deferred(line);
        }
    };
    let Some(member_key) = state
        .member_tokens
        .iter()
        .find(|(_, token)| token.as_str() == guard.token.as_str())
        .map(|(key, _)| key.clone())
    else {
        state.snap_advance = None;
        let mut line = settle("unmanaged");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    };
    if !crate::native_guards::member_matches(&member_key, guard.hwnd, guard.pid, &guard.creation) {
        state.snap_advance = None;
        let mut line = settle("foreground-changed");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    }
    let from = guard.token.clone();
    let live_tag = crate::product_hide::sys::read_member_tag(member_key.hwnd);
    let lifetime_ok = state.member_tags.get(&member_key).is_some_and(|stored| {
        crate::native_guards::visible_lifetime_ok(stored, live_tag.as_deref())
    });
    if !lifetime_ok {
        drop_member_state(state, &member_key);
        let mut line = settle("identity-changed");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    }
    let Some(stored) = state.member_identity.get(&member_key).cloned() else {
        state.snap_advance = None;
        let mut line = settle("unmanaged");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    };
    if !scope_allows(&state.scope, &stored.exe_path)
        || !hosted_gate_allows(
            &stored.exe_path,
            member_key.hwnd,
            stored.pid,
            &state.scope_hosts,
        )
    {
        let mut line = settle("scope-excluded");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        line["window"] = serde_json::Value::from(from);
        return Prepared::Deferred(line);
    }
    Prepared::Command {
        command: WorldCommand::ToggleMaximize {
            window: subject(merged, &from),
        },
        ctx: Box::new(FinishCtx::Maximize {
            tick,
            correlation,
            edge: intent.edge,
            origin_token: origin.token.clone(),
            from,
        }),
    }
}

fn prepare_fullscreen(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedFullscreenIntent,
    obs: Option<&CutObs>,
    merged: bool,
) -> Prepared {
    let state = &mut *ctx.state;
    state.tick += 1;
    let tick = state.tick;
    let correlation = state.correlation().as_str().to_owned();
    let settle = |outcome: &str| {
        chord_settle(
            "fullscreen-toggle",
            tick,
            &correlation,
            intent.edge,
            outcome,
        )
    };
    let Some(origin) = intent.origin.clone() else {
        state.snap_advance = None;
        return Prepared::Deferred(settle("origin-vanished"));
    };
    let Some(obs) = obs else {
        let mut line = settle("observation-failed");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    };
    let guard = match crate::snapkey::resolve_origin(
        &origin,
        Some(obs.foreground_hwnd),
        &obs.fresh,
        state.snap_advance.as_ref(),
    ) {
        crate::snapkey::OriginVerdict::Dispatch { guard, .. } => guard,
        crate::snapkey::OriginVerdict::Reject(reason) => {
            state.snap_advance = None;
            let mut line = settle(reason);
            line["origin"] = serde_json::Value::from(origin.token.clone());
            return Prepared::Deferred(line);
        }
    };
    let Some(member_key) = state
        .member_tokens
        .iter()
        .find(|(_, token)| token.as_str() == guard.token.as_str())
        .map(|(key, _)| key.clone())
    else {
        state.snap_advance = None;
        let mut line = settle("unmanaged");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    };
    if !crate::native_guards::member_matches(&member_key, guard.hwnd, guard.pid, &guard.creation) {
        state.snap_advance = None;
        let mut line = settle("foreground-changed");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    }
    let from = guard.token.clone();
    // Fresh pre-effect revalidation, exactly as the former fullscreen
    // dispatcher: the expected row is the shared observation's eligible
    // row when present, else the retained overlay row.
    let owned_expected: Option<ObservedWindow>;
    let expected = if let Some(found) = obs.observed.iter().find(|w| w.hwnd == member_key.hwnd) {
        found
    } else {
        let Some(row) = obs.retained.iter().find(|r| r.key == member_key) else {
            state.snap_advance = None;
            let mut line = settle("deferred");
            line["origin"] = serde_json::Value::from(origin.token.clone());
            return Prepared::Deferred(line);
        };
        let Some(stored) = state.member_identity.get(&row.key).cloned() else {
            state.snap_advance = None;
            let mut line = settle("unmanaged");
            line["origin"] = serde_json::Value::from(origin.token.clone());
            return Prepared::Deferred(line);
        };
        owned_expected = Some(ObservedWindow {
            hwnd: row.key.hwnd,
            token: row.token.clone(),
            outer: Rect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            },
            visible: Rect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            },
            insets: FrameInsets::default(),
            identity: crate::tiling::ObservedTarget {
                hwnd: row.key.hwnd,
                pid: row.key.pid,
                process_creation: row.key.creation.clone(),
                exe_path: stored.exe_path,
                user_sid: stored.user_sid,
                session_id: stored.session_id,
            },
            facts: row.facts.unwrap_or(crate::tiling::WindowFacts {
                visible: true,
                minimized: false,
                maximized: true,
                cloaked: false,
                elevated: false,
                shell_kind: crate::tiling::ShellKind::Clear,
                tool_window: false,
                owned: false,
                captionless_fullscreen: false,
                no_activate: false,
                topmost: false,
                dialog: false,
            }),
            member_tag: None,
        });
        owned_expected.as_ref().expect("retained expected built")
    };
    let member_tag = state.member_tags.get(&member_key).map(String::as_str);
    if let Err(reason) = revalidate_target(
        expected,
        ctx.me,
        ctx.fulls,
        &mut state.tokens,
        &state.scope,
        member_tag,
        &state.scope_hosts,
        true,
    ) {
        if reason == "identity-changed" {
            drop_member_state(state, &member_key);
        }
        let mut line = settle(reason);
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    }
    Prepared::Command {
        command: WorldCommand::ToggleFullscreen {
            window: subject(merged, &from),
        },
        ctx: Box::new(FinishCtx::Fullscreen {
            tick,
            correlation,
            edge: intent.edge,
            origin_token: origin.token.clone(),
            from,
        }),
    }
}

/// Resolve a chord-target origin for the float/orientation/sticky/resize
/// family, settling rejects in that family's existing shape.
fn resolve_family(
    ctx: &mut CutCtx<'_>,
    event_name: &'static str,
    tick: u64,
    correlation: &str,
    edge: crate::snapkey::SnapEdge,
    origin: &SnapOrigin,
    obs: Option<&CutObs>,
) -> std::result::Result<ChordTarget, Prepared> {
    if obs.is_none() {
        let mut line = chord_settle(event_name, tick, correlation, edge, "observation-failed");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Err(Prepared::Deferred(line));
    }
    let settle = |outcome: &'static str| chord_settle(event_name, tick, correlation, edge, outcome);
    // Reuse the cut's captured foreground/fresh origins: entries in one
    // cut prepare against one observation, so per-entry live re-reads
    // would only re-derive the same values. The lifetime tag proof
    // inside stays a fresh per-entry read.
    match resolve_chord_target(
        ctx.state,
        ctx.areas,
        origin,
        obs.map(|obs| obs.foreground_hwnd),
        obs.map(|obs| obs.fresh.as_slice()),
    ) {
        Ok(target) => Ok(target),
        Err(reject) => {
            let mut line = settle(reject.outcome);
            line["origin"] = serde_json::Value::from(origin.token.clone());
            if let Some(window) = &reject.window {
                line["window"] = serde_json::Value::from(window.clone());
            }
            Err(Prepared::Deferred(line))
        }
    }
}

fn prepare_float(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedFloatIntent,
    obs: Option<&CutObs>,
    merged: bool,
) -> Prepared {
    ctx.state.tick += 1;
    let tick = ctx.state.tick;
    let correlation = ctx.state.correlation().as_str().to_owned();
    let Some(origin) = intent.origin.clone() else {
        ctx.state.snap_advance = None;
        return Prepared::Deferred(chord_settle(
            "float-toggle",
            tick,
            &correlation,
            intent.edge,
            "origin-vanished",
        ));
    };
    let target = match resolve_family(
        ctx,
        "float-toggle",
        tick,
        &correlation,
        intent.edge,
        &origin,
        obs,
    ) {
        Ok(target) => target,
        Err(prepared) => return prepared,
    };
    let state = &mut *ctx.state;
    let ChordTarget {
        from,
        member_key,
        loc,
    } = target;
    let is_float = engine_is_float(state, &loc.output, &loc.workspace, &from);
    let float_rect = if is_float {
        let obs = obs.expect("resolved family implies observation");
        obs.observed
            .iter()
            .find(|w| w.hwnd == member_key.hwnd)
            .map(|w| w.visible)
            .or_else(|| {
                obs.retained
                    .iter()
                    .find(|r| r.key == member_key)
                    .and_then(|row| row.rect)
            })
    } else {
        None
    };
    Prepared::Command {
        command: WorldCommand::Operation(CoreCommand::ToggleFloat {
            window: subject(merged, &from),
            float_rect,
        }),
        ctx: Box::new(FinishCtx::Float {
            tick,
            correlation,
            edge: intent.edge,
            origin_token: origin.token.clone(),
            from,
            is_float,
        }),
    }
}

fn prepare_orientation(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedOrientationIntent,
    obs: Option<&CutObs>,
    merged: bool,
) -> Prepared {
    ctx.state.tick += 1;
    let tick = ctx.state.tick;
    let correlation = ctx.state.correlation().as_str().to_owned();
    let settle = |outcome: &str| {
        chord_settle(
            "orientation-toggle",
            tick,
            &correlation,
            intent.edge,
            outcome,
        )
    };
    let Some(origin) = intent.origin.clone() else {
        ctx.state.snap_advance = None;
        return Prepared::Deferred(settle("origin-vanished"));
    };
    let target = match resolve_family(
        ctx,
        "orientation-toggle",
        tick,
        &correlation,
        intent.edge,
        &origin,
        obs,
    ) {
        Ok(target) => target,
        Err(prepared) => return prepared,
    };
    let state = &mut *ctx.state;
    let ChordTarget {
        from,
        member_key,
        loc,
    } = target;
    let obs = obs.expect("resolved family implies observation");
    let refused = |outcome: &'static str| {
        let mut line = settle(outcome);
        line["origin"] = serde_json::Value::from(origin.token.clone());
        line["window"] = serde_json::Value::from(from.clone());
        Prepared::Deferred(line)
    };
    if !workspace_mode_tiled(state, &loc.output, &loc.workspace) {
        state.snap_advance = None;
        return refused("workspace-floating");
    }
    if state.sticky_of(&member_key) {
        return refused("orientation-refused-sticky");
    }
    if engine_is_float(state, &loc.output, &loc.workspace, &from) {
        return refused("orientation-refused-floating");
    }
    if let Some(refusal) = orientation_overlay_refusal(&obs.observed, &obs.retained, &member_key) {
        return refused(refusal);
    }
    if !state.member_tokens.values().any(|token| token == &from) {
        let mut line = settle("unmanaged");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    }
    if !ctx.areas.iter().any(|a| a.device == loc.output) {
        let mut line = settle("unknown-output");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    }
    Prepared::Command {
        command: WorldCommand::Operation(CoreCommand::ToggleOrientation {
            window: subject(merged, &from),
        }),
        ctx: Box::new(FinishCtx::Orientation {
            tick,
            correlation,
            edge: intent.edge,
            origin_token: origin.token.clone(),
            from,
        }),
    }
}

fn prepare_sticky(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedStickyIntent,
    obs: Option<&CutObs>,
    merged: bool,
) -> Prepared {
    let state = &mut *ctx.state;
    state.tick += 1;
    let tick = state.tick;
    let correlation = state.correlation().as_str().to_owned();
    let Some(origin) = intent.origin.clone() else {
        state.snap_advance = None;
        return Prepared::Deferred(chord_settle(
            "sticky-toggle",
            tick,
            &correlation,
            intent.edge,
            "origin-vanished",
        ));
    };
    let target = match resolve_family(
        ctx,
        "sticky-toggle",
        tick,
        &correlation,
        intent.edge,
        &origin,
        obs,
    ) {
        Ok(target) => target,
        Err(prepared) => return prepared,
    };
    let from = target.from;
    Prepared::Command {
        command: WorldCommand::ToggleSticky {
            window: subject(merged, &from),
        },
        ctx: Box::new(FinishCtx::Sticky {
            tick,
            correlation,
            edge: intent.edge,
            origin_token: origin.token.clone(),
            from,
        }),
    }
}

fn prepare_resize(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedResizeIntent,
    obs: Option<&CutObs>,
    merged: bool,
) -> Prepared {
    ctx.state.tick += 1;
    let tick = ctx.state.tick;
    let correlation = ctx.state.correlation().as_str().to_owned();
    let settle = |outcome: &str| {
        let mut line = chord_settle("resize", tick, &correlation, intent.edge, outcome);
        line["mode"] = serde_json::Value::from(intent.mode.as_str());
        line["direction"] = serde_json::Value::from(direction_name(intent.direction));
        line
    };
    // KDE `!enabled` parity, ahead of the origin gates, as before.
    if !ctx.state.keyboard.takeover {
        return Prepared::Deferred(settle("resize-refused-disabled"));
    }
    let Some(origin) = intent.origin.clone() else {
        ctx.state.snap_advance = None;
        return Prepared::Deferred(settle("origin-vanished"));
    };
    let target = match resolve_family(ctx, "resize", tick, &correlation, intent.edge, &origin, obs)
    {
        Ok(target) => target,
        Err(prepared) => return prepared,
    };
    let state = &mut *ctx.state;
    let ChordTarget {
        from,
        member_key,
        loc,
    } = target;
    let obs = obs.expect("resolved family implies observation");
    let refused = |outcome: &'static str| {
        let mut line = settle(outcome);
        line["origin"] = serde_json::Value::from(origin.token.clone());
        line["window"] = serde_json::Value::from(from.clone());
        Prepared::Deferred(line)
    };
    if state.sticky_of(&member_key) {
        return refused("resize-refused-sticky");
    }
    if engine_is_float(state, &loc.output, &loc.workspace, &from) {
        return refused("resize-refused-floating");
    }
    if !workspace_mode_tiled(state, &loc.output, &loc.workspace) {
        return refused("resize-refused-workspace-floating");
    }
    if let Some(row) = obs.retained.iter().find(|r| r.key == member_key)
        && let Some(cause) = overlay_refusal_for(row)
    {
        return refused(if cause == "fullscreen" {
            "resize-refused-fullscreen"
        } else {
            "resize-refused-maximize"
        });
    }
    if !ctx.areas.iter().any(|a| a.device == loc.output) {
        let mut line = settle("unknown-output");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    }
    let busy = state
        .world
        .engine()
        .retained_transfers()
        .iter()
        .any(|target| match &target.kind {
            tiler_core::world_report::TransferKind::Window(window) => window.0 == from,
            _ => false,
        });
    if busy {
        return refused("resize-refused-busy");
    }
    if !state.member_tokens.values().any(|token| token == &from) {
        let mut line = settle("unmanaged");
        line["origin"] = serde_json::Value::from(origin.token.clone());
        return Prepared::Deferred(line);
    }
    let (press_index, repeat) = crate::tiling::resize_repeat_next(
        state.resize_repeat.clone(),
        &from,
        direction_name(intent.direction),
        intent.mode.as_str(),
    );
    state.resize_repeat = Some(repeat);
    let resize_mode = match intent.mode {
        crate::snapkey::ResizeMode::Inwards => tiler_core::directional::ResizeSelector::Inwards,
        crate::snapkey::ResizeMode::Outwards => tiler_core::directional::ResizeSelector::Outwards,
    };
    Prepared::Command {
        command: WorldCommand::Operation(CoreCommand::Resize {
            window: subject(merged, &from),
            direction: intent.direction,
            mode: resize_mode,
            press_index,
        }),
        ctx: Box::new(FinishCtx::Resize {
            tick,
            correlation,
            edge: intent.edge,
            direction: intent.direction,
            mode: intent.mode,
            origin_token: origin.token.clone(),
            from,
            press_index,
        }),
    }
}

fn prepare_workspace(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedWorkspaceIntent,
    obs: Option<&CutObs>,
    merged: bool,
) -> Prepared {
    let tick = ctx.state.tick;
    if ctx.areas.is_empty() {
        return Prepared::Deferred(serde_json::json!({
            "event": "workspace",
            "op": intent.op.as_str(),
            "index": intent.index,
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "unknown-output",
        }));
    }
    match intent.op {
        WorkspaceOp::Select => {
            let command = if intent.index == 0 {
                WorldCommand::SelectTrailing { output: None }
            } else {
                WorldCommand::SelectNumbered {
                    output: None,
                    index: intent.index,
                }
            };
            Prepared::Command {
                command,
                ctx: Box::new(FinishCtx::Select {
                    tick,
                    op: intent.op,
                    index: intent.index,
                    edge: intent.edge,
                    before: ctx.state.world.core_projections().2,
                }),
            }
        }
        WorkspaceOp::Send => {
            let foreground_hwnd = obs.map(|obs| obs.foreground_hwnd).unwrap_or(0);
            let origin = intent.origin.clone();
            match origin.filter(|o| o.hwnd == foreground_hwnd) {
                Some(o) if !o.token.is_empty() => Prepared::Command {
                    command: WorldCommand::SendNumbered {
                        window: subject(merged, &o.token),
                        source: tiler_core::world_report::SendSource::HomeThenAction,
                        index: intent.index,
                        follow: intent.follow,
                    },
                    ctx: Box::new(FinishCtx::SendNumbered {
                        tick,
                        index: intent.index,
                        edge: intent.edge,
                    }),
                },
                _ => Prepared::Deferred(workspace_log(
                    ctx.state,
                    tick,
                    intent.op.as_str(),
                    intent.index,
                    intent.edge.as_str(),
                    "unmanaged",
                )),
            }
        }
    }
}

fn prepare_history(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedWorkspaceHistoryIntent,
    _obs: Option<&CutObs>,
    _merged: bool,
) -> Prepared {
    let tick = ctx.state.tick;
    if ctx.areas.is_empty() {
        return Prepared::Deferred(serde_json::json!({
            "event": "workspace-history",
            "op": intent.op.as_str(),
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "unknown-output",
        }));
    }
    let command = match intent.op {
        WorkspaceHistoryOp::Previous => WorldCommand::SelectPrevious { output: None },
        WorkspaceHistoryOp::Prev => WorldCommand::SelectRelative {
            output: None,
            delta: -1,
        },
        WorkspaceHistoryOp::Next => WorldCommand::SelectRelative {
            output: None,
            delta: 1,
        },
    };
    Prepared::Command {
        command,
        ctx: Box::new(FinishCtx::History {
            tick,
            op: intent.op,
            edge: intent.edge,
            before: ctx.state.world.core_projections().2,
        }),
    }
}

fn prepare_send_relative(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedWorkspaceSendIntent,
    obs: Option<&CutObs>,
    merged: bool,
) -> Prepared {
    let tick = ctx.state.tick;
    let target = SendTarget::Relative(intent.delta);
    if ctx.areas.is_empty() {
        return Prepared::Deferred(serde_json::json!({
            "event": "workspace-send",
            "delta": intent.delta,
            "follow": intent.follow,
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "unknown-output",
        }));
    }
    let foreground_hwnd = obs.map(|obs| obs.foreground_hwnd).unwrap_or(0);
    let origin = intent.origin.clone();
    match origin.filter(|o| o.hwnd == foreground_hwnd) {
        Some(o) if !o.token.is_empty() => Prepared::Command {
            command: WorldCommand::SendRelative {
                window: subject(merged, &o.token),
                source: tiler_core::world_report::SendSource::HomeThenAction,
                delta: intent.delta,
                follow: intent.follow,
            },
            ctx: Box::new(FinishCtx::SendRelative {
                tick,
                delta: intent.delta,
                edge: intent.edge,
            }),
        },
        _ => Prepared::Deferred(workspace_log(
            ctx.state,
            tick,
            target.log_op(),
            target.log_index(),
            intent.edge.as_str(),
            "unmanaged",
        )),
    }
}

fn prepare_send_directional(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedWorkspaceOutputIntent,
    obs: Option<&CutObs>,
    merged: bool,
) -> Prepared {
    let tick = ctx.state.tick;
    let foreground_hwnd = obs.map(|obs| obs.foreground_hwnd).unwrap_or(0);
    let origin = intent.origin.clone();
    let Some(o) = origin.filter(|o| o.hwnd == foreground_hwnd && !o.token.is_empty()) else {
        return Prepared::Deferred(serde_json::json!({
            "event": "workspace-output",
            "tick": tick,
            "direction": direction_name(intent.direction),
            "follow": intent.follow,
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": "unmanaged",
        }));
    };
    Prepared::Command {
        command: WorldCommand::SendDirectional {
            window: subject(merged, &o.token),
            direction: intent.direction,
            follow: intent.follow,
        },
        ctx: Box::new(FinishCtx::SendDirectional {
            tick,
            direction: intent.direction,
            edge: intent.edge,
            follow: intent.follow,
            origin_token: o.token.clone(),
        }),
    }
}

fn prepare_migrate(
    ctx: &mut CutCtx<'_>,
    intent: &crate::snapkey::QueuedWorkspaceMigrateIntent,
    _obs: Option<&CutObs>,
) -> Prepared {
    ctx.state.tick += 1;
    let tick = ctx.state.tick;
    let refused = |outcome: &str| {
        Prepared::Deferred(serde_json::json!({
            "event": "workspace-migrate",
            "tick": tick,
            "direction": direction_name(intent.direction),
            "edge": intent.edge.as_str(),
            "disposition": "consumed",
            "outcome": outcome,
        }))
    };
    if let Some(outcome) = scope_sends::migration_scope_refusal(ctx.state) {
        return refused(outcome);
    }
    Prepared::Command {
        command: WorldCommand::MigrateDirectional {
            direction: intent.direction,
        },
        ctx: Box::new(FinishCtx::Migrate {
            tick,
            direction: intent.direction,
            edge: intent.edge,
        }),
    }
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

#[allow(clippy::too_many_arguments)]
fn finish_entry(
    ctx: &mut CutCtx<'_>,
    obs: Option<&CutObs>,
    finish: FinishCtx,
    outcome: Option<&WorldCommandOutcome>,
    is_final: bool,
    later_select: bool,
    later_history: bool,
) {
    let log_path = ctx.state.log_path.clone();
    match finish {
        FinishCtx::Directional {
            tick,
            correlation,
            op,
            direction,
            edge,
            origin_token,
            from,
            continued,
            member_key,
        } => finish_directional(
            ctx,
            obs,
            &log_path,
            tick,
            &correlation,
            op,
            direction,
            edge,
            origin_token.as_deref(),
            from.as_deref(),
            continued,
            member_key.as_ref(),
            outcome,
            is_final,
        ),
        FinishCtx::NoFocus {
            tick,
            correlation,
            direction,
            edge,
        } => finish_no_focus(
            ctx,
            obs,
            &log_path,
            tick,
            &correlation,
            direction,
            edge,
            outcome,
            is_final,
        ),
        FinishCtx::Maximize {
            tick,
            correlation,
            edge,
            origin_token,
            from,
        } => {
            finish_toggle(
                ctx,
                &log_path,
                "maximize-toggle",
                tick,
                &correlation,
                edge,
                &origin_token,
                &from,
                outcome,
                tiler_core::world_report::StateProperty::Maximized,
                "maximize",
            );
        }
        FinishCtx::Fullscreen {
            tick,
            correlation,
            edge,
            origin_token,
            from,
        } => {
            finish_toggle(
                ctx,
                &log_path,
                "fullscreen-toggle",
                tick,
                &correlation,
                edge,
                &origin_token,
                &from,
                outcome,
                tiler_core::world_report::StateProperty::Fullscreen,
                "fullscreen",
            );
        }
        FinishCtx::Sticky {
            tick,
            correlation,
            edge,
            origin_token,
            from,
        } => {
            finish_toggle(
                ctx,
                &log_path,
                "sticky-toggle",
                tick,
                &correlation,
                edge,
                &origin_token,
                &from,
                outcome,
                tiler_core::world_report::StateProperty::Sticky,
                "sticky",
            );
        }
        FinishCtx::Float {
            tick,
            correlation,
            edge,
            origin_token,
            from,
            is_float,
        } => {
            finish_float(
                ctx,
                &log_path,
                tick,
                &correlation,
                edge,
                &origin_token,
                &from,
                is_float,
                outcome,
            );
        }
        FinishCtx::Orientation {
            tick,
            correlation,
            edge,
            origin_token,
            from,
        } => {
            let outcome_str = match outcome {
                Some(reply) => {
                    let changed = obs.is_some_and(|obs| {
                        reply.reply.windows.iter().any(|row| {
                            row.allocation.is_some_and(|alloc| {
                                obs.observed
                                    .iter()
                                    .find(|w| w.token == row.lifetime.0)
                                    .is_none_or(|w| w.visible != alloc)
                            })
                        })
                    });
                    if changed {
                        "orientation-applied"
                    } else {
                        "orientation-noop"
                    }
                }
                None => "orientation-unverified",
            };
            let mut line =
                chord_settle("orientation-toggle", tick, &correlation, edge, outcome_str);
            line["origin"] = serde_json::Value::from(origin_token);
            line["window"] = serde_json::Value::from(from);
            log_json_at(&log_path, line);
        }
        FinishCtx::Resize {
            tick,
            correlation,
            edge,
            direction,
            mode,
            origin_token,
            from,
            press_index,
        } => {
            let outcome_str = if outcome.is_some() {
                "resize-applied"
            } else {
                "resize-unverified"
            };
            let mut line = chord_settle("resize", tick, &correlation, edge, outcome_str);
            line["mode"] = serde_json::Value::from(mode.as_str());
            line["direction"] = serde_json::Value::from(direction_name(direction));
            line["origin"] = serde_json::Value::from(origin_token);
            line["window"] = serde_json::Value::from(from);
            line["press_index"] = serde_json::Value::from(press_index);
            log_json_at(&log_path, line);
        }
        FinishCtx::Select {
            tick,
            op,
            index,
            edge,
            before,
        } => {
            if later_select && outcome.is_some() {
                log_json_at(
                    &log_path,
                    workspace_log(
                        ctx.state,
                        tick,
                        op.as_str(),
                        index,
                        edge.as_str(),
                        "superseded",
                    ),
                );
                return;
            }
            let line = match outcome {
                Some(applied) => {
                    ctx.state.tick += 1;
                    match super::history::resolved_select_view(ctx.state, &before, &applied.reply) {
                        Some((device, view)) => super::history::select_resolved_log(
                            "workspace",
                            tick,
                            &device,
                            &view,
                            op.as_str(),
                            index,
                            edge.as_str(),
                            "ok",
                        ),
                        None => {
                            workspace_log(ctx.state, tick, op.as_str(), index, edge.as_str(), "ok")
                        }
                    }
                }
                None => workspace_log(
                    ctx.state,
                    tick,
                    op.as_str(),
                    index,
                    edge.as_str(),
                    "unverified",
                ),
            };
            log_json_at(&log_path, line);
        }
        FinishCtx::SendNumbered { tick, index, edge } => {
            let outcome_str = if outcome.is_some() {
                ctx.state.tick += 1;
                "ok"
            } else {
                "unverified"
            };
            log_json_at(
                &log_path,
                workspace_log(ctx.state, tick, "send", index, edge.as_str(), outcome_str),
            );
        }
        FinishCtx::SendRelative { tick, delta, edge } => {
            let target = SendTarget::Relative(delta);
            let outcome_str = if outcome.is_some() {
                ctx.state.tick += 1;
                "ok"
            } else {
                "unverified"
            };
            log_json_at(
                &log_path,
                workspace_log(
                    ctx.state,
                    tick,
                    target.log_op(),
                    target.log_index(),
                    edge.as_str(),
                    outcome_str,
                ),
            );
        }
        FinishCtx::SendDirectional {
            tick,
            direction,
            edge,
            follow,
            origin_token,
        } => {
            let outcome_str = if outcome.is_some() {
                ctx.state.tick += 1;
                "send-applied"
            } else {
                "send-unverified"
            };
            log_json_at(
                &log_path,
                serde_json::json!({
                    "event": "workspace-output",
                    "tick": tick,
                    "direction": direction_name(direction),
                    "follow": follow,
                    "edge": edge.as_str(),
                    "disposition": "consumed",
                    "outcome": outcome_str,
                    "origin": origin_token,
                }),
            );
        }
        FinishCtx::History {
            tick,
            op,
            edge,
            before,
        } => {
            if later_history && outcome.is_some() {
                log_json_at(
                    &log_path,
                    history_log_line(ctx.state, tick, op.as_str(), edge.as_str(), "superseded"),
                );
                return;
            }
            let line = match outcome {
                Some(applied) => {
                    ctx.state.tick += 1;
                    match super::history::resolved_select_view(ctx.state, &before, &applied.reply) {
                        Some((device, view)) => super::history::select_resolved_log(
                            "workspace-history",
                            tick,
                            &device,
                            &view,
                            op.as_str(),
                            0,
                            edge.as_str(),
                            "ok",
                        ),
                        None => history_log_line(ctx.state, tick, op.as_str(), edge.as_str(), "ok"),
                    }
                }
                None => history_log_line(ctx.state, tick, op.as_str(), edge.as_str(), "unverified"),
            };
            log_json_at(&log_path, line);
        }
        FinishCtx::Migrate {
            tick,
            direction,
            edge,
        } => {
            let outcome_str = if outcome
                .and_then(|reply| reply.result.as_ref())
                .is_some_and(|result| matches!(result, CommandResult::Migration { .. }))
            {
                "migrate-applied"
            } else {
                "migrate-unverified"
            };
            log_json_at(
                &log_path,
                serde_json::json!({
                    "event": "workspace-migrate",
                    "tick": tick,
                    "direction": direction_name(direction),
                    "edge": edge.as_str(),
                    "disposition": "consumed",
                    "outcome": outcome_str,
                }),
            );
        }
    }
}

// Eleven inputs are the settled line's disjoint products; bundling would
// hide which finish facts each toggle family settles against.
#[allow(clippy::too_many_arguments)]
fn finish_toggle(
    _ctx: &mut CutCtx<'_>,
    log_path: &crate::owner_log::OwnerLog,
    event: &str,
    tick: u64,
    correlation: &str,
    edge: crate::snapkey::SnapEdge,
    origin_token: &str,
    from: &str,
    outcome: Option<&WorldCommandOutcome>,
    property: tiler_core::world_report::StateProperty,
    toggle: &'static str,
) {
    let (outcome_str, target) =
        super::keyboard_overlays::state_toggle_labels(outcome, from, property, toggle);
    let mut line = chord_settle(event, tick, correlation, edge, outcome_str);
    line["target"] = serde_json::Value::from(target);
    line["origin"] = serde_json::Value::from(origin_token);
    line["window"] = serde_json::Value::from(from);
    if let Some(CommandResult::Rejected { kind }) =
        outcome.and_then(|outcome| outcome.result.as_ref())
    {
        line["cause"] = serde_json::Value::from(kind.as_str());
    }
    log_json_at(log_path, line);
}

// Nine inputs are the settled line's disjoint products; bundling would
// hide which finish facts the float settle reads.
#[allow(clippy::too_many_arguments)]
fn finish_float(
    ctx: &mut CutCtx<'_>,
    log_path: &crate::owner_log::OwnerLog,
    tick: u64,
    correlation: &str,
    edge: crate::snapkey::SnapEdge,
    origin_token: &str,
    from: &str,
    is_float: bool,
    outcome: Option<&WorldCommandOutcome>,
) {
    if let Some(outcome) = outcome
        && let Some(row) = outcome
            .reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == from)
        && row.floating
        && let Some(frame) = row.effective_frame.or(row.allocation)
    {
        ctx.state.float_rects.insert(from.to_owned(), frame);
    }
    let (outcome_str, target) = match outcome {
        None => (
            "float-unverified",
            if is_float { "unfloated" } else { "floated" },
        ),
        Some(outcome) => match outcome.result.as_ref() {
            Some(CommandResult::Float { no_space: true, .. }) => ("unfloat-no-space", "floated"),
            Some(CommandResult::Float { rect: Some(_), .. }) => ("float-applied", "floated"),
            Some(CommandResult::Float { rect: None, .. }) => ("unfloat-applied", "unfloated"),
            Some(CommandResult::Rejected { .. }) => ("rejected", "float"),
            _ => ("float-applied", "floated"),
        },
    };
    let mut line = chord_settle("float-toggle", tick, correlation, edge, outcome_str);
    line["origin"] = serde_json::Value::from(origin_token);
    line["window"] = serde_json::Value::from(from);
    line["target"] = serde_json::Value::from(target);
    if let Some(CommandResult::Rejected { kind }) =
        outcome.and_then(|outcome| outcome.result.as_ref())
    {
        line["cause"] = serde_json::Value::from(kind.as_str());
    }
    log_json_at(log_path, line);
}

// Nine inputs are the settled line's disjoint fields; bundling would hide
// which facts the snap settle line carries.
#[allow(clippy::too_many_arguments)]
fn directional_line(
    tick: u64,
    correlation: &str,
    op: SnapOp,
    direction: Direction,
    edge: crate::snapkey::SnapEdge,
    outcome: &str,
    origin_token: Option<&str>,
    from: Option<&str>,
    continued: bool,
) -> serde_json::Value {
    let mut line = serde_json::json!({
        "event": "snap",
        "tick": tick,
        "correlation": correlation,
        "op": op.as_str(),
        "direction": direction_name(direction),
        "edge": edge.as_str(),
        "disposition": "consumed",
        "outcome": outcome,
    });
    if let Some(token) = origin_token {
        line["origin"] = serde_json::Value::from(token);
    }
    if let Some(window) = from {
        line["window"] = serde_json::Value::from(window);
        line["continued"] = serde_json::Value::from(continued);
    }
    line
}

#[allow(clippy::too_many_arguments)]
fn finish_directional(
    ctx: &mut CutCtx<'_>,
    obs: Option<&CutObs>,
    log_path: &crate::owner_log::OwnerLog,
    tick: u64,
    correlation: &str,
    op: SnapOp,
    direction: Direction,
    edge: crate::snapkey::SnapEdge,
    origin_token: Option<&str>,
    from: Option<&str>,
    continued: bool,
    member_key: Option<&crate::native_guards::WindowKey>,
    outcome: Option<&WorldCommandOutcome>,
    is_final: bool,
) {
    let state = &mut *ctx.state;
    let line_for = |outcome_str: &str| {
        directional_line(
            tick,
            correlation,
            op,
            direction,
            edge,
            outcome_str,
            origin_token,
            from,
            continued,
        )
    };
    if let Some(CommandResult::Directional {
        outcome: dir_outcome,
        target,
        rect,
        cause,
    }) = outcome.and_then(|outcome| outcome.result.clone())
    {
        use tiler_core::world_directional::DirectionalOutcome as O;
        match op {
            SnapOp::Focus => match dir_outcome {
                O::FocusRefusedFloating
                | O::FocusRefusedWorkspaceFloating
                | O::FocusRefusedMaximize
                | O::FocusFloatRetained
                | O::FocusFloatRefusedStale => {
                    state.snap_advance = None;
                    let mut line = line_for(dir_outcome.as_str());
                    if dir_outcome == O::FocusFloatRetained {
                        line["reason"] = serde_json::Value::from("no-target");
                    }
                    if let Some(cause) = cause {
                        line["cause"] = serde_json::Value::from(cause);
                    }
                    log_json_at(log_path, line);
                }
                O::FocusFloatApplied => {
                    let Some(target) = target else {
                        state.snap_advance = None;
                        log_json_at(log_path, line_for("focus-float-refused-stale"));
                        return;
                    };
                    if is_final {
                        let verified = obs.is_some_and(|obs| {
                            super::keyboard_directional::foreground_matches(
                                state,
                                &obs.observed,
                                &obs.retained,
                                &target.0,
                            )
                        });
                        if verified {
                            if let Some(obs) = obs {
                                note_focus_advance(state, &obs.observed, &obs.retained, &target.0);
                            }
                            log_json_at(log_path, line_for("focus-float-applied"));
                        } else {
                            state.snap_advance = None;
                            log_json_at(log_path, line_for("focus-unverified"));
                        }
                    } else {
                        log_json_at(log_path, line_for("focus-float-applied"));
                    }
                }
                _ => {
                    state.snap_advance = None;
                    let mut line = line_for(dir_outcome.as_str());
                    if let Some(cause) = cause {
                        line["cause"] = serde_json::Value::from(cause);
                    }
                    log_json_at(log_path, line);
                }
            },
            SnapOp::Move => match dir_outcome {
                O::NeedClear => {
                    state.snap_advance = None;
                    let mut line = line_for("move-maximize-clear");
                    line["result"] = serde_json::Value::from("pending");
                    log_json_at(log_path, line);
                }
                O::MoveFloatApplied => {
                    if rect.is_none() {
                        state.snap_advance = None;
                        log_json_at(log_path, line_for("move-float-refused-invalid-geometry"));
                        return;
                    }
                    if is_final && let (Some(obs), Some(from_token)) = (obs, from) {
                        if super::keyboard_directional::foreground_matches(
                            state,
                            &obs.observed,
                            &obs.retained,
                            from_token,
                        ) {
                            note_focus_advance(state, &obs.observed, &obs.retained, from_token);
                        } else {
                            state.snap_advance = None;
                        }
                    }
                    let mut line = line_for("move-float-dispatched");
                    line["core_outcome"] = serde_json::Value::from("move-float-applied");
                    log_json_at(log_path, line);
                }
                _ => {
                    state.snap_advance = None;
                    let mut line = line_for(dir_outcome.as_str());
                    if let Some(cause) = cause {
                        line["cause"] = serde_json::Value::from(cause);
                    }
                    log_json_at(log_path, line);
                }
            },
        }
        return;
    }
    // Tiled world outcome: the final entry verifies arrival and the
    // foreground exactly as the former sequential dispatcher; a
    // non-final entry settles from admission alone (its effect rides
    // the cut's final incorporated reply).
    match op {
        SnapOp::Focus => {
            let target = outcome.and_then(|outcome| {
                outcome
                    .reply
                    .focus_request
                    .as_ref()
                    .filter(|request| {
                        request.cause
                            == tiler_core::world_report::FocusRequestCause::ExplicitCommand
                    })
                    .map(|request| request.target.0.clone())
            });
            let Some(target) = target else {
                state.snap_advance = None;
                log_json_at(log_path, line_for("unchanged"));
                return;
            };
            let outcome_str = if is_final {
                let verified = obs.is_some_and(|obs| {
                    super::keyboard_directional::foreground_matches(
                        state,
                        &obs.observed,
                        &obs.retained,
                        &target,
                    )
                });
                if verified {
                    if let Some(obs) = obs {
                        note_focus_advance(state, &obs.observed, &obs.retained, &target);
                    }
                    "focus-ok"
                } else {
                    state.snap_advance = None;
                    "focus-unverified"
                }
            } else {
                "focus-ok"
            };
            log_json_at(log_path, line_for(outcome_str));
        }
        SnapOp::Move => {
            let Some(reply) = outcome.map(|outcome| &outcome.reply) else {
                state.snap_advance = None;
                log_json_at(log_path, line_for("move-unverified"));
                return;
            };
            if !is_final {
                log_json_at(log_path, line_for("move-applied"));
                return;
            }
            let (Some(obs), Some(from_token), Some(key)) = (obs, from, member_key) else {
                state.snap_advance = None;
                log_json_at(log_path, line_for("move-unverified"));
                return;
            };
            let arrived = drop_arrival_verified(
                state, ctx.me, ctx.fulls, ctx.areas, reply, from_token, key.hwnd, None,
            );
            if !arrived {
                state.snap_advance = None;
                log_json_at(log_path, line_for("move-unverified"));
                return;
            }
            if let Some(target_frame) = reply
                .windows
                .iter()
                .find(|w| w.lifetime.0 == from_token)
                .and_then(|row| row.effective_frame)
            {
                let changed = obs
                    .observed
                    .iter()
                    .find(|w| w.token == from_token)
                    .is_none_or(|w| w.visible != target_frame);
                if !changed {
                    state.snap_advance = None;
                    log_json_at(log_path, line_for("move-noop"));
                    return;
                }
            }
            if super::keyboard_directional::foreground_matches(
                state,
                &obs.observed,
                &obs.retained,
                from_token,
            ) {
                note_focus_advance(state, &obs.observed, &obs.retained, from_token);
            } else {
                state.snap_advance = None;
            }
            log_json_at(log_path, line_for("move-applied"));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_no_focus(
    ctx: &mut CutCtx<'_>,
    obs: Option<&CutObs>,
    log_path: &crate::owner_log::OwnerLog,
    tick: u64,
    correlation: &str,
    direction: Direction,
    edge: crate::snapkey::SnapEdge,
    outcome: Option<&WorldCommandOutcome>,
    is_final: bool,
) {
    let state = &mut *ctx.state;
    let line_for = |outcome_str: &str| {
        serde_json::json!({
            "event": "snap",
            "tick": tick,
            "correlation": correlation,
            "op": "focus",
            "direction": direction_name(direction),
            "edge": edge.as_str(),
            "disposition": "consumed",
            "outcome": outcome_str,
        })
    };
    if let Some(CommandResult::Directional {
        outcome: dir_outcome,
        cause,
        ..
    }) = outcome.and_then(|outcome| outcome.result.clone())
    {
        state.snap_advance = None;
        let mut line = line_for(dir_outcome.as_str());
        if let Some(cause) = cause {
            line["cause"] = serde_json::Value::from(cause);
        }
        log_json_at(log_path, line);
        return;
    }
    let target = outcome.and_then(|outcome| {
        outcome
            .reply
            .focus_request
            .as_ref()
            .filter(|request| {
                request.cause == tiler_core::world_report::FocusRequestCause::ExplicitCommand
            })
            .map(|request| request.target.0.clone())
    });
    let Some(target) = target else {
        state.snap_advance = None;
        log_json_at(log_path, line_for("unchanged"));
        return;
    };
    let outcome_str = if is_final {
        let verified = obs.is_some_and(|obs| {
            super::keyboard_directional::foreground_matches(
                state,
                &obs.observed,
                &obs.retained,
                &target,
            )
        });
        if verified {
            if let Some(obs) = obs {
                note_focus_advance(state, &obs.observed, &obs.retained, &target);
            }
            "focus-ok"
        } else {
            state.snap_advance = None;
            "focus-unverified"
        }
    } else {
        "focus-ok"
    };
    log_json_at(log_path, line_for(outcome_str));
}
