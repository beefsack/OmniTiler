// Host-local appearance paint resolution for the GNOME adapter.
// Stored extension colours (border/underlay/drag-preview/pager
// highlight) and the system accent choice are presentation-host
// choices, never wire settings: they resolve here once per stored
// change, never per frame, and malformed stored values fall back
// to the ratified catalog defaults instead of guessing.
//
// Theme-accent surfaces (border and pager highlight) paint with
// GNOME Shell's own `-st-accent-color` St token when their
// use-theme switch is on and a non-empty `accent-color` token is
// readable from `org.gnome.desktop.interface`. That enum is a
// symbolic name in GNOME 48+ (blue/teal/green/...), not an RGB
// triple, so no palette is invented here; an unreadable or empty
// token fails the theme gate and the configured colour wins
// (KDE `UseThemeColor` / Windows accent-availability parity).
//
// Same-mode accent changes (e.g. blue -> teal, light staying
// light) need no repaint from this adapter: the pinned Shell
// source invalidates every theme node itself. In gnome-shell's
// st-settings.c, `on_interface_settings_changed` reads the new
// enum via `g_settings_get_enum` and emits
// `notify::accent-color`; in st-theme-context.c the context
// connects that signal (swapped) to `update_accent_colors`,
// which remaps its CoglColor and calls
// `st_theme_context_changed`, re-resolving `-st-accent-color`
// terms in every theme node. A token-only change therefore
// leaves the resolved appearance unchanged here (refresh
// reports no movement and no restyle is pushed), and the Shell
// repaints the token surfaces on its own.

export interface GnomeAppearanceColors {
    readonly border: string;
    readonly underlay: string;
    readonly preview: string;
    readonly pagerHighlight: string;
}

export interface GnomeAppearance {
    readonly colors: GnomeAppearanceColors;
    readonly dragPreviewEnabled: boolean;
}

// Ratified catalog defaults (tiler-core settings_catalog): the
// configured-colour fallbacks and the conservative drag-preview
// default. Stored values only ever override these.
const FALLBACK_BORDER = "#2a82da";
const FALLBACK_UNDERLAY = "#662a82da";
const FALLBACK_PREVIEW = "#402a82da";
const FALLBACK_PAGER = "#2a82da";
const FALLBACK_DRAG_PREVIEW_ENABLED = true;

const THEME_TOKEN = "-st-accent-color";

function parseHexColor(value: string | null, argb: boolean): { a: number; r: number; g: number; b: number } | null {
    if (value === null) {
        return null;
    }
    const expected = argb ? 9 : 7;
    if (value.length !== expected || value[0] !== "#") {
        return null;
    }
    let parsed = 0;
    for (let i = 1; i < value.length; i += 1) {
        const code = value.charCodeAt(i);
        let digit: number;
        if (code >= 48 && code <= 57) {
            digit = code - 48;
        } else if (code >= 97 && code <= 102) {
            digit = code - 87;
        } else if (code >= 65 && code <= 70) {
            digit = code - 55;
        } else {
            return null;
        }
        parsed = parsed * 16 + digit;
    }
    if (argb) {
        return {
            a: (parsed >>> 24) & 0xff,
            r: (parsed >>> 16) & 0xff,
            g: (parsed >>> 8) & 0xff,
            b: parsed & 0xff,
        };
    }
    return { a: 0xff, r: (parsed >>> 16) & 0xff, g: (parsed >>> 8) & 0xff, b: parsed & 0xff };
}

export function rgbHexColor(value: string | null, fallback: string): string {
    const parsed = parseHexColor(value, false) ?? parseHexColor(fallback, false);
    if (parsed === null) {
        return fallback;
    }
    const hex = (channel: number): string => channel.toString(16).padStart(2, "0");
    return `#${hex(parsed.r)}${hex(parsed.g)}${hex(parsed.b)}`;
}

export function argbCssColor(value: string | null, fallback: string): string {
    const parsed = parseHexColor(value, true) ?? parseHexColor(fallback, true);
    if (parsed === null) {
        return fallback;
    }
    // Unrounded a/255: St converts the CSS alpha component back
    // via floor(component * 256) (1 maps to 255), so rounding to
    // three decimals loses low alphas (0.039 * 256 floors to 9,
    // not 0x0a). The exact quotient round-trips every byte.
    const alpha = parsed.a / 255;
    return `rgba(${parsed.r}, ${parsed.g}, ${parsed.b}, ${alpha})`;
}

// One resolved stored/appearance read. Every reader is tri-state
// (null = absent/throwing/wrong-typed): booleans fall back to the
// ratified default, colours fall back per-surface, and the theme
// gate needs both the switch on and a readable accent token.
export interface AppearanceReaders {
    readonly bool: (key: string) => boolean | null;
    readonly string: (key: string) => string | null;
    // Raw `org.gnome.desktop.interface` accent-color token, or
    // null when unreadable. Never interpreted as a colour.
    readonly accentToken: () => string | null;
}

export function resolveGnomeAppearance(readers: AppearanceReaders): GnomeAppearance {
    const accentToken = readers.accentToken();
    const themeAvailable = typeof accentToken === "string" && accentToken.trim().length > 0;
    const borderUseTheme = readers.bool("border-use-theme") ?? true;
    const pagerUseTheme = readers.bool("pager-highlight-use-theme") ?? true;
    const border = borderUseTheme && themeAvailable
        ? THEME_TOKEN
        : rgbHexColor(readers.string("border-color"), FALLBACK_BORDER);
    const pagerHighlight = pagerUseTheme && themeAvailable
        ? THEME_TOKEN
        : rgbHexColor(readers.string("pager-highlight-color"), FALLBACK_PAGER);
    return {
        colors: {
            border,
            underlay: argbCssColor(readers.string("underlay-color"), FALLBACK_UNDERLAY),
            preview: argbCssColor(readers.string("drag-preview-color"), FALLBACK_PREVIEW),
            pagerHighlight,
        },
        dragPreviewEnabled: readers.bool("drag-preview-enabled") ?? FALLBACK_DRAG_PREVIEW_ENABLED,
    };
}

// The single conservative fallback tier: the resolver with every
// reader unreadable. Hosts use it only when a live appearance
// read throws; stored-change resolution never consults it.
export const FALLBACK_APPEARANCE: GnomeAppearance = resolveGnomeAppearance({
    bool: (): boolean | null => null,
    string: (): string | null => null,
    accentToken: (): string | null => null,
});

export function underlayStyle(colors: GnomeAppearanceColors): string {
    return `background-color: ${colors.underlay};`;
}

export function previewStyle(colors: GnomeAppearanceColors): string {
    return `background-color: ${colors.preview}; border: 2px solid ${colors.preview};`;
}

export function pagerHighlightStyle(color: string): string {
    return `color: ${color};`;
}

// Stored keys whose change repaints host-local surfaces only.
// None of them enter the v4 settings snapshot, so their handlers
// never schedule a capture or a bind.
export const APPEARANCE_EXTENSION_KEYS: ReadonlyArray<string> = [
    "border-color",
    "border-use-theme",
    "underlay-color",
    "drag-preview-enabled",
    "drag-preview-color",
    "pager-highlight-color",
    "pager-highlight-use-theme",
];

export const INTERFACE_ACCENT_SCHEMA = "org.gnome.desktop.interface";
export const INTERFACE_ACCENT_KEY = "accent-color";
