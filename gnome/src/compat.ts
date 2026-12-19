// GNOME 48-51 feature detection. Every version-divergent call resolves
// through this module by capability probing (`typeof fn === 'function'`),
// never by version-number switches. Callers pass the already-resolved
// host objects; this module holds no Shell state of its own.

import type { WindowLike } from "gi://Meta";

export type MaximizeFlagsValue = 0 | 1 | 2 | 3;

function isFunction(value: unknown): value is (...args: never[]) => unknown {
    return typeof value === "function";
}

export function hasFunction(owner: object | null | undefined, name: string): boolean {
    if (owner === null || owner === undefined) {
        return false;
    }
    return isFunction((owner as Record<string, unknown>)[name]);
}

// GNOME 49+ exposes is_maximized()/get_maximize_flags(); GNOME 48 exposes
// get_maximized() returning 0..3 (none/horizontal/vertical/both). The
// modern read wins when present, else the legacy mask.
function validFlags(flags: unknown): MaximizeFlagsValue | null {
    return flags === 0 || flags === 1 || flags === 2 || flags === 3 ? flags : null;
}

// Each probe falls through on absence or throw: shells expose only one
// spelling, and a throwing/absent accessor must not mask a working one.
export function readMaximizedFlags(win: WindowLike): MaximizeFlagsValue | null {
    try {
        if (isFunction(win.get_maximize_flags)) {
            const flags = validFlags(win.get_maximize_flags());
            if (flags !== null) {
                return flags;
            }
        }
    } catch (error) {
        void error;
    }
    try {
        if (isFunction(win.get_maximized)) {
            const flags = validFlags(win.get_maximized());
            if (flags !== null) {
                return flags;
            }
        }
    } catch (error) {
        void error;
    }
    try {
        if (isFunction(win.is_maximized)) {
            return win.is_maximized() ? 3 : 0;
        }
    } catch (error) {
        void error;
    }
    return null;
}

export function readMaximized(win: WindowLike): boolean | null {
    try {
        if (isFunction(win.is_maximized)) {
            return win.is_maximized() === true;
        }
    } catch (error) {
        void error;
    }
    const flags = readMaximizedFlags(win);
    return flags === null ? null : flags !== 0;
}

// Maximize/unmaximize arity diverges: GNOME 49+ takes no flag argument
// (per-direction state rides set_unmaximize_flags), GNOME 48 takes a
// MaximizeFlags mask. Probe the 0-arg form first; fall back to the mask
// form with both-directions semantics the core targets require.
export function compatMaximize(win: WindowLike, flags: MaximizeFlagsValue): void {
    if (flags === 0) {
        compatUnmaximize(win, 0);
        return;
    }
    try {
        if (isFunction(win.get_maximize_flags) || isFunction(win.is_maximized)) {
            win.maximize();
            return;
        }
    } catch (error) {
        void error;
        // fall through to the mask form
    }
    win.maximize(flags);
}

export function compatUnmaximize(win: WindowLike, flags: MaximizeFlagsValue): void {
    try {
        if (isFunction(win.set_unmaximize_flags)) {
            win.set_unmaximize_flags(flags);
            win.unmaximize();
            return;
        }
        if (isFunction(win.get_maximize_flags) || isFunction(win.is_maximized)) {
            win.unmaximize();
            return;
        }
    } catch (error) {
        void error;
        // fall through to the mask form
    }
    win.unmaximize(flags === 0 ? 3 : flags);
}

// Wayland-only shells have no GrabState/seat-state surface; never call it.
export function compatIsWaylandCompositor(meta: { is_wayland_compositor?: () => boolean } | null): boolean {
    try {
        if (meta !== null && isFunction(meta.is_wayland_compositor)) {
            return meta.is_wayland_compositor() === true;
        }
    } catch (error) {
        void error;
        return true;
    }
    return true;
}

export function rectOf(value: unknown): { x: number; y: number; w: number; h: number } | null {
    if (value === null || typeof value !== "object") {
        return null;
    }
    const r = value as { x?: unknown; y?: unknown; width?: unknown; height?: unknown };
    if (!Number.isFinite(r.x) || !Number.isFinite(r.y) || !Number.isFinite(r.width) || !Number.isFinite(r.height)) {
        return null;
    }
    return { x: r.x as number, y: r.y as number, w: r.width as number, h: r.height as number };
}

// Frame rect reads: in GJS get_frame_rect() returns a boxed
// Meta.Rectangle; there is no out-param to fill. A disposed window
// segfaults libmutter here, so callers must liveness-guard before
// calling; this shared accessor only normalizes the boxed read.
export function readFrameRect(win: WindowLike): { x: number; y: number; w: number; h: number } | null {
    try {
        return rectOf(win.get_frame_rect());
    } catch (error) {
        void error;
        return null;
    }
}
