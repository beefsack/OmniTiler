// GNOME Shell extension entry (GNOME 48-51, Wayland only):
// enable/disable lifecycle, the observe -> capture -> apply loop over
// the shared v4 client, DisplayConfig output identity, and fail-open
// teardown. No layout policy lives here: the broker/core owns every
// decision; this module only moves native facts up and core targets
// down, and every failure path hides nothing and closes nothing
// (windows stay visible and usable when disabled). Recovery is owned
// here (event-driven bindAndPump); the client stays primitive-only.

import Gio from "gi://Gio";
import GLib from "gi://GLib";
import Meta from "gi://Meta";
import * as Main from "resource:///org/gnome/shell/ui/main.js";
import Extension from "resource:///org/gnome/shell/extensions/extension.js";
import type { WindowLike, WorkspaceLike } from "gi://Meta";
import type {
    ApplicationIdentity,
    HostCapabilities,
    WorldFrameAttempt,
    WorldMemberAttempt,
    WorldFocusFeedback,
    WorldStateAttempt,
    WorldViewAttempt,
    WorldWindowFact,
    WorldReportV4Input,
    WorldReply,
} from "../../ts/world-client/src/index";
import { buildWorldReportV4InnerJson } from "../../ts/world-client/src/index";
import { GnomeWorldClient } from "./world-client";
import { createGioDbusTransport } from "./dbus-client";
import { applyWorldReply, type ApplyHost } from "./apply";
import { compatIsWaylandCompositor, readFrameRect, readMaximized } from "./compat";
import {
    appIdFor,
    captureObservation,
    normalizeScopeClassList,
    outputIdForConnector,
    readBakedScopeClass,
    stableSequenceId,
    windowLivenessOk,
    workspaceLivenessOk,
    WorkspaceLifetimeIds,
    type DisplayConfigState,
    type ObserveSnapshot,
    type OutputIdentityRow,
    type ShellHost,
    type ObservedWindowFact,
} from "./observe";
import { createOmnitilerLogger, silentLogger, type OmnitilerLogger } from "./log";

declare const global: {
    display: import("gi://Meta").DisplayLike;
    backend: import("gi://Meta").BackendLike;
    workspace_manager: import("gi://Meta").WorkspaceManagerLike;
};

const MUTTER_SCHEMA = "org.gnome.mutter";
const DISPLAY_CONFIG_SERVICE = "org.gnome.Mutter.DisplayConfig";
const DISPLAY_CONFIG_INTERFACE = "org.gnome.Mutter.DisplayConfig";
const DISPLAY_CONFIG_PATH = "/org/gnome/Mutter/DisplayConfig";
const MAX_BIND_ATTEMPTS = 3;
const MAX_CAPTURE_ROUNDS = 32;
const MAX_RETAINED_PER_LANE = 1024;

export const GNOME_UNAVAILABLE_FACTS: ReadonlyArray<string> = [
    "privileged",
    "activationInhibited",
    "toolWindow",
    "owned",
    "executable",
    "processId",
    "activationPolicy",
    "layer",
    "shellSurface",
];

export function gnomeCapabilities(workspacesOnlyOnPrimary: boolean, dynamicWorkspaces: boolean): HostCapabilities {
    return {
        hostOwned: true,
        equalCount: false,
        sharedNativeRoster: true,
        birthClear: true,
        nativeSelectorScope: workspacesOnlyOnPrimary ? "primary-only" : "all-outputs",
        windowSuppression: false,
        maximize: true,
        fullscreen: true,
        nativeSticky: true,
        above: false,
        warp: false,
        tiledFloatTransfer: false,
        detachedFullscreenView: false,
        nonOverlayPager: false,
        nativeDynamicRoster: dynamicWorkspaces === true,
        unavailableFacts: [...GNOME_UNAVAILABLE_FACTS],
    };
}

export function gnomeIdentity(): ApplicationIdentity {
    return { appId: null, executable: null, processId: null };
}

interface RuntimeState {
    client: GnomeWorldClient | null;
    log: OmnitilerLogger;
    debugSettings: import("gi://Gio").SettingsLike | null;
    mutterSettings: import("gi://Gio").SettingsLike | null;
    scope: readonly string[];
    displayConfig: DisplayConfigState;
    displayConfigEpoch: number;
    displayConfigCancellable: { cancel(): void } | null;
    outputs: OutputIdentityRow[];
    invalidCounter: number;
    frameAttemptCounter: number;
    adapterCounter: number;
    retained: {
        frames: WorldFrameAttempt[];
        members: WorldMemberAttempt[];
        views: WorldViewAttempt[];
        states: WorldStateAttempt[];
        focus: WorldFocusFeedback[];
    };
    workspaceIds: WorkspaceLifetimeIds;
    liveIndex: Map<string, WindowLike>;
    liveSet: Set<WindowLike>;
    liveRosterIds: Set<string>;
    unmanagedIds: Set<string>;
    lastEmittedIds: string[];
    windowWiring: Map<WindowLike, Array<() => void>>;
    signalIds: Array<() => void>;
    capturePending: boolean;
    captureInFlight: boolean;
    waitParked: boolean;
    bindInFlight: boolean;
    bindQueued: boolean;
    settingsGeneration: number;
    settingsAcceptedGeneration: number;
    waitEpoch: number;
    disposed: boolean;
    lastObserved: ObserveSnapshot | null;
}

