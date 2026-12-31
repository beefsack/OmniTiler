// GNOME 48-51 feature detection. Every version-divergent call resolves
// through this module by capability probing (`typeof fn === 'function'`),
// never by version-number switches. Callers pass the already-resolved
// host objects; this module holds no Shell state of its own.

import Mtk from "gi://Mtk";
import Meta from "gi://Meta";
import type { DisplayLike, WindowLike, WorkspaceLike, WorkspaceManagerLike } from "gi://Meta";
import { isCarriedRect } from "../../ts/world-client/src/seq";

export type MaximizeFlagsValue = 0 | 1 | 2 | 3;

function isFunction(value: unknown): value is (...args: never[]) => unknown {
    return typeof value === "function";
}

// Live workspace roster in manager order.
// meta_workspace_manager_get_workspaces is annotated (skip)
// (introspectable="0") already in Mutter 48.0
// (src/core/meta-workspace-manager.c:988), so GJS has no binding
// for it across 48-51; enumerate by index instead (bound on 48-51).
// Null when the roster is unreadable; native errors propagate.
export function listWorkspaces(manager: WorkspaceManagerLike | null | undefined): WorkspaceLike[] | null {
    if (manager === null || manager === undefined) {
        return null;
    }
    const count = manager.get_n_workspaces();
    if (!Number.isSafeInteger(count) || count < 0) {
        return null;
    }
    const workspaces: WorkspaceLike[] = [];
    for (let index = 0; index < count; index += 1) {
        const ws = manager.get_workspace_by_index(index);
        if (ws === null || ws === undefined) {
            return null;
        }
        workspaces.push(ws);
    }
    return workspaces;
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
            const maximized = win.is_maximized();
            if (maximized === true) {
                return 3;
            }
            if (maximized === false) {
                return 0;
            }
        }
    } catch (error) {
        void error;
    }
    return null;
}

// Native Wayland client proof: Meta.WindowClientType.WAYLAND via
// get_client_type() (Meta 51 GIR). True only on an exact enum
// match; absent reader, throw, or any non-WAYLAND value reads
// false so XWayland, unknown, and unreadable windows keep the
// ordinary synchronous readback path.
export function isNativeWaylandClient(win: WindowLike): boolean {
    try {
        if (!isFunction(win.get_client_type)) {
            return false;
        }
        const wayland = Meta.WindowClientType?.WAYLAND;
        return typeof wayland === "number" && win.get_client_type() === wayland;
    } catch (error) {
        void error;
        return false;
    }
}

// Raw Mutter is_hidden(), never the producer-normalised observed
// fact: false only on a positive false read; absent, throwing or
// non-boolean reads are null (unknown). Apply-lane showability
// fences fail closed on null.
export function readRawHidden(win: WindowLike): boolean | null {
    try {
        if (!isFunction(win.is_hidden)) {
            return null;
        }
        const hidden = win.is_hidden();
        return hidden === true ? true : hidden === false ? false : null;
    } catch (error) {
        void error;
        return null;
    }
}

