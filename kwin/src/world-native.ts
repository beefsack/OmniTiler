// Native float toggle for the world adapter: float with deferred B9
// maximized-unfloat parity (sticky/maximize/fullscreen/state-tables are
// core Controlled state targets now, driven by world-native-state.ts;
// startup recovery lives in world-native-recovery.ts). Ordinary user
// float toggles queue FIFO through submitCommand without a busy fence;
// the deferred B9 maximize clear runs only when idle (before setters,
// invalidating synchronously so the next full report carries the
// authoritative observation). Explicit float toggles route fullscreen subjects through
// core (no adapter fullscreen refusal): the core owns membership beneath
// the retained overlay, and D5 forbids every subject write (native state,
// geometry, focus, stacking) while fullscreen holds. The B9 clear uses
// the exact KWin name (`setMaximize`); a successful clear arms a pending
// attempt confirmed at the first fresh accepted observation (never the
// setter boolean, never a same-stack readback). No workspace policy: core
// converges the tiling consequences from the next full report.

import type { WorldCommand } from "../../ts/world-client/src/index";
import type { ApplyEnv } from "./world-apply";
import { readDesktopForOutput, writeDesktopForOutput } from "./workspace-native";
import { isOpaqueId } from "../../ts/world-client/src/index";
import { decodeList } from "./qml-list";
import { normalizeNativeId } from "./native-id";
import { readNativeAlias } from "./native-alias";
import type { WorldObservation } from "./world-observe";
import type { WorldRosterWitness } from "./world-roster";

export interface WorldNativeEnv {
    surface: object;
    log: (message: string) => void;
    // Runtime debug-logging gate: absent reads as enabled (offline unit
    // doubles keep their full line set); the entry always passes its
    // cached debugLogging predicate.
    isDebugEnabled?: () => boolean;
    token: (value: unknown) => string;
    readProp: (value: object, property: string) => unknown;
    shortcutFailed: (action: string) => void;
    submitCommand: (command: WorldCommand, label: string) => boolean;
    // Settlement-only submission for the deferred B9 continuation: same
    // core command route as submitCommand but bypasses the entry's
    // newer-input cancellation hook so the continuation cannot cancel
    // itself. All other callers use submitCommand.
    submitSettledCommand: (command: WorldCommand, label: string) => boolean;
    invalidate: () => void;
    scheduleDispatch: () => void;
    // Live frame read for the unfloat capture: a user-moved/resized float
    // carries its live rect so the next float restores it. Null (unreadable)
    // fails the unfloat closed.
    readLiveRect: (ref: object) => { x: number; y: number; w: number; h: number } | null;
    // True while a DescribeWorld flight or a queued command is outstanding:
    // used to keep B9 pollPendingUnfloat single-flight and to avoid
    // press-time native reads/mutations when queueing FIFO behind prior work.
    isWorldBusy: () => boolean;
    pressIsCurrent?: () => boolean;
    useSealedFloat?: () => boolean;
    isFloating: (win: string) => boolean;
    activeWindowId: () => string | null;
    activeWindowRef: () => object | null;
    // Stable-id live ref resolution (renewed wrappers per enumeration):
    // re-resolves the current wrapper for a canonical id, never ref identity.
    liveRefById: (id: string) => object | null;
}

export interface WorldNativeToggles {
    readonly submitFloat: (label: string) => boolean;
    // B9 pending-unfloat settlement probe (entry-driven, exactly once on
    // the first accepted full-state report after the issued clear): the
    // first fresh report is the settlement boundary. A cleared window
    // still maximized, unreadable, refused, refocused, relifed,
    // re-scoped, fullscreened, defloated, busy, or mid-gesture terminates
    // the attempt narrowly; a later explicit press may retry. Never
    // retries setters and never decides tiling (core owns the command
    // through submitSettledCommand).
    readonly pollPendingUnfloat: (fresh: WorldObservation, gesture: boolean) => void;    // Terminates a pending attempt. Omitted cause drops silently (stop);
    // "newer-input" logs a supersede outcome without failing the old
    // label; any other cause fails that label narrowly.
    readonly cancelPendingUnfloat: (cause?: string) => void;
}

// Exact KWin reads with the offline lowercase fallback only when the
// native read is absent or type-invalid (mirrors the world observation
// seam; production fakes prefer real-property names and dedicated alias
// tests pin the fallback precedence).
function readMaximized(readProp: WorldNativeEnv["readProp"], ref: object): boolean | null {
    try {
        const mode = readProp(ref, "maximizeMode");
        if (typeof mode === "number") {
            return mode !== 0;
        }
        const legacy = readNativeAlias(readProp, ref, "maximized");
        return typeof legacy === "boolean" ? legacy : null;
    } catch (error) {
        void error;
        return null;
    }
}

function readFullscreen(readProp: WorldNativeEnv["readProp"], ref: object): boolean | null {
    try {
        const native = readProp(ref, "fullScreen");
        if (typeof native === "boolean") {
            return native;
        }
        const legacy = readNativeAlias(readProp, ref, "fullscreen");
        return typeof legacy === "boolean" ? legacy : null;
    } catch (error) {
        void error;
        return null;
    }
}

// Exact KWin maximize write through the Q_INVOKABLE (never a fake
// `maximized` property): missing method fails closed; the caller proves
// through the `maximizeMode` readback.
function invokeMaximize(readProp: WorldNativeEnv["readProp"], ref: object, maximized: boolean): boolean {
    try {
        const method = readProp(ref, "setMaximize");
        if (typeof method !== "function") {
            return false;
        }
        Reflect.apply(method as (...a: ReadonlyArray<unknown>) => unknown, ref, [maximized, maximized]);
        return true;
    } catch (error) {
        void error;
        return false;
    }
}

