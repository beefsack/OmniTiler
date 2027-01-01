// GNOME shortcut mechanics: per-action GSettings `as` keys bound
// through a structural seam matching `Main.wm` add/remove, with
// truthful registration reporting. This module never writes foreign
// (Mutter/Shell) GSettings; conflict reconciliation against stock
// bindings belongs to the Rust backend (M4), and a chord Mutter
// refuses is reported, never papered over.
//
// Native interface evidence (GNOME 48+):
// - `Main.wm.addKeybinding(name, settings, flags, actionMode, handler)`
//   returns a `Meta.KeyBindingAction` id, `NONE` on refusal, and
//   `Main.wm.removeKeybinding(name)` removes it (PaperWM
//   `keybindings.js` enable/disable paths). The `settings` object is
//   the extension's own keybindings settings and `name` is the
//   schema key Mutter reads the `as` strv from (Meta-51.gir
//   `Display.add_keybinding`: each string is "<Control>a" or
//   "<Shift><Alt>F1"; empty list / [""] / ["disabled"] disables).
// - Handler shape on 48+: `(display, window, event, binding)`; this
//   binder ignores every argument (no local window sampling).
//
// Collision safety: Mutter's add-keybinding path only registers the
// name/settings pair and is not collision-safe, while
// `meta_display_grab_accelerator` (core/keybindings.c) atomically
// parses, resolves and checks a chord against existing bindings,
// returning NONE on conflict. Registration therefore walks actions
// in catalogue order, probing every chord with a synchronous grab
// on `global.display` and retaining a successful action's probes
// until the pass ends, so aliases resolving to the same native
// keycode also conflict even though Mutter's deferred key-table
// reload has not loaded the just-registered action yet (releasing
// a registered winner's probes and probing a duplicate in the same
// pass could falsely succeed). Normalized claims therefore
// represent only registered actions or candidates pending within
// the pass: a candidate whose add returns NONE/throws releases its
// claims and probes at once, so a later duplicate in the same pass
// can still bind, which is safe because the failed action never
// entered the deferred reload. Probes are released in the same
// JS turn. Release outcomes follow pinned Mutter semantics
// (48.0/51.1): true means released and false for a valid non-NONE
// id means no external grab exists, so nothing is held. A throw
// or non-boolean from the seam is unknown instead: the exact id
// is retained in this binder's registry (below), fresh claims
// on its chord are refused, and release is reattempted with
// bounded tries on the bind/pause/dispose lifecycle, warning
// once per id; a persistent unknown is never claimed forcibly
// reversible, and the registry itself is cleared unconditionally
// on dispose (GN5: zero state surviving disable). A conflict
// refuses the WHOLE action (addKeybinding reads the
// original native strv, so partial registration requires
// rewriting settings). A non-NONE action id alone is never treated
// as the conflict test; bound requires probe pass AND id != NONE.
// Residual: a foreign binding changed dynamically AFTER registration
// is not re-probed (unproven); statuses are true at registration
// time. Own-settings `changed` handlers are connected before the
// first addKeybinding for an action, so on a settings change this
// binder removes the action synchronously before re-validating and
// re-probing, ahead of Mutter's own reload of the key.
//
// Accelerator spellings are an allowlisted grammar (below), not a
// guess at Mutter's liberal parser: generated defaults use only
// spellings evidenced in stock schema defaults (`<Super>h`,
// `<Super>Left`, `<Super>1`, `<Shift><Super>1`, `<Super>space`,
// `<Super>Tab`, `<Shift><Alt>Escape`, `<Super><Shift>Escape`,
// `<Super>Home`, `<Super>Page_Up`, `XF86Keyboard`, `Delete`,
// `equal`, `minus`, F-key names). Anything outside the allowlist
// (modifier aliases like `<Ctrl>`/`<Mod4>`, uppercase letters,
// unproven keysyms such as Return) refuses registration instead of
// being interpreted. Top-row digits are physical Digit keys
// (`<Super><Shift>1`), never US shifted symbols.
//
// Super+L (screen lock) is never bindable here: the standard
// profile projection drops it, and the binder refuses any action
// whose effective list contains it, including custom settings.
//
// Commands use the real shared v4 builders with execution-time
// `win:{currentFocus:true}` subjects (the KWin entry converts
// sampled ids to the same marker; GNOME binds have no local
// subject sampling and no local vetoes). Queueing/inline batching
// of the emitted commands is the extension entry's job; this module
// only maps a press to one `WorldCommand` via `submitCommand`.

import {
    cmdFocusDirectional,
    cmdMigrateDirectional,
    cmdMoveDirectional,
    cmdResize,
    cmdSelectNumbered,
    cmdSelectPrevious,
    cmdSelectRelative,
    cmdSelectTrailing,
    cmdSendDirectional,
    cmdSendNumbered,
    cmdSendRelative,
    cmdToggleFullscreen,
    cmdToggleMaximize,
    cmdToggleOrientation,
    cmdToggleSticky,
    implicitSource,
    type WorldCommand,
} from "../../ts/world-client/src/index";

// ---------------------------------------------------------------------------
// Command context (press-time seams supplied by the extension entry)
// ---------------------------------------------------------------------------

export interface ShortcutCommandContext {
    readonly sameAxisMove: () => "group-with-neighbor" | "swap-with-neighbor";
    readonly toggleWorkspaceTilingCommand: () => WorldCommand | null;
    readonly nextResizePress: (direction: string, mode: string) => number;
}

// Raw foreground identity plus host break epoch, read at
// callback entry before any other press-time seam. Null stamp
// (or known=false) never merges into a cut and never reproves.
export interface GnomePressStamp {
    readonly focusId: string | null;
    readonly known: boolean;
    readonly epoch: number;
}

export interface GnomeShortcutCommandEnv {
    readonly readPressStamp?: () => GnomePressStamp | null;
    readonly readSameAxisMove?: () => "group-with-neighbor" | "swap-with-neighbor";
    // Structural membership/focus signature for the resize key-repeat
    // counter (KWin parity): the entry supplies its fresh observation
    // signature; absent means direction/mode-only counting.
    readonly readResizeSignature?: () => string | null;
    // Current workspace-tiling toggle command (explicit when a
    // window is focused, implicit active arm when positively no
    // window is). Null (or missing env) refuses the press.
    readonly toggleWorkspaceTilingCommand?: () => WorldCommand | null;
}

// Protocol u32 bound for the resize key-repeat index (mirrors the
// Rust `press_index: u32` gate and the KWin counter).
export const GNOME_RESIZE_PRESS_MAX = 4294967295;

type Direction = "left" | "down" | "up" | "right";