function createState(): RuntimeState {
    return {
        client: null,
        log: silentLogger,
        debugSettings: null,
        mutterSettings: null,
        scope: [],
        displayConfig: { kind: "pending" },
        displayConfigEpoch: 0,
        displayConfigCancellable: null,
        outputs: [],
        invalidCounter: 0,
        frameAttemptCounter: 0,
        adapterCounter: 0,
        retained: { frames: [], members: [], views: [], states: [], focus: [] },
        workspaceIds: new WorkspaceLifetimeIds(),
        liveIndex: new Map<string, WindowLike>(),
        liveSet: new Set<WindowLike>(),
        liveRosterIds: new Set<string>(),
        unmanagedIds: new Set<string>(),
        lastEmittedIds: [],
        windowWiring: new Map<WindowLike, Array<() => void>>(),
        signalIds: [],
        capturePending: false,
        captureInFlight: false,
        waitParked: false,
        bindInFlight: false,
        bindQueued: false,
        settingsGeneration: 0,
        settingsAcceptedGeneration: -1,
        waitEpoch: 0,
        disposed: false,
        lastObserved: null,
    };
}

function clearRetained(state: RuntimeState): void {
    state.retained = { frames: [], members: [], views: [], states: [], focus: [] };
}

function advanceCounter(state: RuntimeState, kind: "invalid" | "frame"): string {
    if (kind === "invalid") {
        state.invalidCounter += 1;
        return String(state.invalidCounter);
    }
    state.frameAttemptCounter += 1;
    return String(state.frameAttemptCounter);
}

function readMutterBool(state: RuntimeState, key: string): boolean {
    const settings = state.mutterSettings;
    if (settings === null) {
        return false;
    }
    try {
        return settings.get_boolean(key) === true;
    } catch (error) {
        void error;
        return false;
    }
}

interface MonitorManagerProbe {
    get_monitor_for_connector(connector: string): number;
    connect(signal: string, callback: (...args: never[]) => void): number;
    disconnect(id: number): void;
}

// The connector join lives on the backend monitor manager
// (global.backend.get_monitor_manager()), never on the display.
function backendMonitorManager(): MonitorManagerProbe | null {
    try {
        const backend = global.backend as { get_monitor_manager?: unknown } | null;
        if (backend === null || typeof backend !== "object" || typeof backend.get_monitor_manager !== "function") {
            return null;
        }
        const manager = (backend.get_monitor_manager as () => unknown)() as MonitorManagerProbe | null;
        if (manager === null || typeof manager !== "object" || typeof manager.get_monitor_for_connector !== "function") {
            return null;
        }
        return manager;
    } catch (error) {
        void error;
        return null;
    }
}

function monitorIndexForConnector(connector: string): number {
    const manager = backendMonitorManager();
    if (manager === null) {
        return -1;
    }
    try {
        const idx = manager.get_monitor_for_connector(connector);
        return Number.isSafeInteger(idx) && idx >= 0 ? idx : -1;
    } catch (error) {
        void error;
        return -1;
    }
}

function layoutMonitors(): ReadonlyArray<unknown> {
    try {
        const monitors = Main.layoutManager.monitors;
        return Array.isArray(monitors) ? monitors : [];
    } catch (error) {
        void error;
        return [];
    }
}

function enumeratedWorkspaces(): ReadonlyArray<WorkspaceLike> {
    try {
        const workspaces = global.display.get_workspace_manager().get_workspaces();
        return Array.isArray(workspaces) ? workspaces : [];
    } catch (error) {
        void error;
        return [];
    }
}

function shellHost(state: RuntimeState): ShellHost {
    return {
        display: global.display,
        layoutMonitors: layoutMonitors(),
        getOverviewVisible: (): boolean => {
            try {
                return Main.overview.visible === true;
            } catch (error) {
                void error;
                return false;
            }
        },
        monitorForConnector: (connector: string): number => monitorIndexForConnector(connector),
        currentWorkspaces: (): ReadonlyArray<WorkspaceLike> => enumeratedWorkspaces(),
        workspaceIdOf: (ws: WorkspaceLike): string => state.workspaceIds.idFor(ws),
        log: state.log,
    };
}

// One fresh indexed roster per capture: enumerate once, prove
// liveness, index by canonical id. Apply resolution is O(1) against
// this snapshot -- no retained object is ever touched before this
// proof, and no per-window roster rescans happen.
function buildLiveIndex(state: RuntimeState): boolean {
    state.liveIndex = new Map<string, WindowLike>();
    state.liveSet = new Set<WindowLike>();
    state.liveRosterIds = new Set<string>();
    let windows: WindowLike[] = [];
    try {
        windows = global.display.list_all_windows();
    } catch (error) {
        void error;
        return false;
    }
    if (!Array.isArray(windows)) {
        return false;
    }
    for (const win of windows) {
        const id = stableSequenceId(win);
        if (id === null) {
            continue;
        }
        // Raw roster membership (before the actor-liveness filter) is
        // the absence witness: a roster-present window whose actor is
        // temporarily unreadable is retained, never positively closed.
        state.liveRosterIds.add(id);
        if (!windowLivenessOk(win)) {
            continue;
        }
        state.liveIndex.set(id, win);
        state.liveSet.add(win);
        wireWindow(state, win);
    }
    return true;
}

