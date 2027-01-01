//! Shared portable settings catalog: static dependency-free descriptors.
//!
//! Portable field/page/section/type/default/bounds/token/label/help/timing
//! metadata plus explicit validity outcomes. No toolkit types, no serialized
//! JSON, no storage I/O, no native operations here. Platform adapters own
//! exposure, map these stable field IDs to their own storage keys, and own
//! all widgets, persistence, and operations. A future exporter outside this
//! crate may read these tables to emit checked-in native descriptors; nothing
//! here generates or requires generated code.

use crate::born_maximized::BornMaximized;
use crate::cursor_targeting::{FreshPlacement, SwitchTarget};
use crate::directional::SameAxisMove;
use crate::output_selection::MigrationSourceRefill;
use crate::size_hints::FixedSizePredicate;
use crate::workspace_scope;

// ---------------------------------------------------------------------------
// Pages (exactly six canonical pages)
// ---------------------------------------------------------------------------

/// Canonical settings page. Adapters group these pages into their own
/// native presentation (for example legacy tab strips) in adapter-owned
/// code; no legacy page grouping lives here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsPageId {
    Tiling,
    Workspaces,
    Appearance,
    Keybindings,
    AppsAndGaming,
    System,
}

impl SettingsPageId {
    /// All six canonical pages in stable order.
    pub const ALL: [Self; 6] = [
        Self::Tiling,
        Self::Workspaces,
        Self::Appearance,
        Self::Keybindings,
        Self::AppsAndGaming,
        Self::System,
    ];

    /// Stable page ID.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Tiling => "tiling",
            Self::Workspaces => "workspaces",
            Self::Appearance => "appearance",
            Self::Keybindings => "keybindings",
            Self::AppsAndGaming => "apps-and-gaming",
            Self::System => "system",
        }
    }

    /// Sidebar label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tiling => "Tiling",
            Self::Workspaces => "Workspaces & Displays",
            Self::Appearance => "Appearance",
            Self::Keybindings => "Keybindings",
            Self::AppsAndGaming => "Apps & Gaming",
            Self::System => "System",
        }
    }

    /// Page for one stable ID, if known.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|page| page.id() == id)
    }
}

// ---------------------------------------------------------------------------
// Sections
// ---------------------------------------------------------------------------

/// Gaps section.
pub const SECTION_GAPS: &str = "tiling.gaps";
/// Workspaces section (default tiling seed plus scope mode).
pub const SECTION_WORKSPACES: &str = "tiling.workspaces";
/// Same-axis move section.
pub const SECTION_MOVE: &str = "tiling.move";
/// Admission section (born-maximized plus fixed-size).
pub const SECTION_ADMISSION: &str = "tiling.admission";
/// Migration refill section.
pub const SECTION_MIGRATION_REFILL: &str = "tiling.migration-refill";
/// Output-targeting section (workspace-switch target, fresh placement,
/// focus-follows-cursor, cursor-warp).
pub const SECTION_OUTPUT_TARGETING: &str = "tiling.output-targeting";
/// Border section.
pub const SECTION_BORDER: &str = "appearance.border";
/// Underlay section.
pub const SECTION_UNDERLAY: &str = "appearance.underlay";
/// Drag-preview section.
pub const SECTION_DRAG_PREVIEW: &str = "appearance.drag-preview";
/// Pager-highlight section.
pub const SECTION_PAGER_HIGHLIGHT: &str = "appearance.pager-highlight";
/// Per-app rules section (composite `appRules` leaf; see [`APP_RULES_HELP`]).
pub const SECTION_APP_RULES: &str = "apps.rules";

/// One section inside a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SectionDef {
    pub id: &'static str,
    pub page: SettingsPageId,
    pub label: &'static str,
}

/// All portable sections in stable order.
pub const ALL_SECTIONS: &[SectionDef] = &[
    SectionDef {
        id: SECTION_GAPS,
        page: SettingsPageId::Tiling,
        label: "Gaps",
    },
    SectionDef {
        id: SECTION_WORKSPACES,
        page: SettingsPageId::Workspaces,
        label: "Workspaces",
    },
    SectionDef {
        id: SECTION_MOVE,
        page: SettingsPageId::Tiling,
        label: "Same-axis move",
    },
    SectionDef {
        id: SECTION_ADMISSION,
        page: SettingsPageId::Tiling,
        label: "Admission",
    },
    SectionDef {
        id: SECTION_MIGRATION_REFILL,
        page: SettingsPageId::Workspaces,
        label: "Migration refill",
    },
    SectionDef {
        id: SECTION_OUTPUT_TARGETING,
        page: SettingsPageId::Workspaces,
        label: "Output targeting",
    },
    SectionDef {
        id: SECTION_BORDER,
        page: SettingsPageId::Appearance,
        label: "Active border",
    },
    SectionDef {
        id: SECTION_UNDERLAY,
        page: SettingsPageId::Appearance,
        label: "Group underlay",
    },
    SectionDef {
        id: SECTION_DRAG_PREVIEW,
        page: SettingsPageId::Appearance,
        label: "Drag preview",
    },
    SectionDef {
        id: SECTION_PAGER_HIGHLIGHT,
        page: SettingsPageId::Appearance,
        label: "Pager highlight",
    },
    SectionDef {
        id: SECTION_APP_RULES,
        page: SettingsPageId::AppsAndGaming,
        label: "App rules",
    },
];

// ---------------------------------------------------------------------------
// Generic descriptor/slot types (adapters reuse these, no platform policy)
// ---------------------------------------------------------------------------

/// Field value type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    Bool,
    Int,
    Float,
    ColorRgb,
    ColorArgb,
    Enum,
}

/// When a saved value takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timing {
    /// Takes effect without restart (next layout or pump).
    Live,
    /// Saved now, applies to subsequently admitted/moved/migrated items or
    /// subsequently created workspaces. See `timing_help` for the exact
    /// honest scope; never claims runtime adoption of existing state.
    NextAdmission,
    /// Saved now, the running owner keeps its startup value until restart.
    Restart,
}