const DIRECTIONS_META: ReadonlyArray<{ readonly direction: Direction; readonly key: string; readonly arrow: string }> = [
    { direction: "left", key: "H", arrow: "Left" },
    { direction: "down", key: "J", arrow: "Down" },
    { direction: "up", key: "K", arrow: "Up" },
    { direction: "right", key: "L", arrow: "Right" },
];

// Placeholder subject handed to the shared builders (they validate
// direction/mode/index, never the win string) and immediately
// converted to the execution-time marker below; it never reaches
// the wire.
const CURRENT_FOCUS_PLACEHOLDER = "currentFocus";

function currentFocus(command: WorldCommand): WorldCommand {
    const rec = command as unknown as Record<string, unknown>;
    if (typeof rec["win"] === "string" && rec["win"] !== "") {
        return { ...(command as object), win: { currentFocus: true } } as WorldCommand;
    }
    return command;
}

function focusCommand(direction: Direction): WorldCommand | null {
    const cmd = cmdFocusDirectional(CURRENT_FOCUS_PLACEHOLDER, direction);
    return cmd === null ? null : currentFocus(cmd);
}

function moveCommand(ctx: ShortcutCommandContext, direction: Direction): WorldCommand | null {
    const cmd = cmdMoveDirectional(CURRENT_FOCUS_PLACEHOLDER, direction, ctx.sameAxisMove());
    return cmd === null ? null : currentFocus(cmd);
}

function resizeCommand(ctx: ShortcutCommandContext, direction: Direction, mode: "inwards" | "outwards"): WorldCommand | null {
    const cmd = cmdResize(CURRENT_FOCUS_PLACEHOLDER, direction, mode, ctx.nextResizePress(direction, mode));
    return cmd === null ? null : currentFocus(cmd);
}

function sendNumberedCommand(index: number, follow: boolean): WorldCommand | null {
    const cmd = cmdSendNumbered(CURRENT_FOCUS_PLACEHOLDER, implicitSource("home-then-action"), index, follow);
    return cmd === null ? null : currentFocus(cmd);
}

function sendRelativeCommand(delta: -1 | 1, follow: boolean): WorldCommand | null {
    const cmd = cmdSendRelative(CURRENT_FOCUS_PLACEHOLDER, implicitSource("home-then-action"), delta, follow);
    return cmd === null ? null : currentFocus(cmd);
}

function sendDirectionalCommand(direction: Direction, follow: boolean): WorldCommand | null {
    const cmd = cmdSendDirectional(CURRENT_FOCUS_PLACEHOLDER, direction, follow);
    return cmd === null ? null : currentFocus(cmd);
}

// ---------------------------------------------------------------------------
// Catalog: the 71 GNOME-supported actions (73 shared logical actions
// minus the host-gated launchers, unsupported on GNOME in 0.1 per
// the Rust host capability contract). Canonical chords are the
// standard approved profile defaults (Cosmic, the shared default
// profile in tiler-core profiles.rs / schema_v2), projected below.
// ---------------------------------------------------------------------------

export interface GnomeShortcutCatalogEntry {
    readonly token: string;
    readonly label: string;
    readonly advanced: boolean;
    readonly repeatable: boolean;
    readonly canonicalChords: readonly string[];
    readonly defaultAccelerators: readonly string[];
}

interface CatalogEntry extends GnomeShortcutCatalogEntry {
    readonly command: (ctx: ShortcutCommandContext) => WorldCommand | null;
}

function buildCatalog(): readonly CatalogEntry[] {
    const entries: CatalogEntry[] = [];
    const push = (
        token: string,
        label: string,
        canonicalChords: readonly string[],
        command: (ctx: ShortcutCommandContext) => WorldCommand | null,
        advanced = false,
        repeatable = false,
    ): void => {
        entries.push({
            token,
            label,
            advanced,
            repeatable,
            canonicalChords,
            defaultAccelerators: defaultAcceleratorsFor(canonicalChords),
            command,
        });
    };

    for (const { direction: d, key, arrow } of DIRECTIONS_META) {
        push(`focus-${d}`, `Focus ${d}`, [`Primary+${key}`, `Primary+${arrow}`], () => focusCommand(d));
    }
    for (const { direction: d, key, arrow } of DIRECTIONS_META) {
        push(`move-${d}`, `Move window ${d}`, [`Primary+Shift+${key}`, `Primary+Shift+${arrow}`], (ctx) => moveCommand(ctx, d));
    }
    for (const { direction: d, key, arrow } of DIRECTIONS_META) {
        push(`resize-grow-${d}`, `Grow ${d} edge`, [`Primary+Alt+${key}`, `Primary+Alt+${arrow}`], (ctx) => resizeCommand(ctx, d, "outwards"), false, true);
    }
    for (const { direction: d, key, arrow } of DIRECTIONS_META) {
        push(`resize-shrink-${d}`, `Shrink ${d} edge`, [`Primary+Alt+Shift+${key}`, `Primary+Alt+Shift+${arrow}`], (ctx) => resizeCommand(ctx, d, "inwards"), false, true);
    }

    push("toggle-float", "Toggle floating", ["Primary+G"], () => {
        // No shared builder exists for toggle-float; the typed
        // literal matches the v4 decoder's implicit arm exactly
        // (currentFocus subject, rect null = core-chosen geometry,
        // the same conversion the KWin entry applies).
        const cmd: WorldCommand = { op: "toggle-float", win: { currentFocus: true }, rect: null };
        return cmd;
    });
    push("toggle-sticky", "Toggle sticky", ["Primary+Shift+G"], () => currentFocus(cmdToggleSticky(CURRENT_FOCUS_PLACEHOLDER)));
    push("toggle-maximize", "Toggle maximize", ["Primary+M"], () => currentFocus(cmdToggleMaximize(CURRENT_FOCUS_PLACEHOLDER)));
    push("toggle-fullscreen", "Toggle fullscreen", ["Primary+F11"], () => currentFocus(cmdToggleFullscreen(CURRENT_FOCUS_PLACEHOLDER)));
    push("toggle-orientation", "Toggle split orientation", ["Primary+O"], () => currentFocus(cmdToggleOrientation(CURRENT_FOCUS_PLACEHOLDER)));
    push("toggle-workspace-tiling", "Toggle workspace tiling", ["Primary+Y"], (ctx) => {
        return ctx.toggleWorkspaceTilingCommand();
    });

    for (let index = 1; index <= 9; index += 1) {
        push(`workspace-select-${index}`, `Switch to workspace ${index}`, [`Primary+${index}`], () => cmdSelectNumbered(null, index));
    }
    push("workspace-select-0", "Switch to trailing workspace", ["Primary+0"], () => cmdSelectTrailing(null));
    for (let index = 1; index <= 9; index += 1) {
        push(`workspace-send-${index}`, `Send to workspace ${index}`, [`Primary+Shift+${index}`], () => sendNumberedCommand(index, true));
    }
    push("workspace-send-0", "Send to trailing workspace", ["Primary+Shift+0"], () => sendNumberedCommand(0, true));
    push("workspace-previous", "Switch to previous workspace", ["Primary+Ctrl+Tab"], () => cmdSelectPrevious(null));
    push(
        "workspace-select-prev",
        "Select previous workspace",
        ["Primary+Ctrl+H", "Primary+Ctrl+K", "Primary+Ctrl+Left", "Primary+Ctrl+Up"],
        () => cmdSelectRelative(null, -1),
    );
    push(
        "workspace-select-next",
        "Select next workspace",
        ["Primary+Ctrl+J", "Primary+Ctrl+L", "Primary+Ctrl+Down", "Primary+Ctrl+Right"],
        () => cmdSelectRelative(null, 1),
    );
    push(
        "workspace-send-prev",
        "Send to previous workspace",
        ["Primary+Ctrl+Shift+H", "Primary+Ctrl+Shift+K", "Primary+Ctrl+Shift+Left", "Primary+Ctrl+Shift+Up"],
        () => sendRelativeCommand(-1, true),
    );
    push(
        "workspace-send-next",
        "Send to next workspace",
        ["Primary+Ctrl+Shift+J", "Primary+Ctrl+Shift+L", "Primary+Ctrl+Shift+Down", "Primary+Ctrl+Shift+Right"],
        () => sendRelativeCommand(1, true),
    );

    for (let index = 1; index <= 9; index += 1) {
        push(`workspace-stay-${index}`, `Send to workspace ${index} and stay`, [], () => sendNumberedCommand(index, false), true);
    }
    push("workspace-stay-0", "Send to trailing workspace and stay", [], () => sendNumberedCommand(0, false), true);
    push("workspace-stay-prev", "Send to previous workspace and stay", [], () => sendRelativeCommand(-1, false), true);
    push("workspace-stay-next", "Send to next workspace and stay", [], () => sendRelativeCommand(1, false), true);

    for (const { direction: d, key, arrow } of DIRECTIONS_META) {
        push(`send-output-${d}`, `Send to ${d} output`, [`Primary+Ctrl+Alt+${key}`, `Primary+Ctrl+Alt+${arrow}`], () => sendDirectionalCommand(d, true));
    }
    for (const { direction: d } of DIRECTIONS_META) {
        push(`send-output-${d}-stay`, `Send to ${d} output and stay`, [], () => sendDirectionalCommand(d, false), true);
    }
    for (const { direction: d } of DIRECTIONS_META) {
        push(`migrate-workspace-${d}`, `Migrate workspace ${d}`, [], () => cmdMigrateDirectional(d), true);
    }

    return entries;
}

