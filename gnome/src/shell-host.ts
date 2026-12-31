// Shell host surfaces for observe/apply/presentation: monitor
// probing, the observe host, live-window resolution, the apply
// host, and the native presentation port. Thin closures over live
// Shell state read at call time; the live index itself is rebuilt
// per capture in capture-loop.ts (buildLiveIndex), and this module
// only resolves winners from it.

import * as Main from "resource:///org/gnome/shell/ui/main.js";
import Shell, { type ShellAppLike } from "gi://Shell";
import type { BackendLike, DisplayLike, WindowLike, WorkspaceLike, WorkspaceManagerLike } from "gi://Meta";
import type { StageLike } from "gi://Clutter";
import {
    appIdFor,
    nativeStickyOf,
    provedMonitorCount,
    stableSequenceId,
    windowLivenessOk,
    windowMatchesScope,
    workspaceLivenessOk,
    type OutputIdentityRow,
    type ShellHost,
} from "./observe";
import { compatAppendWorkspace, compatRemoveWorkspace, compatUnsetInputFocus, listWorkspaces, readFrameRect, readMaximized } from "./compat";
import { primaryOutputId } from "./report";
import type { PagerOutputGeometry } from "./pager-layout";
import { createNativePresentationPort, type PresentationAdapterPort } from "./presentation";
import type { ActiveGrabFacts } from "./input";
import type { ApplyHost } from "./apply";
import { advanceCounter, displayTimeNow, isHomeSeedEligible, readMutterBool, readMutterBoolTri, refreshStateAppearance, type RuntimeState } from "./runtime-state";
import type { StaticSecondaryProof } from "./workspace-bindings";
import type { GnomeAppearance } from "./appearance";

// Live proof inputs for an unbound static-secondary row, read fresh
// at the call point (pager render, click submit, fence match):
// selector positively true, proved primary join, and proved
// non-primary output by monitor index (never a glyph or ordinal
// fallback). Unreadable or throwing reads fail closed.
export function liveStaticProof(state: RuntimeState): StaticSecondaryProof {
    return {
        primaryOnly: (() => {
            try {
                return readMutterBoolTri(state, "workspaces-only-on-primary");
            } catch (error) {
                void error;
                return null;
            }
        })(),
        primaryOut: (() => {
            try {
                return primaryOutputId(state.outputs, global.display.get_primary_monitor()) ?? null;
            } catch (error) {
                void error;
                return null;
            }
        })(),
        isProvedNonPrimaryOutput: (out: string): boolean => {
            try {
                const row = state.outputs.find((output) => output.out === out);
                if (row === undefined || row.monitorIndex === null) {
                    return false;
                }
                return primaryOutputId(state.outputs, global.display.get_primary_monitor()) !== undefined;
            } catch (error) {
                void error;
                return false;
            }
        },
    };
}

declare const global: {
    display: DisplayLike;
    backend: BackendLike;
    workspace_manager: WorkspaceManagerLike;
    stage: StageLike | null;
    window_group: unknown;
    get_pointer(): [number, number];
};

export interface MonitorManagerProbe {
    get_monitor_for_connector(connector: string): number;
    connect(signal: string, callback: (...args: never[]) => void): number;
    disconnect(id: number): void;
}

