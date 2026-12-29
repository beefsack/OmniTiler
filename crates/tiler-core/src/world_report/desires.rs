use crate::directional::{NodeId, OutputId, WindowId, WorkspaceId};
use crate::geometry::Rect;

use super::{
    AuthorityScope, EffectCause, EffectKind, FloatOrigin, FocusDisposition, HoldReason,
    ScopeAuthority, TilingMode, ViewRef, VisibilitySample, WorkspaceRef,
};

/// Bound on frozen `afterShown` members per focus request (same
/// inventory alphabet as windows).
pub const MAX_FOCUS_MEMBERS: usize = 10_000;
/// Bound on each frozen `afterShown` scope lane (`views`, `selected`,
/// `departing`): one per output at most.
pub const MAX_FOCUS_VIEWS: usize = 16;
pub const MAX_FOCUS_SELECTED: usize = 16;
pub const MAX_FOCUS_DEPARTING: usize = 16;

/// Typed retained focus-request cause. Closed: explicit command
/// correlation, automatic admission intent, focus-follows-cursor hover,
/// and the positive close of the focused lifetime. Only
/// `explicit-command` carries a command sequence and only it may carry a
/// non-null `afterShown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusRequestCause {
    ExplicitCommand,
    AutomaticAdmission,
    FocusFollowsCursor,
    PositiveClose,
}

impl FocusRequestCause {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExplicitCommand => "explicit-command",
            Self::AutomaticAdmission => "automatic-admission",
            Self::FocusFollowsCursor => "focus-follows-cursor",
            Self::PositiveClose => "positive-close",
        }
    }

    /// Parse a wire token; `None` for unknown tokens (the codec refuses).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "explicit-command" => Self::ExplicitCommand,
            "automatic-admission" => Self::AutomaticAdmission,
            "focus-follows-cursor" => Self::FocusFollowsCursor,
            "positive-close" => Self::PositiveClose,
            _ => return None,
        })
    }
}

/// One frozen `afterShown` member row: the required window lifetime, its
/// frozen logical home, and the required nullable final published desire
/// frame (`None` waives frame equality, never the need for a readable
/// live frame).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AfterShownMember {
    pub win: WindowId,
    pub out: OutputId,
    pub ws: String,
    pub frame: Option<Rect>,
}

/// One frozen `afterShown` scope row: the frozen logical home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AfterShownScope {
    pub out: OutputId,
    pub ws: String,
}

/// Frozen selection dependencies for a selection-backed explicit focus
/// request: the existing parent operation id, the quoted issuing
/// observation counter, the required members with lifetime/home/frame,
/// the native-view targets and the affected selected/departing scopes.
/// A projection of existing selection state, not a new work id or a new
/// selection policy. `None` on the request replaces `awaitShown:false`;
/// non-null replaces `awaitShown:true`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AfterShown {
    pub op: String,
    pub obs: u64,
    pub members: Vec<AfterShownMember>,
    pub views: Vec<AfterShownScope>,
    pub selected: Vec<AfterShownScope>,
    pub departing: Vec<AfterShownScope>,
}

/// Frozen focus intent of one retained request: activate this window, or
/// clear the foreground without naming a window. The two arms are the
/// only shapes; a window arm always carries its id and a clear arm never
/// does, so a missing window id can never be read as a clear.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusTarget {
    Window(WindowId),
    Clear,
}

impl FocusTarget {
    /// The window id of a window arm; `None` exactly for [`Self::Clear`].
    #[must_use]
    pub fn window_id(&self) -> Option<&WindowId> {
        match self {
            FocusTarget::Window(window) => Some(window),
            FocusTarget::Clear => None,
        }
    }

    /// The correlated feedback target: the window id for a window arm,
    /// `None` exactly for [`Self::Clear`].
    #[must_use]
    pub fn feedback_target(&self) -> Option<WindowId> {
        self.window_id().cloned()
    }
}