// ---------------------------------------------------------------------------
// Canonical chord -> Mutter accelerator projection. Supports only
// evidenced spellings (see header); unsupported/unproven keys
// project to null so they stay unbound rather than guessed.
// ---------------------------------------------------------------------------

const MUTTER_MODIFIER_ORDER = ["Super", "Control", "Alt", "Shift"] as const;

// Digit row keys are physical positions, never layout keysyms:
// Mutter resolves keysym accelerators through the active keymap
// (src/core/keybindings.c), so a "<Super>2" spelling follows the
// user's layout instead of the Digit2 key. The raw "0xNN" spelling
// is accepted by meta-accel-parse as a combo keycode, which
// bypasses layout resolution entirely. Values are evdev+8 XKB
// keycodes: linux KEY_1..KEY_9,KEY_0 are 2..11, plus 8 gives
// 0x0a..0x13.
export const GNOME_RAW_DIGIT_KEYCODES: Readonly<Record<string, string>> = {
    "1": "0x0a",
    "2": "0x0b",
    "3": "0x0c",
    "4": "0x0d",
    "5": "0x0e",
    "6": "0x0f",
    "7": "0x10",
    "8": "0x11",
    "9": "0x12",
    "0": "0x13",
};

const RAW_DIGIT_KEYCODE_SET: ReadonlySet<string> = new Set(Object.values(GNOME_RAW_DIGIT_KEYCODES));

function mutterKeyForCanonicalToken(token: string): string | null {
    const rawDigit = GNOME_RAW_DIGIT_KEYCODES[token];
    if (rawDigit !== undefined) {
        return rawDigit;
    }
    if (/^[A-Za-z]$/.test(token)) {
        return token.toLowerCase();
    }
    // Canonical key tokens (tiler-core KeyCode tokens): arrows are
    // "Left"/"Down"/"Up"/"Right", digits/shifted symbols never appear.
    switch (token) {
        case "Left":
            return "Left";
        case "Down":
            return "Down";
        case "Up":
            return "Up";
        case "Right":
            return "Right";
        case "Home":
            return "Home";
        case "End":
            return "End";
        case "PageUp":
            return "Page_Up";
        case "PageDown":
            return "Page_Down";
        case "Tab":
            return "Tab";
        case "Space":
            return "space";
        case "Escape":
            return "Escape";
        case "Delete":
            return "Delete";
        case "Minus":
            return "minus";
        case "Equal":
            return "equal";
        default:
            break;
    }
    if (/^F(?:[1-9]|1[0-9]|2[0-4])$/.test(token)) {
        return token;
    }
    return null;
}

export function gnomeAcceleratorForCanonicalChord(chord: string): string | null {
    const parts = chord.split("+").map((part) => part.trim());
    if (parts.length === 0 || parts.some((part) => part === "")) {
        return null;
    }
    const keyToken = parts[parts.length - 1] as string;
    const modifiers = new Set<string>();
    for (const part of parts.slice(0, -1)) {
        const lower = part.toLowerCase();
        const canonical =
            lower === "primary" ? "Super" : lower === "ctrl" ? "Control" : lower === "alt" ? "Alt" : lower === "shift" ? "Shift" : null;
        if (canonical === null || modifiers.has(canonical)) {
            return null;
        }
        modifiers.add(canonical);
    }
    const key = mutterKeyForCanonicalToken(keyToken);
    if (key === null) {
        return null;
    }
    // Mirror the portable-chord invariant: non-function keys need
    // Primary, Ctrl or Alt (a bare or Shift-only letter would
    // swallow ordinary typing).
    const isFunctionKey = /^F(?:[1-9]|1[0-9]|2[0-4])$/.test(keyToken);
    if (!isFunctionKey && !modifiers.has("Super") && !modifiers.has("Control") && !modifiers.has("Alt")) {
        return null;
    }
    const prefix = MUTTER_MODIFIER_ORDER.filter((mod) => modifiers.has(mod)).map((mod) => `<${mod}>`).join("");
    return `${prefix}${key}`;
}

