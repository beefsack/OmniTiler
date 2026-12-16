#![forbid(unsafe_code)]
use super::*;

use tiler_core::shortcuts::{ActionId, ModifierMask};

/// Snapshot of the product keyboard policy for one owner run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyboardConfig {
    /// Master takeover switch (CLI `--no-keyboard-snap-takeover` clears it).
    /// Default on; when off the hook is never installed.
    pub takeover: bool,
    /// Explicit opt-in for unshifted Win+L (CLI `--allow-win-l`, merged over
    /// the persisted value at owner build time). Default off; Win+Shift+L
    /// is unaffected. The flat bindings always carry the Win+L route; this
    /// runtime flag fences it in the classifier, so a CLI opt-in survives
    /// settings reloads exactly like the persisted one.
    pub allow_win_l: bool,
}

impl KeyboardConfig {
    #[must_use]
    pub const fn disabled() -> Self {
        Self {
            takeover: false,
            allow_win_l: false,
        }
    }
}

pub const VK_G: u32 = 0x47;
pub const VK_B: u32 = 0x42;
pub const VK_T: u32 = 0x54;
pub const VK_H: u32 = 0x48;
pub const VK_J: u32 = 0x4A;
pub const VK_K: u32 = 0x4B;
pub const VK_L: u32 = 0x4C;
pub const VK_LEFT: u32 = 37;
pub const VK_UP: u32 = 38;
pub const VK_RIGHT: u32 = 39;
pub const VK_DOWN: u32 = 40;
pub const VK_LWIN: u32 = 91;
pub const VK_RWIN: u32 = 92;
/// Escape: observed as a pass-through down edge for explicit gesture
/// cancellation only. Never consumed, never classified as a chord.
pub const VK_ESCAPE: u32 = 27;
pub const VK_M: u32 = 0x4D;
pub const VK_F11: u32 = 0x7A;
/// Orientation-toggle chord key (Win+O, KDE Meta+O parity, item 4).
/// `vk_for_key_name` in settings recognizes `O`; the classifier treats it
/// as an orientation arm only unshifted with no Ctrl/Alt (never a
/// directional/digit/history arm).
pub const VK_O: u32 = 0x4F;
/// Workspace-tiling toggle chord key (Win+Y, KDE Meta+Y parity, item 21).
/// `vk_for_key_name` in settings recognizes `Y`; the classifier treats it
/// as a workspace-tiling arm only unshifted with no Ctrl/Alt (never a
/// directional/digit/history arm).
pub const VK_Y: u32 = 0x59;
/// Tab chord key for the previous-view toggle (Win+Ctrl+Tab, item 1).
/// `vk_for_key_name` in settings recognizes `Tab`; the classifier treats it
/// as a history arm only with Ctrl held (never a directional/digit arm).
pub const VK_TAB: u32 = 0x09;
pub const VK_SHIFT: u32 = 16;
pub const VK_CONTROL: u32 = 17;
pub const VK_MENU: u32 = 18;
pub const VK_LSHIFT: u32 = 160;
pub const VK_RSHIFT: u32 = 161;
pub const VK_LCONTROL: u32 = 162;
pub const VK_RCONTROL: u32 = 163;
pub const VK_LMENU: u32 = 164;
pub const VK_RMENU: u32 = 165;
/// Unassigned VK for the Start-menu mask pair, same technique as the spike:
// the OS sees a keystroke while Win is held, so a consumed chord no longer
// looks like a naked Win tap, and no modifier state is perturbed.
pub const VK_MASK: u32 = 0xE8;

/// Bounded callback intent queue. Saturation fails closed (pass-through) with
/// an explicit loss counter, so omissions can never masquerade as suppression.
pub const INTENT_QUEUE_CAP: usize = 512;
/// Maximum intents dispatched per owner iteration; the remainder stays queued
/// for the next iteration so an auto-repeat hold cannot starve the tick.
pub const MAX_DISPATCH_PER_TICK: usize = 8;

/// Which Engine route a chord takes. Core owns the semantics; this is only
/// the focus/move selector (unshifted vs Shift). Resize intents never ride
/// this enum: they carry their own [`ResizeMode`] so a resize can never be
/// mistaken for a move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapOp {
    Focus,
    Move,
}

impl SnapOp {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Focus => "focus",
            Self::Move => "move",
        }
    }
}