impl Timing {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::NextAdmission => "next-admission",
            Self::Restart => "restart",
        }
    }
}

/// Typed field value (also used for defaults). Text carries enum tokens
/// and color strings; no JSON travels through this type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettingValue {
    Bool(bool),
    Int(i32),
    Float(f64),
    Text(&'static str),
}

/// One enum option: exact wire token, functional label, tooltip-only
/// reference note (never a setting id).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnumOption {
    pub token: &'static str,
    pub label: &'static str,
    pub tip: &'static str,
}

/// One portable field descriptor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FieldDef {
    pub id: &'static str,
    pub section: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub field_type: FieldType,
    pub default: SettingValue,
    pub min_int: Option<i32>,
    pub max_int: Option<i32>,
    pub min_float: Option<f64>,
    pub max_float: Option<f64>,
    pub options: &'static [EnumOption],
    pub timing: Timing,
    pub timing_help: &'static str,
    /// Why the bound exists. Required at every bounded definition.
    pub bounds_reason: &'static str,
}

/// Generic native panel slot. Adapters declare their own explicit native
/// panels with these; no generic setter may execute them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelSlot {
    pub id: &'static str,
    pub page: SettingsPageId,
    pub section: &'static str,
    pub label: &'static str,
}

/// Explicit validity outcome for one typed value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Validity {
    Valid,
    Invalid(&'static str),
}

// ---------------------------------------------------------------------------
// Stable portable field IDs
// ---------------------------------------------------------------------------

pub const FIELD_INNER_GAP: &str = "gaps.inner";
pub const FIELD_OUTER_GAP: &str = "gaps.outer";
pub const FIELD_SAME_AXIS_MOVE: &str = "move.same-axis";
pub const FIELD_BORN_MAXIMIZED: &str = "admission.born-maximized";
pub const FIELD_FIXED_SIZE: &str = "admission.fixed-size";
pub const FIELD_MIGRATION_REFILL: &str = "migration.refill";
pub const FIELD_BORDER_ENABLED: &str = "border.enabled";
pub const FIELD_BORDER_WIDTH: &str = "border.width";
pub const FIELD_BORDER_GAP: &str = "border.gap";
pub const FIELD_BORDER_RADIUS: &str = "border.radius";
pub const FIELD_BORDER_COLOR: &str = "border.color";
pub const FIELD_BORDER_USE_THEME: &str = "border.use-theme";
pub const FIELD_UNDERLAY_ENABLED: &str = "underlay.enabled";
pub const FIELD_UNDERLAY_COLOR: &str = "underlay.color";
pub const FIELD_UNDERLAY_EXTENSION: &str = "underlay.extension";
pub const FIELD_DRAG_PREVIEW_ENABLED: &str = "drag-preview.enabled";
pub const FIELD_DRAG_PREVIEW_COLOR: &str = "drag-preview.color";
pub const FIELD_PAGER_HIGHLIGHT_COLOR: &str = "pager.highlight.color";
pub const FIELD_PAGER_HIGHLIGHT_USE_THEME: &str = "pager.highlight.use-theme";
pub const FIELD_WORKSPACE_DEFAULT_TILED: &str = "workspace.default-tiled";
pub const FIELD_WORKSPACE_MODE: &str = "workspace.mode";
pub const FIELD_SWITCH_TARGET: &str = "output.switch-target";
pub const FIELD_FRESH_PLACEMENT: &str = "output.fresh-placement";
pub const FIELD_FOCUS_FOLLOWS_CURSOR: &str = "output.focus-follows-cursor";
pub const FIELD_CURSOR_WARP: &str = "output.cursor-warp";

/// Help for the composite per-app rules leaf (`Settings.values.appRules`):
/// an ordered list of typed exact-match rules. The leaf deliberately has no
/// scalar [`ALL_FIELDS`] entry — that table drives JSON v2 persistence and
/// scalar exporters, while app-rule persistence and UI are deferred — so
/// its stable catalog metadata is [`SECTION_APP_RULES`] plus this help.
pub const APP_RULES_HELP: &str = "Exclude matching windows from tiling, or float them instead, by application ID, window class, or executable name. Exclude affects tiling membership only; it doesn't hide the active border.";

// ---------------------------------------------------------------------------
// Portable defaults and bounds (single source owned here)
// ---------------------------------------------------------------------------