// ---------------------------------------------------------------------------
// Allowlisted native grammar for settings strings. Exact-case
// modifiers Super/Control/Alt/Shift only (aliases such as <Ctrl>,
// <Ctl>, <Mod4> refuse), at least one modifier, and a key token
// from the evidenced set. This is the registration control that
// makes alias-spelled Super+L impossible to take: anything the
// binder cannot interpret exactly never reaches Mutter.
// ---------------------------------------------------------------------------

export interface AllowlistedAccelerator {
    readonly modifiers: readonly string[];
    readonly key: string;
    readonly normalized: string;
}

const ALLOWLIST_MODIFIERS: ReadonlySet<string> = new Set(MUTTER_MODIFIER_ORDER);
const NAMED_KEYS: ReadonlySet<string> = new Set([
    "Left",
    "Right",
    "Up",
    "Down",
    "Home",
    "End",
    "Page_Up",
    "Page_Down",
    "KP_Prior",
    "KP_Next",
    "Tab",
    "space",
    "Escape",
    "Delete",
    "Print",
    "Return",
    "BackSpace",
    "Insert",
    "KP_Decimal",
    "KP_Enter",
    "Above_Tab",
    "equal",
    "minus",
]);

function isAllowlistedKey(key: string): boolean {
    if (/^[a-z]$/.test(key)) {
        return true;
    }
    // Digits are physical-only: the raw keycode spellings above are
    // the sole digit-row forms (a "<Super>2" keysym spelling would
    // be layout-dependent and cross-alias the physical key).
    if (RAW_DIGIT_KEYCODE_SET.has(key)) {
        return true;
    }
    if (NAMED_KEYS.has(key)) {
        return true;
    }
    if (/^KP_[0-9]$/.test(key)) {
        return true;
    }
    if (/^F(?:[1-9]|[12][0-9]|3[0-5])$/.test(key)) {
        return true;
    }
    return /^XF86[A-Za-z0-9_]+$/.test(key);
}

export function parseAllowlistedAccelerator(text: string): AllowlistedAccelerator | null {
    if (typeof text !== "string" || text === "" || text !== text.trim()) {
        return null;
    }
    const modifiers: string[] = [];
    let index = 0;
    while (text.startsWith("<", index)) {
        const end = text.indexOf(">", index);
        if (end < 0) {
            return null;
        }
        const name = text.slice(index + 1, end);
        if (!ALLOWLIST_MODIFIERS.has(name) || modifiers.includes(name)) {
            return null;
        }
        modifiers.push(name);
        index = end + 1;
    }
    if (modifiers.length === 0) {
        return null;
    }
    const key = text.slice(index);
    if (key === "" || key.includes("<") || key.includes(">") || key.includes(" ") || key.includes("+")) {
        return null;
    }
    if (!isAllowlistedKey(key)) {
        return null;
    }
    const ordered = MUTTER_MODIFIER_ORDER.filter((mod) => modifiers.includes(mod));
    return {
        modifiers: ordered,
        key,
        normalized: `${ordered.map((mod) => `<${mod}>`).join("")}${key}`,
    };
}

function isProtectedSuperL(parsed: AllowlistedAccelerator): boolean {
    return parsed.modifiers.length === 1 && parsed.modifiers[0] === "Super" && parsed.key === "l";
}

function defaultAcceleratorsFor(canonicalChords: readonly string[]): readonly string[] {
    const out: string[] = [];
    for (const chord of canonicalChords) {
        const accelerator = gnomeAcceleratorForCanonicalChord(chord);
        if (accelerator === null || out.includes(accelerator)) {
            continue;
        }
        const parsed = parseAllowlistedAccelerator(accelerator);
        // The standard profile never seeds the lock chord:
        // <Super>l (focus-right's letter sibling) is dropped here
        // and refused again at registration time.
        if (parsed !== null && isProtectedSuperL(parsed)) {
            continue;
        }
        out.push(accelerator);
    }
    return out;
}

// Built after the projection/allowlist helpers above are initialised.
const CATALOG: readonly CatalogEntry[] = buildCatalog();

export const GNOME_SHORTCUT_CATALOG: readonly GnomeShortcutCatalogEntry[] = CATALOG.map((entry) => ({
    token: entry.token,
    label: entry.label,
    advanced: entry.advanced,
    repeatable: entry.repeatable,
    canonicalChords: entry.canonicalChords,
    defaultAccelerators: entry.defaultAccelerators,
}));

export const GNOME_SHORTCUT_TOKENS: readonly string[] = CATALOG.map((entry) => entry.token);

// Own-schema GSettings key for an action token. `Main.wm.addKeybinding`
// uses its name argument both as the GSettings key and as the key in
// Mutter's single process-wide keybinding table, so a bare token
// (e.g. `toggle-fullscreen`) collides with Mutter's built-in and
// never binds. The `omnitiler-` prefix keeps every own key out of
// that table; the token itself stays the logical action name in
// reports, logs and commands.
export function gnomeShortcutKeyForToken(token: string): string {
    return `omnitiler-${token}`;
}

// ---------------------------------------------------------------------------
// Structural native seams (real shapes arrive in the integration
// unit; GI declarations land with it, not here).
// ---------------------------------------------------------------------------

export interface GnomeShortcutSettingsLike {
    get_strv(key: string): string[];
    connect?(signal: string, handler: (settings: GnomeShortcutSettingsLike, key: string) => void): number;
    disconnect?(id: number): void;
}

export interface GnomeWmKeybindingsLike {
    addKeybinding(
        name: string,
        settings: GnomeShortcutSettingsLike,
        flags: number,
        actionMode: number,
        handler: (...args: readonly unknown[]) => void,
    ): number;
    removeKeybinding(name: string): void;
}

export interface GnomeDisplayProbeLike {
    // `Meta.Display.grab_accelerator(accelerator, flags)` (the
    // entry's adapter absorbs the pre-48 one-argument shape);
    // returns the action id, NONE (0) on parse failure/conflict.
    grabAccelerator(accelerator: string, flags: number): number;
    // `Meta.Display.ungrab_accelerator(actionId)`: true when the
    // grab was released; false for a valid non-NONE id when no
    // external grab entry exists (pinned Mutter 48.0/51.1), i.e.
    // nothing is held. The entry adapter must propagate throws,
    // missing-method and non-boolean results as throws rather
    // than coercing them to false: those outcomes are unknown
    // here and the binder retains the exact id for retry.
    ungrabAccelerator(actionId: number): boolean;
}

