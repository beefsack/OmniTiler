use crate::boundary::CoreCommand;
use crate::directional::{Direction, OutputId, WindowId, WindowSubject, WorkspaceId};
use crate::geometry::Rect;
use crate::session::DomainKey;

use super::{DetachedDestination, DetachedRef};

/// Source-output intent resolved before this report changes retained homing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendSource {
    /// Genuinely semantic explicit output; passes through unchanged.
    Explicit(OutputId),
    /// Retained pre-observation home, else the full migration/control
    /// action context (foreground, pointer, cache, known-registry order).
    /// The implicit send route. Core uses retained home first, then the
    /// action-context fallback chain.
    HomeThenAction,
}

/// Subject of a [`WorldCommand::FocusDirectional`] command: an explicit window
/// id, execution-time canonical focus (`win:{"currentFocus":true}`), or
/// genuine no-focus (`win:""`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FocusDirectionalSubject {
    Window(WindowId),
    CurrentFocus,
    NoFocus,
}
/// Explicit world commands. At most one per report; observation-only
/// reports carry none. Every variant consumes one `command_seq` (bound to
/// the adapter incarnation/core generation high-watermark) and is retained
/// or spent exactly like the original three: selection/view commands retain
/// a [`TransferKind::View`](crate::world_report::TransferKind::View) or
/// [`TransferKind::Migration`](crate::world_report::TransferKind::Migration) target,
/// `Send`/`SendRelative`/`SendNumbered`-to-bound-target and send operations
/// retain a window transfer, focus operations emit one at-most-once effect,
/// `SetWorkspaceTiling` retains planner-owned tiling mode (and
/// `ToggleWorkspaceTiling` flips it at execution time), and read-only
/// operations reconcile only.
///
/// Every `workspace` string names a stable core LOGICAL workspace id owned
/// by `output` (never a native desktop name): the single world route speaks
/// logical authority in both directions, and native workspaces stay
/// capability-gated observations that never authorize commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorldCommand {
    /// One-shot focus attempt (emits an effect, never retained).
    Focus { window: WindowSubject },
    /// Window transfer (retained until confirmed/refused/superseded).
    Send {
        window: WindowSubject,
        target_output: OutputId,
        target_workspace: WorkspaceId,
        follow: bool,
    },
    /// Planner-resolved direct selection (D2): records history and retains
    /// a view target.
    SelectWorkspace {
        output: OutputId,
        workspace: WorkspaceId,
    },
    /// Detached fullscreen selection for a surface with no logical Home:
    /// the surface plus the exact render stamp (core generation, state
    /// revision, and observation sequence) of the accepted reply that
    /// rendered its pager slot. Core compares the stamp against the last
    /// accepted render, reclassifies the fresh observation, and retains
    /// the ordinary detached View transfer (non-follow, no parent) whose
    /// workspace field is only the correlation anchor. No Home is
    /// invented and no focus is minted.
    SelectDetached {
        surface: DetachedRef,
        rendered_generation: String,
        rendered_revision: u64,
        rendered_observation_seq: u64,
    },
    /// Planner-resolved numbered selection (D2): positional `1..=9` over
    /// the scoped ring (`0` is the trailing path and is invalid here).
    /// `None` resolves the output in core from the cursor-first switch
    /// target; `Some` names a genuinely semantic explicit output.
    SelectNumbered { output: Option<OutputId>, index: u8 },
    /// Planner-resolved relative selection (D2): `delta` is `-1`/`+1` with
    /// first/last wrap over the scoped ring. Output resolution as above.
    SelectRelative {
        output: Option<OutputId>,
        delta: i32,
    },
    /// Planner-resolved previous-toggle selection (D2): no-op without
    /// recorded history, never recreates. Output resolution as above.
    SelectPrevious { output: Option<OutputId> },
    /// Trailing selection (D2): reuse the live trailing empty or create a
    /// stable pending logical token, exactly like lifecycle. Output
    /// resolution as above.
    SelectTrailing { output: Option<OutputId> },
    /// Relative send (D2): the scoped ring resolves once before transfer;
    /// filling a resolved trailing empty is an ordinary transfer. The
    /// source resolves in core from the [`SendSource`] intent: explicit
    /// outputs pass through unchanged, implicit sources resolve from the
    /// pre-observation retained home plus their fallback chain. Never an
    /// adapter output decision.
    SendRelative {
        window: WindowSubject,
        source: SendSource,
        delta: i32,
        follow: bool,
    },
    /// Numbered send: positional `0..=9` over the scoped send ring for the
    /// resolved source (`0` is the trailing path: reuse the live trailing
    /// empty or create a trailing workspace). Index `0` does nothing when
    /// a proven sole ordinary member would fill its adjacent local spare.
    /// Otherwise follow selects the same-output target view; stay never
    /// switches views. Explicit source outputs bypass source resolution.
    SendNumbered {
        window: WindowSubject,
        source: SendSource,
        index: u8,
        follow: bool,
    },
    /// Planner-owned per-workspace tiling toggle (legacy Meta+Y parity):
    /// retain `tiled` for one live logical workspace. Disabling releases
    /// the retained session (no frame writes while floating); re-enabling
    /// re-adopts through the fresh route. Never decided by the adapter.
    /// Callers that genuinely choose a mode submit this; racing toggles
    /// submit [`WorldCommand::ToggleWorkspaceTiling`] instead.
    SetWorkspaceTiling {
        output: OutputId,
        workspace: WorkspaceId,
        tiled: bool,
    },
    /// Neutral per-workspace tiling toggle: flip the mode retained for one
    /// live logical workspace at command-execution time. Queued toggles
    /// compose (each execution re-reads the retained mode), so racing
    /// adapters resolve identically with no snapshot preselection.
    /// Semantics otherwise match [`WorldCommand::SetWorkspaceTiling`].
    ToggleWorkspaceTiling {
        output: OutputId,
        workspace: WorkspaceId,
    },
    /// Implicit neutral toggle: the wire carries neither `out` nor `ws`
    /// (both legs together, or both absent - never mixed or null). At
    /// execution time the core resolves the active output
    /// (`active_output_for`) and that output's genuinely known shown
    /// workspace, then flips it exactly like the explicit arm. Missing,
    /// held, detached, or unreadable resolution refuses without
    /// mutation; the ring head is never invented as shown.
    ToggleActiveWorkspaceTiling,
    /// Whole-workspace migration (D2): move one live logical workspace id
    /// from the source scope to the target scope. Retained until member
    /// arrival plus both view proofs confirm it.
    MigrateWorkspace {
        source_output: OutputId,
        target_output: OutputId,
        workspace: WorkspaceId,
    },
    /// Direction-only focus (core-owned topology): the adapter names the
    /// window and direction only, never the target or `crossOutput`. Core
    /// resolves the strict unique-reciprocal target from retained FULL
    /// rects; when it exists and the KDE focus policy allows crossing
    /// (left/right only), the cross-output pair runs, otherwise the local
    /// single-domain focus runs. Up/down never cross. Unreadable or held
    /// scopes refuse without mutation. Float subjects resolve through the
    /// world-owned float-focus lattice (candidates/target in core), never
    /// an adapter bypass.
    ///
    /// [`FocusDirectionalSubject::NoFocus`] names no focused window: the
    /// core starts from the current workspace/output (neutral action
    /// context) and crosses by the existing cross-output selection,
    /// otherwise no effect.
    FocusDirectional {
        window: FocusDirectionalSubject,
        direction: Direction,
    },
    /// Direction-only move (core-owned topology): the adapter names the
    /// window, direction and same-axis mode only. Core resolves the strict
    /// target; when it exists the cross-output pair runs in all four
    /// directions, otherwise the local R1-R3 move runs. Never silently
    /// refuses a local move for missing topology.
    MoveDirectional {
        window: WindowSubject,
        direction: Direction,
        same_axis: crate::directional::SameAxisMove,
    },
    /// Direction-only window send (core-owned topology): the adapter names
    /// the window, direction and follow only. Core resolves the strict
    /// target output plus its current native view (same rule as the removed
    /// adapter `adjacentTarget`), then retains an ordinary window transfer.
    /// No resolvable target refuses without mutation.
    SendDirectional {
        window: WindowSubject,
        direction: Direction,
        follow: bool,
    },
    /// Direction-only whole-workspace migration (core-owned topology): the
    /// adapter names the direction only, never the source or the target.
    /// Core resolves the action source from the neutral report facts
    /// (foreground, pointer, cache, then known-registry order) plus the
    /// source's current logical view, then resolves the strict target and
    /// runs the world migration path. No resolvable source or target
    /// refuses without mutation. Genuine explicit migrations route
    /// [`WorldCommand::MigrateWorkspace`] with both scopes named.
    MigrateDirectional { direction: Direction },
    /// Maximize toggle: flip the maximized flag on the focused
    /// subject at execution time. `clear_fullscreen` carries the source
    /// fullscreen preimage (true when the subject was fullscreen, so the
    /// adapter clears fullscreen first); `was_maximized` carries the source
    /// maximized preimage. Never retains or mutates topology: the snapshot
    /// retains base membership; the result authorizes the native transition.
    ToggleMaximize { window: WindowSubject },
    /// Neutral sticky set: the explicit on/off sticky intent for one
    /// window. Core resolves and retains the target; the adapter never
    /// decides.
    SetSticky { window: WindowSubject, value: bool },
    /// Neutral sticky toggle: flip the retained sticky state for one
    /// window at command-execution time. Queued toggles compose (each
    /// execution re-reads the retained state).
    ToggleSticky { window: WindowSubject },
    /// Native fullscreen set: the explicit on/off fullscreen intent for one
    /// window. Core resolves and retains the target; the adapter never
    /// decides.
    SetFullscreen { window: WindowSubject, value: bool },
    /// Native fullscreen toggle: flip the readable native fullscreen fact
    /// at command-execution time. An unconfirmed target is not a native fact.
    ToggleFullscreen { window: WindowSubject },
    /// Execute one [`CoreCommand`] through the world-owned layout against
    /// the homing (or first readable) domain.
    /// `SendToWorkspace`/`SendToOutput` retain a window transfer exactly
    /// like [`WorldCommand::Send`]; directional focus emits one effect;
    /// read-only queries reconcile only. Cross-output drag sources,
    /// directional migration, and domain release have dedicated world
    /// commands or no world route and are refused here.
    Operation(CoreCommand),
}