/// Keyboard resize mode: `Outwards` grows towards the direction
/// (Win+Alt+key), `Inwards` shrinks from it (Win+Shift+Alt+key). Fixed at
/// down time from the Shift state plus the explicit rebound action; later
/// modifier flips never rewrite it. Never carried as [`SnapOp::Move`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeMode {
    Outwards,
    Inwards,
}

impl ResizeMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Outwards => "outwards",
            Self::Inwards => "inwards",
        }
    }
}

/// Classifier outcome for one keyboard resize event (Win+Alt+key outwards,
/// Win+Shift+Alt+key inwards, over H/J/K/L plus arrow aliases). Only downs
/// and repeats dispatch, ups close the pair. Held repeats stay swallowed
/// unless the live Win+Alt(+Shift) combination still matches the pinned
/// mode; only the down dispatches a fresh hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResizeIntent {
    pub mode: ResizeMode,
    pub direction: Direction,
    pub edge: SnapEdge,
    pub foreground: bool,
    pub consumed: bool,
    pub announce: bool,
}
/// Native virtual key: the low-level hook's key code, as parsed by the
/// settings grammar. Plain `u32` — the classifier already works in native
/// virtual keys end to end.
pub type VirtualKey = u32;

/// Compiled route for one effective physical chord: the canonical core
/// action plus the hold slot the down pins to. The slot preserves the old
/// routing identity exactly: default chords (and keep-equivalent rebinds)
/// pin the physical key, so alias rows (letter plus arrow) keep distinct
/// holds; a true rebind pins its row's canonical slot
/// (`binding_canonical_vk`), sharing it with kept defaults on that key, so
/// concurrent holds collide or dispatch exactly as they did when the
/// classifier derived the arm from live modifiers. That identity cannot be
/// recovered from the action alone — two rows route to one action through
/// two slots — which is why it is compiled into the value at build time
/// instead of derived at callback time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BindingRoute {
    pub action: ActionId,
    pub hold_slot: VirtualKey,
}

/// Flat effective binding map: one compiled route per effective physical
/// chord, keyed by the full logical modifier mask (`Primary` is the
/// mandatory Win) plus the physical virtual key. A miss — no Win held, an
/// unbound chord, a disabled or rebound-away default — passes through
/// untracked. Built once per published settings snapshot; the callback
/// only reads it.
pub type ChordBindings = std::collections::HashMap<(ModifierMask, VirtualKey), BindingRoute>;

/// Down-time physical routing pinned through the matching up: the canonical
/// key plus the explicit action the down routed to. A mid-hold table change
/// can neither orphan the hold nor leak its pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PinnedRoute {
    pub(super) hold_slot: VirtualKey,
    pub(super) action: ActionId,
}

/// Physical routing-table size: every chord virtual key fits in one byte.
pub(super) const PIN_KEYS: usize = 256;

/// Which key edge an approved chord represents. Repeats are held-key
/// auto-repeats; only downs and repeats dispatch, ups just close the pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapEdge {
    Down,
    Up,
    Repeat,
}

impl SnapEdge {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Down => "down",
            Self::Up => "up",
            Self::Repeat => "repeat",
        }
    }
}

/// Wire direction token shared with the Engine parser (`left`/`right`/
/// `up`/`down`). Single source for classifier evidence and dispatch.
#[must_use]
pub const fn direction_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Left => "left",
        Direction::Right => "right",
        Direction::Up => "up",
        Direction::Down => "down",
    }
}

/// Classifier outcome for one approved catalog key event. `None` means the
/// input is unrelated, injected, extra-modified, or Win+L-gated: it passes
/// through untracked and is never logged. `consumed == false` means an
/// approved chord that passes through (takeover or the shortcut gate off)
/// and never dispatches; saturation drops only the queued evidence while
/// still swallowing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapIntent {
    pub op: SnapOp,
    pub direction: Direction,
    pub edge: SnapEdge,
    pub foreground: bool,
    pub consumed: bool,
    pub announce: bool,
}

/// Catalog key index: 0-3 letters H/J/K/L, 4-7 arrows Left/Down/Up/Right.
pub(crate) fn catalog_index(vk: u32) -> Option<usize> {
    match vk {
        VK_H => Some(0),
        VK_J => Some(1),
        VK_K => Some(2),
        VK_L => Some(3),
        VK_LEFT => Some(4),
        VK_DOWN => Some(5),
        VK_UP => Some(6),
        VK_RIGHT => Some(7),
        _ => None,
    }
}