export interface GnomeShortcutConstants {
    readonly keyBindingFlagsNone: number;
    readonly keyBindingIgnoreAutorepeat: number;
    readonly actionModeNormal: number;
    readonly keyBindingActionNone: number;
}

export type GnomeShortcutActionStatus =
    | { readonly token: string; readonly status: "bound"; readonly actionId: number }
    | { readonly token: string; readonly status: "unbound-empty" }
    | { readonly token: string; readonly status: "paused" }
    | { readonly token: string; readonly status: "refused-protected" }
    | { readonly token: string; readonly status: "refused-invalid" }
    | { readonly token: string; readonly status: "refused-duplicate"; readonly firstAction: string }
    | { readonly token: string; readonly status: "refused-conflict" }
    | { readonly token: string; readonly status: "refused-none" };

export interface GnomeShortcutBindReport {
    readonly entries: readonly GnomeShortcutActionStatus[];
}

export interface GnomeShortcutBinderOptions {
    readonly wm: GnomeWmKeybindingsLike;
    readonly settings: GnomeShortcutSettingsLike;
    readonly display: GnomeDisplayProbeLike;
    readonly constants: GnomeShortcutConstants;
    readonly submitCommand: (command: WorldCommand, token: string, stamp: GnomePressStamp | null) => boolean;
    readonly onFailed?: (token: string) => void;
    readonly onRefused?: (status: GnomeShortcutActionStatus) => void;
    // Fires once after each completed bind pass (bindAll and
    // scheduled rebinds alike), when every recorded status is
    // final for that pass. Hosts use it to refresh surfaces that
    // read the refusal record, such as the app-menu conflict row.
    readonly onBindPassComplete?: () => void;
    // Once per probe id whose release outcome stayed unknown
    // after bounded tries; without it the binder warns via
    // `console.warn` once per id.
    readonly onUngrabFailed?: (actionId: number, accelerator: string) => void;
    readonly env?: GnomeShortcutCommandEnv;
    // One-shot scheduling port for rebinds that follow a native
    // keybinding removal. Removing a native Meta prefs entry only
    // queues the prefs reload at an idle priority
    // (G_PRIORITY_DEFAULT_IDLE + 10), so an immediate re-probe can
    // falsely conflict with our own still-loaded stale entry. The
    // integration supplies a GLib idle source at a later priority
    // than that reload (no timer); the returned function cancels
    // the pending callback. Unbinding always stays synchronous;
    // only the rebind is deferred, and stale scheduled binds are
    // cancelled on pause/dispose. When absent, rebinds run
    // immediately (the false-conflict window then applies).
    readonly scheduleAfterNativeUpdate?: (callback: () => void) => () => void;
    // One-shot delayed scheduling port for conflict retries. A
    // foreign grab (e.g. gnome-settings-daemon's) can outlive the
    // deferred rebind above and release only afterwards, leaving
    // the action refused-conflict with no later signal to heal
    // it. When a bind pass ends in refused-conflict the binder
    // re-probes exactly those tokens after a delay supplied here,
    // a bounded number of times (no steady polling), cancelling
    // the pending retry on pause/dispose; a newer rebind cancels
    // the timer but carries tokens still refused-conflict (not
    // rebound by that pass) into its own chain. The returned
    // function cancels.
    // When absent, conflicts wait for the next settings signal.
    readonly scheduleConflictRetry?: (callback: () => void) => () => void;
}

// Bounded immediate cleanup: tries per probe id in one release
// pass. Lifecycle retries (bind/pause/dispose) run further
// bounded passes; there is no polling.
const PROBE_RELEASE_MAX_ATTEMPTS = 3;

// Delayed re-probes after a bind pass that ended in
// refused-conflict, per conflict chain: the initial pass plus
// at most this many scheduled retries, then the refusal stands
// until a settings signal starts a new chain.
const CONFLICT_RETRY_MAX_ATTEMPTS = 4;

// Probe grabs whose release outcome is unknown because the seam
// threw (or returned a non-boolean): the grab may or may not
// still be held, unlike Mutter's own false (see the seam note).
// Instance-scoped, keyed by exact action id: a fresh claim on a
// retained accelerator is refused while its id is unresolved
// within this binder, and dispose clears the registry
// unconditionally after its final bounded retry (GN5: zero
// state surviving disable). A still-held native grab then
// refuses the next binder's fresh probe with NONE on its own.

interface ProbeCandidate {
    readonly token: string;
    readonly probes: readonly { readonly id: number; readonly accelerator: string }[];
}

export class GnomeShortcutBinder {
    private readonly wm: GnomeWmKeybindingsLike;
    private readonly settings: GnomeShortcutSettingsLike;
    private readonly display: GnomeDisplayProbeLike;
    private readonly constants: GnomeShortcutConstants;
    private readonly submitCommand: (command: WorldCommand, token: string, stamp: GnomePressStamp | null) => boolean;
    private readonly onFailed: ((token: string) => void) | undefined;
    private readonly onRefused: GnomeShortcutBinderOptions["onRefused"];
    private readonly onBindPassComplete: GnomeShortcutBinderOptions["onBindPassComplete"];
    private readonly onUngrabFailed: GnomeShortcutBinderOptions["onUngrabFailed"];
    private readonly env: GnomeShortcutCommandEnv | undefined;
    private readonly scheduleAfterNativeUpdate: ((callback: () => void) => () => void) | undefined;
    private readonly scheduleConflictRetryPort: ((callback: () => void) => () => void) | undefined;
    private conflictRetryCancel: (() => void) | null = null;
    private conflictRetryGeneration = 0;
    private conflictRetryAttempts = 0;
    private readonly pendingRebindTokens = new Set<string>();
    private pendingRebindAll = false;
    private scheduledCancel: (() => void) | null = null;
    private scheduled = false;
    private readonly entriesByToken: ReadonlyMap<string, CatalogEntry>;
    private readonly boundIds = new Map<string, number>();
    private readonly unknownProbeReleases = new Map<number, string>();
    private readonly claimedBy = new Map<string, string>();
    private readonly lastStatus = new Map<string, GnomeShortcutActionStatus>();
    private readonly changedIds: number[] = [];
    private readonly handlers = new Map<string, (...args: readonly unknown[]) => void>();
    private readonly commandContext: ShortcutCommandContext;
    private paused = false;
    private disposed = false;
    private resizeKey = "";
    private resizeSignature: string | null = null;
    private resizeSignatureSeen = false;
    private resizeNext = 0;

