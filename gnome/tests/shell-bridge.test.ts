// Shell-bridge offline tests (unit subset): compat/observe/apply/
// capabilities/DisplayConfig against honest fake Meta shapes via the
// Node GJS shims (tests/gjs). No live Shell, no broker. The
// enable/disable sequencing tests split out of this file live in
// shell-lifecycle.test.ts, shell-capture.test.ts and
// shell-presentation.test.ts; shared fakes and harness live under
// tests/support.

import { afterEach, beforeEach, describe, it } from "node:test";
import assert from "node:assert/strict";

import Gio from "gi://Gio";
import Meta from "gi://Meta";
import type { WindowLike, WorkspaceLike } from "gi://Meta";
import { GnomeHiddenActivation } from "../src/activation";
import { applyWorldReply, type ApplyHost } from "../src/apply";
import { GNOME_SHORTCUT_TOKENS } from "../src/shortcuts";
import { nextEmittedTracking, submitInlineCommand, submitPagerWorkspaceSelection } from "../src/capture-loop";
import { boundLogicalWorkspaceId, publishWorkspaceBindings } from "../src/workspace-bindings";
import { compatUnmaximize, listWorkspaces, readMaximized, readMaximizedFlags } from "../src/compat";
import { parseDisplayConfigMonitors } from "../src/display-config";
import { createOmnitilerLogger } from "../src/log";
import { captureObservation, normalizeScopeClassList, outputIdForConnector, WorkspaceLifetimeIds } from "../src/observe";
import { primaryOutputId } from "../src/report";
import { clearRetained, gnomeCapabilities, gnomeIdentity, createState, MUTTER_SCHEMA } from "../src/runtime-state";
import { applyHost as realApplyHost, shellHost as realShellHost } from "../src/shell-host";
import OmnitilerExtension from "../src/extension";
import type { RuntimeState } from "../src/runtime-state";
import { __completeNextPlannerCall } from "./gjs/Gio";
import { __flushGlue } from "./gjs/GLib";
import { overview as overviewFake, __resetMain, layoutManager } from "./gjs/main";
import { cmdFocus, type WorldAfterShown, type WorldReply } from "../../ts/world-client/src/index";
import { FakeDisplay, FakeManager, FakeMonitorManager, FakeWindow, FakeWorkspace, applyHost, observedFact, readyConfig, replyShell, shellHost } from "./support/shell-fakes";
import { acceptCapture, bootToCreation, cleanGlobal, creationReply, fakeSettings, flushMicrotasks, installFakeGlobal, pendingPlannerBody } from "./support/shell-harness";
import { gjsFake } from "./gjs/state";