// KWin script lists (`windowList`, `screens`, `desktops`, per-window
// `desktops`) are QML array-likes, not JS arrays: raw Array.isArray is
// false on the live host while the observer decodes them with decodeList,
// so every raw-Array.isArray liveness read failed closed there and every
// accepted world reply applied as an all-zero silent no-op. Bounds mirror
// the observer caps. Wrapper identity across calls is unstable (fresh
// wrappers per enumeration), so liveness compares the stable opaque
// internalId, never ref identity.
const MAX_NATIVE_SCREENS = 16;
const MAX_NATIVE_DESKTOPS = 4096;
const MAX_NATIVE_WINDOWS = 10000;
const MAX_NATIVE_WINDOW_DESKTOPS = 4096;

type NativeReadProp = WorldNativeEnv["readProp"];

export function liveWindowId(readProp: NativeReadProp, ref: object): string | null {
    // Canonical native-id form (braced UUIDs unwrap to bare opaque ids),
    // shared with the observer: raw live ids are never compared directly.
    try {
        return normalizeNativeId(readProp(ref, "internalId"));
    } catch (error) {
        void error;
        return null;
    }
}

export function isLiveWindowListed(surface: object, readProp: NativeReadProp, ref: object): boolean {
    const id = liveWindowId(readProp, ref);
    if (id === null) {
        return false;
    }
    try {
        const fn = readProp(surface, "windowList");
        if (typeof fn !== "function") {
            return false;
        }
        const list = decodeList(Reflect.apply(fn as (...a: ReadonlyArray<never>) => unknown, surface, []), MAX_NATIVE_WINDOWS);
        if (list === null) {
            return false;
        }
        for (const item of list) {
            if (typeof item === "object" && item !== null && liveWindowId(readProp, item) === id) {
                return true;
            }
        }
        return false;
    } catch (error) {
        void error;
        return false;
    }
}

// Positive shown-state witness for a lifetime the caller has live-listed.
// KWin filters off-desktop, hidden, minimized and show-desktop-hidden
// windows. A negative count includes occluded matches; absence is unknown.
export function windowAtIncludesLifetime(
    surface: object, readProp: NativeReadProp, win: string, x: number, y: number,
): boolean {
    try {
        const windowAt = readProp(surface, "windowAt");
        if (typeof windowAt !== "function") return false;
        const items = decodeList(Reflect.apply(windowAt, surface, [{ x, y }, -1]), MAX_NATIVE_WINDOWS);
        return items !== null && items.some((item) =>
            typeof item === "object" && item !== null && liveWindowId(readProp, item) === win,
        );
    } catch (error) {
        void error;
        return false;
    }
}