/// Digit virtual keys share the physical key with US shifted symbols:
/// no separate virtual key exists, Shift only flips select into send.
pub const VK_0: u32 = 0x30;
pub const VK_9: u32 = 0x39;

#[must_use]
pub const fn is_digit_vk(vk: u32) -> bool {
    vk >= VK_0 && vk <= VK_9
}

/// True for any chord key the single classifier owns: directional catalog
/// plus workspace digits plus the maximize, fullscreen, float, sticky,
/// orientation, workspace-tiling, and launcher toggles plus the item 1 history keys (Tab/H/J/K/L/arrows with
/// Ctrl). Modifiers, Win keys, and ordinary keys are not chord keys.
#[must_use]
pub fn is_chord_vk(vk: u32) -> bool {
    catalog_index(vk).is_some()
        || is_digit_vk(vk)
        || is_maximize_vk(vk)
        || is_fullscreen_vk(vk)
        || is_float_vk(vk)
        || is_orientation_vk(vk)
        || is_workspace_tiling_vk(vk)
        || is_launch_browser_vk(vk)
        || is_launch_terminal_vk(vk)
        || is_history_vk(vk)
}

/// True for item 1 history chord keys: Tab plus H/J/K/L plus the four arrows.
/// These classify as history only with Ctrl held (no Shift/Alt); without Ctrl
/// the letters/arrows ride their directional arms and Tab passes through.
#[must_use]
pub const fn is_history_vk(vk: u32) -> bool {
    matches!(
        vk,
        VK_TAB | VK_H | VK_J | VK_K | VK_L | VK_LEFT | VK_DOWN | VK_UP | VK_RIGHT
    )
}

/// History slot index for a canonical history key: 0 Tab (Previous), 1 H,
/// 2 K, 3 Left, 4 Up (Prev), 5 J, 6 L, 7 Down, 8 Right (Next).
#[must_use]
pub const fn history_index(vk: u32) -> Option<usize> {
    match vk {
        VK_TAB => Some(0),
        VK_H => Some(1),
        VK_K => Some(2),
        VK_LEFT => Some(3),
        VK_UP => Some(4),
        VK_J => Some(5),
        VK_L => Some(6),
        VK_DOWN => Some(7),
        VK_RIGHT => Some(8),
        _ => None,
    }
}

/// History op for a canonical history key: Tab toggles the previous view,
/// H/K/Left/Up step to the previous ordinal, J/L/Down/Right step next.
#[must_use]
pub const fn history_op_for_vk(vk: u32) -> Option<WorkspaceHistoryOp> {
    match vk {
        VK_TAB => Some(WorkspaceHistoryOp::Previous),
        VK_H | VK_K | VK_LEFT | VK_UP => Some(WorkspaceHistoryOp::Prev),
        VK_J | VK_L | VK_DOWN | VK_RIGHT => Some(WorkspaceHistoryOp::Next),
        _ => None,
    }
}

/// Item 2 relative-send slot index for a canonical key: 0 H, 1 K, 2 Left,
/// 3 Up (previous), 4 J, 5 L, 6 Down, 7 Right (next). Tab never sends.
#[must_use]
pub const fn relative_send_index(vk: u32) -> Option<usize> {
    match vk {
        VK_H => Some(0),
        VK_K => Some(1),
        VK_LEFT => Some(2),
        VK_UP => Some(3),
        VK_J => Some(4),
        VK_L => Some(5),
        VK_DOWN => Some(6),
        VK_RIGHT => Some(7),
        _ => None,
    }
}

/// Item 2 relative-send step for a canonical key: H/K/Left/Up previous (-1),
/// J/L/Down/Right next (+1). Tab and unknown keys refuse.
#[must_use]
pub const fn relative_send_delta(vk: u32) -> Option<i32> {
    match vk {
        VK_H | VK_K | VK_LEFT | VK_UP => Some(-1),
        VK_J | VK_L | VK_DOWN | VK_RIGHT => Some(1),
        _ => None,
    }
}

/// Item 14 migration slot index for a canonical letter key: 0 H (left),
/// 1 L (right), 2 K (up), 3 J (down). Arrow aliases route into their
/// direction's letter slot through the compiled bindings, so they share the
/// letter's hold; a bare arrow canonical never arrives here (direct
/// Win+Ctrl+Alt+Shift chords refuse) and refuses.
#[must_use]
pub const fn migrate_index(vk: u32) -> Option<usize> {
    match vk {
        VK_H => Some(0),
        VK_L => Some(1),
        VK_K => Some(2),
        VK_J => Some(3),
        _ => None,
    }
}

