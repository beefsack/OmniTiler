# Shared Shortcuts Catalog, Tier-1 Profiles, and Cross-Platform Key-Code Mapping

Design specification for Deep-Dive A (`D6.3`, `D6.4`, `D8.4`, `DA.1`-`DA.4`):
promoting a single canonical shortcut catalog, real Tier-1 reference-WM keymap
profiles (`COSMIC`, `Hyprland`, `Sway`), physical key-code digit handling for
non-US keyboard layouts, and a unified host conflict/preimage interface across
KDE Plasma, GNOME, Windows, and macOS.

Authority and related records:
- [VISION.md](../../VISION.md) (`Purpose`, `Configurability`, `Simplicity`, `Rust First`, `One Core`)
- [docs/principles.md](../principles.md) (`Priorities`, `Consistency`, `Layering`, `Simplicity`, `Rust and Memory Safety`)
- [docs/decisions/reference-and-shortcuts.md](../decisions/reference-and-shortcuts.md) (`D6.3`, `D6.4`, `D8.4`)
- [docs/decisions/settings.md](../decisions/settings.md) (`D6.1`, `D6.2`, `D6.3`, `D8.4`)
- [docs/decisions/kde.md](../decisions/kde.md) (`D6.4`), [docs/decisions/gnome.md](../decisions/gnome.md) (`D5.1`, `D8.4`), [docs/decisions/windows.md](../decisions/windows.md) (`D8.4`)

---

## 1. Rust Data Model (`tiler-core::shortcuts`)

### 1.1 Crate Boundary and Zero-Dependency Rule

`crates/tiler-core/Cargo.toml` carries zero runtime dependencies (`[dependencies]`
is empty) and enforces `#![forbid(unsafe_code)]`. All types in
`crates/tiler-core/src/shortcuts/` remain pure `std`-only safe Rust with
deterministic string token codecs (`as_str` / `parse`).

`serde` derives, JSON v2 persistence, KConfig/GSettings codecs, and
`ShortcutHostBackend` live in `crates/tiler-settings/` (also
`#![forbid(unsafe_code)]`), consuming `tiler-core::shortcuts` directly.
Concrete host identity, display labels, capability tables, static conflict
rules, and fallback reservations live in `tiler-settings`. The core resolver
receives those facts as data and makes the binding decisions once.
Each host supplies the values through `tiler_settings::shortcuts::HostPlatform`.

Wave 1 resolver verification: the targeted Rust suite covers the moved host
tables and display labels, physical conflict matching across all primary
roles, invalid overrides, action-scoped conflict reports, and advisory
warnings on approved fallbacks. This verifies resolution, not native Apply
or adapter adoption.

### 1.2 Complete `ActionId` Catalog and 0.1 Platform Coverage

Collapsing all legacy `-arrow` aliases, `-symbol` aliases, and split relative
letter/arrow rows into multi-chord actions (`Vec<Chord>`) reduces:
- **KDE**: 129 flat rows (`kwin/native-effect/shortcutreconciler.cpp:540-830`,
  `kwin/src/world-shortcuts.ts:237-354`, `kwin/src/workspace-native.ts:51-346`)
  -> **71 logical actions** (plus 2 host-gated launcher actions = 73 catalog
  IDs).
- **Windows**: 103 flat rows (`crates/tiler-windows/src/settings/catalog.rs`)
  -> **73 logical actions** (100% coverage).
- **macOS**: 99 flat rows (`crates/tiler-macos/src/native_input.rs:113-196` 36
  basic + `crates/tiler-macos/src/workspace_input.rs:312-460` 63 workspace) ->
  subset of the same **73 logical actions**, filtered strictly by host
  capability (`ActionCapability`).
- **GNOME**: 1 GSettings `as` (`string[]`) key per supported logical action
  (zero `-arrow` / `-symbol` split keys from day 1).

Exact catalog count: **73 logical `ActionId`s** across **7 UX categories**:
- **53 primary actions** (visible by default in the Keybindings list; default-bound
  in profiles except where host-gated).