function resolveWindowLive(state: RuntimeState, winId: string): WindowLike | null {
    const win = state.liveIndex.get(winId);
    if (win === undefined || !windowLivenessOk(win)) {
        return null;
    }
    return win;
}

type SignalTarget = {
    connect(signal: string, callback: (...args: never[]) => void): number;
    disconnect(id: number): void;
};

function connectSafe(
    target: SignalTarget | null,
    signal: string,
    callback: (...args: unknown[]) => void,
    bag: Array<() => void>,
): void {
    if (target === null || typeof target.connect !== "function") {
        return;
    }
    try {
        const id = target.connect(signal, callback as (...args: never[]) => void);
        if (typeof id !== "number" || !Number.isSafeInteger(id)) {
            return;
        }
        bag.push((): void => {
            try {
                target.disconnect(id);
            } catch (error) {
                void error;
            }
        });
    } catch (error) {
        void error;
    }
}

const WINDOW_SIGNALS: ReadonlyArray<string> = [
    "unmanaged",
    "position-changed",
    "size-changed",
    "workspace-changed",
    "notify::minimized",
    "notify::fullscreen",
    "notify::maximized-horizontally",
    "notify::maximized-vertically",
    "notify::above",
    "notify::modal",
    "notify::title",
    "notify::wm-class",
];

function unwireWindow(state: RuntimeState, win: WindowLike): void {
    const disconnects = state.windowWiring.get(win);
    if (disconnects === undefined) {
        return;
    }
    state.windowWiring.delete(win);
    for (const disconnect of [...disconnects].reverse()) {
        disconnect();
    }
}

function wireWindow(state: RuntimeState, win: WindowLike): void {
    if (state.disposed || state.windowWiring.has(win)) {
        return;
    }
    const disconnects: Array<() => void> = [];
    state.windowWiring.set(win, disconnects);
    for (const signal of WINDOW_SIGNALS) {
        connectSafe(win, signal, (): void => {
            if (state.disposed) {
                return;
            }
            if (signal === "unmanaged") {
                const goneId = stableSequenceId(win);
                if (goneId !== null) {
                    state.unmanagedIds.add(goneId);
                }
                unwireWindow(state, win);
            }
            noteInvalid(state);
        }, disconnects);
    }
}

function applyHost(state: RuntimeState): ApplyHost {
    const host = shellHost(state);
    return {
        displayLastUserTime: (): number => {
            try {
                return global.display.get_current_time();
            } catch (error) {
                void error;
                return 0;
            }
        },
        isStillListed: (win: WindowLike): boolean => state.liveSet.has(win),
        overviewVisible: (): boolean => host.getOverviewVisible(),
        readLiveFrame: readFrameRect,
        readLiveMembership: (win: WindowLike): { out: string; ws: string } | null => {
            try {
                const ws = win.get_workspace();
                if (ws === null || ws === undefined) {
                    return null;
                }
                if (!workspaceLivenessOk(ws, enumeratedWorkspaces())) {
                    return null;
                }
                const monitor = win.get_monitor();
                if (!Number.isSafeInteger(monitor) || monitor < 0 || monitor >= state.outputs.length) {
                    return null;
                }
                const row = state.outputs[monitor];
                if (row === undefined) {
                    return null;
                }
                return { out: row.out, ws: state.workspaceIds.idFor(ws) };
            } catch (error) {
                void error;
                return null;
            }
        },
        readLiveFullscreen: (win: WindowLike): boolean | null => {
            try {
                return win.is_fullscreen() === true;
            } catch (error) {
                void error;
                return null;
            }
        },
        readLiveMaximized: (win: WindowLike): boolean | null => readMaximized(win),
        readLiveSticky: (win: WindowLike): boolean | null => {
            try {
                return win.is_always_on_all_workspaces() === true;
            } catch (error) {
                void error;
                return null;
            }
        },
        resolveWindow: (winId: string): WindowLike | null => resolveWindowLive(state, winId),
        focusedWinId: (): string | null => {
            try {
                const focus = global.display.get_focus_window();
                if (focus === null || focus === undefined || !windowLivenessOk(focus)) {
                    return null;
                }
                return stableSequenceId(focus);
            } catch (error) {
                void error;
                return null;
            }
        },
        inScope: (winId: string): boolean => {
            if (state.scope.length === 0) {
                return true;
            }
            const win = resolveWindowLive(state, winId);
            if (win === null) {
                return false;
            }
            try {
                const appId = appIdFor(win);
                return appId !== null && state.scope.includes(appId);
            } catch (error) {
                void error;
                return false;
            }
        },
        nowMs: (): string => state.client?.brokerClock ?? "0",
        nextFrameAttemptId: (): string => advanceCounter(state, "frame"),
        log: state.log,
    };
}

function windowFactOf(row: ObservedWindowFact): WorldWindowFact {
    return {
        win: row.win,
        out: row.out,
        rectV4: { x: row.rect.x, y: row.rect.y, w: row.rect.w, h: row.rect.h },
        hintsV4: { minW: row.hints.minW, minH: row.hints.minH, maxW: row.hints.maxW, maxH: row.hints.maxH },
        nativeWsV4: row.nativeWs,
        resizable: row.resizable,
        above: row.above,
        below: row.below,
        fullScreenable: null,
        minimized: row.minimized,
        hidden: row.hidden,
        fullScreen: row.fullScreen,
        maximizeMode: row.maximizeFlags,
        onAllDesktops: row.alwaysOnAllWorkspaces,
        managed: true,
        wantsInput: row.wantsInput,
        transient: row.transient,
        modal: row.modal,
        transientFor: row.transientFor,
        role: null,
        appId: row.appId,
        processId: null,
        class: row.appId,
        title: row.title,
        windowType: row.windowType,
    };
}