/// Closed phase discriminator for retained operation settlement rows:
/// directional maximize-clear vs float-frame settlement. Clear can resume a
/// float under the same operation id, so `(win, kind)` is the unique owner
/// key. Closed: no other token is encodable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OperationKind {
    Clear,
    Float,
}

impl OperationKind {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Float => "float",
        }
    }
}

/// Terminal retained-operation lifecycle outcome (maximize clear continuation
/// or frame-proven float completion), retained latest-wins per `(win, kind)`
/// until replacement or owner departure.
/// Pending desire rides the automatic `maximized: false` state target or
/// `frame_operation` row, actual raw attempts ride the `world-apply` diag
/// (`clears`/`frames`), ambiguous/gap holds emit nothing (the binding persists
/// with its desire withheld). A `ClearContinuedTiled`/`ClearContinuedFloat`
/// event means the original clear intent resumed under the original op, never
/// that the final frame arrived; only `FloatFrameProven` means native
/// observation confirmed the retained float target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationOutcome {
    ClearContinuedTiled,
    ClearContinuedFloat,
    ClearRefusedProven,
    ClearAbandonedExternalClear,
    ClearAbandonedFocusChanged,
    ClearAbandonedViewChanged,
    ClearAbandonedHomingChanged,
    ClearAbandonedClosed,
    ClearAbandonedFullscreen,
    ClearSuperseded,
    ClearContinuationRefused,
    FloatFrameProven,
    FloatRefusedProven,
    FloatAbandoned,
}

