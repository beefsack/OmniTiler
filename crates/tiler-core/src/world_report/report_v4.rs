use crate::directional::{OutputId, WindowId};
use crate::geometry::Rect;
use crate::gesture::{GestureIngress, GestureSettled};
use crate::session::{DomainKey, DragHoverPrior};

use super::{
    AuthorityScope, DetachedDestination, FocusChanges, FocusFeedback, FocusRequest, FrameAttempt,
    FrameWitness, IntentDesire, IntentRecord, MemberAttempt, NativeCreationAttempt,
    NativeCreationDesire, NativeObservation, OperationEvent, OutputDesire, RendererInput,
    ScopeStatus, ScreenReport, StateAttempt, SwitchEvent, TransferKind, ViewAttempt,
    VisibilityAttempt, WarpRequest, WindowDesire, WindowFact, WorkspaceDesire, WorldCommand,
};

/// Staged v4 pager frame source row: one opaque member lifetime plus its
/// single fresh frame source (`None` is unreadable, never a guess).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentationPagerFrameV4 {
    pub window: WindowId,
    pub live: Option<Rect>,
}

/// Staged v4 presentation ingress: the genuinely observed foreground facts
/// plus the native stacking snapshot and fresh frame sources.
///
/// Shape notes (contract-order key order for the canonical writer):
/// `foreground, minimized, maximized, fullscreen, hostHidden,
/// hiddenWorkspace, frame, chordHeld, moveWindow, pagerOrder, pagerFrames,
/// witness, foregroundOut`; the first five foreground facts plus `frame`,
/// `witness` and `foregroundOut` are required-but-nullable (`None` is
/// unknown, never a default); `foreground`/`moveWindow` allow the explicit
/// empty string (none), every other id slot is a nonempty opaque id.
/// Pager rows are exactly `{win, live}` (no retained float/tile slots).
/// Witness ids need not match one another, the ingress, or live reports in
/// the shape codec: well-formed but dangling/mismatched rows are accepted
/// as shape only (causal join and target-row validation belong to later
/// units).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PresentationIngressV4 {
    pub foreground: String,
    pub foreground_minimized: Option<bool>,
    pub foreground_maximized: Option<bool>,
    pub foreground_fullscreen: Option<bool>,
    pub foreground_host_hidden: Option<bool>,
    pub foreground_hidden_workspace: Option<bool>,
    pub foreground_frame: Option<Rect>,
    pub chord_held: bool,
    pub move_window: String,
    pub pager_order: Vec<WindowId>,
    pub pager_frames: Vec<PresentationPagerFrameV4>,
    pub witness: Option<FrameWitness>,
    pub foreground_out: Option<OutputId>,
}

/// Staged v4 anchored-border hide reason: closed vocabulary with
/// `host-hidden` (v3 `cloaked` renamed). Legacy
/// [`crate::visual::BorderHideReason`] stays untouched for the v3 path.
/// `None` on the row encodes as `""`: both the visible verdict and the
/// carried-forward hidden geometry veto (eligible but uncomputable bounds)
/// spell the empty reason, matching the existing v3 writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderHideReasonV4 {
    Disabled,
    NoTarget,
    Minimized,
    Maximized,
    Fullscreen,
    HostHidden,
    HiddenWorkspace,
    Shell,
    Suspended,
}

impl BorderHideReasonV4 {
    /// Closed wire token for this value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::NoTarget => "no-target",
            Self::Minimized => "minimized",
            Self::Maximized => "maximized",
            Self::Fullscreen => "fullscreen",
            Self::HostHidden => "host-hidden",
            Self::HiddenWorkspace => "hidden-workspace",
            Self::Shell => "shell",
            Self::Suspended => "suspended",
        }
    }
}