/// One retained focus request (outbound only): the frozen target of the
/// winning focus decision plus its frozen activation scope, cause, command
/// correlation and frozen selection dependencies. `None` on the row
/// carries no focus intent: no activation is authorized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusRequest {
    pub id: String,
    pub target: FocusTarget,
    /// Publication revision that minted the request (quoted on the wire).
    pub issued_revision: u64,
    pub cause: FocusRequestCause,
    /// Frozen resolved activation scope.
    pub output: OutputId,
    /// Frozen resolved logical workspace id.
    pub workspace: String,
    /// Originating command sequence, `Some` exactly for
    /// `explicit-command`, `None` otherwise. Quoted decimal on the wire,
    /// `null` when absent.
    pub cmd_seq: Option<u64>,
    /// Frozen selection dependencies, non-null only for
    /// `explicit-command` selection-backed requests.
    pub after_shown: Option<AfterShown>,
}

/// One retained cursor-warp request (outbound only): at most one per
/// reply, minted by the core from a cross-output focus decision and
/// retained across later publications until spent, superseded, or
/// canceled. Every tuple field is frozen at mint: the same `id` never
/// retargets or recenters on relayout, so a re-emitted request is
/// byte-identical while nothing changes. `revision` is the focus decision
/// revision that minted the request (quoted on the wire).
/// `pointer_baseline` is the cumulative hardware-origin pointer-activity
/// generation observed at mint (`None` when unknown; a request is never
/// minted without a known baseline).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WarpRequest {
    pub id: String,
    pub target: WindowId,
    pub revision: u64,
    pub output: OutputId,
    pub workspace: WorkspaceId,
    pub point: (i32, i32),
    pub pointer_baseline: Option<u64>,
}

/// One-shot effect: the adapter marks it spent BEFORE first native dispatch;
/// duplicates and repeated diffs never reapply. Lost/stale effects drop
/// (at-most-once), never steal focus on a later unrelated report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OneShotEffect {
    pub(crate) id: String,
    pub(crate) kind: EffectKind,
    pub(crate) target: WindowId,
    /// Validity bound to the issuing `state_revision`; newer user input
    /// invalidates.
    pub(crate) issued_revision: u64,
    /// Typed correlation cause. `ExplicitCommand` carries the dispatching
    /// command in `command_seq`; the other causes carry `None` and must
    /// never actuate focus on adapters keeping observed-focus authority.
    pub(crate) cause: EffectCause,
    /// Original command sequence for explicit-command effects, `None`
    /// otherwise. Quoted decimal on the wire, `null` when absent.
    pub(crate) command_seq: Option<u64>,
    /// Arrival-ready grant. Only an explicit selection may grant this;
    /// every current engine producer publishes `false`.
    pub(crate) await_shown: bool,
}

impl OneShotEffect {
    /// Mint the explicit-focus outcome of executed focus command `seq`.
    /// The `fx-<seq>` identity remains unchanged but carries
    /// no correlation meaning; only the typed cause and command sequence
    /// establish correlation. Automatic
    /// admission intents mint compact `af-<token>` identities instead and
    /// must never actuate focus on adapters keeping observed-focus
    /// authority.
    #[must_use]
    pub(crate) fn explicit_focus(command_seq: u64, target: WindowId, issued_revision: u64) -> Self {
        Self {
            id: format!("fx-{command_seq}"),
            kind: EffectKind::Focus,
            target,
            issued_revision,
            cause: EffectCause::ExplicitCommand,
            command_seq: Some(command_seq),
            await_shown: false,
        }
    }

    /// True when this effect is the explicit-focus outcome of command `seq`
    /// (typed cause plus command-sequence correlation, never id spelling):
    /// every other focus effect is an automatic admission or hover intent
    /// and must not dispatch native focus where observations keep
    /// observed-focus authority. Effect ids stay opaque; an `fx-<seq>` id
    /// with any other cause (or a non-focus kind, or a different sequence)
    /// never matches, and a non-`fx-` id with the explicit cause and the
    /// command sequence does match.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_explicit_focus_for(&self, command_seq: u64) -> bool {
        self.kind == EffectKind::Focus
            && self.cause == EffectCause::ExplicitCommand
            && self.command_seq == Some(command_seq)
    }
}

/// Retained transfer/view target (D3=A): stays outstanding until confirmed,
/// superseded by newer external input, or settled by native refusal.
/// Stable operation identity fences ambiguous outcomes; a possibly-executed
/// transfer is never repeated without fresh unambiguous proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferKind {
    Window(WindowId),
    /// View-only operation: no window moves, only the output view changes.
    View,
    /// Whole-workspace migration: one live logical workspace id moves scope.
    /// `target_workspace` on the [`TransferTarget`] names the migrated id.
    Migration,
}