impl OperationOutcome {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClearContinuedTiled => "continued-tiled",
            Self::ClearContinuedFloat => "continued-float",
            Self::ClearRefusedProven => "refused-proven",
            Self::ClearAbandonedExternalClear => "abandoned-external-clear",
            Self::ClearAbandonedFocusChanged => "abandoned-focus-changed",
            Self::ClearAbandonedViewChanged => "abandoned-view-changed",
            Self::ClearAbandonedHomingChanged => "abandoned-homing-changed",
            Self::ClearAbandonedClosed => "abandoned-closed",
            Self::ClearAbandonedFullscreen => "abandoned-fullscreen",
            Self::ClearSuperseded => "superseded",
            Self::ClearContinuationRefused => "continuation-refused",
            Self::FloatFrameProven => "float-frame-proven",
            Self::FloatRefusedProven => "float-refused-proven",
            Self::FloatAbandoned => "float-abandoned",
        }
    }

    /// Phase discriminator corresponding to this outcome.
    #[must_use]
    pub const fn kind(self) -> OperationKind {
        match self {
            Self::ClearContinuedTiled
            | Self::ClearContinuedFloat
            | Self::ClearRefusedProven
            | Self::ClearAbandonedExternalClear
            | Self::ClearAbandonedFocusChanged
            | Self::ClearAbandonedViewChanged
            | Self::ClearAbandonedHomingChanged
            | Self::ClearAbandonedClosed
            | Self::ClearAbandonedFullscreen
            | Self::ClearSuperseded
            | Self::ClearContinuationRefused => OperationKind::Clear,
            Self::FloatFrameProven | Self::FloatRefusedProven | Self::FloatAbandoned => {
                OperationKind::Float
            }
        }
    }
}