/// Staged v4 anchored border row (normative target in
/// `docs/porting/world-contract.md`): the v4 reply-carried shape in
/// [`WorldPresentationV4`]. Shares the retained vocabulary with no separate
/// legacy path. No existing producer, writer, reservation,
/// or envelope changes meaning.
///
/// Shape notes (contract table key order for the canonical writer):
/// `visible, reason, subject, outsets, width, radius, witness`. Every key
/// is required on the wire; the last five are required-but-nullable
/// (`None` is wire `null`). `reason` `None` spells `""`: required when
/// `visible`, also valid when hidden (geometry veto carry-forward).
/// `outsets` is `[left, top, right, bottom]` adapter-unit integers;
/// `width`/`radius` are nonnegative integers, `None` without descriptor.
/// The descriptor fields are independent at row level: the row shape does
/// not validate causal or producer consistency (no subject/witness
/// equality or join is checked here).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BorderPresentationV4 {
    pub visible: bool,
    pub reason: Option<BorderHideReasonV4>,
    pub subject: Option<WindowId>,
    pub outsets: Option<[i32; 4]>,
    pub width: Option<i32>,
    pub radius: Option<i32>,
    pub witness: Option<FrameWitness>,
}

/// Native reconnect identity metadata for one output: neutral adapter-read
/// strings, never adapter identity policy. Each of the four required keys
/// is `None` (wire `null`) when unknown; empty strings stay preserved as
/// `Some("")` (never normalized to unknown). Present values are bounded to
/// 256 UTF-8 bytes each; the connector names the native connection
/// identity only when its physical-connection normalization is proved
/// (never a display id, UUID, ordinal, or unit number alone).
/// The core derives physical reconnect identity from
/// manufacturer/model/serial, using the connector if unreadable or
/// duplicated; ambiguous reconnect holds rather than picking a candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputIdentity {
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub connector: Option<String>,
}

impl OutputIdentity {
    /// Fully unknown identity: every field `None`.
    #[must_use]
    pub const fn unknown() -> Self {
        Self {
            manufacturer: None,
            model: None,
            serial: None,
            connector: None,
        }
    }
}

/// Typed narrow-hold diagnostic for one bad identifiable row. The scope
/// names the narrow held scope (never a policy verdict supplied by the
/// adapter); `row` names the affected lane; `id` names the identifiable
/// row (rows without identity refuse the envelope instead of holding);
/// `kind` is the closed diagnostic vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowDiagnosticKind {
    Unreadable,
    InvalidFact,
    ConflictingFact,
}

impl RowDiagnosticKind {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unreadable => "unreadable",
            Self::InvalidFact => "invalid-fact",
            Self::ConflictingFact => "conflicting-fact",
        }
    }
}

/// Affected report lane for a [`RowDiagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowDiagnosticLane {
    Screen,
    Window,
    Native,
    Attempt,
    Presentation,
}

impl RowDiagnosticLane {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Screen => "screen",
            Self::Window => "window",
            Self::Native => "native",
            Self::Attempt => "attempt",
            Self::Presentation => "presentation",
        }
    }
}

/// One narrow-hold diagnostic: the held scope plus the affected lane, the
/// identifiable row id, and the closed diagnostic kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowDiagnostic {
    pub scope: AuthorityScope,
    pub row: RowDiagnosticLane,
    pub id: Option<String>,
    pub kind: RowDiagnosticKind,
}

/// One identifiable screen row that failed v4 shape checks, held narrowly
/// instead of refusing the whole report. `output` is the valid live output
/// handle; `ordinal` is the row's original index in the carried `screens`
/// array so a future exact request encoder can reconstruct the original
/// order (valid rows keep relative order in `screens`); `diagnostic` is the
/// emitted typed diagnostic for the held scope. Any raw carried fields for
/// lossless wire round-tripping and exact replay reside in protocol-owned
/// residual evidence (`WorldReportResidual`).
#[derive(Debug, Clone, PartialEq)]
pub struct HeldScreenRow {
    pub output: OutputId,
    pub ordinal: usize,
    pub diagnostic: RowDiagnostic,
}