/// Default gap 8: retains the existing accepted gap default.
pub const DEFAULT_GAP: i32 = 8;
/// Gap floor 0: negative gaps are meaningless; retains the existing
/// accepted settings range floor.
pub const MIN_CATALOG_GAP: i32 = 0;
/// Gap bound 0..=64: aliases the core carried-geometry gate; retains the
/// existing accepted settings range and bounds carried work-area geometry.
pub const MAX_CATALOG_GAP: i32 = crate::bounds::MAX_GAP;
/// Default border width 3.0: retains the existing accepted default.
pub const DEFAULT_CATALOG_BORDER_WIDTH: f64 = 3.0;
/// Border width floor 0.0: negative widths are meaningless; retains the
/// existing accepted settings range floor.
pub const MIN_CATALOG_BORDER_WIDTH: f64 = 0.0;
/// Border width bound 0..=32: retains the existing accepted settings range
/// and bounds overlay geometry.
pub const MAX_CATALOG_BORDER_WIDTH: f64 = 32.0;
/// Default border gap 0.0: retains the existing accepted default.
pub const DEFAULT_CATALOG_BORDER_GAP: f64 = 0.0;
/// Border gap floor 0.0: negative offsets are meaningless; retains the
/// existing accepted settings range floor.
pub const MIN_CATALOG_BORDER_GAP: f64 = 0.0;
/// Border gap bound 0..=64: retains the existing accepted settings range
/// and bounds overlay geometry.
pub const MAX_CATALOG_BORDER_GAP: f64 = 64.0;
/// Default border radius 6.0: retains the existing accepted default,
/// matching `kwin/native-effect/activeborderconfig.kcfg`.
pub const DEFAULT_CATALOG_BORDER_RADIUS: f64 = 6.0;
/// Border radius floor 0.0: negative radii are meaningless; retains the
/// existing accepted settings range floor.
pub const MIN_CATALOG_BORDER_RADIUS: f64 = 0.0;
/// Border radius bound 0..=64: retains the existing accepted settings range
/// and bounds overlay geometry.
pub const MAX_CATALOG_BORDER_RADIUS: f64 = 64.0;
/// Default border color: retains the existing accepted default.
pub const DEFAULT_CATALOG_BORDER_COLOR: &str = "#2a82da";
/// Default theme flag: retains the existing accepted default.
pub const DEFAULT_CATALOG_BORDER_USE_THEME: bool = true;
/// Default underlay color: retains the existing accepted default.
pub const DEFAULT_CATALOG_UNDERLAY_COLOR: &str = "#662a82da";
/// Default underlay extension -1.0: retains the existing accepted default;
/// -1 is the follow-border sentinel.
pub const DEFAULT_CATALOG_UNDERLAY_EXTENSION: f64 = -1.0;
/// Underlay extension floor -1.0: values below the follow-border sentinel
/// are meaningless; retains the existing accepted settings range floor.
pub const MIN_CATALOG_UNDERLAY_EXTENSION: f64 = -1.0;
/// Underlay extension bound -1..=32: retains the existing accepted settings
/// range (-1 is the follow-border sentinel) and bounds overlay geometry.
pub const MAX_CATALOG_UNDERLAY_EXTENSION: f64 = 32.0;
/// Default drag-preview flag: retains the existing accepted default.
pub const DEFAULT_CATALOG_DRAG_PREVIEW_ENABLED: bool = true;
/// Default drag-preview fill: retains the existing accepted `#aarrggbb`
/// default (alpha `0x40` over the accent blue).
pub const DEFAULT_CATALOG_DRAG_PREVIEW_COLOR: &str = "#402a82da";
/// Default pager highlight color: retains the existing accepted default.
pub const DEFAULT_CATALOG_PAGER_HIGHLIGHT_COLOR: &str = "#2a82da";
/// Default pager theme flag: retains the existing accepted default.
pub const DEFAULT_CATALOG_PAGER_HIGHLIGHT_USE_THEME: bool = true;
/// Decoded default drag-preview fill in `(alpha, red, green, blue)` order,
/// derived from [`DEFAULT_CATALOG_DRAG_PREVIEW_COLOR`] at compile time.
pub const DEFAULT_CATALOG_DRAG_PREVIEW_COLOR_ARGB: (u8, u8, u8, u8) =
    decode_channels(DEFAULT_CATALOG_DRAG_PREVIEW_COLOR);
/// Decoded default pager highlight color in `(red, green, blue)` order,
/// derived from [`DEFAULT_CATALOG_PAGER_HIGHLIGHT_COLOR`] at compile time.
pub const DEFAULT_CATALOG_PAGER_HIGHLIGHT_COLOR_RGB: (u8, u8, u8) = {
    let (_, red, green, blue) = decode_channels(DEFAULT_CATALOG_PAGER_HIGHLIGHT_COLOR);
    (red, green, blue)
};

/// Compile-time channel split for the shared catalog defaults. `#aarrggbb`
/// yields all four channels; `#rrggbb` yields opaque alpha plus RGB.
const fn decode_channels(hex: &str) -> (u8, u8, u8, u8) {
    let bytes = hex.as_bytes();
    match bytes.len() {
        7 => {
            assert!(bytes[0] == b'#', "catalog color must be #rrggbb");
            (
                0xff,
                hex_pair(bytes, 1),
                hex_pair(bytes, 3),
                hex_pair(bytes, 5),
            )
        }
        9 => {
            assert!(bytes[0] == b'#', "catalog color must be #aarrggbb");
            (
                hex_pair(bytes, 1),
                hex_pair(bytes, 3),
                hex_pair(bytes, 5),
                hex_pair(bytes, 7),
            )
        }
        _ => panic!("catalog color must be #rrggbb or #aarrggbb"),
    }
}

const fn hex_pair(bytes: &[u8], index: usize) -> u8 {
    (hex_nibble(bytes[index]) << 4) | hex_nibble(bytes[index + 1])
}

const fn hex_nibble(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => panic!("catalog color must be hex"),
    }
}

// ---------------------------------------------------------------------------
// Enum option tables (exact tokens; functional labels; tooltip-only refs)
// ---------------------------------------------------------------------------

pub const SAME_AXIS_MOVE_OPTIONS: [EnumOption; 2] = [
    EnumOption {
        token: SameAxisMove::GroupWithNeighbor.as_wire_str(),
        label: "Group with neighbor",
        tip: "COSMIC",
    },
    EnumOption {
        token: SameAxisMove::SwapWithNeighbor.as_wire_str(),
        label: "Swap with neighbor",
        tip: "i3, sway",
    },
];

pub const BORN_MAXIMIZED_OPTIONS: [EnumOption; 2] = [
    EnumOption {
        token: BornMaximized::TileOnLaunch.as_wire_str(),
        label: "Tile on launch",
        tip: "bspwm, i3, xmonad, sway, qtile",
    },
    EnumOption {
        token: BornMaximized::KeepMaximizedOverlay.as_wire_str(),
        label: "Keep maximized overlay",
        tip: "COSMIC, Hyprland",
    },
];

pub const FIXED_SIZE_OPTIONS: [EnumOption; 2] = [
    EnumOption {
        token: FixedSizePredicate::BothAxes.as_wire_str(),
        label: "Width and height both fixed",
        tip: "COSMIC",
    },
    EnumOption {
        token: FixedSizePredicate::EitherAxis.as_wire_str(),
        label: "Width or height fixed",
        tip: "Hyprland (Wayland), sway",
    },
];

pub const MIGRATION_REFILL_OPTIONS: [EnumOption; 2] = [
    EnumOption {
        token: MigrationSourceRefill::LastRemaining.as_wire_str(),
        label: "Last remaining workspace",
        tip: "COSMIC",
    },
    EnumOption {
        token: MigrationSourceRefill::MostRecentlyUsed.as_wire_str(),
        label: "Most recently used workspace",
        tip: "bspwm, i3, awesome",
    },
];