/// One retained-operation lifecycle outcome: window owner plus phase
/// discriminator (`(win, kind)` unique key), original operation id,
/// outcome, and narrow cause for refusals and abandonments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationEvent {
    pub window: WindowId,
    pub kind: OperationKind,
    pub operation_id: String,
    pub outcome: OperationOutcome,
    pub cause: Option<String>,
}

/// Terminal switch outcome: `Complete` only when every frozen switch
/// target proved its desired state (empty `failed`) AND the focus proved
/// against full frozen arrival readiness; `CompletedWithFailures` in every
/// other terminal case, including a focus-only failure with an empty
/// `failed` list (confirmed targets, unproven/refused focus). Focusless
/// switches carry no focus effect, so their focus reads `Unproven` without
/// failing: with every member verdict confirmed-equivalent (zero vacuously)
/// and no native obligation outstanding, the terminal is `Complete`.
/// Closed: no other token is encodable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwitchOutcome {
    Complete,
    CompletedWithFailures,
}

impl SwitchOutcome {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::CompletedWithFailures => "completed-with-failures",
        }
    }
}

/// Core-derived focus outcome for one settled switch: `Proven` only when
/// the first correlated focus feedback proved the foreground target AND
/// the full frozen arrival snapshot proved ready (foreground proof alone
/// never proves focus); `Refused` on explicit refusal with an unchanged
/// readable non-target preimage, else `Unproven`. Switches without a focus
/// effect (focusless selections, which mint none) always report `Unproven`:
/// no foreground target exists to prove or refuse. Closed: no other token
/// is encodable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwitchFocus {
    Proven,
    Refused,
    Unproven,
}

impl SwitchFocus {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Proven => "proven",
            Self::Refused => "refused",
            Self::Unproven => "unproven",
        }
    }
}

/// One retained selection outcome: the output owner (`out` unique key),
/// the existing parent transfer/view operation (`op-<cmdseq>`, never a new
/// id), the terminal accounting outcome, the frozen switch target failures
/// (empty on `Complete`), the core-derived foreground outcome (`Unproven`
/// for focusless switches, which mint no focus effect), and whether
/// separately authorized fallback hides ran (never on this lane).
/// Retained latest-wins per output until replacement or output departure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchEvent {
    pub output: OutputId,
    pub operation_id: String,
    pub outcome: SwitchOutcome,
    pub failed: Vec<WindowId>,
    pub focus: SwitchFocus,
    pub fallback: bool,
}

