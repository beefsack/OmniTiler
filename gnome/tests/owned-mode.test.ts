// Stage 4a owned-mode unit tests: native handshake byte pin (golden
// captured from the pre-4a producer), owned capabilities + probe
// refusal, settings mode, observe seeds/readbacks, report shape,
// the output arrival arm, and the intent apply gate. The real-core
// owned handshake/report journey lives in owned-conformance.test.ts.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

import type { WindowLike, WorkspaceLike } from "gi://Meta";
import {
    buildHandshakeRequest,
    type WorldIntentDesire,
    type WorldIntentStore,
    type WorldReply,
} from "../../ts/world-client/src/index";
import { applyWorldReply } from "../src/apply";
import OmnitilerExtension from "../src/extension";
import { buildLiveIndex, requestBind, runCapture, unwireWindow } from "../src/capture-loop";
import { IntentApplyGate } from "../src/intent-apply-gate";
import { silentLogger } from "../src/log";
import { captureObservation } from "../src/observe";
import { shellHost as stateShellHost } from "../src/shell-host";
import { buildReport, type RetainedAttempts } from "../src/report";
import {
    OWNED_DEV_ENV_KEY,
    PER_DISPLAY_WORKSPACES_KEY,
    armOwnedVisibility,
    clearRetained,
    createState,
    gnomeCapabilities,
    gnomeIdentity,
    gnomeOwnedCapabilities,
    ownedDevSwitchRequested,
    isHomeSeedEligible,
    ownedIntentReady,
    ownedModeSource,
    readGnomeSettingsSnapshot,
    resolveOwnedMode,
    type RuntimeState,
} from "../src/runtime-state";
import { GnomeVisibility, type VisibilityHost } from "../src/visibility";
import { createGnomeIntentGate, createGnomeIntentStore } from "../src/world-intent";
import { __flushGlue, __pendingGlue, __setMonotonicMs, __setTimeoutFailure } from "./gjs/GLib";
import { __appearPlanner, __fireMutterChanged } from "./gjs/Gio";
import { __fireSessionUpdated, __resetMain, __setSessionLocked, layoutManager } from "./gjs/main";
import MetaFake from "./gjs/Meta";
import { gjsFake } from "./gjs/state";
import {
    FakeDisplay,
    FakeManager,
    FakeWindow,
    applyHost,
    observedFact,
    readyConfig,
    replyShell,
    shellHost,
} from "./support/shell-fakes";
import {
    acceptCapture,
    acceptPlannerBind,
    bootOwnedParked,
    bootParked,
    cleanGlobal,
    completeDisplayConfig,
    completeIntentSeed,
    flushMicrotasks,
    installFakeGlobal,
    pendingPlannerBody,
    refusePendingResume,
    setMonitorConnectorIndex,
    schemaDefaultSettings,
    shortcutSettings,
    waitForPendingPlannerBody,
} from "./support/shell-harness";

const IDENTITY = gnomeIdentity();

// Goldens captured byte-exact from the pre-stage-4a native producer
// (buildHandshakeRequest over gnomeCapabilities for every gate
// combination, adapter-1 / req-0), migrated only for the approved
// clearFocus and attachedModalDialogs declarations GNOME now sends.
const GOLDEN_ALL_STATIC =
    "{\"type\":\"handshake\",\"v\":4,\"adapter\":\"adapter-1\",\"req\":\"req-0\",\"applicationIdentity\":{\"appId\":null,\"executable\":null,\"processId\":null},\"capabilities\":{\"hostOwned\":true,\"equalCount\":false,\"sharedNativeRoster\":true,\"birthClear\":true,\"nativeSelectorScope\":\"all-outputs\",\"windowSuppression\":false,\"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":false,\"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[\"privileged\",\"activationInhibited\",\"toolWindow\",\"owned\",\"executable\",\"processId\",\"activationPolicy\",\"layer\",\"shellSurface\"],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":true,\"attachedModalDialogs\":true}}";
const GOLDEN_PRIMARY_STATIC =
    "{\"type\":\"handshake\",\"v\":4,\"adapter\":\"adapter-1\",\"req\":\"req-0\",\"applicationIdentity\":{\"appId\":null,\"executable\":null,\"processId\":null},\"capabilities\":{\"hostOwned\":true,\"equalCount\":false,\"sharedNativeRoster\":true,\"birthClear\":true,\"nativeSelectorScope\":\"primary-only\",\"windowSuppression\":false,\"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":false,\"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[\"privileged\",\"activationInhibited\",\"toolWindow\",\"owned\",\"executable\",\"processId\",\"activationPolicy\",\"layer\",\"shellSurface\"],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":true,\"attachedModalDialogs\":true}}";
const GOLDEN_ALL_DYNAMIC =
    "{\"type\":\"handshake\",\"v\":4,\"adapter\":\"adapter-1\",\"req\":\"req-0\",\"applicationIdentity\":{\"appId\":null,\"executable\":null,\"processId\":null},\"capabilities\":{\"hostOwned\":true,\"equalCount\":false,\"sharedNativeRoster\":true,\"birthClear\":true,\"nativeSelectorScope\":\"all-outputs\",\"windowSuppression\":false,\"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":false,\"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[\"privileged\",\"activationInhibited\",\"toolWindow\",\"owned\",\"executable\",\"processId\",\"activationPolicy\",\"layer\",\"shellSurface\"],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":true,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":true,\"attachedModalDialogs\":true}}";
const GOLDEN_PRIMARY_DYNAMIC =
    "{\"type\":\"handshake\",\"v\":4,\"adapter\":\"adapter-1\",\"req\":\"req-0\",\"applicationIdentity\":{\"appId\":null,\"executable\":null,\"processId\":null},\"capabilities\":{\"hostOwned\":true,\"equalCount\":false,\"sharedNativeRoster\":true,\"birthClear\":true,\"nativeSelectorScope\":\"primary-only\",\"windowSuppression\":false,\"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":false,\"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[\"privileged\",\"activationInhibited\",\"toolWindow\",\"owned\",\"executable\",\"processId\",\"activationPolicy\",\"layer\",\"shellSurface\"],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":true,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":true,\"attachedModalDialogs\":true}}";
const GOLDEN_ALL_STATIC_PAGER =
    "{\"type\":\"handshake\",\"v\":4,\"adapter\":\"adapter-1\",\"req\":\"req-0\",\"applicationIdentity\":{\"appId\":null,\"executable\":null,\"processId\":null},\"capabilities\":{\"hostOwned\":true,\"equalCount\":false,\"sharedNativeRoster\":true,\"birthClear\":true,\"nativeSelectorScope\":\"all-outputs\",\"windowSuppression\":false,\"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":false,\"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[\"privileged\",\"activationInhibited\",\"toolWindow\",\"owned\",\"executable\",\"processId\",\"activationPolicy\",\"layer\",\"shellSurface\"],\"detachedFullscreenView\":false,\"nonOverlayPager\":true,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":true,\"attachedModalDialogs\":true}}";

describe("native handshake golden pin", () => {
    it("keeps native handshake bytes identical for every gate combination", () => {
        assert.equal(buildHandshakeRequest("adapter-1", "req-0", IDENTITY, gnomeCapabilities(false, false, false)), GOLDEN_ALL_STATIC);
        assert.equal(buildHandshakeRequest("adapter-1", "req-0", IDENTITY, gnomeCapabilities(true, false, false)), GOLDEN_PRIMARY_STATIC);
        assert.equal(buildHandshakeRequest("adapter-1", "req-0", IDENTITY, gnomeCapabilities(false, true, false)), GOLDEN_ALL_DYNAMIC);
        assert.equal(buildHandshakeRequest("adapter-1", "req-0", IDENTITY, gnomeCapabilities(true, true, false)), GOLDEN_PRIMARY_DYNAMIC);
        assert.equal(buildHandshakeRequest("adapter-1", "req-0", IDENTITY, gnomeCapabilities(false, false, true)), GOLDEN_ALL_STATIC_PAGER);
        assert.equal(gnomeCapabilities(false, false).attachedModalDialogs, true, "native GNOME declares attached modal dialogs");
    });
});

describe("owned capabilities and probe", () => {
    it("declares the owned contract shape and builds a valid handshake", () => {
        const caps = gnomeOwnedCapabilities(true);
        assert.equal(caps.hostOwned, false);
        assert.equal(caps.windowSuppression, true);
        assert.equal(caps.stateNeutralSuppression, true);
        assert.equal(caps.levelTriggeredVisibility, true);
        assert.equal(caps.attachedModalDialogs, true);
        assert.equal(caps.nativeSelectorScope, "per-output");
        assert.equal(caps.sharedNativeRoster, false);
        assert.equal(caps.nativeDynamicRoster, false);
        assert.equal(caps.equalCount, false);
        assert.equal(caps.birthClear, true);
        assert.equal(caps.maximize, true);
        assert.equal(caps.fullscreen, true);
        assert.equal(caps.nativeSticky, true);
        assert.equal(caps.nonOverlayPager, true);
        assert.deepEqual(caps.unavailableFacts, gnomeCapabilities(false, false).unavailableFacts);
        assert.notEqual(buildHandshakeRequest("adapter-1", "req-0", IDENTITY, caps), null);
    });

    it("refuses owned declarations without window suppression", () => {
        const caps = { ...gnomeOwnedCapabilities(false), windowSuppression: false };
        assert.equal(buildHandshakeRequest("adapter-1", "req-0", IDENTITY, caps), null);
    });

    it("resolves the switch only when requested and probed", () => {
        assert.equal(resolveOwnedMode(true, true), true);
        assert.equal(resolveOwnedMode(true, false), false);
        assert.equal(resolveOwnedMode(false, true), false);
        assert.equal(resolveOwnedMode(false, false), false);
    });

    it("probes all three inhibit functions on the prototype target", () => {
        const base: VisibilityHost = {
            listWindows: (): readonly WindowLike[] => [],
            getFocusWindow: (): WindowLike | null => null,
            clearFocus: (): boolean => false,
            isMemberHideable: (): boolean => false,
            isArmed: (): boolean => false,
            capabilityTarget: (): object | null => ({}),
            primaryOnly: (): boolean => false,
            primaryMonitorIndex: (): number | null => 0,
            logger: silentLogger,
        };
        assert.equal(new GnomeVisibility(base).available, false);
        const full: VisibilityHost = {
            ...base,
            capabilityTarget: (): object | null => ({
                inhibit_mapped: (): void => undefined,
                uninhibit_mapped: (): void => undefined,
                is_mapped_inhibited: (): boolean => false,
            }),
        };
        assert.equal(new GnomeVisibility(full).available, true);
        const partial: VisibilityHost = {
            ...base,
            capabilityTarget: (): object | null => ({
                inhibit_mapped: (): void => undefined,
                uninhibit_mapped: (): void => undefined,
            }),
        };
        assert.equal(new GnomeVisibility(partial).available, false);
        assert.equal(resolveOwnedMode(true, new GnomeVisibility(partial).available), false);
    });
});

describe("owned settings mode", () => {
    function stateWithWorkspaceMode(value: string | null): RuntimeState {
        const state = createState();
        state.ownedMode = true;
        state.extensionSettings = {
            get_string: (key: string): string => {
                if (key === "workspace-mode" && value !== null) {
                    return value;
                }
                throw new Error("unreadable in test");
            },
        } as unknown as RuntimeState["extensionSettings"];
        return state;
    }

    it("sends the extension workspace-mode in owned mode", () => {
        const shared = readGnomeSettingsSnapshot(stateWithWorkspaceMode("shared"));
        assert.deepEqual(shared.values.find(([key]) => key === "mode"), ["mode", "shared"]);
        const perOutput = readGnomeSettingsSnapshot(stateWithWorkspaceMode("per-output-local"));
        assert.deepEqual(perOutput.values.find(([key]) => key === "mode"), ["mode", "per-output-local"]);
    });

    it("omits mode when unreadable or out of grammar in owned mode", () => {
        assert.equal(readGnomeSettingsSnapshot(stateWithWorkspaceMode(null)).values.some(([key]) => key === "mode"), false);
        assert.equal(readGnomeSettingsSnapshot(stateWithWorkspaceMode("bogus")).values.some(([key]) => key === "mode"), false);
    });
});

