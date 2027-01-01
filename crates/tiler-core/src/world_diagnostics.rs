//! Internal resize/trace diagnostics: bounded refusal lines and trace-only
//! records routed through an optional, instance-scoped [`DiagnosticSink`]
//! supplied by the host per run (see §2.1 of
//! `docs/changes/observability-and-diagnostics.md`). Core never writes to
//! process stderr and holds no process-global trace gate: with no sink
//! attached, or with a sink whose `debug_enabled()` is false, trace
//! helpers return before constructing any payload.

use crate::directional::WindowId;
use crate::world_engine::WorldState;
use crate::world_report::{CommandRejectKind, WorldCommand, WorldReportV4};
use crate::world_transaction::WorldTransaction;

/// Diagnostic bound for one resize-refusal record payload, suffix included.
const RESIZE_REFUSAL_DIAG_MAX: usize = 960;
/// Staged domain rows rendered into one resize-refusal line.
const RESIZE_REFUSAL_DIAG_ROWS: usize = 4;
/// Root shares rendered into one resize-refusal line.
const RESIZE_REFUSAL_DIAG_SHARES: usize = 8;
/// Leaves scanned to locate the focused leaf.
const RESIZE_REFUSAL_DIAG_LEAVES: usize = 16;
/// Truncation marker; the byte cap reserves exactly this length.
const RESIZE_REFUSAL_DIAG_CUT: &str = "...";

/// Diagnostic bound for one generic per-command refusal payload, suffix
/// included. Covers the whole rejected-command evidence (executing identity
/// plus the verbatim internal kind); resize commands additionally keep their
/// existing detail line below.
const COMMAND_REFUSAL_DIAG_MAX: usize = 512;

/// Severity of a [`DiagnosticRecord`]. `Warn` records (command and resize
/// refusals) are emitted whenever a sink is attached; `Debug` records are
/// gated on [`DiagnosticSink::debug_enabled`] before any formatting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DiagnosticLevel {
    Warn,
    Info,
    Debug,
}

/// Closed vocabulary of core diagnostic records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticKind {
    CommandRefused,
    CommandNoEffect,
    ResumeProofRefused,
    ResizeRefused,
    FocusTrace,
    SettlementTrace,
    DragPreviewTrace,
    RetainedStateTrace,
}

/// One sanitized diagnostic record. `fields` is a pre-sanitized, bounded,
/// single-line `key=value` payload carrying no titles or paths; it borrows
/// the caller's formatting buffer and is valid only for the `emit` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagnosticRecord<'a> {
    pub level: DiagnosticLevel,
    pub kind: DiagnosticKind,
    pub fields: &'a str,
}