describe("compat maximize branches", () => {
    it("reads modern and legacy maximized", () => {
        const manager = new FakeManager(1);
        const modern = new FakeWindow(1, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        modern.maximizedH = true;
        assert.equal(readMaximized(modern), true);
        const legacy = new FakeWindow(2, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        legacy.maximizedV = true;
        Object.assign(legacy, {
            get_maximize_flags: undefined,
            is_maximized: undefined,
            get_maximized: () => 2,
        });
        assert.equal(readMaximized(legacy), true);
    });

    it("reads half-maximized from flags, not is_maximized both-only", () => {
        const manager = new FakeManager(1);
        const halfH = new FakeWindow(4, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        halfH.maximizedH = true;
        // Real Mutter: is_maximized() is flags == BOTH (3); a
        // horizontal-only window must still read maximized here,
        // matching flags !== 0 and the shipped maximizeMode.
        assert.equal(halfH.is_maximized(), false);
        assert.equal(readMaximizedFlags(halfH), 1);
        assert.equal(readMaximized(halfH), true);
        const halfV = new FakeWindow(5, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        halfV.maximizedV = true;
        assert.equal(halfV.is_maximized(), false);
        assert.equal(readMaximizedFlags(halfV), 2);
        assert.equal(readMaximized(halfV), true);
        const plain = new FakeWindow(6, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        assert.equal(readMaximized(plain), false);
    });

    it("reads a non-boolean is_maximized as null, never truthy", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(7, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        Object.assign(win, {
            get_maximize_flags: undefined,
            get_maximized: undefined,
            is_maximized: (): boolean => "yes" as unknown as boolean,
        });
        assert.equal(readMaximizedFlags(win), null);
        assert.equal(readMaximized(win), null);
    });

    it("unmaximize uses 0-arg on modern shells", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(3, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        compatUnmaximize(win, 3);
        assert.equal(win.unmaximizeFlags, 0);
    });
});

describe("listWorkspaces roster edges", () => {
    it("returns the roster in manager order", () => {
        const manager = new FakeManager(3);
        const roster = listWorkspaces(manager);
        assert.ok(roster !== null);
        assert.deepEqual(roster.map((ws) => (ws as FakeWorkspace).idx), [0, 1, 2]);
    });

    it("returns null on a null workspace slot, never a shifted partial roster", () => {
        const manager = new FakeManager(2);
        (manager.workspaces as unknown[])[1] = null;
        assert.equal(listWorkspaces(manager), null);
    });

    it("returns null on a negative or non-integer workspace count", () => {
        const manager = new FakeManager(1);
        manager.get_n_workspaces = (): number => -1;
        assert.equal(listWorkspaces(manager), null);
        manager.get_n_workspaces = (): number => 1.5;
        assert.equal(listWorkspaces(manager), null);
    });

    it("returns null without a manager", () => {
        assert.equal(listWorkspaces(null), null);
        assert.equal(listWorkspaces(undefined), null);
    });

    it("captureObservation returns null while the roster is unreadable, then recovers", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(70, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const host = shellHost(display);
        manager.throwOnRosterRead = true;
        assert.equal(captureObservation(host, [], readyConfig()), null);
        manager.throwOnRosterRead = false;
        const snapshot = captureObservation(host, [], readyConfig());
        assert.ok(snapshot !== null);
        assert.equal(snapshot.workspaceCount, 1);
        (manager.workspaces as unknown[])[0] = null;
        assert.equal(captureObservation(host, [], readyConfig()), null);
    });
});

describe("observe scope and liveness", () => {
    it("normalizes scope and fails closed on malformed entries", () => {
        assert.deepEqual(normalizeScopeClassList("OmniTilerTestWindow"), ["OmniTilerTestWindow"]);
        assert.deepEqual(normalizeScopeClassList(""), []);
        assert.equal(normalizeScopeClassList("bad class!"), null);
        assert.deepEqual(normalizeScopeClassList(["A", "A", "B"]), ["A", "B"]);
    });

    it("scoped capture omits foreign windows and hides foreground", () => {
        const manager = new FakeManager(2);
        const fixture = new FakeWindow(10, "OmniTilerTestWindow", { x: 10, y: 10, width: 400, height: 300 }, manager.workspaces[0] as WorkspaceLike);
        const foreign = new FakeWindow(11, "Firefox", { x: 20, y: 20, width: 800, height: 600 }, manager.workspaces[0] as WorkspaceLike);
        const gone = new FakeWindow(12, "OmniTilerTestWindow", { x: 30, y: 30, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        gone.destroyed = true;
        const display = new FakeDisplay(manager, [fixture, foreign, gone], foreign);
        const snapshot = captureObservation(shellHost(display), ["OmniTilerTestWindow"], readyConfig());
        assert.ok(snapshot !== null);
        assert.deepEqual(snapshot.windows.map((w) => w.win), ["10"]);
        assert.equal(snapshot.focusedGlobal, "");
        assert.equal(snapshot.foregroundKnown, false);
        assert.equal(snapshot.workspaceCount, 2);
    });
    it("scoped capture names an in-scope foreground", () => {
        const manager = new FakeManager(1);
        const fixture = new FakeWindow(13, "OmniTilerTestWindow", { x: 10, y: 10, width: 400, height: 300 }, manager.workspaces[0] as WorkspaceLike);
        const foreign = new FakeWindow(14, "Firefox", { x: 20, y: 20, width: 800, height: 600 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [fixture, foreign], fixture);
        const snapshot = captureObservation(shellHost(display), ["OmniTilerTestWindow"], readyConfig());
        assert.ok(snapshot !== null);
        assert.equal(snapshot.focusedGlobal, "13");
        assert.equal(snapshot.foregroundKnown, true);
    });

    it("unscoped capture keeps the real foreground", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(20, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const snapshot = captureObservation(shellHost(display), [], readyConfig());
        assert.ok(snapshot !== null);
        assert.equal(snapshot.focusedGlobal, "20");
        assert.equal(snapshot.foregroundKnown, true);
        assert.equal(snapshot.windows[0]?.nativeWs, "w0");
    });
    it("nulls title and appId over the 4096-byte UTF-8 metadata bound, keeping exact-boundary text", () => {
        // Core bounds every metadata text field (role/appId/executable/
        // class/title) at MAX_METADATA_TEXT_BYTES = 4096 UTF-8 bytes;
        // GNOME emits only title and appId (class mirrors appId in the
        // report projection). Overbound text rides null like KDE, never
        // truncated, and the byte count is UTF-8, not JS characters.
        const manager = new FakeManager(1);
        const atBound = new FakeWindow(80, "a".repeat(4096), { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        atBound.titleText = "t".repeat(4096);
        const overBound = new FakeWindow(81, "a".repeat(4097), { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        overBound.titleText = "t".repeat(4097);
        // 2048 two-byte chars = exactly 4096 UTF-8 bytes at 2048 JS chars.
        const multiAtBound = new FakeWindow(82, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        multiAtBound.titleText = "\u00e9".repeat(2048);
        // 2049 two-byte chars = 4098 UTF-8 bytes: under any character
        // count, over the byte bound, so it must still ride null.
        const multiOverBound = new FakeWindow(83, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        multiOverBound.titleText = "\u00e9".repeat(2049);
        // 1024 four-byte chars = exactly 4096 UTF-8 bytes.
        const emojiAtBound = new FakeWindow(84, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        emojiAtBound.titleText = "\u{1F600}".repeat(1024);
        const display = new FakeDisplay(manager, [atBound, overBound, multiAtBound, multiOverBound, emojiAtBound], null);
        const snapshot = captureObservation(shellHost(display), [], readyConfig());
        assert.ok(snapshot !== null);
        const byId = new Map(snapshot.windows.map((w) => [w.win, w]));
        assert.equal(byId.get("80")?.title, "t".repeat(4096));
        assert.equal(byId.get("80")?.appId, "a".repeat(4096));
        assert.equal(byId.get("81")?.title, null);
        assert.equal(byId.get("81")?.appId, null);
        assert.equal(byId.get("82")?.title, "\u00e9".repeat(2048));
        assert.equal(byId.get("83")?.title, null);
        assert.equal(byId.get("84")?.title, "\u{1F600}".repeat(1024));
    });
    it("derives modal from Meta.WindowType.MODAL_DIALOG, not a window property", () => {
        const manager = new FakeManager(1);
        const modalWin = new FakeWindow(61, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        modalWin.windowType = Meta.WindowType.MODAL_DIALOG;
        const normalWin = new FakeWindow(62, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [modalWin, normalWin], null);
        const snapshot = captureObservation(shellHost(display), [], readyConfig());
        assert.ok(snapshot !== null);
        assert.equal(snapshot.windows.find((w) => w.win === "61")?.modal, true);
        assert.equal(snapshot.windows.find((w) => w.win === "62")?.modal, false);
    });

    it("reads work areas only from a roster-proven active workspace", () => {
        const manager = new FakeManager(1);
        const foreign = new FakeWorkspace(9);
        manager.get_active_workspace = (): WorkspaceLike => foreign;
        const win = new FakeWindow(63, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const snapshot = captureObservation(shellHost(display), [], readyConfig());
        assert.ok(snapshot !== null);
        assert.equal(snapshot.outputs[0]?.work, null);
        assert.equal(snapshot.complete, false);
    });
});

describe("apply fences", () => {
    it("defers all writes while the overview is visible", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(30, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["30", win]]);
        const observed = new Map([["30", {
            win: "30", out: "o0", rect: { x: 0, y: 0, w: 100, h: 100 }, nativeWs: "w0",
            minimized: false, hidden: false, fullScreen: false, maximized: false, maximizeFlags: 0,
            alwaysOnAllWorkspaces: false, above: false, below: null, fullScreenable: true,
            modal: false, transient: false, transientFor: null, resizable: null,
            hints: { minW: null, minH: null, maxW: null, maxH: null },
            title: "t", appId: "App", windowType: "normal", wantsInput: true,
        }]]);
        const reply = replyShell([{
            win: "30", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, overview: true, scope: [] }), reply, observed, false);
        assert.equal(outcome.deferredOverview, true);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });

    it("defers all writes when the overview read is unknown (null), not proved hidden", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(30, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["30", win]]);
        const observed = new Map([["30", observedFact("30", { x: 0, y: 0, w: 100, h: 100 })]]);
        const reply = replyShell([{
            win: "30", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, overview: null, scope: [] }), reply, observed, false);
        assert.equal(outcome.deferredOverview, true);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });

    it("defers all writes when the overview host read throws", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(30, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["30", win]]);
        const observed = new Map([["30", observedFact("30", { x: 0, y: 0, w: 100, h: 100 })]]);
        const reply = replyShell([{
            win: "30", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }]);
        const host: ApplyHost = {
            ...applyHost({ windows, focused: null, scope: [] }),
            overviewVisible: (): boolean | null => {
                throw new Error("fake overview unreadable");
            },
        };
        const outcome = applyWorldReply(host, reply, observed, false);
        assert.equal(outcome.deferredOverview, true);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });

    it("reads shell overview visibility tri-state: only a proved false is hidden", () => {
        const restoreOverview = (): void => {
            Object.defineProperty(overviewFake, "visible", {
                value: false, writable: true, configurable: true, enumerable: true,
            });
        };
        try {
            const state = createState();
            const host = realShellHost(state);
            const liveHost = realApplyHost(state);
            overviewFake.visible = false;
            assert.equal(host.getOverviewVisible(), false);
            assert.equal(liveHost.overviewVisible(), false);
            overviewFake.visible = true;
            assert.equal(host.getOverviewVisible(), true);
            assert.equal(liveHost.overviewVisible(), true);
            Object.defineProperty(overviewFake, "visible", {
                value: undefined, writable: true, configurable: true, enumerable: true,
            });
            assert.equal(host.getOverviewVisible(), null);
            assert.equal(liveHost.overviewVisible(), null);
            Object.defineProperty(overviewFake, "visible", {
                configurable: true,
                enumerable: true,
                get(): boolean {
                    throw new Error("fake overview unreadable");
                },
            });
            assert.equal(host.getOverviewVisible(), null);
            assert.equal(liveHost.overviewVisible(), null);
        } finally {
            restoreOverview();
        }
    });

    it("moves a controlled window once and records a frame attempt", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(31, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["31", win]]);
        const observed = new Map([["31", {
            win: "31", out: "o0", rect: { x: 0, y: 0, w: 100, h: 100 }, nativeWs: "w0",
            minimized: false, hidden: false, fullScreen: false, maximized: false, maximizeFlags: 0,
            alwaysOnAllWorkspaces: false, above: false, below: null, fullScreenable: true,
            modal: false, transient: false, transientFor: null, resizable: null,
            hints: { minW: null, minH: null, maxW: null, maxH: null },
            title: "t", appId: "App", windowType: "normal", wantsInput: true,
        }]]);
        const reply = replyShell([{
            win: "31", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, observed, false);
        assert.equal(win.moveCalls.length, 1);
        assert.equal(outcome.frames.length, 1);
        assert.equal(outcome.frames[0]?.attemptId, "1");
        assert.deepEqual(outcome.frames[0]?.readback, [50, 50, 200, 200]);
    });

    it("writes an ordinary layout frame after live drift, recording the live preimage", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(32, "App", { x: 9, y: 9, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["32", win]]);
        const observed = new Map([["32", {
            win: "32", out: "o0", rect: { x: 0, y: 0, w: 100, h: 100 }, nativeWs: "w0",
            minimized: false, hidden: false, fullScreen: false, maximized: false, maximizeFlags: 0,
            alwaysOnAllWorkspaces: false, above: false, below: null, fullScreenable: true,
            modal: false, transient: false, transientFor: null, resizable: null,
            hints: { minW: null, minH: null, maxW: null, maxH: null },
            title: "t", appId: "App", windowType: "normal", wantsInput: true,
        }]]);
        const reply = replyShell([{
            win: "32", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, observed, false);
        assert.equal(win.moveCalls.length, 1);
        assert.equal(outcome.frames.length, 1);
        assert.deepEqual(outcome.frames[0]?.target, [50, 50, 200, 200]);
        assert.deepEqual(outcome.frames[0]?.purpose, { kind: "layout" });
        assert.deepEqual(outcome.frames[0]?.readback, [50, 50, 200, 200]);
    });

    it("vetoes a float-placement frame after live drift (manual-change race holds)", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(32, "App", { x: 9, y: 9, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["32", win]]);
        const observed = new Map([["32", {
            win: "32", out: "o0", rect: { x: 0, y: 0, w: 100, h: 100 }, nativeWs: "w0",
            minimized: false, hidden: false, fullScreen: false, maximized: false, maximizeFlags: 0,
            alwaysOnAllWorkspaces: false, above: false, below: null, fullScreenable: true,
            modal: false, transient: false, transientFor: null, resizable: null,
            hints: { minW: null, minH: null, maxW: null, maxH: null },
            title: "t", appId: "App", windowType: "normal", wantsInput: true,
        }]]);
        const reply = replyShell([{
            win: "32", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "op-drift", floating: true, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, observed, false);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });

    it("toggle maximize twice restores the tile frame without a maximized frame write", () => {
        // Finding 4 observable path (bus ord740/760): a controlled
        // tile frame while native-maximized must never spend a
        // move_resize_frame against the maximized geometry; the
        // write would be a no-op whose readback equals the observed
        // maximized rect and poisons core clamp memory for the
        // unmaximize restore.
        const manager = new FakeManager(1);
        const win = new FakeWindow(2, "OmniTilerTestWindow", { x: 10, y: 39, width: 753, height: 975 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["2", win]]);
        const tile = { x: 10, y: 39, w: 753, h: 975 };
        const work = { x: 0, y: 29, w: 1536, h: 995 };
        const tileRow = (state: WorldReply["windows"][number]["state"]): WorldReply["windows"][number] => ({
            win: "2", out: "o0", ws: "ws-a", alloc: [tile.x, tile.y, tile.w, tile.h], frame: [tile.x, tile.y, tile.w, tile.h],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state,
        });
        const host = applyHost({ windows, focused: null, scope: [] });
        // Maximize on: state setter spends, frame lane voids this reply.
        const onOutcome = applyWorldReply(host, replyShell([tileRow([
            { property: "maximized", value: true, auth: "controlled", reason: "", cmdSeq: "9" },
        ])]), new Map([["2", { ...observedFact("2", tile), maximized: false, maximizeFlags: 0 }]]), false);
        assert.equal(onOutcome.states.length, 1);
        assert.equal(onOutcome.frames.length, 0);
        assert.equal(win.moveCalls.length, 0);
        // Native geometry lands maximized, as observed live.
        win.rect = { x: work.x, y: work.y, width: work.w, height: work.h };
        // While maximized the broker keeps publishing the tile slot.
        // No state target is controlled (hold/unreadable only), so
        // the frame lane is the only writer: it must hold, not write
        // the tile frame into the maximized window.
        const heldOutcome = applyWorldReply(host, replyShell([tileRow([
            { property: "maximized", value: true, auth: "hold", reason: "unreadable", cmdSeq: "9" },
        ])]), new Map([["2", { ...observedFact("2", work), maximized: true, maximizeFlags: 3 }]]), false);
        assert.equal(heldOutcome.frames.length, 0);
        assert.equal(win.moveCalls.length, 0);
        // Toggle off: unmaximize spends; Mutter keeps the work-area
        // rect (live finding), so the restore is a later reply's
        // frame write once native-unmaximized facts permit it.
        const offOutcome = applyWorldReply(host, replyShell([tileRow([
            { property: "maximized", value: false, auth: "controlled", reason: "", cmdSeq: "10" },
        ])]), new Map([["2", { ...observedFact("2", work), maximized: true, maximizeFlags: 3 }]]), false);
        assert.equal(offOutcome.states.length, 1);
        assert.equal(offOutcome.frames.length, 0);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(win.is_maximized(), false);
        // Post-unmaximize wake: alloc is the tile again, native rect
        // still the maximized rect. The frame write must fire now.
        const restoreOutcome = applyWorldReply(host, replyShell([tileRow([])]), new Map([["2", observedFact("2", work)]]), false);
        assert.equal(restoreOutcome.frames.length, 1);
        assert.deepEqual(win.moveCalls, [[false, tile.x, tile.y, tile.w, tile.h]]);
        assert.deepEqual(win.rect, { x: tile.x, y: tile.y, width: tile.w, height: tile.h });
    });
    it("vetoes frame writes for observed half-maximized and null-maximized rows", () => {
        const manager = new FakeManager(1);
        const tile = { x: 0, y: 0, w: 100, h: 100 };
        const cases: Array<{ seq: number; observed: { maximized: boolean | null; maximizeFlags: number } }> = [
            // Half-maximized observed fact: maximized may read
            // false on a both-only spelling while flags prove the
            // native frame is owned; live agrees flags are 0.
            { seq: 90, observed: { maximized: false, maximizeFlags: 1 } },
            // Unknown observed maximized: null must fail closed.
            { seq: 91, observed: { maximized: null, maximizeFlags: 0 } },
            // Flags alone prove half-max even when maximized is null.
            { seq: 92, observed: { maximized: null, maximizeFlags: 2 } },
        ];
        for (const { seq, observed } of cases) {
            const win = new FakeWindow(seq, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
            const windows = new Map<string, WindowLike>([[String(seq), win]]);
            const reply = replyShell([{
                win: String(seq), out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
                frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
                frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
                visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
            }]);
            const outcome = applyWorldReply(
                applyHost({ windows, focused: null, scope: [] }),
                reply,
                new Map([[String(seq), { ...observedFact(String(seq), tile), ...observed }]]),
                false,
            );
            assert.equal(win.moveCalls.length, 0, `seq ${seq} must veto`);
            assert.equal(outcome.frames.length, 0, `seq ${seq} must not fabricate a frame row`);
        }
    });

    it("vetoes frame writes for live half-maximized windows", () => {
        const manager = new FakeManager(1);
        // Live half-max with a clean observed fact: the fresh
        // flags read must fence even though is_maximized() (both
        // only) says false.
        const win = new FakeWindow(93, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        win.maximizedH = true;
        // Real Mutter is_maximized() is both-only; model it so
        // the live half-max reaches the flags read, not H||V.
        win.is_maximized = (): boolean => false;
        const windows = new Map<string, WindowLike>([["93", win]]);
        const reply = replyShell([{
            win: "93", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }]);
        const outcome = applyWorldReply(
            applyHost({ windows, focused: null, scope: [] }),
            reply,
            new Map([["93", observedFact("93", { x: 0, y: 0, w: 100, h: 100 })]]),
            false);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });

    it("focus equality spends a no-call with focus-no-reason", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(33, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["33", win]]);
        const observed = new Map([["33", {
            win: "33", out: "o0", rect: { x: 0, y: 0, w: 100, h: 100 }, nativeWs: "w0",
            minimized: false, hidden: false, fullScreen: false, maximized: false, maximizeFlags: 0,
            alwaysOnAllWorkspaces: false, above: false, below: null, fullScreenable: true,
            modal: false, transient: false, transientFor: null, resizable: null,
            hints: { minW: null, minH: null, maxW: null, maxH: null },
            title: "t", appId: "App", windowType: "normal", wantsInput: true,
        }]]);
        const reply = replyShell([{
            win: "33", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }], {
            focusRequest: { kind: "window", id: "fx-1", target: "33", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1", afterShown: null },
        });
        const outcome = applyWorldReply(applyHost({ windows, focused: "33", scope: [] }), reply, observed, false);
        assert.equal(win.activated, false);
        assert.ok(outcome.focusFeedback !== null);
        assert.equal(outcome.focusFeedback?.disposition.kind, "not-called");
        if (outcome.focusFeedback?.disposition.kind === "not-called") {
            assert.equal(outcome.focusFeedback.disposition.reason, "focus-no-reason");
        }
    });

    it("W11: an afterShown-less focus scoped to a still-pending bound View defers unspent until the view arrives, then spends", () => {
        // Real core shape (world_admission_close_stay_tests, host-owned
        // AllOutputs): SelectWorkspace published a bound View transfer
        // and a selection-backed focus; the next report's explicit
        // Focus for the same target re-mints the focus WITHOUT
        // afterShown (binding cmdSeq differs) scoped to the selected
        // workspace, while the View is still pending. Spending here
        // would terminally show-block before the view lane switches,
        // losing the focus the view arrival makes spendable.
        const manager = new FakeManager(2);
        const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const survivor = new FakeWindow(51, "App", { x: 0, y: 0, width: 100, height: 100 }, ws0);
        const target = new FakeWindow(52, "App", { x: 100, y: 0, width: 100, height: 100 }, ws1);
        const windows = new Map<string, WindowLike>([["51", survivor], ["52", target]]);
        const row = (win: string, ws: string) => ({
            win, out: "o0", ws, alloc: null, frame: null,
            frame_auth: "untouched" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
            frame_op: "" as const, floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
        });
        const reply = replyShell([row("51", "ws-a"), row("52", "ws-b")], {
            rev: "3",
            focusRequest: { kind: "window", id: "focus-3", target: "52", rev: "3", cause: "explicit-command", out: "o0", ws: "ws-b", cmdSeq: "12", afterShown: null },
            transfers: [{ op: "op-11", kind: "view", win: "", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: "11", parent: null }],
        });
        const observed = new Map([
            ["51", observedFact("51", { x: 0, y: 0, w: 100, h: 100 })],
            ["52", { ...observedFact("52", { x: 100, y: 0, w: 100, h: 100 }), nativeWs: "w1" }],
        ]);
        // Seed the encounter-ordered fake native ids so the target's
        // workspace is w1 (bind) while w0 is the showing source view.
        const workspaceIds = new WorkspaceLifetimeIds();
        workspaceIds.seed(ws0, "w0");
        workspaceIds.seed(ws1, "w1");
        const hostPending = applyHost({
            windows, focused: "51", scope: [],
            workspaceIds,
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w0" },
        });
        const pending = applyWorldReply(hostPending, reply, observed, false);
        // Deferred unspent (no verdict row): the spend still waits
        // for arrival proof, but the dispatched View names the
        // target in activate_with_focus, so the switch itself lands
        // focus on it instead of Mutter's default pick.
        assert.equal(target.activated, true);
        assert.equal(ws1.withFocusWin, target);
        assert.equal(pending.focusFeedback, null);
        assert.equal(pending.views.length, 1);
        assert.equal(pending.views[0]?.op, "op-11");
        assert.equal(ws1.activatedAt, 42);
        // Arrival exercised before spending: the retained request is
        // re-judged on the next capture in its real retired-View shape
        // (no transfers, outputs already desiring the target), now
        // homed-and-showing at the frozen destination, and spends
        // through the ordinary gates.
        const hostArrived = applyHost({
            windows, focused: "51", scope: [],
            workspaceIds,
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w1" },
        });
        const arrivedReply = replyShell([row("51", "ws-a"), row("52", "ws-b")], {
            rev: "5",
            outputs: [{ out: "o0", view: "ws-b", mode: "tiled", hold: "" }],
            focusRequest: { kind: "window", id: "focus-3", target: "52", rev: "3", cause: "explicit-command", out: "o0", ws: "ws-b", cmdSeq: "12", afterShown: null },
        });
        const arrived = applyWorldReply(hostArrived, arrivedReply, observed, false);
        assert.equal(target.activated, true);
        assert.equal(arrived.focusFeedback?.id, "focus-3");
        assert.equal(arrived.focusFeedback?.disposition.kind, "called");
    });

    it("switch to a populated workspace focuses its last-used window, never the sticky window on another output", () => {
        // Live regression shape: primary ws1=kitty, ws2=Firefox,
        // sticky kitty homed on the other display's workspace and
        // focused. Selecting ws2 shows Firefox; plain activate lets
        // Mutter's MRU pick land on the sticky window, so the
        // selection-bound focus must ride activate_with_focus.
        const manager = new FakeManager(2);
        const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const survivor = new FakeWindow(61, "App", { x: 0, y: 0, width: 100, height: 100 }, ws0);
        const target = new FakeWindow(62, "App", { x: 100, y: 0, width: 100, height: 100 }, ws1);
        const sticky = new FakeWindow(63, "App", { x: 200, y: 0, width: 100, height: 100 }, ws0);
        sticky.alwaysOnAll = true;
        const windows = new Map<string, WindowLike>([["61", survivor], ["62", target], ["63", sticky]]);
        // Mutter's plain activate default: focus its MRU pick, here
        // the sticky window (last focused while ws1 was active).
        ws1.activate = (): void => { sticky.activated = true; };
        const row = (win: string, ws: string) => ({
            win, out: "o0", ws, alloc: null, frame: null,
            frame_auth: "untouched" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
            frame_op: "" as const, floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
        });
        const reply = replyShell([row("61", "ws-a"), row("62", "ws-b"), row("63", "ws-a")], {
            rev: "3",
            focusRequest: { kind: "window", id: "focus-3", target: "62", rev: "3", cause: "explicit-command", out: "o0", ws: "ws-b", cmdSeq: "12", afterShown: null },
            transfers: [{ op: "op-11", kind: "view", win: "", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: "11", parent: null }],
        });
        const observed = new Map([
            ["61", observedFact("61", { x: 0, y: 0, w: 100, h: 100 })],
            ["62", { ...observedFact("62", { x: 100, y: 0, w: 100, h: 100 }), nativeWs: "w1" }],
            ["63", observedFact("63", { x: 200, y: 0, w: 100, h: 100 })],
        ]);
        const workspaceIds = new WorkspaceLifetimeIds();
        workspaceIds.seed(ws0, "w0");
        workspaceIds.seed(ws1, "w1");
        let unsetCalls = 0;
        const host = {
            ...applyHost({
                windows, focused: "63", scope: [],
                workspaceIds,
                workspaceObjects: { w1: ws1 },
                liveView: { out: "o0", ws: "w0" },
            }),
            unsetInputFocus: (): boolean => { unsetCalls += 1; return true; },
        };
        const pending = applyWorldReply(host, reply, observed, false);
        assert.equal(pending.views.length, 1);
        assert.equal(ws1.withFocusWin, target, "activation named the target window");
        assert.equal(target.activated, true);
        assert.equal(sticky.activated, false, "Mutter default pick never ran");
        assert.equal(unsetCalls, 0, "a named focus request spares the unset fence");
    });

    it("switch to an empty workspace does not clear locally without a core clear request", () => {
        const manager = new FakeManager(2);
        const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const sticky = new FakeWindow(71, "App", { x: 0, y: 0, width: 100, height: 100 }, ws0);
        sticky.alwaysOnAll = true;
        const windows = new Map<string, WindowLike>([["71", sticky]]);
        const row = (win: string, ws: string) => ({
            win, out: "o0", ws, alloc: null, frame: null,
            frame_auth: "untouched" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
            frame_op: "" as const, floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
        });
        const reply = replyShell([row("71", "ws-a")], {
            rev: "3",
            workspaces: [
                { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b", out: "o0", bind: "w1", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            transfers: [{ op: "op-11", kind: "view", win: "", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: "11", parent: null }],
        });
        const observed = new Map([["71", observedFact("71", { x: 0, y: 0, w: 100, h: 100 })]]);
        const workspaceIds = new WorkspaceLifetimeIds();
        workspaceIds.seed(ws0, "w0");
        workspaceIds.seed(ws1, "w1");
        let unsetCalls = 0;
        const hostAway = {
            ...applyHost({
                windows, focused: "71", scope: [],
                workspaceIds,
                workspaceObjects: { w1: ws1 },
                liveView: { out: "o0", ws: "w0" },
            }),
            unsetInputFocus: (): boolean => { unsetCalls += 1; return true; },
        };
        const applied = applyWorldReply(hostAway, reply, observed, false);
        assert.equal(applied.views.length, 1);
        assert.equal(unsetCalls, 0, "a null focusRequest never clears locally; the core clear lane owns empty-arrival clears");
        // Focus already inside the activated scope is spared.
        const inside = new FakeWindow(72, "App", { x: 100, y: 0, width: 100, height: 100 }, ws1);
        const windows2 = new Map<string, WindowLike>([["71", sticky], ["72", inside]]);
        const hostInside = {
            ...applyHost({
                windows: windows2, focused: "72", scope: [],
                workspaceIds,
                workspaceObjects: { w1: ws1 },
                liveView: { out: "o0", ws: "w0" },
            }),
            unsetInputFocus: (): boolean => { unsetCalls += 1; return true; },
        };
        applyWorldReply(hostInside, reply, observed, false);
        assert.equal(unsetCalls, 0, "focus inside the target scope is likewise untouched without a core clear");
    });

    it("a focusless static-secondary click (no view write) does not clear locally without a core clear request", () => {
        const manager = new FakeManager(2);
        const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const sticky = new FakeWindow(81, "App", { x: 0, y: 0, width: 100, height: 100 }, ws0);
        sticky.alwaysOnAll = true;
        const windows = new Map<string, WindowLike>([["81", sticky]]);
        const row = (win: string, ws: string) => ({
            win, out: "o0", ws, alloc: null, frame: null,
            frame_auth: "untouched" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
            frame_op: "" as const, floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
        });
        // Core reply to a static-secondary click: no transfers, no
        // focus request.
        const reply = replyShell([row("81", "ws-a")], {
            rev: "3",
            workspaces: [
                { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b", out: "o0", bind: "w1", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
        });
        const observed = new Map([["81", observedFact("81", { x: 0, y: 0, w: 100, h: 100 })]]);
        const workspaceIds = new WorkspaceLifetimeIds();
        workspaceIds.seed(ws0, "w0");
        workspaceIds.seed(ws1, "w1");
        let unsetCalls = 0;
        const host = {
            ...applyHost({
                windows, focused: "81", scope: [],
                workspaceIds,
                workspaceObjects: { w1: ws1 },
                liveView: { out: "o0", ws: "w0" },
            }),
            unsetInputFocus: (): boolean => { unsetCalls += 1; return true; },
        };
        applyWorldReply(host, reply, observed, false);
        assert.equal(unsetCalls, 0, "a null focusRequest never clears locally, static click included");
    });


    // The legacy host-local sole-close arm is gone: a null
    // focusRequest means leave focus alone (the core mints or
    // withholds the sole-close clear behind its own fences).
    // Production regressions for the core clear lane live in
    // shell-capture (runCapture epoch fence) and apply-safety.

    it("positive-close spend yields when live focus moved after the cut", () => {
        const manager = new FakeManager(1);
        const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
        const target = new FakeWindow(84, "App", { x: 0, y: 0, width: 100, height: 100 }, ws0);
        const wanderer = new FakeWindow(85, "App", { x: 100, y: 0, width: 100, height: 100 }, ws0);
        const cutFallback = new FakeWindow(86, "App", { x: 900, y: 0, width: 100, height: 100 }, ws0);
        const windows = new Map<string, WindowLike>([["84", target], ["85", wanderer], ["86", cutFallback]]);
        const row = (win: string) => ({
            win, out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
            frame_op: "" as const, floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
        });
        const reply = replyShell([row("84"), row("85"), row("86")], {
            rev: "3",
            focusRequest: { kind: "window", id: "focus-3", target: "84", rev: "3", cause: "positive-close", out: "o0", ws: "ws-a", cmdSeq: null, afterShown: null },
        });
        const observed = new Map([
            ["84", observedFact("84", { x: 0, y: 0, w: 100, h: 100 })],
            ["85", observedFact("85", { x: 100, y: 0, w: 100, h: 100 })],
            ["86", observedFact("86", { x: 900, y: 0, w: 100, h: 100 })],
        ]);
        const workspaceIds = new WorkspaceLifetimeIds();
        workspaceIds.seed(ws0, "w0");
        const hostMoved = {
            ...applyHost({
                windows, focused: "85", scope: [], workspaceIds, liveView: { out: "o0", ws: "w0" },
                liveMembership: (win: WindowLike) => win === wanderer ? { out: "o1", ws: "w0" } : { out: "o0", ws: "w0" },
            }),
        };
        const moved = applyWorldReply(hostMoved, reply, observed, false, "86");
        assert.equal(target.activated, false, "focus moved after the cut is never stolen back");
        assert.deepEqual(moved.focusFeedback?.disposition, { kind: "not-called", reason: "focus-superseded" });
        // A same-monitor move after the cut is also a user click while
        // the close is in flight: it wins on every display, exactly as
        // on KDE and macOS.
        target.activated = false;
        const hostSameMonitor = {
            ...applyHost({ windows, focused: "85", scope: [], workspaceIds, liveView: { out: "o0", ws: "w0" } }),
        };
        const sameMonitor = applyWorldReply(hostSameMonitor, reply, observed, false, "86");
        assert.equal(target.activated, false, "same-monitor move triggers the guard");
        assert.deepEqual(sameMonitor.focusFeedback?.disposition, { kind: "not-called", reason: "focus-superseded" });
        // Null live focus vetoes only when the cut named a fallback:
        // an empty cut with no live focus is the normal state just
        // after a close, and the correction proceeds.
        target.activated = false;
        const hostNullLive = {
            ...applyHost({ windows, focused: null, scope: [], workspaceIds, liveView: { out: "o0", ws: "w0" } }),
        };
        const nullWithCut = applyWorldReply(hostNullLive, reply, observed, false, "86");
        assert.equal(target.activated, false, "null live focus with a named cut fallback vetoes");
        assert.deepEqual(nullWithCut.focusFeedback?.disposition, { kind: "not-called", reason: "focus-superseded" });
        target.activated = false;
        applyWorldReply(hostNullLive, reply, observed, false, "");
        assert.equal(target.activated, true, "empty cut with no live focus spends normally");
        target.activated = false;
        const hostCut = {
            ...applyHost({ windows, focused: "86", scope: [], workspaceIds, liveView: { out: "o0", ws: "w0" } }),
        };
        applyWorldReply(hostCut, reply, observed, false, "86");
        assert.equal(target.activated, true, "live focus still the cut fallback: correction spends");
    });

    it("a focusless follow-send dispatch never clears focus outside its scope", () => {
        const manager = new FakeManager(2);
        const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const mover = new FakeWindow(71, "App", { x: 0, y: 0, width: 100, height: 100 }, ws1);
        const sticky = new FakeWindow(72, "App", { x: 100, y: 0, width: 100, height: 100 }, ws0);
        sticky.alwaysOnAll = true;
        const windows = new Map<string, WindowLike>([["71", mover], ["72", sticky]]);
        const row = (win: string, ws: string) => ({
            win, out: "o0", ws, alloc: null, frame: null,
            frame_auth: "untouched" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
            frame_op: "" as const, floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
        });
        // Focusless follow reply: the moved window is homed at the
        // target and its view switches under the window operation,
        // but no user selection switch carried out, so the sticky
        // default pick outside the scope must survive untouched.
        const reply = replyShell([row("71", "ws-b"), row("72", "ws-a")], {
            rev: "3",
            outputs: [{ out: "o0", view: "ws-b", mode: "tiled", hold: "" }],
            transfers: [{ op: "op-20", kind: "window", win: "71", out: "o0", ws: "ws-b", follow: true, held: false, cmdSeq: "20", parent: null }],
        });
        const observed = new Map([
            ["71", observedFact("71", { x: 0, y: 0, w: 100, h: 100 })],
            ["72", observedFact("72", { x: 100, y: 0, w: 100, h: 100 })],
        ]);
        const workspaceIds = new WorkspaceLifetimeIds();
        workspaceIds.seed(ws0, "w0");
        workspaceIds.seed(ws1, "w1");
        let unsetCalls = 0;
        const host = {
            ...applyHost({
                windows, focused: "72", scope: [],
                workspaceIds,
                workspaceObjects: { w1: ws1 },
                liveView: { out: "o0", ws: "w0" },
            }),
            unsetInputFocus: (): boolean => { unsetCalls += 1; return true; },
        };
        const applied = applyWorldReply(host, reply, observed, false);
        assert.equal(applied.views.length, 1, "follow view dispatched");
        assert.equal(unsetCalls, 0, "follow dispatch never defocuses");
    });

    it("focusless policy and refill view applies never clear focus", () => {
        // The standalone lane also carries core-internal views: a
        // policy view (no command correlation) and a migration
        // refill view (parented). Neither is a user selection
        // switch, so neither may defocus on a focusless reply.
        for (const transfer of [
            { op: "op-dpv-1-0", cmdSeq: null as string | null, parent: null as string | null },
            { op: "op-20-refill", cmdSeq: "20" as string | null, parent: "op-20" as string | null },
        ]) {
            const manager = new FakeManager(2);
            const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
            const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
            const sticky = new FakeWindow(71, "App", { x: 0, y: 0, width: 100, height: 100 }, ws0);
            sticky.alwaysOnAll = true;
            const windows = new Map<string, WindowLike>([["71", sticky]]);
            const row = (win: string, ws: string) => ({
                win, out: "o0", ws, alloc: null, frame: null,
                frame_auth: "untouched" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
                frame_op: "" as const, floating: false, float_origin: "" as const, cmdSeq: null,
                visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
            });
            const reply = replyShell([row("71", "ws-a")], {
                rev: "3",
                transfers: [{ op: transfer.op, kind: "view", win: "", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: transfer.cmdSeq, parent: transfer.parent }],
            });
            const observed = new Map([["71", observedFact("71", { x: 0, y: 0, w: 100, h: 100 })]]);
            const workspaceIds = new WorkspaceLifetimeIds();
            workspaceIds.seed(ws0, "w0");
            workspaceIds.seed(ws1, "w1");
            let unsetCalls = 0;
            const host = {
                ...applyHost({
                    windows, focused: "71", scope: [],
                    workspaceIds,
                    workspaceObjects: { w1: ws1 },
                    liveView: { out: "o0", ws: "w0" },
                }),
                unsetInputFocus: (): boolean => { unsetCalls += 1; return true; },
            };
            const applied = applyWorldReply(host, reply, observed, false);
            assert.equal(applied.views.length, 1, `${transfer.op} view dispatched`);
            assert.equal(unsetCalls, 0, `${transfer.op} apply never defocuses`);
        }
    });

    it("a pager click whose view arrives held is dropped, never defocusing", () => {
        const manager = new FakeManager(2);
        const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const sticky = new FakeWindow(81, "App", { x: 0, y: 0, width: 100, height: 100 }, ws0);
        sticky.alwaysOnAll = true;
        const windows = new Map<string, WindowLike>([["81", sticky]]);
        const row = (win: string, ws: string) => ({
            win, out: "o0", ws, alloc: null, frame: null,
            frame_auth: "untouched" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
            frame_op: "" as const, floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
        });
        // The click's own reply arrives with its view held: the
        // switch was not carried out, so it never defocuses.
        const reply = replyShell([row("81", "ws-a")], {
            rev: "3",
            transfers: [{ op: "op-11", kind: "view", win: "", out: "o0", ws: "ws-b", follow: false, held: true, cmdSeq: "11", parent: null }],
        });
        const observed = new Map([["81", observedFact("81", { x: 0, y: 0, w: 100, h: 100 })]]);
        const workspaceIds = new WorkspaceLifetimeIds();
        workspaceIds.seed(ws0, "w0");
        workspaceIds.seed(ws1, "w1");
        let unsetCalls = 0;
        const host = {
            ...applyHost({
                windows, focused: "81", scope: [],
                workspaceIds,
                workspaceObjects: { w1: ws1 },
                liveView: { out: "o0", ws: "w0" },
            }),
            unsetInputFocus: (): boolean => { unsetCalls += 1; return true; },
        };
        const applied = applyWorldReply(host, reply, observed, false);
        assert.equal(applied.views.length, 0, "held view never dispatches");
        assert.equal(unsetCalls, 0, "held click never defocuses");
    });

    it("selection-switch focus ride obeys the shared spend vetoes", () => {
        // The first-turn activate_with_focus ride must not focus a
        // window the deferred spend would refuse: minimized,
        // unknown-fullscreen (every cause), or observed-fullscreen
        // for a non-explicit cause. A known fullscreen target on
        // an explicit command still rides.
        const variants = [
            { name: "minimized", cause: "explicit-command" as const, ride: false },
            { name: "unknown-fullscreen", cause: "explicit-command" as const, ride: false },
            { name: "observed-fullscreen automatic", cause: "automatic-admission" as const, ride: false },
            { name: "known-fullscreen explicit", cause: "explicit-command" as const, ride: true },
        ];
        for (const variant of variants) {
            const manager = new FakeManager(2);
            const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
            const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
            const survivor = new FakeWindow(51, "App", { x: 0, y: 0, width: 100, height: 100 }, ws0);
            const target = new FakeWindow(52, "App", { x: 100, y: 0, width: 100, height: 100 }, ws1);
            if (variant.name === "minimized") {
                target.minimized = true;
            }
            if (variant.name === "known-fullscreen explicit") {
                target.fullscreen = true;
            }
            const windows = new Map<string, WindowLike>([["51", survivor], ["52", target]]);
            const row = (win: string, ws: string) => ({
                win, out: "o0", ws, alloc: null, frame: null,
                frame_auth: "untouched" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
                frame_op: "" as const, floating: false, float_origin: "" as const, cmdSeq: null,
                visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
            });
            const reply = replyShell([row("51", "ws-a"), row("52", "ws-b")], {
                rev: "3",
                focusRequest: { kind: "window", id: "focus-3", target: "52", rev: "3", cause: variant.cause, out: "o0", ws: "ws-b",
                    cmdSeq: variant.cause === "explicit-command" ? "12" : null, afterShown: null,
                },
                transfers: [{ op: "op-11", kind: "view", win: "", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: "11", parent: null }],
            });
            const observedFs = variant.name === "observed-fullscreen automatic";
            const observed = new Map([
                ["51", observedFact("51", { x: 0, y: 0, w: 100, h: 100 })],
                ["52", { ...observedFact("52", { x: 100, y: 0, w: 100, h: 100 }, observedFs), nativeWs: "w1" }],
            ]);
            const workspaceIds = new WorkspaceLifetimeIds();
            workspaceIds.seed(ws0, "w0");
            workspaceIds.seed(ws1, "w1");
            const host = applyHost({
                windows, focused: "51", scope: [],
                workspaceIds,
                workspaceObjects: { w1: ws1 },
                liveView: { out: "o0", ws: "w0" },
                ...(variant.name === "unknown-fullscreen" ? { liveFullscreen: (): boolean | null => null } : {}),
            });
            const applied = applyWorldReply(host, reply, observed, false);
            assert.equal(applied.views.length, 1, `${variant.name}: view dispatched`);
            assert.equal(applied.focusFeedback, null, `${variant.name}: spend still deferred unspent`);
            if (variant.ride) {
                assert.equal(ws1.withFocusWin, target, `${variant.name}: explicit known-fullscreen rides`);
                assert.equal(target.activated, true);
            } else {
                assert.equal(ws1.withFocusWin, null, `${variant.name}: vetoed target never rides`);
                assert.equal(target.activated, false, `${variant.name}: vetoed target never activated`);
            }
        }
    });

    it("a keyboard-selected empty cross-display workspace clears the other display's focus", () => {
        // The reply shape core publishes for an unchanged keyboard
        // select (numbered/relative/previous/trailing) of the empty
        // workspace already shown on another display: a standalone
        // view transfer carrying its command correlation, plus the
        // explicit core clear request for the empty selection. The
        // clear spend must unset the focused window on the
        // previously active display.
        const manager = new FakeManager(3);
        const wsA1 = manager.workspaces[0] as unknown as FakeWorkspace;
        const wsB2 = manager.workspaces[2] as unknown as FakeWorkspace;
        const focusedWin = new FakeWindow(91, "App", { x: 0, y: 0, width: 100, height: 100 }, wsA1);
        const windows = new Map<string, WindowLike>([["91", focusedWin]]);
        const row = (win: string, ws: string) => ({
            win, out: "o-A", ws, alloc: null, frame: null,
            frame_auth: "untouched" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
            frame_op: "" as const, floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
        });
        const reply = replyShell([row("91", "ws-a1")], {
            rev: "3",
            workspaces: [
                { id: "ws-a1", out: "o-A", bind: "wa1", scope: { kind: "output", out: "o-A" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b2", out: "o-B", bind: "wb2", scope: { kind: "output", out: "o-B" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            transfers: [{ op: "op-42", kind: "view", win: "", out: "o-B", ws: "ws-b2", follow: false, held: false, cmdSeq: "42", parent: null }],
            focusRequest: { kind: "clear", id: "focus-3", rev: "3", cause: "explicit-command", out: "o-B", ws: "ws-b2", cmdSeq: "42", afterShown: null },
        });
        const observed = new Map([["91", observedFact("91", { x: 0, y: 0, w: 100, h: 100 })]]);
        const workspaceIds = new WorkspaceLifetimeIds();
        workspaceIds.seed(wsA1, "wa1");
        workspaceIds.seed(wsB2, "wb2");
        let unsetCalls = 0;
        const opts: Parameters<typeof applyHost>[0] = {
            windows, focused: "91", scope: [],
            workspaceIds,
            workspaceObjects: { wb2: wsB2 },
            liveView: { out: "o-A", ws: "wa1" },
            primaryOut: "o-A",
            primaryOnly: false,
            liveMembership: (w: WindowLike): { out: string; ws: string } | null => {
                const ws = w.get_workspace();
                return ws === null ? null : { out: w.get_monitor() === 0 ? "o-A" : "o-B", ws: workspaceIds.idFor(ws) };
            },
        };
        // Own activation lands read-back proved; the cross-display
        // fallback window (91, still focused on o-A) is bracketed.
        wsB2.activate = (): void => { opts.liveView = { out: "o-B", ws: "wb2" }; };
        const host = {
            ...applyHost(opts),
            unsetInputFocus: (): boolean => { unsetCalls += 1; opts.focused = null; return true; },
        };
        const applied = applyWorldReply(host, reply, observed, false);
        assert.equal(applied.views.length, 1, "keyboard view dispatched");
        assert.equal(unsetCalls, 1, "empty cross-display keyboard select clears the other display's focus via the explicit request");
        assert.ok(applied.focusFeedback !== null && applied.focusFeedback.disposition.kind === "called");
        assert.equal(applied.focusFeedback.pre, "91");
        assert.equal(applied.focusFeedback.post, null);
    });

    it("a keyboard-selected populated cross-display workspace focuses its remembered window", () => {
        // Populated twin: core publishes the same standalone view
        // transfer plus a focus request for the remembered window.
        // The activation rides that window and the fence stays quiet.
        const manager = new FakeManager(3);
        const wsA1 = manager.workspaces[0] as unknown as FakeWorkspace;
        const wsB1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const focusedWin = new FakeWindow(91, "App", { x: 0, y: 0, width: 100, height: 100 }, wsA1);
        const remembered = new FakeWindow(92, "App", { x: 100, y: 0, width: 100, height: 100 }, wsB1);
        remembered.monitor = 1;
        const windows = new Map<string, WindowLike>([["91", focusedWin], ["92", remembered]]);
        const row = (win: string, ws: string) => ({
            win, out: ws === "ws-b1" ? "o-B" : "o-A", ws, alloc: null, frame: null,
            frame_auth: "untouched" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
            frame_op: "" as const, floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
        });
        const reply = replyShell([row("91", "ws-a1"), row("92", "ws-b1")], {
            rev: "3",
            focusRequest: { kind: "window", id: "focus-3", target: "92", rev: "3", cause: "explicit-command", out: "o-B", ws: "ws-b1",
                cmdSeq: "42", afterShown: null,
            },
            workspaces: [
                { id: "ws-a1", out: "o-A", bind: "wa1", scope: { kind: "output", out: "o-A" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b1", out: "o-B", bind: "wb1", scope: { kind: "output", out: "o-B" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            transfers: [{ op: "op-42", kind: "view", win: "", out: "o-B", ws: "ws-b1", follow: false, held: false, cmdSeq: "42", parent: null }],
        });
        const observed = new Map([
            ["91", observedFact("91", { x: 0, y: 0, w: 100, h: 100 })],
            ["92", { ...observedFact("92", { x: 100, y: 0, w: 100, h: 100 }), nativeWs: "wb1" }],
        ]);
        const workspaceIds = new WorkspaceLifetimeIds();
        workspaceIds.seed(wsA1, "wa1");
        workspaceIds.seed(wsB1, "wb1");
        let unsetCalls = 0;
        const host = {
            ...applyHost({
                windows, focused: "91", scope: [],
                workspaceIds,
                workspaceObjects: { wb1: wsB1 },
                liveView: { out: "o-A", ws: "wa1" },
                primaryOut: "o-A",
                primaryOnly: false,
                liveMembership: (w: WindowLike): { out: string; ws: string } | null => {
                    const ws = w.get_workspace();
                    return ws === null ? null : { out: w.get_monitor() === 0 ? "o-A" : "o-B", ws: workspaceIds.idFor(ws) };
                },
            }),
            unsetInputFocus: (): boolean => { unsetCalls += 1; return true; },
        };
        const applied = applyWorldReply(host, reply, observed, false);
        assert.equal(applied.views.length, 1, "keyboard view dispatched");
        assert.equal(wsB1.withFocusWin, remembered, "remembered window rides the activation");
        assert.equal(remembered.activated, true, "remembered window focused");
        assert.equal(unsetCalls, 0, "named focus target: fence never defocuses");
    });

    it("a keyboard select of the shown workspace on the active display never defocuses", () => {
        // Same-display twin: the standalone view re-activates the
        // shown workspace, and the focused window inside that scope
        // is spared by the fence comparison.
        const manager = new FakeManager(2);
        const wsA1 = manager.workspaces[0] as unknown as FakeWorkspace;
        const focusedWin = new FakeWindow(91, "App", { x: 0, y: 0, width: 100, height: 100 }, wsA1);
        const windows = new Map<string, WindowLike>([["91", focusedWin]]);
        const row = (win: string, ws: string) => ({
            win, out: "o-A", ws, alloc: null, frame: null,
            frame_auth: "untouched" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
            frame_op: "" as const, floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
        });
        const reply = replyShell([row("91", "ws-a1")], {
            rev: "3",
            workspaces: [
                { id: "ws-a1", out: "o-A", bind: "wa1", scope: { kind: "output", out: "o-A" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            transfers: [{ op: "op-42", kind: "view", win: "", out: "o-A", ws: "ws-a1", follow: false, held: false, cmdSeq: "42", parent: null }],
        });
        const observed = new Map([["91", observedFact("91", { x: 0, y: 0, w: 100, h: 100 })]]);
        const workspaceIds = new WorkspaceLifetimeIds();
        workspaceIds.seed(wsA1, "wa1");
        let unsetCalls = 0;
        const host = {
            ...applyHost({
                windows, focused: "91", scope: [],
                workspaceIds,
                workspaceObjects: { wa1: wsA1 },
                liveView: { out: "o-A", ws: "wa1" },
                primaryOut: "o-A",
                primaryOnly: false,
                liveMembership: (w: WindowLike): { out: string; ws: string } | null => {
                    const ws = w.get_workspace();
                    return ws === null ? null : { out: w.get_monitor() === 0 ? "o-A" : "o-B", ws: workspaceIds.idFor(ws) };
                },
            }),
            unsetInputFocus: (): boolean => { unsetCalls += 1; return true; },
        };
        const applied = applyWorldReply(host, reply, observed, false);
        assert.equal(applied.views.length, 1, "same-display view dispatched");
        assert.equal(unsetCalls, 0, "focused window inside the scope is spared");
    });

    it("submits an empty static secondary click on output identity while the bind is absent", () => {
        // Genuinely unbound empty secondary: one live row on o-B with
        // bind "" (observe leaves it unbound), bound rows on the
        // proved primary o-A. The click submits only through the
        // output-identity proof.
        const manager = new FakeManager(2);
        const display = new FakeDisplay(manager, [], null);
        const scope = installFakeGlobal(display, manager);
        const priorSelector = gjsFake.mutterBooleans.get("workspaces-only-on-primary");
        try {
            gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
            const state = createState();
            state.mutterSettings = new Gio.Settings({ schema_id: MUTTER_SCHEMA });
            state.client = { bound: true, awaitingProof: false } as unknown as typeof state.client;
            state.settingsGeneration = 0;
            state.settingsAcceptedGeneration = 0;
            state.captureWakeId = 999;
            state.outputs = [
                { out: "o-A", connector: "A", manufacturer: null, model: null, serial: null, full: null, work: null, scale: null, monitorIndex: 0 },
                { out: "o-B", connector: "B", manufacturer: null, model: null, serial: null, full: null, work: null, scale: null, monitorIndex: 1 },
            ];
            display.get_primary_monitor = (): number => 0;
            publishWorkspaceBindings(state, [
                { id: "ws-a", out: "o-A", bind: "wa0", scope: { kind: "output", out: "o-A" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b", out: "o-B", bind: "", scope: { kind: "output", out: "o-B" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ], 0);
            assert.equal(boundLogicalWorkspaceId(state, "o-B", "ws-b"), null, "empty secondary stays unbound");
            const submit = (out: string, ws: string) => submitPagerWorkspaceSelection(state, {
                op: "select-workspace", out, ws,
                rendererInput: { rev: "3", target: { kind: "workspace", out, ws } },
            });
            assert.equal(submit("o-B", "ws-b"), true, "proved empty static secondary submits");
            // Unproved shapes still refuse at the submit seam.
            gjsFake.mutterBooleans.set("workspaces-only-on-primary", false);
            state.commandQueue = [];
            assert.equal(submit("o-B", "ws-b"), false, "not PrimaryOnly refuses");
            assert.equal(state.commandQueue.length, 0);
            gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
            display.get_primary_monitor = (): number => -1;
            assert.equal(submit("o-B", "ws-b"), false, "no proved primary refuses");
            assert.equal(state.commandQueue.length, 0);
        } finally {
            if (priorSelector === undefined) {
                gjsFake.mutterBooleans.delete("workspaces-only-on-primary");
            } else {
                gjsFake.mutterBooleans.set("workspaces-only-on-primary", priorSelector);
            }
            cleanGlobal(scope);
        }
    });

    it("W11: a direct focus on another output sharing the pending View's native bind defers until the shared view arrives", () => {
        // Real core shape (world_admission_close_stay_tests, host-owned
        // shared roster + all-outputs): SelectWorkspace on o0 mints its
        // View only for o0, but the desired views move on both outputs
        // and o1's logical workspace shares the same native bind. The
        // next report's explicit Focus for the o1 target is scoped to
        // o1 with afterShown null beside that o0-only View transfer;
        // the shared selector switch unhides it, so it must defer
        // unspent exactly like the same-output case.
        const manager = new FakeManager(2);
        const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const survivor = new FakeWindow(51, "App", { x: 0, y: 0, width: 100, height: 100 }, ws0);
        const target = new FakeWindow(52, "App", { x: 100, y: 0, width: 100, height: 100 }, ws1);
        const windows = new Map<string, WindowLike>([["51", survivor], ["52", target]]);
        const row = (win: string, out: string, ws: string) => ({
            win, out, ws, alloc: null, frame: null,
            frame_auth: "untouched" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
            frame_op: "" as const, floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
        });
        const workspaces = [
            { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output" as const, out: "o0" }, order: 0, mode: "tiled" as const, exist: true, hold: "" as const, trailing: false },
            { id: "ws-b", out: "o0", bind: "w1", scope: { kind: "output" as const, out: "o0" }, order: 1, mode: "tiled" as const, exist: true, hold: "" as const, trailing: false },
            { id: "ws-a", out: "o1", bind: "w0", scope: { kind: "output" as const, out: "o1" }, order: 0, mode: "tiled" as const, exist: true, hold: "" as const, trailing: false },
            { id: "ws-b", out: "o1", bind: "w1", scope: { kind: "output" as const, out: "o1" }, order: 1, mode: "tiled" as const, exist: true, hold: "" as const, trailing: false },
        ];
        const reply = replyShell([row("51", "o0", "ws-a"), row("52", "o1", "ws-b")], {
            rev: "3",
            workspaces,
            outputs: [
                { out: "o0", view: "ws-b", mode: "tiled", hold: "" },
                { out: "o1", view: "ws-b", mode: "tiled", hold: "" },
            ],
            focusRequest: { kind: "window", id: "focus-3", target: "52", rev: "3", cause: "explicit-command", out: "o1", ws: "ws-b", cmdSeq: "12", afterShown: null },
            transfers: [{ op: "op-11", kind: "view", win: "", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: "11", parent: null }],
        });
        const observed = new Map([
            ["51", observedFact("51", { x: 0, y: 0, w: 100, h: 100 })],
            ["52", { ...observedFact("52", { x: 100, y: 0, w: 100, h: 100 }), nativeWs: "w1" }],
        ]);
        const liveMembership = (win: WindowLike): { out: string; ws: string } =>
            (win.get_workspace() as unknown as FakeWorkspace | null)?.idx === 1
                ? { out: "o1", ws: "w1" }
                : { out: "o0", ws: "w0" };
        const hostPending = applyHost({
            windows, focused: "51", scope: [],
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w0" },
            liveMembership,
        });
        const pending = applyWorldReply(hostPending, reply, observed, false);
        assert.equal(target.activated, false);
        assert.equal(pending.focusFeedback, null);
        assert.equal(pending.views.length, 1);
        assert.equal(pending.views[0]?.op, "op-11");
        assert.equal(ws1.activatedAt, 42);
        // Retired-View arrival: transfers empty, desired views already
        // on both outputs, shared live view now w1 - the retained
        // cross-output request spends through the ordinary gates.
        const hostArrived = applyHost({
            windows, focused: "51", scope: [],
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w1" },
            liveMembership,
        });
        const arrivedReply = replyShell([row("51", "o0", "ws-a"), row("52", "o1", "ws-b")], {
            rev: "5",
            workspaces,
            outputs: [
                { out: "o0", view: "ws-b", mode: "tiled", hold: "" },
                { out: "o1", view: "ws-b", mode: "tiled", hold: "" },
            ],
            focusRequest: { kind: "window", id: "focus-3", target: "52", rev: "3", cause: "explicit-command", out: "o1", ws: "ws-b", cmdSeq: "12", afterShown: null },
        });
        const arrived = applyWorldReply(hostArrived, arrivedReply, observed, false);
        assert.equal(target.activated, true);
        assert.equal(arrived.focusFeedback?.id, "focus-3");
        assert.equal(arrived.focusFeedback?.disposition.kind, "called");
    });

    it("hover focus is superseded without activate when the FFC lane is unproved, siblings still actuate", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(37, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["37", win]]);
        const reply = replyShell([{
            win: "37", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }], {
            focusRequest: { kind: "window", id: "fx-hover", target: "37", rev: "1", cause: "focus-follows-cursor", out: "o0", ws: "ws-a", cmdSeq: null, afterShown: null },
        });
        // No proved-lane host fact at all: unproved fails closed.
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["37", observedFact("37", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(win.activated, false);
        assert.equal(outcome.focusFeedback?.id, "fx-hover");
        assert.equal(outcome.focusFeedback?.disposition.kind, "not-called");
        if (outcome.focusFeedback?.disposition.kind === "not-called") {
            assert.equal(outcome.focusFeedback.disposition.reason, "focus-superseded");
        }
        // The sibling frame actuation in the same reply is not
        // suppressed by the fenced hover terminal.
        assert.equal(win.moveCalls.length, 1);
        assert.equal(outcome.frames.length, 1);
    });

    it("hover focus activates only on a proved lane; a throwing proved read fences", () => {
        const manager = new FakeManager(1);
        const provedWin = new FakeWindow(38, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const provedWindows = new Map<string, WindowLike>([["38", provedWin]]);
        const provedReply = replyShell([{
            win: "38", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }], {
            focusRequest: { kind: "window", id: "fx-proved", target: "38", rev: "1", cause: "focus-follows-cursor", out: "o0", ws: "ws-a", cmdSeq: null, afterShown: null },
        });
        const provedOutcome = applyWorldReply(applyHost({
            windows: provedWindows, focused: null, scope: [], liveView: { out: "o0", ws: "w0" },
            focusFollowsCursorProved: (): boolean => true,
        }), provedReply, new Map([["38", observedFact("38", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(provedWin.activated, true);
        assert.equal(provedOutcome.focusFeedback?.disposition.kind, "called");

        const throwingWin = new FakeWindow(39, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const throwingWindows = new Map<string, WindowLike>([["39", throwingWin]]);
        const throwingReply = replyShell([{
            win: "39", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }], {
            focusRequest: { kind: "window", id: "fx-throw", target: "39", rev: "1", cause: "focus-follows-cursor", out: "o0", ws: "ws-a", cmdSeq: null, afterShown: null },
        });
        const throwingOutcome = applyWorldReply(applyHost({
            windows: throwingWindows, focused: null, scope: [],
            focusFollowsCursorProved: (): boolean => { throw new Error("proved read unreadable"); },
        }), throwingReply, new Map([["39", observedFact("39", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(throwingWin.activated, false);
        if (throwingOutcome.focusFeedback?.disposition.kind === "not-called") {
            assert.equal(throwingOutcome.focusFeedback.disposition.reason, "focus-superseded");
        } else {
            assert.fail("throwing proved read must fence not-called");
        }

        // Explicit commands never consult the hover lane.
        const explicitWin = new FakeWindow(40, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const explicitWindows = new Map<string, WindowLike>([["40", explicitWin]]);
        const explicitReply = replyShell([{
            win: "40", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }], {
            focusRequest: { kind: "window", id: "fx-explicit", target: "40", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "7", afterShown: null },
        });
        const explicitOutcome = applyWorldReply(applyHost({
            windows: explicitWindows, focused: null, scope: [], liveView: { out: "o0", ws: "w0" },
            focusFollowsCursorProved: (): boolean => false,
        }), explicitReply, new Map([["40", observedFact("40", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(explicitWin.activated, true);
        assert.equal(explicitOutcome.focusFeedback?.disposition.kind, "called");
    });

    it("member already-at-target spends without a native move", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(34, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["34", win]]);
        const observed = new Map([["34", {
            win: "34", out: "o0", rect: { x: 0, y: 0, w: 100, h: 100 }, nativeWs: "w0",
            minimized: false, hidden: false, fullScreen: false, maximized: false, maximizeFlags: 0,
            alwaysOnAllWorkspaces: false, above: false, below: null, fullScreenable: true,
            modal: false, transient: false, transientFor: null, resizable: null,
            hints: { minW: null, minH: null, maxW: null, maxH: null },
            title: "t", appId: "App", windowType: "normal", wantsInput: true,
        }]]);
        const reply = replyShell([], {
            transfers: [{ op: "op-1", kind: "window", win: "34", out: "o0", ws: "ws-a", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, observed, false);
        assert.equal(outcome.members.length, 1);
        assert.equal(outcome.members[0]?.disposition.kind, "already-at-target");
    });
    it("refuses a member whose live workspace is not the target, without a native call", () => {
        const manager = new FakeManager(2);
        const win = new FakeWindow(36, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["36", win]]);
        const reply = replyShell([], {
            transfers: [{ op: "op-2", kind: "window", win: "36", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["36", observedFact("36", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(outcome.members.length, 1);
        const member = outcome.members[0];
        assert.equal(member?.disposition.kind, "refused-before-call");
        if (member?.disposition.kind === "refused-before-call") {
            assert.equal(member.pre, null);
            assert.deepEqual(member.post, { kind: "native", out: "o0", ws: "w0" });
        }
    });

    it("member called moves the window to the resolved target workspace", () => {
        const manager = new FakeManager(2);
        const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const win = new FakeWindow(36, "App", { x: 0, y: 0, width: 100, height: 100 }, ws0);
        const windows = new Map<string, WindowLike>([["36", win]]);
        const reply = replyShell([], {
            transfers: [{ op: "op-2", kind: "window", win: "36", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows, focused: null, scope: [],
            workspaceObjects: { w1: ws1 },
        }), reply, new Map([["36", observedFact("36", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(outcome.members.length, 1);
        const member = outcome.members[0];
        assert.deepEqual(member?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(member?.pre, { kind: "native", out: "o0", ws: "w0" });
        assert.deepEqual(member?.post, { kind: "native", out: "o0", ws: "w1" });
        assert.equal(win.workspace, ws1);
        assert.deepEqual(win.monitorCalls, []);
        assert.deepEqual(win.workspaceCalls, [ws1]);
    });

    it("member called crosses to the target monitor before homing", () => {
        const manager = new FakeManager(2);
        const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const win = new FakeWindow(36, "App", { x: 0, y: 0, width: 100, height: 100 }, ws0);
        const windows = new Map<string, WindowLike>([["36", win]]);
        const reply = replyShell([], {
            workspaces: [
                { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b", out: "o1", bind: "w1", scope: { kind: "output", out: "o1" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            transfers: [{ op: "op-3", kind: "window", win: "36", out: "o1", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows, focused: null, scope: [],
            workspaceObjects: { w1: ws1 },
            monitorIndexByOut: { o1: 1 },
        }), reply, new Map([["36", observedFact("36", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(win.monitorCalls, [1]);
        assert.deepEqual(win.workspaceCalls, [ws1]);
    });

    it("view activates the resolved workspace and records pre/post/base", () => {
        const manager = new FakeManager(2);
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const reply = replyShell([], {
            transfers: [{ op: "op-v1", kind: "view", win: "", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows: new Map(), focused: null, scope: [],
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w0" },
        }), reply, new Map(), false);
        assert.equal(outcome.views.length, 1);
        const view = outcome.views[0];
        assert.equal(view?.op, "op-v1");
        assert.deepEqual(view?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(view?.pre, { kind: "native", out: "o0", ws: "w0" });
        assert.deepEqual(view?.base, { kind: "native", out: "o0", ws: "w0" });
        assert.equal(ws1.activatedAt, 42);
    });

    it("view holds silently on a static secondary under primary-only", () => {
        const manager = new FakeManager(2);
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const reply = replyShell([], {
            transfers: [{ op: "op-v2", kind: "view", win: "", out: "o1", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows: new Map(), focused: null, scope: [],
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w0" },
            primaryOnly: true, primaryOut: "o0",
        }), reply, new Map(), false);
        assert.equal(outcome.views.length, 0);
        assert.equal(ws1.activatedAt, null);
    });

    it("view holds when the primary output is unproved under primary-only", () => {
        const manager = new FakeManager(2);
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const reply = replyShell([], {
            transfers: [{ op: "op-v3", kind: "view", win: "", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows: new Map(), focused: null, scope: [],
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w0" },
            primaryOnly: true, primaryOut: null,
        }), reply, new Map(), false);
        assert.equal(outcome.views.length, 0);
        assert.equal(ws1.activatedAt, null);
    });

    it("view defers under overview like every other write", () => {
        const manager = new FakeManager(2);
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const reply = replyShell([], {
            transfers: [{ op: "op-v4", kind: "view", win: "", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows: new Map(), focused: null, scope: [], overview: true,
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w0" },
        }), reply, new Map(), false);
        assert.equal(outcome.deferredOverview, true);
        assert.equal(outcome.views.length, 0);
        assert.equal(ws1.activatedAt, null);
    });

    it("gaming fence: frame write vetoes on unreadable live fullscreen", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(41, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["41", win]]);
        const reply = replyShell([{
            win: "41", out: "o0", ws: "ws-a", alloc: null, frame: [10, 10, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }]);
        const outcome = applyWorldReply(applyHost({
            windows, focused: null, scope: [], liveFullscreen: () => null,
        }), reply, new Map([["41", observedFact("41", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(outcome.frames.length, 0);
        assert.equal(win.moveCalls.length, 0);
    });

    it("gaming fence: maximized setter never touches a live fullscreen window", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(42, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        win.fullscreen = true;
        const windows = new Map<string, WindowLike>([["42", win]]);
        const reply = replyShell([{
            win: "42", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const,
            state: [{ property: "maximized", value: true, auth: "controlled", reason: "", cmdSeq: null }],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["42", observedFact("42", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(outcome.states.length, 0);
        assert.equal(win.maximizedH, false);
    });

    it("gaming fence: maximized setter vetoed on observed fullscreen though live exited", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(42, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["42", win]]);
        const reply = replyShell([{
            win: "42", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const,
            state: [{ property: "maximized", value: true, auth: "controlled", reason: "", cmdSeq: null }],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["42", observedFact("42", { x: 0, y: 0, w: 100, h: 100 }, true)]]), false);
        assert.equal(outcome.states.length, 0);
        assert.equal(win.maximizedH, false);
    });

    it("sticky setter holds on a fresh null read after observed-known (drift)", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(42, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["42", win]]);
        for (const value of [true, false]) {
            const reply = replyShell([{
                win: "42", out: "o0", ws: "ws-a", alloc: null, frame: null,
                frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
                frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
                visibility: null, visibility_auth: "untouched", visibility_hold: "" as const,
                state: [{ property: "sticky", value, auth: "controlled", reason: "", cmdSeq: null }],
            }]);
            // Observed sticky is known (false); the fresh read now
            // returns null (nativesticky ambiguity after drift), so
            // neither stick nor unstick may run and no receipt rows.
            const outcome = applyWorldReply(applyHost({
                windows, focused: null, scope: [], liveSticky: () => null,
            }), reply, new Map([["42", observedFact("42", { x: 0, y: 0, w: 100, h: 100 })]]), false);
            assert.equal(outcome.states.length, 0);
            assert.equal(win.stickCalls, 0);
        }
    });

    it("sticky already at target still calls the setter and receipts (externally unpinned toggle-off, retained pin reacquire)", () => {
        // User sequence: OmniTiler pin settles, GNOME native
        // move-to-workspace unsticks, then the toggle-off target
        // (false) is already live. Skipping the setter would emit
        // no receipt (state attempts are called-only), so the core
        // binding never settles and every later toggle re-mints the
        // same dead target. The setter must really run and receipt
        // honestly; the mirror case is a retained pin reacquired
        // after restart/lock-resume where the pin already reads true.
        for (const value of [false, true]) {
            const manager = new FakeManager(1);
            const win = new FakeWindow(42, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
            const windows = new Map<string, WindowLike>([["42", win]]);
            const reply = replyShell([{
                win: "42", out: "o0", ws: "ws-a", alloc: null, frame: [0, 0, 200, 200],
                frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
                frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
                visibility: null, visibility_auth: "untouched", visibility_hold: "" as const,
                state: [{ property: "sticky", value, auth: "controlled", reason: "", cmdSeq: null }],
            }]);
            const outcome = applyWorldReply(applyHost({
                windows, focused: null, scope: [], liveSticky: () => value,
            }), reply, new Map([["42", observedFact("42", { x: 0, y: 0, w: 100, h: 100 })]]), false);
            assert.equal(outcome.states.length, 1);
            // The redundant receipt changed no membership, so it
            // must not void this row's frame permission.
            assert.equal(outcome.frames.length, 1);
            assert.deepEqual(outcome.states[0]?.disposition, { kind: "called", setter: "accepted" });
            assert.equal(outcome.states[0]?.pre, value);
            assert.equal(outcome.states[0]?.post, value);
            assert.equal(win.stickCalls, value ? 1 : -1);
        }
    });

    it("sticky fence: repeated Controlled (value, cmdSeq incl null) skips before setter; Held/Untouched retain, dropped property retires", () => {
        // Latest-per-window fence keyed on (value, cmdSeq), null
        // included: a duplicate Controlled republication never
        // re-calls. The fence survives intervening Held/Untouched
        // sticky entries (property still published) and retires
        // only when an authoritative row drops the sticky entry,
        // so a genuinely new episode (e.g. commandless reacquire
        // after settlement) calls and receipts again.
        const manager = new FakeManager(1);
        const win = new FakeWindow(42, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["42", win]]);
        const observed = new Map([["42", observedFact("42", { x: 0, y: 0, w: 100, h: 100 })]]);
        const stateReply = (state: WorldReply["windows"][number]["state"]) => replyShell([{
            win: "42", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const,
            state,
        }]);
        const stickyReply = (cmdSeq: string | null) => stateReply([
            { property: "sticky", value: true, auth: "controlled", reason: "", cmdSeq },
        ]);
        const host = applyHost({ windows, focused: null, scope: [], liveSticky: () => true });
        const first = applyWorldReply(host, stickyReply("7"), observed, false);
        assert.equal(first.states.length, 1);
        assert.equal(win.stickCalls, 1);
        const dup = applyWorldReply(host, stickyReply("7"), observed, false);
        assert.equal(dup.states.length, 0, "duplicate explicit republication re-called stick()");
        assert.equal(win.stickCalls, 1);
        const reauthorized = applyWorldReply(host, stickyReply("8"), observed, false);
        assert.equal(reauthorized.states.length, 1, "new explicit command was fenced by the stale latest entry");
        assert.equal(win.stickCalls, 2);
        const commandless = applyWorldReply(host, stickyReply(null), observed, false);
        assert.equal(commandless.states.length, 1, "commandless equality call was fenced");
        assert.equal(win.stickCalls, 3);
        const commandlessDup = applyWorldReply(host, stickyReply(null), observed, false);
        assert.equal(commandlessDup.states.length, 0, "duplicate commandless republication re-called stick()");
        assert.equal(win.stickCalls, 3);
        // Held then Untouched sticky presence retains the fence.
        applyWorldReply(host, stateReply([
            { property: "sticky", value: true, auth: "hold", reason: "unreadable", cmdSeq: null },
        ]), observed, false);
        const afterHeld = applyWorldReply(host, stickyReply(null), observed, false);
        assert.equal(afterHeld.states.length, 0, "Held sticky entry retired the fence");
        applyWorldReply(host, stateReply([
            { property: "sticky", value: true, auth: "untouched", reason: "", cmdSeq: null },
        ]), observed, false);
        const afterUntouched = applyWorldReply(host, stickyReply(null), observed, false);
        assert.equal(afterUntouched.states.length, 0, "Untouched sticky entry retired the fence");
        assert.equal(win.stickCalls, 3);
        // Property dropped from the authoritative row: new episode.
        applyWorldReply(host, stateReply([]), observed, false);
        const newEpisode = applyWorldReply(host, stickyReply(null), observed, false);
        assert.equal(newEpisode.states.length, 1, "commandless republication after property drop stayed fenced");
        assert.equal(win.stickCalls, 4);
    });

    it("sticky fence: failed/unchanged setter duplicate is fenced; property drop allows refusal recovery", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(42, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["42", win]]);
        const observed = new Map([["42", observedFact("42", { x: 0, y: 0, w: 100, h: 100 })]]);
        const stateReply = (state: WorldReply["windows"][number]["state"]) => replyShell([{
            win: "42", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const,
            state,
        }]);
        const stickyReply = (cmdSeq: string | null) => stateReply([
            { property: "sticky", value: true, auth: "controlled", reason: "", cmdSeq },
        ]);
        // Live sticky never reaches the target: the setter runs but
        // changes nothing, so equality never holds to fence on.
        const host = applyHost({ windows, focused: null, scope: [], liveSticky: () => false });
        const first = applyWorldReply(host, stickyReply("9"), observed, false);
        assert.equal(first.states.length, 1);
        assert.equal(win.stickCalls, 1);
        const dup = applyWorldReply(host, stickyReply("9"), observed, false);
        assert.equal(dup.states.length, 0, "duplicate after unchanged setter re-called stick()");
        assert.equal(win.stickCalls, 1);
        // Recovery is a new episode: core drops the property, then
        // republishes the same (value, cmdSeq) Controlled target.
        applyWorldReply(host, stateReply([]), observed, false);
        const recovered = applyWorldReply(host, stickyReply("9"), observed, false);
        assert.equal(recovered.states.length, 1, "republication after property drop stayed fenced");
        assert.equal(win.stickCalls, 2);
    });

    it("sticky fence: throwing setter duplicate is fenced; property drop allows retry", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(42, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["42", win]]);
        const observed = new Map([["42", observedFact("42", { x: 0, y: 0, w: 100, h: 100 })]]);
        const stateReply = (state: WorldReply["windows"][number]["state"]) => replyShell([{
            win: "42", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const,
            state,
        }]);
        const stickyReply = () => stateReply([
            { property: "sticky", value: true, auth: "controlled", reason: "", cmdSeq: null },
        ]);
        let shouldThrow = true;
        win.stick = (): void => {
            win.stickCalls += 1;
            if (shouldThrow) {
                throw new Error("stick boom");
            }
        };
        const host = applyHost({ windows, focused: null, scope: [], liveSticky: () => false });
        const first = applyWorldReply(host, stickyReply(), observed, false);
        assert.equal(first.states.length, 1);
        assert.deepEqual(first.states[0]?.disposition, { kind: "called", setter: "threw" });
        assert.equal(win.stickCalls, 1);
        const dup = applyWorldReply(host, stickyReply(), observed, false);
        assert.equal(dup.states.length, 0, "duplicate after throwing setter re-called stick()");
        assert.equal(win.stickCalls, 1);
        shouldThrow = false;
        applyWorldReply(host, stateReply([]), observed, false);
        const recovered = applyWorldReply(host, stickyReply(), observed, false);
        assert.equal(recovered.states.length, 1, "republication after property drop stayed fenced");
        assert.deepEqual(recovered.states[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.equal(win.stickCalls, 2);
    });

    it("gaming fence: core-authorised fullscreen clear remains possible", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(42, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        win.fullscreen = true;
        const windows = new Map<string, WindowLike>([["42", win]]);
        const reply = replyShell([{
            win: "42", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const,
            state: [{ property: "fullscreen", value: false, auth: "controlled", reason: "", cmdSeq: null }],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["42", observedFact("42", { x: 0, y: 0, w: 100, h: 100 }, true)]]), false);
        assert.equal(outcome.states.length, 1);
        assert.equal(win.fullscreen, false);
    });

    it("gaming fence: automatic focus vetoed on known fullscreen, explicit command allowed", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(43, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        win.fullscreen = true;
        const windows = new Map<string, WindowLike>([["43", win]]);
        const row: WorldReply["windows"][number] = {
            win: "43", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        };
        const observed = new Map([["43", observedFact("43", { x: 0, y: 0, w: 100, h: 100 }, true)]]);
        const auto = replyShell([row], {
            focusRequest: { kind: "window", id: "fx-g1", target: "43", rev: "1", cause: "automatic-admission", out: "o0", ws: "ws-a", cmdSeq: null, afterShown: null },
        });
        const autoOutcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), auto, observed, false);
        assert.deepEqual(autoOutcome.focusFeedback?.disposition, { kind: "not-called", reason: "focus-fullscreen" });
        assert.equal(win.activated, false);
        const explicit = replyShell([row], {
            focusRequest: { kind: "window", id: "fx-g2", target: "43", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1", afterShown: null },
        });
        const explicitOutcome = applyWorldReply(applyHost({ windows, focused: null, scope: [], liveView: { out: "o0", ws: "w0" } }), explicit, observed, false);
        assert.equal(explicitOutcome.focusFeedback?.disposition.kind, "called");
        assert.equal(win.activated, true);
    });

    it("gaming fence: focus vetoed on unknown fullscreen for every cause", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(43, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["43", win]]);
        const row: WorldReply["windows"][number] = {
            win: "43", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        };
        const observed = new Map([["43", observedFact("43", { x: 0, y: 0, w: 100, h: 100 })]]);
        for (const cause of ["automatic-admission", "explicit-command"] as const) {
            win.activated = false;
            const reply = replyShell([row], {
                focusRequest: { kind: "window", id: "fx-g3", target: "43", rev: "1", cause, out: "o0", ws: "ws-a", cmdSeq: cause === "explicit-command" ? "1" : null, afterShown: null },
            });
            const outcome = applyWorldReply(applyHost({
                windows, focused: null, scope: [], liveFullscreen: () => null,
            }), reply, observed, false);
            assert.deepEqual(outcome.focusFeedback?.disposition, { kind: "not-called", reason: "focus-fullscreen" }, cause);
            assert.equal(win.activated, false, cause);
        }
    });

    it("gaming carry: member rejects unreadable fullscreen after the report", () => {
        const manager = new FakeManager(2);
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const win = new FakeWindow(44, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["44", win]]);
        const reply = replyShell([], {
            transfers: [{ op: "op-g1", kind: "window", win: "44", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows, focused: null, scope: [],
            workspaceObjects: { w1: ws1 }, liveFullscreen: () => null,
        }), reply, new Map([["44", observedFact("44", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(outcome.members[0]?.disposition.kind, "refused-before-call");
        assert.deepEqual(win.workspaceCalls, []);
    });

    it("gaming carry: member rejects a new fullscreen transition", () => {
        const manager = new FakeManager(2);
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const win = new FakeWindow(44, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        win.fullscreen = true;
        const windows = new Map<string, WindowLike>([["44", win]]);
        const reply = replyShell([], {
            transfers: [{ op: "op-g2", kind: "window", win: "44", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows, focused: null, scope: [], workspaceObjects: { w1: ws1 },
        }), reply, new Map([["44", observedFact("44", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(outcome.members[0]?.disposition.kind, "refused-before-call");
        assert.deepEqual(win.workspaceCalls, []);
    });

    it("gaming carry: unchanged known fullscreen-to-fullscreen carry proceeds", () => {
        const manager = new FakeManager(2);
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const win = new FakeWindow(44, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        win.fullscreen = true;
        const windows = new Map<string, WindowLike>([["44", win]]);
        const reply = replyShell([], {
            transfers: [{ op: "op-g3", kind: "window", win: "44", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows, focused: null, scope: [], workspaceObjects: { w1: ws1 },
        }), reply, new Map([["44", observedFact("44", { x: 0, y: 0, w: 100, h: 100 }, true)]]), false);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(win.workspaceCalls, [ws1]);
    });

    it("creation: positive append records the causal receipt", () => {
        let roster = ["w0"];
        const ws1 = new FakeWorkspace(1);
        let calls = 0;
        const reply = replyShell([], {
            workspaces: [
                { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-c", out: "o0", bind: "", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            nativeCreations: [{ op: "op-c1", ws: "ws-c", out: "o0" }],
        });
        const outcome = applyWorldReply(applyHost({
            windows: new Map(), focused: null, scope: [],
            rosterNativeIds: (): string[] | null => roster,
            createWorkspace: (): WorkspaceLike | null => {
                calls += 1;
                roster = ["w0", "w1"];
                return ws1;
            },
        }), reply, new Map(), false);
        assert.equal(calls, 1);
        assert.deepEqual(outcome.creations, [{
            op: "op-c1", ws: "ws-c", out: "o0", setter: "accepted",
            before: ["w0"], after: ["w0", "w1"], created: "w1", attemptMs: "100",
        }]);
    });

    it("creation vetoes: dynamic roster, incomplete inventory, spent op, stale backing", () => {
        const wsRow = (bind: string, exist = true): WorldReply["workspaces"][number] => ({
            id: "ws-c", out: "o0", bind, scope: { kind: "output", out: "o0" } as const,
            order: 1, mode: "tiled" as const, exist, hold: "", trailing: false,
        });
        const cases: Array<{ name: string; bind: string; exist?: boolean; host: Partial<Parameters<typeof applyHost>[0]> }> = [
            { name: "dynamic", bind: "", host: { dynamic: true } },
            { name: "incomplete", bind: "", host: { complete: false } },
            { name: "spent", bind: "", host: { spentCreationOps: ["op-c1"] } },
            { name: "backed", bind: "w1", host: {} },
            { name: "removal-row", bind: "", exist: false, host: {} },
        ];
        for (const c of cases) {
            let calls = 0;
            const reply = replyShell([], {
                workspaces: [wsRow(c.bind, c.exist)],
                nativeCreations: [{ op: "op-c1", ws: "ws-c", out: "o0" }],
            });
            const outcome = applyWorldReply(applyHost({
                windows: new Map(), focused: null, scope: [],
                rosterNativeIds: (): string[] | null => ["w0"],
                createWorkspace: (): WorkspaceLike | null => {
                    calls += 1;
                    return new FakeWorkspace(1);
                },
                ...c.host,
            }), reply, new Map(), false);
            assert.equal(calls, 0, c.name);
            assert.deepEqual(outcome.creations, [], c.name);
            assert.deepEqual(outcome.deferredCreations, [], c.name);
        }
    });

    it("creation vetoes a non-primary target when the selector read is unreadable", () => {
        // A creation desire onto a non-primary output under an
        // unreadable (null) selector vetoes statically: the
        // restrictive primary-only reading never appends a workspace
        // onto an output whose authority is unproved.
        let calls = 0;
        const reply = replyShell([], {
            outputs: [
                { out: "o0", view: "ws-a", mode: "tiled", hold: "" },
                { out: "o1", view: "", mode: "tiled", hold: "" },
            ],
            workspaces: [
                { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-c", out: "o1", bind: "", scope: { kind: "output", out: "o1" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            nativeCreations: [{ op: "op-c1", ws: "ws-c", out: "o1" }],
        });
        const readable = applyHost({
            windows: new Map(), focused: null, scope: [],
            primaryOut: "o0",
            monitorIndexByOut: { o0: 0, o1: 1 },
            rosterNativeIds: (): string[] | null => ["w0"],
            createWorkspace: (): WorkspaceLike | null => {
                calls += 1;
                return new FakeWorkspace(1);
            },
        });
        // Control: the applyHost default reads the selector as
        // false (all-outputs), so the append proceeds.
        const control = applyWorldReply(readable, reply, new Map(), false);
        assert.equal(calls, 1);
        assert.equal(control.creations.length, 1);
        calls = 0;
        // The veto fires on exactly the unreadable read.
        const host = {
            ...applyHost({
                windows: new Map(), focused: null, scope: [],
                primaryOut: "o0",
                monitorIndexByOut: { o0: 0, o1: 1 },
                rosterNativeIds: (): string[] | null => ["w0"],
                createWorkspace: (): WorkspaceLike | null => {
                    calls += 1;
                    return new FakeWorkspace(1);
                },
            }),
            workspacesOnlyOnPrimary: (): boolean | null => null,
        };
        const vetoed = applyWorldReply(host, reply, new Map(), false);
        assert.equal(calls, 0);
        assert.deepEqual(vetoed.creations, []);
    });

    // Creation-spend and refused-view retirement, driven through
    // the real enable/capture/apply/delivery loop (bootToCreation
    // + acceptCapture) rather than hand-seeded state: the spend
    // fences and receipt lanes are produced by apply, delivered by
    // the next capture's report, and retired by the bound reply.
    async function wakeCapture(): Promise<void> {
        const wait = pendingPlannerBody("WaitWorldWake");
        assert.equal(__completeNextPlannerCall(JSON.stringify({ v: 4, outcome: "wake", gen: wait["gen"], cursor: "9" }), "WaitWorldWake"), true);
        await flushMicrotasks();
        __flushGlue();
        await flushMicrotasks();
    }
    async function ensureCapture(): Promise<void> {
        if (!gjsFake.plannerCalls.some((call) => !call.completed && call.method === "DescribeWorld")) {
            await wakeCapture();
        }
    }
    function bootRetirementRig(workspaceCount = 1): {
        manager: FakeManager;
        display: FakeDisplay;
        scope: Record<string, unknown>;
        ext: OmnitilerExtension;
        state: () => RuntimeState;
    } {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(workspaceCount);
        const win = new FakeWindow(82, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        return { manager, display, scope, ext, state: () => (ext as unknown as { _state: RuntimeState })._state };
    }
    const creationGone = { nativeCreations: [], outputs: [{ out: "o0", view: "ws-a", mode: "tiled", hold: "" }] } satisfies Partial<WorldReply>;
    const creationHeld = { nativeCreations: [], outputs: [{ out: "o0", view: "ws-a", mode: "tiled", hold: "unreadable" }] } satisfies Partial<WorldReply>;

    it("creation spend survives delivery while the desire is still published (real capture loop)", async () => {
        const { manager, scope, ext, state } = bootRetirementRig();
        try {
            await bootToCreation(ext);
            await acceptCapture(creationReply());
            assert.equal(manager.appendCalls.length, 1, "creation executed once");
            assert.equal(state().creationSpent.has("op-c1"), true);
            assert.deepEqual(state().retained.creations.map((row) => row.op), ["op-c1"]);
            const next = pendingPlannerBody("DescribeWorld");
            const report = next.report as { creationAttempts?: Array<{ op?: unknown }> };
            assert.deepEqual(report.creationAttempts?.map((row) => row.op), ["op-c1"], "receipt rides the next report");
            await acceptCapture(creationReply());
            assert.deepEqual(state().retained.creations, [], "delivered receipt retires");
            assert.equal(state().creationSpent.has("op-c1"), true, "desire still published retains the spend");
            assert.equal(manager.appendCalls.length, 1, "no second native creation on redelivery");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("creation spend retires on delivery when the desire is already gone (real capture loop)", async () => {
        const { scope, ext, state } = bootRetirementRig();
        try {
            await bootToCreation(ext);
            await acceptCapture(creationReply());
            assert.equal(state().creationSpent.has("op-c1"), true);
            await acceptCapture(creationGone);
            assert.deepEqual(state().retained.creations, [], "delivered receipt retires");
            assert.equal(state().creationSpent.has("op-c1"), false, "bound, unpublished spend retires on delivery");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("creation spend retires only on the later accepted clean reply that ends the desire (real capture loop)", async () => {
        const { display, scope, ext, state } = bootRetirementRig();
        try {
            await bootToCreation(ext);
            await acceptCapture(creationReply());
            await acceptCapture(creationReply());
            assert.equal(state().creationSpent.has("op-c1"), true, "still-published delivery retains the spend");
            await wakeCapture();
            await acceptCapture(creationHeld);
            assert.equal(state().creationSpent.has("op-c1"), true, "held output hides creations: absence unproved");
            await wakeCapture();
            // A native event lands during this flight, advancing the
            // client's floor past the sent watermark: the reply is
            // stale at receive and must scan-retire nothing.
            display.fire("notify::focus-window");
            await acceptCapture(creationGone);
            assert.equal(state().creationSpent.has("op-c1"), true, "stale reply never scan-retires");
            await acceptCapture(creationGone);
            assert.equal(state().creationSpent.has("op-c1"), false, "covering accepted clean reply retires the spend with no new receipt");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("deferred creation receipt completes on the next capture and its spend retires on delivery (real capture loop)", async () => {
        const { manager, scope, ext, state } = bootRetirementRig();
        try {
            const append = manager.append_new_workspace.bind(manager);
            manager.append_new_workspace = (activate: boolean, timestamp: number): WorkspaceLike => {
                const ws = append(activate, timestamp);
                manager.throwOnRosterRead = true;
                return ws;
            };
            await bootToCreation(ext);
            await acceptCapture(creationReply());
            assert.deepEqual(state().pendingCreations.map((row) => row.op), ["op-c1"], "unreadable post-call roster defers the receipt");
            assert.deepEqual(state().retained.creations, []);
            assert.equal(state().creationSpent.has("op-c1"), true);
            manager.throwOnRosterRead = false;
            await wakeCapture();
            const next = pendingPlannerBody("DescribeWorld");
            const report = next.report as { creationAttempts?: Array<{ op?: unknown; created?: unknown }> };
            assert.deepEqual(report.creationAttempts?.map((row) => row.op), ["op-c1"], "completed receipt rides the next report");
            await acceptCapture(creationGone);
            assert.deepEqual(state().pendingCreations, []);
            assert.deepEqual(state().retained.creations, [], "delivered receipt retires");
            assert.equal(state().creationSpent.has("op-c1"), false, "spend retires once the deferred receipt is delivered and the desire is gone");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("refused view spends die on delivery while threw and accepted spends stay unproven (real capture loop)", async () => {
        const { manager, scope, ext, state } = bootRetirementRig(2);
        try {
            const wsA2 = manager.workspaces[1] as FakeWorkspace;
            const viewReply = (op: string): Partial<WorldReply> => ({
                workspaces: [
                    { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                    { id: "ws-a2", out: "o0", bind: "w1", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                transfers: [{ op, kind: "view", win: "", out: "o0", ws: "ws-a2", follow: false, held: false, cmdSeq: null, parent: null }],
            });
            await bootToCreation(ext);
            // Refused: no activate setter is the definite refusal.
            Object.assign(wsA2, { activate: undefined });
            await acceptCapture(viewReply("op-v-refused"));
            assert.deepEqual(state().retained.views.map((row) => row.op), ["op-v-refused"]);
            assert.equal(state().viewUnproven.has("op-v-refused"), true, "dispatch arms the unproven fence");
            await ensureCapture();
            await acceptCapture({ transfers: [] } satisfies Partial<WorldReply>);
            assert.deepEqual(state().retained.views, [], "delivered view row retires");
            assert.equal(state().viewUnproven.has("op-v-refused"), false, "refused delivery is a death proof");
            // Threw: outcome unknown, retained core-side.
            wsA2.activate = (): void => { throw new Error("fake activate threw"); };
            await ensureCapture();
            await acceptCapture(viewReply("op-v-threw"));
            assert.equal(state().viewUnproven.has("op-v-threw"), true);
            await ensureCapture();
            await acceptCapture({ transfers: [] } satisfies Partial<WorldReply>);
            assert.equal(state().viewUnproven.has("op-v-threw"), true, "threw outcome unknown: no death proof");
            // Accepted but unlanded: setter returns, view stays put.
            wsA2.activate = (): void => undefined;
            await ensureCapture();
            await acceptCapture(viewReply("op-v-acc"));
            assert.equal(state().viewUnproven.has("op-v-acc"), true);
            await ensureCapture();
            await acceptCapture({ transfers: [] } satisfies Partial<WorldReply>);
            assert.equal(state().viewUnproven.has("op-v-acc"), true, "accepted may still land late");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("removal: positive retire of an unoccupied exist:false workspace", () => {
        const ws1 = new FakeWorkspace(1);
        const removed: WorkspaceLike[] = [];
        const reply = replyShell([], {
            workspaces: [
                { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b", out: "o0", bind: "w1", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: false, hold: "", trailing: false },
            ],
        });
        applyWorldReply(applyHost({
            windows: new Map(), focused: null, scope: [],
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w0" },
            rosterNativeIds: (): string[] | null => ["w0", "w1"],
            removeWorkspace: (ws: WorkspaceLike): boolean => {
                removed.push(ws);
                return true;
            },
        }), reply, new Map(), false);
        assert.deepEqual(removed, [ws1]);
    });

    it("removal vetoes: occupied, dynamic, active, held", () => {
        const mkReply = (hold: WorldReply["workspaces"][number]["hold"]) => replyShell([], {
            workspaces: [
                { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b", out: "o0", bind: "w1", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: false, hold, trailing: false },
            ],
        });
        const cases: Array<{ name: string; hold: WorldReply["workspaces"][number]["hold"]; occupied: boolean; host: Partial<Parameters<typeof applyHost>[0]> }> = [
            { name: "occupied", hold: "", occupied: true, host: {} },
            { name: "dynamic", hold: "", occupied: false, host: { dynamic: true } },
            { name: "active", hold: "", occupied: false, host: { liveView: { out: "o0", ws: "w1" } } },
            { name: "held-row", hold: "occupied-removal", occupied: false, host: {} },
            { name: "incomplete", hold: "", occupied: false, host: { complete: false } },
        ];
        for (const c of cases) {
            const ws1 = new FakeWorkspace(1);
            if (c.occupied) {
                ws1.windows = [new FakeWindow(90, "App", { x: 0, y: 0, width: 10, height: 10 }, ws1)];
            }
            const removed: WorkspaceLike[] = [];
            applyWorldReply(applyHost({
                windows: new Map(), focused: null, scope: [],
                workspaceObjects: { w1: ws1 },
                liveView: { out: "o0", ws: "w0" },
                rosterNativeIds: (): string[] | null => ["w0", "w1"],
                removeWorkspace: (ws: WorkspaceLike): boolean => {
                    removed.push(ws);
                    return true;
                },
                ...c.host,
            }), mkReply(c.hold), new Map(), false);
            assert.deepEqual(removed, [], c.name);
        }
    });

    it("a throwing minimized getter vetoes only its own frame row; siblings still actuate", () => {
        const manager = new FakeManager(1);
        const bad = new FakeWindow(41, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        Object.defineProperty(bad, "minimized", {
            configurable: true,
            get(): boolean {
                throw new Error("minimized unreadable");
            },
        });
        const good = new FakeWindow(42, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["41", bad], ["42", good]]);
        const frameRow = (win: string): WorldReply["windows"][number] => ({
            win, out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        });
        const reply = replyShell([frameRow("41"), frameRow("42")]);
        const observed = new Map([
            ["41", observedFact("41", { x: 0, y: 0, w: 100, h: 100 })],
            ["42", observedFact("42", { x: 0, y: 0, w: 100, h: 100 })],
        ]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, observed, false);
        assert.equal(bad.moveCalls.length, 0, "unreadable minimized vetoes its own frame");
        assert.equal(good.moveCalls.length, 1, "the sibling frame still actuates");
        assert.deepEqual(outcome.frames.map((frame) => frame.win), ["42"]);
    });

    it("removal: an incoming transfer to any shared row vetoes removal of the bound workspace", () => {
        const ws1 = new FakeWorkspace(1);
        const removed: WorkspaceLike[] = [];
        const rows: WorldReply["workspaces"] = [
            { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            { id: "ws-b", out: "o0", bind: "w1", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: false, hold: "", trailing: false },
            { id: "ws-c", out: "o1", bind: "w1", scope: { kind: "output", out: "o1" }, order: 1, mode: "tiled", exist: false, hold: "", trailing: false },
        ];
        const host = applyHost({
            windows: new Map(), focused: null, scope: [],
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w0" },
            rosterNativeIds: (): string[] | null => ["w0", "w1"],
            removeWorkspace: (ws: WorkspaceLike): boolean => {
                removed.push(ws);
                return true;
            },
        });
        // Control: no incoming transfer on either shared row retires.
        applyWorldReply(host, replyShell([], { workspaces: rows }), new Map(), false);
        assert.deepEqual(removed, [ws1], "unreferenced shared workspace retires once");
        removed.length = 0;
        // The transfer targets only the second row sharing bind w1:
        // checking just the first row would wrongly retire it.
        applyWorldReply(host, replyShell([], {
            workspaces: rows,
            transfers: [{ op: "op-1", kind: "window", win: "36", out: "o1", ws: "ws-c", follow: false, held: false, cmdSeq: null, parent: null }],
        }), new Map(), false);
        assert.deepEqual(removed, [], "incoming transfer to a sibling row vetoes removal");
    });

    it("skips a frame write already at target with no attempt row", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(37, "App", { x: 50, y: 50, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["37", win]]);
        const reply = replyShell([{
            win: "37", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["37", observedFact("37", { x: 50, y: 50, w: 200, h: 200 })]]), false);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });
    it("scoped exact frame spends no write", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(65, "App", { x: 50, y: 50, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["65", win]]);
        const reply = replyShell([{
            win: "65", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: ["App"] }), reply, new Map([["65", observedFact("65", { x: 50, y: 50, w: 200, h: 200 })]]), false);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });

    it("spends state before frames: an unmaximize reply makes no move", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(38, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        win.maximizedH = true;
        win.maximizedV = true;
        const windows = new Map<string, WindowLike>([["38", win]]);
        const reply = replyShell([{
            win: "38", out: "o0", ws: "ws-a", alloc: null, frame: [9, 9, 300, 300],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const,
            state: [{ property: "maximized", value: false, auth: "controlled", reason: "", cmdSeq: null }],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["38", observedFact("38", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(outcome.states.length, 1);
        assert.equal(win.maximizedH, false);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });

    it("defers show-dependent focus without calling activate or spending it", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(39, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["39", win]]);
        const reply = replyShell([{
            win: "39", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }], {
            focusRequest: { kind: "window", id: "fx-2", target: "39", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1",
                afterShown: {
                    op: "op-9", obs: "1",
                    members: [{ win: "39", out: "o0", ws: "ws-a" }],
                    views: [], selected: [], departing: [],
                },
            },
        });
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["39", observedFact("39", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(win.activated, false);
        assert.equal(outcome.focusFeedback, null);
    });
});

describe("primary-only member pin safety", () => {
    // Rig: o-A is the proved primary (monitor 0, active wa1, sibling
    // wa2), o-B the static secondary (monitor 1, proxy wb1). The
    // patched move_to_monitor models Mutter's landing: the shown
    // (active/proxy) workspace of the destination output.
    function crossingRig(opts: {
        primaryOut?: string | null;
        primaryOnly?: boolean;
        stickyOnPrimary: boolean | null;
        observedSticky?: boolean | null;
        landing?: "mutter" | "async";
        startMonitor: number;
        startWorkspace: "wa1" | "wa2" | "wb1";
    }) {
        const wsA1 = new FakeWorkspace(0);
        const wsA2 = new FakeWorkspace(1);
        const wsB = new FakeWorkspace(2);
        const byNative: Record<string, WorkspaceLike> = {
            wa1: wsA1 as WorkspaceLike,
            wa2: wsA2 as WorkspaceLike,
            wb1: wsB as WorkspaceLike,
        };
        const nativeOf = new Map<WorkspaceLike, string>([
            [wsA1 as WorkspaceLike, "wa1"],
            [wsA2 as WorkspaceLike, "wa2"],
            [wsB as WorkspaceLike, "wb1"],
        ]);
        const startWs = opts.startWorkspace === "wa2" ? wsA2 : opts.startWorkspace === "wb1" ? wsB : wsA1;
        const win = new FakeWindow(90, "App", { x: 0, y: 0, width: 100, height: 100 }, startWs as WorkspaceLike);
        win.monitor = opts.startMonitor;
        if (opts.landing !== "async") {
            win.move_to_monitor = (m: number): void => {
                win.monitorCalls.push(m);
                win.monitor = m;
                win.workspace = (m === 1 ? wsB : win.workspace === wsA2 ? wsA2 : wsA1) as WorkspaceLike;
            };
        } else {
            win.move_to_monitor = (m: number): void => {
                win.monitorCalls.push(m);
            };
        }
        const stickyState = { value: opts.stickyOnPrimary };
        const host = applyHost({
            windows: new Map<string, WindowLike>([["90", win]]),
            focused: null,
            scope: [],
            primaryOut: opts.primaryOut === undefined ? "o-A" : opts.primaryOut,
            primaryOnly: opts.primaryOnly !== false,
            monitorIndexByOut: { "o-A": 0, "o-B": 1 },
            workspaceObjects: byNative,
            liveMembership: (w: WindowLike) => {
                const ws = w.get_workspace();
                const native = ws === null ? undefined : nativeOf.get(ws);
                return native === undefined ? null : { out: w.get_monitor() === 0 ? "o-A" : "o-B", ws: native };
            },
            liveSticky: (w: WindowLike) => (opts.primaryOnly === false ? stickyState.value : w.get_monitor() === 0 ? stickyState.value : null),
        });
        const observed = new Map([["90", { ...observedFact("90", { x: 0, y: 0, w: 100, h: 100 }), alwaysOnAllWorkspaces: opts.observedSticky ?? null }]]);
        const replyFor = (out: string, ws: string, held = false) => replyShell([], {
            workspaces: [
                { id: "ws-a1", out: "o-A", bind: "wa1", scope: { kind: "output", out: "o-A" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-a2", out: "o-A", bind: "wa2", scope: { kind: "output", out: "o-A" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b1", out: "o-B", bind: "wb1", scope: { kind: "output", out: "o-B" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            transfers: [{ op: "op-x", kind: "window", win: "90", out, ws, follow: false, held, cmdSeq: null, parent: null }],
        });
        return { win, wsA1, wsA2, wsB, host, observed, replyFor, stickyState };
    }

    it("completes a sync unpinned secondary-to-non-active-primary send in one turn", () => {
        const rig = crossingRig({ stickyOnPrimary: false, startMonitor: 1, startWorkspace: "wb1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, [0]);
        assert.deepEqual(rig.win.workspaceCalls, [rig.wsA2]);
        assert.equal(outcome.members.length, 1);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(outcome.members[0]?.pre, { kind: "native", out: "o-B", ws: "wb1" });
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-A", ws: "wa2" });
    });

    it("preserves the pin of a pinned secondary-to-primary send (no change_workspace)", () => {
        const rig = crossingRig({ stickyOnPrimary: true, startMonitor: 1, startWorkspace: "wb1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, [0]);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 1);
        // Honest intermediate receipt: called, post is the primary
        // active landing - never the target and never a refusal.
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-A", ws: "wa1" });
    });

    it("reports an async monitor landing honestly (source post, no refusal, no workspace move)", () => {
        const rig = crossingRig({ stickyOnPrimary: false, landing: "async", startMonitor: 1, startWorkspace: "wb1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, [0]);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 1);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(outcome.members[0]?.pre, { kind: "native", out: "o-B", ws: "wb1" });
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-B", ws: "wb1" });
    });

    it("never calls change_workspace for a static secondary target", () => {
        const rig = crossingRig({ stickyOnPrimary: false, startMonitor: 0, startWorkspace: "wa1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-B", "ws-b1"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, [1]);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 1);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-B", ws: "wb1" });
    });

    it("refuses before the call for an already-primary pinned window, preserving the pin", () => {
        const rig = crossingRig({ stickyOnPrimary: true, startMonitor: 0, startWorkspace: "wa1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 1);
        assert.equal(outcome.members[0]?.disposition.kind, "refused-before-call");
        assert.equal(outcome.members[0]?.pre, null);
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-A", ws: "wa1" });
    });

    it("moves an already-primary unpinned window with change_workspace only", () => {
        const rig = crossingRig({ stickyOnPrimary: false, observedSticky: false, startMonitor: 0, startWorkspace: "wa1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, [rig.wsA2]);
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-A", ws: "wa2" });
    });

    it("calls no change_workspace while the primary is undesignated", () => {
        const rig = crossingRig({ primaryOut: null, stickyOnPrimary: false, startMonitor: 1, startWorkspace: "wb1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, [0]);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-A", ws: "wa1" });
    });

    it("needs no workspace move when the monitor landing is already the active target", () => {
        const rig = crossingRig({ stickyOnPrimary: false, startMonitor: 1, startWorkspace: "wb1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a1"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, [0]);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-A", ws: "wa1" });
    });

    it("survives a sticky readback race: holds the workspace move one turn, completes the next", () => {
        const rig = crossingRig({ stickyOnPrimary: null, startMonitor: 1, startWorkspace: "wb1" });
        const first = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.deepEqual(first.members[0]?.post, { kind: "native", out: "o-A", ws: "wa1" });
        // Next turn the fresh sticky read proves false on the primary
        // and the new authorizing capture proved it readable false
        // there: the workspace move completes without another
        // monitor call.
        rig.stickyState.value = false;
        rig.observed.set("90", { ...observedFact("90", { x: 0, y: 0, w: 100, h: 100 }), alwaysOnAllWorkspaces: false });
        const second = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, [0]);
        assert.deepEqual(rig.win.workspaceCalls, [rig.wsA2]);
        assert.deepEqual(second.members[0]?.post, { kind: "native", out: "o-A", ws: "wa2" });
    });

    it("blocks the workspace leg when the primary flips inside the monitor call", () => {
        const rig = crossingRig({ stickyOnPrimary: false, startMonitor: 1, startWorkspace: "wb1" });
        let primaryReads = 0;
        const flippingHost = {
            ...rig.host,
            primaryOutputId: (): string | null => (primaryReads++ === 0 ? "o-A" : "o-B"),
        };
        const outcome = applyWorldReply(flippingHost, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, [0]);
        // The pre-move proof named o-A primary, but the post-move
        // re-read flipped: change_workspace must not run this turn
        // even though the fresh sticky read is independently false.
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-A", ws: "wa1" });
    });

    it("holds a same-primary move whose authorizing capture never proved readable false", () => {
        const rig = crossingRig({ stickyOnPrimary: false, startMonitor: 0, startWorkspace: "wa1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 0);
    });

    it("stands down on a held transfer without reissuing the consumed monitor leg", () => {
        const rig = crossingRig({ stickyOnPrimary: false, startMonitor: 1, startWorkspace: "wb1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2", true), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 0);
    });

    it("keeps the legacy combined move off primary-only when both pins prove false", () => {
        const rig = crossingRig({ primaryOnly: false, stickyOnPrimary: false, observedSticky: false, startMonitor: 1, startWorkspace: "wb1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, [0]);
        assert.deepEqual(rig.win.workspaceCalls, [rig.wsA2]);
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-A", ws: "wa2" });
    });

    it("keeps an in-flight all-outputs move monitor-only if the selector changes", () => {
        const rig = crossingRig({ primaryOnly: false, stickyOnPrimary: false, observedSticky: false, startMonitor: 1, startWorkspace: "wb1" });
        const host = {
            ...rig.host,
            workspacesOnlyOnPrimary: () => rig.win.monitorCalls.length > 0,
        };
        const outcome = applyWorldReply(host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, [0]);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-A", ws: "wa1" });
    });

    it("refuses the legacy move before any call when the pin proves true", () => {
        const rig = crossingRig({ primaryOnly: false, stickyOnPrimary: true, startMonitor: 1, startWorkspace: "wb1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 1);
        assert.equal(outcome.members[0]?.disposition.kind, "refused-before-call");
        assert.equal(outcome.members[0]?.pre, null);
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-B", ws: "wb1" });
    });

    it("holds the legacy move silently when the authorizing pin is unreadable null", () => {
        const rig = crossingRig({ primaryOnly: false, stickyOnPrimary: false, startMonitor: 1, startWorkspace: "wb1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 0);
    });

    it("holds the legacy move silently on a stale observation missing the window", () => {
        const rig = crossingRig({ primaryOnly: false, stickyOnPrimary: false, observedSticky: false, startMonitor: 1, startWorkspace: "wb1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), new Map(), false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 0);
    });

    // Static-secondary rig: o-A is the proved primary (monitor 0),
    // o-B the static secondary (monitor 1). The reply bind for o-B
    // is either empty (the producer shape when no window is homed
    // there: order [] / current "") or a pruned proxy this host's
    // resolver cannot resolve. The monitor landing puts the window
    // on the primary's active workspace object, read back as the
    // proxy native id on o-B.
    function staticTargetRig(opts: {
        bind: string;
        primaryOut?: string | null;
        resolveBind?: boolean;
        omitTargetMonitor?: boolean;
        startMonitor: number;
        startWorkspace: "wa1" | "wa2";
        liveFullscreen?: boolean | null;
    }) {
        const wsA1 = new FakeWorkspace(0);
        const wsA2 = new FakeWorkspace(1);
        const wsB = new FakeWorkspace(2);
        const byNative: Record<string, WorkspaceLike> = {
            wa1: wsA1 as WorkspaceLike,
            wa2: wsA2 as WorkspaceLike,
        };
        if (opts.resolveBind === true && opts.bind !== "") {
            byNative[opts.bind] = wsB as WorkspaceLike;
        }
        const nativeOf = new Map<WorkspaceLike, string>([
            [wsA1 as WorkspaceLike, "wa1"],
            [wsA2 as WorkspaceLike, "wa2"],
            [wsB as WorkspaceLike, "wb1"],
        ]);
        const startWs = opts.startWorkspace === "wa2" ? wsA2 : wsA1;
        const win = new FakeWindow(90, "App", { x: 0, y: 0, width: 100, height: 100 }, startWs as WorkspaceLike);
        win.monitor = opts.startMonitor;
        win.move_to_monitor = (m: number): void => {
            win.monitorCalls.push(m);
            win.monitor = m;
            win.workspace = (m === 1 ? wsB : win.workspace === wsA2 ? wsA2 : wsA1) as WorkspaceLike;
        };
        const host = applyHost({
            windows: new Map<string, WindowLike>([["90", win]]),
            focused: null,
            scope: [],
            primaryOut: opts.primaryOut === undefined ? "o-A" : opts.primaryOut,
            primaryOnly: true,
            monitorIndexByOut: opts.omitTargetMonitor === true ? { "o-A": 0 } : { "o-A": 0, "o-B": 1 },
            workspaceObjects: byNative,
            liveMembership: (w: WindowLike) => {
                const ws = w.get_workspace();
                const native = ws === null ? undefined : nativeOf.get(ws);
                return native === undefined ? null : { out: w.get_monitor() === 0 ? "o-A" : "o-B", ws: native };
            },
            liveSticky: (w: WindowLike) => (w.get_monitor() === 0 ? false : null),
            ...(opts.liveFullscreen === undefined
                ? {}
                : { liveFullscreen: (): boolean | null => opts.liveFullscreen as boolean | null }),
        });
        const observed = new Map([["90", { ...observedFact("90", { x: 0, y: 0, w: 100, h: 100 }), alwaysOnAllWorkspaces: null }]]);
        const replyFor = (out: string, ws: string, held = false) => replyShell([], {
            workspaces: [
                { id: "ws-a1", out: "o-A", bind: "wa1", scope: { kind: "output", out: "o-A" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-a2", out: "o-A", bind: "wa2", scope: { kind: "output", out: "o-A" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b1", out: "o-B", bind: opts.bind, scope: { kind: "output", out: "o-B" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            transfers: [{ op: "op-s", kind: "window", win: "90", out, ws, follow: false, held, cmdSeq: null, parent: null }],
        });
        return { win, wsA1, wsA2, wsB, host, observed, replyFor };
    }

    it("moves to an empty secondary (empty bind) with the monitor leg only", () => {
        const rig = staticTargetRig({ bind: "", startMonitor: 0, startWorkspace: "wa1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-B", "ws-b1"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, [1]);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 1);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(outcome.members[0]?.pre, { kind: "native", out: "o-A", ws: "wa1" });
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-B", ws: "wb1" });
    });

    it("moves to a pruned-proxy secondary (bind unresolved) with the monitor leg only", () => {
        const rig = staticTargetRig({ bind: "wb1", startMonitor: 0, startWorkspace: "wa1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-B", "ws-b1"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, [1]);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 1);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(outcome.members[0]?.pre, { kind: "native", out: "o-A", ws: "wa1" });
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-B", ws: "wb1" });
    });

    // Unreadable selector authority (null return or throw) must fail
    // closed: with a readable proved primary, a non-primary transfer
    // onto an unbound or unresolved target never issues the monitor
    // leg, unlike the positively read true cases above.
    it("holds an empty secondary silently when the selector read is unreadable", () => {
        const rig = staticTargetRig({ bind: "", startMonitor: 0, startWorkspace: "wa1" });
        const host = { ...rig.host, workspacesOnlyOnPrimary: (): boolean | null => null };
        const outcome = applyWorldReply(host, rig.replyFor("o-B", "ws-b1"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 0);
    });

    it("holds an empty secondary silently when the selector read throws", () => {
        const rig = staticTargetRig({ bind: "", startMonitor: 0, startWorkspace: "wa1" });
        const host = {
            ...rig.host,
            workspacesOnlyOnPrimary: (): boolean | null => {
                throw new Error("selector unreadable");
            },
        };
        const outcome = applyWorldReply(host, rig.replyFor("o-B", "ws-b1"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 0);
    });

    it("refuses a pruned proxy before the call when the selector read is unreadable", () => {
        const rig = staticTargetRig({ bind: "wb1", startMonitor: 0, startWorkspace: "wa1" });
        const host = { ...rig.host, workspacesOnlyOnPrimary: (): boolean | null => null };
        const outcome = applyWorldReply(host, rig.replyFor("o-B", "ws-b1"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 1);
        assert.equal(outcome.members[0]?.disposition.kind, "refused-before-call");
        assert.equal(outcome.members[0]?.pre, null);
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-A", ws: "wa1" });
    });

    it("skips change_workspace when the post-move selector recheck reads null", () => {
        // The pre-move reading is positively all-outputs (false), so
        // the pin-safe combined move starts; the post-move recheck
        // flipping to unreadable must veto the workspace leg and
        // settle on the monitor leg alone, never change_workspace.
        const rig = crossingRig({ primaryOnly: false, stickyOnPrimary: false, observedSticky: false, startMonitor: 1, startWorkspace: "wb1" });
        let selectorReads = 0;
        const host = {
            ...rig.host,
            workspacesOnlyOnPrimary: (): boolean | null => {
                selectorReads += 1;
                return selectorReads <= 1 ? false : null;
            },
        };
        const outcome = applyWorldReply(host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, [0]);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 1);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-A", ws: "wa1" });
    });

    it("holds an empty bind silently while the primary is undesignated", () => {
        const rig = staticTargetRig({ bind: "", primaryOut: null, startMonitor: 0, startWorkspace: "wa1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-B", "ws-b1"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 0);
    });

    it("refuses a pruned proxy before the call while the primary is undesignated", () => {
        const rig = staticTargetRig({ bind: "wb1", primaryOut: null, startMonitor: 0, startWorkspace: "wa1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-B", "ws-b1"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 1);
        assert.equal(outcome.members[0]?.disposition.kind, "refused-before-call");
        assert.equal(outcome.members[0]?.pre, null);
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-A", ws: "wa1" });
    });

    it("keeps the gaming fence on an empty secondary target", () => {
        const rig = staticTargetRig({ bind: "", liveFullscreen: null, startMonitor: 0, startWorkspace: "wa1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-B", "ws-b1"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 1);
        assert.equal(outcome.members[0]?.disposition.kind, "refused-before-call");
        assert.equal(outcome.members[0]?.pre, null);
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-A", ws: "wa1" });
    });

    it("refuses an empty secondary target without a proved target monitor", () => {
        const rig = staticTargetRig({ bind: "", omitTargetMonitor: true, startMonitor: 0, startWorkspace: "wa1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-B", "ws-b1"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 1);
        assert.equal(outcome.members[0]?.disposition.kind, "refused-before-call");
        assert.equal(outcome.members[0]?.pre, null);
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-A", ws: "wa1" });
    });

    it("never settles already-at-target for a static target already on that output", () => {
        const rig = staticTargetRig({ bind: "", startMonitor: 1, startWorkspace: "wa1" });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-B", "ws-b1"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 0);
    });

    it("skips change_workspace after a throwing all-outputs monitor move", () => {
        const rig = crossingRig({ primaryOnly: false, stickyOnPrimary: false, observedSticky: false, startMonitor: 1, startWorkspace: "wb1" });
        rig.win.move_to_monitor = (m: number): void => {
            rig.win.monitorCalls.push(m);
            throw new Error("monitor move threw");
        };
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, [0]);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 1);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "threw" });
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-B", ws: "wb1" });
    });

    it("skips change_workspace after a refused all-outputs monitor move", () => {
        const rig = crossingRig({ primaryOnly: false, stickyOnPrimary: false, observedSticky: false, startMonitor: 1, startWorkspace: "wb1" });
        Object.defineProperty(rig.win, "move_to_monitor", { value: undefined });
        const outcome = applyWorldReply(rig.host, rig.replyFor("o-A", "ws-a2"), rig.observed, false);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 1);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "refused" });
        assert.deepEqual(outcome.members[0]?.post, { kind: "native", out: "o-B", ws: "wb1" });
    });

    it("holds a static target with no logical workspace row", () => {
        const rig = staticTargetRig({ bind: "", startMonitor: 0, startWorkspace: "wa1" });
        const reply = rig.replyFor("o-B", "ws-b1");
        reply.workspaces = reply.workspaces.filter((w) => w.id !== "ws-b1");
        const outcome = applyWorldReply(rig.host, reply, rig.observed, false);
        assert.deepEqual(rig.win.monitorCalls, []);
        assert.deepEqual(rig.win.workspaceCalls, []);
        assert.equal(outcome.members.length, 0);
    });
});

describe("follow send view actuation", () => {
    const selectorKey = "workspaces-only-on-primary";
    let priorSelector: boolean | undefined;
    let fakeGlobal: Record<string, unknown> | undefined;
    beforeEach(() => {
        priorSelector = gjsFake.mutterBooleans.get(selectorKey);
    });
    afterEach(() => {
        if (fakeGlobal !== undefined) {
            cleanGlobal(fakeGlobal);
            fakeGlobal = undefined;
        }
        if (priorSelector === undefined) {
            gjsFake.mutterBooleans.delete(selectorKey);
        } else {
            gjsFake.mutterBooleans.set(selectorKey, priorSelector);
        }
    });

    // Finding 5 (phys5): an inline send-relative with follow:true moved
    // the member w0->w1 but the native current stayed w0. Core carries
    // the follow view on the window transfer (follow:true) plus the
    // frozen afterShown selection, never as a kind:"view" transfer;
    // GNOME apply must switch the view under the same operation once
    // the member proves homed, exactly as select-relative does through
    // its kind:"view" transfer. The rig mirrors the trace: single
    // proved primary o-A, wa1 active, mover homed at wa2, view still
    // on wa1, an unreadable-selector twin proving the fail-closed
    // !== false gate never blocks a proved primary.
    function followRig(opts: {
        selectorNull?: boolean;
        viewAlreadyThere?: boolean;
        homed?: boolean;
        outputsView?: string;
        activateThrows?: boolean;
        overview?: boolean;
        transferHeld?: boolean;
        transferRetired?: boolean;
        afterShownMembers?: WorldAfterShown["members"];
        secondHomed?: boolean;
    } = {}) {
        const wsA1 = new FakeWorkspace(0);
        const wsA2 = new FakeWorkspace(1);
        const win = new FakeWindow(50, "App", { x: 10, y: 39, width: 753, height: 975 }, wsA2 as WorkspaceLike);
        const win51 = opts.secondHomed === undefined
            ? null
            : new FakeWindow(51, "App", { x: 10, y: 39, width: 753, height: 975 }, wsA2 as WorkspaceLike);
        const state = {
            view: (opts.viewAlreadyThere === true
                ? { out: "o-A", ws: "wa2" }
                : { out: "o-A", ws: "wa1" }) as { out: string; ws: string } | null,
            membership: (opts.homed === false
                ? { out: "o-A", ws: "wa1" }
                : { out: "o-A", ws: "wa2" }) as { out: string; ws: string } | null,
            membership51: (opts.secondHomed === false
                ? { out: "o-A", ws: "wa1" }
                : { out: "o-A", ws: "wa2" }) as { out: string; ws: string } | null,
            dispatched: new Set<string>(),
            activateCalls: 0,
        };
        // Seed a real RuntimeState and drive it through the real
        // shell-host applyHost: the production prune/mark/dispatch
        // closures run against this rig's dispatched set, with the
        // Shell seams (display, manager, roster, mutter settings)
        // served by the existing fakes. The rig's "wa1"/"wa2"
        // native ids are the workspace lifetime seed ids.
        const manager = new FakeManager(2);
        const managerWorkspaces = manager.workspaces;
        managerWorkspaces[0] = wsA1;
        managerWorkspaces[1] = wsA2;
        wsA1.manager = manager;
        wsA2.manager = manager;
        const outA = outputIdForConnector("A", 0);
        const outB = outputIdForConnector("B", 1);
        assert.equal(outA, "o-A");
        assert.equal(outB, "o-B");
        const monitorManager = new FakeMonitorManager();
        monitorManager.monitorIndices.set("A", 0);
        monitorManager.monitorIndices.set("B", 1);
        const runtime = createState();
        runtime.outputs = [
            { out: outA, connector: "A", manufacturer: null, model: null, serial: null, full: null, work: null, scale: null, monitorIndex: 0 },
            { out: outB, connector: "B", manufacturer: null, model: null, serial: null, full: null, work: null, scale: null, monitorIndex: 1 },
        ];
        runtime.liveIndex.set("50", win);
        runtime.liveSet.add(win);
        if (win51 !== null) {
            runtime.liveIndex.set("51", win51);
            runtime.liveSet.add(win51);
        }
        runtime.scope = [];
        runtime.workspaceIds.seed(wsA1 as WorkspaceLike, "wa1");
        runtime.workspaceIds.seed(wsA2 as WorkspaceLike, "wa2");
        runtime.viewDispatched = state.dispatched;
        gjsFake.mutterBooleans.set(selectorKey, true);
        runtime.mutterSettings = opts.selectorNull === true
            ? null
            : new Gio.Settings({ schema_id: MUTTER_SCHEMA });
        runtime.client = { brokerClock: "100" } as unknown as typeof runtime.client;
        const display = new FakeDisplay(manager, [win, ...(win51 !== null ? [win51] : [])], null);
        display.get_primary_monitor = (): number => 0;
        display.get_current_time = (): number => 42;
        fakeGlobal = installFakeGlobal(display, manager);
        fakeGlobal.backend = {
            get_monitor_manager: (): FakeMonitorManager => monitorManager,
            get_stage: (): unknown => null,
        };
        const windows = new Map<string, WindowLike>([["50", win]]);
        if (win51 !== null) {
            windows.set("51", win51);
        }
        const production = realApplyHost(runtime);
        const host: ApplyHost = {
            ...production,
            overviewVisible: (): boolean => opts.overview === true,
            readLiveMembership: (liveWin: WindowLike): { out: string; ws: string } | null => (liveWin === win51 ? state.membership51 : state.membership),
            readLiveView: (): { out: string; ws: string } | null => state.view,
            resolveWorkspaceByNativeId: (nativeId: string): WorkspaceLike | null =>
                nativeId === "wa1" ? (wsA1 as WorkspaceLike)
                : nativeId === "wa2" ? (wsA2 as WorkspaceLike)
                : production.resolveWorkspaceByNativeId(nativeId),
        };
        wsA2.activate = (time: number): void => {
            state.activateCalls += 1;
            if (opts.activateThrows === true) {
                throw new Error("activate refused");
            }
            wsA2.activatedAt = time;
            state.view = { out: "o-A", ws: "wa2" };
        };
        wsA2.activate_with_focus = (focusWin: WindowLike, time: number): void => {
            state.activateCalls += 1;
            if (opts.activateThrows === true) {
                throw new Error("activate refused");
            }
            wsA2.withFocusWin = focusWin;
            wsA2.activatedAt = time;
            state.view = { out: "o-A", ws: "wa2" };
            focusWin.activate(time);
        };
        manager.get_active_workspace = (): WorkspaceLike | null =>
            (state.view?.ws === "wa2" ? (wsA2 as WorkspaceLike) : (wsA1 as WorkspaceLike));
        const observed = new Map([["50", { ...observedFact("50", { x: 10, y: 39, w: 753, h: 975 }), nativeWs: "wa2" }]]);
        if (win51 !== null) {
            observed.set("51", { ...observedFact("51", { x: 10, y: 39, w: 753, h: 975 }), nativeWs: "wa2" });
        }
        const moverRow: WorldReply["windows"][number] = {
            win: "50", out: "o-A", ws: "ws-a2", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        };
        const reply = replyShell([moverRow], {
            workspaces: [
                { id: "ws-a1", out: "o-A", bind: "wa1", scope: { kind: "output", out: "o-A" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-a2", out: "o-A", bind: "wa2", scope: { kind: "output", out: "o-A" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            obs: "1762",
            outputs: [{ out: "o-A", view: opts.outputsView ?? "ws-a2", mode: "tiled", hold: "" }],
            transfers: opts.transferRetired === true
                ? []
                : [{ op: "op-20", kind: "window", win: "50", out: "o-A", ws: "ws-a2", follow: true, held: opts.transferHeld === true, cmdSeq: "20", parent: null }],
            focusRequest: { kind: "window", id: "focus-1745", target: "50", rev: "1745", cause: "explicit-command", out: "o-A", ws: "ws-a2", cmdSeq: "20",
                afterShown: {
                    op: "op-20", obs: "1762",
                    members: opts.afterShownMembers ?? [{ win: "50", out: "o-A", ws: "ws-a2" }],
                    views: [{ out: "o-A", ws: "ws-a2" }],
                    selected: [{ out: "o-A", ws: "ws-a2" }],
                    departing: [{ out: "o-A", ws: "ws-a1" }],
                },
            },
        });
        return { win, wsA1, wsA2, host, observed, reply, state, runtime };
    }

    it("switches to the follow target view under the window operation once homed", () => {
        const rig = followRig();
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.wsA2.activatedAt, 42);
        assert.equal(outcome.views.length, 1);
        assert.equal(outcome.views[0]?.op, "op-20");
        assert.deepEqual(outcome.views[0]?.post, { kind: "native", out: "o-A", ws: "wa2" });
    });

    it("still switches when the selector read is unreadable on the proved primary", () => {
        const rig = followRig({ selectorNull: true });
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.wsA2.activatedAt, 42);
        assert.equal(outcome.views.length, 1);
    });

    it("does not re-switch when the target view is already showing", () => {
        const rig = followRig({ viewAlreadyThere: true });
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.wsA2.activatedAt, null);
        assert.equal(outcome.views.length, 0);
    });

    it("defers the afterShown focus without spending it while arrival is unproven", () => {
        const rig = followRig();
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(outcome.focusFeedback, null);
    });

    it("holds the follow view and the focus while the member is homed away, then retries unspent", () => {
        const rig = followRig({ homed: false });
        const held = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 0);
        assert.equal(held.views.length, 0);
        assert.equal(held.focusFeedback, null);
        assert.equal(rig.win.activated, false);
        assert.equal(rig.state.dispatched.size, 0);
        // Member lands homed on the next capture: the same retained
        // operation now switches (the hold spent nothing).
        rig.state.membership = { out: "o-A", ws: "wa2" };
        const landed = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(landed.views.length, 1);
    });

    it("spends the afterShown focus on the second turn with genuine arrival brackets", () => {
        const rig = followRig();
        const first = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(first.views.length, 1);
        assert.equal(first.focusFeedback, null);
        // Follow sends keep the previous behaviour: plain view
        // activation on this turn (no first-turn focus ride), and
        // the spend (and its verdict) waits for the second turn's
        // arrival brackets.
        assert.equal(rig.win.activated, false);
        assert.equal(rig.wsA2.withFocusWin, null);
        const second = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(second.views.length, 0);
        assert.equal(rig.win.activated, true);
        const feedback = second.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "called");
        assert.equal(feedback.arrival.length, 1);
        const bracket = feedback.arrival[0];
        assert.equal(bracket?.win, "50");
        assert.equal(bracket?.obs, "1762");
        assert.deepEqual(bracket?.home, { out: "o-A", ws: "wa2" });
        assert.deepEqual(bracket?.frame, [10, 39, 753, 975]);
        for (const sample of [bracket?.before, bracket?.after]) {
            assert.deepEqual(sample, {
                obs: "1762",
                lifetimeMatched: true,
                visible: true,
                suppressionOwned: false,
                minimized: false,
                hostHidden: false,
            });
        }
    });

    it("defers the afterShown focus when the frozen member set is empty", () => {
        // Receipt-predicate parity: zero frozen members prove
        // nothing (core proves arrival only from member brackets),
        // so the focus spends nothing even with matching scopes.
        const rig = followRig({ viewAlreadyThere: true, afterShownMembers: [] });
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(outcome.focusFeedback, null);
        assert.equal(rig.win.activated, false);
    });

    it("defers the afterShown focus when the frozen members omit the focus target", () => {
        // Host-owned parity: member 51 is live and homed at the
        // frozen target, so only the target-membership guard can
        // defer: the frozen set proves everything except that it
        // omits its own focus target (50).
        const rig = followRig({ viewAlreadyThere: true, secondHomed: true });
        const after = rig.reply.focusRequest?.afterShown;
        assert.ok(after !== null && after !== undefined);
        after.members = [{ win: "51", out: "o-A", ws: "ws-a2" }];
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(outcome.focusFeedback, null);
        assert.equal(rig.win.activated, false);
    });

    it("defers focus when the live frame is unreadable", () => {
        const rig = followRig({ viewAlreadyThere: true });
        rig.win.get_frame_rect = (): never => { throw new Error("unreadable frame"); };
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(outcome.focusFeedback, null);
        assert.equal(rig.win.activated, false);
    });

    it("never re-activates a dispatched follow view when the setter throws (bounded retry)", () => {
        const rig = followRig({ activateThrows: true });
        const first = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(first.views.length, 1);
        assert.deepEqual(first.views[0]?.disposition, { kind: "called", setter: "threw" });
        assert.deepEqual([...rig.state.dispatched], ["op-20"]);
        const second = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(second.views.length, 0);
        // The op still lives in the retained publication, so its
        // guard is retained: omission never prunes (prod apply only
        // runs on complete publications; incomplete/stale replies
        // never reach it).
        assert.deepEqual([...rig.state.dispatched], ["op-20"]);
        // A publication without the flight still retains the guard
        // while its frozen afterShown op lives.
        const settled = replyShell(rig.reply.windows, { ...rig.reply, transfers: [] });
        applyWorldReply(rig.host, settled, rig.observed, false);
        assert.deepEqual([...rig.state.dispatched], ["op-20"]);
        // The threw dispatch never proved applied, so lane absence
        // (flight settled, selection gone) is still not a proven end
        // for the guard: it retains while unproven and clears only
        // on proven application or generation rotation (claim 6 /
        // 51eb42db parity). Retrying the native write is never the
        // retirement mechanism.
        const done = replyShell(rig.reply.windows, {
            ...rig.reply,
            transfers: [],
            focusRequest: null,
        });
        applyWorldReply(rig.host, done, rig.observed, false);
        assert.deepEqual([...rig.state.dispatched], ["op-20"], "unproven guard survives lane absence");
        clearRetained(rig.runtime);
        assert.equal(rig.state.dispatched.size, 0, "generation rotation clears the unproven guard");
    });

    it("prunes dispatched retention even when overview defers actuation", () => {
        const rig = followRig({ overview: true });
        rig.state.dispatched.add("op-20");
        const settled = replyShell(rig.reply.windows, {
            ...rig.reply,
            transfers: [],
            focusRequest: null,
        });
        const outcome = applyWorldReply(rig.host, settled, rig.observed, false);
        assert.equal(outcome.deferredOverview, true);
        assert.equal(rig.state.activateCalls, 0);
        assert.equal(rig.state.dispatched.size, 0);
    });

    it("holds the follow view without activating when marking the dispatch throws", () => {
        // Fail-closed like a throwing dispatch read: the spend-once
        // guard did not record, so no native write may happen.
        const rig = followRig();
        const host: ApplyHost = {
            ...rig.host,
            markViewDispatched: (): void => { throw new Error("dispatch store unavailable"); },
        };
        const outcome = applyWorldReply(host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 0);
        assert.equal(outcome.views.length, 0);
        assert.equal(rig.state.dispatched.size, 0);
    });

    it("switches a held follow view after exact arrival without reissuing the held member leg", () => {
        const rig = followRig({ transferHeld: true });
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(outcome.views.length, 1);
        assert.equal(outcome.views[0]?.op, "op-20");
        assert.deepEqual(outcome.views[0]?.post, { kind: "native", out: "o-A", ws: "wa2" });
        assert.equal(outcome.members.length, 0);
    });

    it("switches a post-retirement follow view from frozen afterShown once every member is homed", () => {
        const rig = followRig({
            transferRetired: true,
            secondHomed: true,
            afterShownMembers: [
                { win: "50", out: "o-A", ws: "ws-a2" },
                { win: "51", out: "o-A", ws: "ws-a2" },
            ],
        });
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(outcome.views.length, 1);
        assert.equal(outcome.views[0]?.op, "op-20");
        assert.equal(outcome.views[0]?.out, "o-A");
        assert.equal(outcome.views[0]?.ws, "ws-a2");
    });

    it("holds a post-retirement follow view when exactly one of two frozen members is unhomed", () => {
        const rig = followRig({
            transferRetired: true,
            secondHomed: false,
            afterShownMembers: [
                { win: "50", out: "o-A", ws: "ws-a2" },
                { win: "51", out: "o-A", ws: "ws-a2" },
            ],
        });
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 0);
        assert.equal(outcome.views.length, 0);
        assert.equal(outcome.focusFeedback, null);
        assert.equal(rig.win.activated, false);
        assert.equal(rig.state.dispatched.size, 0);
    });

    it("marks a standalone view dispatch so a retired flight cannot re-activate a lingering afterShown on switch-back", () => {
        const rig = followRig({ transferRetired: true });
        const after = rig.reply.focusRequest?.afterShown;
        assert.ok(after !== null && after !== undefined);
        rig.reply.transfers = [{ op: after.op, kind: "view", win: "", out: "o-A", ws: "ws-a2", follow: false, held: false, cmdSeq: "20", parent: null }];
        const live = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(live.views.length, 1);
        // The live standalone flight is spend-once too: a switch-back
        // before retirement does not re-activate on the next turn.
        rig.state.view = { out: "o-A", ws: "wa1" };
        const retried = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(retried.views.length, 0);
        // The flight retires on observed arrival, the user switches
        // back to the departing workspace, and the frozen afterShown
        // still lingers: the retired selection must not re-activate.
        rig.state.view = { out: "o-A", ws: "wa1" };
        rig.reply.transfers = [];
        const retired = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(retired.views.length, 0);
    });

    it("holds a held standalone view without spending it, then dispatches it once unheld", () => {
        const rig = followRig({ transferRetired: true });
        rig.reply.transfers = [{ op: "op-view-held", kind: "view", win: "", out: "o-A", ws: "ws-a2", follow: false, held: true, cmdSeq: null, parent: null }];
        const held = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 0);
        assert.equal(held.views.length, 0);
        assert.equal(rig.state.dispatched.has("op-view-held"), false);
        // The hold spent nothing: the same operation dispatches when
        // core publishes it unheld, so the desire is not lost.
        const transfer = rig.reply.transfers[0];
        assert.ok(transfer !== undefined);
        transfer.held = false;
        const unheld = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(unheld.views.length, 1);
        assert.equal(unheld.views[0]?.op, "op-view-held");
        assert.deepEqual([...rig.state.dispatched], ["op-view-held"]);
    });

    it("never re-activates a dispatched standalone view on switch-back, but a fresh op for the same workspace can", () => {
        const rig = followRig({ transferRetired: true });
        rig.reply.transfers = [{ op: "op-view-1", kind: "view", win: "", out: "o-A", ws: "ws-a2", follow: false, held: false, cmdSeq: null, parent: null }];
        const first = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(first.views.length, 1);
        // The user switches back while the same op is still
        // published: the spent op must not fight the switch-back.
        rig.state.view = { out: "o-A", ws: "wa1" };
        const again = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(again.views.length, 0);
        // The spend fence is per operation: a fresh op selecting the
        // same workspace is a new desire and still actuates.
        const transfer = rig.reply.transfers[0];
        assert.ok(transfer !== undefined);
        transfer.op = "op-view-2";
        const fresh = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 2);
        assert.equal(fresh.views.length, 1);
        assert.equal(fresh.views[0]?.op, "op-view-2");
    });

    it("reports a throwing standalone activate once under its op and spends it, while a fresh op re-attempts", () => {
        const rig = followRig({ transferRetired: true, activateThrows: true });
        rig.reply.transfers = [{ op: "op-view-throw", kind: "view", win: "", out: "o-A", ws: "ws-a2", follow: false, held: false, cmdSeq: null, parent: null }];
        const first = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(first.views.length, 1);
        assert.deepEqual(first.views[0]?.disposition, { kind: "called", setter: "threw" });
        // The threw row rides the next report for core settlement;
        // the same dispatched op never re-actuates.
        const again = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(again.views.length, 0);
        const transfer = rig.reply.transfers[0];
        assert.ok(transfer !== undefined);
        transfer.op = "op-view-throw-2";
        const fresh = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 2);
        assert.equal(fresh.views.length, 1);
        assert.deepEqual(fresh.views[0]?.disposition, { kind: "called", setter: "threw" });
    });

    it("reports a refused standalone activate once under its op and spends it, while a fresh op re-attempts", () => {
        const rig = followRig({ transferRetired: true });
        // A workspace object with no activate setter is the definite
        // refusal signal: compat refuses without a native write.
        Object.assign(rig.wsA2, { activate: undefined });
        rig.reply.transfers = [{ op: "op-view-refused", kind: "view", win: "", out: "o-A", ws: "ws-a2", follow: false, held: false, cmdSeq: null, parent: null }];
        const first = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(first.views.length, 1);
        assert.deepEqual(first.views[0]?.disposition, { kind: "called", setter: "refused" });
        const again = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(again.views.length, 0);
        const transfer = rig.reply.transfers[0];
        assert.ok(transfer !== undefined);
        transfer.op = "op-view-refused-2";
        const fresh = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(fresh.views.length, 1);
        assert.deepEqual(fresh.views[0]?.disposition, { kind: "called", setter: "refused" });
    });

    it("does not retry an accepted standalone activate that has not landed yet", () => {
        const rig = followRig({ transferRetired: true });
        // Accepted but async: the setter returns normally yet the
        // live view still names the old workspace on read-back. That
        // is distinguishable from a failed activate (threw/refused)
        // only by the accepted disposition, and is ambiguous with an
        // instant switch-back, so the dispatched op spends anyway.
        rig.wsA2.activate = (): void => { rig.state.activateCalls += 1; };
        rig.reply.transfers = [{ op: "op-view-async", kind: "view", win: "", out: "o-A", ws: "ws-a2", follow: false, held: false, cmdSeq: null, parent: null }];
        const first = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(first.views.length, 1);
        assert.deepEqual(first.views[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(first.views[0]?.post, { kind: "native", out: "o-A", ws: "wa1" });
        const again = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(again.views.length, 0);
        const transfer = rig.reply.transfers[0];
        assert.ok(transfer !== undefined);
        transfer.op = "op-view-async-2";
        const fresh = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 2);
        assert.equal(fresh.views.length, 1);
    });

    it("keeps an unproven standalone view guard through a PrimaryOnly-hidden reply and never re-activates on republication", () => {
        // Claim 6 / 51eb42db parity: lane absence is not a proven end.
        // The real broker omits a retained standalone view transfer
        // while selector authority is unproved (primary undesignated:
        // every output reads static) yet keeps outputs.view naming the
        // target, and republishes the same op on redesignation
        // (pinned in conformance.test.ts). An accepted-but-unlanded
        // dispatch is unproven (post names the old workspace), so its
        // guard must survive the hidden reply and fence the
        // republication instead of writing a second activation.
        const rig = followRig({ transferRetired: true });
        rig.reply.transfers = [{ op: "op-view-hide", kind: "view", win: "", out: "o-A", ws: "ws-a2", follow: false, held: false, cmdSeq: null, parent: null }];
        rig.reply.focusRequest = null;
        rig.wsA2.activate = (): void => { rig.state.activateCalls += 1; };
        const first = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(first.views.length, 1);
        assert.deepEqual(first.views[0]?.post, { kind: "native", out: "o-A", ws: "wa1" });
        assert.equal(rig.state.dispatched.has("op-view-hide"), true);
        const hidden = replyShell(rig.reply.windows, { ...rig.reply, transfers: [], focusRequest: null });
        applyWorldReply(rig.host, hidden, rig.observed, false);
        assert.equal(rig.state.dispatched.has("op-view-hide"), true, "hidden transfer scope is not a proven end");
        const republished = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1, "republication never retries the native write");
        assert.equal(republished.views.length, 0);
    });

    it("retires a proven view guard only once a newer view applies for the output", () => {
        const rig = followRig({ transferRetired: true });
        rig.reply.focusRequest = null;
        rig.reply.transfers = [{ op: "op-view-1", kind: "view", win: "", out: "o-A", ws: "ws-a2", follow: false, held: false, cmdSeq: null, parent: null }];
        const first = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(first.views.length, 1);
        assert.equal(rig.state.dispatched.has("op-view-1"), true);
        // A fresh op for the same workspace is a new desire and lands;
        // the proven applied target moves retention to it.
        rig.state.view = { out: "o-A", ws: "wa1" };
        const transfer = rig.reply.transfers[0];
        assert.ok(transfer !== undefined);
        transfer.op = "op-view-2";
        const second = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(second.views.length, 1);
        const settled = replyShell(rig.reply.windows, { ...rig.reply, transfers: [], focusRequest: null });
        applyWorldReply(rig.host, settled, rig.observed, false);
        assert.equal(rig.state.dispatched.has("op-view-1"), false, "superseded proven guard retires");
        assert.equal(rig.state.dispatched.has("op-view-2"), true, "latest applied target stays fenced");
    });

    it("retires owned member spends only after the transfer settles and its attempt is delivered", () => {
        // Claim 6 / 51eb42db parity for the owned member guard: a spend
        // retires only on a proven end (op absent from the accepted
        // reply and no retained member attempt), never while the
        // transfer is still published or its receipt still rides the
        // retained lane. Driven through the production shell-host
        // closures over a real RuntimeState.
        const rig = followRig();
        const runtime = rig.runtime;
        rig.host.markMemberAttempted?.("op-m1", "50");
        rig.host.markMemberAttempted?.("op-m2", "50");
        runtime.retained.members.push({
            op: "op-m1", win: "50", out: "o-A", ws: "ws-a2",
            disposition: { kind: "already-at-target" }, pre: null, post: null, attemptMs: "1",
        } as never);
        const base = rig.reply.transfers[0];
        assert.ok(base !== undefined && base.kind === "window");
        const published = replyShell(rig.reply.windows, {
            ...rig.reply,
            transfers: [{ ...base, op: "op-m2", follow: false }],
            focusRequest: null,
        });
        applyWorldReply(rig.host, published, rig.observed, false);
        assert.equal(runtime.memberAttempted.has("op-m1/50"), true, "outstanding member attempt retains the spend");
        assert.equal(runtime.memberAttempted.has("op-m2/50"), true, "published transfer retains the spend");
        runtime.retained.members = [];
        const settled = replyShell(rig.reply.windows, { ...rig.reply, transfers: [], focusRequest: null });
        applyWorldReply(rig.host, settled, rig.observed, false);
        assert.equal(runtime.memberAttempted.has("op-m1/50"), false, "delivered attempt plus settled transfer retires the spend");
        assert.equal(runtime.memberAttempted.has("op-m2/50"), false, "settled transfer retires the spend");
    });

    it("proves a late-landed standalone view from live arrival and retires it once superseded", () => {
        // Claim 6 blocker: an accepted dispatch whose readback still
        // names the old workspace is unproven. When the native view
        // lands late (after readback), live arrival is the proof -
        // the guard must record it applied without a second write,
        // whether the op is republished or already settled absent.
        // The proven fence then retires when a newer view applies.
        const rig = followRig({ transferRetired: true });
        rig.reply.focusRequest = null;
        rig.reply.transfers = [{ op: "op-late-1", kind: "view", win: "", out: "o-A", ws: "ws-a2", follow: false, held: false, cmdSeq: null, parent: null }];
        rig.wsA2.activate = (): void => { rig.state.activateCalls += 1; };
        const first = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.deepEqual(first.views[0]?.post, { kind: "native", out: "o-A", ws: "wa1" }, "readback unlanded: unproven");
        assert.equal(rig.runtime.viewUnproven.has("op-late-1"), true, "unlanded dispatch arms unproven retention");
        // The activation lands late; the live view now shows the
        // target. Republication reaches the spend guard: no second
        // write, and live arrival proves the op applied.
        rig.state.view = { out: "o-A", ws: "wa2" };
        const republished = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1, "late landing never rewrites");
        assert.equal(republished.views.length, 0);
        assert.equal(rig.runtime.viewUnproven.has("op-late-1"), false, "live arrival proves the late-landed op");
        assert.equal(rig.state.dispatched.has("op-late-1"), true, "applied target retains the fence");
        // Core settles the landed flight: the op leaves transfers.
        const settled = replyShell(rig.reply.windows, { ...rig.reply, transfers: [], focusRequest: null });
        applyWorldReply(rig.host, settled, rig.observed, false);
        assert.equal(rig.state.dispatched.has("op-late-1"), true, "latest applied target stays fenced after settlement");
        // A newer view op for the same output applies: supersession
        // retires the late-landed fence.
        rig.state.view = { out: "o-A", ws: "wa1" };
        rig.wsA2.activate = (time: number): void => {
            rig.state.activateCalls += 1;
            rig.wsA2.activatedAt = time;
            rig.state.view = { out: "o-A", ws: "wa2" };
        };
        const transfer = rig.reply.transfers[0];
        assert.ok(transfer !== undefined);
        transfer.op = "op-late-2";
        const second = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(second.views.length, 1, "newer op dispatches and lands");
        const settled2 = replyShell(rig.reply.windows, { ...rig.reply, transfers: [], focusRequest: null });
        applyWorldReply(rig.host, settled2, rig.observed, false);
        assert.equal(rig.state.dispatched.has("op-late-1"), false, "superseded late-landed guard retires");
        assert.equal(rig.state.dispatched.has("op-late-2"), true, "latest applied target stays fenced");
    });

    it("holds a secondary-output view silently when the selector read is unreadable", () => {
        const rig = followRig({ selectorNull: true });
        // Re-home the view transfer onto the secondary output: an
        // unreadable selector reads restrictively, so the
        // proved-primary gate vetoes the activation entirely. The
        // wb1 object shares the rig activate counter, so a wrongly
        // admitted gate WOULD record a call.
        const wsB1 = new FakeWorkspace(5);
        wsB1.activate = (): void => { rig.state.activateCalls += 1; };
        rig.reply.workspaces.push({
            id: "ws-b1", out: "o-B", bind: "wb1",
            scope: { kind: "output", out: "o-B" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false,
        });
        const previousResolve = rig.host.resolveWorkspaceByNativeId;
        const host: ApplyHost = {
            ...rig.host,
            resolveWorkspaceByNativeId: (nativeId: string): WorkspaceLike | null =>
                nativeId === "wb1" ? (wsB1 as unknown as WorkspaceLike) : previousResolve(nativeId),
        };
        rig.reply.transfers = [{ op: "op-view-b", kind: "view", win: "", out: "o-B", ws: "ws-b1", follow: false, held: false, cmdSeq: null, parent: null }];
        rig.reply.outputs = [{ out: "o-B", view: "ws-b1", mode: "tiled", hold: "" }];
        rig.reply.focusRequest = null;
        const outcome = applyWorldReply(host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 0);
        assert.equal(outcome.views.length, 0);
    });

    it("does not resurrect a still-published same-op non-follow flight from frozen facts", () => {
        const rig = followRig();
        const transfer = rig.reply.transfers[0];
        assert.ok(transfer !== undefined && transfer.kind === "window");
        transfer.follow = false;
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 0);
        assert.equal(outcome.views.length, 0);
    });

    it("skips an already-showing frozen scope when choosing the pending follow candidate", () => {
        const rig = followRig({ transferRetired: true });
        const after = rig.reply.focusRequest?.afterShown;
        assert.ok(after !== null && after !== undefined);
        // Static secondary first (already showing under the static
        // rule), proved primary second (genuinely pending).
        after.views = [
            { out: "o-B", ws: "ws-b1" },
            { out: "o-A", ws: "ws-a2" },
        ];
        rig.reply.outputs.push({ out: "o-B", view: "ws-b1", mode: "tiled", hold: "" });
        rig.reply.workspaces.push({
            id: "ws-b1", out: "o-B", bind: "wb1",
            scope: { kind: "output", out: "o-B" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false,
        });
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 1);
        assert.equal(outcome.views.length, 1);
        assert.equal(outcome.views[0]?.out, "o-A");
        assert.equal(outcome.views[0]?.ws, "ws-a2");
    });

    it("holds a post-retirement follow view while any frozen member is unhomed", () => {
        const rig = followRig({ transferRetired: true, homed: false });
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 0);
        assert.equal(outcome.views.length, 0);
        assert.equal(outcome.focusFeedback, null);
        assert.equal(rig.win.activated, false);
        assert.equal(rig.state.dispatched.size, 0);
    });

    it("holds the follow view when reply.outputs.view no longer names the transfer target", () => {
        const rig = followRig({ outputsView: "ws-a1" });
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observed, false);
        assert.equal(rig.state.activateCalls, 0);
        assert.equal(outcome.views.length, 0);
        assert.equal(outcome.focusFeedback, null);
    });

    it("proves a static-secondary selected scope without a primary-labelled live view", () => {
        const win = new FakeWindow(50, "App", { x: 10, y: 39, width: 753, height: 975 }, null);
        const host = applyHost({
            windows: new Map<string, WindowLike>([["50", win]]),
            focused: null,
            scope: [],
            primaryOut: "o-A",
            primaryOnly: true,
            monitorIndexByOut: { "o-A": 0, "o-B": 1 },
            liveView: { out: "o-A", ws: "wa1" },
            liveMembership: (): { out: string; ws: string } | null => ({ out: "o-B", ws: "wb1" }),
        });
        // Matching-bind spend; the empty/mismatched-bind deferral is
        // covered by the static-bind test below.
        const row: WorldReply["windows"][number] = {
            win: "50", out: "o-B", ws: "ws-b1", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        };
        const reply = replyShell([row], {
            obs: "1762",
            workspaces: [
                { id: "ws-a1", out: "o-A", bind: "wa1", scope: { kind: "output", out: "o-A" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b1", out: "o-B", bind: "wb1", scope: { kind: "output", out: "o-B" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            outputs: [
                { out: "o-A", view: "ws-a1", mode: "tiled", hold: "" },
                { out: "o-B", view: "ws-b1", mode: "tiled", hold: "" },
            ],
            focusRequest: { kind: "window", id: "focus-9", target: "50", rev: "9", cause: "explicit-command", out: "o-B", ws: "ws-b1", cmdSeq: "9",
                afterShown: {
                    op: "op-9", obs: "1762",
                    members: [{ win: "50", out: "o-B", ws: "ws-b1" }],
                    views: [{ out: "o-B", ws: "ws-b1" }],
                    selected: [{ out: "o-B", ws: "ws-b1" }],
                    departing: [],
                },
            },
        });
        const observed = new Map([["50", observedFact("50", { x: 10, y: 39, w: 753, h: 975 })]]);
        const outcome = applyWorldReply(host, reply, observed, false);
        assert.equal(win.activated, true);
        assert.equal(outcome.focusFeedback?.disposition.kind, "called");
        assert.equal(outcome.focusFeedback?.arrival.length, 1);
        assert.deepEqual(outcome.focusFeedback?.arrival[0]?.home, { out: "o-B", ws: "wb1" });
        assert.equal(outcome.focusFeedback?.arrival[0]?.before.visible, true);
    });

    it("defers a static-secondary afterShown focus while bind is empty, then spends it on a matching bind", () => {
        const win = new FakeWindow(50, "App", { x: 10, y: 39, width: 753, height: 975 }, null);
        const host = applyHost({
            windows: new Map<string, WindowLike>([["50", win]]),
            focused: null,
            scope: [],
            primaryOut: "o-A",
            primaryOnly: true,
            monitorIndexByOut: { "o-A": 0, "o-B": 1 },
            liveView: { out: "o-A", ws: "wa1" },
            liveMembership: (): { out: string; ws: string } | null => ({ out: "o-B", ws: "wb1" }),
        });
        const observed = new Map([["50", observedFact("50", { x: 10, y: 39, w: 753, h: 975 })]]);
        const row: WorldReply["windows"][number] = {
            win: "50", out: "o-B", ws: "ws-b1", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        };
        const replyFor = (bind: string) => replyShell([row], {
            obs: "1762",
            workspaces: [
                { id: "ws-a1", out: "o-A", bind: "wa1", scope: { kind: "output", out: "o-A" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b1", out: "o-B", bind, scope: { kind: "output", out: "o-B" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            outputs: [
                { out: "o-A", view: "ws-a1", mode: "tiled", hold: "" },
                { out: "o-B", view: "ws-b1", mode: "tiled", hold: "" },
            ],
            focusRequest: { kind: "window", id: "focus-9", target: "50", rev: "9", cause: "explicit-command", out: "o-B", ws: "ws-b1", cmdSeq: "9",
                afterShown: {
                    op: "op-9", obs: "1762",
                    members: [{ win: "50", out: "o-B", ws: "ws-b1" }],
                    views: [{ out: "o-B", ws: "ws-b1" }],
                    selected: [{ out: "o-B", ws: "ws-b1" }],
                    departing: [],
                },
            },
        });
        const unbound = applyWorldReply(host, replyFor(""), observed, false);
        assert.equal(unbound.focusFeedback, null);
        assert.equal(win.activated, false);
        const mismatched = applyWorldReply(host, replyFor("wb-other"), observed, false);
        assert.equal(mismatched.focusFeedback, null);
        assert.equal(win.activated, false);
        const matched = applyWorldReply(host, replyFor("wb1"), observed, false);
        assert.equal(matched.focusFeedback?.disposition.kind, "called");
        assert.equal(win.activated, true);
    });

    it("labels an AllOutputs secondary follow view pre/post with the transfer output", () => {
        const wsB2 = new FakeWorkspace(7);
        const win = new FakeWindow(50, "App", { x: 10, y: 39, width: 753, height: 975 }, null);
        const state = {
            view: { out: "o-A", ws: "wb1" } as { out: string; ws: string } | null,
            membership: { out: "o-B", ws: "wb2" } as { out: string; ws: string } | null,
        };
        const base = applyHost({
            windows: new Map<string, WindowLike>([["50", win]]),
            focused: null,
            scope: [],
            primaryOut: "o-A",
            primaryOnly: false,
            monitorIndexByOut: { "o-A": 0, "o-B": 1 },
            workspaceObjects: { wb2: wsB2 as WorkspaceLike },
            liveView: { out: "o-A", ws: "wb1" },
            liveMembership: (): { out: string; ws: string } | null => state.membership,
        });
        const host: ApplyHost = {
            ...base,
            readLiveView: (): { out: string; ws: string } | null => state.view,
        };
        wsB2.activate = (): void => {
            wsB2.activatedAt = 42;
            state.view = { out: "o-A", ws: "wb2" };
        };
        const row: WorldReply["windows"][number] = {
            win: "50", out: "o-B", ws: "ws-b2", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        };
        const reply = replyShell([row], {
            obs: "1762",
            workspaces: [
                { id: "ws-b1", out: "o-B", bind: "wb1", scope: { kind: "output", out: "o-B" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b2", out: "o-B", bind: "wb2", scope: { kind: "output", out: "o-B" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            outputs: [{ out: "o-B", view: "ws-b2", mode: "tiled", hold: "" }],
            transfers: [{ op: "op-b2", kind: "window", win: "50", out: "o-B", ws: "ws-b2", follow: true, held: false, cmdSeq: "20", parent: null }],
        });
        const observed = new Map([["50", observedFact("50", { x: 10, y: 39, w: 753, h: 975 })]]);
        const outcome = applyWorldReply(host, reply, observed, false);
        assert.equal(wsB2.activatedAt, 42);
        assert.equal(outcome.views.length, 1);
        assert.deepEqual(outcome.views[0]?.pre, { kind: "native", out: "o-B", ws: "wb1" });
        assert.deepEqual(outcome.views[0]?.post, { kind: "native", out: "o-B", ws: "wb2" });
        assert.deepEqual(outcome.views[0]?.base, { kind: "native", out: "o-B", ws: "wb1" });
    });

    it("labels an AllOutputs secondary standalone view pre/post with the transfer output", () => {
        const wsB2 = new FakeWorkspace(7);
        const state = { view: { out: "o-A", ws: "wb1" } as { out: string; ws: string } | null };
        const base = applyHost({
            windows: new Map<string, WindowLike>(),
            focused: null,
            scope: [],
            primaryOut: "o-A",
            primaryOnly: false,
            monitorIndexByOut: { "o-A": 0, "o-B": 1 },
            workspaceObjects: { wb2: wsB2 as WorkspaceLike },
            liveView: { out: "o-A", ws: "wb1" },
        });
        const host: ApplyHost = {
            ...base,
            readLiveView: (): { out: string; ws: string } | null => state.view,
        };
        wsB2.activate = (): void => {
            wsB2.activatedAt = 42;
            state.view = { out: "o-A", ws: "wb2" };
        };
        const reply = replyShell([], {
            obs: "1762",
            workspaces: [
                { id: "ws-b1", out: "o-B", bind: "wb1", scope: { kind: "output", out: "o-B" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b2", out: "o-B", bind: "wb2", scope: { kind: "output", out: "o-B" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            outputs: [{ out: "o-B", view: "ws-b2", mode: "tiled", hold: "" }],
            transfers: [{ op: "op-vb2", kind: "view", win: "", out: "o-B", ws: "ws-b2", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(host, reply, new Map(), false);
        assert.equal(wsB2.activatedAt, 42);
        assert.equal(outcome.views.length, 1);
        assert.deepEqual(outcome.views[0]?.pre, { kind: "native", out: "o-B", ws: "wb1" });
        assert.deepEqual(outcome.views[0]?.post, { kind: "native", out: "o-B", ws: "wb2" });
    });

    it("proves an all-outputs secondary scope through the shared active native", () => {
        const win = new FakeWindow(50, "App", { x: 10, y: 39, width: 753, height: 975 }, null);
        const host = applyHost({
            windows: new Map<string, WindowLike>([["50", win]]),
            focused: null,
            scope: [],
            primaryOut: "o-A",
            primaryOnly: false,
            monitorIndexByOut: { "o-A": 0, "o-B": 1 },
            liveView: { out: "o-A", ws: "wb2" },
            liveMembership: (): { out: string; ws: string } | null => ({ out: "o-B", ws: "wb2" }),
        });
        const row: WorldReply["windows"][number] = {
            win: "50", out: "o-B", ws: "ws-b2", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        };
        const reply = replyShell([row], {
            obs: "1762",
            workspaces: [
                { id: "ws-a1", out: "o-A", bind: "wa1", scope: { kind: "output", out: "o-A" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b2", out: "o-B", bind: "wb2", scope: { kind: "output", out: "o-B" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            outputs: [
                { out: "o-A", view: "ws-a1", mode: "tiled", hold: "" },
                { out: "o-B", view: "ws-b2", mode: "tiled", hold: "" },
            ],
            focusRequest: { kind: "window", id: "focus-9", target: "50", rev: "9", cause: "explicit-command", out: "o-B", ws: "ws-b2", cmdSeq: "9",
                afterShown: {
                    op: "op-9", obs: "1762",
                    members: [{ win: "50", out: "o-B", ws: "ws-b2" }],
                    views: [{ out: "o-B", ws: "ws-b2" }],
                    selected: [{ out: "o-B", ws: "ws-b2" }],
                    departing: [],
                },
            },
        });
        const observed = new Map([["50", observedFact("50", { x: 10, y: 39, w: 753, h: 975 })]]);
        const outcome = applyWorldReply(host, reply, observed, false);
        assert.equal(win.activated, true);
        assert.equal(outcome.focusFeedback?.disposition.kind, "called");
        assert.equal(outcome.focusFeedback?.arrival.length, 1);
        assert.equal(outcome.focusFeedback?.arrival[0]?.before.visible, true);
        assert.deepEqual(outcome.focusFeedback?.arrival[0]?.home, { out: "o-B", ws: "wb2" });
    });
});

describe("capabilities and logging", () => {
    it("declares ProcessId unavailable and maps primary-only truthfully", () => {
        const caps = gnomeCapabilities(true, true);
        assert.equal(caps.nativeSelectorScope, "primary-only");
        assert.equal(caps.nativeDynamicRoster, true);
        assert.equal(caps.unavailableFacts.includes("processId"), true);
        assert.deepEqual(caps.unavailableFacts, ["privileged", "activationInhibited", "toolWindow", "owned", "executable", "processId", "activationPolicy", "layer", "shellSurface"]);
        assert.equal(gnomeIdentity().processId, null);
        assert.equal(caps.sharedNativeRoster, true);
        const caps2 = gnomeCapabilities(false, false);
        assert.equal(caps2.nativeSelectorScope, "all-outputs");
        assert.equal(caps2.nativeDynamicRoster, false);
        assert.equal(caps2.sharedNativeRoster, true);
    });

    it("gates debug lines behind debug-logging", () => {
        const lines: string[] = [];
        let enabled = false;
        const log = createOmnitilerLogger({ debugLogging: (): boolean => enabled, emit: (l: string): void => { lines.push(l); } });
        log.debug("hidden");
        log.info("shown");
        enabled = true;
        log.debug("now shown");
        assert.deepEqual(lines, ["[omnitiler] shown", "[omnitiler] debug: now shown"]);
    });

    it("logs one debug frame-write count per apply and no native window id on frame lines", () => {
        const lines: string[] = [];
        const log = createOmnitilerLogger({ debugLogging: (): boolean => true, emit: (l: string): void => { lines.push(l); } });
        const manager = new FakeManager(1);
        const win = new FakeWindow(30, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["30", win]]);
        const row = {
            win: "30", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200] as [number, number, number, number],
            frame_auth: "controlled" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
        };
        const host: ApplyHost = { ...applyHost({ windows, focused: null, scope: [] }), log };
        const outcome = applyWorldReply(host, replyShell([row]), new Map([["30", observedFact("30", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(win.moveCalls.length, 1);
        assert.equal(outcome.frames.length, 1);
        assert.deepEqual(lines.filter((l) => l.includes("frame-setter-writes-accepted")), ["[omnitiler] debug: event=frame-setter-writes-accepted count=1"]);
        // Second apply at target: already-at-target line, no count, and
        // no frame diagnostic line anywhere names the native window id.
        const before = lines.length;
        applyWorldReply(host, replyShell([row]), new Map([["30", observedFact("30", { x: 50, y: 50, w: 200, h: 200 })]]), false);
        const second = lines.slice(before);
        assert.deepEqual(second.filter((l) => l.includes("frame-setter-writes-accepted")), []);
        assert.ok(second.some((l) => l.includes("event=frame-already-at-target")));
        for (const line of lines) {
            assert.ok(!line.includes("win=30"), `frame line leaked native id: ${line}`);
        }
    });

    it("a throwing debug probe never aborts apply and skips the frame count line", () => {
        const lines: string[] = [];
        const log = {
            info: (): void => undefined,
            warn: (): void => undefined,
            debug: (m: string): void => { lines.push(m); },
            debugEnabled: (): boolean => { throw new Error("probe unreadable"); },
        };
        const manager = new FakeManager(1);
        const win = new FakeWindow(30, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["30", win]]);
        const row = {
            win: "30", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200] as [number, number, number, number],
            frame_auth: "controlled" as const, frame_hold: "" as const, member_auth: "controlled" as const, member_hold: "" as const,
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched" as const, visibility_hold: "" as const, state: [],
        };
        const host: ApplyHost = { ...applyHost({ windows, focused: null, scope: [] }), log };
        const outcome = applyWorldReply(host, replyShell([row]), new Map([["30", observedFact("30", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(win.moveCalls.length, 1);
        assert.equal(outcome.frames.length, 1);
        assert.deepEqual(lines.filter((l) => l.includes("count=")), []);
    });

    it("logs the dropped focus request at debug with its show-blocked cause, without window id", () => {
        const lines: string[] = [];
        const log = createOmnitilerLogger({ debugLogging: (): boolean => true, emit: (l: string): void => { lines.push(l); } });
        const manager = new FakeManager(1);
        const win = new FakeWindow(41, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        win.minimized = true;
        const windows = new Map<string, WindowLike>([["41", win]]);
        const reply = replyShell([{
            win: "41", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }], {
            focusRequest: { kind: "window", id: "fx-hidden", target: "41", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "7", afterShown: null },
        });
        const host: ApplyHost = { ...applyHost({ windows, focused: null, scope: [], liveView: { out: "o0", ws: "w0" } }), log };
        const outcome = applyWorldReply(host, reply, new Map([["41", observedFact("41", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(win.activated, false);
        assert.equal(outcome.focusFeedback?.disposition.kind, "not-called");
        assert.deepEqual(lines.filter((l) => l.includes("focus-request-dropped")), ["[omnitiler] debug: event=focus-request-dropped reason=focus-show-blocked cause=minimized"]);
        assert.ok(lines.every((l) => !l.includes("41")), `hidden focus line leaked native id: ${lines.join("|")}`);
    });

    it("logs accepted admissions from the trusted action set only, id-free", () => {
        const lines: string[] = [];
        const log = createOmnitilerLogger({ debugLogging: (): boolean => true, emit: (l: string): void => { lines.push(l); } });
        const state = createState();
        Object.assign(state, { log, captureWakeId: 424242 });
        const catalogToken = GNOME_SHORTCUT_TOKENS[0] as string;
        assert.equal(submitInlineCommand(state, cmdFocus("41"), catalogToken), true);
        assert.equal(submitInlineCommand(state, cmdFocus("41"), "pager"), true);
        assert.equal(submitInlineCommand(state, cmdFocus("41"), "app-menu"), true);
        assert.equal(submitInlineCommand(state, cmdFocus("41"), "hidden-activation:41:3"), true);
        // Arbitrary strings are never echoed: unknown actions and
        // id-bearing tokens both reduce to the closed unknown.
        assert.equal(submitInlineCommand(state, cmdFocus("41"), "totally-made-up-action"), true);
        assert.equal(submitInlineCommand(state, cmdFocus("41"), "focus-left:41"), true);
        assert.deepEqual(lines, [
            `[omnitiler] event=command-queued action=${catalogToken}`,
            "[omnitiler] event=command-queued action=select-workspace",
            "[omnitiler] event=command-queued action=toggle-workspace-tiling",
            "[omnitiler] event=command-queued action=hidden-activation-focus",
            "[omnitiler] event=command-queued action=unknown",
            "[omnitiler] event=command-queued action=unknown",
        ]);
    });

    it("warns with the actual reason when a hidden activation pick is refused", () => {
        const lines: string[] = [];
        const log = createOmnitilerLogger({ debugLogging: (): boolean => true, emit: (l: string): void => { lines.push(l); } });
        const manager = new FakeManager(1);
        const win = new FakeWindow(30, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const state = createState();
        Object.assign(state, {
            log,
            captureWakeId: 424243,
            ownedMode: true,
            visibilityArmed: true,
            visibility: {
                onLedgerDrop: null,
                isLedgered: (): boolean => true,
                isHeldNewcomer: (): boolean => false,
                userTimeOf: (): number => 41000,
                hideUserTimeOf: (): number => 40000,
            },
        });
        const activation = new GnomeHiddenActivation(state);
        activation.noteUserTime(win);
        // Fire only the deferred idle submit; the 1 s fallback
        // timeout must stay queued until the answer arrives.
        const due = gjsFake.glueQueue.filter((entry) => entry.kind === "idle");
        gjsFake.glueQueue = gjsFake.glueQueue.filter((entry) => entry.kind !== "idle");
        for (const entry of due) {
            entry.callback();
        }
        assert.equal(state.commandQueue.length, 1);
        const token = state.commandQueue[0]?.token ?? "";
        assert.match(token, /^hidden-activation:30:/);
        activation.noteAnswers([{ token }], [{ outcome: "failed", kind: "focus-refused", message: "focus-refused" }]);
        assert.deepEqual(
            lines.filter((l) => l.includes("hidden-activation-refused")),
            ["[omnitiler] warn: event=hidden-activation-refused reason=failed"],
        );
        assert.ok(lines.every((l) => !l.includes("hidden-activation:30")), `activation line leaked token id: ${lines.join("|")}`);
        activation.dispose();
    });

    it("keeps every emitted line single-line, marked, and bounded", () => {
        const lines: string[] = [];
        const log = createOmnitilerLogger({ debugLogging: (): boolean => true, emit: (l: string): void => { lines.push(l); } });
        log.info("first\nsecond\u0000third");
        log.warn(`long ${"x".repeat(600)}`);
        log.debug("debug\tvalue");
        assert.equal(lines.length, 3);
        assert.equal(lines[0], "[omnitiler] first second third");
        assert.ok(lines[1]?.startsWith("[omnitiler] warn: long "));
        assert.ok(lines[1]?.endsWith(" ...[truncated]"));
        assert.ok((lines[1]?.length ?? 0) <= 560, `warn line unbounded: ${lines[1]?.length}`);
        assert.equal(lines[2], "[omnitiler] debug: debug value");
        for (const line of lines) {
            assert.ok(line.startsWith("[omnitiler]"));
            assert.ok(!line.includes("\n"));
            assert.ok(!line.includes("\u0000"));
        }
    });
});
describe("DisplayConfig wire parsing", () => {
    it("joins monitors by connector at logical index 2, never by ordinal", () => {
        const indexByConnector = new Map<string, number>([["DP-2", 2], ["HDMI-1", 0]]);
        const rows = parseDisplayConfigMonitors([
            "7",
            [
                [["HDMI-1", "ACME", "MonA", "SA"], [], { primary: true }],
                [["DP-2", "ACME", "MonB", "SB"], [], {}],
            ],
            [],
            {},
        ], (connector: string): number => indexByConnector.get(connector) ?? -1);
        assert.ok(rows !== null);
        assert.equal(rows.length, 2);
        assert.equal(rows[0]?.connector, "HDMI-1");
        assert.equal(rows[0]?.monitorIndex, 0);
        assert.equal(rows[1]?.connector, "DP-2");
        assert.equal(rows[1]?.monitorIndex, 2);
    });

    it("skips malformed monitor rows and rejects a malformed tuple", () => {
        const rows = parseDisplayConfigMonitors([
            "7",
            [
                [["HDMI-1", "ACME", "MonA", "SA"], [], {}],
                ["bad"],
                "not-a-row",
            ],
            [],
            {},
        ], (): number => 0);
        assert.ok(rows !== null);
        assert.equal(rows.length, 1);
        assert.equal(rows[0]?.connector, "HDMI-1");
        assert.equal(parseDisplayConfigMonitors("nope", (): number => 0), null);
    });
    it("joins primary only on a proved monitor index, never fallback zero", () => {
        const rows = [
            { out: "o-a", monitorIndex: 0 },
            { out: "o-b", monitorIndex: 2 },
        ];
        assert.equal(primaryOutputId(rows, 2), "o-b");
        assert.equal(primaryOutputId(rows, 0), "o-a");
        assert.equal(primaryOutputId(rows, 1), undefined);
        assert.equal(primaryOutputId(rows, -1), undefined);
        assert.equal(primaryOutputId(rows, null), undefined);
        assert.equal(primaryOutputId(rows, "2"), undefined);
    });
    it("proves closure by roster/unmanaged witness and retains unreadable roster ids", () => {
        // b still roster-present but unreadable this round: retained, not closed.
        const t1 = nextEmittedTracking(["a", "b", "c"], ["a"], new Set(["a", "b"]), new Set());
        assert.deepEqual(t1.closed, ["c"]);
        assert.deepEqual(new Set(t1.next), new Set(["a", "b"]));
        // unmanaged witness closes even when roster-present.
        const t2 = nextEmittedTracking(["a", "b"], ["a"], new Set(["a", "b"]), new Set(["b"]));
        assert.deepEqual(t2.closed, ["b"]);
        assert.deepEqual(t2.next, ["a"]);
        // Newly appearing snapshot ids join tracking without closures.
        const t3 = nextEmittedTracking(["a"], ["a", "b"], new Set(["a", "b"]), new Set());
        assert.deepEqual(t3.closed, []);
        assert.deepEqual(new Set(t3.next), new Set(["a", "b"]));
    });
});

describe("deferred-commit Wayland layout readback", () => {
    // A Wayland size change is a configure: move_resize_frame does
    // not land it synchronously, so an immediate readback still
    // showing the pre-write dimensions is provably pre-commit, not
    // a clamp. The adapter reports readback null on the first such
    // attempt. With a readable clock, readback for the same
    // target/pre-dimensions waits >= 500 ms (matching core's
    // transient window), so a slow client settles without core
    // learning the pre-write size as a minimum. XWayland writes land
    // synchronously and always report real readback; move-only
    // writes (same dimensions) commit synchronously even on
    // Wayland; float-placement rows are unchanged.
    const WAYLAND = 0;
    const X11 = 1;

    function fixture(opts: { clientType?: number; deferred?: boolean; clock?: string; rect?: { x: number; y: number; w: number; h: number }; seq?: number }) {
        const manager = new FakeManager(1);
        const rect = opts.rect ?? { x: 0, y: 0, w: 956, h: 1000 };
        const win = new FakeWindow(opts.seq ?? 900, "App", { x: rect.x, y: rect.y, width: rect.w, height: rect.h }, manager.workspaces[0] as WorkspaceLike);
        win.clientType = opts.clientType ?? WAYLAND;
        win.deferred = opts.deferred ?? true;
        const windows = new Map<string, WindowLike>([[String(opts.seq ?? 900), win]]);
        const clock = { value: opts.clock ?? "1000" };
        const host = applyHost({ windows, focused: null, scope: [], nowMsClock: clock });
        const id = String(opts.seq ?? 900);
        const observed = new Map([[id, observedFact(id, rect)]]);
        const shrinkReply = (frame: [number, number, number, number], frameOp = ""): WorldReply => replyShell([{
            win: id, out: "o0", ws: "ws-a", alloc: frame, frame,
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: frameOp, floating: frameOp !== "", float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }]);
        return { win, clock, host, observed, id, shrinkReply, rect };
    }

    it("reports null readback on the first deferred Wayland shrink, then real readback after the client commits", () => {
        const f = fixture({});
        const out1 = applyWorldReply(f.host, f.shrinkReply([0, 0, 634, 1000]), f.observed, false);
        assert.equal(f.win.moveCalls.length, 1);
        assert.equal(out1.frames.length, 1);
        assert.equal(out1.frames[0]?.readback, null, "pre-commit readback must not ride as clamp proof");
        assert.deepEqual(f.win.rect, { x: 0, y: 0, width: 956, height: 1000 }, "deferred write has not landed");
        f.win.commitPending();
        assert.deepEqual(f.win.rect, { x: 0, y: 0, width: 634, height: 1000 });
        // Settled at target: a fresh reply needs no write at all.
        const settled = new Map([[f.id, observedFact(f.id, { x: 0, y: 0, w: 634, h: 1000 })]]);
        const out2 = applyWorldReply(f.host, f.shrinkReply([0, 0, 634, 1000]), settled, false);
        assert.equal(f.win.moveCalls.length, 1, "no duplicate write once committed");
        assert.equal(out2.frames.length, 0);
    });

    it("reports real readback on the >= 500 ms retry of a refused shrink, establishing the clamp", () => {
        const f = fixture({});
        const out1 = applyWorldReply(f.host, f.shrinkReply([0, 0, 634, 1000]), f.observed, false);
        assert.equal(out1.frames[0]?.readback, null);
        f.win.refusePending();
        f.clock.value = "1499";
        const early = applyWorldReply(f.host, f.shrinkReply([0, 0, 634, 1000]), f.observed, false);
        assert.equal(early.frames[0]?.readback, null, "499 ms retry still holds null");
        f.clock.value = "1500";
        const late = applyWorldReply(f.host, f.shrinkReply([0, 0, 634, 1000]), f.observed, false);
        assert.deepEqual(late.frames[0]?.readback, [0, 0, 956, 1000], "refusal at >= 500 ms reports the real frame");
        assert.equal(late.frames[0]?.attemptMs, "1500");
    });

    it("stays mature after the grace window: a third same-pair attempt still reports real readback", () => {
        const f = fixture({});
        assert.equal(applyWorldReply(f.host, f.shrinkReply([0, 0, 634, 1000]), f.observed, false).frames[0]?.readback, null);
        f.win.refusePending();
        f.clock.value = "1600";
        assert.deepEqual(applyWorldReply(f.host, f.shrinkReply([0, 0, 634, 1000]), f.observed, false).frames[0]?.readback, [0, 0, 956, 1000]);
        f.win.refusePending();
        f.clock.value = "5000";
        assert.deepEqual(applyWorldReply(f.host, f.shrinkReply([0, 0, 634, 1000]), f.observed, false).frames[0]?.readback, [0, 0, 956, 1000], "later matching attempts never re-enter the hold");
    });

    it("holds null across an unreadable-readback interlude without re-arming the grace window", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(903, "App", { x: 0, y: 0, width: 956, height: 1000 }, manager.workspaces[0] as WorkspaceLike);
        win.clientType = WAYLAND;
        win.deferred = true;
        const windows = new Map<string, WindowLike>([["903", win]]);
        const clock = { value: "1000" };
        let liveReadable = true;
        const base = applyHost({ windows, focused: null, scope: [], nowMsClock: clock });
        const originalFrameRect = win.get_frame_rect.bind(win);
        win.get_frame_rect = (): { x: number; y: number; width: number; height: number } => {
            if (!liveReadable) {
                throw new Error("no frame rect");
            }
            return originalFrameRect();
        };
        const host: typeof base = {
            ...base,
            readLiveFrame: (w: WindowLike) => liveReadable ? base.readLiveFrame(w) : null,
        };
        const row = (frame: [number, number, number, number]): WorldReply => replyShell([{
            win: "903", out: "o0", ws: "ws-a", alloc: frame, frame,
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }]);
        const observed = new Map([["903", observedFact("903", { x: 0, y: 0, w: 956, h: 1000 })]]);
        assert.equal(applyWorldReply(host, row([0, 0, 634, 1000]), observed, false).frames[0]?.readback, null);
        win.refusePending();
        const move = win.move_resize_frame.bind(win);
        win.move_resize_frame = (...args) => {
            move(...args);
            liveReadable = false;
        };
        clock.value = "1200";
        const blind = applyWorldReply(host, row([0, 0, 634, 1000]), observed, false);
        assert.equal(blind.frames[0]?.readback, null);
        win.refusePending();
        win.move_resize_frame = move;
        liveReadable = true;
        clock.value = "1600";
        assert.deepEqual(
            applyWorldReply(host, row([0, 0, 634, 1000]), observed, false).frames[0]?.readback,
            [0, 0, 956, 1000],
            "maturity is measured from the first held attempt, not the interlude",
        );
    });

    for (const [first, retry] of [["0", "100000"], ["5000", "0"], ["0", "0"]] as const) {
        it(`reports readback when the broker clock is zero (${first} -> ${retry})`, () => {
            const f = fixture({ clock: first });
            const reply = f.shrinkReply([0, 0, 634, 1000]);
            assert.equal(applyWorldReply(f.host, reply, f.observed, false).frames[0]?.readback, null);
            f.win.refusePending();
            f.clock.value = retry;
            assert.deepEqual(applyWorldReply(f.host, reply, f.observed, false).frames[0]?.readback, [0, 0, 956, 1000]);
        });
    }

    it("keeps holding null when a readable broker clock moves backwards", () => {
        const f = fixture({ clock: "5000" });
        const reply = f.shrinkReply([0, 0, 634, 1000]);
        applyWorldReply(f.host, reply, f.observed, false);
        f.win.refusePending();
        f.clock.value = "4000";
        assert.equal(applyWorldReply(f.host, reply, f.observed, false).frames[0]?.readback, null);
    });

    it("reports real readback for XWayland and unreadable client types even when the size stays unchanged", () => {
        for (const clientType of [X11, 99]) {
            const f = fixture({ clientType });
            const out = applyWorldReply(f.host, f.shrinkReply([0, 0, 634, 1000]), f.observed, false);
            assert.deepEqual(out.frames[0]?.readback, [0, 0, 956, 1000], `clientType ${clientType} keeps the real readback even on refusal`);
        }
        // Absent getter: legacy shell, fail open to real readback.
        const f = fixture({});
        Object.defineProperty(f.win, "get_client_type", { value: undefined });
        const out = applyWorldReply(f.host, f.shrinkReply([0, 0, 634, 1000]), f.observed, false);
        assert.deepEqual(out.frames[0]?.readback, [0, 0, 956, 1000]);
    });

    it("reports real readback for move-only Wayland writes and float-placement rows", () => {
        const move = fixture({ rect: { x: 0, y: 0, w: 956, h: 1000 } });
        const moved = applyWorldReply(move.host, move.shrinkReply([400, 0, 956, 1000]), move.observed, false);
        assert.deepEqual(moved.frames[0]?.readback, [400, 0, 956, 1000], "same dimensions commit synchronously");
        const floated = fixture({});
        const floatOut = applyWorldReply(floated.host, floated.shrinkReply([0, 0, 634, 1000], "place"), floated.observed, false);
        assert.deepEqual(floatOut.frames[0]?.readback, [0, 0, 956, 1000], "float-placement unchanged");
    });

    it("retires the held entry on target change and on observed dimension change", () => {
        const f = fixture({});
        applyWorldReply(f.host, f.shrinkReply([0, 0, 634, 1000]), f.observed, false);
        f.win.refusePending();
        f.clock.value = "2000";
        // New target dimensions restart the 500 ms window.
        f.win.deferred = true;
        const retargeted = applyWorldReply(f.host, f.shrinkReply([0, 0, 500, 1000]), f.observed, false);
        assert.equal(retargeted.frames[0]?.readback, null, "different target restarts the hold");
        f.win.refusePending();
        f.clock.value = "2600";
        const later = applyWorldReply(f.host, f.shrinkReply([0, 0, 500, 1000]), f.observed, false);
        assert.deepEqual(later.frames[0]?.readback, [0, 0, 956, 1000], "matures against the new target only");
        // Observed dimension change retires the hold: the client
        // committed at a clamped size between attempts.
        const g = fixture({ seq: 901 });
        applyWorldReply(g.host, g.shrinkReply([0, 0, 634, 1000]), g.observed, false);
        g.win.commitPending({ w: 800, h: 1000 });
        g.clock.value = "100000";
        const clamped = new Map([[g.id, observedFact(g.id, { x: 0, y: 0, w: 800, h: 1000 })]]);
        const out = applyWorldReply(g.host, g.shrinkReply([0, 0, 634, 1000]), clamped, false);
        assert.equal(out.frames[0]?.readback, null, "dimension change retires; new hold restarts");
    });

    it("discards held target A when a held B row is observed, even without a write", () => {
        // Core retains target dimensions in held rows, so a target
        // change is visible at apply entry even when this reply
        // actuates no write for the window (hold authority).
        const f = fixture({});
        applyWorldReply(f.host, f.shrinkReply([0, 0, 634, 1000]), f.observed, false);
        f.win.refusePending();
        f.clock.value = "100000";
        const heldB = replyShell([{
            win: f.id, out: "o0", ws: "ws-a", alloc: [0, 0, 500, 1000], frame: [0, 0, 500, 1000],
            frame_auth: "hold", frame_hold: "constraint-clamp", member_auth: "hold", member_hold: "",
            frame_op: "", floating: false, float_origin: "" as const, cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "" as const, state: [],
        }]);
        const heldOut = applyWorldReply(f.host, heldB, f.observed, false);
        assert.equal(heldOut.frames.length, 0, "held row actuates no write");
        assert.equal(f.win.moveCalls.length, 1);
        // Back to target A at a matured clock: the stale first
        // stamp must not be reused, so this attempt holds null again.
        f.win.deferred = true;
        const back = applyWorldReply(f.host, f.shrinkReply([0, 0, 634, 1000]), f.observed, false);
        assert.equal(back.frames[0]?.readback, null, "held B observation discards held A");
    });

    for (const episode of ["no frame", "float placement", "absent row", "state write"] as const) {
        it(`starts a new hold after ${episode} at an unchanged size`, () => {
            const f = fixture({});
            const target: [number, number, number, number] = [0, 0, 634, 1000];
            const tiled = f.shrinkReply(target);
            applyWorldReply(f.host, tiled, f.observed, false);
            f.win.refusePending();
            f.clock.value = "100000";
            const row = tiled.windows[0]!;
            const between = episode === "no frame" ? [{ ...row, frame: null }]
                : episode === "float placement" ? [{ ...row, frame: [0, 0, 956, 1000] as [number, number, number, number], frame_op: "place", floating: true }]
                : episode === "absent row" ? []
                : [{ ...row, state: [{ property: "fullscreen" as const, value: true, auth: "controlled" as const, reason: "" as const, cmdSeq: null }] }];
            const outcome = applyWorldReply(f.host, replyShell(between), f.observed, false);
            assert.equal(outcome.states.length, episode === "state write" ? 1 : 0);
            f.win.fullscreen = false;
            assert.deepEqual(f.win.rect, { x: 0, y: 0, width: 956, height: 1000 });
            const back = applyWorldReply(f.host, tiled, f.observed, false);
            assert.equal(back.frames[0]?.readback, null, "an old stamp must not mature a new resize");
        });
    }

    it("compares dimensions rather than origins when a Wayland size write moves before committing", () => {
        const f = fixture({});
        const move = f.win.move_resize_frame.bind(f.win);
        f.win.move_resize_frame = (userOp, x, y, w, h) => {
            move(userOp, x, y, w, h);
            f.win.rect.x = x;
            f.win.rect.y = y;
        };
        const first = applyWorldReply(f.host, f.shrinkReply([40, 50, 634, 1000]), f.observed, false);
        assert.equal(first.frames[0]?.readback, null);
        assert.deepEqual(f.win.rect, { x: 40, y: 50, width: 956, height: 1000 });
        f.clock.value = "1500";
        const observed = new Map([[f.id, observedFact(f.id, { x: 40, y: 50, w: 956, h: 1000 })]]);
        const retry = applyWorldReply(f.host, f.shrinkReply([80, 90, 634, 1000]), observed, false);
        assert.deepEqual(retry.frames[0]?.readback, [80, 90, 956, 1000], "origin-only changes keep the first stamp");
    });
});