// The host-designated primary output rides only when the display's
// raw primary index is a valid safe integer that joins a reported
// output row by its proved monitorIndex. No fallback to zero: an
// unjoined primary is omitted, never guessed.
export function primaryOutputId(
    outputs: ReadonlyArray<{ readonly out: string; readonly monitorIndex: number | null }>,
    primaryIndex: unknown,
): string | undefined {
    if (!Number.isSafeInteger(primaryIndex) || (primaryIndex as number) < 0) {
        return undefined;
    }
    return outputs.find((row) => row.monitorIndex === primaryIndex)?.out;
}

function buildReport(state: RuntimeState, snapshot: ObserveSnapshot, closed: readonly string[]): string | null {
    // Screens ride the fresh snapshot rows only: geometry/scale are
    // measured this capture, never carried over from an older config.
    // A null scale fails closed (the screen fact requires a number).
    const screens = [];
    for (const row of snapshot.outputs) {
        if (row.scale === null) {
            state.log.debug("screen scale unreadable; report held");
            return null;
        }
        screens.push({
            out: row.out,
            full: row.full,
            work: row.work,
            complete: row.full !== null && row.work !== null,
            scale: row.scale,
            manufacturer: row.manufacturer,
            model: row.model,
            serial: row.serial,
            connector: row.connector,
        });
    }
    const windows = snapshot.windows.map(windowFactOf);
    const focused = snapshot.focusedGlobal;
    let primaryIndex: unknown = null;
    try {
        primaryIndex = global.display.get_primary_monitor();
    } catch (error) {
        void error;
        primaryIndex = null;
    }
    const primary = primaryOutputId(snapshot.outputs, primaryIndex);
    const input: WorldReportV4Input = {
        screens,
        windows,
        closed: [...closed],
        native: snapshot.native.map((n) => ({
            out: n.out,
            order: n.order,
            current: n.current,
            occupancy: n.occupancy,
        })),
        hostOwned: true,
        focusedGlobal: focused,
        foregroundKnown: snapshot.foregroundKnown,
        complete: snapshot.complete,
        gesture: false,
        cursor: null,
        actionForeground: focused === "" ? null : focused,
        actionCached: null,
        actionOutputs: snapshot.outputs.map((r) => r.out),
        presentation: {
            foreground: focused,
            moveWindow: "",
            hiddenWorkspace: false,
            chordHeld: false,
            pagerOrder: snapshot.windows.map((w) => w.win),
            pagerFrames: snapshot.windows.map((w) => ({ win: w.win, live: { x: w.rect.x, y: w.rect.y, w: w.rect.w, h: w.rect.h } })),
        },
        witness: null,
        creationAttempts: [],
        frameAttempts: [...state.retained.frames],
        memberAttempts: [...state.retained.members],
        viewAttempts: [...state.retained.views],
        stateAttempts: [...state.retained.states],
        focusFeedbacks: [...state.retained.focus],
        intentRecords: [],
        focusChanges: null,
        cursorHit: null,
        ...(primary !== undefined ? { primary } : {}),
    };
    return buildWorldReportV4InnerJson(input);
}

type RetainedAttempts = RuntimeState["retained"];

function snapshotRetained(state: RuntimeState): RetainedAttempts {
    return {
        frames: [...state.retained.frames],
        members: [...state.retained.members],
        views: [...state.retained.views],
        states: [...state.retained.states],
        focus: [...state.retained.focus],
    };
}

// A bound ready reply proves the broker incorporated the delivered
// attempt rows, so exactly those rows retire; rows appended during the
// flight (keyed replacements included) survive for redelivery. Stale
// replies also retire -- the source was admitted and consumed -- they
// are only barred from applying targets.
function retireDelivered(state: RuntimeState, delivered: RetainedAttempts): void {
    state.retained.frames = state.retained.frames.filter((row) => !delivered.frames.includes(row));
    state.retained.members = state.retained.members.filter((row) => !delivered.members.includes(row));
    state.retained.views = state.retained.views.filter((row) => !delivered.views.includes(row));
    state.retained.states = state.retained.states.filter((row) => !delivered.states.includes(row));
    state.retained.focus = state.retained.focus.filter((row) => !delivered.focus.includes(row));
}

function mergeRetained(state: RuntimeState, outcome: ReturnType<typeof applyWorldReply>): void {
    for (const row of outcome.frames) {
        state.retained.frames = state.retained.frames.filter((r) => r.win !== row.win);
        state.retained.frames.push(row);
    }
    for (const row of outcome.members) {
        state.retained.members = state.retained.members.filter((r) => !(r.op === row.op && r.win === row.win));
        state.retained.members.push(row);
    }
    for (const row of outcome.views) {
        state.retained.views = state.retained.views.filter((r) => !(r.op === row.op && r.out === row.out));
        state.retained.views.push(row);
    }
    for (const row of outcome.states) {
        state.retained.states = state.retained.states.filter((r) => !(r.win === row.win && r.property === row.property && r.target === row.target && r.rev === row.rev));
        state.retained.states.push(row);
    }
    if (outcome.focusFeedback !== null) {
        const feedback = outcome.focusFeedback;
        state.retained.focus = state.retained.focus.filter((r) => r.id !== feedback.id);
        state.retained.focus.push(feedback);
    }
    const lanes: Array<Array<unknown>> = [state.retained.frames, state.retained.members, state.retained.views, state.retained.states, state.retained.focus];
    for (const lane of lanes) {
        while (lane.length > MAX_RETAINED_PER_LANE) {
            lane.shift();
        }
    }
}