/// Optional host-supplied diagnostic sink.
///
/// Core performs zero formatting and zero allocations for `Debug` records
/// when `debug_enabled()` returns `false` or when no sink is attached.
/// Emission takes `&mut self` (spec §2.1), so plain collecting sinks need
/// no interior mutability; `debug_enabled` stays `&self` so callers can
/// gate formatting through shared references. `Option<&mut dyn
/// DiagnosticSink>` is the entry path: a sink is handed to one run at a
/// time and reborrowed down the call chain. Implementations must not
/// panic on `emit` in production paths; the host owns pacing, buffering,
/// and failure isolation.
pub trait DiagnosticSink {
    fn debug_enabled(&self) -> bool;
    fn emit(&mut self, record: DiagnosticRecord<'_>);
}

/// Whether trace (Debug-level) records are enabled for `sink`: attached
/// and reporting `debug_enabled()`. Callers gate formatting on this so the
/// disabled path constructs no `String` or `Vec`.
pub(crate) fn trace_enabled(sink: Option<&mut dyn DiagnosticSink>) -> bool {
    sink.is_some_and(|sink| sink.debug_enabled())
}

/// Reborrow an optional sink with the trait-object lifetime shortened to
/// the reborrow region `'b`. Plain `Option::as_deref_mut` keeps the
/// original object bound, which forces maximal-region inference at
/// sequential gate+emit sites; the explicit coercion here keeps each
/// reborrow scoped to its call while the underlying sink outlives it.
pub(crate) fn reborrow_sink<'b, 'd>(
    sink: &'b mut Option<&'d mut dyn DiagnosticSink>,
) -> Option<&'b mut (dyn DiagnosticSink + 'b)> {
    match sink {
        Some(sink) => Some(&mut **sink as &mut (dyn DiagnosticSink + 'b)),
        None => None,
    }
}

/// Emit one already-formatted trace record when a sink is attached (the
/// caller has already gated formatting on [`trace_enabled`]).
pub(crate) fn emit_trace(sink: Option<&mut dyn DiagnosticSink>, kind: DiagnosticKind, line: &str) {
    if let Some(sink) = sink {
        sink.emit(DiagnosticRecord {
            level: DiagnosticLevel::Debug,
            kind,
            fields: line,
        });
    }
}

/// Emit one already-formatted accepted-outcome record when a sink is
/// attached. Accepted no-effect outcomes are `Info`-level: not gated on
/// `debug_enabled()`, so a caller formats them only when a sink is present.
pub(crate) fn emit_info(sink: Option<&mut dyn DiagnosticSink>, kind: DiagnosticKind, line: &str) {
    if let Some(sink) = sink {
        sink.emit(DiagnosticRecord {
            level: DiagnosticLevel::Info,
            kind,
            fields: line,
        });
    }
}

/// Emit one already-formatted refusal record when a sink is attached.
/// Refusals are `Warn`-level: they are not gated on `debug_enabled()`, so
/// a caller formats them only when a sink is present at all.
pub(crate) fn emit_refusal(
    sink: Option<&mut dyn DiagnosticSink>,
    kind: DiagnosticKind,
    line: &str,
) {
    if let Some(sink) = sink {
        sink.emit(DiagnosticRecord {
            level: DiagnosticLevel::Warn,
            kind,
            fields: line,
        });
    }
}

/// Test sink collecting records in emission order. `emit` records
/// unconditionally when called, so a test asserting emptiness with
/// `debug_enabled == false` pins the core-side gate, not this sink.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct VecSink {
    enabled: bool,
    pub(crate) records: Vec<(DiagnosticLevel, DiagnosticKind, String)>,
}

#[cfg(test)]
impl VecSink {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            records: Vec::new(),
        }
    }

    /// Payloads of one kind, in emission order.
    pub(crate) fn lines(&self, kind: DiagnosticKind) -> Vec<String> {
        self.records
            .iter()
            .filter(|(_, k, _)| *k == kind)
            .map(|(_, _, fields)| fields.clone())
            .collect()
    }

    /// All payloads, in emission order.
    pub(crate) fn fields(&self) -> Vec<String> {
        self.records
            .iter()
            .map(|(_, _, fields)| fields.clone())
            .collect()
    }

    /// Record count across all kinds and levels.
    pub(crate) fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether any record was emitted.
    pub(crate) fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

#[cfg(test)]
impl DiagnosticSink for VecSink {
    fn debug_enabled(&self) -> bool {
        self.enabled
    }

    fn emit(&mut self, record: DiagnosticRecord<'_>) {
        self.records
            .push((record.level, record.kind, record.fields.to_owned()));
    }
}

/// Sanitized opaque id for diagnostics: the validated value or `-`.
pub(crate) fn diag_id(value: &str) -> &str {
    if crate::bounds::is_opaque_id(value) {
        value
    } else {
        "-"
    }
}

/// Sanitized closed-vocabulary token for diagnostics: lowercase/dash or `-`.
fn diag_token(value: &str, max: usize) -> &str {
    if !value.is_empty()
        && value.len() <= max
        && value.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
    {
        value
    } else {
        "-"
    }
}

/// Closed-vocabulary op token for a per-command refusal diagnostic: the
/// top-level world command name, or the core `op` token for the operation
/// route. Admission validates every shape, so every arm is reachable;
/// `Implicit` unwraps to its payload (bookkeeping normally resolves it
/// first, so that path only sees the raw inline spelling).
fn diag_command_op(command: &WorldCommand) -> &'static str {
    match command {
        WorldCommand::Focus { .. } => "focus",
        WorldCommand::Send { .. } => "send",
        WorldCommand::SelectWorkspace { .. } => "select-workspace",
        WorldCommand::SelectDetached { .. } => "select-detached",
        WorldCommand::SelectNumbered { .. } => "select-numbered",
        WorldCommand::SelectRelative { .. } => "select-relative",
        WorldCommand::SelectPrevious { .. } => "select-previous",
        WorldCommand::SelectTrailing { .. } => "select-trailing",
        WorldCommand::SendRelative { .. } => "send-relative",
        WorldCommand::SendNumbered { .. } => "send-numbered",
        WorldCommand::SetWorkspaceTiling { .. } => "set-workspace-tiling",
        WorldCommand::ToggleWorkspaceTiling { .. } | WorldCommand::ToggleActiveWorkspaceTiling => {
            "toggle-workspace-tiling"
        }
        WorldCommand::MigrateWorkspace { .. } => "migrate-workspace",
        WorldCommand::FocusDirectional { .. } => "focus-directional",
        WorldCommand::MoveDirectional { .. } => "move-directional",
        WorldCommand::SendDirectional { .. } => "send-directional",
        WorldCommand::MigrateDirectional { .. } => "migrate-directional",
        WorldCommand::ToggleMaximize { .. } => "toggle-maximize",
        WorldCommand::SetSticky { .. } => "set-sticky",
        WorldCommand::ToggleSticky { .. } => "toggle-sticky",
        WorldCommand::SetFullscreen { .. } => "set-fullscreen",
        WorldCommand::ToggleFullscreen { .. } => "toggle-fullscreen",
        WorldCommand::Operation(core) => core.op(),
    }
}

