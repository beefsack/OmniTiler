use crate::directional::{OutputId, WindowId};
use crate::geometry::Rect;

use super::{DetachedRef, FrameSetter, OutputIdentity, ViewRef};

/// Maximum number of ordered focus changes carried in one report.
pub const MAX_FOCUS_CHANGES: usize = 64;

/// Changes not positively attributed to applying core decisions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusChanges {
    /// Previous fully incorporated reply revision in this generation.
    pub after: Option<u64>,
    /// Ordered evidence; `None` means a coverage gap.
    pub events: Option<Vec<FocusChange>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusChange {
    /// `None` is an unreadable or unbound activation; an empty ID is known no-client.
    Foreground { win: Option<WindowId> },
    /// A native selector changed on this output: the typed physical
    /// reference whose `output()` equals `out`.
    View { out: OutputId, native: ViewRef },
}

/// One screen observation: the stable output id, the FULL native output
/// rectangle in one coherent adapter coordinate space, the distinct work
/// area the core tiles into, the target output scale (adapter units per
/// logical pixel, finite positive), and the neutral native reconnect
/// identity metadata. `gap`/`outer_gap`/`primary` are not screen keys:
/// the core derives per-output physical gaps from the logical settings
/// times this scale, and the report carries at most one host-designated
/// primary. `None` rectangles stay representable for explicitly
/// unreadable/partial observations; a report claiming complete topology
/// carries valid FULL and work-area rectangles for every screen, and
/// anything else narrowly fences topology-dependent crossing, migration,
/// and remap (never an inferred work area, never a window frame proxy).
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenReport {
    pub output: OutputId,
    pub full_rect: Option<Rect>,
    pub work_area: Option<Rect>,
    pub complete: bool,
    pub scale: f64,
    pub identity: OutputIdentity,
}

/// Neutral native window kind, mechanically normalized by the adapter, never
/// an admission or eligibility verdict. Closed vocabulary: `normal`, `dialog`,
/// `sheet`, `utility`, `desktop`, `dock`, `menu`, `tooltip`, `notification`,
/// `splash`, `other`. Unreadable kind is null, never `other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowType {
    Normal,
    Dialog,
    Sheet,
    Utility,
    Desktop,
    Dock,
    Menu,
    Tooltip,
    Notification,
    Splash,
    Other,
}

impl WindowType {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Dialog => "dialog",
            Self::Sheet => "sheet",
            Self::Utility => "utility",
            Self::Desktop => "desktop",
            Self::Dock => "dock",
            Self::Menu => "menu",
            Self::Tooltip => "tooltip",
            Self::Notification => "notification",
            Self::Splash => "splash",
            Self::Other => "other",
        }
    }

    /// Parse a wire token; `None` for unknown tokens (the codec refuses).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "normal" => Self::Normal,
            "dialog" => Self::Dialog,
            "sheet" => Self::Sheet,
            "utility" => Self::Utility,
            "desktop" => Self::Desktop,
            "dock" => Self::Dock,
            "menu" => Self::Menu,
            "tooltip" => Self::Tooltip,
            "notification" => Self::Notification,
            "splash" => Self::Splash,
            "other" => Self::Other,
            _ => return None,
        })
    }
}

/// Neutral native application activation policy, never inferred from
/// `acceptsInput`. Closed vocabulary: `regular`, `accessory`, `prohibited`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActivationPolicy {
    Regular,
    Accessory,
    Prohibited,
}

impl ActivationPolicy {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::Accessory => "accessory",
            Self::Prohibited => "prohibited",
        }
    }

    /// Parse a wire token; `None` for unknown tokens (the codec refuses).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "regular" => Self::Regular,
            "accessory" => Self::Accessory,
            "prohibited" => Self::Prohibited,
            _ => return None,
        })
    }
}

/// Neutral native fullscreen owner: whether the tiler or the app owns the
/// current fullscreen state. Unknown does not mean app-owned or exitable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FullscreenOwner {
    Tiler,
    App,
}