async function parkWaitWake(state: RuntimeState, onWake: () => Promise<void>): Promise<void> {
    const client = state.client;
    if (client === null || state.waitParked || state.disposed) {
        return;
    }
    // Only the current wait task may clear or rearm the parked flag:
    // a superseded wait (newer epoch claimed, or disposed) stands down
    // without touching state a newer wait owns.
    const epoch = ++state.waitEpoch;
    const isCurrent = (): boolean => epoch === state.waitEpoch && !state.disposed;
    state.waitParked = true;
    try {
        const outcome = await client.waitWake();
        if (!isCurrent()) {
            return;
        }
        state.waitParked = false;
        if (state.client === null) {
            return;
        }
        if (outcome.status === "ok" && outcome.value.outcome === "wake") {
            await onWake();
            if (isCurrent()) {
                void parkWaitWake(state, onWake);
            }
        } else if (outcome.status === "ok" && (outcome.value.outcome === "lease" || outcome.value.outcome === "superseded")) {
            void parkWaitWake(state, onWake);
        }
        // Transport/rejected waits stand down without an immediate
        // rebind loop; the next native event re-arms recovery through
        // noteInvalid/requestBind, and a real planner appearance
        // rebinds immediately.
    } catch (error) {
        void error;
        if (isCurrent()) {
            state.waitParked = false;
        }
    }
}

async function bindClient(state: RuntimeState): Promise<boolean> {
    const client = state.client;
    if (client === null || state.disposed) {
        return false;
    }
    const hs = await client.handshake();
    if (state.disposed) {
        return false;
    }
    if (hs.status !== "ok" || hs.value.gen === null) {
        state.log.warn(`handshake refused kind=${hs.status === "rejected" ? hs.kind : "transport"}`);
        return false;
    }
    // No settings values are invented here: GNOME M1 has no grounded
    // source for mode/gaps/etc, so the broker keeps its defaults.
    const settingsOutcome = await client.settings([]);
    if (state.disposed) {
        return false;
    }
    if (settingsOutcome.status !== "ok") {
        state.log.warn("settings refused");
        return false;
    }
    state.log.info(`bound gen=${hs.value.gen}`);
    return true;
}

// Entry-owned recovery: one serialized handshake+settings binder per
// state. requestBind is the only entry: concurrent callers (boot,
// planner appearance, capability change, native-event re-arm) queue
// exactly one follow-up instead of racing parallel handshakes. The
// queued follow-up drains only when the finished flight left the
// settings generation unaccepted or the client unbound.
function requestBind(state: RuntimeState): void {
    if (state.disposed || state.client === null) {
        return;
    }
    if (state.bindInFlight) {
        state.bindQueued = true;
        return;
    }
    state.bindInFlight = true;
    void bindAndPump(state).then(() => {
        state.bindInFlight = false;
        if (state.bindQueued && !state.disposed && state.client !== null) {
            state.bindQueued = false;
            if (state.settingsAcceptedGeneration !== state.settingsGeneration || !state.client.bound) {
                requestBind(state);
            }
        }
    }, (): void => {
        state.bindInFlight = false;
        state.bindQueued = false;
    });
}

// Bounded immediate same-owner handshake+settings retries, then
// capture+park. No idle timer and no self-retry: after exhaustion the
// next native event (noteInvalid) or a real planner appearance
// re-arms exactly one more bounded sequence through requestBind.
async function bindAndPump(state: RuntimeState): Promise<void> {
    for (let attempt = 0; attempt < MAX_BIND_ATTEMPTS && !state.disposed; attempt += 1) {
        const generation = state.settingsGeneration;
        if (await bindClient(state)) {
            if (state.disposed) {
                return;
            }
            if (generation !== state.settingsGeneration) {
                // Capability/owner changed mid-flight: this acceptance
                // is stale. The queued wrapper drain rebinds under the
                // current generation.
                return;
            }
            state.settingsAcceptedGeneration = generation;
            await runCapture(state);
            void parkWaitWake(state, async (): Promise<void> => {
                await runCapture(state);
            });
            return;
        }
        clearRetained(state);
        if (!state.disposed && generation !== state.settingsGeneration) {
            return;
        }
    }
    if (!state.disposed) {
        state.log.warn("bind exhausted; awaiting next event or planner appearance");
    }
}

// Closure tracking for one capture round. Positive closure needs a
// native witness: absence from this round's raw window roster, or
// the window's own unmanaged signal. Actor liveness alone never
// proves absence. Previously emitted ids still roster-present but
// unreadable this round are retained in `next` so their eventual
// closure stays provable; the caller advances lastEmittedIds to
// `next` only after the broker accepts the report, so a refused or
// failed capture re-offers its closes next round instead of losing
// them.
export function nextEmittedTracking(
    prevIds: readonly string[],
    snapshotIds: readonly string[],
    rosterIds: ReadonlySet<string>,
    unmanagedIds: ReadonlySet<string>,
): { readonly closed: string[]; readonly next: string[] } {
    const closed = prevIds.filter((id) => unmanagedIds.has(id) || !rosterIds.has(id));
    const closedSet = new Set(closed);
    const nextSet = new Set(snapshotIds);
    for (const id of prevIds) {
        if (!closedSet.has(id) && rosterIds.has(id)) {
            nextSet.add(id);
        }
    }
    return { closed, next: [...nextSet] };
}