/// Window subject of a per-command refusal diagnostic, when the command
/// names one. Execution-time-focus and no-focus subjects return `None`.
pub(crate) fn diag_command_subject(command: &WorldCommand) -> Option<&str> {
    use crate::boundary::CoreCommand;
    use crate::directional::WindowSubject;
    use crate::world_report::FocusDirectionalSubject;
    match command {
        WorldCommand::Focus {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::Send {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::SendRelative {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::SendNumbered {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::FocusDirectional {
            window: FocusDirectionalSubject::Window(window),
            ..
        }
        | WorldCommand::MoveDirectional {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::SendDirectional {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::ToggleMaximize {
            window: WindowSubject::Window(window),
        }
        | WorldCommand::SetSticky {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::ToggleSticky {
            window: WindowSubject::Window(window),
        }
        | WorldCommand::SetFullscreen {
            window: WindowSubject::Window(window),
            ..
        }
        | WorldCommand::ToggleFullscreen {
            window: WindowSubject::Window(window),
        } => Some(window.0.as_str()),
        WorldCommand::Operation(CoreCommand::Move { window, .. }) => Some(window.0.as_str()),
        WorldCommand::Operation(
            CoreCommand::Resize {
                window: WindowSubject::Window(window),
                ..
            }
            | CoreCommand::ToggleFloat {
                window: WindowSubject::Window(window),
                ..
            }
            | CoreCommand::ToggleOrientation {
                window: WindowSubject::Window(window),
            },
        ) => Some(window.0.as_str()),
        _ => None,
    }
}

/// Direction detail of a per-command refusal diagnostic, when the command
/// carries one. Closed vocabulary on the wire; anything else sanitizes at
/// the call site through [`diag_token`].
fn diag_command_dir(command: &WorldCommand) -> Option<&str> {
    match command {
        WorldCommand::FocusDirectional { direction, .. }
        | WorldCommand::MoveDirectional { direction, .. }
        | WorldCommand::SendDirectional { direction, .. }
        | WorldCommand::MigrateDirectional { direction } => Some(direction.as_wire_str()),
        WorldCommand::Operation(
            crate::boundary::CoreCommand::Move { direction, .. }
            | crate::boundary::CoreCommand::Resize { direction, .. },
        ) => Some(direction.as_wire_str()),
        WorldCommand::Operation(_) => None,
        _ => None,
    }
}

/// Root tree shape for diagnostics: axis, child count, capped shares, and
/// the focused position as a capped-DFS leaf index (not a root-child
/// index). Nested groups stay unexpanded, so this never classifies
/// nested-neighbor geometry and never re-derives policy selection.
fn diag_tree(
    node: &crate::directional::Node,
    focus: Option<&crate::directional::NodeId>,
) -> String {
    fn leaves_capped(node: &crate::directional::Node, out: &mut Vec<crate::directional::NodeId>) {
        if out.len() >= RESIZE_REFUSAL_DIAG_LEAVES {
            return;
        }
        match node {
            crate::directional::Node::Leaf { id } => out.push(id.clone()),
            crate::directional::Node::Group { children, .. } => {
                for child in children {
                    leaves_capped(child, out);
                    if out.len() >= RESIZE_REFUSAL_DIAG_LEAVES {
                        return;
                    }
                }
            }
        }
    }
    let mut leaves = Vec::new();
    leaves_capped(node, &mut leaves);
    let focus_pos = focus.and_then(|id| leaves.iter().position(|leaf| leaf == id));
    let shape = match node {
        crate::directional::Node::Leaf { .. } => "leaf".to_owned(),
        crate::directional::Node::Group {
            axis,
            children,
            shares,
            ..
        } => {
            let axis = match axis {
                crate::directional::Axis::Horizontal => "H",
                crate::directional::Axis::Vertical => "V",
            };
            let mut shown: Vec<String> = shares
                .iter()
                .take(RESIZE_REFUSAL_DIAG_SHARES)
                .map(|s| s.to_string())
                .collect();
            if shares.len() > RESIZE_REFUSAL_DIAG_SHARES {
                shown.push(format!("+{}", shares.len() - RESIZE_REFUSAL_DIAG_SHARES));
            }
            format!(
                "axis:{axis}/kids:{}/shares:[{}]",
                children.len(),
                shown.join(",")
            )
        }
    };
    match focus_pos {
        Some(pos) => format!("{shape}/leafIndex@{pos}"),
        None => format!("{shape}/leafIndex@-"),
    }
}

/// Meaningful min/max hints for diagnostics, one `-` per absent bound.
fn diag_hints(hints: crate::size_hints::WindowSizeHints) -> String {
    let opt = |v: Option<i32>| v.map(|n| n.to_string()).unwrap_or_else(|| "-".to_owned());
    format!(
        "min{}x{}/max{}x{}",
        opt(hints.meaningful_min_w()),
        opt(hints.meaningful_min_h()),
        opt(hints.meaningful_max_w()),
        opt(hints.meaningful_max_h()),
    )
}

const TRACE_FAILED_CAP: usize = 8;

pub(crate) fn format_bounded_failed(failed: &[WindowId]) -> (String, usize) {
    let shown = failed
        .iter()
        .take(TRACE_FAILED_CAP)
        .map(|win| diag_id(&win.0))
        .collect::<Vec<_>>()
        .join(",");
    let omitted = failed.len().saturating_sub(TRACE_FAILED_CAP);
    (shown, omitted)
}

impl WorldTransaction<'_> {
    /// Diagnostic-only generic refusal line for one rejected v4 batch
    /// command: the executing command sequence, the resolved bookkeeping
    /// identity (op/subject/dir), the verbatim internal `kind`, the same
    /// `parse`-or-default wire token production maps to, and the retained
    /// focus. Pure formatting; the caller owns the sink emission and the
    /// requester outcome is untouched. Always renders (never `None`), so
    /// every refusal joins to its command even when the report carries no
    /// inline command (queued entries) or the command is not a resize.
    /// Ids pass the opaque gate, kinds/directions the closed gate; no
    /// titles or process fields.
    pub(crate) fn command_refusal_diagnostic_v4(
        &self,
        report: &WorldReportV4,
        command: &WorldCommand,
        command_seq: u64,
        kind: &str,
    ) -> String {
        let wire = CommandRejectKind::parse(kind)
            .unwrap_or(CommandRejectKind::OperationRefused)
            .as_str();
        let mut line = format!(
            "omnitiler:command-refused req={} reqseq={} obsseq={} cmdseq={} op={} subject={} dir={} internal={} wire={wire} focused={}",
            diag_id(&report.request_id),
            report.request_seq,
            report.observation_seq,
            command_seq,
            diag_command_op(command),
            diag_command_subject(command).map(diag_id).unwrap_or("-"),
            diag_command_dir(command)
                .map(|dir| diag_token(dir, 16))
                .unwrap_or("-"),
            diag_token(kind, 32),
            diag_id(&self.world.staged.observation.focused_global),
        );
        if line.len() > COMMAND_REFUSAL_DIAG_MAX {
            let mut end = COMMAND_REFUSAL_DIAG_MAX - RESIZE_REFUSAL_DIAG_CUT.len();
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            line.truncate(end);
            line.push_str(RESIZE_REFUSAL_DIAG_CUT);
        }
        line
    }

    /// Diagnostic-only accepted no-effect line for one executed v4 batch
    /// command, present only when the carried result itself proves the
    /// no-change outcome: a directional retain
    /// (`FocusFloatRetained`/`FocusUnfocusedRetained` - the lattice miss
    /// and no-focus paths that retain without mutation). `NoEffect` alone
    /// proves nothing (effective ToggleFloat/SetFullscreen commands ride
    /// the same arm), so every other result - `None`, float/migration/
    /// maximize/rejected results, and non-retained directional outcomes -
    /// returns `None` and logs nothing. The line carries the executing
    /// command sequence, the shared action name (`op`), and the exact
    /// directional outcome/cause. Pure formatting; the caller owns sink
    /// emission and the requester outcome is untouched.
    pub(crate) fn command_no_effect_diagnostic_v4(
        &self,
        report: &WorldReportV4,
        command: &WorldCommand,
        command_seq: u64,
        result: &Option<crate::world_report::CommandResult>,
    ) -> Option<String> {
        let (outcome, cause): (&str, &str) = match result {
            Some(crate::world_report::CommandResult::Directional {
                outcome:
                    retained @ (crate::world_directional::DirectionalOutcome::FocusFloatRetained
                    | crate::world_directional::DirectionalOutcome::FocusUnfocusedRetained),
                cause,
                ..
            }) => (
                retained.as_str(),
                cause
                    .as_deref()
                    .map(|value| diag_token(value, 32))
                    .unwrap_or("-"),
            ),
            _ => return None,
        };
        // No subject/focused fields: both can carry native lifetime ids,
        // and the accepted outcome is fully named by op/dir/outcome/cause.
        let mut line = format!(
            "omnitiler:command-no-effect req={} reqseq={} obsseq={} cmdseq={} op={} dir={} outcome={} cause={}",
            diag_id(&report.request_id),
            report.request_seq,
            report.observation_seq,
            command_seq,
            diag_command_op(command),
            diag_command_dir(command)
                .map(|dir| diag_token(dir, 16))
                .unwrap_or("-"),
            outcome,
            cause,
        );
        if line.len() > COMMAND_REFUSAL_DIAG_MAX {
            let mut end = COMMAND_REFUSAL_DIAG_MAX - RESIZE_REFUSAL_DIAG_CUT.len();
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            line.truncate(end);
            line.push_str(RESIZE_REFUSAL_DIAG_CUT);
        }
        Some(line)
    }

    /// v4 resize detail for the actually executing command: the same staged
    /// context as [`WorldEngine::resize_refusal_diagnostic`] but bound
    /// to the executing (bookkeeping-resolved) command and its sequence
    /// instead of the report's inline pair, so queued resizes keep their
    /// detail too. `None` for non-resize commands.
    pub(crate) fn resize_refusal_diagnostic_v4_for_command(
        &self,
        report: &WorldReportV4,
        command: &WorldCommand,
        command_seq: u64,
        kind: &str,
    ) -> Option<String> {
        self.resize_refusal_line(
            command,
            &report.request_id,
            report.request_seq,
            report.observation_seq,
            Some(command_seq),
            kind,
        )
    }

    fn resize_refusal_line(
        &self,
        command: &WorldCommand,
        request_id: &str,
        request_seq: u64,
        observation_seq: u64,
        command_seq: Option<u64>,
        kind: &str,
    ) -> Option<String> {
        let WorldCommand::Operation(crate::boundary::CoreCommand::Resize {
            window,
            direction,
            mode,
            press_index,
        }) = command
        else {
            return None;
        };
        let subject = match window {
            crate::directional::WindowSubject::Window(window) => Some(window),
            crate::directional::WindowSubject::CurrentFocus => None,
        };
        let homing = subject.and_then(|window| self.world.staged.homing.get(window));
        let homing_token = homing
            .map(|key| format!("{}/{}", diag_id(&key.output.0), diag_id(&key.workspace.0)))
            .unwrap_or_else(|| "-".to_owned());
        let (focus_leaf, tree_token) = homing
            .map(|key| {
                let leaf = self.world.layout.focus_leaf(key);
                let leaf_token = leaf
                    .map(|id| diag_id(&id.0).to_owned())
                    .unwrap_or_else(|| "-".to_owned());
                let tree = self
                    .world
                    .layout
                    .tree(key)
                    .map(|node| diag_tree(node, leaf))
                    .unwrap_or_else(|| "-".to_owned());
                (leaf_token, tree)
            })
            .unwrap_or_else(|| ("-".to_owned(), "-".to_owned()));
        let (subj_geom, subj_hints) = subject
            .and_then(|window| self.world.staged.facts.get(window))
            .map(|fact| {
                let geom = fact
                    .rect
                    .map(|rect| format!("{},{},{}x{}", rect.x, rect.y, rect.w, rect.h))
                    .unwrap_or_else(|| "-".to_owned());
                let hints = fact.hints.map(diag_hints).unwrap_or_else(|| "-".to_owned());
                (geom, hints)
            })
            .unwrap_or_else(|| ("-".to_owned(), "-".to_owned()));
        let mut rows = Vec::new();
        let mut rows_total = 0;
        if let Some(key) = homing
            && let Some(domain) = self.world.staged.domains.iter().find(|d| &d.key == key)
        {
            rows_total = domain.windows.len();
            for row in domain.windows.iter().take(RESIZE_REFUSAL_DIAG_ROWS) {
                rows.push(format!(
                    "{}@{},{},{}x{}/{}",
                    diag_id(&row.window.0),
                    row.rect.x,
                    row.rect.y,
                    row.rect.w,
                    row.rect.h,
                    diag_hints(row.hints),
                ));
            }
        }
        let rows_shown = rows.len();
        if rows_total > rows_shown {
            rows.push(format!("+{}-more", rows_total - rows_shown));
        }
        let wire = CommandRejectKind::parse(kind)
            .unwrap_or(CommandRejectKind::OperationRefused)
            .as_str();
        let mut line = format!(
            "omnitiler:resize-refused req={} reqseq={} obsseq={} cmdseq={} op=resize subject={} dir={} mode={} press={} internal={} wire={wire} focused={} homing={homing_token} focus={focus_leaf} tree={tree_token} subjgeom={subj_geom} subjhints={subj_hints} rowsTotal={rows_total} rowsShown={rows_shown} rows=[{}]",
            diag_id(request_id),
            request_seq,
            observation_seq,
            command_seq
                .map(|seq| seq.to_string())
                .unwrap_or_else(|| "-".to_owned()),
            subject.map(|window| diag_id(&window.0)).unwrap_or("-"),
            diag_token(direction.as_wire_str(), 16),
            diag_token(mode.as_wire_str(), 16),
            press_index,
            diag_token(kind, 32),
            diag_id(&self.world.staged.observation.focused_global),
            rows.join(" "),
        );
        if line.len() > RESIZE_REFUSAL_DIAG_MAX {
            let mut end = RESIZE_REFUSAL_DIAG_MAX - RESIZE_REFUSAL_DIAG_CUT.len();
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            line.truncate(end);
            line.push_str(RESIZE_REFUSAL_DIAG_CUT);
        }
        Some(line)
    }
}

impl WorldTransaction<'_> {
    /// Whether trace (Debug-level) diagnostics are enabled for this
    /// transaction's sink (attached and `debug_enabled()`).
    pub(crate) fn trace_enabled(&self) -> bool {
        self.diagnostics
            .as_deref()
            .is_some_and(|sink| sink.debug_enabled())
    }

    /// Emit one trace record through this transaction's sink, when
    /// attached. The caller gates formatting on [`Self::trace_enabled`]
    /// (or checks `self.diagnostics.is_some()` for `Warn` refusals) so the
    /// disabled path constructs no payload.
    pub(crate) fn emit_diagnostic_trace(&mut self, kind: DiagnosticKind, line: &str) {
        emit_trace(reborrow_sink(&mut self.diagnostics), kind, line);
    }

    /// Emit one refusal record through this transaction's sink, when
    /// attached. Refusals are `Warn`-level and are not gated on
    /// `debug_enabled()`; the caller formats only when a sink is present.
    pub(crate) fn emit_diagnostic_refusal(&mut self, kind: DiagnosticKind, line: &str) {
        emit_refusal(reborrow_sink(&mut self.diagnostics), kind, line);
    }

    /// Emit one accepted-outcome record through this transaction's sink,
    /// when attached. Info-level and not gated on `debug_enabled()`; the
    /// caller formats only when a sink is present.
    pub(crate) fn emit_diagnostic_info(&mut self, kind: DiagnosticKind, line: &str) {
        emit_info(reborrow_sink(&mut self.diagnostics), kind, line);
    }

    /// Record the current staged run's `drag_preview` branch reason when core
    /// tracing is enabled (zero cost when disabled).
    pub(crate) fn set_drag_preview_trace_reason(&mut self, reason: &'static str) {
        if self.trace_enabled() {
            self.world.gesture.staged_drag_preview_reason = Some(reason);
        }
    }
}

impl WorldState {
    /// Emit trace-only per-published-reply retained settlement summary and
    /// carried outcome rows (zero cost when `sink` is absent or disabled).
    pub(crate) fn emit_published_settlement_trace(
        &self,
        mut sink: Option<&mut dyn DiagnosticSink>,
        prev_reply: Option<&crate::world_report::WorldReplyV4>,
        reply: &crate::world_report::WorldReplyV4,
        is_duplicate: bool,
    ) {
        if !trace_enabled(reborrow_sink(&mut sink)) {
            return;
        }
        let gen_str = diag_id(&reply.core_generation);
        let req_str = diag_id(&reply.request_id);
        let rev = reply.state_revision;
        let obs = reply.based_on_observation_seq;
        let gesture_state = if reply.gesture_settled.is_some() {
            "present"
        } else {
            "none"
        };
        emit_trace(
            reborrow_sink(&mut sink),
            DiagnosticKind::SettlementTrace,
            &format!(
                "omnitiler:core:trace ev=settlement-published gen={} req={} rev={} obs={} ready={} dup={} ops={} switches={} gesture={}",
                gen_str,
                req_str,
                rev,
                obs,
                reply.ready,
                is_duplicate,
                reply.operation_settled.len(),
                reply.switch_settled.len(),
                gesture_state,
            ),
        );
        if let Some(gesture) = &reply.gesture_settled {
            let state = if !is_duplicate
                && prev_reply.and_then(|prev| prev.gesture_settled.as_ref()) != Some(gesture)
            {
                "new"
            } else {
                "retained"
            };
            let pending = self
                .gesture
                .retained
                .as_ref()
                .map(|g| g.id.to_string())
                .unwrap_or_else(|| "-".to_owned());
            emit_trace(
                reborrow_sink(&mut sink),
                DiagnosticKind::SettlementTrace,
                &format!(
                    "omnitiler:core:trace ev=settlement-gesture gen={} req={} rev={} obs={} id={} owner={} kind=gesture outcome={} state={} pending={}",
                    gen_str,
                    req_str,
                    rev,
                    obs,
                    gesture.id,
                    gen_str,
                    if gesture.committed {
                        "committed"
                    } else {
                        "uncommitted"
                    },
                    state,
                    pending,
                ),
            );
        }
        for event in &reply.operation_settled {
            let win_str = diag_id(&event.window.0);
            let kind_str = event.kind.as_str();
            let state = if !is_duplicate
                && prev_reply.and_then(|prev| {
                    prev.operation_settled
                        .iter()
                        .find(|prior| prior.window == event.window && prior.kind == event.kind)
                }) != Some(event)
            {
                "new"
            } else {
                "retained"
            };
            let pending = self
                .settlement
                .pending_operation_id(&event.window, event.kind)
                .map_or("-", diag_id);
            emit_trace(
                reborrow_sink(&mut sink),
                DiagnosticKind::SettlementTrace,
                &format!(
                    "omnitiler:core:trace ev=settlement-operation gen={} req={} rev={} obs={} key={}:{} owner={} kind={} op={} outcome={} cause={} state={} pending={}",
                    gen_str,
                    req_str,
                    rev,
                    obs,
                    win_str,
                    kind_str,
                    win_str,
                    kind_str,
                    diag_id(&event.operation_id),
                    event.outcome.as_str(),
                    event.cause.as_deref().map_or("-", diag_id),
                    state,
                    pending,
                ),
            );
        }
        for event in &reply.switch_settled {
            let out_str = diag_id(&event.output.0);
            let state = if !is_duplicate
                && prev_reply.and_then(|prev| {
                    prev.switch_settled
                        .iter()
                        .find(|prior| prior.output == event.output)
                }) != Some(event)
            {
                "new"
            } else {
                "retained"
            };
            let pending = self
                .settlement
                .retained_selection
                .get(&event.output)
                .map_or("-", |retained| diag_id(&retained.parent_op));
            let (failed_shown, omitted) = format_bounded_failed(&event.failed);
            if omitted > 0 {
                emit_trace(
                    reborrow_sink(&mut sink),
                    DiagnosticKind::SettlementTrace,
                    &format!(
                        "omnitiler:core:trace ev=settlement-switch gen={} req={} rev={} obs={} key={} owner={} kind=switch op={} outcome={} focus={} fallback={} state={} pending={} failed={} failedOmitted={}",
                        gen_str,
                        req_str,
                        rev,
                        obs,
                        out_str,
                        out_str,
                        diag_id(&event.operation_id),
                        event.outcome.as_str(),
                        event.focus.as_str(),
                        event.fallback,
                        state,
                        pending,
                        failed_shown,
                        omitted,
                    ),
                );
            } else {
                emit_trace(
                    reborrow_sink(&mut sink),
                    DiagnosticKind::SettlementTrace,
                    &format!(
                        "omnitiler:core:trace ev=settlement-switch gen={} req={} rev={} obs={} key={} owner={} kind=switch op={} outcome={} focus={} fallback={} state={} pending={} failed={}",
                        gen_str,
                        req_str,
                        rev,
                        obs,
                        out_str,
                        out_str,
                        diag_id(&event.operation_id),
                        event.outcome.as_str(),
                        event.focus.as_str(),
                        event.fallback,
                        state,
                        pending,
                        failed_shown,
                    ),
                );
            }
        }
        emit_trace(
            reborrow_sink(&mut sink),
            DiagnosticKind::RetainedStateTrace,
            &format!(
                "omnitiler:core:trace ev=settlement-pending gen={} req={} rev={} obs={} ready={} dup={} pendingFloats={} pendingClears={} pendingBornClears={} pendingTransfers={} pendingCreations={} retainedStates={}",
                gen_str,
                req_str,
                rev,
                obs,
                reply.ready,
                is_duplicate,
                self.settlement.retained_floats.len(),
                self.settlement
                    .retained_states
                    .values()
                    .filter(|b| {
                        matches!(
                            b.clear_meta(),
                            Some(crate::world_state::ClearProvenance::Directional(_))
                        )
                    })
                    .count(),
                self.settlement
                    .retained_states
                    .values()
                    .filter(|b| {
                        matches!(
                            b.clear_meta(),
                            Some(crate::world_state::ClearProvenance::Born(_))
                        )
                    })
                    .count(),
                self.settlement.retained.len(),
                self.settlement.retained_creations.len(),
                self.settlement.retained_states.len(),
            ),
        );
        for binding in self
            .settlement
            .retained_states
            .values()
            .take(crate::world_state::MAX_RETAINED_STATE_BINDINGS)
        {
            let win_str = diag_id(&binding.target.window.0);
            let prop_str = binding.target.property.as_str();
            let latched = binding
                .above_meta()
                .map_or("-", |meta| if meta.latched { "1" } else { "0" });
            let published = reply
                .windows
                .iter()
                .find(|w| w.lifetime == binding.target.window)
                .and_then(|w| {
                    w.state
                        .iter()
                        .find(|s| s.property == binding.target.property)
                });
            let (pub_auth, pub_hold) = match published {
                Some(target) => (
                    target.authority.as_str(),
                    match target.authority {
                        crate::world_report::ScopeAuthority::Hold(reason) => reason.as_str(),
                        _ => "-",
                    },
                ),
                None => ("absent", "-"),
            };
            emit_trace(
                reborrow_sink(&mut sink),
                DiagnosticKind::RetainedStateTrace,
                &format!(
                    "omnitiler:core:trace ev=retained-state gen={} req={} rev={} obs={} win={} prop={} targetRev={} targetVal={} spent={} pending={} disposition={} latched={} pubAuth={} pubHold={}",
                    gen_str,
                    req_str,
                    rev,
                    obs,
                    win_str,
                    prop_str,
                    binding.target.revision,
                    binding.target.value,
                    binding.spent,
                    binding.pending.is_some(),
                    binding.disposition.as_str(),
                    latched,
                    pub_auth,
                    pub_hold,
                ),
            );
        }
    }

    /// Emit trace-only per-published-reply `drag_preview` decision summary
    /// (zero cost when `sink` is absent or disabled).
    pub(crate) fn emit_published_drag_preview_trace(
        &self,
        mut sink: Option<&mut dyn DiagnosticSink>,
        reply: &crate::world_report::WorldReplyV4,
        is_duplicate: bool,
    ) {
        if !trace_enabled(reborrow_sink(&mut sink)) {
            return;
        }
        let gen_str = diag_id(&reply.core_generation);
        let req_str = diag_id(&reply.request_id);
        let rev = reply.state_revision;
        let obs = reply.based_on_observation_seq;
        let (preview_state, id_str, domain_out) = match &reply.drag_preview {
            Some(preview) => (
                "present",
                preview.id.to_string(),
                diag_id(&preview.domain.output.0),
            ),
            None => ("none", "-".to_owned(), "-"),
        };
        let suspended_out = reply
            .presentation
            .suspended_output
            .as_ref()
            .map(|output| diag_id(&output.0))
            .unwrap_or("-");
        let reason = if is_duplicate {
            "duplicate"
        } else if !reply.ready {
            "bootstrap"
        } else {
            self.gesture.staged_drag_preview_reason.unwrap_or("unknown")
        };
        emit_trace(
            reborrow_sink(&mut sink),
            DiagnosticKind::DragPreviewTrace,
            &format!(
                "omnitiler:core:trace ev=drag-preview gen={} req={} rev={} obs={} ready={} dup={} preview={} id={} domainOut={} suspendedOut={} reason={}",
                gen_str,
                req_str,
                rev,
                obs,
                reply.ready,
                is_duplicate,
                preview_state,
                id_str,
                domain_out,
                suspended_out,
                reason,
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warn_refusal_is_emitted_with_debug_off() {
        let mut sink = VecSink::new(false);
        assert!(!sink.debug_enabled());
        emit_refusal(
            Some(&mut sink),
            DiagnosticKind::CommandRefused,
            "ev=command-refused",
        );
        assert_eq!(sink.records.len(), 1);
        assert_eq!(sink.records[0].0, DiagnosticLevel::Warn);
        assert_eq!(sink.records[0].1, DiagnosticKind::CommandRefused);
        assert_eq!(sink.records[0].2, "ev=command-refused");
    }

    #[test]
    fn debug_trace_is_suppressed_when_disabled() {
        // Production callers gate formatting and emission on
        // `trace_enabled(sink)`; with debug off the gated path emits
        // nothing.
        let mut off = VecSink::new(false);
        assert!(!trace_enabled(Some(&mut off)));
        if trace_enabled(Some(&mut off)) {
            emit_trace(Some(&mut off), DiagnosticKind::FocusTrace, "ev=focus");
        }
        assert!(off.is_empty());

        let mut on = VecSink::new(true);
        assert!(trace_enabled(Some(&mut on)));
        if trace_enabled(Some(&mut on)) {
            emit_trace(Some(&mut on), DiagnosticKind::FocusTrace, "ev=focus");
        }
        assert_eq!(on.lines(DiagnosticKind::FocusTrace), vec!["ev=focus"]);
        assert_eq!(on.records[0].0, DiagnosticLevel::Debug);
    }

    #[test]
    fn sinks_are_instance_isolated_and_none_drops() {
        let mut a = VecSink::new(true);
        let b = VecSink::new(true);
        emit_refusal(
            Some(&mut a),
            DiagnosticKind::ResizeRefused,
            "ev=resize-refused",
        );
        emit_trace(Some(&mut a), DiagnosticKind::FocusTrace, "ev=focus");
        emit_refusal(None, DiagnosticKind::CommandRefused, "ev=dropped");
        emit_trace(None, DiagnosticKind::FocusTrace, "ev=dropped");
        assert!(!trace_enabled(None));
        assert_eq!(a.len(), 2);
        assert!(b.is_empty());
    }
}