/// One identifiable window row that failed v4 shape checks, held narrowly
/// instead of refusing the whole report. `window` is the valid lifetime
/// handle; `ordinal` is the row's original index in the carried `windows`
/// array so a future exact request encoder can reconstruct the original
/// order (valid rows keep relative order in `windows`); `output` is the
/// row's actual reported output (`None` when the row carried `out: null`:
/// the authority source, never a guessed screen); `diagnostic` is `Some`
/// typed diagnostic for the row's actual reported output, and `None` when
/// the row carried no output: such a row has no output authority (engine
/// staging may resolve a real scope from the retained home, but never a
/// fabricated one); `kind` is the mandatory narrow-hold reason
/// (`InvalidFact` or `ConflictingFact`), independent of the scoped
/// `diagnostic`: scope resolution must not lose the invalid-vs-conflicting
/// distinction, including when `diagnostic` is `None`. Any raw carried
/// fields for lossless wire round-tripping and exact replay reside in
/// protocol-owned residual evidence (`WorldReportResidual`).
#[derive(Debug, Clone, PartialEq)]
pub struct HeldWindowRow {
    pub window: WindowId,
    pub ordinal: usize,
    pub output: Option<OutputId>,
    pub has_native_workspace: bool,
    pub diagnostic: Option<RowDiagnostic>,
    pub kind: RowDiagnosticKind,
}

/// One identifiable native row that failed v4 shape checks, held narrowly
/// instead of refusing the whole report. `output` is the valid live output
/// handle; `ordinal` is the row's original index in the carried `native`
/// array so a future exact request encoder can reconstruct the original
/// order (valid rows keep relative order in `native`); `order_len` is the
/// carried `order` array length for native capacity accounting; `diagnostic`
/// is the emitted typed diagnostic for the held scope. Any raw carried fields
/// for lossless wire round-tripping and exact replay reside in protocol-owned
/// residual evidence (`WorldReportResidual`).
#[derive(Debug, Clone, PartialEq)]
pub struct HeldNativeRow {
    pub output: OutputId,
    pub ordinal: usize,
    pub order_len: usize,
    pub diagnostic: RowDiagnostic,
}

/// Staged v4 attempt lane for one narrowly held attempt row: which
/// carried attempt array the row came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AttemptLaneV4 {
    Frame,
    Member,
    View,
    State,
    Visibility,
    Creation,
}

impl AttemptLaneV4 {
    /// Wire token for this lane, matching the carried report key stem.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Frame => "frame",
            Self::Member => "member",
            Self::View => "view",
            Self::State => "state",
            Self::Visibility => "visibility",
            Self::Creation => "creation",
        }
    }
}

/// One identifiable attempt row that failed v4 shape checks, held narrowly
/// instead of refusing the whole report. `lane` names the carried attempt
/// array; `ordinal` is the row's original index in that array so a future
/// exact request encoder can reconstruct the original order (valid rows
/// keep relative order); `identity` carries the row's carried `win`/`op`
/// strings when present (empty when the row carried neither);
/// `has_native_ref` records whether a held member row carried a native
/// workspace reference; `diagnostic` is `Some` typed diagnostic for the
/// row's actual reported target output, and `None` when the row carried no
/// output (frame attempts name no output: such a row has no output
/// authority); `kind` is the mandatory narrow-hold reason, independent of
/// the scoped `diagnostic`. Any raw carried fields for lossless wire
/// round-tripping and exact replay reside in protocol-owned residual
/// evidence (`WorldReportResidual`).
#[derive(Debug, Clone, PartialEq)]
pub struct HeldAttemptRow {
    pub lane: AttemptLaneV4,
    pub ordinal: usize,
    pub identity: Vec<String>,
    pub has_native_ref: bool,
    pub diagnostic: Option<RowDiagnostic>,
    pub kind: RowDiagnosticKind,
}