pub const SWITCH_TARGET_OPTIONS: [EnumOption; 2] = [
    EnumOption {
        token: SwitchTarget::Active.as_wire_str(),
        label: "Active display",
        tip: "COSMIC",
    },
    EnumOption {
        token: SwitchTarget::Focused.as_wire_str(),
        label: "Focused window's display",
        tip: "i3, sway",
    },
];

pub const FRESH_PLACEMENT_OPTIONS: [EnumOption; 3] = [
    EnumOption {
        token: FreshPlacement::ActiveOutputMru.as_wire_str(),
        label: "Active display, last-focused window",
        tip: "COSMIC",
    },
    EnumOption {
        token: FreshPlacement::ActiveOutputCursorClosest.as_wire_str(),
        label: "Active display, window closest to cursor",
        tip: "Hyprland",
    },
    EnumOption {
        token: FreshPlacement::FocusedOutputMru.as_wire_str(),
        label: "Focused window's display, last-focused window",
        tip: "i3, sway",
    },
];

pub const WORKSPACE_MODE_OPTIONS: [EnumOption; 3] = [
    EnumOption {
        token: workspace_scope::WORKSPACE_MODE_TOKENS[0],
        label: "Per-output local",
        tip: "Each output keeps its own set",
    },
    EnumOption {
        token: workspace_scope::WORKSPACE_MODE_TOKENS[1],
        label: "Global unique",
        tip: "Distinct sets with cross-output swap",
    },
    EnumOption {
        token: workspace_scope::WORKSPACE_MODE_TOKENS[2],
        label: "Workspaces span displays",
        tip: "All displays show and switch the same workspace together",
    },
];

// ---------------------------------------------------------------------------
// Portable field table (25 fields)
// ---------------------------------------------------------------------------

