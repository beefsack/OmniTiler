//! Portable world report/reply contract (D1-D5).
//!
//! Serde-free typed envelope: each accepted report returns a
//! [full desired snapshot](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/core-full-state-replies.md).
//! No transport, JSON, platform, or process imports. Reuses the existing typed carriers
//! ([`crate::directional`] ids, [`crate::geometry::Rect`]) rather than lossy
//! clones, so the transition in [`crate::world_engine`] and the protocol
//! codec share one shape.
//!
//! The [`WorldEngine`] owns the transition; this module owns shapes,
//! validation, and freshness. Wire sizing and canonical encoding live in
//! `tiler-protocol`.
//!
//! Contract version 3 is logical-first plus the required neutral
//! all-native-window occupancy lane on every native row (complete,
//! readable, or explicit unknown; strict coverage of each ordered id).

use crate::directional::{OutputId, WindowId};
use crate::ids::{DetachedSurfaceId, NativeWorkspaceId};

mod commands;
mod desires;
mod facts;
mod report_v4;
mod validation;

pub use commands::{
    BatchDisposition, BatchedCommand, CommandDisposition, CommandRejectKind, CommandResult,
    FocusDirectionalSubject, MAX_BATCH_COMMANDS, OperationEvent, OperationKind, OperationOutcome,
    ReportIncorporation, SendSource, SwitchEvent, SwitchFocus, SwitchOutcome, WorldCommand,
};
pub(crate) use desires::OneShotEffect;
pub use desires::{
    AfterShown, AfterShownMember, AfterShownScope, ArrivalBracket, ArrivalLocation, AttemptOutcome,
    FocusFeedback, FocusRequest, FocusRequestCause, FocusTarget, FrameAttempt, FramePurpose,
    FrameSetter, FrameWitness, MAX_ARRIVAL_BRACKETS_TOTAL, MAX_FOCUS_DEPARTING, MAX_FOCUS_MEMBERS,
    MAX_FOCUS_SELECTED, MAX_FOCUS_VIEWS, MAX_WORLD_FOCUS_FEEDBACK, MemberAttempt,
    MemberDisposition, OutputDesire, PresentationPagerFrame, RenderTarget, RendererInput,
    ScopeStatus, StateAttempt, StateProperty, StateTarget, TransferKind, TransferTarget,
    ViewAttempt, VisibilityTarget, WarpRequest, WindowDesire, WorkspaceDesire,
};
pub use facts::{
    ActivationPolicy, FocusChange, FocusChanges, FocusDisposition, FocusNoCallReason,
    FullscreenOwner, LastWritePath, MAX_FOCUS_CHANGES, NativeCreationAttempt, NativeCreationDesire,
    NativeObservation, NativeOccupancy, NativeWorkspaceFact, ScreenReport, VisibilityAttempt,
    VisibilityDisposition, VisibilityFact, VisibilityReason, VisibilitySample, WindowFact,
    WindowType,
};
pub use report_v4::{
    AttemptLaneV4, BorderHideReasonV4, BorderPresentationV4, DragPreviewV4, HeldAttemptRow,
    HeldNativeRow, HeldPresentationRow, HeldScreenRow, HeldWindowRow, MAX_REPLY_DIAGNOSTICS,
    MAX_REPLY_NATIVE_CREATIONS, MAX_REPLY_OPERATIONS, MAX_REPLY_OUTPUTS, MAX_REPLY_SCOPES,
    MAX_REPLY_SWITCH_EVENTS, MAX_REPLY_TRANSFERS, MAX_REPLY_WINDOWS, MAX_REPLY_WORKSPACES,
    MAX_STATE_TARGETS_PER_WINDOW, OutputIdentity, PresentationIngressV4, PresentationPagerFrameV4,
    PresentationRowV4, RowDiagnostic, RowDiagnosticKind, RowDiagnosticLane, TransferTargetV4,
    WorldPresentationV4, WorldReplyV4, WorldReportV4,
};
pub use validation::{
    check_screen_structure, check_window_structure, is_current_focus_command,
    is_intent_save_command_v4, valid_command, valid_operation, valid_send_source,
    validate_after_shown_reason, validate_focus_request_reason, validate_intent_desired_reason,
};
pub(crate) use validation::{
    conflicting_window, gradable_screen, gradable_window, graded_held_row, graded_held_window_row,
    hidden_window_id_violation,
};