/// One v4 presentation ingress that failed shape checks, held narrowly
/// instead of refusing the whole report. The presentation ingress is a
/// singleton object (no array ordinal, no lifetime identity): `kind` is the
/// mandatory narrow-hold reason (`InvalidFact`); `diagnostic` is `Some`
/// typed diagnostic only when the carried `foregroundOut` names a truthful
/// output scope, and `None` otherwise (no scope is ever fabricated).
/// Any raw carried fields for lossless wire round-tripping and exact replay
/// reside in protocol-owned residual evidence (`WorldReportResidual`).
#[derive(Debug, Clone, PartialEq)]
pub struct HeldPresentationRow {
    pub kind: RowDiagnosticKind,
    pub diagnostic: Option<RowDiagnostic>,
}

/// Staged v4 presentation outcome: either the usable ingress or the
/// singleton ingress held narrowly with its carried fields retained.
/// Never a default ingress: a held presentation keeps the exact carried
/// row, never fabricated foreground facts.
#[derive(Debug, Clone, PartialEq)]
pub enum PresentationRowV4 {
    Valid(PresentationIngressV4),
    Held(HeldPresentationRow),
}

/// Staged v4 world report: the v4 contract shape (`rendererInput` carried,
/// `views` removed, presentation held narrowly instead of defaulted).
/// Standalone staging record only: the current engine uses
/// [`WorldReportV4`](crate::world_report::WorldReportV4). No existing field, generic parameter, or validation
/// behavior changes meaning.
#[derive(Debug, Clone, PartialEq)]
pub struct WorldReportV4 {
    pub contract_version: u32,
    pub adapter_incarnation: String,
    pub core_generation: String,
    /// Adapter-advanced on any invalidating native input, INCLUDING during
    /// an outstanding request.
    pub observation_seq: u64,
    /// Monotonic per (incarnation, generation) request counter.
    pub request_seq: u64,
    pub request_id: String,
    pub command_seq: Option<u64>,
    pub command: Option<WorldCommand>,
    /// Screen observations: FULL rectangles plus work areas, per-output
    /// scale, and neutral reconnect identity.
    pub screens: Vec<ScreenReport>,
    /// Identifiable screen rows that failed v4 shape checks, held narrowly
    /// with typed scope and diagnostic (see [`HeldScreenRow`]).
    pub held_screens: Vec<HeldScreenRow>,
    /// Truthful window facts: observed screen affinity, frames, flags, and
    /// minimized state.
    pub windows: Vec<WindowFact>,
    /// Identifiable window rows that failed v4 shape checks, held narrowly
    /// with their raw fields retained (see [`HeldWindowRow`]).
    pub held_windows: Vec<HeldWindowRow>,
    /// Explicit closes. Always honored, even when the surrounding
    /// inventory is incomplete.
    pub closed: Vec<WindowId>,
    /// Host-owned native domain observations.
    pub native: Vec<NativeObservation>,
    /// Identifiable native rows that failed v4 shape checks, held narrowly
    /// with their raw fields retained (see [`HeldNativeRow`]).
    pub held_native: Vec<HeldNativeRow>,
    /// Normalized cursor position in adapter units, `None` when unreadable.
    pub cursor: Option<(i32, i32)>,
    /// Cumulative hardware-origin pointer-activity generation, `None` when
    /// the host cannot witness raw pointer input (unknown). The generation
    /// increases for genuine user motion only; an adapter's own warp must
    /// never advance it.
    pub pointer_activity: Option<u64>,
    /// Exact retained warp id the adapter spent (accepted or no-call),
    /// `None` when no warp was consumed on this report. Core retires only
    /// the matching pending request.
    pub warp_spent: Option<String>,
    /// Normalized cursor-hit managed lifetime, `None` when unreadable.
    pub cursor_hit: Option<WindowId>,
    /// Global active window id ("" when none).
    pub focused_global: String,
    /// Provenance of the `focused_global` read: `true` plus nonempty names
    /// proven bound foreground; `true` plus empty is positively known
    /// no-client; `false` requires empty and means unknown (unreadable,
    /// unbound, foreign). Only a fresh native read proves either known
    /// state; retained focus absence never proves no-client.
    pub foreground_known: bool,
    /// `None` is snapshot-only; a present interval can assert coverage or a gap.
    pub focus_changes: Option<FocusChanges>,
    /// Neutral migration/control action foreground (`None` unknown).
    pub action_foreground: Option<OutputId>,
    /// Neutral migration/control action cache (`None` empty/unmapped).
    pub action_cached: Option<OutputId>,
    /// Neutral ordered known-output registry for the action context.
    pub action_outputs: Vec<OutputId>,
    /// Host-designated primary output (`None` unknown/absent).
    pub primary_output: Option<OutputId>,
    pub inventory_complete: bool,
    pub gesture_barrier: bool,
    /// Normalized gesture lifecycle ingress (`None` on observation-only
    /// reports).
    pub gesture: Option<GestureIngress>,
    /// Neutral adapter monotonic clock in milliseconds (`0` unreported).
    pub monotonic_ms: u64,
    /// Mechanical frame attempts (at most one latest-wins entry per
    /// window).
    pub frames: Vec<FrameAttempt>,
    /// Mechanical membership attempts (at most one latest-wins entry per
    /// operation window).
    pub member_attempts: Vec<MemberAttempt>,
    /// Mechanical view attempts (at most one latest-wins entry per owning
    /// view phase).
    pub view_attempts: Vec<ViewAttempt>,
    /// Mechanical native creation attempts (at most one latest-wins entry
    /// per outstanding creation operation).
    pub creation_attempts: Vec<NativeCreationAttempt>,
    /// Identifiable attempt rows that failed v4 shape checks, held narrowly
    /// with their raw fields retained (see [`HeldAttemptRow`]).
    pub held_attempts: Vec<HeldAttemptRow>,
    /// Mechanical native-state attempts (at most one latest-wins entry per
    /// window property).
    pub state_attempts: Vec<StateAttempt>,
    /// Mechanical visibility attempts (at most one latest-wins entry per
    /// window).
    pub visibility_attempts: Vec<VisibilityAttempt>,
    /// Correlated one-shot native focus evidence.
    pub focus_feedback: Vec<FocusFeedback>,
    /// Normalized presentation ingress: the valid ingress or the held
    /// singleton row, never a default.
    pub presentation: PresentationRowV4,
    /// Opaque host storage return rows.
    pub intent_records: Vec<IntentRecord>,
    /// Staged v4 renderer input: the actually drawn revision plus its exact
    /// target. `Some` requires a carried command (renderer present implies
    /// command present); `None` means no renderer input (observation-only
    /// reports and commands without a renderer both carry `None`).
    pub renderer_input: Option<RendererInput>,
}