impl FullscreenOwner {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tiler => "tiler",
            Self::App => "app",
        }
    }

    /// Parse a wire token; `None` for unknown tokens (the codec refuses).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "tiler" => Self::Tiler,
            "app" => Self::App,
            _ => return None,
        })
    }
}

/// Current native visibility and recovery ownership: the native shown state
/// plus whether the project owns a suppression of this window. Both nullable:
/// unknown never proves readiness and never substitutes for suppression
/// support. Minimal consumption only; the full visibility/focus lane is a
/// separate migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisibilityFact {
    pub visible: Option<bool>,
    pub suppression_owned: Option<bool>,
}

/// One identity-bound visibility read around a visibility write or no-call:
/// the invalidation watermark at the read, the lifetime/tag match, the
/// native state at the read, and the separate native ineligibility facts.
/// Facts only, never a copied target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisibilitySample {
    pub obs: u64,
    pub lifetime_matched: Option<bool>,
    pub visibility: VisibilityFact,
    pub minimized: Option<bool>,
    pub host_hidden: Option<bool>,
}

/// Latest visibility write evidence: the property tag (reserved for later
/// lane migrations; only `visibility` today), the desired-state target and
/// existing revision (no visibility id), the actual execution route, the
/// setter disposition (`not-called` is not a successful native call), the
/// bounded typed mechanical reason, and the identity-bound reads around
/// the action or no-call. No work id.
/// One normalized raw visibility attempt: latest visibility write or no-call
/// evidence for one window lifetime (`propertyAttempts` kind `"visibility"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibilityAttempt {
    pub window: WindowId,
    pub target: bool,
    pub revision: u64,
    pub path: LastWritePath,
    pub disposition: VisibilityDisposition,
    pub pre: Option<VisibilitySample>,
    pub post: Option<VisibilitySample>,
}

/// Actual execution route for [`LastWrite`]: `staged`, `fallback`, or
/// `independent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LastWritePath {
    Staged,
    Fallback,
    Independent,
}

impl LastWritePath {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Staged => "staged",
            Self::Fallback => "fallback",
            Self::Independent => "independent",
        }
    }

    /// Parse a wire token; `None` for unknown tokens (the codec refuses).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "staged" => Self::Staged,
            "fallback" => Self::Fallback,
            "independent" => Self::Independent,
            _ => return None,
        })
    }
}

/// Mechanical disposition of one visibility attempt: either an actual native
/// setter call with its row-level mechanical reason, or a no-call with its
/// nested mechanical reason. Pure actuator disposition, never a policy
/// conclusion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VisibilityDisposition {
    Called {
        setter: FrameSetter,
        reason: VisibilityReason,
    },
    NotCalled {
        reason: VisibilityReason,
    },
}

impl VisibilityDisposition {
    #[must_use]
    pub const fn reason(self) -> VisibilityReason {
        match self {
            Self::Called { reason, .. } | Self::NotCalled { reason } => reason,
        }
    }
}

/// Bounded typed mechanical reason for a focus no-call (`focusFeedback`
/// `disposition.kind == "not-called"`). Every token is prefixed with `focus-`
/// and disjoint from [`VisibilityReason`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusNoCallReason {
    NoReason,
    IdentityStale,
    ScopeHeld,
    Unreadable,
    Unsupported,
    PreimageUnavailable,
    ForegroundChanged,
    Fullscreen,
    Game,
    ShowBlocked,
    ForegroundUnproven,
    Superseded,
    NativeRefused,
}