export function createWorldNativeToggles(env: WorldNativeEnv): WorldNativeToggles {
    const { surface, log, token, readProp } = env;
    const debugOn = (): boolean => env.isDebugEnabled?.() ?? true;

    const isListed = (ref: object): boolean => {
        // Stable-id liveness: the scripting engine renews wrappers per
        // enumeration, so ref identity never survives a call.
        return isLiveWindowListed(surface, readProp, ref);
    };

    // B9 deferred maximized-unfloat (D1): the native `setMaximize`
    // settles asynchronously on the live host (`maximizeMode` 3->0
    // arrives after the setter returns), so an immediate same-stack
    // readback always misreads still-maximized and discards the live
    // settlement. Clear exactly once, then terminate on the FIRST fresh
    // accepted full-state report after the clear (the existing
    // invalidate+scheduleDispatch already schedules that observation; no
    // new timers, no retries, no per-window signal listening). An
    // unconfirmed clear ends the attempt and a later explicit press may
    // retry. No TS tiling policy: the core owns admission through the
    // submitted command. Stable canonical ids only, never ref identity
    // (wrappers renew per enumeration).
    let pendingUnfloat: { win: string; label: string; scope: string } | null = null;

    // Live scope (`out/ws`) of a ref through the exact KWin names,
    // mirroring the apply host: null when unreadable (arm refuses).
    const readScopeOf = (ref: object): string | null => {
        try {
            const outputRaw = readProp(ref, "output");
            const out = typeof outputRaw === "object" && outputRaw !== null
                ? readProp(outputRaw as object, "name")
                : null;
            const members = decodeList(readProp(ref, "desktops"), MAX_NATIVE_WINDOW_DESKTOPS);
            if (typeof out !== "string" || members === null) {
                return null;
            }
            for (const m of members) {
                if (typeof m === "object" && m !== null) {
                    const id = readProp(m as object, "id");
                    if (isOpaqueId(id)) {
                        return `${out}/${id as string}`;
                    }
                }
            }
            return null;
        } catch (error) {
            void error;
            return null;
        }
    };

    const dropPending = (): void => {
        pendingUnfloat = null;
    };

    const cancelPending = (cause: string): void => {
        const pending = pendingUnfloat;
        if (pending === null) {
            return;
        }
        dropPending();
        log(`omnitiler:world:float-refused-maximize-clear window=${token(pending.win)} cause=${cause}`);
        env.shortcutFailed(pending.label);
    };

    const cancelPendingSilent = (cause: string): void => {
        const pending = pendingUnfloat;
        if (pending === null) {
            return;
        }
        const win = pending.win;
        dropPending();
        if (debugOn()) {
            log(`omnitiler:world:float-unfloat-maximize-clear window=${token(win)} outcome=${cause}`);
        }
    };

    // First-report settlement boundary (called once with the first
    // accepted full-state report after the issued clear; entry calls it
    // at most once per armed attempt because every outcome below drops
    // the pending state). Scope comes from the actual current capture;
    // overlays, maximize, and frames read live.
    const pollPendingUnfloat = (fresh: WorldObservation, gesture: boolean): void => {
        const pending = pendingUnfloat;
        if (pending === null) {
            return;
        }
        const win = pending.win;
        dropPending();
        const refuse = (cause: string): void => {
            log(`omnitiler:world:float-refused-maximize-clear window=${token(win)} cause=${cause}`);
            env.shortcutFailed(pending.label);
        };
        if (env.isWorldBusy()) {
            refuse("busy");
            return;
        }
        if (gesture) {
            refuse("gesture-raced");
            return;
        }
        if (env.activeWindowId() !== win) {
            refuse("focus-raced");
            return;
        }
        let live: object | null = null;
        try {
            live = env.liveRefById(win);
        } catch (error) {
            void error;
            live = null;
        }
        if (live === null || !isListed(live)) {
            refuse("observe-missing");
            return;
        }
        let scope: string | null = null;
        for (const domain of fresh.domains) {
            for (const entry of domain.windows) {
                if (entry.win === win) {
                    scope = `${domain.id}/${entry.ws}`;
                    break;
                }
            }
            if (scope !== null) {
                break;
            }
        }
        if (scope === null) {
            refuse("observe-missing");
            return;
        }
        if (scope !== pending.scope) {
            refuse("scope-raced");
            return;
        }
        if (readFullscreen(readProp, live) === true) {
            refuse("fullscreen-raced");
            return;
        }
        if (!env.isFloating(win)) {
            refuse("floating-lost");
            return;
        }
        const maximized = readMaximized(readProp, live);
        if (maximized !== false) {
            refuse(maximized === null ? "observe-missing" : "still-maximized");
            return;
        }
        let frame: { x: number; y: number; w: number; h: number } | null = null;
        try {
            frame = env.readLiveRect(live);
        } catch (error) {
            void error;
            frame = null;
        }
        if (frame === null) {
            refuse("unreadable");
            return;
        }
        const rect: [number, number, number, number] = [frame.x, frame.y, frame.w, frame.h];
        if (!env.submitSettledCommand(
            { op: "toggle-float", win, rect },
            "float",
        )) {
            refuse("submit-refused");
            return;
        }
        if (debugOn()) {
            log(`omnitiler:world:float-unfloat-maximize-clear window=${token(win)} outcome=observed-cleared`);
        }
    };

    const cancelPendingUnfloat = (cause?: string): void => {
        if (pendingUnfloat === null) {
            return;
        }
        if (cause === undefined) {
            dropPending();
            return;
        }
        if (cause === "newer-input") {
            cancelPendingSilent("newer-input-superseded");
            return;
        }
        cancelPending(cause);
    };

    // Float toggle with B9 maximized-unfloat parity (native only): maximize
    // clear first (when a floating maximized non-fullscreen window needs
    // it), otherwise submit the toggle-float operation FIFO. Fullscreen
    // never refuses: explicit
    // intent routes through core, which owns base membership beneath the
    // retained overlay (siblings reflow, subject takes no writes per D5).
    // Rect capture follows legacy frame semantics, except fullscreen
    // never captures the observed fullscreen frame as a retained float
    // frame: float selects the session-retained placement (the request
    // carries no rect, so the session never recomputes a center for a
    // window that has floated before); unfloat carries the live frame
    // rect so a user-moved/resized float is retained for the next float,
    // but a fullscreen subject carries no rect so the durable placement
    // survives the round trip. A refused setter fails closed with no
    // command; an issued clear defers the command until observed
    // settlement (no same-stack readback: async KWin settlement arrives
    // after the setter returns).
    const submitFloat = (label: string): boolean => {
        const w = env.activeWindowId();
        const ref = env.activeWindowRef();
        if (w === null || ref === null) {
            if (pendingUnfloat !== null) {
                cancelPendingSilent("newer-input-superseded");
            }
            env.shortcutFailed(label);
            return false;
        }
        // When prior commands or a capture flight are outstanding, press-time
        // subject flags/rects cannot be trusted for execution-time currentFocus:
        // queue FIFO with rect=null and no eager native maximize clear.
        if (env.isWorldBusy()) {
            if (pendingUnfloat !== null) {
                cancelPendingSilent("newer-input-superseded");
            }
            if (!env.submitCommand({ op: "toggle-float", win: w, rect: null }, "float")) {
                env.shortcutFailed(label);
                return false;
            }
            return true;
        }
        const fullscreen = readFullscreen(readProp, ref);
        const floating = env.isFloating(w);
        const maximized = readMaximized(readProp, ref);
        if (env.pressIsCurrent?.() === false) {
            env.shortcutFailed(label);
            return false;
        }
        if (floating && maximized === true && fullscreen === false) {
            if (pendingUnfloat !== null) {
                cancelPendingSilent("newer-input-superseded");
            }
            if (debugOn()) {
                log(`omnitiler:world:float-unfloat-maximize-clear window=${token(w)} outcome=issued`);
            }
            env.invalidate();
            let invoked = false;
            try {
                invoked = invokeMaximize(readProp, ref, false);
            } catch (error) {
                void error;
                invoked = false;
            }
            if (!invoked) {
                log(`omnitiler:world:float-refused-maximize-clear window=${token(w)} cause=native-write-refused`);
                env.shortcutFailed(label);
                return false;
            }
            // Arm scope fences the continuation to the current capture:
            // an unreadable scope refuses immediately (unobserved).
            const scope = readScopeOf(ref);
            if (scope === null) {
                log(`omnitiler:world:float-refused-maximize-clear window=${token(w)} cause=observe-missing`);
                env.shortcutFailed(label);
                return false;
            }
            env.scheduleDispatch();
            pendingUnfloat = { win: w, label, scope };
            return true;
        }
        if (pendingUnfloat !== null) {
            cancelPendingSilent("newer-input-superseded");
        }
        // Unfloat carries the live frame, except a fullscreen subject
        // carries no rect (D5: the observed fullscreen frame is never the
        // retained float frame); float carries no rect (session retained
        // placement wins, never a recomputed center).
        let rect: [number, number, number, number] | null = null;
        if (floating && fullscreen !== true && env.useSealedFloat?.() !== true) {
            let live: { x: number; y: number; w: number; h: number } | null = null;
            try {
                live = env.readLiveRect(ref);
            } catch (error) {
                void error;
                live = null;
            }
            if (live === null) {
                log(`omnitiler:world:float-refused-unreadable window=${token(w)}`);
                env.shortcutFailed(label);
                return false;
            }
            rect = [live.x, live.y, live.w, live.h];
        }
        if (!env.submitCommand({ op: "toggle-float", win: w, rect }, "float")) {
            env.shortcutFailed(label);
            return false;
        }
        return true;
    };

    return { submitFloat, pollPendingUnfloat, cancelPendingUnfloat };
}