/// World envelope version (single source for the wire `v`). Version 4 is
/// the logical-first contract plus the required neutral all-native-window
/// occupancy lane: stable core workspace ids authorize mapping, screens
/// plus window facts are the only observation prerequisites, native
/// workspace domains are an explicit capability-named opt-in, and every
/// native row carries an explicit occupancy row per ordered desktop
/// (`count: null` is unknown, never an inferred zero). Renderer input is
/// carried (`rendererInput` required, `views` removed) and identifiable
/// bad rows are held narrowly instead of refusing the envelope.
pub const WORLD_CONTRACT_VERSION: u32 = 4;

/// Typed authority target; wire encoding is a closed tagged record.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AuthorityScope {
    Output(OutputId),
    Workspace {
        output: OutputId,
        workspace: crate::directional::WorkspaceId,
    },
}

impl AuthorityScope {
    #[must_use]
    pub fn covers_workspace(&self, output: &OutputId, workspace: &str) -> bool {
        match self {
            Self::Output(scope_output) => scope_output == output,
            Self::Workspace {
                output: scope_output,
                workspace: scope_workspace,
            } => scope_output == output && scope_workspace.0 == workspace,
        }
    }
}

/// Workspace reference with an explicit logical/native namespace.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum WorkspaceRef {
    Logical {
        output: OutputId,
        workspace: crate::directional::WorkspaceId,
    },
    Native {
        output: OutputId,
        workspace: NativeWorkspaceId,
    },
}

/// Physical detached native surface reference: the output plus the opaque
/// surface id. Never a logical identity and never comparable with
/// [`NativeWorkspaceId`] by spelling.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DetachedRef {
    pub output: OutputId,
    pub surface: DetachedSurfaceId,
}

/// Typed physical view reference used by view evidence and view focus
/// events: exactly the existing native arm or a detached surface. No logical
/// arm: logical view evidence is not a physical view.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ViewRef {
    Native {
        output: OutputId,
        workspace: NativeWorkspaceId,
    },
    Detached(DetachedRef),
}

impl ViewRef {
    /// Output affinity carried by the reference.
    #[must_use]
    pub fn output(&self) -> &OutputId {
        match self {
            Self::Native { output, .. } => output,
            Self::Detached(detached) => &detached.output,
        }
    }

    /// Native desktop arm, if any. Detached surfaces never translate
    /// through desktop bindings.
    #[must_use]
    pub fn native_workspace(&self) -> Option<&NativeWorkspaceId> {
        match self {
            Self::Native { workspace, .. } => Some(workspace),
            Self::Detached(_) => None,
        }
    }
}

/// Frozen detached destination of one standalone explicit selection grant:
/// the physical target surface plus the intended member lifetime.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DetachedDestination {
    pub surface: DetachedRef,
    pub member: WindowId,
}