// One-shot BEFORE_REDRAW later on the display compositor's
// laters, bound across supported GNOME 48+
// (Meta.Display.get_compositor / Meta.Compositor.get_laters /
// MetaLaterType in the 48.0 and 51.1 headers and Meta-51 GIR).
// meta_laters_add schedules the stage update itself
// (before-update precedes the redraw-clip test in
// clutter-stage-view.c, so no paint is required), and laters run
// in enum order inside that pass (meta-later.c
// run_repaint_laters), so CALC_SHOWING (1) always completes
// before BEFORE_REDRAW (4) in the same pass, including when no
// window is shown. Callers: the workspace show-settle wait
// (after Mutter's queued calc-showing pass for an activation:
// active flips, signal emits, THEN calc-showing is queued as
// META_LATER_CALC_SHOWING laters) and the focus-follows-cursor
// coalesced check (one check per redraw pass, however many
// pointer-invalidations arrived). Null means the chain is
// unbound here; callers take their own bounded fallback (an
// idle/microtask turn, or fail-closed refusal) instead of
// observing ungated. The returned cancel is idempotent; the
// callback must return false (one-shot).
export function scheduleBeforeRedraw(
    display: DisplayLike,
    callback: () => boolean,
): (() => void) | null {
    try {
        const laters = typeof display.get_compositor === "function"
            ? display.get_compositor()?.get_laters()
            : null;
        const when = Meta.LaterType?.BEFORE_REDRAW;
        if (laters !== null && laters !== undefined && isFunction(laters.add) && typeof when === "number") {
            const id = laters.add(when, callback);
            if (typeof id === "number" && Number.isSafeInteger(id) && id !== 0) {
                let cancelled = false;
                return (): void => {
                    if (cancelled) {
                        return;
                    }
                    cancelled = true;
                    try {
                        if (isFunction(laters.remove)) {
                            laters.remove(id);
                        }
                    } catch (error) {
                        void error;
                    }
                };
            }
        }
    } catch (error) {
        void error;
    }
    return null;
}