/// Retained transfer/view target (D3=A).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferTarget {
    pub operation_id: String,
    pub kind: TransferKind,
    pub target_output: OutputId,
    /// Stable core logical workspace id.
    pub target_workspace: String,
    pub follow: bool,
    /// Set when the last evidence was possibly-executed: the target stays
    /// desired but must not be re-actuated.
    pub held: bool,
}

/// Composed visibility target (outbound only): the desired shown state,
/// never a native unminimize command. `revision` is the world revision at
/// target authorization, retained across observation-only replies.
/// `fallback` is core permission for hide-only fallback after failed or
/// unproven focus; never set for shows. `None` on the row carries no
/// visibility target: no derived policy, no new authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisibilityTarget {
    pub shown: bool,
    pub revision: u64,
    pub fallback: bool,
}

/// Independent native property for [`StateTarget`]: one target per
/// property. `above` is the persistent project stacking ownership; it is
/// independent of the one-shot focus effect lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StateProperty {
    Fullscreen,
    Maximized,
    Sticky,
    Above,
}

impl StateProperty {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fullscreen => "fullscreen",
            Self::Maximized => "maximized",
            Self::Sticky => "sticky",
            Self::Above => "above",
        }
    }

    /// Parse a wire token; `None` for unknown tokens (the codec refuses).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "fullscreen" => Self::Fullscreen,
            "maximized" => Self::Maximized,
            "sticky" => Self::Sticky,
            "above" => Self::Above,
            _ => return None,
        })
    }
}

/// Independent native-state target (outbound only): the core-resolved
/// target for one property. `authority` carries this property's write
/// authority only; `command_seq` names the originating explicit command,
/// never parsed operation text. Empty on every row until the state lane
/// migrates: no derived policy, no new authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateTarget {
    pub property: StateProperty,
    pub value: bool,
    pub authority: ScopeAuthority,
    pub command_seq: Option<u64>,
    pub automatic_clear: bool,
}

/// Per-property window authority: floats/excluded/game rows may authorize
/// membership without authorizing frame changes, so one blanket boolean is
/// insufficient.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowDesire {
    pub lifetime: WindowId,
    pub output: OutputId,
    /// Stable core logical workspace id homing this window.
    pub workspace: String,
    pub allocation: Option<crate::geometry::Rect>,
    pub effective_frame: Option<crate::geometry::Rect>,
    pub frame_authority: ScopeAuthority,
    pub membership_authority: ScopeAuthority,
    /// Explicit ordinary-float classification (D4/D5): true for every
    /// retained float exception row in a controlled scope (user and
    /// capacity floats alike), false for tiled rows and for every
    /// unclassified protected/held/overlay/minimized row. The adapter
    /// must never infer float from a missing allocation alone: only a
    /// row with `floating` true AND untouched frame authority converges
    /// float intent.
    pub floating: bool,
    /// Diagnostic float origin (see [`FloatOrigin`]): `Some(Capacity)`
    /// only on capacity floats, `None` on ordinary floats and on every
    /// non-float row. No functional branches may read this field.
    pub float_origin: Option<FloatOrigin>,
    /// Explicit retained float-placement operation (`op-<cmdSeq>`) authorizing
    /// exactly one geometry write for this window. `None` (empty on the wire)
    /// authorizes nothing: ordinary floats keep their frames and a bare
    /// `Controlled` frame authority never writes float geometry. Set only
    /// while a [`crate::world_engine::WorldEngine`] retained float target is
    /// outstanding for this window; cleared on confirmation, proven refusal,
    /// external supersession, close, newer intent, or generation reset.
    pub frame_operation: Option<String>,
    /// Explicit command correlation for the published frame target:
    /// `Some` only with a published explicit retained operation token from
    /// the originating command, never a parsed id and never the latest
    /// report sequence. `None` with no published token.
    pub command_seq: Option<u64>,
    /// Composed visibility target, if any. `None` on every row until the
    /// visibility lane migrates.
    pub visibility: Option<VisibilityTarget>,
    /// Independent visibility write authority. Untouched on every row
    /// until the visibility lane migrates.
    pub visibility_authority: ScopeAuthority,
    /// Independent native-state targets. Empty on every row until the
    /// state lane migrates.
    pub state: Vec<StateTarget>,
}