    constructor(options: GnomeShortcutBinderOptions) {
        this.wm = options.wm;
        this.settings = options.settings;
        this.display = options.display;
        this.constants = options.constants;
        this.submitCommand = options.submitCommand;
        this.onFailed = options.onFailed;
        this.onRefused = options.onRefused;
        this.onBindPassComplete = options.onBindPassComplete;
        this.onUngrabFailed = options.onUngrabFailed;
        this.env = options.env;
        this.scheduleAfterNativeUpdate = options.scheduleAfterNativeUpdate;
        this.scheduleConflictRetryPort = options.scheduleConflictRetry;
        const byToken = new Map<string, CatalogEntry>();
        for (const entry of CATALOG) {
            byToken.set(entry.token, entry);
        }
        this.entriesByToken = byToken;
        this.commandContext = {
            sameAxisMove: (): "group-with-neighbor" | "swap-with-neighbor" => {
                try {
                    const value = this.env?.readSameAxisMove?.();
                    return value === "swap-with-neighbor" ? value : "group-with-neighbor";
                } catch (error) {
                    void error;
                    return "group-with-neighbor";
                }
            },
            toggleWorkspaceTilingCommand: () => {
                try {
                    const command = this.env?.toggleWorkspaceTilingCommand?.();
                    if (command === undefined || command === null) {
                        return null;
                    }
                    const rec = command as unknown as Record<string, unknown>;
                    if (rec["op"] !== "toggle-workspace-tiling") {
                        return null;
                    }
                    if ("out" in rec || "ws" in rec) {
                        if (typeof rec["out"] !== "string" || rec["out"] === ""
                            || typeof rec["ws"] !== "string" || rec["ws"] === "") {
                            return null;
                        }
                    }
                    return command;
                } catch (error) {
                    void error;
                    return null;
                }
            },
            nextResizePress: (direction: string, mode: string): number => this.nextResizePress(direction, mode),
        };
        // Connect changed handlers BEFORE any addKeybinding call for
        // these tokens (first registration connects Mutter's own
        // reload after ours), so a settings change removes the
        // registered action synchronously before re-validation.
        if (typeof this.settings.connect === "function") {
            for (const entry of CATALOG) {
                try {
                    const id = this.settings.connect(`changed::${gnomeShortcutKeyForToken(entry.token)}`, () => {
                        this.onSettingsChanged(entry.token);
                    });
                    this.changedIds.push(id);
                } catch (error) {
                    void error;
                }
            }
            // Settings Apply can free a host chord without changing any
            // shortcut key here. It writes this payload last, after every
            // host key, so its change means refused chords can be retried.
            try {
                const id = this.settings.connect("changed::shortcut-backend-state", () => {
                    this.retryConflicts();
                });
                this.changedIds.push(id);
            } catch (error) {
                void error;
            }
        }
    }

    get isPaused(): boolean {
        return this.paused;
    }

    get isDisposed(): boolean {
        return this.disposed;
    }

    bindAll(): GnomeShortcutBindReport {
        return { entries: this.bindActions(GNOME_SHORTCUT_TOKENS) };
    }

    // Synchronous unbind, deferred rebind (see the scheduling port
    // note): the returned status is the last recorded one until the
    // scheduled bind lands.
    refreshAction(token: string): GnomeShortcutActionStatus | null {
        if (!this.entriesByToken.has(token)) {
            return null;
        }
        this.unbindAction(token);
        this.scheduleRebindToken(token);
        return this.lastStatus.get(token) ?? { token, status: "refused-none" };
    }

    private scheduleRebindToken(token: string): void {
        if (this.scheduleAfterNativeUpdate === undefined) {
            this.bindActions([token]);
            return;
        }
        this.pendingRebindTokens.add(token);
        this.ensureRebindScheduled();
    }

    private scheduleRebindAll(): void {
        if (this.scheduleAfterNativeUpdate === undefined) {
            this.bindActions(GNOME_SHORTCUT_TOKENS);
            return;
        }
        this.pendingRebindAll = true;
        this.ensureRebindScheduled();
    }

    private ensureRebindScheduled(): void {
        if (this.scheduled || this.scheduleAfterNativeUpdate === undefined) {
            return;
        }
        this.scheduled = true;
        this.scheduledCancel = this.scheduleAfterNativeUpdate(() => {
            this.scheduled = false;
            this.scheduledCancel = null;
            this.runPendingRebinds();
        });
    }

    private cancelPendingRebinds(): void {
        if (this.scheduledCancel !== null) {
            try {
                this.scheduledCancel();
            } catch (error) {
                void error;
            }
            this.scheduledCancel = null;
        }
        this.scheduled = false;
        this.pendingRebindTokens.clear();
        this.pendingRebindAll = false;
    }

    private runPendingRebinds(): void {
        if (this.disposed || this.paused) {
            this.pendingRebindTokens.clear();
            this.pendingRebindAll = false;
            return;
        }
        if (this.pendingRebindAll) {
            this.pendingRebindAll = false;
            this.pendingRebindTokens.clear();
            this.bindActions(GNOME_SHORTCUT_TOKENS);
            return;
        }
        const tokens = [...this.pendingRebindTokens];
        this.pendingRebindTokens.clear();
        this.bindActions(tokens);
    }

    snapshotReport(): GnomeShortcutBindReport {
        const entries: GnomeShortcutActionStatus[] = [];
        for (const entry of CATALOG) {
            entries.push(this.lastStatus.get(entry.token) ?? { token: entry.token, status: "refused-none" });
        }
        return { entries };
    }

    // Capture-pause temporary unbind/rebind. True removes every
    // bound action; false re-runs the full bind pass (settings are
    // re-read, re-validated and re-probed, never replayed stale).
    // Losing the broker owner is also a reason to pause: the next
    // owner must prove the lease state before these bindings return.
    setCapturePaused(paused: boolean): void {
        if (this.disposed || paused === this.paused) {
            return;
        }
        this.paused = paused;
        if (paused) {
            this.cancelConflictRetry();
            this.cancelPendingRebinds();
            for (const token of [...this.boundIds.keys()]) {
                this.unbindAction(token);
            }
            for (const entry of CATALOG) {
                this.lastStatus.set(entry.token, { token: entry.token, status: "paused" });
            }
            this.retryUnknownProbes();
        } else {
            // The pause unbind queued a native prefs reload; the
            // rebind waits for the post-reload idle so probes see
            // the reloaded table, not our own stale entry.
            this.scheduleRebindAll();
        }
    }

    unbindAll(): void {
        for (const token of [...this.boundIds.keys()]) {
            this.unbindAction(token);
        }
    }