// Native host bindings for the shared apply loop (moved verbatim from the
// production entry): every live read and setter the accepted reply actuates
// through. Minimal injected context is the live surface plus the reflective
// reader; lifecycle state and flight ordering stay owned by the entry, which
// spreads this host into its single applyWorldReply call. No copied state.
export type WorldApplyHost = Omit<ApplyEnv, "state" | "observation" | "reply" | "dispatchWatermark" | "takeResult" | "log" | "switchView"> & {
    readRosterWitness: () => WorldRosterWitness | null;
    resolveRosterWindow: (win: string) => object | null;
    readRosterHome: (ref: object) => { out: string; native: string } | null;
    rosterMemberWritable: (ref: object) => boolean;
    switchView: (desktopRef: object, outRef: object, nativePerOutput?: boolean) => boolean;
};

export function createWorldApplyHost(
    surface: object,
    readProp: (value: object, property: string) => unknown,
    optionsSource?: unknown,
    log?: (line: string) => void,
): WorldApplyHost {
    const desktopIds = (ref: object): string[] | null => {
        const list = decodeList(readProp(ref, "desktops"), MAX_NATIVE_WINDOW_DESKTOPS);
        if (list === null) return null;
        const ids: string[] = [];
        for (const value of list) {
            if (typeof value !== "object" || value === null) return null;
            const id = readProp(value, "id");
            if (!isOpaqueId(id) || ids.includes(id as string)) return null;
            ids.push(id as string);
        }
        return ids;
    };
    const windowOutput = (ref: object): string | null => {
        const output = readProp(ref, "output");
        if (typeof output !== "object" || output === null) return null;
        const name = readProp(output, "name");
        return isOpaqueId(name) ? name as string : null;
    };
    // Reuse the roster index only between setters in an apply pass.
    // Re-entrant reads during a setter and reads outside a pass never
    // populate it. Witness and removal reads always enumerate afresh.
    interface ListedSnapshot {
        byId: Map<string, object>;
        duplicates: Set<string>;
    }
    let listedPassDepth = 0;
    let listedSnapshot: ListedSnapshot | null = null;
    let mutationDepth = 0;
    const invalidateListed = (): void => {
        listedSnapshot = null;
    };
    const mutating = <Args extends unknown[], Result>(fn: (...args: Args) => Result) =>
        (...args: Args): Result => {
            mutationDepth += 1;
            invalidateListed();
            try {
                return fn(...args);
            } finally {
                mutationDepth -= 1;
                invalidateListed();
            }
        };
    const freshListedSnapshot = (): ListedSnapshot | null => {
        try {
            const windowList = readProp(surface, "windowList");
            if (typeof windowList !== "function") return null;
            const list = decodeList(
                Reflect.apply(windowList as (...a: ReadonlyArray<never>) => unknown, surface, []),
                MAX_NATIVE_WINDOWS,
            );
            if (list === null) return null;
            const byId = new Map<string, object>();
            const duplicates = new Set<string>();
            for (const item of list) {
                if (typeof item !== "object" || item === null) continue;
                const id = liveWindowId(readProp, item);
                if (id === null) continue;
                if (byId.has(id)) {
                    duplicates.add(id);
                } else {
                    byId.set(id, item);
                }
            }
            return { byId, duplicates };
        } catch (error) {
            void error;
            return null;
        }
    };
    const listedSnapshotNow = (): ListedSnapshot | null => {
        if (mutationDepth === 0 && listedPassDepth > 0 && listedSnapshot !== null) {
            return listedSnapshot;
        }
        const fresh = freshListedSnapshot();
        if (fresh === null) {
            listedSnapshot = null;
            return null;
        }
        if (listedPassDepth > 0 && mutationDepth === 0) {
            listedSnapshot = fresh;
        }
        return fresh;
    };
    const hostIsListed = (ref: object): boolean => {
        const id = liveWindowId(readProp, ref);
        if (id === null) {
            return false;
        }
        const snapshot = listedSnapshotNow();
        return snapshot !== null && snapshot.byId.has(id);
    };
    return {
        beginWindowListPass: () => {
            listedPassDepth += 1;
        },
        endWindowListPass: () => {
            if (listedPassDepth > 0) {
                listedPassDepth -= 1;
            }
            if (listedPassDepth === 0) {
                listedSnapshot = null;
            }
        },
        resolveRosterWindow: (win) => {
            const snapshot = listedSnapshotNow();
            if (snapshot === null || snapshot.duplicates.has(win)) return null;
            return snapshot.byId.get(win) ?? null;
        },
        readRosterHome: (ref) => {
            try {
                if (!hostIsListed(ref) || readProp(ref, "onAllDesktops") !== false) {
                    return null;
                }
                const out = windowOutput(ref);
                const ids = desktopIds(ref);
                return out !== null && ids?.length === 1 ? { out, native: ids[0] as string } : null;
            } catch (_error) {
                return null;
            }
        },
        rosterMemberWritable: (ref) => {
            try {
                return hostIsListed(ref) &&
                    readProp(ref, "managed") !== false && readProp(ref, "deleted") !== true &&
                    readProp(ref, "modal") !== true && readProp(ref, "transient") !== true &&
                    readProp(ref, "transientFor") == null && readProp(ref, "onAllDesktops") === false &&
                    readProp(ref, "minimized") === false && readProp(ref, "fullScreen") === false &&
                    (readProp(ref, "maximizeMode") ?? 0) === 0 && desktopIds(ref)?.length === 1;
            } catch (_error) {
                return false;
            }
        },
        readRosterWitness: () => {
            try {
                // Only a successful fresh witness can replace the index.
                invalidateListed();
                const desktops = decodeList(readProp(surface, "desktops"), MAX_NATIVE_DESKTOPS);
                const screens = decodeList(readProp(surface, "screens"), MAX_NATIVE_SCREENS);
                const windowList = readProp(surface, "windowList");
                if (desktops === null || screens === null || typeof windowList !== "function") return null;
                const windows = decodeList(Reflect.apply(windowList, surface, []), MAX_NATIVE_WINDOWS);
                if (windows === null) return null;
                const indexById = new Map<string, object>();
                const indexDuplicates = new Set<string>();
                const indexAdd = (id: string | null, ref: object): void => {
                    if (id === null) return;
                    if (indexById.has(id)) {
                        indexDuplicates.add(id);
                    } else {
                        indexById.set(id, ref);
                    }
                };
                const order: string[] = [];
                const occupants = new Map<string, Map<string, string>>();
                for (const desktop of desktops) {
                    if (typeof desktop !== "object" || desktop === null) return null;
                    const native = readProp(desktop, "id");
                    if (!isOpaqueId(native) || occupants.has(native as string)) return null;
                    order.push(native as string);
                    occupants.set(native as string, new Map());
                }
                const currents = new Map<string, string>();
                for (const screen of screens) {
                    if (typeof screen !== "object" || screen === null) return null;
                    const out = readProp(screen, "name");
                    const current = readDesktopForOutput(surface, screen);
                    if (!isOpaqueId(out) || current === null || !occupants.has(current.id) ||
                        currents.has(out as string)) return null;
                    currents.set(out as string, current.id);
                }
                const classified = new Set<string>();
                for (const window of windows) {
                    if (typeof window !== "object" || window === null) return null;
                    const sticky = readProp(window, "onAllDesktops");
                    if (sticky === true) {
                        indexAdd(liveWindowId(readProp, window), window);
                        continue;
                    }
                    if (sticky !== false) return null;
                    const win = liveWindowId(readProp, window);
                    const out = windowOutput(window);
                    const ids = desktopIds(window);
                    if (win === null || out === null || ids === null || ids.length === 0 ||
                        classified.has(win)) return null;
                    classified.add(win);
                    indexAdd(win, window);
                    for (const native of ids) {
                        const homes = occupants.get(native);
                        if (homes === undefined) return null;
                        homes.set(win, out);
                    }
                }
                if (listedPassDepth > 0 && mutationDepth === 0) {
                    listedSnapshot = { byId: indexById, duplicates: indexDuplicates };
                }
                return { order, currents, occupants };
            } catch (_error) {
                return null;
            }
        },
        isStillListed: (ref) => {
            // Stable-id liveness (see isLiveWindowListed): ref identity
            // never survives a scripting-engine enumeration. Ordinary
            // fences keep the original short-circuit enumeration.
            return isLiveWindowListed(surface, readProp, ref);
        },
        readActiveWindowId: () => {
            // Fresh exact native foreground id for focus pre/post
            // correlation: the live `surface.activeWindow` translated
            // through the stable internalId, or null when unreadable or
            // absent. Facts only, never a verdict.
            try {
                const active = readProp(surface, "activeWindow");
                if (typeof active !== "object" || active === null) {
                    return null;
                }
                return liveWindowId(readProp, active);
            } catch (error) {
                void error;
                return null;
            }
        },
        readWindowId: (ref) => {
            // Fresh exact native id for one live ref (the QUuid
            // internalId CONSTANT source, normalized): null when
            // unreadable. Lets arrival sampling bind the expected subject
            // id to the ref's actual lifetime instead of trusting the
            // listing alone.
            try {
                return liveWindowId(readProp, ref);
            } catch (error) {
                void error;
                return null;
            }
        },
        readLiveRect: (ref) => {
            try {
                const g = readProp(ref, "frameGeometry") as Record<string, unknown> | undefined;
                if (typeof g !== "object" || g === null) {
                    return null;
                }
                const x = g["x"];
                const y = g["y"];
                const w = g["width"] !== undefined ? g["width"] : g["w"];
                const h = g["height"] !== undefined ? g["height"] : g["h"];
                if (typeof x !== "number" || typeof y !== "number" || typeof w !== "number" || typeof h !== "number") {
                    return null;
                }
                return { x: Math.round(x), y: Math.round(y), w: Math.round(w), h: Math.round(h) };
            } catch (error) {
                void error;
                return null;
            }
        },
        readLiveMembership: (ref) => {
            try {
                const outputRaw = readProp(ref, "output");
                const out = typeof outputRaw === "object" && outputRaw !== null
                    ? readProp(outputRaw as object, "name")
                    : null;
                const members = decodeList(readProp(ref, "desktops"), MAX_NATIVE_WINDOW_DESKTOPS);
                let ws: string | null = null;
                if (members !== null) {
                    for (const m of members) {
                        if (typeof m === "object" && m !== null) {
                            const id = readProp(m as object, "id");
                            if (isOpaqueId(id)) {
                                ws = id as string;
                                break;
                            }
                        }
                    }
                }
                if (typeof out !== "string" || ws === null) {
                    return null;
                }
                return { out, ws };
            } catch (error) {
                void error;
                return null;
            }
        },
        readLivePinnedMembership: (ref) => {
            // Provable pinned shape only: exact `onAllDesktops: true`
            // with a decoded EMPTY native desktop list on a named
            // output. Anything else (non-empty or unreadable desktops,
            // alias-only pin, missing output) is unproven and rides
            // null, never a guess. Focus lane only; ordinary live
            // membership above stays strict.
            try {
                if (readProp(ref, "onAllDesktops") !== true) {
                    return null;
                }
                const members = decodeList(readProp(ref, "desktops"), MAX_NATIVE_WINDOW_DESKTOPS);
                if (members === null || members.length !== 0) {
                    return null;
                }
                const outputRaw = readProp(ref, "output");
                const out = typeof outputRaw === "object" && outputRaw !== null
                    ? readProp(outputRaw as object, "name")
                    : null;
                if (typeof out !== "string" || out === "") {
                    return null;
                }
                return { out };
            } catch (error) {
                void error;
                return null;
            }
        },
        readLiveSafety: (ref) => {
            // Native overlay lifetime at setter time, using the exact KWin
            // property names (`fullScreen`, `maximizeMode`, `onAllDesktops`,
            // `minimized`, required native bool `hidden` at pinned v6.7.4):
            // the offline lowercase aliases apply only when
            // the native read is absent or type-invalid, never overriding a
            // well-typed native read. Native hidden aliases into live
            // minimized (immediate eligibility, not native minimization);
            // a missing/unreadable hidden fails the whole result (null),
            // never a false minimized. Reads stay lazy and in native-first
            // order; any throw fails the whole safety result (null), never
            // a single field.
            try {
                const boolOrNull = (value: unknown): boolean | null =>
                    typeof value === "boolean" ? value : null;
                const modeRaw = readProp(ref, "maximizeMode");
                const maximized = typeof modeRaw === "number"
                    ? modeRaw !== 0
                    : boolOrNull(readNativeAlias(readProp, ref, "maximized"));
                const minimizedRaw = readProp(ref, "minimized");
                const hiddenRaw = readProp(ref, "hidden");
                if (typeof hiddenRaw !== "boolean") {
                    return null;
                }
                const minimizedBase = boolOrNull(minimizedRaw);
                const minimized = minimizedBase === null
                    ? (hiddenRaw ? true : null)
                    : (minimizedBase || hiddenRaw);
                const fullScreenRaw = readProp(ref, "fullScreen");
                const fullscreen = boolOrNull(typeof fullScreenRaw === "boolean"
                    ? fullScreenRaw
                    : readNativeAlias(readProp, ref, "fullscreen"));
                const allDesktopsRaw = readProp(ref, "onAllDesktops");
                const sticky = boolOrNull(typeof allDesktopsRaw === "boolean"
                    ? allDesktopsRaw
                    : readNativeAlias(readProp, ref, "sticky"));
                return {
                    minimized,
                    fullscreen,
                    maximized,
                    sticky,
                };
            } catch (error) {
                void error;
                return null;
            }
        },
        readLiveVisibility: (ref) => {
            // Narrow synchronous visibility facts for arrival brackets
            // only: RAW native `minimized` plus RAW native `hidden`
            // (`m_hidden`, distinct from minimized) plus the live frame
            // centre through `workspace.windowAt(point, -1)`. `visible`
            // is false only on proven minimized||hostHidden, true only on
            // a positive hit-test naming the exact listed live lifetime
            // among ALL matches (the host filters deleted, minimized,
            // hidden, show-desktop-hidden, off-desktop and off-activity
            // windows before hit-testing, and a negative count returns
            // every match, so occlusion cannot falsify a positive).
            // Absence or any unreadability of the witness rides null,
            // never false and never a shown verdict by default. Facts
            // only, never a readiness verdict.
            try {
                const minimizedRaw = readProp(ref, "minimized");
                const hiddenRaw = readProp(ref, "hidden");
                const minimized = typeof minimizedRaw === "boolean" ? minimizedRaw : null;
                const hostHidden = typeof hiddenRaw === "boolean" ? hiddenRaw : null;
                if (minimized === true || hostHidden === true) {
                    return { minimized, hostHidden, visible: false };
                }
                const g = readProp(ref, "frameGeometry") as Record<string, unknown> | undefined;
                if (typeof g !== "object" || g === null) {
                    return { minimized, hostHidden, visible: null };
                }
                const x = g["x"];
                const y = g["y"];
                const w = g["width"] !== undefined ? g["width"] : g["w"];
                const h = g["height"] !== undefined ? g["height"] : g["h"];
                if (typeof x !== "number" || typeof y !== "number" || typeof w !== "number" || typeof h !== "number") {
                    return { minimized, hostHidden, visible: null };
                }
                const want = liveWindowId(readProp, ref);
                const visible = want !== null
                    && windowAtIncludesLifetime(surface, readProp, want, x + w / 2, y + h / 2)
                    && isLiveWindowListed(surface, readProp, ref)
                    ? true : null;
                return { minimized, hostHidden, visible };
            } catch (error) {
                void error;
                return null;
            }
        },
        setGeometry: mutating((ref, rect) => {
            // Setter throws propagate to the apply loop, which
            // holds the attempt ambiguous (a throw may have
            // acted); only an explicit false with fresh proof
            // of no change settles refused.
            const setter = readProp(ref, "frameGeometry");
            void setter;
            return Reflect.set(ref, "frameGeometry", { x: rect.x, y: rect.y, width: rect.w, height: rect.h });
        }),
        setMembership: mutating((ref, wsNativeId, wsRef) => {
            if (wsRef === null) {
                return false;
            }
            void wsNativeId;
            return Reflect.set(ref, "desktops", [wsRef]);
        }),
        sendToOutput: mutating((ref, outRef) => {
            if (outRef === null) {
                return false;
            }
            const fn = readProp(surface, "sendClientToScreen");
            if (typeof fn !== "function") {
                return false;
            }
            Reflect.apply(fn as (...a: ReadonlyArray<never>) => unknown, surface, [ref, outRef]);
            return true;
        }),
        resolveOutput: (out) => {
            try {
                const screens = decodeList(readProp(surface, "screens"), MAX_NATIVE_SCREENS);
                if (screens === null) {
                    return null;
                }
                for (const s of screens) {
                    if (typeof s === "object" && s !== null && readProp(s as object, "name") === out) {
                        return s as object;
                    }
                }
                return null;
            } catch (error) {
                void error;
                return null;
            }
        },
        resolveDesktop: (wsId) => {
            try {
                const all = decodeList(readProp(surface, "desktops"), MAX_NATIVE_DESKTOPS);
                if (all === null) {
                    return null;
                }
                for (const d of all) {
                    if (typeof d === "object" && d !== null && readProp(d as object, "id") === wsId) {
                        return d as object;
                    }
                }
                return null;
            } catch (error) {
                void error;
                return null;
            }
        },
        switchView: mutating((desktopRef, outRef, nativePerOutput) => {
            try {
                return writeDesktopForOutput(surface, desktopRef, outRef, nativePerOutput, optionsSource, log);
            } catch (error) {
                void error;
                return false;
            }
        }),
        createDesktop: mutating((position, name) => {
            const fn = readProp(surface, "createDesktop");
            if (typeof fn !== "function") {
                throw new Error("createDesktop-unavailable");
            }
            // KWin 6.7 void API: required zero-based position in [0, count]
            // plus name, returns nothing. Throws (including Insufficient
            // arguments) propagate so the apply loop records the truthful
            // setter and either proves causally same-turn or defers the
            // execution evidence; no return value is ever read.
            Reflect.apply(fn as (...a: ReadonlyArray<unknown>) => unknown, surface, [position, name]);
        }),
        listDesktops: () => {
            try {
                const all = decodeList(readProp(surface, "desktops"), MAX_NATIVE_DESKTOPS);
                if (all === null || all.length === 0) {
                    return null;
                }
                const out: Array<{ id: string; name: string }> = [];
                for (const d of all) {
                    if (typeof d !== "object" || d === null) {
                        return null;
                    }
                    const id = readProp(d as object, "id");
                    const name = readProp(d as object, "name");
                    if (!isOpaqueId(id) || typeof name !== "string") {
                        return null;
                    }
                    out.push({ id: id as string, name });
                }
                return out;
            } catch (error) {
                void error;
                return null;
            }
        },
        renameDesktop: mutating((nativeId, name) => {
            // Scripted rename through the writable `VirtualDesktop.name`
            // Q_PROPERTY (WRITE `setName`, pinned v6.7.5
            // `src/virtualdesktops.h:60`): the apply loop calls this only
            // for a newly-created exactly-attributed desktop while it still
            // carries its logical token, never for adopted or existing
            // desktops. Truthful read-back decides; any failure keeps the
            // id-based creation proof (the caller never re-creates).
            try {
                const all = decodeList(readProp(surface, "desktops"), MAX_NATIVE_DESKTOPS);
                if (all === null) {
                    return false;
                }
                for (const d of all) {
                    if (typeof d === "object" && d !== null && readProp(d as object, "id") === nativeId) {
                        let ok = false;
                        try {
                            ok = Reflect.set(d as object, "name", name);
                        } catch (error) {
                            void error;
                            ok = false;
                        }
                        if (!ok) {
                            return false;
                        }
                        try {
                            return readProp(d as object, "name") === name;
                        } catch (error) {
                            void error;
                            return false;
                        }
                    }
                }
                return false;
            } catch (error) {
                void error;
                return false;
            }
        }),
        removeDesktop: mutating((nativeId) => {
            try {
                const fn = readProp(surface, "removeDesktop");
                const all = decodeList(readProp(surface, "desktops"), MAX_NATIVE_DESKTOPS);
                if (typeof fn !== "function" || all === null) {
                    return false;
                }
                for (const d of all) {
                    if (typeof d === "object" && d !== null && readProp(d as object, "id") === nativeId) {
                        Reflect.apply(fn as (...a: ReadonlyArray<never>) => unknown, surface, [d]);
                        return true;
                    }
                }
                return false;
            } catch (error) {
                void error;
                return false;
            }
        }),
        focusWindow: mutating((ref) => {
            return Reflect.set(surface, "activeWindow", ref) || false;
        }),
        desktopOccupants: (nativeId) => {
            try {
                const fn = readProp(surface, "windowList");
                if (typeof fn !== "function") {
                    return { total: 0, readable: false };
                }
                const list = decodeList(Reflect.apply(fn as (...a: ReadonlyArray<never>) => unknown, surface, []), MAX_NATIVE_WINDOWS);
                if (list === null) {
                    return { total: 0, readable: false };
                }
                let total = 0;
                for (const item of list) {
                    if (typeof item !== "object" || item === null) {
                        return { total: 0, readable: false };
                    }
                    // On-all-desktops windows (panels, docks, user sticky) never
                    // occupy any desktop: deleting a globally-empty desktop
                    // moves none. Every other shape still counts, so ordinary
                    // and subset memberships keep their veto.
                    const sticky = readProp(item as object, "onAllDesktops");
                    if (sticky === true) {
                        continue;
                    }
                    const members = decodeList(readProp(item as object, "desktops"), MAX_NATIVE_WINDOW_DESKTOPS);
                    if (members === null) {
                        return { total: 0, readable: false };
                    }
                    if (members.length === 0) {
                        total += 1;
                        continue;
                    }
                    if (typeof sticky !== "boolean") {
                        return { total: 0, readable: false };
                    }
                    let found = false;
                    for (const m of members) {
                        if (typeof m !== "object" || m === null) {
                            return { total: 0, readable: false };
                        }
                        const id = readProp(m as object, "id");
                        if (!isOpaqueId(id)) return { total: 0, readable: false };
                        if (id === nativeId) found = true;
                    }
                    if (found) total += 1;
                }
                return { total, readable: true };
            } catch (error) {
                void error;
                return { total: 0, readable: false };
            }
        },
        desktopVisible: (nativeId) => {
            // Per-output current visibility (6.7 helper
            // owned): a desktop is visible when it is current
            // on ANY live output. Legacy-shared hosts read
            // the shared currentDesktop through the same
            // helper. Null when unreadable (keeps).
            try {
                const screens = decodeList(readProp(surface, "screens"), MAX_NATIVE_SCREENS);
                if (screens === null || screens.length === 0) {
                    return null;
                }
                let readable = true;
                for (const s of screens) {
                    if (typeof s !== "object" || s === null) {
                        readable = false;
                        continue;
                    }
                    let cur: { id: string } | null = null;
                    try {
                        cur = readDesktopForOutput(surface, s as object);
                    } catch (error) {
                        void error;
                        cur = null;
                    }
                    if (cur === null) {
                        readable = false;
                        continue;
                    }
                    if (cur.id === nativeId) {
                        return true;
                    }
                }
                return readable ? false : null;
            } catch (error) {
                void error;
                return null;
            }
        },
        desktopById: (nativeId) => {
            try {
                const all = decodeList(readProp(surface, "desktops"), MAX_NATIVE_DESKTOPS);
                if (all === null) {
                    return null;
                }
                for (const d of all) {
                    if (typeof d === "object" && d !== null && readProp(d as object, "id") === nativeId) {
                        return d as object;
                    }
                }
                return null;
            } catch (error) {
                void error;
                return null;
            }
        },
        readLiveView: (out) => {
            // Per-output live view (6.7): the exact current
            // desktop on `out`, or null when unreadable.
            // Follow/view/migration proof uses this, never
            // any-output visibility.
            try {
                const screens = decodeList(readProp(surface, "screens"), MAX_NATIVE_SCREENS);
                if (screens === null) {
                    return null;
                }
                for (const s of screens) {
                    if (typeof s !== "object" || s === null) {
                        continue;
                    }
                    if (readProp(s as object, "name") !== out) {
                        continue;
                    }
                    try {
                        const cur = readDesktopForOutput(surface, s as object);
                        return cur === null ? null : cur.id;
                    } catch (error) {
                        void error;
                        return null;
                    }
                }
                return null;
            } catch (error) {
                void error;
                return null;
            }
        },
        clearMaximized: mutating((ref) => {
            // Exact KWin nonactivating maximize clear through the pinned
            // v6.7.4 Q_INVOKABLE (`src/window.h:1107`
            // `setMaximize(bool, bool, const RectF &)`; maximizeMode is
            // read-only from scripts, so this is the only script write).
            // Missing method fails closed (false); throws propagate so the
            // apply loop records the truthful setter. The caller proves
            // through the `maximizeMode` readback, never this boolean.
            const method = readProp(ref, "setMaximize");
            if (typeof method !== "function") {
                return false;
            }
            Reflect.apply(method as (...a: ReadonlyArray<unknown>) => unknown, ref, [false, false]);
            return true;
        }),
        minDesktops: 2,
    };
}