/// Direction for a migration slot index. Letters are the canonical keys, so
/// no arrow aliasing applies here.
pub(super) fn migrate_direction(idx: usize) -> Direction {
    match idx {
        0 => Direction::Left,
        1 => Direction::Right,
        2 => Direction::Up,
        _ => Direction::Down,
    }
}

/// True only for the maximize-toggle chord key (Win+M, KDE Meta+M parity).
/// Shift/Ctrl/Alt select the directional/workspace arms instead: Win+Shift+M
/// and any Ctrl/Alt combination pass through untracked.
#[must_use]
pub const fn is_maximize_vk(vk: u32) -> bool {
    vk == VK_M
}

/// True only for the fullscreen-toggle chord key (Win+F11, KDE Meta+F11
/// parity). Like maximize, any Shift/Ctrl/Alt combination passes through
/// untracked: there is no shifted fullscreen arm.
#[must_use]
pub const fn is_fullscreen_vk(vk: u32) -> bool {
    vk == VK_F11
}

/// True only for the float-toggle chord key (Win+G, KDE Meta+G parity).
/// Unshifted G floats; shifted G is the sticky arm (see [`is_sticky_vk`]).
/// Any Ctrl/Alt combination passes through untracked.
#[must_use]
pub const fn is_float_vk(vk: u32) -> bool {
    vk == VK_G
}

/// True only for the sticky-toggle chord key (Win+Shift+G, KDE Meta+Shift+G
/// parity). Shares the G virtual key with float: Shift selects sticky,
/// unshifted selects float. Any Ctrl/Alt combination passes through
/// untracked.
#[must_use]
pub const fn is_sticky_vk(vk: u32) -> bool {
    vk == VK_G
}

/// True only for the orientation-toggle chord key (Win+O, KDE Meta+O
/// parity, item 4). Like maximize, any Shift/Ctrl/Alt combination passes
/// through untracked: there is no shifted orientation arm.
#[must_use]
pub const fn is_orientation_vk(vk: u32) -> bool {
    vk == VK_O
}

/// True only for the workspace-tiling toggle chord key (Win+Y, KDE Meta+Y
/// parity, item 21). Like orientation, any Shift/Ctrl/Alt combination passes
/// through untracked: there is no shifted workspace-tiling arm.
#[must_use]
pub const fn is_workspace_tiling_vk(vk: u32) -> bool {
    vk == VK_Y
}

/// True only for the default-browser launcher chord key (Win+B). Like
/// maximize, any Shift/Ctrl/Alt combination passes through untracked: there
/// is no shifted launcher arm.
#[must_use]
pub const fn is_launch_browser_vk(vk: u32) -> bool {
    vk == VK_B
}

/// True only for the Windows Terminal launcher chord key (Win+T). Same
/// unshifted-only contract as the browser launcher.
#[must_use]
pub const fn is_launch_terminal_vk(vk: u32) -> bool {
    vk == VK_T
}

/// Direction for a catalog index. Letters and arrows are exact aliases.
pub(super) fn index_direction(idx: usize) -> Direction {
    match idx {
        0 | 4 => Direction::Left,
        1 | 5 => Direction::Down,
        2 | 6 => Direction::Up,
        _ => Direction::Right,
    }
}