/// Closed command-rejection catalog for an accepted report whose command
/// is refused without mutation. Wire token is the kebab-case spelling in
/// [`CommandRejectKind::as_str`]; adapters never fall back to another
/// shape. Envelope failures are not command outcomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandRejectKind {
    FocusUnknown,
    SendTargetUnknown,
    SendWindowUnknown,
    SendRefused,
    ViewOutputUnknown,
    ViewTargetUnknown,
    TransferInFlight,
    DirectionInvalid,
    ScopeHeld,
    SelectionUnknown,
    MigrationRefused,
    OperationRefused,
    TilingTargetUnknown,
    StateUnsupported,
    StateUnknown,
    FullscreenNotExitable,
    StaleRenderTarget,
}

impl CommandRejectKind {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FocusUnknown => "focus-unknown",
            Self::SendTargetUnknown => "send-target-unknown",
            Self::SendWindowUnknown => "send-window-unknown",
            Self::SendRefused => "send-refused",
            Self::ViewOutputUnknown => "view-output-unknown",
            Self::ViewTargetUnknown => "view-target-unknown",
            Self::TransferInFlight => "transfer-in-flight",
            Self::DirectionInvalid => "direction-invalid",
            Self::ScopeHeld => "scope-held",
            Self::SelectionUnknown => "selection-unknown",
            Self::MigrationRefused => "migration-refused",
            Self::OperationRefused => "operation-refused",
            Self::TilingTargetUnknown => "tiling-target-unknown",
            Self::StateUnsupported => "state-unsupported",
            Self::StateUnknown => "state-unknown",
            Self::FullscreenNotExitable => "fullscreen-not-exitable",
            Self::StaleRenderTarget => "stale-render-target",
        }
    }

    /// Parse a wire token; `None` for unknown tokens (the codec refuses).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "focus-unknown" => Self::FocusUnknown,
            "send-target-unknown" => Self::SendTargetUnknown,
            "send-window-unknown" => Self::SendWindowUnknown,
            "send-refused" => Self::SendRefused,
            "view-output-unknown" => Self::ViewOutputUnknown,
            "view-target-unknown" => Self::ViewTargetUnknown,
            "transfer-in-flight" => Self::TransferInFlight,
            "direction-invalid" => Self::DirectionInvalid,
            "scope-held" => Self::ScopeHeld,
            "selection-unknown" => Self::SelectionUnknown,
            "migration-refused" => Self::MigrationRefused,
            "operation-refused" => Self::OperationRefused,
            "tiling-target-unknown" => Self::TilingTargetUnknown,
            "state-unsupported" => Self::StateUnsupported,
            "state-unknown" => Self::StateUnknown,
            "fullscreen-not-exitable" => Self::FullscreenNotExitable,
            "stale-render-target" => Self::StaleRenderTarget,
            _ => return None,
        })
    }
}