/// Hard input caps so the worst-case budget is bounded before any work.
pub const MAX_WORLD_SCREENS: usize = 16;
pub const MAX_WORLD_FACTS: usize = 10_000;
/// Bound on explicit-close ids per report (same lifetime alphabet as windows).
pub const MAX_WORLD_CLOSED: usize = 10_000;
pub const MAX_WORLD_VIEWS: usize = 16;
/// Bound on mechanical frame attempts per report (same lifetime alphabet as
/// windows): one latest-wins attempt per window at most, so the worst case
/// is bounded by the window inventory itself.
pub const MAX_WORLD_FRAMES: usize = 1024;
/// Bound on host-owned native observations per report (only carried when the
/// `host_owned_workspace_domains` capability is set).
pub const MAX_WORLD_NATIVE: usize = 4096;
pub const MAX_NATIVE_PER_OUTPUT: usize = 256;
/// Bound on mechanical membership attempts per report (one latest-wins row
/// per operation window at most).
pub const MAX_WORLD_MEMBER_ATTEMPTS: usize = 1024;
/// Bound on mechanical view attempts per report (one latest-wins row per
/// owning view phase at most).
pub const MAX_WORLD_VIEW_ATTEMPTS: usize = 1024;
/// Bound on mechanical native creation attempts per report (one latest-wins
/// row per outstanding creation operation at most).
pub const MAX_WORLD_CREATION_ATTEMPTS: usize = 256;
/// Bound on mechanical native-state attempts per report (one latest-wins
/// row per window property at most).
pub const MAX_WORLD_STATE_ATTEMPTS: usize = 1024;
/// Bound on mechanical visibility attempts per report (one latest-wins row
/// per window at most, matching the window fact ceiling).
pub const MAX_WORLD_VISIBILITY_ATTEMPTS: usize = 10_000;
/// Total bound on `propertyAttempts` per report across all five kinds
/// (4 * 1024 + 10_000), including held rows.
pub const MAX_WORLD_PROPERTY_ATTEMPTS: usize = 14_096;
/// Bound on the presentation native order per report (same lifetime
/// alphabet as windows): the adapter's top-to-bottom stacking snapshot.
pub const MAX_PRESENTATION_ORDER: usize = 1024;

/// Bound on host-scaled presentation style numbers per report: adapter DPI
/// scaling already applied, so values stay in ordinary pixel range.
pub const MAX_PRESENTATION_STYLE_PX: i32 = 1024;
/// Bound on one native occupant count: neutral all-window occupancy per
/// ordered desktop (managed, unmanaged, and deleted occupants alike).
/// `None` on the wire (`null`) is explicit unknown, never an inferred zero.
pub const MAX_NATIVE_OCCUPANTS_PER_DESKTOP: u32 = 10_000;
/// Bound on one output identity text in UTF-8 bytes (manufacturer, model,
/// serial, connector): overbound identity holds the identifiable screen
/// row narrowly instead of refusing the report.
pub const MAX_IDENTITY_TEXT_BYTES: usize = 256;

/// Bound on one native window metadata text in UTF-8 bytes (role, appId,
/// executable, class, title): overbound text holds the identifiable window
/// row narrowly instead of refusing the report. Shared with the handshake
/// identity grammar in [`crate::connection::valid_identity_text`].
pub const MAX_METADATA_TEXT_BYTES: usize = 4096;

/// Bound on opaque host intent return rows per report (`intentRecords`).
pub const MAX_INTENT_RECORDS: usize = 10_000;
/// Bound on retained core intent desire rows per reply (`intentDesired`).
/// One authoritative current target per window lifetime, including explicit
/// null clears; missing rows carry no storage authority and never delete.
pub const MAX_INTENT_DESIRED: usize = 10_000;
/// Bound on retained core lifetime membership records (`world.workspace.members`).
pub const MAX_RETAINED_MEMBERSHIPS: usize = 10_000;

/// Opaque host intent return row: the storage-verified live subject plus the
/// exact core record bytes, never interpreted by the adapter. The outer
/// `data` string only carries the slot bound (<=1024 UTF-8 bytes); inner
/// version/shape verdicts never change this envelope validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentRecord {
    pub win: WindowId,
    pub data: String,
}

/// Retained core intent desire: one authoritative current target per window
/// lifetime, bound by `(adapter, gen, win)`. `Some` is the exact typed save
/// value (wire opaque string, canonical inner v1); `None` (wire `null`) is
/// an explicit desired slot absence kept after successful clear. A missing
/// row carries no storage authority and never deletes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntentDesire {
    pub win: WindowId,
    pub data: Option<crate::intent_data::IntentData>,
}

/// Tiling policy for one desired workspace row. The core retains one mode
/// per workspace (Planner-owned, set through
/// [`WorldCommand::SetWorkspaceTiling`] or flipped through
/// [`WorldCommand::ToggleWorkspaceTiling`); the adapter never decides.
/// `Tiled` is core-managed; `Floating` leaves native geometry alone (no
/// frame writes) with the scope explicitly untouched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TilingMode {
    Tiled,
    Floating,
}