/// Collision refusal from the live owner's hold shape: same variant and
/// action identity, refreshed edge/foreground, the collider's own consumed
/// verdict, and never dispatched (`announce` is always false, so the owner
/// drain settles it without acting).
pub(super) fn collide_refusal(
    shape: Classified,
    edge: SnapEdge,
    foreground: bool,
    consumed: bool,
) -> Classified {
    match shape {
        Classified::Snap(intent) => Classified::Snap(SnapIntent {
            op: intent.op,
            direction: intent.direction,
            edge,
            foreground,
            consumed,
            announce: false,
        }),
        Classified::Resize(intent) => Classified::Resize(ResizeIntent {
            mode: intent.mode,
            direction: intent.direction,
            edge,
            foreground,
            consumed,
            announce: false,
        }),
        Classified::Workspace(intent) => Classified::Workspace(WorkspaceIntent {
            op: intent.op,
            index: intent.index,
            follow: intent.follow,
            edge,
            foreground,
            consumed,
            announce: false,
        }),
        Classified::WorkspaceSend(intent) => Classified::WorkspaceSend(WorkspaceSendIntent {
            delta: intent.delta,
            follow: intent.follow,
            edge,
            foreground,
            consumed,
            announce: false,
        }),
        Classified::WorkspaceOutput(intent) => Classified::WorkspaceOutput(WorkspaceOutputIntent {
            direction: intent.direction,
            follow: intent.follow,
            edge,
            foreground,
            consumed,
            announce: false,
        }),
        Classified::WorkspaceMigrate(intent) => {
            Classified::WorkspaceMigrate(WorkspaceMigrateIntent {
                direction: intent.direction,
                edge,
                foreground,
                consumed,
                announce: false,
            })
        }
        Classified::WorkspaceHistory(intent) => {
            Classified::WorkspaceHistory(WorkspaceHistoryIntent {
                op: intent.op,
                edge,
                foreground,
                consumed,
                announce: false,
            })
        }
        Classified::Maximize(_) => Classified::Maximize(MaximizeIntent {
            edge,
            foreground,
            consumed,
            announce: false,
        }),
        Classified::Orientation(_) => Classified::Orientation(OrientationIntent {
            edge,
            foreground,
            consumed,
            announce: false,
        }),
        Classified::WorkspaceTiling(_) => Classified::WorkspaceTiling(WorkspaceTilingIntent {
            edge,
            foreground,
            consumed,
            announce: false,
        }),
        Classified::Fullscreen(_) => Classified::Fullscreen(FullscreenIntent {
            edge,
            foreground,
            consumed,
            announce: false,
        }),
        Classified::Float(_) => Classified::Float(FloatIntent {
            edge,
            foreground,
            consumed,
            announce: false,
        }),
        Classified::Sticky(_) => Classified::Sticky(StickyIntent {
            edge,
            foreground,
            consumed,
            announce: false,
        }),
        Classified::Launch(intent) => Classified::Launch(LaunchIntent {
            kind: intent.kind,
            edge,
            foreground,
            consumed,
            announce: false,
        }),
    }
}

/// Start-menu mask trigger matching a hold shape: a consumed collision
/// refusal keeps the same Win-hold mask obligation as the owner (a redundant
/// E8 pair is safe while a naked Win Start is not).
pub(super) fn collide_trigger(shape: &Classified) -> Option<MaskTrigger> {
    match *shape {
        Classified::Snap(intent) => Some(MaskTrigger::Snap {
            op: intent.op,
            direction: intent.direction,
        }),
        Classified::Resize(intent) => Some(MaskTrigger::Resize {
            mode: intent.mode,
            direction: intent.direction,
        }),
        Classified::Workspace(intent) => Some(MaskTrigger::Workspace {
            op: intent.op,
            index: intent.index,
        }),
        Classified::WorkspaceSend(intent) => Some(MaskTrigger::WorkspaceSend {
            delta: intent.delta,
            follow: intent.follow,
        }),
        Classified::WorkspaceOutput(intent) => Some(MaskTrigger::WorkspaceOutput {
            direction: intent.direction,
            follow: intent.follow,
        }),
        Classified::WorkspaceMigrate(intent) => Some(MaskTrigger::WorkspaceMigrate {
            direction: intent.direction,
        }),
        Classified::WorkspaceHistory(intent) => {
            Some(MaskTrigger::WorkspaceHistory { op: intent.op })
        }
        Classified::Maximize(_) => Some(MaskTrigger::Maximize),
        Classified::Orientation(_) => Some(MaskTrigger::Orientation),
        Classified::WorkspaceTiling(_) => Some(MaskTrigger::WorkspaceTiling),
        Classified::Fullscreen(_) => Some(MaskTrigger::Fullscreen),
        Classified::Float(_) => Some(MaskTrigger::Float),
        Classified::Sticky(_) => Some(MaskTrigger::Sticky),
        Classified::Launch(intent) => Some(match intent.kind {
            LaunchKind::Browser => MaskTrigger::LaunchBrowser,
            LaunchKind::Terminal => MaskTrigger::LaunchTerminal,
        }),
    }
}

#[must_use]
pub fn is_win_vk(vk: u32) -> bool {
    vk == VK_LWIN || vk == VK_RWIN
}

pub(super) fn is_modifier_vk(vk: u32) -> bool {
    matches!(
        vk,
        VK_SHIFT
            | VK_CONTROL
            | VK_MENU
            | VK_LSHIFT
            | VK_RSHIFT
            | VK_LCONTROL
            | VK_RCONTROL
            | VK_LMENU
            | VK_RMENU
    )
}