    dispose(): void {
        if (this.disposed) {
            return;
        }
        this.disposed = true;
        this.cancelConflictRetry();
        this.cancelPendingRebinds();
        if (typeof this.settings.disconnect === "function") {
            for (const id of this.changedIds) {
                try {
                    this.settings.disconnect(id);
                } catch (error) {
                    void error;
                }
            }
        }
        this.changedIds.length = 0;
        this.unbindAll();
        // Final bounded retry, then clear unconditionally: no
        // registry state survives this binder (GN5), even when a
        // release stays unknown (warned once, never claimed
        // released).
        this.retryUnknownProbes();
        this.unknownProbeReleases.clear();
    }

    private nextResizePress(direction: string, mode: string): number {
        const key = `${direction}\u0000${mode}`;
        let signature: string | null = null;
        try {
            signature = this.env?.readResizeSignature?.() ?? null;
        } catch (error) {
            void error;
            signature = null;
        }
        if (signature !== null) {
            if (this.resizeSignatureSeen && signature !== this.resizeSignature) {
                this.resizeKey = "";
                this.resizeNext = 0;
            }
            this.resizeSignature = signature;
            this.resizeSignatureSeen = true;
        }
        if (key === this.resizeKey) {
            const press = this.resizeNext;
            this.resizeNext = press >= GNOME_RESIZE_PRESS_MAX ? GNOME_RESIZE_PRESS_MAX : press + 1;
            return press;
        }
        this.resizeKey = key;
        this.resizeNext = 1;
        return 0;
    }

    private fail(token: string): void {
        try {
            this.onFailed?.(token);
        } catch (error) {
            void error;
        }
    }

    private handlerFor(token: string): (...args: readonly unknown[]) => void {
        let handler = this.handlers.get(token);
        if (handler === undefined) {
            handler = (..._args: readonly unknown[]): void => {
                this.press(token);
            };
            this.handlers.set(token, handler);
        }
        return handler;
    }

    private press(token: string): void {
        if (this.disposed || this.paused) {
            return;
        }
        const entry = this.entriesByToken.get(token);
        if (entry === undefined) {
            return;
        }
        // Stamp first, at callback entry: every later read in
        // this press (resize signature included) must not be
        // able to move the identity this press claims.
        let stamp: GnomePressStamp | null = null;
        try {
            stamp = this.env?.readPressStamp?.() ?? null;
        } catch (error) {
            void error;
            stamp = null;
        }
        let command: WorldCommand | null = null;
        try {
            command = entry.command(this.commandContext);
        } catch (error) {
            void error;
            command = null;
        }
        if (command === null) {
            this.fail(token);
            return;
        }
        let ok = false;
        try {
            ok = this.submitCommand(command, token, stamp) === true;
        } catch (error) {
            void error;
            ok = false;
        }
        if (!ok) {
            this.fail(token);
        }
    }

    private retryConflicts(): void {
        if (this.disposed || this.paused) {
            return;
        }
        for (const [token, status] of this.lastStatus) {
            if (status.status === "refused-conflict") {
                this.scheduleRebindToken(token);
            }
        }
    }

    private onSettingsChanged(token: string): void {
        if (this.disposed || this.paused) {
            return;
        }
        // Removal is synchronous (Mutter must not reload the
        // unvalidated settings against a live action); only the
        // rebind waits for the queued native prefs reload.
        this.unbindAction(token);
        this.scheduleRebindToken(token);
    }

    private unbindAction(token: string): void {
        const id = this.boundIds.get(token);
        if (id !== undefined) {
            this.boundIds.delete(token);
            try {
                this.wm.removeKeybinding(gnomeShortcutKeyForToken(token));
            } catch (error) {
                void error;
            }
        }
        for (const [chord, owner] of this.claimedBy) {
            if (owner === token) {
                this.claimedBy.delete(chord);
            }
        }
    }

    private readAccelerators(token: string): string[] | null {
        let values: unknown;
        try {
            values = this.settings.get_strv(gnomeShortcutKeyForToken(token));
        } catch (error) {
            void error;
            return null;
        }
        if (!Array.isArray(values)) {
            return null;
        }
        for (const value of values) {
            if (typeof value !== "string") {
                return null;
            }
        }
        return values as string[];
    }

    private record(status: GnomeShortcutActionStatus): GnomeShortcutActionStatus {
        this.lastStatus.set(status.token, status);
        return status;
    }

    private bindActions(tokens: readonly string[], fromConflictRetry = false): GnomeShortcutActionStatus[] {
        // A newer rebind supersedes any pending conflict retry
        // timer. Capture tokens still refused-conflict that this
        // pass does not rebound (a partial pass rebounding one
        // changed key must not drop another token's pending
        // retry); they ride into the new chain below. Tokens in
        // this pass are re-probed authoritatively.
        const rebound = new Set(tokens);
        const carriedConflictTokens = [...this.lastStatus.values()]
            .filter((status) => status.status === "refused-conflict" && !rebound.has(status.token))
            .map((status) => status.token);
        if (!fromConflictRetry) {
            this.cancelConflictRetry();
        }
        this.retryUnknownProbes();
        const retainedProbes: Array<{ readonly id: number; readonly accelerator: string }> = [];
        const statuses: GnomeShortcutActionStatus[] = [];
        try {
            for (const token of tokens) {
                const probed = this.probeAction(token);
                let status: GnomeShortcutActionStatus;
                if ("probes" in probed) {
                    const outcome = this.addAction(probed);
                    status = outcome.status;
                    if (outcome.bound) {
                        // Mutter reloads its key table later. Until then the
                        // winner's probes detect aliases its action cannot.
                        retainedProbes.push(...probed.probes);
                    }
                } else {
                    status = probed;
                }
                if (status.status.startsWith("refused-")) {
                    this.onRefused?.(status);
                }
                statuses.push(status);
            }
        } finally {
            this.releaseProbes(retainedProbes);
        }
        try {
            this.onBindPassComplete?.();
        } catch (error) {
            void error;
        }
        this.scheduleConflictRetry(statuses, carriedConflictTokens);
        return statuses;
    }

    private cancelConflictRetry(): void {
        this.conflictRetryGeneration += 1;
        this.conflictRetryAttempts = 0;
        if (this.conflictRetryCancel !== null) {
            try {
                this.conflictRetryCancel();
            } catch (error) {
                void error;
            }
            this.conflictRetryCancel = null;
        }
    }