impl FocusNoCallReason {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoReason => "focus-no-reason",
            Self::IdentityStale => "focus-identity-stale",
            Self::ScopeHeld => "focus-scope-held",
            Self::Unreadable => "focus-unreadable",
            Self::Unsupported => "focus-unsupported",
            Self::PreimageUnavailable => "focus-preimage-unavailable",
            Self::ForegroundChanged => "focus-foreground-changed",
            Self::Fullscreen => "focus-fullscreen",
            Self::Game => "focus-game",
            Self::ShowBlocked => "focus-show-blocked",
            Self::ForegroundUnproven => "focus-foreground-unproven",
            Self::Superseded => "focus-superseded",
            Self::NativeRefused => "focus-native-refused",
        }
    }

    /// Parse a wire token; `None` for unknown tokens (including old visibility
    /// reason tokens; the codec refuses).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "focus-no-reason" => Self::NoReason,
            "focus-identity-stale" => Self::IdentityStale,
            "focus-scope-held" => Self::ScopeHeld,
            "focus-unreadable" => Self::Unreadable,
            "focus-unsupported" => Self::Unsupported,
            "focus-preimage-unavailable" => Self::PreimageUnavailable,
            "focus-foreground-changed" => Self::ForegroundChanged,
            "focus-fullscreen" => Self::Fullscreen,
            "focus-game" => Self::Game,
            "focus-show-blocked" => Self::ShowBlocked,
            "focus-foreground-unproven" => Self::ForegroundUnproven,
            "focus-superseded" => Self::Superseded,
            "focus-native-refused" => Self::NativeRefused,
            _ => return None,
        })
    }
}

/// Mechanical disposition of one focus feedback row: either an actual native
/// setter call with its row-level mechanical reason, or a no-call with its
/// focus-namespaced nested reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusDisposition {
    Called {
        setter: FrameSetter,
        reason: VisibilityReason,
    },
    NotCalled {
        reason: FocusNoCallReason,
    },
}

/// Bounded typed mechanical reason for [`LastWrite`]: empty on an ordinary
/// call, otherwise one of the closed tokens. Facts only, never a copied
/// target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VisibilityReason {
    Empty,
    IdentityStale,
    ScopeHeld,
    Unreadable,
    Unsupported,
    PreimageUnavailable,
    ForegroundChanged,
    Fullscreen,
    Game,
    ShowBlocked,
    FocusUnproven,
    Superseded,
    NativeRefused,
}

impl VisibilityReason {
    /// Wire token for this value, matching the protocol codec vocabulary.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "",
            Self::IdentityStale => "identity-stale",
            Self::ScopeHeld => "scope-held",
            Self::Unreadable => "unreadable",
            Self::Unsupported => "unsupported",
            Self::PreimageUnavailable => "preimage-unavailable",
            Self::ForegroundChanged => "foreground-changed",
            Self::Fullscreen => "fullscreen",
            Self::Game => "game",
            Self::ShowBlocked => "show-blocked",
            Self::FocusUnproven => "focus-unproven",
            Self::Superseded => "superseded",
            Self::NativeRefused => "native-refused",
        }
    }

    /// Parse a wire token; `None` for unknown tokens (the codec refuses).
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "" => Self::Empty,
            "identity-stale" => Self::IdentityStale,
            "scope-held" => Self::ScopeHeld,
            "unreadable" => Self::Unreadable,
            "unsupported" => Self::Unsupported,
            "preimage-unavailable" => Self::PreimageUnavailable,
            "foreground-changed" => Self::ForegroundChanged,
            "fullscreen" => Self::Fullscreen,
            "game" => Self::Game,
            "show-blocked" => Self::ShowBlocked,
            "focus-unproven" => Self::FocusUnproven,
            "superseded" => Self::Superseded,
            "native-refused" => Self::NativeRefused,
            _ => return None,
        })
    }
}