async function runCapture(state: RuntimeState): Promise<void> {
    const client = state.client;
    // Never capture before the current settings generation was
    // accepted by a completed handshake+settings flight.
    if (client === null || state.captureInFlight || state.disposed || !client.bound
        || state.settingsAcceptedGeneration !== state.settingsGeneration) {
        if (state.captureInFlight) {
            state.capturePending = true;
        }
        return;
    }
    const generation = state.settingsGeneration;
    state.captureInFlight = true;
    try {
        for (let round = 0; round < MAX_CAPTURE_ROUNDS && !state.disposed && generation === state.settingsGeneration; round += 1) {
            // An enumeration error fails closed: the emptied index
            // must never be read as a positive "all closed" claim.
            if (!buildLiveIndex(state)) {
                state.log.debug("window enumeration unreadable; capture held");
                break;
            }
            const snapshot = captureObservation(shellHost(state), state.scope, state.displayConfig);
            if (snapshot === null) {
                state.log.debug("observe unreadable");
                break;
            }
            state.lastObserved = snapshot;
            state.outputs = [...snapshot.outputs];
            const tracking = nextEmittedTracking(
                state.lastEmittedIds,
                snapshot.windows.map((w) => w.win),
                state.liveRosterIds,
                state.unmanagedIds,
            );
            const closed = tracking.closed;
            const acceptReport = (): void => {
                state.lastEmittedIds = tracking.next;
                const nextSet = new Set(tracking.next);
                for (const id of [...state.unmanagedIds]) {
                    if (!nextSet.has(id)) {
                        state.unmanagedIds.delete(id);
                    }
                }
            };
            const delivered = snapshotRetained(state);
            const inner = buildReport(state, snapshot, closed);
            if (inner === null) {
                state.log.warn("report encode refused");
                break;
            }
            const outcome = await client.capture(inner, { nativeInvalid: String(state.invalidCounter) });
            if (state.disposed || generation !== state.settingsGeneration) {
                break;
            }
            if (outcome.status !== "ok") {
                if (outcome.status === "transport" && outcome.kind === "timeout") {
                    const resent = await client.resendLastCapture();
                    if (state.disposed || generation !== state.settingsGeneration) {
                        break;
                    }
                    if (resent.status === "ok" && resent.value.reply.ready) {
                        retireDelivered(state, delivered);
                        acceptReport();
                        if (resent.value.staleReply) {
                            state.log.debug("resent capture stale; re-observe");
                            continue;
                        }
                        if (applyOutcome(state, resent.value.reply, snapshot)) {
                            continue;
                        }
                    }
                }
                break;
            }
            const value = outcome.value;
            if (!value.reply.ready) {
                break;
            }
            retireDelivered(state, delivered);
            acceptReport();
            if (value.staleReply) {
                state.log.debug("capture stale; re-observe fresh");
                continue;
            }
            if (applyOutcome(state, value.reply, snapshot)) {
                continue;
            }
            if (state.capturePending) {
                state.capturePending = false;
                continue;
            }
            break;
        }
    } catch (error) {
        void error;
        state.log.warn("capture failed");
    } finally {
        state.captureInFlight = false;
        if (state.capturePending && !state.disposed && state.client !== null && state.client.bound
            && state.settingsAcceptedGeneration === state.settingsGeneration) {
            state.capturePending = false;
            void runCapture(state);
        }
    }
}

// Returns true when any native write (or focus call) was spent, so the
// capture loop re-observes once to deliver the attempt rows.
function applyOutcome(state: RuntimeState, reply: WorldReply, snapshot: ObserveSnapshot): boolean {
    try {
        const observedByWin = new Map(snapshot.windows.map((w) => [w.win, w] as const));
        const outcome = applyWorldReply(applyHost(state), reply, observedByWin, state.scope.length > 0);
        if (outcome.deferredOverview) {
            state.log.debug("apply deferred for overview");
            return false;
        }
        mergeRetained(state, outcome);
        return outcome.frames.length > 0 || outcome.members.length > 0 || outcome.states.length > 0 || outcome.views.length > 0 || outcome.focusFeedback !== null;
    } catch (error) {
        void error;
        state.log.warn("apply failed");
        return false;
    }
}

function noteInvalid(state: RuntimeState): void {
    if (state.disposed) {
        return;
    }
    const client = state.client;
    const watermark = advanceCounter(state, "invalid");
    client?.noteNativeInvalid(watermark);
    if (state.captureInFlight) {
        state.capturePending = true;
        return;
    }
    if (client !== null && (!client.bound || state.settingsAcceptedGeneration !== state.settingsGeneration)) {
        // Failed/exhausted bind: this native event re-arms one bounded
        // binder sequence. Single-flight coalesces event storms; no
        // idle poll and no self-retry loop.
        requestBind(state);
        return;
    }
    void runCapture(state);
}