/// All portable fields in stable order.
pub const ALL_FIELDS: &[FieldDef] = &[
    FieldDef {
        id: FIELD_INNER_GAP,
        section: SECTION_GAPS,
        label: "Inner gap",
        help: "Gap between tiled windows in logical pixels.",
        field_type: FieldType::Int,
        default: SettingValue::Int(DEFAULT_GAP),
        min_int: Some(MIN_CATALOG_GAP),
        max_int: Some(MAX_CATALOG_GAP),
        min_float: None,
        max_float: None,
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies to subsequent layouts without restart.",
        bounds_reason: "Carried work-area geometry bound (0..64); retains the existing accepted settings range.",
    },
    FieldDef {
        id: FIELD_OUTER_GAP,
        section: SECTION_GAPS,
        label: "Outer gap",
        help: "Gap between tiled windows and the work-area edge in logical pixels.",
        field_type: FieldType::Int,
        default: SettingValue::Int(DEFAULT_GAP),
        min_int: Some(MIN_CATALOG_GAP),
        max_int: Some(MAX_CATALOG_GAP),
        min_float: None,
        max_float: None,
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies to subsequent layouts without restart.",
        bounds_reason: "Carried work-area geometry bound (0..64); retains the existing accepted settings range.",
    },
    FieldDef {
        id: FIELD_WORKSPACE_DEFAULT_TILED,
        section: SECTION_WORKSPACES,
        label: "New workspaces start tiled",
        help: "Seeds every newly created workspace; per-workspace session overrides never persist.",
        field_type: FieldType::Bool,
        default: SettingValue::Bool(true),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &[],
        timing: Timing::NextAdmission,
        timing_help: "Applies to workspaces created after Apply; existing workspaces keep their session tiling.",
        bounds_reason: "Boolean field; no numeric bound.",
    },
    FieldDef {
        id: FIELD_WORKSPACE_MODE,
        section: SECTION_WORKSPACES,
        label: "Workspace scope mode",
        help: "Displays have separate workspaces (per-output local or global unique), or workspaces span displays and switch together.",
        field_type: FieldType::Enum,
        default: SettingValue::Text(workspace_scope::WORKSPACE_MODE_TOKENS[0]),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &WORKSPACE_MODE_OPTIONS,
        timing: Timing::Restart,
        timing_help: "Saved immediately; the running owner keeps its startup scope until restart.",
        bounds_reason: "Closed token set; unknown tokens refuse instead of migrating.",
    },
    FieldDef {
        id: FIELD_SAME_AXIS_MOVE,
        section: SECTION_MOVE,
        label: "Same-axis move",
        help: "Group with the neighbor or swap with the neighbor when moving along its own axis.",
        field_type: FieldType::Enum,
        default: SettingValue::Text(SameAxisMove::GroupWithNeighbor.as_wire_str()),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &SAME_AXIS_MOVE_OPTIONS,
        timing: Timing::NextAdmission,
        timing_help: "Applies to subsequent moves only; existing trees keep their layout until the next move.",
        bounds_reason: "Closed token set; unknown tokens refuse instead of migrating.",
    },
    FieldDef {
        id: FIELD_BORN_MAXIMIZED,
        section: SECTION_ADMISSION,
        label: "Born-maximized admission",
        help: "Tile a born-maximized window on launch or keep its maximized overlay.",
        field_type: FieldType::Enum,
        default: SettingValue::Text(BornMaximized::TileOnLaunch.as_wire_str()),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &BORN_MAXIMIZED_OPTIONS,
        timing: Timing::NextAdmission,
        timing_help: "Applies to subsequent admissions only; admitted windows keep their state.",
        bounds_reason: "Closed token set; unknown tokens refuse instead of migrating.",
    },
    FieldDef {
        id: FIELD_FIXED_SIZE,
        section: SECTION_ADMISSION,
        label: "Fixed-size admission",
        help: "Float windows whose width and height are both fixed, or where either axis is fixed.",
        field_type: FieldType::Enum,
        default: SettingValue::Text(FixedSizePredicate::BothAxes.as_wire_str()),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &FIXED_SIZE_OPTIONS,
        timing: Timing::NextAdmission,
        timing_help: "Applies to subsequent admissions only; retained classifications never change.",
        bounds_reason: "Closed token set; unknown tokens refuse instead of migrating.",
    },
    FieldDef {
        id: FIELD_MIGRATION_REFILL,
        section: SECTION_MIGRATION_REFILL,
        label: "Migration source refill",
        help: "Which remaining workspace refills a source scope emptied by whole-workspace migration.",
        field_type: FieldType::Enum,
        default: SettingValue::Text(MigrationSourceRefill::LastRemaining.as_wire_str()),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &MIGRATION_REFILL_OPTIONS,
        timing: Timing::NextAdmission,
        timing_help: "Applies to subsequent migrations only; already-migrated workspaces keep their state.",
        bounds_reason: "Closed token set; unknown tokens refuse instead of migrating.",
    },
    FieldDef {
        id: FIELD_SWITCH_TARGET,
        section: SECTION_OUTPUT_TARGETING,
        label: "Workspace-switch target",
        help: "Which output numbered, relative, previous and trailing selections act on: the active display or the focused window's display. The active display is the one the pointer last moved onto, or the one you last moved to with a keyboard shortcut, whichever is more recent.",
        field_type: FieldType::Enum,
        default: SettingValue::Text(SwitchTarget::Active.as_wire_str()),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &SWITCH_TARGET_OPTIONS,
        timing: Timing::NextAdmission,
        timing_help: "Applies to subsequent selections only; retained views keep their state.",
        bounds_reason: "Closed token set; unknown tokens refuse instead of migrating.",
    },
    FieldDef {
        id: FIELD_FRESH_PLACEMENT,
        section: SECTION_OUTPUT_TARGETING,
        label: "New-window placement",
        help: "Which output a newly opened window admits into and which anchor it splits: active display with its last-focused window, active display with the window closest to the cursor, or focused window's display with its last-focused window. The active display is the one the pointer last moved onto, or the one you last moved to with a keyboard shortcut, whichever is more recent.",
        field_type: FieldType::Enum,
        default: SettingValue::Text(FreshPlacement::ActiveOutputMru.as_wire_str()),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &FRESH_PLACEMENT_OPTIONS,
        timing: Timing::NextAdmission,
        timing_help: "Applies to subsequent admissions only; admitted windows keep their state.",
        bounds_reason: "Closed token set; unknown tokens refuse instead of migrating.",
    },
    FieldDef {
        id: FIELD_FOCUS_FOLLOWS_CURSOR,
        section: SECTION_OUTPUT_TARGETING,
        label: "Focus follows cursor",
        help: "Move keyboard focus when the cursor crosses into another managed window on a readable unheld output. Pauses under a focused fullscreen game, while a drag/resize gesture runs, and across incomplete inventory.",
        field_type: FieldType::Bool,
        default: SettingValue::Bool(false),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart; hover focus mints on the next sampled report.",
        bounds_reason: "Boolean field; no numeric bound.",
    },
    FieldDef {
        id: FIELD_CURSOR_WARP,
        section: SECTION_OUTPUT_TARGETING,
        label: "Cursor warp",
        help: "Move the cursor to the focused window when keyboard focus crosses to another output. Same-output focus never warps. Pauses under a focused fullscreen game, while a drag/resize gesture runs, and across incomplete inventory.",
        field_type: FieldType::Bool,
        default: SettingValue::Bool(false),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart; the next cross-output focus publishes the warp point.",
        bounds_reason: "Boolean field; no numeric bound.",
    },
    FieldDef {
        id: FIELD_BORDER_ENABLED,
        section: SECTION_BORDER,
        label: "Active border enabled",
        help: "Draw the active-window border.",
        field_type: FieldType::Bool,
        default: SettingValue::Bool(true),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart.",
        bounds_reason: "Boolean field; no numeric bound.",
    },
    FieldDef {
        id: FIELD_BORDER_WIDTH,
        section: SECTION_BORDER,
        label: "Border width",
        help: "Active border width in logical points.",
        field_type: FieldType::Float,
        default: SettingValue::Float(DEFAULT_CATALOG_BORDER_WIDTH),
        min_int: None,
        max_int: None,
        min_float: Some(MIN_CATALOG_BORDER_WIDTH),
        max_float: Some(MAX_CATALOG_BORDER_WIDTH),
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart.",
        bounds_reason: "Retains the existing accepted settings range (0..32); bounds overlay geometry.",
    },
    FieldDef {
        id: FIELD_BORDER_GAP,
        section: SECTION_BORDER,
        label: "Border gap",
        help: "Gap between the window frame and the active border in logical points.",
        field_type: FieldType::Float,
        default: SettingValue::Float(DEFAULT_CATALOG_BORDER_GAP),
        min_int: None,
        max_int: None,
        min_float: Some(MIN_CATALOG_BORDER_GAP),
        max_float: Some(MAX_CATALOG_BORDER_GAP),
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart.",
        bounds_reason: "Retains the existing accepted settings range (0..64); bounds overlay geometry.",
    },
    FieldDef {
        id: FIELD_BORDER_RADIUS,
        section: SECTION_BORDER,
        label: "Border radius",
        help: "Active border corner radius in logical points.",
        field_type: FieldType::Float,
        default: SettingValue::Float(DEFAULT_CATALOG_BORDER_RADIUS),
        min_int: None,
        max_int: None,
        min_float: Some(MIN_CATALOG_BORDER_RADIUS),
        max_float: Some(MAX_CATALOG_BORDER_RADIUS),
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart.",
        bounds_reason: "Retains the existing accepted settings range (0..64); bounds overlay geometry.",
    },
    FieldDef {
        id: FIELD_BORDER_COLOR,
        section: SECTION_BORDER,
        label: "Border color",
        help: "Configured color as #rrggbb; wins when theming is off or the system accent is unavailable.",
        field_type: FieldType::ColorRgb,
        default: SettingValue::Text(DEFAULT_CATALOG_BORDER_COLOR),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart.",
        bounds_reason: "Fixed #rrggbb grammar; malformed colors refuse instead of guessing.",
    },
    FieldDef {
        id: FIELD_BORDER_USE_THEME,
        section: SECTION_BORDER,
        label: "Use system theme accent",
        help: "Follow the live system accent with the configured color as fallback.",
        field_type: FieldType::Bool,
        default: SettingValue::Bool(DEFAULT_CATALOG_BORDER_USE_THEME),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart.",
        bounds_reason: "Boolean field; no numeric bound.",
    },
    FieldDef {
        id: FIELD_UNDERLAY_ENABLED,
        section: SECTION_UNDERLAY,
        label: "Group underlay enabled",
        help: "Draw the group underlay behind tiled groups.",
        field_type: FieldType::Bool,
        default: SettingValue::Bool(true),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart.",
        bounds_reason: "Boolean field; no numeric bound.",
    },
    FieldDef {
        id: FIELD_UNDERLAY_COLOR,
        section: SECTION_UNDERLAY,
        label: "Underlay color",
        help: "Underlay color as #aarrggbb including alpha.",
        field_type: FieldType::ColorArgb,
        default: SettingValue::Text(DEFAULT_CATALOG_UNDERLAY_COLOR),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart.",
        bounds_reason: "Fixed #aarrggbb grammar; malformed colors refuse instead of guessing.",
    },
    FieldDef {
        id: FIELD_UNDERLAY_EXTENSION,
        section: SECTION_UNDERLAY,
        label: "Underlay extension",
        help: "Logical outset beyond gap plus border width; -1 follows the border width.",
        field_type: FieldType::Float,
        default: SettingValue::Float(DEFAULT_CATALOG_UNDERLAY_EXTENSION),
        min_int: None,
        max_int: None,
        min_float: Some(MIN_CATALOG_UNDERLAY_EXTENSION),
        max_float: Some(MAX_CATALOG_UNDERLAY_EXTENSION),
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart.",
        bounds_reason: "Retains the existing accepted settings range (-1..32); -1 is the follow-border sentinel and values bound overlay geometry.",
    },
    FieldDef {
        id: FIELD_DRAG_PREVIEW_ENABLED,
        section: SECTION_DRAG_PREVIEW,
        label: "Drag preview enabled",
        help: "Fill the dragged window's target slot while a tile drag is in progress.",
        field_type: FieldType::Bool,
        default: SettingValue::Bool(DEFAULT_CATALOG_DRAG_PREVIEW_ENABLED),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart.",
        bounds_reason: "Boolean field; no numeric bound.",
    },
    FieldDef {
        id: FIELD_DRAG_PREVIEW_COLOR,
        section: SECTION_DRAG_PREVIEW,
        label: "Drag preview color",
        help: "Filled insertion-slot color as #aarrggbb including alpha.",
        field_type: FieldType::ColorArgb,
        default: SettingValue::Text(DEFAULT_CATALOG_DRAG_PREVIEW_COLOR),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart.",
        bounds_reason: "Fixed #aarrggbb grammar; malformed colors refuse instead of guessing.",
    },
    FieldDef {
        id: FIELD_PAGER_HIGHLIGHT_COLOR,
        section: SECTION_PAGER_HIGHLIGHT,
        label: "Pager active window highlight color",
        help: "Configured color as #rrggbb; wins when theming is off or the system accent is unavailable.",
        field_type: FieldType::ColorRgb,
        default: SettingValue::Text(DEFAULT_CATALOG_PAGER_HIGHLIGHT_COLOR),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart.",
        bounds_reason: "Fixed #rrggbb grammar; malformed colors refuse instead of guessing.",
    },
    FieldDef {
        id: FIELD_PAGER_HIGHLIGHT_USE_THEME,
        section: SECTION_PAGER_HIGHLIGHT,
        label: "Use system accent for pager highlight",
        help: "Follow the live system accent with the configured color as fallback.",
        field_type: FieldType::Bool,
        default: SettingValue::Bool(DEFAULT_CATALOG_PAGER_HIGHLIGHT_USE_THEME),
        min_int: None,
        max_int: None,
        min_float: None,
        max_float: None,
        options: &[],
        timing: Timing::Live,
        timing_help: "Applies live without restart.",
        bounds_reason: "Boolean field; no numeric bound.",
    },
];