/// Staged v4 reply section caps: worst-case row bounds for the whole-reply
/// decoder, mirroring the report-side analogues. Outputs mirror screens;
/// window-keyed lanes mirror facts; retained-operation lanes mirror the
/// attempt caps; native creations mirror creation attempts; intent writes
/// reuse [`MAX_INTENT_DESIRED`](crate::world_report::MAX_INTENT_DESIRED).
/// Over-cap sections refuse the whole message;
/// replies carry no held-row concept.
pub const MAX_REPLY_SCOPES: usize = 1024;
pub const MAX_REPLY_WORKSPACES: usize = 1024;
pub const MAX_REPLY_OUTPUTS: usize = 16;
pub const MAX_REPLY_WINDOWS: usize = 10_000;
pub const MAX_REPLY_TRANSFERS: usize = 1024;
pub const MAX_REPLY_OPERATIONS: usize = 1024;
pub const MAX_REPLY_NATIVE_CREATIONS: usize = 256;
pub const MAX_REPLY_SWITCH_EVENTS: usize = 1024;
pub const MAX_REPLY_DIAGNOSTICS: usize = 10_000;
/// Bound on native-state targets per window row: one per
/// [`StateProperty`](crate::world_report::StateProperty).
pub const MAX_STATE_TARGETS_PER_WINDOW: usize = 4;