/// Desired workspace row. `id` is the stable core logical workspace id;
/// `output` is its owning screen. `existence=false` is removal ELIGIBILITY
/// only (the adapter re-enumerates occupants, pins and minimum count before
/// deleting; unknown occupancy keeps). `native_binding` carries the
/// host-owned native desktop id bound to this logical workspace, only when
/// the `host_owned_workspace_domains` capability is set (`None` in the
/// default contract and for the ordinary trailing spare); it never
/// authorizes mapping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceDesire {
    pub id: String,
    pub output: OutputId,
    pub native_binding: Option<String>,
    pub scope: AuthorityScope,
    pub order: usize,
    pub tiling_mode: TilingMode,
    pub existence: bool,
    pub hold: Option<HoldReason>,
    /// Explicit trailing-spare designation: true only for the final
    /// parity-padded ring row when it is the empty unoccupied lifecycle
    /// spare. The wire omits the key unless true; adapters never infer
    /// the spare from an unbound row alone.
    pub trailing: bool,
}

/// Desired output row: `logical_view` is the persistent core-owned view
/// target (the stable logical workspace id shown). Observed focus is
/// informational only, never a focus command. `tiling_mode` is the
/// retained planner-owned mode of the current logical view (default
/// tiled), so the adapter can see floating outputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputDesire {
    pub output: OutputId,
    /// Logical workspace id shown, when the native→logical mapping is known.
    pub logical_view: Option<String>,
    pub tiling_mode: TilingMode,
    pub hold: Option<HoldReason>,
}

/// Scoped status row: every known scope is explicit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeStatus {
    pub scope: AuthorityScope,
    pub authority: ScopeAuthority,
}

/// Actuation attempt outcome with stable identity. Four states separate what
/// a boolean cannot: never tried, maybe ran (hold, never blindly repeat),
/// proven refusal (settle to observed/held), and external supersession
/// (newer user input wins). The core owns this latch vocabulary for
/// retained transfer/migration settlement (see [`crate::world_settle`]);
/// adapters never send verdicts, only raw mechanical attempts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttemptOutcome {
    Unattempted,
    PossiblyExecuted,
    RefusedProven,
    SupersededExternal,
    Applied,
}

impl AttemptOutcome {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unattempted => "unattempted",
            Self::PossiblyExecuted => "possibly-executed",
            Self::RefusedProven => "refused-proven",
            Self::SupersededExternal => "superseded-external",
            Self::Applied => "applied",
        }
    }
}

/// Mechanical outcome of one native frame setter call. Pure actuator
/// disposition, never a policy conclusion: `Accepted` means the setter
/// reported success (the caller still re-reads the frame; success alone
/// never proves geometry completion), `Refused` is an explicit native
/// refusal, and `Threw` is a throwing/ambiguous call that may have executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrameSetter {
    Accepted,
    Refused,
    Threw,
}

impl FrameSetter {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Refused => "refused",
            Self::Threw => "threw",
        }
    }
}

/// Mechanical outcome of one native membership write attempt. Pure actuator
/// disposition, never a policy conclusion: `Called(setter)` records an actual
/// native setter call, `AlreadyAtTarget` is a consumed operation whose
/// matching readback already proves the target with no native call, and
/// `RefusedBeforeCall` records a terminal pre-dispatch fence with no native
/// call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemberDisposition {
    Called(FrameSetter),
    AlreadyAtTarget,
    RefusedBeforeCall,
}

impl From<FrameSetter> for MemberDisposition {
    fn from(value: FrameSetter) -> Self {
        Self::Called(value)
    }
}

/// Structural purpose of one native frame attempt: either an ordinary layout
/// frame write (`Layout`) or an explicit retained float-placement write
/// (`FloatPlacement`) with a nonempty opaque operation id and optional
/// readable prewrite frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FramePurpose {
    Layout,
    FloatPlacement {
        operation_id: String,
        prewrite: Option<Rect>,
    },
}