// ---------------------------------------------------------------------------
// Lookup and validation
// ---------------------------------------------------------------------------

/// Find one portable field by stable ID.
#[must_use]
pub fn find_field(id: &str) -> Option<&'static FieldDef> {
    ALL_FIELDS.iter().find(|field| field.id == id)
}

/// Find one section by stable ID.
#[must_use]
pub fn find_section(id: &str) -> Option<&'static SectionDef> {
    ALL_SECTIONS.iter().find(|section| section.id == id)
}

fn is_hex_byte(value: u8) -> bool {
    value.is_ascii_hexdigit()
}

fn valid_rgb(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' {
        return false;
    }
    bytes[1..].iter().all(|byte| is_hex_byte(*byte))
}

fn valid_argb(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 9 || bytes[0] != b'#' {
        return false;
    }
    bytes[1..].iter().all(|byte| is_hex_byte(*byte))
}

/// Validate one typed value against its field descriptor. Wrong-type
/// values, out-of-range numbers, malformed colors, and unknown enum
/// tokens all return [`Validity::Invalid`]; never clamps or migrates.
#[must_use]
pub fn validate_field_value(field: &FieldDef, value: &SettingValue) -> Validity {
    match (field.field_type, value) {
        (FieldType::Bool, SettingValue::Bool(_)) => Validity::Valid,
        (FieldType::Bool, _) => Validity::Invalid("needs a boolean"),
        (FieldType::Int, SettingValue::Int(got)) => {
            if let Some(min) = field.min_int
                && *got < min
            {
                return Validity::Invalid("below minimum");
            }
            if let Some(max) = field.max_int
                && *got > max
            {
                return Validity::Invalid("above maximum");
            }
            Validity::Valid
        }
        (FieldType::Int, _) => Validity::Invalid("needs an integer"),
        (FieldType::Float, SettingValue::Float(got)) => {
            if !got.is_finite() {
                return Validity::Invalid("needs a finite number");
            }
            if let Some(min) = field.min_float
                && *got < min
            {
                return Validity::Invalid("below minimum");
            }
            if let Some(max) = field.max_float
                && *got > max
            {
                return Validity::Invalid("above maximum");
            }
            Validity::Valid
        }
        (FieldType::Float, _) => Validity::Invalid("needs a number"),
        (FieldType::ColorRgb, SettingValue::Text(text)) => {
            if valid_rgb(text) {
                Validity::Valid
            } else {
                Validity::Invalid("needs #rrggbb")
            }
        }
        (FieldType::ColorRgb, _) => Validity::Invalid("needs #rrggbb"),
        (FieldType::ColorArgb, SettingValue::Text(text)) => {
            if valid_argb(text) {
                Validity::Valid
            } else {
                Validity::Invalid("needs #aarrggbb")
            }
        }
        (FieldType::ColorArgb, _) => Validity::Invalid("needs #aarrggbb"),
        (FieldType::Enum, SettingValue::Text(text)) => {
            if field.options.iter().any(|option| option.token == *text) {
                Validity::Valid
            } else {
                Validity::Invalid("unknown token")
            }
        }
        (FieldType::Enum, _) => Validity::Invalid("unknown token"),
    }
}