    // Re-probe this pass's refused-conflict tokens plus any
    // carried still-outstanding ones after the port's delay,
    // bounded per chain. A pass with no outstanding conflicts
    // resets the budget; only refused-conflict heals by waiting,
    // so other refusals never schedule.
    private scheduleConflictRetry(
        statuses: readonly GnomeShortcutActionStatus[],
        carriedTokens: readonly string[] = [],
    ): void {
        if (this.disposed || this.paused || this.scheduleConflictRetryPort === undefined) {
            return;
        }
        const freshTokens = statuses
            .filter((status) => status.status === "refused-conflict")
            .map((status) => status.token);
        const tokens = [...new Set([...carriedTokens, ...freshTokens])];
        if (tokens.length === 0) {
            this.conflictRetryAttempts = 0;
            return;
        }
        if (this.conflictRetryAttempts >= CONFLICT_RETRY_MAX_ATTEMPTS) {
            return;
        }
        this.conflictRetryAttempts += 1;
        const generation = this.conflictRetryGeneration;
        try {
            this.conflictRetryCancel = this.scheduleConflictRetryPort((): void => {
                if (generation !== this.conflictRetryGeneration) {
                    return;
                }
                this.conflictRetryCancel = null;
                if (this.disposed || this.paused) {
                    return;
                }
                this.bindActions(tokens, true);
            });
        } catch (error) {
            void error;
            this.conflictRetryCancel = null;
        }
    }

    // One bounded release pass over exactly these probe ids.
    // True resolves, and Mutter false resolves too (no external
    // grab entry for a valid id means nothing is held). A throw
    // or a non-boolean return is unknown: the exact id stays in
    // this binder's registry, blocking fresh claims on its chord,
    // and is warned about once per id.
    private releaseProbes(
        probes: readonly { readonly id: number; readonly accelerator: string }[],
    ): void {
        for (const probe of probes) {
            let resolved = false;
            for (let attempt = 0; attempt < PROBE_RELEASE_MAX_ATTEMPTS && !resolved; attempt += 1) {
                let outcome: unknown;
                try {
                    outcome = this.display.ungrabAccelerator(probe.id);
                } catch (error) {
                    void error;
                    outcome = undefined;
                }
                resolved = outcome === true || outcome === false;
            }
            if (resolved) {
                this.unknownProbeReleases.delete(probe.id);
            } else if (!this.unknownProbeReleases.has(probe.id)) {
                this.unknownProbeReleases.set(probe.id, probe.accelerator);
                this.warnUnknownProbe(probe.id, probe.accelerator);
            }
        }
    }

    private retryUnknownProbes(): void {
        if (this.unknownProbeReleases.size === 0) {
            return;
        }
        const pending = [...this.unknownProbeReleases.entries()].map(([id, accelerator]) => ({ id, accelerator }));
        this.releaseProbes(pending);
    }

    private warnUnknownProbe(actionId: number, accelerator: string): void {
        if (this.onUngrabFailed !== undefined) {
            try {
                this.onUngrabFailed(actionId, accelerator);
            } catch (error) {
                void error;
            }
            return;
        }
        try {
            const scope = globalThis as { console?: { warn?: (message: string) => void } };
            scope.console?.warn?.(`[omnitiler] warn: event=shortcut-probe-release-unknown idx=${actionId}`);
        } catch (error) {
            void error;
        }
    }

    private probeAction(token: string): GnomeShortcutActionStatus | ProbeCandidate {
        if (this.disposed) {
            return this.record({ token, status: "refused-none" });
        }
        if (this.paused) {
            return this.record({ token, status: "paused" });
        }
        const values = this.readAccelerators(token);
        if (values === null) {
            return this.record({ token, status: "refused-invalid" });
        }
        if (
            values.length === 0 ||
            (values.length === 1 && (values[0] === "" || values[0] === "disabled"))
        ) {
            return this.record({ token, status: "unbound-empty" });
        }
        const parsed: AllowlistedAccelerator[] = [];
        for (const value of values) {
            const accelerator = parseAllowlistedAccelerator(value);
            if (accelerator === null) {
                return this.record({ token, status: "refused-invalid" });
            }
            parsed.push(accelerator);
        }
        for (const accelerator of parsed) {
            if (isProtectedSuperL(accelerator)) {
                return this.record({ token, status: "refused-protected" });
            }
        }
        const distinct: string[] = [];
        for (const accelerator of parsed) {
            const first = this.claimedBy.get(accelerator.normalized);
            if (first !== undefined && first !== token) {
                return this.record({ token, status: "refused-duplicate", firstAction: first });
            }
            if (!distinct.includes(accelerator.normalized)) {
                distinct.push(accelerator.normalized);
            }
        }
        // No fresh claim on a chord whose probe release is still
        // unknown: the earlier grab may still be held natively.
        for (const chord of distinct) {
            for (const accelerator of this.unknownProbeReleases.values()) {
                if (accelerator === chord) {
                    return this.record({ token, status: "refused-conflict" });
                }
            }
        }
        const probes: Array<{ readonly id: number; readonly accelerator: string }> = [];
        for (const chord of distinct) {
            let probeId: number;
            try {
                probeId = this.display.grabAccelerator(chord, this.constants.keyBindingFlagsNone);
            } catch (error) {
                void error;
                this.releaseProbes(probes);
                return this.record({ token, status: "refused-none" });
            }
            if (probeId === this.constants.keyBindingActionNone) {
                this.releaseProbes(probes);
                return this.record({ token, status: "refused-conflict" });
            }
            probes.push({ id: probeId, accelerator: chord });
        }
        for (const chord of distinct) {
            this.claimedBy.set(chord, token);
        }
        return { token, probes };
    }

    private addAction(candidate: ProbeCandidate): { readonly status: GnomeShortcutActionStatus; readonly bound: boolean } {
        const { token } = candidate;
        let actionId: number;
        try {
            actionId = this.wm.addKeybinding(
                gnomeShortcutKeyForToken(token),
                this.settings,
                this.entriesByToken.get(token)?.repeatable === true
                    ? this.constants.keyBindingFlagsNone
                    : this.constants.keyBindingIgnoreAutorepeat,
                this.constants.actionModeNormal,
                this.handlerFor(token),
            );
        } catch (error) {
            void error;
            return this.failCandidate(candidate);
        }
        if (actionId === this.constants.keyBindingActionNone) {
            return this.failCandidate(candidate);
        }
        this.boundIds.set(token, actionId);
        return { status: this.record({ token, status: "bound", actionId }), bound: true };
    }

    // The add never registered, so this candidate's normalized
    // claims stop representing a pending action: drop them and
    // release its probes now, letting a later duplicate (or
    // alias) in catalogue order probe and bind in the same pass.
    // Safe against the deferred reload because nothing entered
    // it; if a probe release stays unknown, its chord stays
    // blocked by the registry check in probeAction.
    private failCandidate(candidate: ProbeCandidate): { readonly status: GnomeShortcutActionStatus; readonly bound: boolean } {
        this.unbindAction(candidate.token);
        this.releaseProbes(candidate.probes);
        return { status: this.record({ token: candidate.token, status: "refused-none" }), bound: false };
    }
}