/// One truthful raw window fact: the stable window lifetime, the observed
/// screen affinity (`None` is unknown, never a current-output guess), the
/// frame, and the raw native facts the core classifies from. `rect=None`
/// is an explicitly unreadable frame: the homed scope holds instead of
/// authorizing geometry, never a silent absence. `minimized=Some(true)` (or
/// `host_hidden=Some(true)`) marks a lifetime the host holds back: the core
/// homes it on its retained logical workspace with no managed geometry
/// (never silent absence, never inferred close). Every nullable input that
/// is `None` is unknown now and holds only the classification or action
/// that needs it, never unrelated windows or properties. Supported-null
/// inputs hold their dependent classification; predicates whose fact is
/// listed unavailable are skipped, never turned into a false default.
/// Core logical workspaces authorize all homing, never native workspace
/// vocabulary.
/// `native_workspace` is the capability-gated host-owned native desktop id
/// for this window (KWin desktop id, macOS Space id, opaque platform
/// vocabulary, separate namespace from logical ids). It is only meaningful
/// when `host_owned_workspace_domains` is set; without the capability any
/// carried value refuses, like `native[]`. The core maps
/// `(output, native_workspace)` to a stable logical id and derives the
/// logical receipt from that mapping; the adapter never mints logical ids
/// from native ids. All three unknown spellings mean unknown, never a proof
/// of absence: with the capability set, unknown native membership holds
/// (never collapses into the current view), except a sticky window with
/// an already retained home (positive all-desktop membership), whose home
/// stays unfenced. The wire spelling is retained
/// (`Omitted` for an absent key, `Null` for explicit `null`,
/// `Value("")` for explicit empty, `Value(id)` for a known id) so a
/// decoded row re-encodes to its exact carried bytes; `as_deref` exposes
/// the semantic view (`Some` only for a known non-empty id).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeWorkspaceFact {
    Omitted,
    Null,
    Value(String),
}