/// Validate one text value (enum token or color string) against its
/// field descriptor. Lets adapters stage owned runtime strings without
/// inventing static lifetimes; same refusal rules as
/// [`validate_field_value`].
#[must_use]
pub fn validate_text(field: &FieldDef, text: &str) -> Validity {
    match field.field_type {
        FieldType::ColorRgb => {
            if valid_rgb(text) {
                Validity::Valid
            } else {
                Validity::Invalid("needs #rrggbb")
            }
        }
        FieldType::ColorArgb => {
            if valid_argb(text) {
                Validity::Valid
            } else {
                Validity::Invalid("needs #aarrggbb")
            }
        }
        FieldType::Enum => {
            if field.options.iter().any(|option| option.token == text) {
                Validity::Valid
            } else {
                Validity::Invalid("unknown token")
            }
        }
        _ => Validity::Invalid("needs a non-text value"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn six_pages_with_stable_ids() {
        let ids: Vec<&str> = SettingsPageId::ALL.iter().map(|page| page.id()).collect();
        assert_eq!(
            ids,
            vec![
                "tiling",
                "workspaces",
                "appearance",
                "keybindings",
                "apps-and-gaming",
                "system"
            ]
        );
        let mut seen = BTreeSet::new();
        for page in SettingsPageId::ALL {
            assert!(seen.insert(page.id()), "duplicate {}", page.id());
            assert!(!page.label().is_empty(), "{}", page.id());
            assert_eq!(SettingsPageId::from_id(page.id()), Some(page));
        }
        assert_eq!(SettingsPageId::from_id("tiling-workspaces"), None);
        let labels: Vec<&str> = SettingsPageId::ALL
            .iter()
            .map(|page| page.label())
            .collect();
        assert_eq!(
            labels,
            vec![
                "Tiling",
                "Workspaces & Displays",
                "Appearance",
                "Keybindings",
                "Apps & Gaming",
                "System"
            ]
        );
    }

    #[test]
    fn sections_point_at_known_pages() {
        let mut seen = BTreeSet::new();
        for section in ALL_SECTIONS {
            assert!(seen.insert(section.id), "duplicate {}", section.id);
            assert!(
                SettingsPageId::ALL.contains(&section.page),
                "{}",
                section.id
            );
            assert!(!section.label.is_empty(), "{}", section.id);
        }
    }

    #[test]
    fn field_ids_unique_and_placed() {
        let mut seen = BTreeSet::new();
        for field in ALL_FIELDS {
            assert!(seen.insert(field.id), "duplicate {}", field.id);
            assert!(find_section(field.section).is_some(), "{}", field.id);
            assert!(!field.label.is_empty(), "{}", field.id);
            assert!(!field.help.is_empty(), "{}", field.id);
            assert!(!field.timing_help.is_empty(), "{}", field.id);
            assert!(!field.bounds_reason.is_empty(), "{}", field.id);
        }
        assert_eq!(ALL_FIELDS.len(), 25);
    }

    #[test]
    fn defaults_are_valid() {
        for field in ALL_FIELDS {
            assert_eq!(
                validate_field_value(field, &field.default),
                Validity::Valid,
                "{}",
                field.id
            );
        }
    }

    #[test]
    fn boundaries_refuse_outside() {
        let gaps = find_field(FIELD_INNER_GAP).expect("inner gap");
        assert_eq!(
            validate_field_value(gaps, &SettingValue::Int(-1)),
            Validity::Invalid("below minimum")
        );
        assert_eq!(
            validate_field_value(gaps, &SettingValue::Int(65)),
            Validity::Invalid("above maximum")
        );
        let width = find_field(FIELD_BORDER_WIDTH).expect("width");
        assert_eq!(
            validate_field_value(width, &SettingValue::Float(f64::NAN)),
            Validity::Invalid("needs a finite number")
        );
        assert_eq!(
            validate_field_value(width, &SettingValue::Float(33.0)),
            Validity::Invalid("above maximum")
        );
        let ext = find_field(FIELD_UNDERLAY_EXTENSION).expect("extension");
        assert_eq!(
            validate_field_value(ext, &SettingValue::Float(-2.0)),
            Validity::Invalid("below minimum")
        );
        assert_eq!(
            validate_field_value(ext, &SettingValue::Float(-1.0)),
            Validity::Valid
        );
        let color = find_field(FIELD_BORDER_COLOR).expect("color");
        assert_eq!(
            validate_field_value(color, &SettingValue::Text("#ffff")),
            Validity::Invalid("needs #rrggbb")
        );
        let argb = find_field(FIELD_UNDERLAY_COLOR).expect("argb");
        assert_eq!(
            validate_field_value(argb, &SettingValue::Text("#808080")),
            Validity::Invalid("needs #aarrggbb")
        );
    }

    #[test]
    fn shared_appearance_preferences_use_live_timing() {
        for id in [
            FIELD_DRAG_PREVIEW_ENABLED,
            FIELD_DRAG_PREVIEW_COLOR,
            FIELD_PAGER_HIGHLIGHT_COLOR,
            FIELD_PAGER_HIGHLIGHT_USE_THEME,
        ] {
            let field = find_field(id).expect("appearance field");
            assert_eq!(field.timing, Timing::Live, "{id}");
            assert_eq!(field.timing_help, "Applies live without restart.", "{id}");
        }
    }

    #[test]
    fn decoded_appearance_defaults_match_catalog_channels() {
        assert_eq!(
            DEFAULT_CATALOG_DRAG_PREVIEW_COLOR_ARGB,
            (0x40, 0x2a, 0x82, 0xda)
        );
        assert_eq!(
            DEFAULT_CATALOG_PAGER_HIGHLIGHT_COLOR_RGB,
            (0x2a, 0x82, 0xda)
        );
    }

    #[test]
    fn appearance_color_grammars_refuse_the_other_alpha_form() {
        let drag = find_field(FIELD_DRAG_PREVIEW_COLOR).expect("drag color");
        assert_eq!(
            validate_text(drag, DEFAULT_CATALOG_DRAG_PREVIEW_COLOR),
            Validity::Valid
        );
        assert_eq!(
            validate_text(drag, "#2a82da"),
            Validity::Invalid("needs #aarrggbb")
        );
        let pager = find_field(FIELD_PAGER_HIGHLIGHT_COLOR).expect("pager color");
        assert_eq!(
            validate_text(pager, DEFAULT_CATALOG_PAGER_HIGHLIGHT_COLOR),
            Validity::Valid
        );
        assert_eq!(
            validate_text(pager, "#402a82da"),
            Validity::Invalid("needs #rrggbb")
        );
    }

    #[test]
    fn numeric_defaults_sit_inside_bounds_and_edges_refuse() {
        for field in ALL_FIELDS {
            match field.field_type {
                FieldType::Int => {
                    let (min, max) = (
                        field.min_int.expect("int floor"),
                        field.max_int.expect("int ceiling"),
                    );
                    assert!(min <= max, "{}", field.id);
                    let SettingValue::Int(default) = field.default else {
                        panic!("int default {}", field.id);
                    };
                    assert!((min..=max).contains(&default), "{}", field.id);
                    assert_eq!(
                        validate_field_value(field, &SettingValue::Int(min - 1)),
                        Validity::Invalid("below minimum"),
                        "{}",
                        field.id
                    );
                    assert_eq!(
                        validate_field_value(field, &SettingValue::Int(max + 1)),
                        Validity::Invalid("above maximum"),
                        "{}",
                        field.id
                    );
                }
                FieldType::Float => {
                    let (min, max) = (
                        field.min_float.expect("float floor"),
                        field.max_float.expect("float ceiling"),
                    );
                    assert!(min <= max, "{}", field.id);
                    let SettingValue::Float(default) = field.default else {
                        panic!("float default {}", field.id);
                    };
                    assert!((min..=max).contains(&default), "{}", field.id);
                    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                        assert_eq!(
                            validate_field_value(field, &SettingValue::Float(bad)),
                            Validity::Invalid("needs a finite number"),
                            "{}",
                            field.id
                        );
                    }
                }
                _ => {}
            }
        }
    }

    #[test]
    fn timing_and_page_placement_are_explicit() {
        for field in ALL_FIELDS {
            let section = find_section(field.section).expect("section");
            assert!(
                section.page == SettingsPageId::Tiling
                    || section.page == SettingsPageId::Workspaces
                    || section.page == SettingsPageId::Appearance,
                "portable {} on native page {}",
                field.id,
                section.page.id()
            );
        }
    }

    #[test]
    fn enum_options_match_core_parsers() {
        // Every table token parses through its shared core parser, options
        // are unique with functional labels, and the field default is the
        // first (default) token.
        type WireCheck = fn(&str) -> bool;
        let tables: &[(&str, WireCheck)] = &[
            (FIELD_SAME_AXIS_MOVE, |token| {
                SameAxisMove::parse_wire(token).is_some()
            }),
            (FIELD_BORN_MAXIMIZED, |token| {
                BornMaximized::parse_wire(token).is_some()
            }),
            (FIELD_FIXED_SIZE, |token| {
                FixedSizePredicate::parse_wire(token).is_some()
            }),
            (FIELD_MIGRATION_REFILL, |token| {
                MigrationSourceRefill::parse_wire(token).is_some()
            }),
            (FIELD_WORKSPACE_MODE, |token| {
                workspace_scope::WORKSPACE_MODE_TOKENS.contains(&token)
            }),
            (FIELD_SWITCH_TARGET, |token| {
                SwitchTarget::parse_wire(token).is_some()
            }),
            (FIELD_FRESH_PLACEMENT, |token| {
                FreshPlacement::parse_wire(token).is_some()
            }),
        ];
        assert_eq!(tables.len(), 7);
        for (field_id, parses) in tables {
            let field = find_field(field_id).expect("enum field");
            assert!(!field.options.is_empty(), "{field_id}");
            let mut seen = BTreeSet::new();
            for option in field.options {
                assert!(seen.insert(option.token), "duplicate {}", option.token);
                assert!(!option.label.is_empty(), "{}", option.token);
                assert!(!option.tip.is_empty(), "{}", option.token);
                assert!(parses(option.token), "{}", option.token);
            }
            let SettingValue::Text(default) = field.default else {
                panic!("enum default {field_id}");
            };
            assert_eq!(default, field.options[0].token, "{field_id}");
            assert_eq!(
                validate_field_value(field, &SettingValue::Text("bogus")),
                Validity::Invalid("unknown token")
            );
        }
        let mode = find_field(FIELD_WORKSPACE_MODE).expect("mode");
        assert_eq!(mode.options.len(), 3);
    }
}