describe("observe seeds and suppression readback", () => {
    it("seeds the live workspace index on switching outputs", () => {
        const manager = new FakeManager(2);
        const win = new FakeWindow(70, "App", { x: 0, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const snapshot = captureObservation(shellHost(display), [], readyConfig());
        assert.ok(snapshot !== null);
        assert.equal(snapshot.windows[0]?.homeSeed, 1);
        assert.equal(snapshot.windows[0]?.suppressedByUs, false);
    });

    it("holds the inventory incomplete when a scoped window's app id read throws", () => {
        const manager = new FakeManager(2);
        const win = new FakeWindow(72, null, { x: 0, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        // Scoped candidate whose app-id read throws: no proof
        // either way, so the inventory must hold incomplete
        // rather than omit it from a complete report (core would
        // read that as a departure). A clean null read is the
        // opposite proof and skips; see the classless-candidate
        // scoped test below.
        win.get_wm_class = (): string | null => {
            throw new Error("transiently unreadable");
        };
        win.get_sandboxed_app_id = (): string | null => {
            throw new Error("transiently unreadable");
        };
        const held = captureObservation(shellHost(display), ["App"], readyConfig());
        assert.ok(held !== null);
        assert.equal(held.complete, false, "throwing app-id read holds the inventory");
        assert.equal(held.windows.length, 0, "undecidable row is not emitted");
        win.get_wm_class = (): string | null => win.appId;
        win.get_sandboxed_app_id = (): string | null => win.appId;
        win.appId = "Other";
        const scoped = captureObservation(shellHost(display), ["App"], readyConfig());
        assert.ok(scoped !== null);
        assert.equal(scoped.complete, true, "proved out-of-scope window leaves the inventory complete");
        assert.equal(scoped.windows.length, 0);
    });

    // Repro (review follow-up Finding 2, ordering): a readable
    // non-candidate window (TOOLTIP = Meta.WindowType 11 in the
    // fake) with no app id must be excluded by the candidate
    // boundary, never hold a scoped capture incomplete. The scoped
    // null check must not run before the candidate filter.
    it("scoped capture stays complete when a classless tooltip window is present", () => {
        const manager = new FakeManager(2);
        const app = new FakeWindow(80, "App", { x: 0, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
        const tip = new FakeWindow(81, null, { x: 10, y: 10, width: 40, height: 20 }, manager.workspaces[1] as WorkspaceLike);
        tip.windowType = 11;
        const display = new FakeDisplay(manager, [app, tip], app);
        const scoped = captureObservation(shellHost(display), ["App"], readyConfig());
        assert.ok(scoped !== null);
        assert.equal(scoped.complete, true, "readable non-candidate must not wedge a scoped capture");
        assert.deepEqual(scoped.windows.map((w) => w.win), ["80"]);
    });

    // Repro (Finding 2, permanently classless foreign candidate):
    // a NORMAL window whose app-id reads cleanly return null (no
    // throw) is proved out of scope by that clean read, so it must
    // not hold every scoped capture incomplete for its lifetime.
    it("scoped capture stays complete when a foreign candidate window is permanently classless", () => {
        const manager = new FakeManager(2);
        const app = new FakeWindow(82, "App", { x: 0, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
        const foreign = new FakeWindow(83, null, { x: 420, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [app, foreign], app);
        const scoped = captureObservation(shellHost(display), ["App"], readyConfig());
        assert.ok(scoped !== null);
        assert.equal(scoped.complete, true, "clean null app id on a foreign candidate proves out of scope");
        assert.deepEqual(scoped.windows.map((w) => w.win), ["82"]);
    });

    // Guard (Finding 2 fix direction): a throwing app-id read is
    // transiently unreadable evidence and must still hold the
    // scoped inventory incomplete.
    it("scoped capture still holds incomplete when the app-id read throws", () => {
        const manager = new FakeManager(2);
        const app = new FakeWindow(84, "App", { x: 0, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
        const unreadable = new FakeWindow(85, null, { x: 420, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
        unreadable.get_wm_class = (): string | null => {
            throw new Error("transiently unreadable");
        };
        unreadable.get_sandboxed_app_id = (): string | null => {
            throw new Error("transiently unreadable");
        };
        const display = new FakeDisplay(manager, [app, unreadable], app);
        const held = captureObservation(shellHost(display), ["App"], readyConfig());
        assert.ok(held !== null);
        assert.equal(held.complete, false, "throwing app-id read still holds the inventory");
    });

    // Contract: any throw in the scoped app-id read holds the
    // report. The sandboxed id has precedence over WM_CLASS, so a
    // throwing sandboxed read cannot be discharged by a clean
    // WM_CLASS verdict naming a foreign app.
    it("scoped capture holds incomplete when the sandboxed app-id read throws despite a foreign WM_CLASS", () => {
        const manager = new FakeManager(2);
        const app = new FakeWindow(86, "App", { x: 0, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
        const unreadable = new FakeWindow(87, "Other", { x: 420, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
        unreadable.get_sandboxed_app_id = (): string | null => {
            throw new Error("transiently unreadable");
        };
        const display = new FakeDisplay(manager, [app, unreadable], app);
        const held = captureObservation(shellHost(display), ["App"], readyConfig());
        assert.ok(held !== null);
        assert.equal(held.complete, false, "throwing sandboxed read holds despite foreign WM_CLASS");
        assert.deepEqual(held.windows.map((w) => w.win), ["86"]);
    });

    // Contract: the candidate filter runs before the app-id read,
    // so a readable non-candidate's app-id getters are never
    // called at all in a scoped capture.
    it("scoped capture never reads the app id of a non-candidate window", () => {
        const manager = new FakeManager(2);
        const app = new FakeWindow(88, "App", { x: 0, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
        const tip = new FakeWindow(89, null, { x: 10, y: 10, width: 40, height: 20 }, manager.workspaces[1] as WorkspaceLike);
        tip.windowType = 11;
        let appReads = 0;
        tip.get_wm_class = (): string | null => {
            appReads += 1;
            throw new Error("must not be read");
        };
        tip.get_sandboxed_app_id = (): string | null => {
            appReads += 1;
            throw new Error("must not be read");
        };
        const display = new FakeDisplay(manager, [app, tip], app);
        const scoped = captureObservation(shellHost(display), ["App"], readyConfig());
        assert.ok(scoped !== null);
        assert.equal(scoped.complete, true, "non-candidate must not wedge a scoped capture");
        assert.deepEqual(scoped.windows.map((w) => w.win), ["88"]);
        assert.equal(appReads, 0, "non-candidate app id is never read");
    });

    it("never seeds a sticky window", () => {
        const manager = new FakeManager(2);
        const win = new FakeWindow(71, "App", { x: 0, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
        win.onAllWorkspaces = true;
        const display = new FakeDisplay(manager, [win], win);
        const snapshot = captureObservation(shellHost(display), [], readyConfig());
        assert.ok(snapshot !== null);
        assert.equal(snapshot.windows[0]?.homeSeed, null);
    });

    it("seeds only windows present when owned mode was armed, across captures and rebinds", () => {
        const manager = new FakeManager(2);
        const pre = new FakeWindow(73, "App", { x: 0, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [pre], pre);
        const scope = installFakeGlobal(display, manager);
        try {
            const state = createState();
            state.ownedMode = true;
            state.workspaceGates = [false, true];
            armOwnedVisibility(state);
            layoutManager.monitors = [{}];
            const host = stateShellHost(state);
            const first = captureObservation(host, [], readyConfig());
            assert.ok(first !== null);
            assert.equal(first.windows[0]?.homeSeed, 1, "pre-existing window keeps its first-start seed");
            const newcomer = new FakeWindow(74, "App", { x: 420, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
            display.windows.push(newcomer);
            const second = captureObservation(host, [], readyConfig());
            assert.ok(second !== null);
            assert.equal(second.windows.find((w) => w.win === "74")?.homeSeed, null, "window created after arming rides no seed");
            assert.equal(second.windows.find((w) => w.win === "73")?.homeSeed, 1, "a retried capture still seeds the pre-existing window");
            clearRetained(state);
            const third = captureObservation(host, [], readyConfig());
            assert.ok(third !== null);
            assert.equal(third.windows.find((w) => w.win === "73")?.homeSeed, 1, "seed eligibility survives a session rebind");
            assert.equal(third.windows.find((w) => w.win === "74")?.homeSeed, null, "newcomer still rides no seed after the rebind");
        } finally {
            cleanGlobal(scope);
        }
    });

    it("seeds nothing when the arm-time snapshot read fails", () => {
        const manager = new FakeManager(2);
        const pre = new FakeWindow(75, "App", { x: 0, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [pre], pre);
        const scope = installFakeGlobal(display, manager);
        try {
            const realListAllWindows = display.list_all_windows.bind(display);
            let rosterReadable = false;
            display.list_all_windows = (): WindowLike[] => {
                if (!rosterReadable) {
                    throw new Error("roster unreadable at arm time");
                }
                return realListAllWindows();
            };
            const state = createState();
            state.ownedMode = true;
            state.workspaceGates = [false, true];
            armOwnedVisibility(state);
            rosterReadable = true;
            const newcomer = new FakeWindow(76, "App", { x: 420, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
            display.windows.push(newcomer);
            layoutManager.monitors = [{}];
            const host = stateShellHost(state);
            const snapshot = captureObservation(host, [], readyConfig());
            assert.ok(snapshot !== null);
            assert.equal(snapshot.windows.find((w) => w.win === "75")?.homeSeed, null, "failed arm-time snapshot seeds nothing once the roster is readable again");
            assert.equal(snapshot.windows.find((w) => w.win === "76")?.homeSeed, null, "window created after the failed arm rides no seed");
        } finally {
            cleanGlobal(scope);
        }
    });

    // Arm-time closed-owner seeding: a fresh runtime (every
    // enable, e.g. after lock/unlock re-enables the extension)
    // starts with an empty unmanagedWindows, so a parent that
    // closed before the arm was never observed "unmanaging".
    // The arm-time proof is raw Mutter roster membership
    // (display.list_all_windows() at arm, the same read
    // snapshotHomeSeedWindows already makes): a transient owner
    // the raw roster omits is positively closed, so the child
    // encodes owner null with its raw transient/modal facts.
    // Roster membership here is the RAW list, never liveSet or
    // the scope-filtered capture roster.
    const armFreshState = (ownedMode = true, beforeArm?: (state: RuntimeState) => void): { state: RuntimeState } => {
        const state = createState();
        state.ownedMode = ownedMode;
        state.workspaceGates = [false, true];
        beforeArm?.(state);
        armOwnedVisibility(state);
        return { state };
    };
    const childRow = (state: RuntimeState, seq: string): { transient: boolean; transientFor: string | null; modal: boolean } => {
        layoutManager.monitors = [{}];
        const snap = captureObservation(stateShellHost(state), [], readyConfig());
        assert.ok(snap !== null);
        const found = snap.windows.find((w) => w.win === seq);
        assert.ok(found !== undefined, `window ${seq} captured`);
        return { transient: found.transient, transientFor: found.transientFor, modal: found.modal };
    };

    it("marks an already-closed parent closed at arm time when the raw roster omits it", () => {
        const manager = new FakeManager(2);
        const rect = { x: 0, y: 0, width: 400, height: 300 };
        const ws = manager.workspaces[1] as WorkspaceLike;
        // Stale native owner object: closed before this enable,
        // retained only as the child's transient-for pointer.
        const parent = new FakeWindow(781, "App", rect, ws);
        const child = new FakeWindow(782, "App", rect, ws);
        child.windowType = 4;
        child.transientForWin = parent;
        // Raw roster lists the child only: the parent is omitted.
        const display = new FakeDisplay(manager, [child], child);
        const scope = installFakeGlobal(display, manager);
        try {
            const { state } = armFreshState();
            assert.equal(state.unmanagedWindows.has(parent), true, "arm-time raw roster absence positively marks the stale owner closed");
            assert.deepEqual(childRow(state, "782"), { transient: true, transientFor: null, modal: true });
        } finally {
            cleanGlobal(scope);
        }
    });

    it("seeds a closed parent at arm in native mode too, without home seeds", () => {
        const manager = new FakeManager(2);
        const rect = { x: 0, y: 0, width: 400, height: 300 };
        const ws = manager.workspaces[1] as WorkspaceLike;
        const parent = new FakeWindow(793, "App", rect, ws);
        const child = new FakeWindow(794, "App", rect, ws);
        child.windowType = 4;
        child.transientForWin = parent;
        const display = new FakeDisplay(manager, [child], child);
        const scope = installFakeGlobal(display, manager);
        try {
            const { state } = armFreshState(false);
            assert.equal(state.visibilityArmed, false, "native mode stays disarmed for visibility");
            assert.equal(state.unmanagedWindows.has(parent), true, "native arm-time raw roster absence positively marks the stale owner closed");
            assert.equal(isHomeSeedEligible(state, child), false, "native mode takes no homeSeed snapshot");
            assert.deepEqual(childRow(state, "794"), { transient: true, transientFor: null, modal: true });
        } finally {
            cleanGlobal(scope);
        }
    });

    it("does not treat throwing or malformed parent getters as closed at arm", () => {
        const manager = new FakeManager(2);
        const rect = { x: 0, y: 0, width: 400, height: 300 };
        const ws = manager.workspaces[1] as WorkspaceLike;
        const absentParent = new FakeWindow(795, "App", rect, ws);
        const throwingChild = new FakeWindow(796, "App", rect, ws);
        throwingChild.get_transient_for = (): WindowLike | null => { throw new Error("parent unreadable at arm"); };
        const malformedChild = new FakeWindow(797, "App", rect, ws);
        malformedChild.get_transient_for = (): WindowLike | null => 42 as unknown as WindowLike;
        const goodChild = new FakeWindow(798, "App", rect, ws);
        goodChild.windowType = 4;
        goodChild.transientForWin = absentParent;
        const display = new FakeDisplay(manager, [throwingChild, malformedChild, goodChild], goodChild);
        const scope = installFakeGlobal(display, manager);
        try {
            const { state } = armFreshState();
            assert.equal(state.unmanagedWindows.has(throwingChild), false, "a throwing getter marks nothing closed");
            assert.equal(state.unmanagedWindows.has(malformedChild), false, "a malformed getter marks nothing closed");
            assert.equal(state.unmanagedWindows.has(absentParent), true, "a readable absent object owner still seeds closed");
        } finally {
            cleanGlobal(scope);
        }
    });

    it("marks an already-closed parent closed again after a disable/re-enable (fresh state)", () => {
        const manager = new FakeManager(2);
        const rect = { x: 0, y: 0, width: 400, height: 300 };
        const ws = manager.workspaces[1] as WorkspaceLike;
        const parent = new FakeWindow(783, "App", rect, ws);
        const child = new FakeWindow(784, "App", rect, ws);
        child.windowType = 4;
        child.transientForWin = parent;
        const display = new FakeDisplay(manager, [child], child);
        const scope = installFakeGlobal(display, manager);
        try {
            // First enable arms a fresh state; disable discards
            // it (Extension.enable always createState()s anew),
            // closure knowledge included.
            const first = armFreshState().state;
            assert.equal(first.unmanagedWindows.has(parent), true, "first arm marks the closed parent");
            // Re-enable: brand-new RuntimeState, same display.
            const second = armFreshState().state;
            assert.notEqual(second, first);
            assert.equal(second.unmanagedWindows.has(parent), true, "re-enable arm re-derives the closure from raw roster absence");
            assert.deepEqual(childRow(second, "784"), { transient: true, transientFor: null, modal: true });
        } finally {
            cleanGlobal(scope);
        }
    });

    it("keeps a raw-roster-present parent as owner when it is held, excluded, or actor-unreadable", () => {
        const variants: Array<{
            name: string;
            parentSeq: number;
            childSeq: number;
            setup: (parent: FakeWindow, state: RuntimeState) => void;
        }> = [
            {
                // Parent in the raw list but held out of the
                // capture row set (its frame rect is unreadable,
                // so its row is held incomplete).
                name: "held",
                parentSeq: 785,
                childSeq: 786,
                setup: (parent) => {
                    parent.get_frame_rect = () => { throw new Error("rect unreadable at arm"); };
                },
            },
            {
                // Parent in the raw list but excluded by scope.
                name: "scope-excluded",
                parentSeq: 787,
                childSeq: 788,
                setup: (_parent, state) => { state.scope = ["App"]; },
            },
            {
                // Parent in the raw list but its actor is
                // unreadable, so it never enters liveSet.
                name: "actor-unreadable",
                parentSeq: 789,
                childSeq: 790,
                setup: (parent) => {
                    parent.get_compositor_private = () => { throw new Error("actor unreadable at arm"); };
                },
            },
        ];
        for (const variant of variants) {
            const manager = new FakeManager(2);
            const rect = { x: 0, y: 0, width: 400, height: 300 };
            const ws = manager.workspaces[1] as WorkspaceLike;
            const parent = new FakeWindow(variant.parentSeq, variant.name === "scope-excluded" ? "Foreign" : "App", rect, ws);
            const child = new FakeWindow(variant.childSeq, "App", rect, ws);
            child.windowType = 4;
            child.transientForWin = parent;
            // The parent IS in the raw Mutter roster in every
            // variant: raw membership, not capture/liveSet
            // membership, is the absence witness.
            const display = new FakeDisplay(manager, [parent, child], child);
            const scope = installFakeGlobal(display, manager);
            try {
                // Setup must land before the arm: the arm is what
                // reads state.scope and the parent's liveness, so
                // applying it afterwards would leave the arm-time
                // assertion below vacuous for every variant.
                const { state } = armFreshState(true, (s) => variant.setup(parent, s));
                assert.equal(state.unmanagedWindows.has(parent), false, `${variant.name}: raw-roster-present parent must not be marked closed at arm`);
                assert.deepEqual(
                    childRow(state, String(variant.childSeq)),
                    { transient: true, transientFor: String(variant.parentSeq), modal: true },
                    `${variant.name}: live owner identity stays encoded`,
                );
            } finally {
                cleanGlobal(scope);
            }
        }
    });

    it("marks nothing closed at arm when the raw roster read fails or is not an array", () => {
        const variants: Array<{ name: string; fail: (display: FakeDisplay) => void }> = [
            {
                name: "throwing roster",
                fail: (display) => {
                    display.list_all_windows = (): WindowLike[] => { throw new Error("roster unreadable at arm"); };
                },
            },
            {
                name: "non-array roster",
                fail: (display) => {
                    display.list_all_windows = (): WindowLike[] => null as unknown as WindowLike[];
                },
            },
        ];
        for (const variant of variants) {
            const manager = new FakeManager(2);
            const rect = { x: 0, y: 0, width: 400, height: 300 };
            const ws = manager.workspaces[1] as WorkspaceLike;
            const parent = new FakeWindow(791, "App", rect, ws);
            const child = new FakeWindow(792, "App", rect, ws);
            child.windowType = 4;
            child.transientForWin = parent;
            const display = new FakeDisplay(manager, [parent, child], child);
            const scope = installFakeGlobal(display, manager);
            try {
                const realListAllWindows = display.list_all_windows.bind(display);
                variant.fail(display);
                const { state } = armFreshState();
                display.list_all_windows = realListAllWindows;
                assert.equal(state.unmanagedWindows.has(parent), false, `${variant.name}: a failed arm-time read marks nothing closed`);
                assert.equal(state.unmanagedWindows.has(child), false, `${variant.name}: a failed arm-time read marks nothing closed`);
                assert.deepEqual(
                    childRow(state, "792"),
                    { transient: true, transientFor: "791", modal: true },
                    `${variant.name}: owner identity survives an unreadable arm-time roster`,
                );
            } finally {
                cleanGlobal(scope);
            }
        }
    });

    it("wires a raw-listed actor-unreadable parent in buildLiveIndex so its close is recorded, without admitting it", async () => {
        const manager = new FakeManager(2);
        const rect = { x: 0, y: 0, width: 400, height: 300 };
        const ws = manager.workspaces[1] as WorkspaceLike;
        const parent = new FakeWindow(801, "App", rect, ws);
        const child = new FakeWindow(802, "App", rect, ws);
        child.windowType = 4;
        child.transientForWin = parent;
        // Actor unreadable: the parent is in the raw roster but
        // can never pass windowLivenessOk, so it is never
        // indexable. It must still be wired (wireWindow above
        // the liveness filter) or its later close is invisible
        // to a fresh runtime.
        parent.get_compositor_private = () => { throw new Error("actor unreadable"); };
        const display = new FakeDisplay(manager, [parent, child], child);
        const scope = installFakeGlobal(display, manager);
        const state = createState();
        state.ownedMode = true;
        state.workspaceGates = [false, true];
        try {
            const roster = buildLiveIndex(state);
            assert.ok(roster !== null);
            assert.equal(state.liveRosterIds.has("801"), true, "raw roster membership is recorded before the liveness filter");
            assert.equal(state.liveSet.has(parent), false, "unreadable parent is not admitted to liveSet");
            assert.equal(state.liveIndex.has("801"), false, "unreadable parent is not admitted to liveIndex");
            assert.equal(state.liveSet.has(child), true, "readable child is admitted as before");
            // Signals on the wired-but-unadmitted parent must
            // neither admit it nor leave a capture wake/flight
            // running (handlers may noteInvalid, but with no
            // client and a pending config runCapture must not
            // spin up).
            parent.fire("size-changed", parent as never);
            parent.fire("notify::wm-class", parent as never);
            await flushMicrotasks();
            assert.equal(state.liveSet.has(parent), false, "parent signals do not admit the unreadable parent");
            assert.equal(state.liveIndex.has("801"), false, "parent signals do not index the unreadable parent");
            assert.equal(state.captureWakeId, null, "parent signals start no capture wake");
            assert.equal(state.captureInFlight, false, "parent signals start no capture flight");
            // The parent closes before ever becoming indexable:
            // "unmanaging" is mark-only in wireWindow, so this
            // records the closure without any capture here.
            parent.fire("unmanaging", parent as never);
            assert.equal(state.unmanagedWindows.has(parent), true, "wiring recorded the never-indexable parent's close");
            parent.destroyed = true;
            display.windows.splice(display.windows.indexOf(parent), 1);
            assert.deepEqual(childRow(state, "802"), { transient: true, transientFor: null, modal: true });
        } finally {
            unwireWindow(state, parent);
            unwireWindow(state, child);
            cleanGlobal(scope);
        }
    });

    it("separates ledger-hidden windows from deferred-show candidates", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(72, "App", { x: 0, y: 0, width: 400, height: 300 }, manager.workspaces[0] as WorkspaceLike);
        win.hidden = true;
        const candidates: string[] = [];
        const host = {
            ...shellHost(new FakeDisplay(manager, [win], win)),
            isSuppressedByUs: (): boolean => true,
            onDeferredShowCandidate: (winId: string): void => { candidates.push(winId); },
        };
        const snapshot = captureObservation(host, [], readyConfig());
        assert.ok(snapshot !== null);
        assert.equal(snapshot.windows[0]?.suppressedByUs, true);
        assert.equal(snapshot.windows[0]?.hidden, true);
        assert.deepEqual(candidates, []);
    });

    it("threads the runtime owned-mode fact into the observe host", () => {
        const manager = new FakeManager(2);
        const win = new FakeWindow(77, "App", { x: 0, y: 0, width: 400, height: 300 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        try {
            const state = createState();
            state.workspaceGates = [false, true];
            layoutManager.monitors = [{}];
            state.ownedMode = true;
            const ownedHost = stateShellHost(state);
            assert.equal(ownedHost.ownedMode, true);
            const ownedSnap = captureObservation(ownedHost, [], readyConfig());
            assert.ok(ownedSnap !== null);
            assert.deepEqual(ownedSnap.native[0]?.order, ["w0", "w1"]);
            assert.equal(ownedSnap.native[0]?.current, "w0");
            assert.deepEqual(ownedSnap.native[0]?.occupancy, [], "owned mode builds no occupancy rows");
            state.ownedMode = false;
            const nativeHost = stateShellHost(state);
            assert.equal(nativeHost.ownedMode, false);
            const nativeSnap = captureObservation(nativeHost, [], readyConfig());
            assert.ok(nativeSnap !== null);
            assert.deepEqual(nativeSnap.native[0]?.occupancy, [
                { native: "w0", count: 0 },
                { native: "w1", count: 1 },
            ]);
        } finally {
            cleanGlobal(scope);
        }
    });
});

const EMPTY_RETAINED: RetainedAttempts = { frames: [], members: [], views: [], states: [], creations: [], focus: [] };

describe("owned report shape", () => {
    function snapshot() {
        const shown = { ...observedFact("10", { x: 0, y: 0, w: 800, h: 600 }), homeSeed: 2, suppressedByUs: false };
        const hiddenByUs = {
            ...observedFact("11", { x: 820, y: 0, w: 800, h: 600 }),
            hidden: true,
            homeSeed: 2,
            suppressedByUs: true,
        };
        return {
            windows: [shown, hiddenByUs],
            native: [{ out: "o0", order: ["w0"], current: "w0", occupancy: [{ native: "w0", count: 2 }] }],
            focusedGlobal: "10",
            foregroundKnown: true,
            complete: true,
            workspaceCount: 1,
            primaryOnly: false,
            displayConfig: readyConfig(),
            outputs: [{
                out: "o0", connector: "HDMI-1", manufacturer: "ACME", model: "Mon", serial: "S1",
                full: { x: 0, y: 0, w: 1920, h: 1080 }, work: { x: 0, y: 0, w: 1920, h: 1040 },
                scale: 1, monitorIndex: 0,
            }],
        };
    }

    it("rides owned facts and no native rows", () => {
        const inner = buildReport(snapshot(), [], EMPTY_RETAINED, 0, {
            ownedMode: true,
            suppressionAvailable: true,
            intentRecords: [{ win: "10", data: "opaque-bytes" }],
        });
        assert.ok(inner !== null);
        assert.equal(inner.includes("\"nativeWs\""), false);
        assert.equal(inner.includes("\"native\":[]"), true);
        assert.equal(inner.includes("\"suppressionAvailable\":true"), true);
        assert.equal(inner.includes("\"suppressionOwned\":true"), true);
        assert.equal(inner.includes("\"suppressionOwned\":false"), true);
        assert.equal(inner.includes("\"visible\":true"), true);
        assert.equal(inner.includes("\"visible\":false"), true);
        assert.equal(inner.includes("\"hostHidden\":true"), true);
        assert.equal(inner.includes("\"homeSeed\":2"), true);
        assert.equal(inner.includes("\"intentRecords\":[{\"win\":\"10\",\"data\":\"opaque-bytes\"}]"), true);
    });

    it("keeps the native report shape without owned extras", () => {
        const inner = buildReport(snapshot(), [], EMPTY_RETAINED, 0);
        assert.ok(inner !== null);
        assert.equal(inner.includes("\"nativeWs\":\"w0\""), true);
        assert.equal(inner.includes("\"suppressionAvailable\":false"), true);
        assert.equal(inner.includes("\"suppressionOwned\":false"), true);
        assert.equal(inner.includes("\"suppressionOwned\":true"), false);
        assert.equal(inner.includes("\"homeSeed\":null"), true);
        assert.equal(inner.includes("\"intentRecords\":[]"), true);
    });
});

function ownedArrivalReply(overrides: { obs?: string; afterObs?: string } = {}): WorldReply {
    const row: WorldReply["windows"][number] = {
        win: "50", out: "o-B", ws: "ws-b2", alloc: null, frame: null,
        frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
        frame_op: "", floating: false, float_origin: "", cmdSeq: null,
        visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
    };
    return replyShell([row], {
        obs: overrides.obs ?? "1762",
        workspaces: [
            { id: "ws-a1", out: "o-A", bind: "", scope: { kind: "output", out: "o-A" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            { id: "ws-b2", out: "o-B", bind: "", scope: { kind: "output", out: "o-B" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
        ],
        outputs: [
            { out: "o-A", view: "ws-a1", mode: "tiled", hold: "" },
            { out: "o-B", view: "ws-b2", mode: "tiled", hold: "" },
        ],
        focusRequest: { kind: "window", id: "focus-9", target: "50", rev: "9", cause: "explicit-command", out: "o-B", ws: "ws-b2", cmdSeq: "9",
            afterShown: {
                op: "op-9", obs: overrides.afterObs ?? "1762",
                members: [{ win: "50", out: "o-B", ws: "ws-b2" }],
                views: [{ out: "o-B", ws: "ws-b2" }],
                selected: [{ out: "o-B", ws: "ws-b2" }],
                departing: [],
            },
        },
    });
}

describe("owned output arrival arm", () => {
    function setup(opts: {
        liveOut?: string;
        suppressed?: boolean;
    } = {}) {
        const win = new FakeWindow(50, "App", { x: 10, y: 39, width: 753, height: 975 }, null);
        const host = {
            ...applyHost({
                windows: new Map<string, WindowLike>([["50", win]]),
                focused: null,
                scope: [],
                primaryOut: "o-A",
                primaryOnly: false,
                monitorIndexByOut: { "o-A": 0, "o-B": 1 },
                liveMembership: (): { out: string; ws: string } => ({ out: opts.liveOut ?? "o-B", ws: "wb2" }),
            }),
            ownedMode: true,
            isSuppressedByUs: (): boolean => opts.suppressed === true,
        };
        const observed = new Map([["50", observedFact("50", { x: 10, y: 39, w: 753, h: 975 })]]);
        return { win, host, observed };
    }

    it("proves arrival on the output arm and spends focus", () => {
        const { win, host, observed } = setup();
        const outcome = applyWorldReply(host, ownedArrivalReply(), observed, false);
        assert.equal(win.activated, true);
        assert.equal(outcome.focusFeedback?.disposition.kind, "called");
        const bracket = outcome.focusFeedback?.arrival[0];
        assert.equal(bracket?.kind, "output");
        assert.equal(bracket?.out, "o-B");
        assert.equal(bracket?.home, null);
        assert.equal(bracket?.before.visible, true);
        assert.equal(bracket?.before.suppressionOwned, false);
        assert.equal(bracket?.after.visible, true);
    });

    it("defers on the wrong live output", () => {
        const { win, host, observed } = setup({ liveOut: "o-A" });
        const outcome = applyWorldReply(host, ownedArrivalReply(), observed, false);
        assert.equal(outcome.focusFeedback, null);
        assert.equal(win.activated, false);
    });

    it("defers while the member is ledger-suppressed", () => {
        const { win, host, observed } = setup({ suppressed: true });
        const outcome = applyWorldReply(host, ownedArrivalReply(), observed, false);
        assert.equal(outcome.focusFeedback, null);
        assert.equal(win.activated, false);
    });

    it("defers on a stale bracket watermark", () => {
        const { win, host, observed } = setup();
        const outcome = applyWorldReply(host, ownedArrivalReply({ obs: "1761" }), observed, false);
        assert.equal(outcome.focusFeedback, null);
        assert.equal(win.activated, false);
    });
});

class StubIntentStore implements WorldIntentStore {
    readonly enabled = true;
    desired: WorldIntentDesire[] = [];
    durable = new Map<string, string | null>();
    writeCount = 0;
    private pendingSettle: ((ok: boolean) => void) | null = null;
    private flightSnapshot: Array<readonly [string, string | null]> = [];

    isHydrated = (): boolean => true;
    seed = (): void => undefined;
    recordsForReport = (live: ReadonlySet<string>): Array<{ win: string; data: string }> =>
        [...this.durable.entries()]
            .filter(([win, data]) => live.has(win) && data !== null)
            .map(([win, data]) => ({ win, data: data as string }));
    setDesired = (desires: ReadonlyArray<WorldIntentDesire>): boolean => {
        this.desired = desires.map((d) => ({ win: d.win, data: d.data }));
        return true;
    };
    needsWrite = (): boolean => this.desired.some((d) => this.durable.get(d.win) !== d.data);
    persist = (onSettled?: (ok: boolean) => void): void => {
        this.writeCount += 1;
        this.flightSnapshot = this.desired.map((d) => [d.win, d.data] as const);
        this.pendingSettle = onSettled ?? null;
    };
    settle(ok: boolean): void {
        if (ok) {
            for (const [win, data] of this.flightSnapshot) {
                this.durable.set(win, data);
            }
        }
        const cb = this.pendingSettle;
        this.pendingSettle = null;
        cb?.(ok);
    }
    stop = (): void => undefined;
}

describe("intent apply gate", () => {
    function setup() {
        const store = new StubIntentStore();
        let gen: string | null = "gen-1";
        let recaptures = 0;
        let wakes = 0;
        const gate = new IntentApplyGate({
            store,
            generation: (): string | null => gen,
            recapture: (): void => { recaptures += 1; },
            wakeOwed: (): void => { wakes += 1; },
            log: (): void => undefined,
        });
        return {
            store,
            gate,
            setGen: (value: string | null): void => { gen = value; },
            recaptures: (): number => recaptures,
            wakes: (): number => wakes,
        };
    }

    const DESIRES: WorldIntentDesire[] = [{ win: "10", data: "bytes-a" }];

    it("applies synchronously when no write is owed", () => {
        const { gate } = setup();
        let applied = 0;
        const disposition = gate.submit([], (): void => { applied += 1; }, (): boolean => true);
        assert.equal(disposition, "applied");
        assert.equal(applied, 1);
    });

    it("holds apply until the write lands", () => {
        const { store, gate } = setup();
        let applied = 0;
        const disposition = gate.submit(DESIRES, (): void => { applied += 1; }, (): boolean => true);
        assert.equal(disposition, "held");
        assert.equal(applied, 0);
        store.settle(true);
        assert.equal(applied, 1);
    });

    it("drops apply on failure and retries on the next accepted reply (no timer)", () => {
        const { store, gate, recaptures, wakes } = setup();
        let applied = 0;
        const apply = (): void => { applied += 1; };
        assert.equal(gate.submit(DESIRES, apply, (): boolean => true), "held");
        store.settle(false);
        assert.equal(applied, 0);
        // Failure wakes an already-owed capture only: no forced
        // recapture, and the very next accepted reply (same
        // desires, immediately) retries the covering write.
        assert.equal(wakes(), 1);
        assert.equal(recaptures(), 0);
        assert.equal(gate.submit(DESIRES, apply, (): boolean => true), "held");
        assert.equal(store.writeCount, 2);
        store.settle(true);
        assert.equal(applied, 1);
    });

    it("keeps a newer held apply across a stale-generation failed flight", () => {
        const { store, gate, setGen } = setup();
        let appliedA = 0;
        let appliedB = 0;
        assert.equal(gate.submit(DESIRES, (): void => { appliedA += 1; }, (): boolean => true), "held");
        // Generation rotates; a newer reply is accepted under gen-2
        // while the gen-1 flight is still out.
        setGen("gen-2");
        const desiresB: WorldIntentDesire[] = [{ win: "10", data: "bytes-b" }];
        assert.equal(gate.submit(desiresB, (): void => { appliedB += 1; }, (): boolean => true), "held");
        store.settle(false);
        // The stale failure must not drop B: its write is driven
        // now under the current generation.
        assert.equal(appliedA, 0);
        assert.equal(appliedB, 0);
        assert.equal(store.writeCount, 2);
        store.settle(true);
        assert.equal(appliedB, 1);
    });

    it("keeps a newer held apply across a stale-generation successful flight", () => {
        const { store, gate, setGen } = setup();
        let appliedA = 0;
        let appliedB = 0;
        assert.equal(gate.submit(DESIRES, (): void => { appliedA += 1; }, (): boolean => true), "held");
        setGen("gen-2");
        const desiresB: WorldIntentDesire[] = [{ win: "10", data: "bytes-b" }];
        assert.equal(gate.submit(desiresB, (): void => { appliedB += 1; }, (): boolean => true), "held");
        store.settle(true);
        assert.equal(appliedA, 0);
        assert.equal(appliedB, 0);
        assert.equal(store.writeCount, 2);
        store.settle(true);
        assert.equal(appliedB, 1);
    });

    it("keeps only the latest held reply across a flight", () => {
        const { store, gate } = setup();
        let appliedA = 0;
        let appliedB = 0;
        assert.equal(gate.submit(DESIRES, (): void => { appliedA += 1; }, (): boolean => true), "held");
        const desiresB: WorldIntentDesire[] = [{ win: "10", data: "bytes-b" }];
        assert.equal(gate.submit(desiresB, (): void => { appliedB += 1; }, (): boolean => true), "held");
        assert.equal(store.writeCount, 1);
        store.settle(true);
        assert.equal(store.writeCount, 2);
        assert.equal(appliedA, 0);
        assert.equal(appliedB, 0);
        store.settle(true);
        assert.equal(appliedA, 0);
        assert.equal(appliedB, 1);
    });

    it("drops a stale held apply and recaptures", () => {
        const { store, gate, recaptures } = setup();
        let applied = 0;
        assert.equal(gate.submit(DESIRES, (): void => { applied += 1; }, (): boolean => false), "held");
        store.settle(true);
        assert.equal(applied, 0);
        assert.equal(recaptures(), 1);
    });

    it("drops silently on generation rotation", () => {
        const { store, gate, setGen, recaptures } = setup();
        let applied = 0;
        assert.equal(gate.submit(DESIRES, (): void => { applied += 1; }, (): boolean => true), "held");
        setGen("gen-2");
        store.settle(true);
        assert.equal(applied, 0);
        assert.equal(recaptures(), 0);
    });
});

describe("held apply follow-up through runCapture", () => {
    function frameRow(out: string): WorldReply["windows"][number] {
        return {
            win: "71", out, ws: "ws-a", alloc: null, frame: [25, 25, 250, 250],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        };
    }

    // Real extension boot (native enable), then owned mode is
    // switched on with the stub store behind the real gate
    // wiring: generation from the bound client, recapture and
    // owed-wake through the production wake paths.
    async function setup() {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [5, 5];
        const ext = new OmnitilerExtension();
        await bootParked(ext);
        const state = (ext as unknown as { _state: RuntimeState })._state;
        const store = new StubIntentStore();
        state.ownedMode = true;
        state.intentStore = store;
        state.intentGate = createGnomeIntentGate(state, store);
        const captures = (): number =>
            gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length;
        // One native event drives one capture; its reply carries
        // a frame target plus an intent desire owed to the store.
        const trigger = async (withFrame = true): Promise<void> => {
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const inFlight = pendingPlannerBody("DescribeWorld");
            const report = inFlight.report as { windows?: Array<{ win?: string; out?: string }> };
            const out = report.windows?.find((row) => row.win === "71")?.out;
            assert.ok(out !== undefined, "trigger report carries the window output");
            await acceptCapture({
                windows: withFrame ? [frameRow(out)] : [],
                intentDesired: [{ win: "71", data: "bytes-a" }],
            });
        };
        return { ext, scope, win, state, store, captures, trigger };
    }

    it("sends the covering follow-up capture when a held apply resumes", async () => {
        const { ext, scope, win, state, store, captures, trigger } = await setup();
        try {
            const booted = captures();
            await trigger();
            assert.deepEqual(win.moveCalls, [], "no native writes while the intent write is held");
            assert.equal(store.writeCount, 1);
            store.settle(true);
            assert.deepEqual(win.moveCalls, [[false, 25, 25, 250, 250]], "apply runs exactly once when the write lands");
            // No other native event: the resumed apply alone must
            // drive the follow-up capture carrying its receipt.
            __flushGlue();
            await flushMicrotasks();
            const followup = pendingPlannerBody("DescribeWorld");
            const report = followup.report as { propertyAttempts?: Array<{ kind?: string; win?: string }> };
            const receipts = (report.propertyAttempts ?? []).filter((row) => row.kind === "frame" && row.win === "71");
            assert.equal(receipts.length, 1, "follow-up carries the resumed apply's receipt");
            await acceptCapture();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(captures(), booted + 2, "exactly the trigger and its follow-up captures");
            assert.equal(win.moveCalls.length, 1, "apply still ran exactly once");
            assert.equal(state.captureWakeId, null);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("sends no extra capture on the synchronous apply path", async () => {
        const { ext, scope, win, state, store, captures, trigger } = await setup();
        try {
            // Desire already durable: the gate applies inline and
            // the capture loop's own continuation carries the
            // receipt - no wake may be scheduled on top.
            store.durable.set("71", "bytes-a");
            const booted = captures();
            await trigger();
            assert.deepEqual(win.moveCalls, [[false, 25, 25, 250, 250]], "synchronous apply wrote the frame");
            assert.equal(store.writeCount, 0);
            const followup = pendingPlannerBody("DescribeWorld");
            const report = followup.report as { propertyAttempts?: Array<{ kind?: string; win?: string }> };
            const receipts = (report.propertyAttempts ?? []).filter((row) => row.kind === "frame" && row.win === "71");
            assert.equal(receipts.length, 1, "in-loop continuation carries the receipt");
            await acceptCapture();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(captures(), booted + 2, "trigger plus its in-loop continuation, nothing extra");
            assert.equal(state.captureWakeId, null, "no capture wake was scheduled");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("schedules nothing when a held apply resumes with no targets", async () => {
        const { ext, scope, win, state, store, captures, trigger } = await setup();
        try {
            const booted = captures();
            await trigger(false);
            assert.equal(store.writeCount, 1);
            store.settle(true);
            __flushGlue();
            await flushMicrotasks();
            assert.deepEqual(win.moveCalls, []);
            assert.equal(captures(), booted + 1, "a null apply result schedules no capture");
            assert.equal(state.captureWakeId, null);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("forces no capture when the held intent write fails", async () => {
        const { ext, scope, win, state, store, captures, trigger } = await setup();
        try {
            const booted = captures();
            await trigger();
            assert.deepEqual(win.moveCalls, []);
            store.settle(false);
            __flushGlue();
            await flushMicrotasks();
            assert.deepEqual(win.moveCalls, [], "failed write drops the held apply");
            assert.equal(captures(), booted + 1, "no follow-up capture is forced");
            assert.equal(state.captureWakeId, null);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });
});

describe("owned mode fails closed without its intent store/gate", () => {
    it("readiness requires both store and gate in owned mode, never in native", () => {
        const state = createState();
        assert.equal(ownedIntentReady(state), true, "native mode is untouched");
        state.ownedMode = true;
        assert.equal(ownedIntentReady(state), false);
        state.intentStore = {} as RuntimeState["intentStore"];
        assert.equal(ownedIntentReady(state), false, "store alone is not ready");
        state.intentGate = {} as RuntimeState["intentGate"];
        assert.equal(ownedIntentReady(state), true);
    });

    it("construction with no transport yields no store (the extension fail-closed trigger)", () => {
        const state = createState();
        state.ownedMode = true;
        assert.equal(createGnomeIntentStore(state), null);
        assert.equal(ownedIntentReady(state), false);
    });

    it("never binds or captures and never applies ungated", async () => {
        const state = createState();
        state.ownedMode = true;
        let handshakes = 0;
        let captures = 0;
        state.client = {
            bound: true,
            awaitingProof: false,
            generation: "gen-1",
            handshake: async (): Promise<unknown> => { handshakes += 1; return null; },
            capture: async (): Promise<unknown> => { captures += 1; return null; },
        } as unknown as RuntimeState["client"];
        state.displayConfig = readyConfig();
        requestBind(state);
        assert.equal(state.bindInFlight, false);
        assert.equal(handshakes, 0);
        await runCapture(state);
        assert.equal(captures, 0);
        assert.equal(state.captureInFlight, false);
    });
});

describe("developer switch through enable()", () => {
    // Whole-path entry tests: enable() itself reads the switch
    // from the Shell process environment via GLib.getenv, unlike
    // the rigged setups above that force state.ownedMode after a
    // native boot. The owned case runs the real intent store and
    // gate to the first applied capture.
    function frameRow71(out: string): WorldReply["windows"][number] {
        return {
            win: "71", out, ws: "ws-a", alloc: null, frame: [25, 25, 250, 250],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        };
    }

    interface EntryRig {
        ext: OmnitilerExtension;
        scope: Record<string, unknown>;
        win: FakeWindow;
        display: FakeDisplay;
        state: RuntimeState;
    }

    function setupEntry(devOn: boolean): EntryRig {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        if (devOn) {
            gjsFake.env.set(OWNED_DEV_ENV_KEY, "1");
        }
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [5, 5];
        return { ext: new OmnitilerExtension(), scope, win, display, state: null as unknown as RuntimeState };
    }

    function stateOf(rig: EntryRig): RuntimeState {
        return (rig.ext as unknown as { _state: RuntimeState })._state;
    }

    function captureConsole(): { lines: string[]; restore: () => void } {
        const lines: string[] = [];
        const original = console.log;
        console.log = (...args: unknown[]): void => {
            lines.push(args.map((arg) => String(arg)).join(" "));
        };
        return { lines, restore: (): void => { console.log = original; } };
    }

    function ownedLines(lines: string[], token: string): string[] {
        return lines.filter((line) => line.includes(token));
    }

    // Model a Shell surface by removing functions from the fake
    // Meta.Window prototype the visibility probe reads.
    function withMetaPrototypeMissing(names: readonly string[]): { restore: () => void } {
        const proto = MetaFake.Window.prototype as unknown as Record<string, unknown>;
        const saved = names.map((name) => [name, proto[name]] as const);
        for (const name of names) {
            proto[name] = undefined;
        }
        return {
            restore: (): void => {
                for (const [name, value] of saved) {
                    proto[name] = value;
                }
            },
        };
    }

    async function bootNative(rig: EntryRig): Promise<Record<string, unknown>> {
        __appearPlanner(":1.42");
        rig.ext.enable();
        await flushMicrotasks();
        await refusePendingResume();
        const hs = pendingPlannerBody("DiscoverWorld");
        assert.equal(hs.type, "handshake");
        await acceptPlannerBind();
        await acceptCapture();
        __flushGlue();
        await flushMicrotasks();
        pendingPlannerBody("WaitWorldWake");
        return hs;
    }

    async function bootOwned(rig: EntryRig): Promise<{
        hs: Record<string, unknown>;
        cap: Record<string, unknown>;
    }> {
        __appearPlanner(":1.42");
        rig.ext.enable();
        await flushMicrotasks();
        const hs = pendingPlannerBody("DiscoverWorld");
        assert.equal(hs.type, "handshake", "owned mode binds by handshake, never resume");
        await acceptPlannerBind();
        // The first capture waits for the real intent seed round.
        await completeIntentSeed();
        const cap = await waitForPendingPlannerBody("DescribeWorld");
        return { hs, cap };
    }

    it("reads the switch only as exactly 1", () => {
        assert.equal(ownedDevSwitchRequested("1"), true);
        for (const value of [null, undefined, "", "0", "true", "yes", " 1"]) {
            assert.equal(ownedDevSwitchRequested(value), false, `value ${String(value)} stays off`);
        }
    });

    it("stays native with the switch absent, handshake bytes unchanged", async () => {
        const rig = setupEntry(false);
        const logs = captureConsole();
        try {
            const hs = await bootNative(rig);
            const state = stateOf(rig);
            assert.equal(state.ownedMode, false);
            assert.equal(state.visibilityArmed, false);
            assert.equal(state.intentStore, null);
            assert.equal(state.intentGate, null);
            assert.deepEqual(hs.capabilities, (JSON.parse(GOLDEN_ALL_DYNAMIC) as { capabilities: unknown }).capabilities);
            assert.equal(ownedLines(logs.lines, "owned-mode-on").length, 0);
            assert.equal(ownedLines(logs.lines, "owned-mode-refused").length, 0);
            assert.equal(gjsFake.plannerCalls.some((call) => call.method === "ReadFloatIntent"), false);
        } finally {
            logs.restore();
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("runs enable() to the first applied capture with the switch on", async () => {
        const rig = setupEntry(true);
        const logs = captureConsole();
        try {
            const { hs, cap } = await bootOwned(rig);
            const state = stateOf(rig);
            assert.equal(state.ownedMode, true);
            assert.equal(state.visibilityArmed, true);
            assert.notEqual(state.intentStore, null, "real intent store constructed at enable");
            assert.notEqual(state.intentGate, null, "real intent gate constructed at enable");
            assert.equal(ownedIntentReady(state), true);
            const caps = hs.capabilities as Record<string, unknown>;
            assert.equal(caps.hostOwned, false);
            assert.equal(caps.windowSuppression, true);
            assert.equal(caps.stateNeutralSuppression, true);
            assert.equal(caps.levelTriggeredVisibility, true);
            assert.equal(caps.attachedModalDialogs, true);
            assert.equal(caps.nativeSelectorScope, "per-output");
            assert.equal(caps.sharedNativeRoster, false);
            assert.equal(caps.nativeDynamicRoster, false);
            assert.equal(ownedLines(logs.lines, "owned-mode-on").length, 1);
            assert.equal(ownedLines(logs.lines, "owned-mode-refused").length, 0);
            const report = cap.report as {
                windows?: Array<Record<string, unknown>>;
                native?: unknown[];
                intentRecords?: unknown[];
            };
            const row = report.windows?.find((entry) => entry.win === "71");
            assert.ok(row !== undefined, "first report carries the window");
            assert.equal(row.homeSeed, 0, "live native workspace index seeds the home");
            assert.equal(row.suppressionAvailable, true);
            assert.deepEqual(report.native, [], "owned reports carry no native rows");
            assert.deepEqual(report.intentRecords, [], "seeded store is empty on first start");
            // First applied capture: the reply's frame lands through
            // the real gate (no intent desire owed), and the covering
            // follow-up carries its receipt.
            const out = row.out;
            if (typeof out !== "string") {
                assert.fail("first report window carries its output id");
            }
            await acceptCapture({ windows: [frameRow71(out)] });
            assert.deepEqual(rig.win.moveCalls, [[false, 25, 25, 250, 250]]);
            const follow = await waitForPendingPlannerBody("DescribeWorld");
            const followReport = follow.report as { propertyAttempts?: Array<Record<string, unknown>> };
            const receipts = (followReport.propertyAttempts ?? []).filter(
                (entry) => entry.kind === "frame" && entry.win === "71",
            );
            assert.equal(receipts.length, 1);
            await acceptCapture();
            __flushGlue();
            await flushMicrotasks();
            pendingPlannerBody("WaitWorldWake");
        } finally {
            logs.restore();
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("F8: owned Mutter gate changes refresh sticky truth without rebind or release", async () => {
        // Design section 3: the rebind on dynamic-workspaces /
        // workspaces-only-on-primary changes is skipped in owned
        // mode. Real owned enable (bootOwnedParked) with the
        // secondary window ledger-hidden: both fake Mutter
        // changes must keep the session and the inhibit standing,
        // riding a refresh capture whose primary-only sticky
        // truth (true under all-outputs, null on the proved
        // secondary under primary-only) follows the new gates.
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}, {}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const ws0 = manager.workspaces[0] as WorkspaceLike;
        const pri = new FakeWindow(71, "App", { x: 0, y: 0, width: 200, height: 200 }, ws0);
        const sec = new FakeWindow(72, "App", { x: 1920, y: 0, width: 200, height: 200 }, ws0);
        sec.monitor = 1;
        sec.onAllWorkspaces = true;
        // The sticky probe stays shown (a sticky family is never
        // hidden); the hidden witness is a separate ordinary
        // window on the secondary monitor.
        const hid = new FakeWindow(73, "App", { x: 2200, y: 0, width: 200, height: 200 }, ws0);
        hid.monitor = 1;
        const display = new FakeDisplay(manager, [pri, sec, hid], pri);
        display.monitorGeometries = [
            { x: 0, y: 0, width: 1920, height: 1080 },
            { x: 1920, y: 0, width: 1280, height: 1024 },
        ];
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [5, 5];
        setMonitorConnectorIndex("HDMI-1", 0);
        setMonitorConnectorIndex("DP-1", 1);
        const ext = new OmnitilerExtension();
        try {
            await bootOwnedParked(ext);
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"], ["DP-1", "ACME", "MonTwo", "S2"]]);
            await flushMicrotasks();
            const state = stateOf({ ext, scope, win: pri, display, state: null as unknown as RuntimeState });
            assert.equal(state.ownedMode, true);
            assert.deepEqual(state.workspaceGates, [false, true], "boot gates are the schema defaults");
            // Ledger-hide the ordinary secondary window, then
            // model the calc-showing pass so its raw hidden
            // reads true.
            assert.equal(state.visibility?.hideFamilyContaining(hid as unknown as WindowLike), true);
            assert.equal(hid.mappedInhibitCount, 1);
            display.modelShowPass();
            const handshakes = (): number =>
                gjsFake.plannerCalls.filter((call) => call.method === "DiscoverWorld").length;
            const nextCapture = async (): Promise<Record<string, unknown>> => {
                for (let attempt = 0; attempt < 12
                    && !gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed);
                    attempt += 1) {
                    display.fire("notify::focus-window");
                    await flushMicrotasks();
                    __flushGlue();
                    await flushMicrotasks();
                }
                return waitForPendingPlannerBody("DescribeWorld");
            };
            const secSticky = (cap: Record<string, unknown>): unknown => {
                const report = cap.report as { windows?: Array<{ win?: string; sticky?: unknown }> };
                return report.windows?.find((row) => row.win === "72")?.sticky;
            };
            const generation = state.settingsGeneration;
            const bootHandshakes = handshakes();
            // Baseline (all-outputs): the on-all secondary reads
            // its effective sticky truthfully.
            assert.equal(secSticky(await nextCapture()), true, "all-outputs secondary sticky reads true");
            await acceptCapture();
            // dynamic-workspaces flips: no rebind, no release, a
            // refresh capture rides the new gates.
            gjsFake.mutterBooleans.set("dynamic-workspaces", false);
            __fireMutterChanged("changed::dynamic-workspaces");
            await flushMicrotasks();
            assert.equal(hid.mappedInhibitCount, 1, "dynamic-workspaces change must not reveal the hidden window");
            assert.equal(handshakes(), bootHandshakes, "dynamic-workspaces change must not rebind owned mode");
            assert.equal(state.settingsGeneration, generation, "dynamic-workspaces change keeps the generation");
            assert.equal(state.client?.bound, true, "session stays bound across the dynamic-workspaces change");
            assert.equal(secSticky(await nextCapture()), true, "refresh capture still reads the secondary sticky");
            assert.deepEqual(state.workspaceGates, [false, false], "refresh capture re-tracks the dynamic gate");
            await acceptCapture();
            // workspaces-only-on-primary flips: same session, and
            // the refresh capture reports the ambiguous secondary
            // pin as sticky null under the proved primary.
            gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
            __fireMutterChanged("changed::workspaces-only-on-primary");
            await flushMicrotasks();
            assert.equal(hid.mappedInhibitCount, 1, "workspaces-only-on-primary change must not reveal the hidden window");
            assert.equal(handshakes(), bootHandshakes, "workspaces-only-on-primary change must not rebind owned mode");
            assert.equal(state.settingsGeneration, generation, "workspaces-only-on-primary change keeps the generation");
            assert.equal(state.client?.bound, true, "session stays bound across the workspaces-only-on-primary change");
            assert.equal(secSticky(await nextCapture()), null, "primary-only secondary sticky refreshes to null");
            assert.deepEqual(state.workspaceGates, [true, false], "refresh capture re-tracks the primary-only gate");
            await acceptCapture();
            assert.equal(hid.mappedInhibitCount, 1, "hidden window stays hidden through both gate changes");
            assert.deepEqual(display.inhibitViolations, []);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("refuses with one log line and native fallback when a visibility function is missing", async () => {
        const missing = withMetaPrototypeMissing(["is_mapped_inhibited"]);
        const rig = setupEntry(true);
        const logs = captureConsole();
        try {
            const hs = await bootNative(rig);
            const state = stateOf(rig);
            assert.equal(state.ownedMode, false);
            assert.equal(state.visibilityArmed, false);
            assert.equal(state.intentStore, null);
            assert.deepEqual(hs.capabilities, (JSON.parse(GOLDEN_ALL_DYNAMIC) as { capabilities: unknown }).capabilities);
            const refused = ownedLines(logs.lines, "owned-mode-refused");
            assert.equal(refused.length, 1, "exactly one refusal line");
            assert.equal(refused[0]?.includes("GNOME-50+"), true);
            assert.equal(ownedLines(logs.lines, "owned-mode-on").length, 0);
        } finally {
            logs.restore();
            missing.restore();
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("refuses with one log line on a pre-50 shell surface with no inhibit trio", async () => {
        // Design section 2: the trio first appears in 50.alpha and
        // is absent from 48/49, so a below-50 shell is exactly a
        // probe-empty prototype (never a version-number read).
        const missing = withMetaPrototypeMissing(["inhibit_mapped", "uninhibit_mapped", "is_mapped_inhibited"]);
        const rig = setupEntry(true);
        const logs = captureConsole();
        try {
            const hs = await bootNative(rig);
            const state = stateOf(rig);
            assert.equal(state.ownedMode, false);
            assert.equal(state.visibilityArmed, false);
            assert.deepEqual(hs.capabilities, (JSON.parse(GOLDEN_ALL_DYNAMIC) as { capabilities: unknown }).capabilities);
            assert.equal(ownedLines(logs.lines, "owned-mode-refused").length, 1);
            assert.equal(ownedLines(logs.lines, "owned-mode-on").length, 0);
        } finally {
            logs.restore();
            missing.restore();
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    // Per-display-workspaces user toggle (design section 9, stage 5):
    // schema key OR developer switch, probed, resolved before the
    // enable sweep, unreadable reads off, and live changes
    // re-handshake with release-before-disable.
    function setupEntryKey(keyTri: boolean | "throw" | "unset"): EntryRig {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        // "unset" models a key never written: reads fall through
        // to the schema default (true) in the fake, exactly as
        // Gio.Settings returns the default on a real install.
        const settings = keyTri === "unset"
            ? schemaDefaultSettings()
            : shortcutSettings({}, typeof keyTri === "boolean" ? { [PER_DISPLAY_WORKSPACES_KEY]: keyTri } : {});
        if (keyTri === "throw") {
            const orig = settings.get_boolean.bind(settings);
            settings.get_boolean = (k: string): boolean => {
                if (k === PER_DISPLAY_WORKSPACES_KEY) {
                    throw new Error("unreadable in test");
                }
                return orig(k);
            };
        }
        gjsFake.settings = settings;
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [5, 5];
        return { ext: new OmnitilerExtension(), scope, win, display, state: null as unknown as RuntimeState };
    }

    async function parkOwnedKey(rig: EntryRig): Promise<void> {
        await bootOwned(rig);
        await acceptCapture();
        __flushGlue();
        await flushMicrotasks();
        pendingPlannerBody("WaitWorldWake");
    }

    function setKey(rig: EntryRig, value: boolean): void {
        const state = stateOf(rig);
        const settings = state.extensionSettings as unknown as { set_boolean: (k: string, v: boolean) => void };
        settings.set_boolean(PER_DISPLAY_WORKSPACES_KEY, value);
    }

    it("ships per-display-workspaces default true in the schema", () => {
        const fromRoot = join(process.cwd(), "gnome", "schemas", "org.gnome.shell.extensions.omnitiler.gschema.xml");
        const fromGnome = join(process.cwd(), "schemas", "org.gnome.shell.extensions.omnitiler.gschema.xml");
        const xml = readFileSync(existsSync(fromRoot) ? fromRoot : fromGnome, "utf8");
        const match = xml.match(/<key name="per-display-workspaces" type="b">\s*<default>(true|false)<\/default>/);
        assert.ok(match !== null, "per-display-workspaces boolean key present");
        assert.equal(match[1], "true", "per-display-workspaces defaults on (GNOME 50+ owned; probe still gates 48/49)");
    });

    it("resolves key OR dev switch with source, unreadable key off", () => {
        assert.equal(PER_DISPLAY_WORKSPACES_KEY, "per-display-workspaces");
        assert.equal(ownedModeSource(true, false), "key");
        assert.equal(ownedModeSource(false, true), "dev-env");
        assert.equal(ownedModeSource(true, true), "key+dev-env");
        assert.equal(ownedModeSource(null, true), "dev-env");
        assert.equal(ownedModeSource(false, false), null);
        assert.equal(ownedModeSource(null, false), null);
    });

    it("enables owned mode from the key alone at startup, source logged", async () => {
        const rig = setupEntryKey(true);
        const logs = captureConsole();
        try {
            const { hs } = await bootOwned(rig);
            const state = stateOf(rig);
            assert.equal(state.ownedMode, true);
            assert.equal((hs.capabilities as Record<string, unknown>).hostOwned, false);
            const on = ownedLines(logs.lines, "owned-mode-on");
            assert.equal(on.length, 1);
            assert.equal(on[0]?.includes("source=key"), true, `source logged: ${on[0]}`);
        } finally {
            logs.restore();
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("stays native at startup when the key is unreadable", async () => {
        const rig = setupEntryKey("throw");
        try {
            const hs = await bootNative(rig);
            const state = stateOf(rig);
            assert.equal(state.ownedMode, false);
            assert.equal(state.visibilityArmed, false);
            assert.equal((hs.capabilities as Record<string, unknown>).hostOwned, true);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("starts owned on GNOME 50+ when the key is unset (schema default true)", async () => {
        const rig = setupEntryKey("unset");
        const logs = captureConsole();
        try {
            const { hs } = await bootOwned(rig);
            const state = stateOf(rig);
            assert.equal(state.ownedMode, true, "unset key reads the schema default true and the probe admits owned mode");
            assert.equal((hs.capabilities as Record<string, unknown>).hostOwned, false);
            const on = ownedLines(logs.lines, "owned-mode-on");
            assert.equal(on.length, 1);
            assert.equal(on[0]?.includes("source=key"), true, `unset key attributes to the key source: ${on[0]}`);
            assert.equal(ownedLines(logs.lines, "owned-mode-refused").length, 0);
        } finally {
            logs.restore();
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("stays native at startup when the key is explicitly false on GNOME 50+", async () => {
        const rig = setupEntryKey(false);
        const logs = captureConsole();
        try {
            const hs = await bootNative(rig);
            const state = stateOf(rig);
            assert.equal(state.ownedMode, false, "explicit opt-out wins over the schema default");
            assert.equal(state.visibilityArmed, false);
            assert.equal((hs.capabilities as Record<string, unknown>).hostOwned, true);
            assert.equal(ownedLines(logs.lines, "owned-mode-on").length, 0);
            assert.equal(ownedLines(logs.lines, "owned-mode-refused").length, 0, "no refusal: nothing was requested");
            assert.equal(gjsFake.plannerCalls.some((call) => call.method === "ReadFloatIntent"), false);
        } finally {
            logs.restore();
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("stays native without warnings with the key true on a GNOME 48/49 surface", async () => {
        // 48/49 model: withMetaPrototypeMissing removes the trio
        // the probe reads, as on those shells. The schema default
        // true (key requested) must degrade to native, never throw.
        const missing = withMetaPrototypeMissing(["inhibit_mapped", "uninhibit_mapped", "is_mapped_inhibited"]);
        const rig = setupEntryKey(true);
        const logs = captureConsole();
        try {
            const hs = await bootNative(rig);
            const state = stateOf(rig);
            assert.equal(state.ownedMode, false);
            assert.equal(state.visibilityArmed, false);
            assert.equal(state.intentStore, null);
            assert.equal((hs.capabilities as Record<string, unknown>).hostOwned, true, "native handshake on 48/49 despite key true");
            assert.deepEqual(ownedLines(logs.lines, "owned-mode-unavailable"), [
                "[omnitiler] event=owned-mode-unavailable source=key reason=visibility-unavailable needs=GNOME-50+ fallback=native",
            ]);
            assert.equal(ownedLines(logs.lines, "owned-mode-refused").length, 0);
            assert.equal(ownedLines(logs.lines, "owned-mode-on").length, 0);
            // Re-asserting the key live is a silent no-op.
            const handshakes = (): number =>
                gjsFake.plannerCalls.filter((call) => call.method === "DiscoverWorld").length;
            const before = handshakes();
            setKey(rig, true);
            await flushMicrotasks();
            assert.equal(state.ownedMode, false);
            assert.equal(handshakes(), before, "no re-handshake on the repeated request");
            assert.equal(ownedLines(logs.lines, "owned-mode-unavailable").length, 1);
            assert.equal(ownedLines(logs.lines, "owned-mode-refused").length, 0);
        } finally {
            logs.restore();
            missing.restore();
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("live toggle off releases every hidden window before the native re-handshake", async () => {
        const rig = setupEntryKey(true);
        try {
            await parkOwnedKey(rig);
            const state = stateOf(rig);
            assert.equal(state.visibility?.hideFamilyContaining(rig.win as unknown as WindowLike), true);
            assert.equal(rig.win.mappedInhibitCount, 1);
            setKey(rig, false);
            assert.equal(rig.win.mappedInhibitCount, 0, "hidden window released synchronously on toggle off");
            assert.equal(state.ownedMode, false);
            assert.equal(state.visibilityArmed, false);
            assert.equal(state.intentStore, null);
            assert.equal(state.activation, null);
            const hs = await waitForPendingPlannerBody("DiscoverWorld");
            assert.equal(hs.type, "handshake", "toggle off re-handshakes fresh, never resume");
            assert.equal((hs.capabilities as Record<string, unknown>).hostOwned, true, "native capabilities after toggle off");
            await acceptPlannerBind();
            await acceptCapture();
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("live toggle on re-handshakes owned and seeds the first gather", async () => {
        const rig = setupEntryKey(false);
        try {
            await bootNative(rig);
            const state = stateOf(rig);
            assert.equal(state.ownedMode, false);
            setKey(rig, true);
            assert.equal(state.ownedMode, true, "toggle on flips owned mode synchronously");
            assert.equal(state.visibilityArmed, true);
            const hs = await waitForPendingPlannerBody("DiscoverWorld");
            assert.equal(hs.type, "handshake");
            assert.equal((hs.capabilities as Record<string, unknown>).hostOwned, false, "owned capabilities after toggle on");
            await acceptPlannerBind();
            await completeIntentSeed();
            const cap = await waitForPendingPlannerBody("DescribeWorld");
            const report = cap.report as { windows?: Array<Record<string, unknown>> };
            const row = report.windows?.find((entry) => entry.win === "71");
            assert.equal(row?.homeSeed, 0, "first owned capture seeds the native workspace for the gather");
            await acceptCapture();
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("live toggle-on wires the owned user-time pick onto a pre-existing window and toggle-off unwires it", async () => {
        const rig = setupEntryKey(false);
        try {
            await bootNative(rig);
            const state = stateOf(rig);
            const userTimeHandlers = (): number => rig.win.handlers.get("notify::user-time")?.length ?? 0;
            const flushIdleOnly = (): void => {
                const due = gjsFake.glueQueue.filter((entry) => entry.kind === "idle");
                gjsFake.glueQueue = gjsFake.glueQueue.filter((entry) => entry.kind !== "idle");
                for (const entry of due) {
                    entry.callback();
                }
            };
            // The window was wired by the native capture above:
            // plain native signals only, no owned pick lane.
            assert.equal(state.ownedMode, false);
            assert.equal(state.windowWiring.get(rig.win as unknown as WindowLike)?.length, 13);
            assert.equal(userTimeHandlers(), 0, "native wiring carries no user-time subscription");
            __setMonotonicMs(2000);
            rig.win.userTime = 1000;
            rig.win.userTimeSet = true;
            setKey(rig, true);
            assert.equal(state.ownedMode, true);
            assert.equal(userTimeHandlers(), 1, "toggle-on subscribes user-time on the already-wired window");
            assert.equal(state.windowWiring.get(rig.win as unknown as WindowLike)?.length, 14);
            assert.equal(rig.win.handlers.get("shown")?.length, 1, "no duplicate plain subscriptions on toggle-on");
            const hs = await waitForPendingPlannerBody("DiscoverWorld");
            assert.equal((hs.capabilities as Record<string, unknown>).hostOwned, false);
            await acceptPlannerBind();
            await completeIntentSeed();
            await waitForPendingPlannerBody("DescribeWorld");
            await acceptCapture();
            __flushGlue();
            await flushMicrotasks();
            pendingPlannerBody("WaitWorldWake");
            assert.equal(userTimeHandlers(), 1, "the owned capture does not double-subscribe user-time");
            assert.equal(state.windowWiring.get(rig.win as unknown as WindowLike)?.length, 14);
            // Hide the pre-existing window, then pick it: the
            // deferred turn submits focus{71}, never in-signal.
            assert.equal(state.visibility?.hideFamilyContaining(rig.win as unknown as WindowLike), true);
            assert.equal(rig.win.mappedInhibitCount, 1);
            __setMonotonicMs(20000);
            rig.win.userTime = 19000;
            rig.win.fire("notify::user-time", rig.win as never);
            assert.equal(state.commandQueue.length, 0, "nothing submitted inside the user-time signal turn");
            flushIdleOnly();
            assert.deepEqual(
                state.commandQueue.map((entry) => entry.command),
                [{ op: "focus", win: "71" }],
                "the picked pre-existing window submits focus on the next turn",
            );
            // Toggle off again: release, unwire the pick lane,
            // and keep exactly one plain subscription per signal.
            setKey(rig, false);
            assert.equal(state.ownedMode, false);
            assert.equal(state.activation, null);
            assert.equal(rig.win.mappedInhibitCount, 0, "toggle-off releases the hidden window");
            assert.equal(userTimeHandlers(), 0, "toggle-off removes the user-time subscription");
            assert.equal(state.windowWiring.get(rig.win as unknown as WindowLike)?.length, 13);
            assert.equal(rig.win.handlers.get("shown")?.length, 1, "no leaked or duplicated plain subscriptions on toggle-off");
            await waitForPendingPlannerBody("DiscoverWorld");
            await acceptPlannerBind();
            await waitForPendingPlannerBody("DescribeWorld");
            await acceptCapture();
            __flushGlue();
            await flushMicrotasks();
            pendingPlannerBody("WaitWorldWake");
            assert.equal(userTimeHandlers(), 0, "the native capture does not resurrect the pick lane");
            assert.equal(state.windowWiring.get(rig.win as unknown as WindowLike)?.length, 13);
            __setMonotonicMs(30000);
            rig.win.userTime = 29000;
            rig.win.fire("notify::user-time", rig.win as never);
            flushIdleOnly();
            assert.equal(
                state.commandQueue.some((entry) => entry.command.op === "focus"),
                false,
                "no owned pick is submitted after toggle-off",
            );
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("second toggle-on cycle seeds windows created during the native interval", async () => {
        const rig = setupEntryKey(true);
        try {
            await parkOwnedKey(rig);
            const state = stateOf(rig);
            assert.equal(isHomeSeedEligible(state, rig.win as unknown as WindowLike), true, "first-cycle window seeds");
            setKey(rig, false);
            assert.equal(state.ownedMode, false, "clean toggle off completes synchronously");
            const manager = rig.display.get_workspace_manager() as unknown as FakeManager;
            const bornNative = new FakeWindow(72, "App", { x: 400, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
            rig.display.addWindow(bornNative);
            setKey(rig, true);
            assert.equal(state.ownedMode, true);
            assert.equal(isHomeSeedEligible(state, bornNative as unknown as WindowLike), true,
                "window created during the native interval joins the seed set on the second toggle-on");
            const bornOwned = new FakeWindow(73, "App", { x: 800, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
            rig.display.addWindow(bornOwned);
            assert.equal(isHomeSeedEligible(state, bornOwned as unknown as WindowLike), false,
                "window created after toggle-on does not seed");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("partial release disarms at once; ledger-only timer drains the residue while disarmed", async () => {
        const rig = setupEntryKey(true);
        try {
            await parkOwnedKey(rig);
            const state = stateOf(rig);
            const manager = rig.display.get_workspace_manager() as unknown as FakeManager;
            const second = new FakeWindow(72, "App", { x: 400, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
            rig.display.addWindow(second);
            // Fixture shortcut for "second joined and a capture saw
            // it": the hideable predicate reads the live set.
            state.liveSet.add(second as unknown as WindowLike);
            assert.equal(state.visibility?.hideFamilyContaining(rig.win as unknown as WindowLike), true);
            assert.equal(state.visibility?.hideFamilyContaining(second as unknown as WindowLike), true);
            assert.equal(rig.win.mappedInhibitCount, 1);
            assert.equal(second.mappedInhibitCount, 1);
            let secondThrows = true;
            const origSecond = second.uninhibit_mapped.bind(second);
            second.uninhibit_mapped = (): void => {
                if (secondThrows) {
                    throw new Error("second uninhibit boom");
                }
                origSecond();
            };
            state.client = null;
            __flushGlue();
            setKey(rig, false);
            assert.equal(rig.win.mappedInhibitCount, 0, "sibling released promptly on the initial armed pass");
            assert.equal(second.mappedInhibitCount, 1, "throwing window stays inhibited");
            assert.equal(state.visibility?.isLedgered(second as unknown as WindowLike), true, "surviving entry stays in the ledger, never skipped or cleared while disarmed");
            assert.equal(state.ownedMode, false, "owned mode leaves immediately despite the residue");
            assert.equal(state.visibilityArmed, false, "disarmed immediately");
            assert.equal(state.activation, null, "activation lane cancelled on leaving owned");
            assert.equal(state.intentStore, null, "intent store dropped on leaving owned");
            assert.equal(state.intentGate, null, "intent gate dropped on leaving owned");
            assert.notEqual(state.ledgerDrainTimerId, null, "one ledger-only drain timer armed while disarmed");
            // Captures and structural events must not fight the drain:
            // the residue stays ledgered at one count, never re-inhibited.
            rig.display.fire("notify::focus-window");
            __flushGlue();
            assert.equal(state.ownedMode, false);
            assert.equal(second.mappedInhibitCount, 1, "native captures never re-inhibit the residue");
            secondThrows = false;
            __flushGlue();
            assert.equal(second.mappedInhibitCount, 0, "drain timer releases the residue while disarmed");
            assert.equal(state.visibility?.isLedgered(second as unknown as WindowLike), false);
            assert.equal(state.ledgerDrainTimerId, null, "drain timer stops once the ledger is empty");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("foreign inhibited and unreadable windows never block toggle-off", async () => {
        const rig = setupEntryKey(true);
        try {
            await parkOwnedKey(rig);
            const state = stateOf(rig);
            const manager = rig.display.get_workspace_manager() as unknown as FakeManager;
            const foreign = new FakeWindow(72, "App", { x: 400, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
            rig.display.addWindow(foreign);
            foreign.inhibit_mapped();
            foreign.uninhibit_mapped = (): void => { throw new Error("foreign uninhibit boom"); };
            const unreadable = new FakeWindow(73, "App", { x: 800, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
            rig.display.addWindow(unreadable);
            unreadable.is_mapped_inhibited = (): boolean => { throw new Error("unreadable inhibit read"); };
            assert.equal(state.visibility?.hideFamilyContaining(rig.win as unknown as WindowLike), true);
            assert.equal(rig.win.mappedInhibitCount, 1);
            state.client = null;
            __flushGlue();
            setKey(rig, false);
            assert.equal(rig.win.mappedInhibitCount, 0, "own ledger entry released");
            assert.equal(state.ownedMode, false, "toggle-off completes despite foreign and unreadable windows");
            assert.equal(state.visibilityArmed, false);
            assert.equal(state.ledgerDrainTimerId, null, "no drain timer for foreign or unreadable roster windows");
            __flushGlue();
            assert.equal(foreign.mappedInhibitCount, 1, "foreign count untouched by the ledger-only drain");
            assert.equal(state.ledgerDrainTimerId, null, "still no timer after a main-loop turn");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("re-on with residue cancels the drain timer and keeps the ledger intact", async () => {
        const rig = setupEntryKey(true);
        try {
            await parkOwnedKey(rig);
            const state = stateOf(rig);
            assert.equal(state.visibility?.hideFamilyContaining(rig.win as unknown as WindowLike), true);
            let throws = true;
            const orig = rig.win.uninhibit_mapped.bind(rig.win);
            rig.win.uninhibit_mapped = (): void => {
                if (throws) {
                    throw new Error("uninhibit boom");
                }
                orig();
            };
            state.client = null;
            __flushGlue();
            setKey(rig, false);
            assert.equal(state.ownedMode, false);
            assert.notEqual(state.ledgerDrainTimerId, null, "drain timer armed on the residue");
            setKey(rig, true);
            assert.equal(state.ownedMode, true, "re-on re-enters owned mode normally");
            assert.equal(state.visibilityArmed, true);
            assert.equal(state.ledgerDrainTimerId, null, "re-on cancels the drain timer");
            assert.equal(rig.win.mappedInhibitCount, 1, "residue count neither released nor double-inhibited");
            assert.equal(state.visibility?.isLedgered(rig.win as unknown as WindowLike), true, "ledger entry survives the native interval");
            rig.display.fire("notify::focus-window");
            __flushGlue();
            assert.equal(rig.win.mappedInhibitCount, 1, "no double inhibit after re-on");
            throws = false;
            setKey(rig, false);
            assert.equal(rig.win.mappedInhibitCount, 0, "a later clean toggle-off releases the residue");
            assert.equal(state.visibility?.isLedgered(rig.win as unknown as WindowLike), false);
            assert.equal(state.ownedMode, false);
            assert.equal(state.ledgerDrainTimerId, null);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("rapid flips with a truly hidden window end on the last key and never strand it", async () => {
        const rig = setupEntryKey(true);
        try {
            await parkOwnedKey(rig);
            const state = stateOf(rig);
            assert.equal(state.visibility?.hideFamilyContaining(rig.win as unknown as WindowLike), true);
            assert.equal(rig.win.mappedInhibitCount, 1, "window truly hidden at flip start");
            let throws = true;
            const orig = rig.win.uninhibit_mapped.bind(rig.win);
            rig.win.uninhibit_mapped = (): void => {
                if (throws) {
                    throw new Error("uninhibit boom");
                }
                orig();
            };
            state.client = null;
            __flushGlue();
            setKey(rig, false);
            assert.equal(state.ownedMode, false, "flip 1 (off) lands immediately");
            assert.equal(rig.win.mappedInhibitCount, 1);
            setKey(rig, true);
            assert.equal(state.ownedMode, true, "flip 2 (on) lands immediately");
            assert.equal(rig.win.mappedInhibitCount, 1);
            setKey(rig, false);
            assert.equal(state.ownedMode, false, "flip 3 (off) lands immediately");
            assert.equal(state.visibilityArmed, false);
            setKey(rig, true);
            assert.equal(state.ownedMode, true, "flip 4 (on) lands immediately");
            assert.equal(rig.win.mappedInhibitCount, 1, "still hidden, never stranded shown or double-inhibited");
            assert.equal(state.visibility?.isLedgered(rig.win as unknown as WindowLike), true);
            throws = false;
            setKey(rig, false);
            assert.equal(rig.win.mappedInhibitCount, 0, "final clean toggle-off releases it");
            assert.equal(state.visibility?.isLedgered(rig.win as unknown as WindowLike), false);
            assert.equal(state.ownedMode, false, "ends on the last requested state");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("drain-timer arm failure still disarms; residue recovers on a later cycle", async () => {
        const rig = setupEntryKey(true);
        try {
            await parkOwnedKey(rig);
            const state = stateOf(rig);
            assert.equal(state.visibility?.hideFamilyContaining(rig.win as unknown as WindowLike), true);
            let throws = true;
            const orig = rig.win.uninhibit_mapped.bind(rig.win);
            rig.win.uninhibit_mapped = (): void => {
                if (throws) {
                    throw new Error("uninhibit boom");
                }
                orig();
            };
            state.client = null;
            __flushGlue();
            __setTimeoutFailure(true);
            setKey(rig, false);
            __setTimeoutFailure(false);
            assert.equal(state.ownedMode, false, "disarms even when the drain timer cannot arm");
            assert.equal(state.visibilityArmed, false);
            assert.equal(state.ledgerDrainTimerId, null, "no timer armed");
            assert.equal(rig.win.mappedInhibitCount, 1, "residue stays inhibited and ledgered, never cleared in native mode");
            assert.equal(state.visibility?.isLedgered(rig.win as unknown as WindowLike), true);
            throws = false;
            setKey(rig, true);
            assert.equal(state.ownedMode, true);
            setKey(rig, false);
            assert.equal(rig.win.mappedInhibitCount, 0, "later toggle cycle recovers the residue");
            assert.equal(state.visibility?.isLedgered(rig.win as unknown as WindowLike), false);
            assert.equal(state.ownedMode, false);
        } finally {
            __setTimeoutFailure(false);
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("persistent drain failure backs off from 250ms doubling to the 5000ms cap, retains the entry and recovers", async () => {
        const rig = setupEntryKey(true);
        try {
            await parkOwnedKey(rig);
            const state = stateOf(rig);
            assert.equal(state.visibility?.hideFamilyContaining(rig.win as unknown as WindowLike), true);
            assert.equal(rig.win.mappedInhibitCount, 1);
            let throws = true;
            const orig = rig.win.uninhibit_mapped.bind(rig.win);
            rig.win.uninhibit_mapped = (): void => {
                if (throws) {
                    throw new Error("persistent uninhibit boom");
                }
                orig();
            };
            state.client = null;
            __flushGlue();
            const drainInterval = (): number | null =>
                gjsFake.glueQueue.find((entry) => entry.id === state.ledgerDrainTimerId)?.interval ?? null;
            setKey(rig, false);
            assert.equal(state.ownedMode, false, "toggle-off disarms at once despite the residue");
            assert.equal(state.visibility?.isLedgered(rig.win as unknown as WindowLike), true, "entry retained after the failed initial release");
            assert.equal(drainInterval(), 250, "first drain arm after toggle-off is 250ms");
            for (const interval of [500, 1000, 2000, 4000, 5000, 5000, 5000]) {
                __flushGlue();
                assert.equal(rig.win.mappedInhibitCount, 1, "still inhibited while uninhibit keeps failing");
                assert.equal(state.visibility?.isLedgered(rig.win as unknown as WindowLike), true, "entry retained, never skipped or cleared");
                assert.notEqual(state.ledgerDrainTimerId, null, "drain timer never abandons the ledger");
                assert.equal(drainInterval(), interval, `re-arm delay is ${interval}ms`);
            }
            throws = false;
            __flushGlue();
            assert.equal(rig.win.mappedInhibitCount, 0, "drain recovers once uninhibit succeeds again");
            assert.equal(state.visibility?.isLedgered(rig.win as unknown as WindowLike), false);
            assert.equal(state.ledgerDrainTimerId, null, "timer stops once the ledger is empty");
            throws = true;
            setKey(rig, true);
            assert.equal(state.ownedMode, true);
            assert.equal(state.visibility?.hideFamilyContaining(rig.win as unknown as WindowLike), true);
            assert.equal(rig.win.mappedInhibitCount, 1);
            setKey(rig, false);
            assert.equal(state.ownedMode, false);
            assert.equal(drainInterval(), 250, "a fresh toggle-off starts the backoff again at 250ms");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("native startup then live enable: the lock signal cancels a pending pick", async () => {
        const rig = setupEntryKey(false);
        try {
            await bootNative(rig);
            const state = stateOf(rig);
            assert.equal(state.ownedMode, false, "native at startup");
            assert.equal(state.activation, null, "no activation lane at startup in native mode");
            setKey(rig, true);
            assert.equal(state.ownedMode, true, "live toggle-on enters owned mode");
            assert.notEqual(state.activation, null, "activation lane constructed on live enable");
            await waitForPendingPlannerBody("DiscoverWorld");
            await acceptPlannerBind();
            await completeIntentSeed();
            await waitForPendingPlannerBody("DescribeWorld");
            await acceptCapture();
            __flushGlue();
            await flushMicrotasks();
            rig.win.userTime = 19000;
            assert.equal(state.visibility?.hideFamilyContaining(rig.win as unknown as WindowLike), true);
            rig.win.userTime = 20000;
            assert.notEqual(state.activation, null, "activation lane present after live enable");
            const activation = state.activation as unknown as NonNullable<RuntimeState["activation"]>;
            let cancels = 0;
            const origCancel = activation.cancelPending.bind(activation);
            activation.cancelPending = (): void => {
                cancels += 1;
                origCancel();
            };
            const pendingIdles = (): number =>
                gjsFake.glueQueue.filter((entry) => entry.kind === "idle").length;
            activation.noteUserTime(rig.win as unknown as WindowLike);
            assert.equal(pendingIdles(), 1, "the pick is deferred, not submitted in-turn");
            __setSessionLocked(true);
            __fireSessionUpdated();
            assert.equal(cancels, 1, "lock signal cancels the pending pick");
            assert.equal(pendingIdles(), 0, "the deferred pick idle is removed, so it can never submit after unlock");
            __setSessionLocked(false);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(cancels, 1, "no further cancellation after unlock");
        } finally {
            __setSessionLocked(false);
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("focus signal fired synchronously from inside uninhibit does not re-enter or re-hide", async () => {
        const rig = setupEntryKey(true);
        try {
            await parkOwnedKey(rig);
            const state = stateOf(rig);
            assert.equal(state.visibility?.hideFamilyContaining(rig.win as unknown as WindowLike), true);
            const orig = rig.win.uninhibit_mapped.bind(rig.win);
            let calls = 0;
            let fired = false;
            rig.win.uninhibit_mapped = (): void => {
                calls += 1;
                if (!fired) {
                    fired = true;
                    rig.display.fire("notify::focus-window");
                }
                orig();
            };
            state.client = null;
            __flushGlue();
            setKey(rig, false);
            assert.equal(calls, 1, "nested structural entry does not re-enter the release");
            assert.equal(rig.win.mappedInhibitCount, 0);
            assert.equal(state.ownedMode, false);
            assert.equal(state.visibilityArmed, false);
            __flushGlue();
            assert.equal(rig.win.mappedInhibitCount, 0, "the nested wake captures native and never re-hides");
            assert.equal(calls, 1);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("toggle on without the probe stays native and does not re-handshake", async () => {
        const missing = withMetaPrototypeMissing(["inhibit_mapped", "uninhibit_mapped", "is_mapped_inhibited"]);
        const rig = setupEntryKey(false);
        try {
            await bootNative(rig);
            const state = stateOf(rig);
            const handshakes = (): number =>
                gjsFake.plannerCalls.filter((call) => call.method === "DiscoverWorld").length;
            const before = handshakes();
            setKey(rig, true);
            await flushMicrotasks();
            assert.equal(state.ownedMode, false, "probe absent: toggle on is refused");
            assert.equal(handshakes(), before, "no re-handshake while staying native");
        } finally {
            missing.restore();
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });
});