function boundedIdentityText(value: unknown): string | null {
    if (typeof value !== "string" || value === "") {
        return null;
    }
    let bytes = 0;
    for (const ch of value) {
        const cp = ch.codePointAt(0) ?? 0;
        bytes += cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
        if (bytes > 256) {
            return null;
        }
    }
    return value;
}

// Pure wire-shape parse, exported for offline tests: GetCurrentState
// returns (serial, monitors, logical_monitors, properties) where each
// monitor is (spec, modes, properties) and spec is the nested
// [connector, vendor, product, serial] tuple (mutter CONFIG_VARIANT_TYPE
// `(ua((ssss)a(siiddada{sv})a{sv})a(iiduba(ssss)a{sv})a{sv})`). The
// connector joins through the backend monitor manager only; rows
// whose connector cannot be proved carry monitorIndex null and never
// guess a position.
export function parseDisplayConfigMonitors(
    unpacked: unknown,
    monitorIndexFor: (connector: string) => number,
): OutputIdentityRow[] | null {
    try {
        if (!Array.isArray(unpacked)) {
            return null;
        }
        const monitors = unpacked[1];
        if (!Array.isArray(monitors)) {
            return null;
        }
        const rows: OutputIdentityRow[] = [];
        for (const entry of monitors) {
            if (!Array.isArray(entry)) {
                continue;
            }
            const spec = entry[0];
            if (!Array.isArray(spec)) {
                continue;
            }
            const connector = boundedIdentityText(spec[0]);
            if (connector === null) {
                continue;
            }
            const idx = monitorIndexFor(connector);
            const monitorIndex = Number.isSafeInteger(idx) && idx >= 0 ? idx : null;
            rows.push({
                out: outputIdForConnector(connector, monitorIndex ?? 0),
                connector,
                manufacturer: boundedIdentityText(spec[1]),
                model: boundedIdentityText(spec[2]),
                serial: boundedIdentityText(spec[3]),
                full: null,
                work: null,
                scale: null,
                monitorIndex,
            });
        }
        return rows;
    } catch (error) {
        void error;
        return null;
    }
}

function fetchDisplayConfig(state: RuntimeState): void {
    if (state.disposed) {
        return;
    }
    const epoch = ++state.displayConfigEpoch;
    try {
        state.displayConfigCancellable?.cancel();
    } catch (error) {
        void error;
    }
    state.displayConfigCancellable = null;
    let cancellable: InstanceType<typeof Gio.Cancellable> | null = null;
    try {
        cancellable = new Gio.Cancellable();
    } catch (error) {
        void error;
        cancellable = null;
    }
    state.displayConfigCancellable = cancellable;
    const isCurrent = (): boolean => !state.disposed && epoch === state.displayConfigEpoch;
    try {
        Gio.DBus.session.call(
            DISPLAY_CONFIG_SERVICE,
            DISPLAY_CONFIG_PATH,
            DISPLAY_CONFIG_INTERFACE,
            "GetCurrentState",
            null,
            null,
            Gio.DBusCallFlags.NONE,
            -1,
            cancellable,
            (_connection: unknown, res: unknown): void => {
                if (!isCurrent()) {
                    return;
                }
                try {
                    const variant = Gio.DBus.session.call_finish(res);
                    const unpacked = variant !== null && typeof variant === "object" && "deep_unpack" in variant
                        ? (variant as { deep_unpack(): unknown }).deep_unpack()
                        : variant;
                    const rows = parseDisplayConfigMonitors(unpacked, monitorIndexForConnector);
                    state.displayConfig = rows === null ? { kind: "unavailable" } : { kind: "ready", rows };
                    state.log.debug(`displayconfig ${state.displayConfig.kind}`);
                    void runCapture(state);
                } catch (error) {
                    void error;
                    if (isCurrent()) {
                        state.displayConfig = { kind: "unavailable" };
                    }
                }
            },
        );
    } catch (error) {
        void error;
        if (isCurrent()) {
            state.displayConfig = { kind: "unavailable" };
        }
    }
}

function checkProcessIdFence(identity: ApplicationIdentity, capabilities: HostCapabilities, log: OmnitilerLogger): boolean {
    const declares = capabilities.unavailableFacts.indexOf("processId") >= 0;
    if (!declares || identity.processId !== null) {
        log.warn("processId declaration inconsistent");
        return false;
    }
    return true;
}

export default class OmnitilerExtension extends Extension {
    private _state: RuntimeState | null = null;