impl TilingMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tiled => "tiled",
            Self::Floating => "floating",
        }
    }
}

/// Typed authority scope for a particular logical workspace on its owning
/// live output. Shared internal workspace identity is projected by callers
/// through each owning output, never serialized as a synthetic `shared` id.
#[must_use]
pub fn workspace_authority_scope(output: &OutputId, workspace: &str) -> AuthorityScope {
    AuthorityScope::Workspace {
        output: output.clone(),
        workspace: crate::directional::WorkspaceId(workspace.to_owned()),
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HoldReason {
    Unreadable,
    IncompleteInventory,
    GestureBarrier,
    RefusedTarget,
    AmbiguousCreation,
    OccupiedRemoval,
    ConstraintClamp,
    /// Minimized lifetime: retained in its homed domain with no managed
    /// geometry. Explicit row, never silent absence or inferred close.
    Minimized,
}

impl HoldReason {
    /// Every variant, for consumers that validate wire tokens against the
    /// closed set. `hold_reason_all_lists_every_variant` matches
    /// exhaustively, so a new variant fails to compile there until it is
    /// listed here too.
    pub const ALL: [Self; 8] = [
        Self::Unreadable,
        Self::IncompleteInventory,
        Self::GestureBarrier,
        Self::RefusedTarget,
        Self::AmbiguousCreation,
        Self::OccupiedRemoval,
        Self::ConstraintClamp,
        Self::Minimized,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unreadable => "unreadable",
            Self::IncompleteInventory => "incomplete-inventory",
            Self::GestureBarrier => "gesture-barrier",
            Self::RefusedTarget => "refused-target",
            Self::AmbiguousCreation => "ambiguous-creation",
            Self::OccupiedRemoval => "occupied-removal",
            Self::ConstraintClamp => "constraint-clamp",
            Self::Minimized => "minimized",
        }
    }
}

/// Per-scope authority: every known scope has an explicit status. Omission
/// means desired absence ONLY inside a completely enumerated controlled
/// inventory; omission inside held/untouched authorizes no write/retirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScopeAuthority {
    Controlled,
    Untouched,
    Hold(HoldReason),
}

impl ScopeAuthority {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Controlled => "controlled",
            Self::Untouched => "untouched",
            Self::Hold(_) => "hold",
        }
    }

    #[must_use]
    pub const fn hold_reason(self) -> Option<HoldReason> {
        match self {
            Self::Hold(reason) => Some(reason),
            _ => None,
        }
    }
}

/// Diagnostic float origin (D4, selected 2026-10-17): provenance only,
/// never a functional branch. `Capacity` means the window floats because
/// no split was available; ordinary user floats carry `None`. Every
/// capacity float is functionally an ordinary float.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FloatOrigin {
    Capacity,
}

impl FloatOrigin {
    /// Wire token for this value, matching the protocol codec vocabulary.
    /// `None` on the row encodes as the empty token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Capacity => "capacity",
        }
    }
}

/// One-shot effect kind. Closed: focus only. Transfer/view
/// targets are persistent ([`TransferTarget`]), never effects (D3=A).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EffectKind {
    Focus,
}

impl EffectKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Focus => "focus",
        }
    }
}

/// Typed one-shot effect cause. Closed: explicit command correlation,
/// automatic admission intent, and focus-follows-cursor hover only. The
/// typed cause replaces effect-id spelling interpretation (`fx-`/`af-`/
/// `ffc-`): ids stay opaque to correlation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EffectCause {
    ExplicitCommand,
    AutomaticAdmission,
    FocusFollowsCursor,
}

impl EffectCause {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ExplicitCommand => "explicit-command",
            Self::AutomaticAdmission => "automatic-admission",
            Self::FocusFollowsCursor => "focus-follows-cursor",
        }
    }

    /// Parse a wire token; `None` for unknown tokens (the codec refuses).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "explicit-command" => Self::ExplicitCommand,
            "automatic-admission" => Self::AutomaticAdmission,
            "focus-follows-cursor" => Self::FocusFollowsCursor,
            _ => return None,
        })
    }
}

#[cfg(test)]
#[path = "world_report_tests.rs"]
mod tests;