impl NativeWorkspaceFact {
    #[must_use]
    pub fn as_deref(&self) -> Option<&str> {
        match self {
            Self::Omitted | Self::Null => None,
            Self::Value(id) if id.is_empty() => None,
            Self::Value(id) => Some(id.as_str()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowFact {
    pub window: WindowId,
    pub output: Option<OutputId>,
    pub rect: Option<Rect>,
    pub fullscreen: Option<bool>,
    pub maximized: Option<bool>,
    pub sticky: Option<bool>,
    pub minimized: Option<bool>,
    pub hints: Option<crate::size_hints::WindowSizeHints>,
    pub native_workspace: NativeWorkspaceFact,
    pub host_hidden: Option<bool>,
    pub privileged: Option<bool>,
    pub managed: Option<bool>,
    pub accepts_input: Option<bool>,
    pub activation_inhibited: Option<bool>,
    pub tool_window: Option<bool>,
    pub owned: Option<bool>,
    pub transient: Option<bool>,
    pub modal: Option<bool>,
    pub resizable: Option<bool>,
    pub above: Option<bool>,
    pub below: Option<bool>,
    pub owner: Option<WindowId>,
    pub parent: Option<WindowId>,
    pub role: Option<String>,
    pub app_id: Option<String>,
    pub executable: Option<String>,
    pub process_id: Option<String>,
    pub class: Option<String>,
    pub title: Option<String>,
    pub window_type: Option<WindowType>,
    pub activation_policy: Option<ActivationPolicy>,
    pub layer: Option<i32>,
    pub shell_surface: Option<bool>,
    pub fullscreen_owner: Option<FullscreenOwner>,
    pub fullscreen_exitable: Option<bool>,
    pub suppression_available: Option<bool>,
    pub visibility: VisibilityFact,
    /// Physical detached native surface membership, exactly `None` for every
    /// non-detached row (including capability-false hosts).
    pub detached_surface: Option<DetachedRef>,
    /// Native workspace index seeding first-admission homing (only a
    /// tiler-owned host with window suppression supplies it); `None` on
    /// every other host and whenever the native index is unreadable.
    /// Required nullable on the wire; core reads it only as specified
    /// for stored homes' sibling lane.
    pub home_seed: Option<u32>,
}

/// Neutral all-native-window occupancy for one ordered desktop, independent
/// of management. `None` (wire `null`) means unreadable or incomplete, never
/// empty. Exact zero requires a complete readable native window inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeOccupancy {
    pub native: String,
    pub count: Option<u32>,
}

/// Host-owned native domain observation (optional, capability-gated): the
/// adapter-observed native workspace order and current native view for one
/// screen. Pure observation, never mapping authority: core logical
/// workspaces authorize all homing, lifecycle, and commands. Carrying any
/// entry without the `host_owned_workspace_domains` capability refuses.
/// Completeness contract (producer requirement): `native_order` is the
/// complete observed native list for `output` only when that screen's
/// `complete` is true AND the report `inventory_complete` is true.
/// Otherwise the list is partial and must not create mappings: the core
/// holds. An absent `NativeObservation` row for a live output never
/// deletes mappings (no inferred native deletion). Within one output,
/// `native_order` ids must be unique and `current_native` (when present)
/// should name a member of that order; contradictory duplicate rows for the
/// same output refuse. The same native id string may repeat across
/// different outputs (KWin global ids): each `(output, native id)` pair
/// maps independently in separate-view modes; linked views share logical ids
/// while retaining only the native bindings actually observed on each output.
/// `current_native: None` (wire `null`) means the current surface is not an
/// ordered desktop (for example a fullscreen Space is showing): the core
/// retains the logical view while still using the reported order. It is
/// never adopted and never moves the view. In shared (linked-view) mode one native id string
/// observed on several outputs maps to a single unified logical id, but a
/// binding publishes only for outputs that actually observed it. A fresh
/// shared projection whose first-appearance union would reverse some
/// output's reported order is ambiguous: the core adopts nothing for it
/// (no merge policy is selected) and holds the affected rows instead.
///
/// Capability-named note: `None` keeps the retained view; only ordered
/// desktops in `native_order` ever adopt.
/// `occupancy` is keyed coverage: exactly one row per ordered desktop, in
/// any order. Unknown counts cannot prove native retirement eligibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeObservation {
    pub output: OutputId,
    pub native_order: Vec<String>,
    pub current_native: Option<String>,
    pub occupancy: Vec<NativeOccupancy>,
    /// Whether the physical current read is readable: `false` is a read gap,
    /// never a known absence.
    pub current_known: bool,
    /// Detached surface currently showing, if any. Exactly `Some` with
    /// `current_known: true` and no [`Self::current_native`].
    pub detached_current: Option<DetachedRef>,
}

/// Neutral host-owned native creation desire (capability-gated): one
/// core-owned authorization for the adapter to create exactly one native
/// desktop for one logical workspace, executed at most once per
/// `operation_id` (replay idempotent). The core mints the id from its own
/// serial (`op-native-<n>`), never from a command sequence: trailing spare
/// creations are observation-caused and several outputs/workspaces can share
/// one command. An unbound logical row without a desire row authorizes
/// nothing: the adapter never treats it as creation permission.
/// Capability-named note: core binds, adapter executes once per op.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeCreationDesire {
    pub operation_id: String,
    pub logical_workspace: String,
    pub target_output: OutputId,
}

/// One normalized raw native creation attempt: the mechanical facts behind
/// a single native desktop create call for one outstanding creation
/// operation. Follows the existing raw-attempt pattern (setter plus
/// before/after evidence, never a policy conclusion): the adapter writes,
/// re-reads the native order, and reports; the core owns binding and
/// settlement. `order_before` is the live native order immediately before
/// the write; `order_after` is the first successfully observed full order
/// afterwards. If that read is deferred, omit the receipt until readable,
/// keep the original write stamp and leave `created_native` unknown unless
/// independent host evidence proves causality. The report `native[]` row
/// is the fresh readback the core settles against. `created_native` is the neutral
/// optional host-correlated created native id: when the host can prove which
/// fresh desktop its create call produced, it names that id here (`None`
/// when it cannot). A correlated id binds exactly that newly created id
/// causally at most once, even with racing outside additions; invalid,
/// reused, or changed receipts hold conservatively. Exact match on operation
/// id plus logical plus output; `attempt_ms` is the adapter monotonic stamp
/// for idempotent redelivery.
/// Capability-named note: core-owned binding, one authorization per op.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeCreationAttempt {
    pub operation_id: String,
    pub logical_workspace: String,
    pub target_output: OutputId,
    pub setter: FrameSetter,
    pub order_before: Vec<String>,
    pub order_after: Vec<String>,
    /// Host-correlated created native id (`None` when the host cannot prove
    /// which fresh desktop its create call produced).
    pub created_native: Option<String>,
    pub attempt_ms: u64,
}