impl FramePurpose {
    #[must_use]
    pub fn operation_id(&self) -> Option<&str> {
        match self {
            Self::Layout => None,
            Self::FloatPlacement { operation_id, .. } => Some(operation_id.as_str()),
        }
    }

    #[must_use]
    pub const fn prewrite(&self) -> Option<Rect> {
        match self {
            Self::Layout => None,
            Self::FloatPlacement { prewrite, .. } => *prewrite,
        }
    }
}

/// One normalized raw frame attempt: the mechanical facts behind a single
/// native frame write, reported on the next report for the core-owned
/// anti-fighting policy (see [`crate::world_frames`]) and explicit
/// float-placement completion (see [`crate::world_engine::WorldEngine`]
/// retained floats settled in [`crate::world_settle`]). The adapter writes,
/// re-reads, and reports; the core compares desired and observed and owns
/// suppression, retry backoff, and completion. Never a policy conclusion:
/// no clamp/suppress verdict and no float outcome verdict ride here.
/// The next report's window observations must be captured after this
/// attempt's immediate readback. Later observation is not, by itself,
/// proof that an asynchronous native configure completed.
///
/// - `target` is the attempted frame (the core's published desire, echoed
///   as correlation so the core matches the attempt to its desire).
/// - `readback` is the immediate post-write frame (`None` = unreadable).
/// - `dpi_before`/`dpi_after` are the live window DPI around the write
///   (`None` = unreadable, or the adapter coordinate space has no per-window
///   basis; never guessed). A changed basis invalidates the placement: it
///   never becomes a stable clamp and never confirms a float.
/// - `attempt_ms` is the adapter monotonic clock at the write, in the same
///   arbitrary-epoch milliseconds as the report `monotonic_ms`. The core
///   consumes each attempt idempotently by this stamp, so redelivery after
///   a lost acknowledgement never renews backoff.
/// - `operation_id` correlates an explicit float-placement write to its
///   retained core operation (`Some("op-<cmdSeq>")`, exact match on
///   operation id plus window plus target). `None` is an ordinary frame
///   write with no placement authority: it never settles a float.
/// - `prewrite` is the live frame immediately before the write
///   (`None` = unreadable). Only an explicit native refusal with an
///   unchanged readable preimage proves refusal; anything else latches
///   ambiguity. `Some` without an operation id is invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameAttempt {
    pub window: WindowId,
    pub target: Rect,
    pub disposition: FrameSetter,
    pub readback: Option<Rect>,
    pub dpi_before: Option<u32>,
    pub dpi_after: Option<u32>,
    pub attempt_id: u64,
    pub attempt_ms: Option<u64>,
    pub purpose: FramePurpose,
}

/// One normalized raw membership attempt: the mechanical facts behind a
/// single native membership write for one window under one retained
/// operation (window transfer or whole-workspace migration member). The
/// adapter checks mechanical authority/freshness/lifetime gates, writes,
/// re-reads homing, and reports; the core derives confirmation, proven
/// refusal, ambiguity, and external supersession from this evidence plus
/// the staged observation. Never a policy conclusion: no outcome verdict
/// rides here.
///
/// - `operation_id` is the retained transfer operation (window transfer
///   id, or the migration parent id for members). Exact match on operation
///   id plus window plus target.
/// - `target_output`/`target_workspace` echo the retained target as
///   correlation so the core matches the attempt to its desire.
/// - `setter` is the mechanical disposition (`Accepted` never proves
///   arrival by itself, `Refused` is an explicit native refusal, `Threw`
///   is a throwing/ambiguous call, `AlreadyAtTarget` is a consumed
///   operation whose matching readback already proves the target with
///   no native call, `RefusedBeforeCall` is a pre-dispatch fence refusal
///   with zero native calls).
/// - `pre`/`post` are namespaced references observed immediately before and
///   after the write (`None` = unreadable). Member refs are logical on the
///   native-free route and native on the host-owned route. The embedded
///   output is authoritative for affinity and native translation. Only a
///   `Called(Refused)` explicit refusal with an unchanged readable
///   preimage proves refusal on that lane. For `RefusedBeforeCall`,
///   `pre` is absent and `post` is the single freshly observed native
///   home after the refusal, not a write readback; core still requires a
///   matching staged observation to retire the transfer.
/// - `attempt_ms` is the adapter monotonic clock at the write. For the
///   no-call dispositions (`AlreadyAtTarget` and `RefusedBeforeCall`) it
///   is the call/no-call consumption stamp, in the same arbitrary-epoch
///   milliseconds as the report `monotonic_ms`, matching
///   [`FrameAttempt::attempt_ms`] idempotency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberAttempt {
    pub operation_id: String,
    pub window: WindowId,
    pub target_output: OutputId,
    pub target_workspace: String,
    pub disposition: MemberDisposition,
    pub pre: Option<WorkspaceRef>,
    pub post: Option<WorkspaceRef>,
    pub attempt_ms: u64,
}