/// Staged v4 retained transfer/view target: the legacy
/// [`TransferTarget`](crate::world_report::TransferTarget)
/// shape plus the retained originating command correlation (`None` on
/// commandless work, never a parsed id) and explicit nullable `parent`
/// operation link (`Some` only on a paired migration source-refill view,
/// `None` everywhere else). Both `op` and `parent` are opaque bounded IDs
/// with no spelling guarantee; `cmdSeq` spells the wire `cmdSeq` quoted
/// decimal or null.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferTargetV4 {
    pub operation_id: String,
    pub kind: TransferKind,
    pub target_output: OutputId,
    pub target_workspace: String,
    pub follow: bool,
    pub held: bool,
    pub command_seq: Option<u64>,
    pub parent: Option<String>,
    /// Frozen detached destination of a standalone explicit selection grant;
    /// `None` on every other retained transfer.
    pub detached_destination: Option<DetachedDestination>,
}

/// Staged v4 reply presentation: the tick-time foreground token, the issuing
/// revision label, the anchored [`BorderPresentationV4`] row, and the reused
/// [`crate::world_presentation::PresentationUnderlay`]/pager publication.
/// The v4-only shape with no separate legacy path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldPresentationV4 {
    pub foreground: String,
    pub rev: u64,
    pub suspended_output: Option<OutputId>,
    pub border: BorderPresentationV4,
    pub underlay: crate::world_presentation::PresentationUnderlay,
    pub pager: Vec<crate::world_presentation::PagerScreen>,
}

/// Retained active drag-preview overlay state on [`WorldReplyV4`].
/// `id` is the bound gesture's `retained.id`, preventing a stale preview
/// from repainting a replacement gesture; `domain` is the resolution
/// (pointer) domain, `source` the capture domain the mover leaves, and
/// `target` is the insertion-neighbor window the overlay orders above.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DragPreviewV4 {
    pub id: u64,
    pub rect: Rect,
    pub hover: Option<DragHoverPrior>,
    pub domain: DomainKey,
    pub source: DomainKey,
    pub target: WindowId,
    pub revision: u64,
}

/// Staged v4 world reply: single globally ordered full desired snapshot at
/// contract version 4. Reuses the shared row types plus
/// [`TransferTargetV4`] (retained command correlation) and
/// [`WorldPresentationV4`] (anchored border). Carries only what the wire
/// carries: no defaults, no witnesses, no forced-hidden borders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldReplyV4 {
    pub contract_version: u32,
    pub adapter_incarnation: String,
    pub core_generation: String,
    pub request_id: String,
    pub based_on_observation_seq: u64,
    pub state_revision: u64,
    pub ready: bool,
    pub command_consumed: bool,
    pub scopes: Vec<ScopeStatus>,
    pub workspaces: Vec<WorkspaceDesire>,
    pub outputs: Vec<OutputDesire>,
    pub windows: Vec<WindowDesire>,
    pub transfers: Vec<TransferTargetV4>,
    /// Retained focus request, always present on the wire (`null`
    /// carries no request). Zero or one row, never a chain.
    pub focus_request: Option<FocusRequest>,
    pub drag_preview: Option<DragPreviewV4>,
    pub gesture_settled: Option<GestureSettled>,
    pub operation_settled: Vec<OperationEvent>,
    pub native_creations: Vec<NativeCreationDesire>,
    /// One retained cursor-warp request (`null` carries none). Retention
    /// is independent of `focus_request`: a satisfied focus may clear the
    /// focus row while the warp still awaits adapter spend or the final
    /// retry.
    pub warp_request: Option<WarpRequest>,
    pub presentation: WorldPresentationV4,
    pub intent_desired: Vec<IntentDesire>,
    pub switch_settled: Vec<SwitchEvent>,
    pub diagnostics: Vec<RowDiagnostic>,
}