export function readMaximized(win: WindowLike): boolean | null {
    // Flags first: real Mutter is_maximized() is both-only
    // (flags == 3), so a half-maximized window reads false there
    // while its flags (1/2) prove a native-owned frame -- the
    // shipped maximizeMode is flags !== 0. readMaximizedFlags
    // already falls through to is_maximized(), so a null here
    // means no probe read at all.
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

function isCarriedIntRect(rect: { x: number; y: number; w: number; h: number }): boolean {
    return Number.isSafeInteger(rect.x) && Number.isSafeInteger(rect.y)
        && Number.isSafeInteger(rect.w) && Number.isSafeInteger(rect.h)
        && isCarriedRect(rect.x, rect.y, rect.w, rect.h);
}

// Tuple form for the nullable window attempt lanes (frame readback
// and float-placement prewrite, arrival-bracket frame): an
// uncarried native rect reads null because those fields are
// nullable evidence, never an invented or clamped rect. Inventory
// window reads stay on the lenient rectOf path: the decoder holds
// that row itself, and the extant window must keep riding.
export function carriedRectTuple(
    rect: { x: number; y: number; w: number; h: number } | null,
): [number, number, number, number] | null {
    return rect !== null && isCarriedIntRect(rect)
        ? [rect.x, rect.y, rect.w, rect.h]
        : null;
}

// Screen geometry form of the same rule: a monitor/work rect the
// broker would refuse (zero/negative extent, non-integer, or extent
// or endpoint outside carried bounds) reads null. Unlike window
// inventory rows, screen rows have no decoder hold for a bad rect,
// so the producer must not emit one; report.ts pairs the null to
// both-null + complete=false for that screen only.
export function carriedRectOf(value: unknown): { x: number; y: number; w: number; h: number } | null {
    const rect = rectOf(value);
    return rect !== null && isCarriedIntRect(rect) ? rect : null;
}

// Size hints: Meta's GIR declares
// `gboolean meta_window_get_min_size(gint *width, gint *height)`
// (likewise get_max_size) - a gboolean return plus two optional out
// params, FALSE when unset and 0 written. GJS surfaces out-params
// after the return value, so the read arrives as [ok, w, h]; a bare
// boolean claim without numbers proves nothing about the bound, so
// every malformed shape falls to null (the core sanitizer treats
// null as absent; never invented zeroes).
//
// The values are CLIENT sizes ("set by the client application",
// window.c:9160-9210) while shared hints are decorated-frame units.
// Mutter's own constraints.c get_size_limits (764-777) packs each
// bound into an MtkRectangle at x=y=0 and passes it through
// meta_window_client_rect_to_frame_rect, ignoring the converted
// origin; this probe mirrors that exactly (including custom Wayland
// frame extents the helper applies). G_MAXINT per axis means
// unbounded and rides null; only positive converted frame bounds
// ship. Any failed step (absent reader/converter, throw, malformed
// shape) holds that bound at null - never a guessed delta.
const G_MAXINT = 2147483647;

function frameHintPair(win: WindowLike, method: "get_min_size" | "get_max_size"): { w: number | null; h: number | null } | null {
    try {
        const read = win[method];
        if (typeof read !== "function" || typeof win.client_rect_to_frame_rect !== "function") {
            return null;
        }
        const value = read.call(win);
        if (!Array.isArray(value) || value[0] !== true) {
            return null;
        }
        const [, width, height]: unknown[] = value;
        if (typeof width !== "number" || !Number.isInteger(width) || width < 0 || width > G_MAXINT
            || typeof height !== "number" || !Number.isInteger(height) || height < 0 || height > G_MAXINT) {
            return null;
        }
        if ((width === 0 || width === G_MAXINT) && (height === 0 || height === G_MAXINT)) {
            return null;
        }
        const frame = win.client_rect_to_frame_rect(new Mtk.Rectangle({ x: 0, y: 0, width, height }));
        const w = frame?.width;
        const h = frame?.height;
        return {
            w: width > 0 && width < G_MAXINT && typeof w === "number" && Number.isInteger(w) && w > 0 && w < G_MAXINT ? w : null,
            h: height > 0 && height < G_MAXINT && typeof h === "number" && Number.isInteger(h) && h > 0 && h < G_MAXINT ? h : null,
        };
    } catch (error) {
        void error;
        return null;
    }
}

export function readWindowHints(win: WindowLike): { minW: number | null; minH: number | null; maxW: number | null; maxH: number | null } {
    const min = frameHintPair(win, "get_min_size");
    const max = frameHintPair(win, "get_max_size");
    return { minW: min?.w ?? null, minH: min?.h ?? null, maxW: max?.w ?? null, maxH: max?.h ?? null };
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

// Native workspace actuation (Meta 51, probed): view activation and
// member homing. Absent setters refuse (return false) instead of
// throwing; a throwing setter propagates so the caller can record
// the honest `threw` disposition. Callers resolve and roster-prove
// every object before calling; these helpers never resolve ids.
export function compatActivateWorkspace(ws: WorkspaceLike, time: number): boolean {
    if (typeof ws.activate !== "function") {
        return false;
    }
    ws.activate(time);
    return true;
}

// Activate naming the window to focus: Mutter then focuses that
// window instead of its own default (the workspace MRU pick, which
// can land on a sticky window homed on another output). Absent
// setter refuses (false) so callers fall back to the plain form; a
// throwing setter propagates like compatActivateWorkspace.
export function compatActivateWorkspaceWithFocus(ws: WorkspaceLike, win: WindowLike, time: number): boolean {
    if (typeof ws.activate_with_focus !== "function") {
        return false;
    }
    ws.activate_with_focus(win, time);
    return true;
}

// Clear input focus entirely (nothing focused): the native shape of
// a focusless arrival on an empty workspace. Absent setter refuses
// (false); a throwing setter propagates. The native call is
// synchronous and returns void, and Mutter silently drops an unset
// carrying a stale timestamp (meta_display_unset_input_focus), so
// bracket it with raw focus reads: the same non-null window reading
// focused on both sides proves the call was a no-op and refuses
// (false). Null, changed, absent, or throwing reads prove nothing
// either way and keep the accepted (true) verdict.
export function compatUnsetInputFocus(display: DisplayLike, time: number): boolean {
    if (typeof display.unset_input_focus !== "function") {
        return false;
    }
    const readFocus = (): WindowLike | null | undefined => {
        if (typeof display.get_focus_window !== "function") {
            return undefined;
        }
        try {
            return display.get_focus_window() ?? null;
        } catch (error) {
            void error;
            return undefined;
        }
    };
    const before = readFocus();
    display.unset_input_focus(time);
    const after = readFocus();
    if (before !== undefined && before !== null && after === before) {
        return false;
    }
    return true;
}

// Static-roster creation/removal (Meta 51 GIR): append takes
// (activate, timestamp) and remove takes (workspace, timestamp) -
// GJS GI marshaling throws on missing required args, so both ride
// the display time the caller passes. An absent setter refuses
// (null/false) instead of throwing; a throwing setter propagates
// so the caller records the honest `threw` disposition.
export function compatAppendWorkspace(manager: WorkspaceManagerLike, timestamp: number): WorkspaceLike | null {
    if (typeof manager.append_new_workspace !== "function") {
        return null;
    }
    return manager.append_new_workspace(false, timestamp);
}

export function compatRemoveWorkspace(manager: WorkspaceManagerLike, ws: WorkspaceLike, timestamp: number): boolean {
    if (typeof manager.remove_workspace !== "function") {
        return false;
    }
    manager.remove_workspace(ws, timestamp);
    return true;
}

// Monitor-only move: landing on the target output's
// shown workspace with no workspace change. The GJS binding carries
// no flags argument, so this is always the flags-0 form; the
// USER_OP variant would route through change_workspace (and unstick)
// when crossing onto the primary. Absent setter refuses (false)
// instead of throwing; a throwing setter propagates.
export function compatMoveWindowToMonitor(win: WindowLike, monitorIndex: number): boolean {
    if (typeof win.move_to_monitor !== "function") {
        return false;
    }
    win.move_to_monitor(monitorIndex);
    return true;
}

// Workspace-only move. Callers gate this on a proved pin-safe state:
// change_workspace unconditionally unsticks a user-pinned window.
// Absent setter refuses (false) instead of throwing; a throwing
// setter propagates.
export function compatChangeWindowWorkspace(win: WindowLike, ws: WorkspaceLike): boolean {
    if (typeof win.change_workspace !== "function") {
        return false;
    }
    win.change_workspace(ws);
    return true;
}

// Transient-parent read: returns the raw native result, except a
// positively closed owner (caller's proof, populated on the
// unmanaging/unmanaged signals and at arm time from raw-roster
// absence) reads as TRANSIENT_OWNER_CLOSED, so callers can drop
// the dead identity without losing the raw present fact. No
// allocation; native throws propagate and malformed results
// ride through for each caller's own checks.
export const TRANSIENT_OWNER_CLOSED: unique symbol = Symbol("transientOwnerClosed");

export function readTransientFor(
    win: WindowLike,
    isWindowClosed?: (candidate: WindowLike) => boolean,
): unknown {
    const owner: unknown = win.get_transient_for();
    if (owner !== null && typeof owner === "object" && isWindowClosed !== undefined) {
        let closed = false;
        try {
            closed = isWindowClosed(owner as WindowLike) === true;
        } catch (error) {
            void error;
        }
        if (closed) {
            return TRANSIENT_OWNER_CLOSED;
        }
    }
    return owner;
}

// Exact native root (Meta 51 GIR meta_window_find_root_ancestor):
// follows Mutter's C transient chain, independent of the GJS
// get_transient_for wrapper. Absent, throwing, or non-object
// results read as null (unreadable root); callers fail closed
// for that window instead of guessing a JS-side grouping.
export function compatFindRootAncestor(win: WindowLike): WindowLike | null {
    if (typeof win.find_root_ancestor !== "function") {
        return null;
    }
    try {
        const root: unknown = win.find_root_ancestor();
        return root !== null && typeof root === "object" ? root as WindowLike : null;
    } catch (error) {
        void error;
        return null;
    }
}

// Exact native transient enumeration (Meta 51 GIR
// meta_window_foreach_transient): visits every window whose C
// ancestor chain contains `win`, in display order, stopping when
// the callback returns false. Absent method refuses (false);
// a throwing method propagates so the caller records unreadable.
export function compatForeachTransient(win: WindowLike, func: (window: WindowLike) => boolean): boolean {
    if (typeof win.foreach_transient !== "function") {
        return false;
    }
    win.foreach_transient(func);
    return true;
}