// The connector join lives on the backend monitor manager
// (global.backend.get_monitor_manager()), never on the display.
export function backendMonitorManager(): MonitorManagerProbe | null {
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

export function monitorIndexForConnector(connector: string): number {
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

// Null when the roster is unreadable: never coerced to [], which
// would fabricate an empty roster on the capture path (callers
// that need a list fail closed on null explicitly).
function enumeratedWorkspaces(): ReadonlyArray<WorkspaceLike> | null {
    return listWorkspaces(global.display.get_workspace_manager());
}

export function shellHost(state: RuntimeState): ShellHost {
    return {
        display: global.display,
        layoutMonitors: layoutMonitors(),
        getOverviewVisible: (): boolean | null => {
            try {
                const visible: unknown = Main.overview.visible;
                return visible === true ? true : visible === false ? false : null;
            } catch (error) {
                void error;
                return null;
            }
        },
        monitorForConnector: (connector: string): number => monitorIndexForConnector(connector),
        currentWorkspaces: (): ReadonlyArray<WorkspaceLike> | null => enumeratedWorkspaces(),
        workspaceIdOf: (ws: WorkspaceLike): string => state.workspaceIds.idFor(ws),
        // Projection reuses the proved bound gates: runCapture
        // validates a fresh tri-state read equals the bound pair
        // before captureObservation may project, so the selector
        // is never guessed here. Actuation reads in applyHost
        // keep their own strict fresh reads and fallbacks.
        workspacesOnlyOnPrimary: state.workspaceGates !== null
            ? state.workspaceGates[0]
            : readMutterBool(state, "workspaces-only-on-primary"),
        // Runtime owned-mode fact for the observe projection:
        // owned captures build no occupancy rows (the owned
        // report discards the native array outright).
        ownedMode: state.ownedMode === true,
        log: state.log,
        // Candidate collector for the post-enumeration settle
        // gate: records a fresh candidate's placement and flags
        // the round; consumed placements stay parked-map only.
        onDeferredShowCandidate: (winId: string, signature: string): void => {
            if (state.showSettleParked.get(winId) !== signature) {
                state.showSettleParked.set(winId, signature);
                state.showSettleFresh = true;
            }
        },
        onDeferredShowCandidateClear: (winId: string): void => {
            state.showSettleParked.delete(winId);
        },
        // Ledger membership for observe readback separation; the
        // ledger is empty outside owned mode, so native facts are
        // unchanged.
        isSuppressedByUs: (win: WindowLike): boolean =>
            state.visibility?.isLedgered(win) === true,
        isWindowClosed: (win: WindowLike): boolean =>
            state.unmanagedWindows.has(win),
        // First-start seed gate (section 4): only windows that
        // existed when owned mode armed may seed a home.
        homeSeedEligible: (win: WindowLike): boolean => isHomeSeedEligible(state, win),
    };
}

export function resolveWindowLive(state: RuntimeState, winId: string): WindowLike | null {
    const win = state.liveIndex.get(winId);
    if (win === undefined || !windowLivenessOk(win)) {
        return null;
    }
    return win;
}

export function applyHost(state: RuntimeState): ApplyHost {
    const host = shellHost(state);
    let membershipRoster: readonly WorkspaceLike[] | null = null;
    let rosterEpoch = -1;
    // A static roster can be reused in this synchronous apply pass:
    // workspace signals advance the structural epoch, and our own
    // append/remove calls drop the roster even if they emit no signal.
    // Dynamic or unproved mode keeps a fresh read at each write boundary.
    const workspacesForMembership = (): readonly WorkspaceLike[] | null => {
        if (state.workspaceGates?.[1] !== false) {
            return enumeratedWorkspaces();
        }
        const epoch = state.structuralCounter;
        if (membershipRoster === null || rosterEpoch !== epoch) {
            membershipRoster = enumeratedWorkspaces();
            rosterEpoch = epoch;
        }
        return membershipRoster;
    };
    return {
        unsetInputFocus: (): boolean => {
            try {
                return compatUnsetInputFocus(global.display, displayTimeNow());
            } catch (error) {
                void error;
                return false;
            }
        },
        provedForeground: (): string | null | undefined => {
            try {
                const focus = global.display.get_focus_window();
                if (focus === null || focus === undefined) {
                    return null;
                }
                if (!windowLivenessOk(focus)) {
                    return undefined;
                }
                return stableSequenceId(focus) ?? undefined;
            } catch (error) {
                void error;
                return undefined;
            }
        },
        sessionLocked: (): boolean => {
            try {
                return Main.sessionMode?.isLocked !== false;
            } catch (error) {
                void error;
                return true;
            }
        },
        focusClearSpent: (id: string, rev: string): boolean =>
            state.spentFocusClearKey === `${id}\u0000${rev}`,
        markFocusClearSpent: (id: string, rev: string): void => {
            state.spentFocusClearKey = `${id}\u0000${rev}`;
        },
        displayLastUserTime: (): number => {
            try {
                return global.display.get_current_time();
            } catch (error) {
                void error;
                return 0;
            }
        },
        isStillListed: (win: WindowLike): boolean => state.liveSet.has(win),
        // Owned-mode arrival arm (selection-lane): mode flag plus
        // live ledger membership. Native hosts never read either.
        ownedMode: state.ownedMode === true,
        isSuppressedByUs: (win: WindowLike): boolean =>
            state.visibility?.isLedgered(win) === true,
        // Owned phase-2 departing hide: the ledger recomputes
        // the family, clears family focus and inhibits parent
        // first. The armed gate inside the visibility module
        // keeps this inert outside owned mode.
        hideDepartingFamily: (win: WindowLike, refuseFocusedFamily?: boolean): boolean => {
            try {
                return state.visibility?.hideFamilyContaining(win, refuseFocusedFamily) === true;
            } catch (error) {
                void error;
                return false;
            }
        },
        // Owned send settlement (stage 4b-2): the grab half of
        // the owned visibility predicate (capture-loop owns the
        // whole-apply phase split; the member lane defers on
        // the same read). Unreadable counts as grabbed.
        grabActive: (): boolean => {
            try {
                if (state.grabWindow !== null) {
                    return true;
                }
                return state.inputTracker?.isGrabActive() === true;
            } catch (error) {
                void error;
                return true;
            }
        },
        memberAttempted: (op: string, win: string): boolean =>
            state.memberAttempted.has(`${op}/${win}`),
        markMemberAttempted: (op: string, win: string): void => {
            state.memberAttempted.add(`${op}/${win}`);
        },
        stateAttempted: (win: string, property: string, target: boolean, cmdSeq: string | null): boolean =>
            property === "sticky"
            && state.stickyAttempted.get(win) === `${target}/${cmdSeq}`,
        markStateAttempted: (win: string, property: string, target: boolean, cmdSeq: string | null): void => {
            if (property === "sticky") {
                state.stickyAttempted.set(win, `${target}/${cmdSeq}`);
            }
        },
        clearStateAttempted: (win: string, property: string): void => {
            if (property === "sticky") {
                state.stickyAttempted.delete(win);
            }
        },
        previousLogicalHome: (win: string): { out: string; ws: string } | null =>
            state.replyHomes.get(win) ?? null,
        ownedFamilyOf: (win: WindowLike): readonly WindowLike[] | null => {
            try {
                return state.visibility?.familyMembersOf(win) ?? null;
            } catch (error) {
                void error;
                return null;
            }
        },
        overviewVisible: (): boolean | null => host.getOverviewVisible(),
        readLiveFrame: readFrameRect,
        readLiveMembership: (win: WindowLike): { out: string; ws: string } | null => {
            try {
                const ws = win.get_workspace();
                if (ws === null || ws === undefined) {
                    return null;
                }
                const roster = workspacesForMembership();
                if (roster === null || !workspaceLivenessOk(ws, roster)) {
                    return null;
                }
                const monitor = win.get_monitor();
                if (!Number.isSafeInteger(monitor) || monitor < 0) {
                    return null;
                }
                const row = state.outputs.find((output) => output.monitorIndex === monitor);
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
                const value = win.is_fullscreen();
                return value === true ? true : value === false ? false : null;
            } catch (error) {
                void error;
                return null;
            }
        },
        readLiveMaximized: (win: WindowLike): boolean | null => readMaximized(win),
        readLiveSticky: (win: WindowLike): boolean | null => {
            try {
                const primaryOnly = readMutterBoolTri(state, "workspaces-only-on-primary");
                if (primaryOnly === null) {
                    return null;
                }
                if (!primaryOnly) {
                    return nativeStickyOf(win, false, false);
                }
                const monitor = win.get_monitor();
                const primary = global.display.get_primary_monitor();
                if (!Number.isSafeInteger(monitor) || monitor < 0 || !Number.isSafeInteger(primary) || primary < 0) {
                    return null;
                }
                return nativeStickyOf(win, true, monitor === primary);
            } catch (error) {
                void error;
                return null;
            }
        },
        resolveWorkspaceByNativeId: (nativeId: string): WorkspaceLike | null => {
            try {
                for (const ws of enumeratedWorkspaces() ?? []) {
                    if (state.workspaceIds.idFor(ws) === nativeId) {
                        return ws;
                    }
                }
                return null;
            } catch (error) {
                void error;
                return null;
            }
        },
        readLiveView: (): { out: string; ws: string } | null => {
            try {
                const manager = global.display.get_workspace_manager();
                const active = manager.get_active_workspace();
                if (active === null || active === undefined) {
                    return null;
                }
                if (!workspaceLivenessOk(active, enumeratedWorkspaces() ?? [])) {
                    return null;
                }
                const idx = global.display.get_primary_monitor();
                const out = primaryOutputId(state.outputs, idx);
                if (out === undefined) {
                    return null;
                }
                return { out, ws: state.workspaceIds.idFor(active) };
            } catch (error) {
                void error;
                return null;
            }
        },
        primaryOutputId: (): string | null => {
            try {
                return primaryOutputId(state.outputs, global.display.get_primary_monitor()) ?? null;
            } catch (error) {
                void error;
                return null;
            }
        },
        workspacesOnlyOnPrimary: (): boolean | null => readMutterBoolTri(state, "workspaces-only-on-primary"),
        monitorIndexOfOut: (out: string): number | null => state.outputs.find((o) => o.out === out)?.monitorIndex ?? null,
        nativeDynamicRoster: (): boolean => readMutterBool(state, "dynamic-workspaces"),
        inventoryComplete: (): boolean => state.lastObserved?.complete === true,
        creationSpent: (op: string): boolean => state.creationSpent.has(op),
        viewDispatched: (op: string): boolean => state.viewDispatched.has(op),
        markViewDispatched: (op: string, out: string, wsNative: string): void => {
            state.viewDispatched.add(op);
            state.viewUnproven.set(op, { out, ws: wsNative });
        },
        unprovenViews: (): ReadonlyMap<string, { readonly out: string; readonly ws: string }> => state.viewUnproven,
        noteViewApplied: (op: string, out: string): void => {
            state.viewUnproven.delete(op);
            state.appliedViewTarget.set(out, op);
        },
        pruneViewDispatched: (transfers, retainOp?: string): void => {
            if (state.viewDispatched.size === 0) {
                return;
            }
            // Proven ends only (KDE 51eb42db parity): an op stays
            // fenced while the reply still publishes it, a retained
            // view attempt evidences it, it is unproven (dispatched
            // but never read back showing the target - the core hides
            // static standalone views from transfers, so absence
            // there proves nothing), or it is an output's latest
            // proven applied op. Everything else has settled or been
            // superseded core-side and is never republished.
            const liveOps = new Set<string>();
            for (const { op } of transfers) {
                liveOps.add(op);
            }
            if (retainOp !== undefined && retainOp !== "") {
                liveOps.add(retainOp);
            }
            for (const row of state.retained.views) {
                liveOps.add(row.op);
            }
            for (const op of state.viewUnproven.keys()) {
                liveOps.add(op);
            }
            for (const op of state.appliedViewTarget.values()) {
                liveOps.add(op);
            }
            for (const op of state.viewDispatched) {
                if (!liveOps.has(op)) {
                    state.viewDispatched.delete(op);
                }
            }
        },
        pruneMemberAttempted: (transfers): void => {
            // Sticky spends ride the same proven-end prune: one
            // latest entry per window, dropped once the window
            // leaves the live roster (liveIndex is rebuilt per
            // capture staging) or its authoritative row drops the
            // sticky property (retired in the apply row loop).
            for (const win of state.stickyAttempted.keys()) {
                if (!state.liveIndex.has(win)) {
                    state.stickyAttempted.delete(win);
                }
            }
            if (state.memberAttempted.size === 0) {
                return;
            }
            // Proven ends only: a spend stays fenced while its op is
            // still published (held flights included - window and
            // migration transfers are never hidden by the core) or a
            // retained member attempt for the same (op, window) still
            // rides the report lane. Absence with no evidence proves
            // settlement or supersession (op ids are never reused).
            const liveOps = new Set<string>();
            for (const { op } of transfers) {
                liveOps.add(op);
            }
            const evidenced = new Set<string>();
            for (const row of state.retained.members) {
                evidenced.add(`${row.op}/${row.win}`);
            }
            for (const key of state.memberAttempted) {
                const op = key.slice(0, key.indexOf("/"));
                if (!liveOps.has(op) && !evidenced.has(key)) {
                    state.memberAttempted.delete(key);
                }
            }
        },
        rosterNativeIds: (): string[] | null => {
            // M3: an unreadable roster propagates null so creation
            // vetoes, never fabricating an empty `before` roster.
            try {
                const workspaces = enumeratedWorkspaces();
                return workspaces === null ? null : workspaces.map((ws) => state.workspaceIds.idFor(ws));
            } catch (error) {
                void error;
                return null;
            }
        },
        createNativeWorkspace: (): WorkspaceLike | null => {
            const manager = global.display.get_workspace_manager();
            if (manager === null || manager === undefined) {
                return null;
            }
            membershipRoster = null;
            return compatAppendWorkspace(manager, displayTimeNow());
        },
        removeNativeWorkspace: (ws: WorkspaceLike): boolean => {
            const manager = global.display.get_workspace_manager();
            if (manager === null || manager === undefined) {
                return false;
            }
            membershipRoster = null;
            return compatRemoveWorkspace(manager, ws, displayTimeNow());
        },
        workspaceWindowCount: (ws: WorkspaceLike): number | null => {
            try {
                const listed = ws.list_windows();
                if (!Array.isArray(listed)) {
                    return null;
                }
                // Occupancy excludes only windows whose exact
                // Mutter is_on_all_workspaces() read is true:
                // list_windows folds on_all_workspaces windows
                // onto every workspace (located_on_workspace)
                // and removal relocates only the rest, so they
                // never block. Exact false counts as an occupant
                // (managed or unmanaged alike); throw, absent,
                // non-boolean, or unreadable list refuses (null).
                let occupants = 0;
                for (const win of listed) {
                    let onAll: boolean | null = null;
                    try {
                        const probe = typeof win.is_on_all_workspaces === "function"
                            ? win.is_on_all_workspaces()
                            : null;
                        onAll = probe === true ? true : probe === false ? false : null;
                    } catch (error) {
                        void error;
                        onAll = null;
                    }
                    if (onAll === null) {
                        return null;
                    }
                    if (!onAll) {
                        occupants += 1;
                    }
                }
                return occupants;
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
        // Hover actuation license: desired on and accepted by
        // core. Anything else (off, unproved, refused) fences
        // retained hover requests in apply while ordinary focus
        // and tiling actuation proceed.
        focusFollowsCursorProved: (): boolean =>
            state.focusFollowsCursor === true && state.focusFollowsCursorAccepted === true,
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
        pendingWaylandResizes: state.pendingWaylandResizes,
        log: state.log,
    };
}

// Host facts behind the pager strip, read fresh on every mapped
// projection: full monitor geometries from the held output rows
// (measured by buildOutputRows via get_monitor_geometry), the
// proved primary join (report.ts primaryOutputId over the raw
// primary monitor index, never an ordinal guess), and the proved
// PrimaryOnly scope from the enable-time workspace gates.
export interface PagerStripHost {
    readonly outputGeometries: () => ReadonlyMap<string, PagerOutputGeometry>;
    readonly primaryOutput: () => string | undefined;
    // Pager icon resolution: live window (resolveWindowLive only)
    // -> public Shell.WindowTracker app. Window-backed fake apps
    // and apps with a null icon resolve to null (their generic
    // application-x-executable fallback is never painted); a
    // missing tracker or any throw is likewise null.
    readonly iconAppForWindow: (winId: string) => ShellAppLike | null;
    // WindowTracker "tracked-windows-changed" subscription;
    // returns an unsubscribe function, or null when unavailable.
    readonly onTrackedWindowsChanged: (handler: () => void) => (() => void) | null;
}

function pagerIconApp(state: RuntimeState, winId: string): ShellAppLike | null {
    try {
        const win = resolveWindowLive(state, winId);
        if (win === null) {
            return null;
        }
        const tracker = Shell.WindowTracker?.get_default?.() ?? null;
        if (tracker === null || typeof tracker.get_window_app !== "function") {
            return null;
        }
        const app = tracker.get_window_app(win);
        if (app === null || app === undefined || typeof app !== "object") {
            return null;
        }
        if (typeof app.is_window_backed === "function" && app.is_window_backed() === true) {
            return null;
        }
        if (app.icon === null || app.icon === undefined) {
            return null;
        }
        if (typeof app.create_icon_texture !== "function") {
            return null;
        }
        return app;
    } catch (error) {
        void error;
        return null;
    }
}

function onTrackerWindowsChanged(handler: () => void): (() => void) | null {
    try {
        const tracker = Shell.WindowTracker?.get_default?.() ?? null;
        if (tracker === null || typeof tracker.connect !== "function" || typeof tracker.disconnect !== "function") {
            return null;
        }
        const id = tracker.connect("tracked-windows-changed", handler);
        if (typeof id !== "number" || !Number.isSafeInteger(id)) {
            return null;
        }
        return (): void => {
            try {
                tracker.disconnect(id);
            } catch (error) {
                void error;
            }
        };
    } catch (error) {
        void error;
        return null;
    }
}

export function pagerStripHost(state: RuntimeState): PagerStripHost {
    return {
        outputGeometries: (): ReadonlyMap<string, PagerOutputGeometry> => {
            const geometries = new Map<string, PagerOutputGeometry>();
            for (const row of state.outputs) {
                if (row.full !== null) {
                    geometries.set(row.out, row.full);
                }
            }
            return geometries;
        },
        primaryOutput: (): string | undefined => {
            try {
                return primaryOutputId(state.outputs, global.display.get_primary_monitor());
            } catch (error) {
                void error;
                return undefined;
            }
        },
        iconAppForWindow: (winId: string): ShellAppLike | null => pagerIconApp(state, winId),
        onTrackedWindowsChanged: onTrackerWindowsChanged,
    };
}

// Presentation adapter host ports: thin closures over live Shell
// state read at call time (live index, held outputs, display
// facts); the native probes and fences live in presentation.ts.
export function createPresentationPort(state: RuntimeState): PresentationAdapterPort {
    return createNativePresentationPort({
        windowGroup: (): unknown => global.window_group,
        stage: (): unknown => global.stage,
        resolveWindow: (winId: string): unknown => resolveWindowLive(state, winId),
        isUnmanaged: (win: unknown): boolean => state.unmanagedWindows.has(win as WindowLike),
        inScope: (win: unknown): boolean =>
            state.scope.length === 0 || windowMatchesScope(win as WindowLike, state.scope),
        liveHome: (winId: string): { out: string; ws: string } | null => {
            const win = resolveWindowLive(state, winId);
            return win === null ? null : applyHost(state).readLiveMembership(win);
        },
        outputs: (): readonly OutputIdentityRow[] => state.outputs,
        // M3 tri-state proof read, deliberately not routed through
        // `shellHost`: only `visible === false` proves the
        // Overview hidden, and this direct read keeps the
        // frame-callback paint gate off `shellHost` reconstruction
        // (and its layout-monitor read) on every frame.
        overviewVisible: (): boolean | null => {
            try {
                const visible: unknown = Main.overview.visible;
                return visible === true ? true : visible === false ? false : null;
            } catch (error) {
                void error;
                return null;
            }
        },
        monitorFullscreen: (monitorIndex: number): boolean | null => {
            try {
                // Held output rows can outlive a disconnect until
                // the next snapshot: never pass an index outside
                // Mutter's current logical range (unproved, so
                // null fails the paint gate closed as before).
                const provedCount = provedMonitorCount(global.display);
                if (provedCount !== null && (monitorIndex < 0 || monitorIndex >= provedCount)) {
                    return null;
                }
                const value: unknown = global.display.get_monitor_in_fullscreen(monitorIndex);
                return typeof value === "boolean" ? value : null;
            } catch (error) {
                void error;
                return null;
            }
        },
        ownedMode: (): boolean => state.ownedMode === true,
        activeGrab: (): ActiveGrabFacts | null => state.inputTracker?.activeGrabFacts() ?? null,
        focusedWindowObject: (): unknown => {
            try {
                return global.display.get_focus_window();
            } catch (error) {
                void error;
                return undefined;
            }
        },
        invalidWatermark: (): string => String(state.invalidCounter),
        structuralWatermark: (): string => String(state.structuralCounter),
        // Seeded at enable and refreshed only by stored
        // appearance signals; the null fallback re-seeds once
        // for hosts constructed before seeding.
        appearance: (): GnomeAppearance => {
            if (state.appearance === null) {
                refreshStateAppearance(state);
            }
            return state.appearance as GnomeAppearance;
        },
        log: state.log,
    });
}