- **20 advanced actions** (unbound by default in all profiles; tucked under a
  collapsible `"Show 20 advanced / unbound actions"` disclosure in
  `omnitiler-settings`, still searchable and rebindable).

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActionCategory {
    Focus,
    Move,
    Resize,
    LayoutAndState,
    Workspaces,
    Output,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActionId {
    // Focus (4 primary)
    FocusLeft,
    FocusDown,
    FocusUp,
    FocusRight,

    // Move (4 primary)
    MoveLeft,
    MoveDown,
    MoveUp,
    MoveRight,

    // Resize (8 primary)
    ResizeGrowLeft,
    ResizeGrowDown,
    ResizeGrowUp,
    ResizeGrowRight,
    ResizeShrinkLeft,
    ResizeShrinkDown,
    ResizeShrinkUp,
    ResizeShrinkRight,

    // Layout & State (6 primary)
    ToggleFloat,
    ToggleSticky,
    ToggleMaximize,
    ToggleFullscreen,
    ToggleOrientation,
    ToggleWorkspaceTiling,

    // Workspaces - Primary (25)
    WorkspaceSelect1,
    WorkspaceSelect2,
    WorkspaceSelect3,
    WorkspaceSelect4,
    WorkspaceSelect5,
    WorkspaceSelect6,
    WorkspaceSelect7,
    WorkspaceSelect8,
    WorkspaceSelect9,
    WorkspaceSelectTrailing, // index 0: select or create trailing empty
    WorkspaceSend1,
    WorkspaceSend2,
    WorkspaceSend3,
    WorkspaceSend4,
    WorkspaceSend5,
    WorkspaceSend6,
    WorkspaceSend7,
    WorkspaceSend8,
    WorkspaceSend9,
    WorkspaceSendTrailing,   // index 0: move window to newly appended workspace
    WorkspacePrevious,       // toggle previous workspace (MRU)
    WorkspaceSelectPrev,     // step previous in scoped workspace ring
    WorkspaceSelectNext,     // step next in scoped workspace ring
    WorkspaceSendPrev,       // move window to previous workspace and follow
    WorkspaceSendNext,       // move window to next workspace and follow

    // Workspaces - Advanced / Unbound by default (12)
    WorkspaceStay1,
    WorkspaceStay2,
    WorkspaceStay3,
    WorkspaceStay4,
    WorkspaceStay5,
    WorkspaceStay6,
    WorkspaceStay7,
    WorkspaceStay8,
    WorkspaceStay9,
    WorkspaceStayTrailing,
    WorkspaceStayPrev,
    WorkspaceStayNext,

    // Output - Primary (4)
    SendOutputLeft,
    SendOutputDown,
    SendOutputUp,
    SendOutputRight,

    // Output - Advanced / Unbound by default (8)
    SendOutputLeftStay,
    SendOutputDownStay,
    SendOutputUpStay,
    SendOutputRightStay,
    MigrateWorkspaceLeft,
    MigrateWorkspaceDown,
    MigrateWorkspaceUp,
    MigrateWorkspaceRight,

    // System - Launchers (2 primary, host-gated)
    LaunchBrowser,
    LaunchTerminal,
}
```

#### Action Metadata & Platform Support Audit

Each `ActionId` has a static `ActionMeta`:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionMeta {
    pub id: ActionId,
    /// Stable kebab-case wire/config key (e.g. "focus-left", "workspace-select-0").
    pub token: &'static str,
    pub category: ActionCategory,
    /// Plain-English UI label (never raw internal IDs).
    pub label: &'static str,
    /// Short tooltip / description for Settings search & help.
    pub description: &'static str,
    /// True for unbound-by-default power-user actions (stay / migrate).
    pub advanced: bool,
    /// True if held auto-repeat dispatches repeatedly (Resize actions).
    pub repeatable: bool,
}
```

100% coverage audit across all 4 platforms:

| Category | Actions (Count) | KDE (0.1) | GNOME (0.1) | Windows (0.1) | macOS (0.1) |
| --- | --- | --- | --- | --- | --- |
| Focus | `focus-{left,down,up,right}` (4) | All 4 | All 4 | All 4 | All 4 |
| Move | `move-{left,down,up,right}` (4) | All 4 | All 4 | All 4 | All 4 |
| Resize | `resize-{grow,shrink}-{left,down,up,right}` (8) | All 8 | All 8 | All 8 | All 8 |
| Layout & State | `toggle-{float,sticky,maximize,fullscreen,orientation,workspace-tiling}` (6) | All 6 | All 6 | All 6 | 4 supported (`sticky`, `fullscreen` unsupported in 0.1 per `native_input.rs:40-42`) |
| Workspaces (Primary) | `workspace-select-{1..9,0}` (10), `workspace-send-{1..9,0}` (10), `workspace-previous` (1), `workspace-select-{prev,next}` (2), `workspace-send-{prev,next}` (2) | All 25 | All 25 | All 25 | 23 armed (`workspace-send-{prev,next}` unsupported in 0.1 per `workspace_input.rs:73-74`) |
| Workspaces (Advanced) | `workspace-stay-{1..9,0}` (10), `workspace-stay-{prev,next}` (2) | All 12 | All 12 | All 12 | 9 armed (`workspace-stay-1..9`; `stay-0` and `stay-{prev,next}` unsupported per `workspace_input.rs:366,423`) |
| Output (Primary) | `send-output-{left,down,up,right}` (4) | All 4 (note: `world-shortcuts.ts:246` currently registers empty while `shortcutreconciler.cpp:792-818` lists `Meta+Ctrl+Alt+*`; unified here) | All 4 | All 4 | Unsupported in 0.1 (`workspace_input.rs:456,725-728`) |
| Output (Advanced) | `send-output-*-stay` (4), `migrate-workspace-*` (4) | All 8 | All 8 | All 8 | Unsupported in 0.1 |
| System | `launch-browser`, `launch-terminal` (2) | Host-gated (unselected in 0.1 per `reference-and-shortcuts.md:28`) | Host-gated (unselected in 0.1) | Both bound by default (`Win+B`, `Win+T`) | Both configurable, unbound by default (`reference-and-shortcuts.md:33`) |

Note on upstream Tier-1 actions deliberately **excluded** from `ActionId` in 0.1:
- `CloseWindow` (`Super+Q` COSMIC, `Super+C` Hyprland, `Mod+Shift+Q` i3/sway),
  `ToggleStacking` (`REQ-GRP-01..03`), `FocusParent`/`FocusChild`
  (`REQ-FOC-04`), `Scratchpad`, `SwitchOutput` (focus-only), and modal `Resize`
  mode have no 0.1 `WorldCommand` implementation (`docs/decisions/reference-and-shortcuts.md`,
  `D8.4`). They stay out of `ActionId` until their core commands exist.

### 1.3 `LogicalModifier`, `ModifierMask`, and `PrimaryModifierRole`

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogicalModifier {
    /// The tiler's primary logical modifier.
    Primary,
    /// The auxiliary logical modifier used in workspace and output chords.
    Ctrl,
    Alt,
    Shift,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModifierMask {
    pub primary: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PhysicalModifiers {
    // Represented as struct { pub super_or_cmd: bool, pub ctrl: bool, pub alt_or_opt: bool, pub shift: bool }
}

/// Host-level mapping of LogicalModifier::Primary onto a physical OS modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PrimaryModifierRole {
    /// KDE (Meta), GNOME (Super), Windows (Win).
    Super,
    /// macOS default: Primary = Control, logical Ctrl = Command.
    Control,
    /// macOS opt-in: Primary = Command, logical Ctrl = Control.
    Command,
    /// macOS opt-in: Primary = Option, logical Alt = Command.
    Option,
}
```

#### Bijective Modifier Permutation Rule (Zero Self-Collision)

Every valid `PrimaryModifierRole` defines a **1-to-1 permutation** between the
4 logical modifiers `(Primary, Ctrl, Alt, Shift)` and the 4 physical modifiers
`(Super/Cmd, Ctrl, Alt/Opt, Shift)`. Because it is a bijection:
- Distinct logical chords NEVER collapse onto the same physical chord.
- Any physical chord recorded in `omnitiler-settings` maps uniquely back to a
  logical `ModifierMask` via `unresolve(physical)`.
- Changing `PrimaryModifierRole` on macOS keeps the entire 73-action catalog
  collision-free, fixing the existing `ProbeModifier::Alt` validation failure
  documented in `crates/tiler-macos/src/input_policy.rs:492-505` (where
  `Alt+Alt+H` previously collapsed onto `Alt+H`).
- `Shift` is never permitted as `PrimaryModifierRole` (it cannot be swapped with
  a non-Shift modifier without breaking text-entry and Move-arm ergonomics).
- `Fn`/`Globe` is excluded in 0.1 per `docs/decisions/reference-and-shortcuts.md:33`.

Exact permutation table:

| `PrimaryModifierRole` | `Logical::Primary` | `Logical::Ctrl` | `Logical::Alt` | `Logical::Shift` | Example: `Primary+Ctrl+Tab` | Example: `Primary+Alt+H` | Example: `Primary+Ctrl+Alt+H` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `Super` (KDE/GNOME/Win) | `Meta`/`Super`/`Win` | `Ctrl` | `Alt` | `Shift` | `Super+Ctrl+Tab` | `Super+Alt+H` | `Super+Ctrl+Alt+H` |
| `Control` (macOS default) | `Control` | **`Command`** | `Option` | `Shift` | **`Ctrl+Cmd+Tab`** | `Ctrl+Opt+H` | **`Ctrl+Cmd+Opt+H`** |
| `Command` (macOS opt-in) | `Command` | `Control` | `Option` | `Shift` | `Cmd+Ctrl+Tab` | `Cmd+Opt+H` | `Cmd+Ctrl+Opt+H` |
| `Option` (macOS opt-in) | `Option` | `Control` | **`Command`** | `Shift` | `Opt+Ctrl+Tab` | **`Opt+Cmd+H`** | **`Opt+Ctrl+Cmd+H`** |

Verification against existing macOS code: when `PrimaryModifierRole::Control` is
selected, `Logical::Ctrl` -> physical `Command` matches
`crates/tiler-macos/src/input_policy.rs:185-190` (`aux_flag_for(Ctrl) == COMMAND`)
and `crates/tiler-macos/src/workspace_input.rs:29-34` chord-for-chord!

Display formatting (`Chord::format_with_labels` takes `ModifierLabels`):
- **Canonical storage format** (platform-independent): `Primary+Ctrl+Shift+H`
  (fixed modifier order: `Primary`, `Ctrl`, `Alt`, `Shift`, then key token).
- **UI display format**: always resolves through `PrimaryModifierRole` and host
  naming:
  - KDE: `Meta`, `Ctrl`, `Alt`, `Shift`
  - GNOME: `Super`, `Ctrl`, `Alt`, `Shift`
  - Windows: `Win`, `Ctrl`, `Alt`, `Shift`
  - macOS: `Ctrl`, `Cmd`, `Opt`, `Shift` (showing `Ctrl+Cmd+Tab`, never
    `Primary+Ctrl+Tab` or `Ctrl+Ctrl+Tab`)

### 1.4 `KeyCode` and `KeyClass` (Zero Hardcoded US Shifted Symbols)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyClass {
    /// Physical key position independent of layout and Shift level.
    Positional,
    /// Layout-mapped letter glyph (A-Z).
    Mnemonic,
    /// Layout-mapped base (unshifted) punctuation key.
    Punctuation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeyCode {
    // Positional: Top-row digits (ANSI AE01..AE10; NEVER shifted US symbols !@#$%^&*())
    Digit1, Digit2, Digit3, Digit4, Digit5,
    Digit6, Digit7, Digit8, Digit9, Digit0,

    // Positional: Navigation & control
    ArrowLeft, ArrowDown, ArrowUp, ArrowRight,
    Home, End, PageUp, PageDown,
    Tab, Return, Space, Escape, Backspace, Delete, Insert,

    // Positional: Function keys
    F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12,
    F13, F14, F15, F16, F17, F18, F19, F20, F21, F22, F23, F24,

    // Mnemonic: Letters (layout-mapped)
    KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM,
    KeyN, KeyO, KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,

    // Punctuation: Unshifted base keys (for custom user rebinds)
    Minus, Equal, BracketLeft, BracketRight, Semicolon,
    Quote, Backquote, Backslash, Comma, Period, Slash,
}
```

Hard invariants enforced by `KeyCode`, `Chord::parse`, and `Chord::validate`:
1. Shifted US digit symbols (`!`, `@`, `#`, `$`, `%`, `^`, `&`, `*`, `(`, `)`)
   do **not** exist in `KeyCode`. `Chord::parse` rejects them with a clear error
   pointing to `Shift+1..0`.
2. `Chord` requires at least one non-Shift modifier (`primary || ctrl || alt`)
   for ordinary keys (letters, digits, punctuation, Space, Return, Tab) so a
   user cannot accidentally swallow plain typing; only `F1..F24` may be bound
   bare, and only by explicit user rebinding (User 2026-12-05). Another bare
   key needs its own `KeyCode` token and a recorded decision.
3. Canonical key tokens: `"1".."9"`, `"0"`, `"A".."Z"`, `"Left"`, `"Down"`,
   `"Up"`, `"Right"`, `"Tab"`, `"Return"` (accepts `"Enter"` alias on parse),
   `"Space"`, `"Escape"` (accepts `"Esc"`), `"F1".."F24"`, `"Minus"`, `"Equal"`,
   `"BracketLeft"`, `"BracketRight"`, `"Semicolon"`, `"Quote"`, `"Backquote"`,
   `"Backslash"`, `"Comma"`, `"Period"`, `"Slash"`.

### 1.5 `Chord`, `ShortcutProfile`, `ConflictMode`, `ShortcutOverrides`, and Resolution

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Chord {
    pub modifiers: ModifierMask,
    pub key: KeyCode,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ShortcutProfile {
    #[default]
    Cosmic,
    Hyprland,
    Sway,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ConflictMode {
    /// "Authentic": match the chosen reference WM profile and override
    /// safe/reversible host OS conflicts (via explicit Apply where host
    /// mutation is needed).
    #[default]
    OverrideOs,
    /// "Compatible": omit (or apply host-approved safe fallback for) chords
    /// that collide with known or live host OS bindings.
    KeepOs,
}

/// Sparse per-action user overrides layered on top of (profile, conflict_mode):
/// - Key absent: inherit effective chords from (profile, conflict_mode).
/// - Key present with empty Vec: action explicitly disabled / unbound.
/// - Key present with non-empty Vec: exact custom chords (deduplicated, ordered).
pub type ShortcutOverrides = std::collections::BTreeMap<ActionId, Vec<Chord>>;
```

Resolution pipeline (pure function in `tiler-core::shortcuts`):
1. Reject invalid programmatic override chords with `ResolveError::InvalidChord`.
2. Filter out unsupported actions (`!capabilities.supports(action)`).
3. For supported actions, preserve explicit overrides and report conflicts.
   For actions without an override, use `profile_defaults(profile, action)`
   unless the host lists the action in `default_unbound_actions`.
4. Match `ResolveRequest` static rules by the chord's physical modifiers
   (`primary_role.resolve(chord.modifiers)`) and portable key. Under `KeepOs`,
   drop conflicting defaults per chord, preserving non-conflicting siblings.
   For example, macOS Control-primary `KeepOs` drops `Ctrl+Left` for
   `FocusLeft` but keeps `Ctrl+H`. Use an approved fallback only when no
   active action claims it and host reservations, static policy, and live
   evidence permit it. Report warnings on bindings that remain.
5. Run `detect_duplicates(&resolved) -> Vec<DuplicateConflict>` over physical
   chords (after `PrimaryModifierRole::resolve`). Any duplicate blocks Apply and
   is surfaced inline in `omnitiler-settings` with `[Swap] [Cancel]`.

### 1.6 Serialization Schema (JSON v2, GSettings, KConfig)

#### Unified JSON v2 (`crates/tiler-settings/`, Windows & macOS)

```json
{
  "version": 2,
  "revision": 4,
  "shortcuts": {
    "profile": "cosmic",
    "conflict_mode": "override-os",
    "primary_modifier": "control",
    "overrides": {
      "focus-left": ["Primary+H", "Primary+Left"],
      "toggle-float": ["Primary+Ctrl+G"],
      "launch-browser": []
    }
  }
}
```

Rules:
- `profile`: `"cosmic"` | `"hyprland"` | `"sway"` (default `"cosmic"`).
- `conflict_mode`: `"override-os"` | `"keep-os"` (parser also accepts legacy
  aliases `"authentic"` -> `OverrideOs`, `"compatible"` -> `KeepOs` on read,
  writes canonical tokens).
- `primary_modifier`: `"super"` (ignored/fixed on Linux/Windows) | `"control"`
  (macOS default) | `"command"` | `"option"`.
- `overrides`: sparse map keyed by `ActionMeta::token`. Values are arrays of
  canonical chord strings (`Primary+Shift+1`, never `Win+!` or `Meta+!`).
- **v1 migration (Windows `settings.json` v1 -> v2)**:
  - Merge legacy `-arrow` rows into their parent `ActionId` chord list (e.g.,
    if `focus-left` was `Keep` and `focus-left-arrow` was `Disabled`, emit
    `"focus-left": ["Primary+H"]`).
  - Map `Win+...` -> `Primary+...` (preserving `Shift`, `Alt`, `Ctrl`).
  - If all rows match `Compatible` preset exactly, set
    `"conflict_mode": "keep-os"` with empty `overrides`; otherwise preserve
    exact differences in `overrides`.
- **v1 migration (macOS `DevSettings` JSON -> v2)**:
  - Map `modifier` (`"ctrl"` -> `"control"`, `"meta"` -> `"command"`, `"alt"` ->
    `"option"`) and `preset` (`"authentic"` -> `"override-os"`, `"compatible"` ->
    `"keep-os"`).

#### GNOME GSettings (`org.gnome.shell.extensions.omnitiler`)

- `shortcut-profile`: `s` (`'cosmic'` | `'hyprland'` | `'sway'`).
- `shortcut-conflict-mode`: `s` (`'override-os'` | `'keep-os'`).
- Per-action GSettings keys (one `as` key per supported `ActionId`, named
  `omnitiler-<token>`, e.g. `omnitiler-focus-left = ['<Super>h', '<Super>Left']`,
  empty `[]` = disabled; the prefix keeps the key out of Mutter's process-wide
  keybinding table, which collides with the bare token).
  `omnitiler-settings` writes the resolved effective chords to GSettings; the
  GNOME extension subscribes to `changed::omnitiler-<action>` and binds directly via
  `Main.wm.addKeybinding` with zero conflict logic duplicated in TypeScript.

#### KDE KConfig + KGlobalAccel

- `kwinrc [Script-omnitiler-kwin]`:
  - `shortcutProfile` (`cosmic` | `hyprland` | `sway`; replaces the dead
    `cosmic|hyprland|bspwm` stub in `kwin/contents/config/main.xml:23-31` and
    `kwin/src/shortcut-profile.ts:10-19`).
  - `shortcutConflictMode` (`override-os` | `keep-os`).
- Live active chord lists live authoritatively in **KGlobalAccel** (`kwin`
  component, one logical action ID per `ActionId`, storing all chords in its
  single `QList<QKeySequence>` via `setShortcutKeys`).
- On `omnitiler-settings` open, the KDE `zbus` backend reads live KGlobalAccel
  sequences per logical `ActionId` and diffs against `(profile, conflict_mode)`
  to reconstruct effective user overrides (preserving custom Plasma System
  Settings edits automatically, matching M13 Keep-preserving semantics).

---

## 2. Exact Tier-1 Reference-WM Profile Tables

### 2.1 Upstream Sources Verified Locally

All upstream defaults below were inspected directly from local sibling clones at
their checked-out release tags:
- **COSMIC**: `cosmic-comp epoch-1.9.0 data/keybindings.ron`
- **Hyprland**: `Hyprland v0.56.2 example/hyprland.lua` (lines 254-292) and
  `src/config/legacy/DefaultConfig.hpp` (lines 12-22)
- **i3**: `i3 4.25.1 etc/config` (lines 42-196)
- **sway**: `sway 1.12 config.in` (lines 10-197)

(Note: `docs/decisions/reference-and-shortcuts.md:6` mentions newer upstream
tags `epoch-1.11.0` and `v0.57.2` not yet fetched into the local sibling clones;
exact tags verified here are labeled inline per repository policy.)

Legend for table provenance tags:
- `[U]` = Direct upstream default from the cited release tag.
- `[E]` = OmniTiler ergonomic extension where upstream omits a direct keyboard
  chord (e.g., modal resize -> direct resize, Hyprland mouse-only move ->
  `Primary+Shift+Arrows`, i3/sway missing relative/output chords).
- `[N]` = Upstream uses a different semantic slot (`0` = workspace 10 in
  Hyprland/i3/sway vs OmniTiler's index-0 trailing empty; i3 `J/K/L/;` vs sway
  `H/J/K/L`).

### 2.2 Complete Primary Actions Table (53 Actions)

All chords use canonical `Primary` (`P`), `Shift` (`S`), `Alt` (`A`), `Ctrl`
(`C`) shorthand in the compact columns (`P` = `Primary`, `P+S` = `Primary+Shift`,
`P+A` = `Primary+Alt`, `P+C` = `Primary+Ctrl`, `P+A+S` = `Primary+Alt+Shift`,
`P+C+S` = `Primary+Ctrl+Shift`, `P+C+A` = `Primary+Ctrl+Alt`).

| # | `ActionId` (`token`) | COSMIC (`epoch-1.9.0`) | Hyprland (`v0.56.2`) | Sway (`1.12`) |
| --- | --- | --- | --- | --- |
| 1 | `FocusLeft` (`focus-left`) | `P+H`, `P+Left` `[U: ron:9,13]` | `P+Left` `[U: lua:268]` *(DA.1)* | `P+H`, `P+Left` `[U: sway:92,97]` `[N: i3 uses J]` |
| 2 | `FocusDown` (`focus-down`) | `P+J`, `P+Down` `[U: ron:12,14]` | `P+Down` `[U: lua:271]` *(P+J = togglesplit)* | `P+J`, `P+Down` `[U: sway:93,98]` `[N: i3 uses K]` |
| 3 | `FocusUp` (`focus-up`) | `P+K`, `P+Up` `[U: ron:11,15]` | `P+Up` `[U: lua:270]` | `P+K`, `P+Up` `[U: sway:94,99]` `[N: i3 uses L]` |
| 4 | `FocusRight` (`focus-right`) | `P+L`, `P+Right` `[U: ron:10,16]` | `P+Right` `[U: lua:269]` | `P+L`, `P+Right` `[U: sway:95,100]` `[N: i3 uses ;]` |
| 5 | `MoveLeft` (`move-left`) | `P+S+H`, `P+S+Left` `[U: ron:19,23]` | `P+S+Left` `[E]` | `P+S+H`, `P+S+Left` `[U: sway:103,108]` |
| 6 | `MoveDown` (`move-down`) | `P+S+J`, `P+S+Down` `[U: ron:22,24]` | `P+S+Down` `[E]` | `P+S+J`, `P+S+Down` `[U: sway:104,109]` |
| 7 | `MoveUp` (`move-up`) | `P+S+K`, `P+S+Up` `[U: ron:21,25]` | `P+S+Up` `[E]` | `P+S+K`, `P+S+Up` `[U: sway:105,110]` |
| 8 | `MoveRight` (`move-right`) | `P+S+L`, `P+S+Right` `[U: ron:20,26]` | `P+S+Right` `[E]` | `P+S+L`, `P+S+Right` `[U: sway:106,111]` |
| 9 | `ResizeGrowLeft` (`resize-grow-left`) | `P+A+H`, `P+A+Left` `[E: modal ron:91]` | `P+A+Left` `[E]` | `P+A+H`, `P+A+Left` `[E: modal sway:197]` |
| 10 | `ResizeGrowDown` (`resize-grow-down`) | `P+A+J`, `P+A+Down` `[E]` | `P+A+Down` `[E]` | `P+A+J`, `P+A+Down` `[E]` |
| 11 | `ResizeGrowUp` (`resize-grow-up`) | `P+A+K`, `P+A+Up` `[E]` | `P+A+Up` `[E]` | `P+A+K`, `P+A+Up` `[E]` |
| 12 | `ResizeGrowRight` (`resize-grow-right`) | `P+A+L`, `P+A+Right` `[E]` | `P+A+Right` `[E]` | `P+A+L`, `P+A+Right` `[E]` |
| 13 | `ResizeShrinkLeft` (`resize-shrink-left`) | `P+A+S+H`, `P+A+S+Left` `[E: modal ron:92]` | `P+A+S+Left` `[E]` | `P+A+S+H`, `P+A+S+Left` `[E]` |
| 14 | `ResizeShrinkDown` (`resize-shrink-down`) | `P+A+S+J`, `P+A+S+Down` `[E]` | `P+A+S+Down` `[E]` | `P+A+S+J`, `P+A+S+Down` `[E]` |
| 15 | `ResizeShrinkUp` (`resize-shrink-up`) | `P+A+S+K`, `P+A+S+Up` `[E]` | `P+A+S+Up` `[E]` | `P+A+S+K`, `P+A+S+Up` `[E]` |
| 16 | `ResizeShrinkRight` (`resize-shrink-right`) | `P+A+S+L`, `P+A+S+Right` `[E]` | `P+A+S+Right` `[E]` | `P+A+S+L`, `P+A+S+Right` `[E]` |
| 17 | `ToggleFloat` (`toggle-float`) | `P+G` `[U: ron:86]` | **`P+V`** `[U: lua:262, DefaultConfig.hpp:21]` | **`P+S+Space`** `[U: i3:109, sway:158]` |
| 18 | `ToggleSticky` (`toggle-sticky`) | `P+S+G` `[E]` | **`P+S+V`** `[E: pairs w/ P+V]` | `P+S+G` `[E]` |
| 19 | `ToggleMaximize` (`toggle-maximize`) | `P+M` `[U: ron:89]` | `P+S+F` `[E: P+M is exit in lua:260]` | `P+M` `[E]` |
| 20 | `ToggleFullscreen` (`toggle-fullscreen`) | `P+F11` `[U: ron:90]` | **`P+F`** `[E: common Hyprland, avoids P+F11]` | **`P+F`** `[U: i3:101, sway:155]` |
| 21 | `ToggleOrientation` (`toggle-orientation`) | `P+O` `[U: ron:83]` | **`P+J`** `[U: lua:265 togglesplit]` | **`P+E`** `[U: i3:106, sway:152]` |
| 22 | `ToggleWorkspaceTiling` (`toggle-workspace-tiling`) | `P+Y` `[U: ron:85]` | `P+Y` `[E]` | `P+Y` `[E]` |
| 23-31 | `WorkspaceSelect1..9` (`workspace-select-1..9`) | `P+1..9` `[U: ron:28-36]` | `P+1..9` `[U: lua:277]` | `P+1..9` `[U: i3:141-149, sway:116-124]` |
| 32 | `WorkspaceSelectTrailing` (`workspace-select-0`) | `P+0` `[U: ron:37 LastWorkspace]` | `P+0` `[U/N: lua:276 ws 10]` | `P+0` `[U/N: i3:150, sway:125 ws 10]` |
| 33-41 | `WorkspaceSend1..9` (`workspace-send-1..9`) | `P+S+1..9` `[U: ron:38-46]` | `P+S+1..9` `[U: lua:278]` | `P+S+1..9` `[U: i3:153-161, sway:127-135]` |
| 42 | `WorkspaceSendTrailing` (`workspace-send-0`) | `P+S+0` `[U: ron:47 MoveToLastWorkspace]` | `P+S+0` `[U/N: lua:278 ws 10]` | `P+S+0` `[U/N: i3:162, sway:136 ws 10]` |
| 43 | `WorkspacePrevious` (`workspace-previous`) | `P+C+Tab` `[E]` | `P+C+Tab` `[E]` | `P+C+Tab` `[E]` |
| 44 | `WorkspaceSelectPrev` (`workspace-select-prev`) | `P+C+H`, `P+C+K`, `P+C+Left`, `P+C+Up` `[U: ron:49,51,53,55]` | `P+C+Left`, `P+C+Up` `[E]` | `P+C+H`, `P+C+K`, `P+C+Left`, `P+C+Up` `[E]` |
| 45 | `WorkspaceSelectNext` (`workspace-select-next`) | `P+C+J`, `P+C+L`, `P+C+Down`, `P+C+Right` `[U: ron:50,52,54,56]` | `P+C+Down`, `P+C+Right` `[E]` | `P+C+J`, `P+C+L`, `P+C+Down`, `P+C+Right` `[E]` |
| 46 | `WorkspaceSendPrev` (`workspace-send-prev`) | `P+C+S+H`, `P+C+S+K`, `P+C+S+Left`, `P+C+S+Up` `[U: ron:57,59,61,63]` | `P+C+S+Left`, `P+C+S+Up` `[E]` | `P+C+S+H`, `P+C+S+K`, `P+C+S+Left`, `P+C+S+Up` `[E]` |
| 47 | `WorkspaceSendNext` (`workspace-send-next`) | `P+C+S+J`, `P+C+S+L`, `P+C+S+Down`, `P+C+S+Right` `[U: ron:58,60,62,64]` | `P+C+S+Down`, `P+C+S+Right` `[E]` | `P+C+S+J`, `P+C+S+L`, `P+C+S+Down`, `P+C+S+Right` `[E]` |
| 48 | `SendOutputLeft` (`send-output-left`) | `P+C+A+H`, `P+C+A+Left` `[E: ron:74 uses P+S+A]` | `P+C+A+Left` `[E]` | `P+C+A+H`, `P+C+A+Left` `[E]` |
| 49 | `SendOutputDown` (`send-output-down`) | `P+C+A+J`, `P+C+A+Down` `[E]` | `P+C+A+Down` `[E]` | `P+C+A+J`, `P+C+A+Down` `[E]` |
| 50 | `SendOutputUp` (`send-output-up`) | `P+C+A+K`, `P+C+A+Up` `[E]` | `P+C+A+Up` `[E]` | `P+C+A+K`, `P+C+A+Up` `[E]` |
| 51 | `SendOutputRight` (`send-output-right`) | `P+C+A+L`, `P+C+A+Right` `[E]` | `P+C+A+Right` `[E]` | `P+C+A+L`, `P+C+A+Right` `[E]` |
| 52 | `LaunchBrowser` (`launch-browser`) | `P+B` `[U: ron:100]` *(host-gated)* | `P+B` `[E]` *(host-gated)* | `P+B` `[E: sway:145 uses B for splith]` *(host-gated)* |
| 53 | `LaunchTerminal` (`launch-terminal`) | `P+T` `[U: ron:103]` *(host-gated)* | **`P+Q`** `[U: lua:257, DefaultConfig.hpp:17]` *(host-gated)* | **`P+Return`** `[U: i3:57, sway:68]` *(host-gated)* |

#### Advanced Actions Table (20 Actions, Unbound `[]` in All Profiles)

| # | `ActionId` (`token`) | Default in COSMIC / Hyprland / Sway | Notes |
| --- | --- | --- | --- |
| 54-63 | `WorkspaceStay1..9`, `WorkspaceStayTrailing` (`workspace-stay-1..9`, `workspace-stay-0`) | `[]` (unbound) | Rebindable to any chord (e.g. `P+C+S+1..9`). |
| 64-65 | `WorkspaceStayPrev`, `WorkspaceStayNext` (`workspace-stay-prev`, `workspace-stay-next`) | `[]` (unbound) | Replaces 8 legacy KDE/Windows rows (`h/k/left/up`, `j/l/down/right`). |
| 66-69 | `SendOutput{Left,Down,Up,Right}Stay` (`send-output-{dir}-stay`) | `[]` (unbound) | Cross-output send without focus follow. |
| 70-73 | `MigrateWorkspace{Left,Down,Up,Right}` (`migrate-workspace-{dir}`) | `[]` (unbound) | Whole-workspace migration to adjacent display. |

### 2.3 Summary of Profile Disagreements Against COSMIC

| Area | COSMIC (`epoch-1.9.0`) | Hyprland (`v0.56.2`) | Sway (`1.12`) | Rationale / Handling |
| --- | --- | --- | --- | --- |
| Float toggle | `P+G` | `P+V` | `P+Shift+Space` | Distinct iconic keys across all three Tier-1 WMs. |
| Sticky toggle | `P+Shift+G` | `P+Shift+V` | `P+Shift+G` | Pairs with `P+V` in Hyprland; avoids `Win+Shift+S` (Windows Snipping Tool). |
| Fullscreen | `P+F11` | `P+F` | `P+F` | Sway upstream default is `P+F`; Hyprland has no default in `example/hyprland.lua` and commonly uses `P+F`. |
| Maximize | `P+M` | `P+Shift+F` | `P+M` | Hyprland `example/hyprland.lua:260` binds `Super+M` to session exit; `P+Shift+F` avoids surprise. |
| Split orientation | `P+O` | `P+J` | `P+E` | Upstream Hyprland binds `Super+J` to `togglesplit` and uses arrows-only for focus (no `P+J` collision; approved `DA.1`). |
| Directional focus/move | `HJKL` + Arrows | Arrows only | `HJKL` + Arrows (`sway`; `i3` uses `JKL;`) | 0.1 ships `Sway` (`HJKL` + Arrows); i3 users remain supported via custom rebinding (`DA.2`). |
| Resize | `P+Alt(+Shift)+HJKL/Arrows` | `P+Alt(+Shift)+Arrows` | `P+Alt(+Shift)+HJKL/Arrows` | All 3 Tier-1 WMs use modal resize or mouse drag upstream (`ron:91-92`, `lua:291`, `i3:172`, `sway:176`); OmniTiler 0.1 uses direct non-modal steps (`reference-and-shortcuts.md:89`). |
| Workspace `0` | Trailing / last workspace (`ron:37,47`) | Workspace 10 (`lua:276`) | Workspace 10 (`i3:150`, `sway:125`) | Bound to `Primary+0` / `Primary+Shift+0` in all 3 profiles; executes OmniTiler's trailing-empty semantics (`SelectTrailing` / `SendTrailing`). |
| Terminal launcher | `P+T` | `P+Q` | `P+Return` | Host-gated (default-on Windows; configurable unbound macOS; unselected KDE/GNOME). |
| Window Close | `P+Q` (not in 0.1) | `P+C` (not in 0.1) | `P+Shift+Q` (not in 0.1) | Not an OmniTiler 0.1 `ActionId`; host OS close shortcuts remain untouched. |

### 2.4 `KeepOs` (`Compatible`) Host Conflict & Safe-Fallback Matrix

Under `ConflictMode::KeepOs` (`Compatible`), OmniTiler preserves known or live
host OS bindings by dropping conflicting chords (keeping non-conflicting sibling
chords on the same action) and applying ONLY approved safe fallbacks:

| Host | Known OS-Owned Chords Across All 3 Profiles | `KeepOs` (`Compatible`) Action |
| --- | --- | --- |
| **KDE Plasma** | `Meta+L` (Lock Session), `Meta+G` (Grid View), `Meta+M` (Krohnkite/Monocle if present), `Meta+Arrows` (Quick Tile), `Meta+Shift+Left/Right` (Prev/Next Screen), `Meta+Alt+K/L` (Keyboard Layout Switcher), `Meta+Alt+Arrows` (Switch Window), `Meta+Ctrl+Arrows` / `Meta+Ctrl+Shift+Arrows` (Switch/Move Desktop), plus Hyprland/Sway collisions: `Meta+V` (Klipper), `Meta+E` (Dolphin), `Meta+Q` (Activity Switcher), plus any live KGlobalAccel collision discovered at probe time. | Drop colliding chords only (no invented replacements; e.g., `FocusLeft` keeps `Meta+H` while dropping `Meta+Left`). Never relocates `Lock Session`. |
| **GNOME (Mutter)** | `Super+L` (`screensaver`), `Super+H` (`minimize`), `Super+M`/`Super+V` (`toggle-message-tray`), `Super+Arrows` (`toggle-tiled-*`/`maximize`/`unmaximize`), `Super+Shift+Arrows` (`move-to-monitor-*`), `Super+1..9` (`switch-to-application-1..9`), `Super+Shift+Space` (`switch-input-source-backward`), `Super+Ctrl+Arrows` / `Super+Ctrl+Shift+Arrows` (if bound in distro overlays), plus any live GSettings collision in `org.gnome.{mutter,desktop.wm,shell}.keybindings` and `media-keys`. | Drop colliding chords only; zero GSettings mutations to GNOME schemas. Note: `Super+L` (`screensaver`) is never overridden even under `OverrideOs` unless a future explicit opt-in is approved (see [GNOME plan](../research/gnome-port/plan.md)). |
| **Windows 11** | `Win+H/J/K/L`, `Win+Arrows`, `Win+Shift+Arrows`, `Win+M`, `Win+O`, `Win+Y`, `Win+B`, `Win+T`, `Win+1..0`, `Win+Shift+1..0`, `Win+Ctrl+Left/Right`; Xbox: `Win+G` (Game Bar), `Win+F11` (Xbox mode); Hyprland/Sway additions: `Win+V` (Clipboard History), `Win+Shift+V` (Notifications Cycle), `Win+F` (Feedback Hub), `Win+E` (File Explorer), `Win+Q` (Search), `Win+Shift+Space` (Input Language). (`Win+Alt+*`, `Win+Ctrl+Shift+*`, `Win+Ctrl+Alt+*`, `Win+Return` are unverified -> kept under both modes.) | Approved `+Ctrl` safe fallbacks (`DA.3`, `reference-and-shortcuts.md:82`): `Win+G -> Win+Ctrl+G`, `Win+F11 -> Win+Ctrl+F11`, `Win+V -> Win+Ctrl+V`, `Win+F -> Win+Ctrl+F`, `Win+E -> Win+Ctrl+E`, `Win+Q -> Win+Ctrl+Q`, and `Win+Shift+Space -> Win+Ctrl+Shift+Space` (applied only when unused by another active action; never using Windows-reserved `Win+Ctrl+Left/Right/D`). All other documented conflicts are disabled. Unshifted `Win+L` stays opt-in (`allow_win_l`) under both modes, with explicit UI warnings on the `Override OS` toggle and OS-locked rows (`DA.3`). |
| **macOS** | Physical `Ctrl+Arrows` (Mission Control), `Ctrl+1..0` (Switch to Desktop N), and application chords `Cmd+Q`/`Cmd+H`/`Cmd+M` match under all offered primary roles. | Drop defaults that map to those physical Control chords, preserving non-conflicting siblings. The Command application chords remain advisory; keep explicit overrides and report their conflicts. |

---

## 3. Cross-Platform Key-Code Mapping & Non-US Layout Rules

### 3.1 Positional vs Mnemonic Rule

`tiler-core::shortcuts` separates keys into two strict behavioral classes:

1. **Positional keys (`KeyClass::Positional`)**:
   - `Digit1..Digit9`, `Digit0`, `ArrowLeft/Down/Up/Right`, `Home/End/PageUp/PageDown`,
     `Tab`, `Return`, `Space`, `Escape`, `Backspace`, `Delete`, `Insert`, `F1..F24`.
   - Always represent the **physical hardware key** independent of Shift level
     and keyboard layout.
   - Workspace selection is `Primary + Digit1..0`; workspace send is
     `Primary + Shift + Digit1..0`. Core NEVER stores `!@#$%^&*()`.
2. **Mnemonic keys (`KeyClass::Mnemonic`, `KeyA..KeyZ`) & Base Punctuation (`KeyClass::Punctuation`)**:
   - Represent the **letter or base punctuation glyph produced by the user's
     active keyboard layout** (matching XKB `bindsym` semantics in COSMIC,
     Hyprland, i3, and sway).
   - Example: pressing the key labeled `M` on French AZERTY triggers `KeyM`
     (`ToggleMaximize`); pressing the key labeled `Y` on German QWERTZ triggers
     `KeyY` (`ToggleWorkspaceTiling`).

### 3.2 Layout Behavior Matrix (US, AZERTY, QWERTZ, Colemak, Dvorak)

| Keyboard Layout | Physical Top-Row `AE01..AE10` Unshifted / Shifted | `Primary + Digit1` (Select WS 1) | `Primary + Shift + Digit1` (Send WS 1) | `Primary + KeyM` (Maximize) | `Primary + KeyH` (Focus Left) |
| --- | --- | --- | --- | --- | --- |
| **US QWERTY (`us`)** | `1..0` / `!@#$%^&*()` | Physical `AE01` | Shift + physical `AE01` | Physical `M` | Physical `H` |
| **French AZERTY (`fr`)** | `& e-acute " ' ( - e-grave _ c-cedilla a-grave` / `1..0` | Physical `AE01` (`&` key) | Shift + physical `AE01` (`1` level) | Key labeled `M` (physical US `;`) | Key labeled `H` |
| **German QWERTZ (`de`)** | `1..0` / `! " section $ % & / ( ) =` | Physical `AE01` | Shift + physical `AE01` (and `AE06` = `&`, never colliding w/ WS 7!) | Key labeled `M` | Key labeled `H` |
| **Colemak** | `1..0` / `!@#$%^&*()` | Physical `AE01` | Shift + physical `AE01` | Key labeled `M` | Key labeled `H` |
| **Dvorak (`us(dvorak)`)** | `1..0` / `!@#$%^&*()` | Physical `AE01` | Shift + physical `AE01` | Key labeled `M` (physical US `M`) | Key labeled `H` (physical US `J`) |

### 3.3 Host-by-Host Mapping & Verified Gotchas

#### 1. KDE Plasma / KGlobalAccel (`zbus`)

**Verified KWin Wayland behavior** (`kwin v6.8.1:src/xkb.cpp:880-933`,
`src/keyboard_input.cpp:309-319`, `src/globalshortcuts.cpp:184-200`):
- On every key press, KWin calls `xkb_state_mod_index_is_consumed2(state, evdev + 8, shift, XKB_CONSUMED_MODE_GTK)`.
- In `Xkb::modifiersRelevantForGlobalShortcuts(scanCode)` (`xkb.cpp:921-932`):
  - If the shifted keysym is a **letter** (`QChar::isLetter`), KWin clears
    `consumedMods` so `Meta+Shift+H` reaches `kglobalacceld` as
    `Qt::MetaModifier | Qt::ShiftModifier | Qt::Key_H`.
  - If the shifted keysym is **not a letter** (every top-row digit and symbol),
    `Shift` stays consumed and is stripped (`mods & ~consumedMods`). KWin passes
    `Qt::MetaModifier | toQtKey(level1_keysym)` to `m_kglobalAccel->keyEvent(...)`!
- **Why legacy US shifted-symbol aliases broke non-US layouts**:
  - On **German QWERTZ**, `Meta+Shift+AE06` (WS 6) produces `Meta | Key_Ampersand`
    (`Meta+&`), which triggered OmniTiler's hardcoded US `Meta+&` alias ->
    **wrongly sending the window to Workspace 7**!
  - On **French AZERTY**, unshifted `AE01` produces `&` (`Meta+&`, hitting US
    WS 7) and shifted `AE01` produces `1` with Shift consumed -> KWin delivers
    **`Meta | Key_1` (`Meta+1`)**, triggering **`WorkspaceSelect1` instead of
    `WorkspaceSend1`**!

**Safe-Rust `zbus` KDE backend mapping (`D6.4` + `D8.4`)**:
- **Single-action multi-sequence registration**: KGlobalAccel's
  `setShortcutKeys(as, a(ai), u)` natively accepts a list of `QKeySequence`
  4-int tuples (`[qt_combined, 0, 0, 0]`) per action. All `-arrow` and
  `-symbol` duplicate KGlobalAccel actions are deleted.
- **Digit translation via active XKB keymap** (using `xkbcommon` reading the
  active XKB layout from `org.kde.keyboard` / `kxkbrc`):
  - For evdev keycodes `AE01..AE10` (XKB `10..19`), inspect level-0 keysym
    `sym0` and level-1 keysym `sym1`, plus whether Shift is consumed
    (`sym0 != sym1` and `!is_letter(sym1)`):
    - **Digit-base layouts (US, QWERTZ, UK, Nordic, Colemak, Dvorak)** where
      `sym0 == XKB_KEY_1..0`:
      - `Digit_k` (unshifted) -> `[Meta | qt_key(sym0)]` (e.g., `Meta+1`).
      - `Shift + Digit_k` -> `[Meta | Shift | qt_key(sym0), Meta | qt_key(sym1)]`
        both stored on the single `omnitiler-workspace-send-k` action! On US
        this is `[Meta+Shift+1, Meta+!]`; on QWERTZ `Digit6` this is
        `[Meta+Shift+6, Meta+&]` (matching `AE06`, zero WS-7 collision).
    - **Symbol-base layouts (French/Belgian AZERTY, Czech/Slovak)** where
      `sym0 != XKB_KEY_1..0` and `sym1 == XKB_KEY_1..0`:
      - `Digit_k` (unshifted) -> `[Meta | qt_key(sym0)]` (e.g., `Meta+&` for
        `AE01`, `Meta+e-acute` for `AE02`).
      - `Shift + Digit_k` -> `[Meta | qt_key(sym1)]` (e.g., `Meta+1` for
        `Shift+AE01`, because KWin strips Shift when producing `1`!). Zero
        collision between Select and Send!
  - **Fallback** when XKB keymap cannot be read: emit `[Meta | Key_k]` and
    `[Meta | Shift | Key_k]` (never guess US shifted symbols on an unknown
    layout) and log one structured warning.
- **Mnemonic letters & arrows**: `KeyA..Z` -> `Qt::Key_A..Z`, `Arrow*` ->
  `Qt::Key_Left/Down/Up/Right`. KWin's XKB layer already resolves letters by
  active layout.
- **0.1 vs post-0.1 boundary (`D8.4`)**: 0.1 resolves digits against the active
  XKB layout at startup/Apply. Live mid-session KGlobalAccel rewrites on
  `org.kde.keyboard` `layoutChanged` (for multi-layout users toggling between
  `us` and `fr`) remain post-0.1; `omnitiler-settings` surfaces a hint when the
  live layout differs from the layout used at last Apply.

#### 2. GNOME / Mutter (`GSettings` + `Main.wm.addKeybinding`)

- **Accelerator syntax**: Each `ActionId` owns one `as` GSettings key, e.g.:
  - `focus-left = ['<Super>h', '<Super>Left']`
  - `workspace-select-1 = ['<Super>1']`
  - `workspace-send-1 = ['<Super><Shift>1']`
- **`<Super><Shift>1` vs `<Super><Shift>exclam`**:
  - Mutter's `meta_parse_accelerator` parses `<Super><Shift>1` into
    `(keysym = XKB_KEY_1, mask = SUPER | SHIFT)` and resolves the keysym to its
    XKB keycode (`AE01`) in the keybinding table, matching incoming presses on
    `(keycode, mask)` rather than Shift-consumed symbols.
  - Therefore `<Super><Shift>1..0` works directly across US, QWERTZ, UK,
    Nordic, Colemak, and Dvorak without `<Super><Shift>exclam` or US symbol
    aliases. Hardcoded US symbols (`exclam`, `at`, `ampersand`) are forbidden.
- **AZERTY gotcha on Mutter (unverified live; verify in GNOME M2)**:
  - On French AZERTY, `XKB_KEY_1` sits at level 1 of `AE01` (`XKB_KEY_ampersand`
    is level 0). Depending on Mutter's `add_shift` resolution for level-1
    keysyms, `<Super>1` can require Shift and collide with `<Super><Shift>1`.
  - During GNOME M2 live testing, verify whether Mutter 48/49/50 accepts raw
    XKB keycode literals (`<Super>0x0a`..`<Super>0x13` for `AE01..AE10`) cleanly
    in `Main.wm.addKeybinding`, or whether AZERTY should emit the layout's
    level-0 base keysyms (`<Super>ampersand` / `<Super><Shift>ampersand`).
- **Mnemonic letters**: `<Super>h`, `<Super>v`, `<Super>f`, etc. resolve via
  XKB keysym in Mutter and automatically follow AZERTY, QWERTZ, Colemak, and
  Dvorak.
- **Conflict schemas** (corroborated in `PaperWM/settings.js:129-137`):
  `org.gnome.mutter.keybindings`, `org.gnome.mutter.wayland.keybindings`,
  `org.gnome.desktop.wm.keybindings`, `org.gnome.shell.keybindings`,
  `org.gnome.settings-daemon.plugins.media-keys`, and optional distro schemas
  (`org.gnome.shell.extensions.tiling-assistant`).

#### 3. Windows (`WH_KEYBOARD_LL`)

- **Replacing legacy `snapkey` arm-polarity remapper**:
  - Delete `binding_modifiers_ok`, `binding_wants_shift/ctrl/alt`,
    `binding_canonical_vk`, `build_remap`, `build_disabled`, `ChordRemap`,
    `ChordDisable`, and the 10 parallel per-family `*_down` arrays in
    `crates/tiler-windows/src/snapkey/classifier.rs` and `settings/catalog.rs`.
  - Replace with a single flat compiled dispatch table published in
    `SharedSnapshot`:
    ```rust
    pub struct CompiledWindowsKeymap {
        /// Exact physical chord -> logical ActionId lookup (O(1)).
        pub bindings: HashMap<(PhysicalModifiers, KeyCode), ActionId>,
        /// Safety fence: unshifted Win+L passes through unless opted in.
        pub allow_win_l: bool,
    }
    ```
  - Preserve down-time hold pinning via one small `active_holds: [Option<HeldKey>; 256]`
    indexed by `(KeyCode as usize)` so:
    - Paired key-up ALWAYS gets the down-time consumed verdict (zero orphan
      key-ups even if settings hot-reload mid-hold).
    - `vkE8` Start-menu release mask obligation (`D4.1`) fires if and only if a
      bound `Win` chord was consumed during the `Win` hold.
    - Held auto-repeat dispatches only when `ActionMeta::repeatable` is true
      (Resize actions) and the live chord still maps to the pinned `ActionId`.
  - Unlocks arbitrary custom modifiers (e.g., `Alt+H`, `Ctrl+Alt+1`) and
    multiple chords per action with ~1,000 fewer LOC.
- **Key-code extraction in `WH_KEYBOARD_LL` (`KBDLLHOOKSTRUCT`)**:
  - **Positional top-row digits (`Digit1..9`, `Digit0`)**: match by hardware AT
    Set-1 `scanCode` when `(flags & LLKHF_EXTENDED) == 0`:
    - `0x02..=0x0A` -> `KeyCode::Digit1..Digit9`
    - `0x0B` -> `KeyCode::Digit0`
    - Hardware scan codes never include numpad keys, never shift to symbols,
      and stay invariant on US, French AZERTY, German QWERTZ, Czech, Colemak,
      and Dvorak (including custom MSKLC layouts that remap `vkCode` on the top
      row).
  - **Positional navigation & function keys**: map directly from `vkCode`
    (`VK_LEFT..VK_DOWN`, `VK_TAB`, `VK_RETURN`, `VK_SPACE`, `VK_ESCAPE`,
    `VK_F1..VK_F24`, etc.).
  - **Mnemonic letters (`KeyA..KeyZ`)**: map directly from `vkCode` (`0x41..=0x5A`).
    Windows populates `KBDLLHOOKSTRUCT.vkCode` using the foreground window's
    active `HKL`, so AZERTY (`M`, `A`, `Q`, `W`, `Z`), QWERTZ (`Y`, `Z`),
    Colemak, and Dvorak letters resolve automatically with **zero**
    `MapVirtualKeyEx` / `ToUnicode` calls in the hook callback (preserving
    `absolute` gaming latency). Non-Latin foreground layouts (Cyrillic, Greek,
    IME) retain standard `0x41..=0x5A` Latin `vkCode`s in Windows so hotkeys
    keep working.
  - **Punctuation (`KeyClass::Punctuation`)**: map `VK_OEM_*` via a tiny
    `HKL`-aware table built off-callback only when a user binds a punctuation
    key.

#### 4. macOS (`CGEventTap`)

- **Replacing split catalogues**: Merge `native_input::tile_catalogue()` and
  `workspace_input::workspace_catalogue()` into one compiled table built from
  `tiler-core::shortcuts::ResolvedKeymap`, filtered by macOS 0.1 capability
  flags, and passed to `TapSource` as `Vec<TapChordSpec>` paired with
  `HashMap<(u64, u16), ActionId>`.
- **Positional keys (`Digit1..0`, arrows, navigation, `F1..F24`)**:
  - `CGEventGetIntegerValueField(event, kCGKeyboardEventKeycode)` returns raw
    hardware `CGKeyCode` (`kVK_ANSI_1 = 0x12`, `0x13`, `0x14`, `0x15`, `0x17`,
    `0x16`, `0x1A`, `0x1C`, `0x19`, `kVK_ANSI_0 = 0x1D`, `kVK_LeftArrow = 0x7B`,
    etc.).
  - Because `CGKeyCode` is hardware-positional and independent of Shift,
    `Primary+Digit1..0` and `Primary+Shift+Digit1..0` work identically on US,
    French AZERTY, German QWERTZ, Colemak, and Dvorak with zero shifted-symbol
    mapping!
- **Mnemonic letters (`KeyA..KeyZ`) & Punctuation**:
  - Because `CGEventTap` reports physical hardware `CGKeyCode` (unlike Win32
    `vkCode` or XKB keysyms), hardcoded US constants (`KEY_M = 0x2E` in
    `crates/tiler-macos/src/input_policy.rs:61`) map to the wrong letter on
    AZERTY/QWERTZ/Colemak/Dvorak.
  - **Off-callback layout lookup** (isolated inside `crates/tiler-macos/src/ffi/`
    so the rest of `tiler-macos` stays `#![forbid(unsafe_code)]`):
    1. Call `TISCopyCurrentKeyboardLayoutInputSource()`; if its
       `kTISPropertyUnicodeKeyLayoutData` is null (e.g., CJK IME), fall back to
       `TISCopyCurrentASCIICapableKeyboardLayoutInputSource()`.
    2. For each physical ANSI keycode in `0x00..=0x32`, call `UCKeyTranslate`
       with `kUCKeyActionDisplay`, `modifierKeyState = 0`, `LMGetKbdType()`,
       and `kUCKeyTranslateNoDeadKeysBit` to obtain the base Unicode character.
    3. Populate `[Option<u16>; 26]` for `'a'..='z'` (falling back to ANSI US
       `kVK_ANSI_*` for any non-Latin layout that produces no ASCII letter).
    4. Compile the `TapChordSpec` table using that lookup. The `CGEventTap`
       callback itself performs **zero** CoreFoundation/TIS/allocation calls.
  - **0.1 vs post-0.1 boundary (`DA.4`)**: The ~60-LOC static startup build of
    the `TIS`/`UCKeyTranslate` letter table ships in 0.1 (isolated in
    `crates/tiler-macos/src/ffi/`, zero callback overhead). Live mid-session
    refresh on `kTISNotifySelectedKeyboardInputSourceChanged` remains post-0.1
    per `D8.4`.

---

## 4. Host Conflict & Preimage Interface

`omnitiler-settings` (`crates/tiler-settings-ui/`) interacts with all 4 OSes
through one typed safe-Rust interface in `crates/tiler-settings/src/shortcuts_backend.rs`.
No platform-specific conflict logic or raw D-Bus/GSettings/SkyLight/Win32 code
leaks into `tiler-core` or `tiler-settings-ui`.

### 4.1 Core Interface Types

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutHostCapabilities {
    pub supported_actions: BTreeSet<ActionId>,
    /// Supported actions with no inherited profile bindings.
    pub default_unbound_actions: BTreeSet<ActionId>,
    /// Allowed PrimaryModifierRole values from the backend.
    pub allowed_primary_roles: Vec<PrimaryModifierRole>,
    pub default_primary_role: PrimaryModifierRole,
    /// True if overriding host shortcuts requires explicit Apply/Confirm
    /// (KDE KGlobalAccel, GNOME GSettings, macOS SkyLight Desktop-N).
    pub requires_explicit_host_apply: bool,
    /// True if live OS conflict discovery is available (KDE/GNOME live;
    /// Windows static + async Xbox probe; macOS static).
    pub supports_live_conflict_probe: bool,
    /// True if backend has reversible host mutations to restore on uninstall.
    pub supports_uninstall_restore: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictSeverity {
    /// Can be cleanly overridden (non-destructively or via reversible preimage).
    Overrideable,
    /// Overriding relocates the host holder to a known safe target
    /// (KDE ksmserver "Lock Session": Meta+L -> Meta+Esc).
    Relocatable,
    /// Positive live proof of incomplete interception containment
    /// (Windows Xbox Game Bar Win+G / Xbox mode Win+F11 only; positive-only rule).
    IncompleteContainment,
    /// OS-reserved lock chord requiring explicit opt-in (Windows unshifted Win+L).
    UninterceptableOptIn,
    /// Cannot be safely cleared (e.g. KDE .desktop default-only claimant or
    /// unauthorized foreign holder on Lock Session's Meta+Esc target).
    Blocker,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostConflict {
    pub action: ActionId,
    pub chord: Chord,
    pub severity: ConflictSeverity,
    /// Plain-English holder name ("KDE Lock Session", "Windows Snap",
    /// "Xbox Game Bar", "GNOME Message Tray", "macOS Mission Control").
    pub holder_label: String,
    /// Plain-English explanation of what Override does.
    pub consequence: String,
    /// Optional approved safe fallback chord (e.g. Win+Ctrl+G on Windows).
    pub safe_fallback: Option<Chord>,
    /// Optional OS Settings deep-link (Windows Game Bar / Gaming Settings).
    pub settings_uri: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictReport {
    pub conflicts: Vec<HostConflict>,
    /// True if live host query succeeded; false reports "unavailable" honestly
    /// without falsely claiming conflict-free (KDE/Windows/macOS parity).
    pub probe_complete: bool,
    pub unavailable_reason: Option<String>,
    /// Count of host shortcuts currently overridden in our durable preimage store.
    pub active_host_overrides: usize,
}
```

### 4.2 Reversible Plan / Apply / Restore Contract

```rust
/// Opaque preflight snapshot token proving live host state has not drifted
/// between preview and execution (KDE owner+UID+liveImages, macOS SPI readback,
/// GNOME hash of target GSettings keys).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotToken(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostMutationKind {
    /// Clear specific conflicting chord(s) from a foreign host action.
    ClearForeign {
        holder_id: String,
        holder_label: String,
        removed_chords: Vec<String>,
        remaining_chords: Vec<String>,
    },
    /// Relocate a host action (KDE Lock Session Meta+L -> Meta+Esc).
    RelocateForeign {
        holder_id: String,
        holder_label: String,
        from_chords: Vec<String>,
        to_chords: Vec<String>,
        displaced_authorized_label: Option<String>,
    },
    /// Enable a native host hotkey needed by OmniTiler (macOS Desktop-N SPI).
    EnableNativeHolder {
        holder_id: String,
        holder_label: String,
        chord_display: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyPlan {
    pub token: SnapshotToken,
    pub target: ResolvedKeymap,
    pub host_mutations: Vec<HostMutationKind>,
    pub blockers: Vec<HostConflict>,
    /// True whenever host_mutations is non-empty (UI shows explicit preview
    /// drawer/dialog before calling execute_apply; zero modal popups when false).
    pub requires_confirmation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestorePlan {
    pub token: SnapshotToken,
    /// Exact human-readable rows that will be restored from durable preimages.
    pub entries: Vec<RestoreEntryPreview>,
    /// Entries skipped because the user later edited them externally.
    pub preserved_external_edits: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub applied_actions: usize,
    pub host_writes: usize,
    /// Single-line user summary (capped at 240 chars on error; full detail logged).
    pub summary: String,
}

pub trait ShortcutHostBackend: Send + Sync {
    fn capabilities(&self) -> ShortcutHostCapabilities;
    fn load_current(&self) -> Result<ShortcutConfigState, ShortcutBackendError>;
    fn probe_conflicts(&self, resolved: &ResolvedKeymap) -> Result<ConflictReport, ShortcutBackendError>;
    /// Pure read-only preflight; zero host writes.
    fn plan_apply(&self, state: &ShortcutConfigState) -> Result<ApplyPlan, ShortcutBackendError>;
    /// Revalidates plan.token, persists preimage BEFORE first host mutation,
    /// and commits atomically/boundedly. Stale token -> Err(StaleSnapshot), 0 writes.
    fn execute_apply(&self, plan: &ApplyPlan) -> Result<ApplyOutcome, ShortcutBackendError>;
    /// Pure read-only restore preview from durable preimage store.
    fn plan_restore(&self) -> Result<RestorePlan, ShortcutBackendError>;
    /// Conditionally restores owned preimages (preserving external edits).
    fn execute_restore(&self, plan: &RestorePlan) -> Result<ApplyOutcome, ShortcutBackendError>;
    /// Idempotent uninstall / 1-click "Restore OS defaults before uninstall" (D8.4).
    fn restore_all_for_uninstall(&self) -> Result<ApplyOutcome, ShortcutBackendError>;
}
```

### 4.3 Per-Host Implementation of Preimages & Uninstall Revert (`D8.4`)

| Host | Live Mutation Mechanism | Durable Preimage Store | Stale-Snapshot & External-Edit Safety | Automatic / 1-Click Uninstall Revert (`D8.4`) |
| --- | --- | --- | --- | --- |
| **KDE (`zbus`)** | `org.kde.KGlobalAccel` `setShortcutKeys` + `setForeignShortcutKeys` (`D6.4`, minimal chord-level stripping from multi-sequence actions), plus `kwinrc [Windows]` ElectricBorder keys in `System`. | Shared safe-Rust `ShortcutPreimageLedger` (`crates/tiler-settings/`, `GN2`) recording first-touch original foreign `(component, action)` sequences, Lock Session relocation, and ElectricBorder values BEFORE first write (one-time fallback for legacy `shortcut-clearedrc`). | Re-checks `org.kde.kglobalaccel` D-Bus unique owner, UID, and full `liveImages` before any write; drift refuses with zero writes. Conditional restore restores recorded user preimages only when live state still equals `applied` (preserving later user edits), retaining entries on partial failure. | `omnitiler restore --all` CLI + 1-click **"Restore OS defaults before uninstall"** button in `Settings -> System` (reverts KGlobalAccel overrides + ElectricBorder overrides). |
| **GNOME** | Extension `Main.wm.addKeybinding` on OmniTiler GSettings only (zero foreign GSettings writes in TS); host conflict clearing in `linux_gnome.rs` strips only colliding chords from target GNOME GSettings keys (`org.gnome.{mutter,desktop.wm,shell}.keybindings`, `media-keys`). | Shared safe-Rust `ShortcutPreimageLedger` (`crates/tiler-settings/`, `GN2`; `$XDG_CONFIG_HOME/omnitiler/gnome-shortcut-preimage.json`, distinct from `tiler-broker`'s `$XDG_RUNTIME_DIR` per-window `native_preimage_store.rs`) recording `(schema, key, preimage_strv, applied_strv)` BEFORE first mutation, never overwriting first-observed preimage. | Conditional restore: restores `preimage_strv` only when live value still equals `applied_strv`; external user edits are preserved and reported. | **Automatic on extension `disable()`** (when `!Main.sessionMode.isLocked`) via broker `RestoreShortcutPreimage` RPC + automatic login-time orphan restore-if-disabled check + `omnitiler restore --all` + 1-click **"Restore OS defaults before uninstall"** button in `Settings -> System`. |
| **Windows** | `WH_KEYBOARD_LL` hook intercepts chords non-destructively (zero registry/shortcut writes!). Only mouse Snap prevention uses session-only `SPI_SETWINARRANGING`. | Session preimage for `SPI_SETWINARRANGING` coupled inside `session-<N>/ledger.json` (atomically recovered with hidden windows; restored by `omnitiler restore --all` even when no daemon is running). Settings JSON v2 has atomic temp-write + backup on corrupt/manual reset. | Daemon stop immediately unhooks `WH_KEYBOARD_LL` (100% OS shortcuts return instantly) and conditionally restores `SPI_SETWINARRANGING`. | **Automatic in Inno Setup `[UninstallRun]`** (`omnitiler stop` + `omnitiler restore --all`) + 1-click button in `Settings -> System`. |
| **macOS** | `CGEventTap` intercepts chords non-destructively (zero plist writes!). Only Desktop 1-9 native enable uses SkyLight SPI (`desktop_shortcuts.rs`). | Existing `DesktopPreimageFile` v1 (`desktop_shortcuts.rs:286-290`, migrating onto shared `ShortcutPreimageLedger` `GN2` when touched), published atomically BEFORE first SPI write, never overwritten on resume. | Re-reads live SPI `(enabled, keycode, modifiers)` before Revert; restores `preimage.enabled` only if current entry still equals `applied` (preserving external edits). | `omnitiler restore --all` CLI + 1-click **"Restore OS defaults before uninstall"** button in `Settings -> System` (reverts SkyLight Desktop-N preimages; stopping daemon immediately drops `CGEventTap`). |

### 4.4 Explicit Save Boundary Preserved (`D6.2`)

- Editing ordinary OmniTiler settings (gaps, borders, workspace mode, apps)
  NEVER invokes `ShortcutHostBackend::execute_apply` or mutates host OS
  shortcuts.
- Changing a non-conflicting OmniTiler chord on Windows/macOS (non-destructive
  hook/tap) live-applies immediately via JSON v2 hot-reload with a quiet inline
  `"Saved"` indicator.
- Changing any chord or switching profile/conflict mode when
  `plan.requires_confirmation == true` (any KDE/GNOME foreign holder mutation,
  KDE Lock Session relocation, or macOS Desktop-N SPI enable) stages the diff
  and presents the structured inline preview bar (`[Review & Apply]` /
  `[Discard]`) before committing. Startup and installation never mutate host
  shortcuts.

---

## 5. Approved Decisions (2026-12-02)

All Deep-Dive A product decisions are resolved and approved for Wave 1
implementation of the shared shortcuts catalog:

- **`DA.1` -- Authentic `Hyprland v0.56.2` (`Focus*` vs `ToggleOrientation`)**:
  Bind `Focus*` to `Primary+Arrows` only, `Move*` to `Primary+Shift+Arrows`,
  `Resize` to `Primary+Alt(+Shift)+Arrows`, and `ToggleOrientation` to
  `Primary+J` (matching upstream `Hyprland v0.56.2 example/hyprland.lua:265,268-271`
  with zero `Primary+J` collision).
- **`DA.2` -- `ShortcutProfile::Sway` (`"sway"`) naming and scope**:
  Rename `ShortcutProfile::I3Sway` to `ShortcutProfile::Sway` (display name
  `Sway`, token `"sway"`, Vim `HJKL` + Arrows per `sway 1.12 config.in:12-15`).
  Users migrating from `i3` (`J/K/L/;`) remain fully supported through
  per-action custom rebinding; a separate `i3` preset can be added later if
  demand warrants.
- **`DA.3` -- Windows `KeepOs` (`Compatible`) `+Ctrl` fallbacks and OS-reserved warnings**:
  Under Windows `KeepOs`, automatically map Windows-conflicting Hyprland and
  Sway chords to unused `+Ctrl` fallbacks (`Win+Ctrl+V`, `Win+Ctrl+F`,
  `Win+Ctrl+E`, `Win+Ctrl+Q`, `Win+Ctrl+Shift+Space`) alongside the existing
  Xbox fallbacks (`Win+Ctrl+G`, `Win+Ctrl+F11`), never substituting
  Windows-reserved `Win+Ctrl+Left/Right/D`. Display a clear warning on the
  Keybindings `Override OS` toggle and inline on OS-locked rows (such as
  `Win+L`) explaining that Windows reserves certain chords that cannot be
  overridden.
- **`DA.4` -- macOS startup `TIS`/`UCKeyTranslate` letter lookup in 0.1**:
  Include the ~60-LOC off-callback `TISCopyCurrentKeyboardLayoutInputSource` +
  `UCKeyTranslate` static letter lookup table at macOS event-tap startup in 0.1
  (isolated inside `crates/tiler-macos/src/ffi/`, zero callback overhead). Live
  mid-session reload on `kTISNotifySelectedKeyboardInputSourceChanged` stays
  post-0.1 per `D8.4`.
  - Native ABI smoke: the signed, fixture-scoped product logged
    `keyboard-layout source=current-layout` after the `UCKeyTranslate` length
    fix, without changing input sources. The fixture proved clean teardown
    and a return to Desktop 1.