/// One normalized raw view attempt: the mechanical facts behind a single
/// native view write for one owning phase (standalone view id, follow
/// parent, migration-target parent, or refill child id). Same
/// write/re-read/report split as [`MemberAttempt`]: the core derives every
/// verdict. Follow misses stay ambiguous parent membership, never a
/// refused window.
///
/// - `operation_id` is the owning phase id (the retained view id itself
///   for standalone/refill rows, the window parent for follow, the
///   migration parent for the target view).
/// - `pre`/`post` are namespaced native refs immediately before/after the
///   write (`None` = unreadable); `baseline` is the native observation-time
///   view (`None` = unknown). View attempts exist only for host-owned
///   selectors. Only an explicit refusal
///   with an unchanged readable preimage proves refusal; a readable post
///   that is neither the baseline nor the target proves newer external
///   input.
///   The core translates each reference through its own binding at the
///   output carried by that reference. A translated post proving the target
///   was reached followed by a different known current proves the proven
///   view was abandoned (newer external input wins). Native-free visibility
///   and focus observations remain separate from selector-attempt evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewAttempt {
    pub operation_id: String,
    pub target_output: OutputId,
    pub target_workspace: String,
    pub disposition: FrameSetter,
    pub pre: Option<ViewRef>,
    pub post: Option<ViewRef>,
    pub baseline: Option<ViewRef>,
    pub attempt_ms: u64,
    /// Adapter-bracketed membership read for an accepted detached post;
    /// `None` withholds proof. Never proof by itself.
    pub post_member: Option<WindowId>,
}

/// One normalized raw native-state attempt: the mechanical facts behind a
/// single native fullscreen/maximize/sticky/above write, reported on the
/// next report. The adapter writes, re-reads the property, and reports;
/// the core owns every verdict. Never a policy conclusion: no outcome
/// verdict rides here.
///
/// - `window`/`property`/`target` echo the exact core native-state target
///   as correlation so the core matches the attempt to its desire.
/// - `revision` is the acted-on `WorldReplyV4` publication `rev`,
///   preserved when redelivering the original evidence (wire `rev`,
///   quoted decimal). The core correlates within the retained binding
///   revision through the latest published revision.
/// - `setter` is the mechanical disposition (`Accepted` never proves
///   completion by itself, `Refused` is an explicit native refusal,
///   `Threw` is a throwing/ambiguous call).
/// - `pre`/`post` are the live property states immediately before/after
///   the write (`None` = unreadable). Only an explicit refusal with an
///   unchanged readable preimage proves refusal; anything else latches
///   ambiguity.
/// - `attempt_ms` matches [`FrameAttempt::attempt_ms`] idempotency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateAttempt {
    pub window: WindowId,
    pub property: StateProperty,
    pub target: bool,
    pub revision: u64,
    pub disposition: FrameSetter,
    pub pre: Option<bool>,
    pub post: Option<bool>,
    pub attempt_ms: u64,
}

/// Bound on correlated one-shot native focus evidence rows per report
/// (`focusFeedback`): raw facts only, never focus proof or authority.
pub const MAX_WORLD_FOCUS_FEEDBACK: usize = 1024;
/// Bound on readiness brackets TOTAL across every focus row per report:
/// no per-row duplicate or per-bracket uniqueness rule is implied, only
/// this total.
pub const MAX_ARRIVAL_BRACKETS_TOTAL: usize = 10_000;