    enable(): void {
        if (this._state !== null) {
            this.teardown(this._state);
            this._state = null;
        }
        // Fresh state per enable: callbacks from a previous enable
        // close over the old state object, see it disposed, and can
        // never revive it.
        const state = createState();
        this._state = state;
        try {
            state.debugSettings = this.getSettings();
        } catch (error) {
            void error;
            state.debugSettings = null;
        }
        state.log = createOmnitilerLogger({
            debugLogging: (): boolean => {
                try {
                    return state.debugSettings?.get_boolean("debug-logging") === true;
                } catch (error) {
                    void error;
                    return false;
                }
            },
        });
        // Meta 51 leaves is_wayland_compositor explicitly undefined at
        // runtime; missing means the supported Wayland-only branch.
        const wayland = compatIsWaylandCompositor(Meta);
        if (!wayland) {
            state.log.warn("Wayland compositor required; refusing to enable");
            state.disposed = true;
            this._state = null;
            return;
        }
        try {
            state.mutterSettings = new Gio.Settings({ schema_id: MUTTER_SCHEMA });
        } catch (error) {
            void error;
            state.mutterSettings = null;
        }
        const baked = readBakedScopeClass() ?? "";
        const normalized = normalizeScopeClassList(baked);
        if (normalized === null) {
            state.log.warn("scope malformed; refusing to start");
            state.disposed = true;
            this._state = null;
            return;
        }
        state.scope = normalized;
        const identity = gnomeIdentity();
        const capabilities = gnomeCapabilities(readMutterBool(state, "workspaces-only-on-primary"), readMutterBool(state, "dynamic-workspaces"));
        void checkProcessIdFence(identity, capabilities, state.log);
        try {
            const transport = createGioDbusTransport({ gio: Gio, glib: GLib });
            state.client = new GnomeWorldClient({
                transport,
                identity,
                capabilities,
                adapterIdProvider: (): string => {
                    try {
                        return GLib.uuid_string_random();
                    } catch (error) {
                        void error;
                        state.adapterCounter += 1;
                        return `gnome-${state.adapterCounter}`;
                    }
                },
                // onBound fires inside handshake(), before settings are
                // sent; bindAndPump is the single sequencer that
                // captures and parks only after handshake+settings.
                onBound: (): void => {
                    state.log.info("planner bound");
                },
                onSessionLost: (): void => {
                    state.log.warn("session lost");
                    clearRetained(state);
                },
                onPlannerAppeared: (): void => {
                    // Owner change invalidates any in-flight/current
                    // settings acceptance; the serialized binder
                    // rebinds under the new generation.
                    state.settingsGeneration += 1;
                    requestBind(state);
                },
            });
        } catch (error) {
            void error;
            state.log.warn("planner client unavailable; extension inert");
            state.client = null;
        }
        this.wireSignals(state);
        buildLiveIndex(state);
        fetchDisplayConfig(state);
        requestBind(state);
        state.log.info(`enabled scope=${state.scope.length === 0 ? "-" : state.scope.join(",")}`);
    }

    private wireSignals(state: RuntimeState): void {
        const bag = state.signalIds;
        const onIdle = (): void => noteInvalid(state);
        const display = global.display as SignalTarget;
        // GJS signal callbacks are emitter-first: the display is
        // args[0] and the subject window (when present) is args[1].
        const wireFromSignal = (...args: unknown[]): void => {
            if (state.disposed) {
                return;
            }
            const win = args[1] as WindowLike | undefined;
            if (win !== undefined && win !== null && typeof win === "object") {
                wireWindow(state, win);
            }
            onIdle();
        };
        connectSafe(display, "window-created", wireFromSignal, bag);
        connectSafe(display, "window-entered-monitor", wireFromSignal, bag);
        connectSafe(display, "window-left-monitor", wireFromSignal, bag);
        connectSafe(display, "notify::focus-window", onIdle, bag);
        connectSafe(display, "workareas-changed", onIdle, bag);
        try {
            const manager = global.display.get_workspace_manager() as SignalTarget;
            for (const signal of ["active-workspace-changed", "workspaces-reordered", "workspace-added", "workspace-removed", "notify::n-workspaces"]) {
                connectSafe(manager, signal, onIdle, bag);
            }
        } catch (error) {
            void error;
        }
        const monitorManager = backendMonitorManager();
        if (monitorManager !== null) {
            connectSafe(monitorManager, "monitors-changed", (): void => {
                if (state.disposed) {
                    return;
                }
                fetchDisplayConfig(state);
                onIdle();
            }, bag);
        }
        connectSafe(Main.overview as SignalTarget, "showing", (): void => {
            state.log.debug("overview showing; deferring writes");
        }, bag);
        connectSafe(Main.overview as SignalTarget, "hidden", (): void => {
            if (!state.disposed) {
                void runCapture(state);
            }
        }, bag);
        const settings = state.mutterSettings;
        if (settings !== null) {
            for (const key of ["changed::workspaces-only-on-primary", "changed::dynamic-workspaces"]) {
                connectSafe(settings as SignalTarget, key, (): void => {
                    if (state.disposed) {
                        return;
                    }
                    const identity = gnomeIdentity();
                    const capabilities = gnomeCapabilities(readMutterBool(state, "workspaces-only-on-primary"), readMutterBool(state, "dynamic-workspaces"));
                    clearRetained(state);
                    state.client?.rebindCapabilities(identity, capabilities);
                    state.settingsGeneration += 1;
                    requestBind(state);
                }, bag);
            }
        }
    }

    private teardown(state: RuntimeState): void {
        state.disposed = true;
        state.displayConfigEpoch += 1;
        try {
            state.displayConfigCancellable?.cancel();
        } catch (error) {
            void error;
        }
        state.displayConfigCancellable = null;
        for (const disconnect of [...state.signalIds].reverse()) {
            disconnect();
        }
        state.signalIds = [];
        for (const win of [...state.windowWiring.keys()]) {
            unwireWindow(state, win);
        }
        try {
            state.client?.dispose();
        } catch (error) {
            void error;
        }
        state.client = null;
        clearRetained(state);
        state.liveIndex.clear();
        state.liveSet.clear();
        state.liveRosterIds.clear();
        state.unmanagedIds.clear();
        state.lastEmittedIds = [];
        state.log.info("disabled");
    }

    disable(): void {
        const state = this._state;
        this._state = null;
        if (state !== null) {
            this.teardown(state);
        }
    }
}