/// Correlated per-command outcome that the snapshot alone cannot express.
/// Wire shape is `{"op", ...}` with canonical key order frozen in
/// `encode_command_result`; every `u64` counter encodes as a bounded decimal
/// string (never a JSON number) so JavaScript adapters never lose precision
/// past 2^53.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandResult {
    /// Intentional-float placement: `rect` is the effective float rectangle
    /// (`None` for unfloat-to-tile). The adapter owns floating geometry and
    /// must not rewrite floats from snapshot rows; this result is the
    /// one-shot explicit placement provenance. `no_space` is true only
    /// when an explicit unfloat retry re-floated for lack of space (D5):
    /// the window stays floated, the adapter must not record a tile
    /// override, and the snapshot (still floated) IS the placement.
    Float {
        window: WindowId,
        rect: Option<Rect>,
        no_space: bool,
    },
    /// Whole-workspace migration provenance: `members` is the full relocated
    /// member set (tiled links plus carried float exceptions, excluding
    /// stayed sticky), `floats` the relocated float exception count.
    /// Actuation itself rides the snapshot member rows plus the retained
    /// migration transfer and the source/refill views; the adapter moves
    /// each member exactly once under the stable transfer identity.
    Migration {
        direction: Direction,
        source: DomainKey,
        target: DomainKey,
        members: Vec<WindowId>,
        floats: usize,
    },
    /// World-owned directional decision (stage 5): the ordered refusal
    /// lattice, float-focus target, constrained half-snap rect, and
    /// maximize-clear need for one
    /// [`WorldCommand::FocusDirectional`]/[`WorldCommand::MoveDirectional`]
    /// dispatch. `outcome` is the exact snap vocabulary token the adapter
    /// logs 1:1; `target` carries the float-focus window when one was
    /// selected (focus) or the cleared window needing the single clear
    /// (need-clear) or the stale subject (unknown-window stale refusals);
    /// `rect` carries the authorized visible half-snap desire for a float
    /// move, dispatched once through the retained float lane: the token
    /// itself never proves application, only native observation confirms
    /// it; `cause` carries the narrow refusal cause when one applies.
    /// Tiled success carries no result: the snapshot, transfers, and focus
    /// effects ARE the outcome. A need-clear result publishes a one-shot
    /// automatic `maximized: false` state desire under the originating op; the
    /// adapter dispatches the native clear at most once and reports a
    /// correlated state attempt, and the commandless core settlement resumes
    /// the original intent under the same op on proof.
    Directional {
        outcome: crate::world_directional::DirectionalOutcome,
        target: Option<WindowId>,
        rect: Option<Rect>,
        cause: Option<String>,
    },
    /// Maximize-toggle decision: `maximized` is the desired
    /// maximized flag after the toggle, `clear_fullscreen` the source
    /// fullscreen preimage (the adapter clears fullscreen first when
    /// true), `was_maximized` the source maximized preimage.
    Maximize {
        window: WindowId,
        maximized: bool,
        clear_fullscreen: bool,
        was_maximized: bool,
    },
    /// Accepted-report command rejection: the observations incorporated
    /// but the command refused without mutation. `kind` is the closed
    /// [`CommandRejectKind`] reason, never an adapter fallback.
    Rejected { kind: CommandRejectKind },
}

/// Maximum total commands (optional inline command plus caller-owned queue)
/// admitted in one ordered transition.
pub const MAX_BATCH_COMMANDS: usize = 128;

/// World incorporation verdict for one transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportIncorporation {
    Incorporated,
    BootstrapIntentOnly,
    Replay,
    NotAdmitted,
    Rejected,
}

/// Per-sequence command disposition for one transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandDisposition {
    Executed(Option<CommandResult>),
    /// The command named an already-current detached destination exactly:
    /// no View flight, effect, or focus was minted for it.
    RedundantDetached(DetachedDestination),
    Refused(CommandRejectKind),
    AlreadyConsumed,
    NotRun,
}

/// Sequence-keyed command disposition for one supplied batch entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchDisposition {
    pub seq: u64,
    pub disposition: CommandDisposition,
}

/// One queued batch entry: sequence, command, and the optional renderer
/// proof carried with it. `None` proof is the proofless behaviour: the
/// core batch validator skips proof validation for the entry (the
/// command still runs) and no proof is ever synthesised.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchedCommand {
    pub seq: u64,
    pub command: WorldCommand,
    pub renderer_input: Option<crate::world_report::RendererInput>,
}

impl BatchedCommand {
    /// Proofless batch entry: the common typed-caller shape.
    #[must_use]
    pub fn new(seq: u64, command: WorldCommand) -> Self {
        Self {
            seq,
            command,
            renderer_input: None,
        }
    }

    /// Proof-carrying batch entry.
    #[must_use]
    pub fn with_proof(
        seq: u64,
        command: WorldCommand,
        renderer_input: crate::world_report::RendererInput,
    ) -> Self {
        Self {
            seq,
            command,
            renderer_input: Some(renderer_input),
        }
    }
}

impl From<(u64, WorldCommand)> for BatchedCommand {
    fn from((seq, command): (u64, WorldCommand)) -> Self {
        Self::new(seq, command)
    }
}