/// Exclusive native/output location for one readiness bracket: the
/// native-home arm only on host-owned hosts, the observed-output arm only
/// elsewhere. `None` home/out/frame is valid unreadable evidence that
/// cannot prove readiness, never a default. A non-null native home must
/// use the native namespace; no logical home is returned by the adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArrivalLocation {
    Native { home: Option<WorkspaceRef> },
    Output { out: Option<OutputId> },
}

impl ArrivalLocation {
    /// Wire token for the carried arm, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::Native { .. } => "native",
            Self::Output { .. } => "output",
        }
    }

    /// True for the native-home arm.
    #[must_use]
    pub const fn is_native(&self) -> bool {
        matches!(self, Self::Native { .. })
    }
}

/// One raw readiness bracket: the arrival subject, the common source
/// watermark, the first lifetime/visibility read, the exclusive location
/// read BETWEEN before/after, the native frame read BETWEEN, and the final
/// read. Facts only, never a readiness verdict: unreadable or mismatched
/// facts are preserved as facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrivalBracket {
    pub window: WindowId,
    pub obs: u64,
    pub before: VisibilitySample,
    pub location: ArrivalLocation,
    pub frame: Option<Rect>,
    pub after: VisibilitySample,
}

/// One correlated one-shot native focus evidence row: the existing focus
/// grant correlation plus the at-most-once call/no-call disposition, the
/// mechanical reason, the live foreground before/after (`None` unknown,
/// never empty), the foreground proof, the readiness brackets, and the
/// original stamp. Blocked subjects carry their `LastWrite` no-call
/// evidence, not a different array arm. Raw facts only; uncorrelated
/// ingress mints no authority.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusFeedback {
    pub id: String,
    /// `None` only for the feedback of a [`FocusTarget::Clear`] request;
    /// a window request correlates only with `Some` of its exact id.
    pub target: Option<WindowId>,
    pub revision: u64,
    pub disposition: FocusDisposition,
    pub pre: Option<WindowId>,
    pub post: Option<WindowId>,
    pub foreground_proven: bool,
    pub arrival: Vec<ArrivalBracket>,
    pub attempt_ms: u64,
}

/// One normalized pager frame source row (stage 5): an opaque member
/// lifetime plus its distinct frame sources in adapter units. `live` is the
/// fresh native frame from this tick's enumeration (observed visible frame
/// or retained overlay row frame); `float_frame`/`tile_frame` are the
/// adapter's retained slot snapshots. Every slot is optional; the core
/// resolves live first, then float, then tile. Sources are normalized
/// observations only: they never admit members or authorize writes, and
/// the core never reads `WindowFact.rect` for pager content (fact frames
/// are normalized for homing/overlay policy, e.g. a retained overlay row
/// carries its tile slot while the fresh native frame rides `live`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentationPagerFrame {
    pub window: WindowId,
    pub live: Option<Rect>,
    pub float_frame: Option<Rect>,
    pub tile_frame: Option<Rect>,
}

/// Staged v4 presentation rows (normative target in
/// `docs/porting/world-contract.md`): shape witnesses for the staged row
/// codecs only, NOT yet part of [`WorldReportV4`](crate::world_report::WorldReportV4).
/// No fields are added to `WorldReportV4` here, and no existing consumer changes meaning.
/// Staged v4 frame witness: exactly `{win, obs, frame, foreground}`.
/// Shape only: well-formed but dangling/mismatched ids are accepted here;
/// causal join and target-row validation belong to later units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameWitness {
    pub win: WindowId,
    pub obs: u64,
    pub frame: Rect,
    pub foreground: WindowId,
}

/// Staged v4 renderer target: the exact core-drawn row selected by native
/// hit mapping. `WorkspaceId`, `WindowId`, and `NodeId` share the opaque-id
/// alphabet but stay distinct types; only the window arm carries `win` and
/// only the group arm carries `group`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderTarget {
    Workspace {
        out: OutputId,
        ws: WorkspaceId,
    },
    Window {
        out: OutputId,
        ws: WorkspaceId,
        win: WindowId,
    },
    Group {
        out: OutputId,
        ws: WorkspaceId,
        group: NodeId,
    },
}

/// Staged v4 renderer input: the actually drawn revision plus its exact
/// target row. Always an object here; top-level nullability and
/// command-pairing belong to the future whole-report integration, not this
/// shape codec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RendererInput {
    pub rev: u64,
    pub target: RenderTarget,
}
