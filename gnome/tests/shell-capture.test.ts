// Extension enable/disable sequencing (capture/input subset)
// through the Node GJS shims: grab and focus-follows-cursor lanes,
// shortcut binding, capture-pause/generation fences, and
// Mutter-gate recovery. Split from shell-bridge.test.ts; see
// tests/support for the shared fakes and harness.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import Meta from "gi://Meta";
import type { WindowLike, WorkspaceLike } from "gi://Meta";
import type { WorldDragPreview, WorldReply } from "../../ts/world-client/src/index";
import OmnitilerExtension from "../src/extension";
import { GNOME_SHORTCUT_CATALOG } from "../src/shortcuts";
import { gjsFake } from "./gjs/state";
import { __appearPlanner, __completeNextPlannerCall, __fireCapturePause, __fireMutterChanged, __firePrepareForSleep, __vanishPlanner } from "./gjs/Gio";
import { __flushGlue, __pendingGlue } from "./gjs/GLib";
import { __fireOverview, __pressWmAction, __resetMain, __setSessionLocked, __setSessionLockUnreadable, layoutManager, overview } from "./gjs/main";
import { retireAuthority, unwireWindow, wireWindow } from "../src/capture-loop";
import { wireSignals } from "../src/signal-wiring";
import { captureObservation } from "../src/observe";
import { shellHost as productionShellHost } from "../src/shell-host";
import { cancelShowSettleWait, createState, type RuntimeState } from "../src/runtime-state";
import { BrokerEvalTransport, FakeDisplay, FakeLaters, FakeManager, FakeStage, FakeWindow, FakeWindowGroup, readyConfig, type FakeWorkspace } from "./support/shell-fakes";
import { Widget as FakeStWidget } from "./gjs/St";
import { acceptBaselineSettings, acceptCapture, acceptPlannerBind, acceptPlannerSettings, bootOwnedParked, bootParked, cleanGlobal, completeDisplayConfig, completePendingHandshake, drainPlannerCalls, drainPlannerToBroker, fakeSettings, fireMonitorsChanged, flushMicrotasks, grabEvent, installFakeGlobal, lastCaptureReply, m3PreviewWidget, firePointerInvalidated, omitCursorTrackerAccess, pendingPlannerBody, setMonitorConnectorIndex, shortcutSettings, waitForPendingPlannerBody, type BrokerReplyRecord } from "./support/shell-harness";

describe("extension enable/disable sequencing", () => {
    it("grab lifecycle rides started then released gesture rows", async () => {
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
        try {
            await bootParked(ext);
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            win.fire("position-changed", win as never);
            __flushGlue();
            await flushMicrotasks();
            const startedBody = pendingPlannerBody("DescribeWorld");
            const startedReport = startedBody.report as { gestureIngress?: Record<string, unknown>; gesture?: boolean };
            assert.equal(startedReport.gesture, true);
            // The position-changed evidence coalesced the started
            // row into its latest-wins updated form before this
            // first capture could ride it.
            assert.equal(startedReport.gestureIngress?.phase, "updated");
            assert.equal(startedReport.gestureIngress?.win, "71");
            await acceptCapture();
            // Terminal witness: BUTTON_RELEASE button 1 is the
            // currently dispatched event at grab-op-end.
            gjsFake.currentEvent = grabEvent(7, 1, 0);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const releasedBody = pendingPlannerBody("DescribeWorld");
            const releasedReport = releasedBody.report as { gestureIngress?: Record<string, unknown>; gesture?: boolean };
            assert.equal(releasedReport.gesture, false);
            assert.equal(releasedReport.gestureIngress?.phase, "released");
            assert.equal(releasedReport.gestureIngress?.win, "71");
            assert.equal(releasedReport.gestureIngress?.esc, false);
            await acceptCapture();
            // Escape path: KEY_PRESS Escape at grab end cancels.
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            win.fire("position-changed", win as never);
            __flushGlue();
            await flushMicrotasks();
            pendingPlannerBody("DescribeWorld");
            await acceptCapture();
            gjsFake.currentEvent = grabEvent(1, 0, 0xff1b);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const cancelledBody = pendingPlannerBody("DescribeWorld");
            const cancelledReport = cancelledBody.report as { gestureIngress?: Record<string, unknown> };
            assert.equal(cancelledReport.gestureIngress?.phase, "cancelled");
            assert.equal(cancelledReport.gestureIngress?.esc, true);
            await acceptCapture();
            // Unmanaging arrives before Mutter ends its drag, potentially
            // while a pointer release is still the current event.
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            win.fire("unmanaging", win as never);
            gjsFake.currentEvent = grabEvent(7, 1, 0);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            __flushGlue();
            await flushMicrotasks();
            const closedReport = pendingPlannerBody("DescribeWorld").report as { gestureIngress?: Record<string, unknown> };
            assert.equal(closedReport.gestureIngress?.phase, "cancelled");
            assert.equal(closedReport.gestureIngress?.esc, false);
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("grab-op-begin fences an in-flight ordinary reply: no frame writes, started row rides the fresh capture, queued outcome still retires", async () => {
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
        try {
            await bootParked(ext);
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            // An ordinary capture is in flight carrying one queued
            // inline command; its reply is held undelivered.
            assert.equal(__pressWmAction("workspace-select-2"), true);
            __flushGlue();
            await flushMicrotasks();
            const inFlight = pendingPlannerBody("DescribeWorld");
            const inFlightReport = inFlight.report as {
                gestureIngress?: Record<string, unknown>;
                windows?: Array<{ win?: string; out?: string }>;
            };
            assert.equal(inFlightReport.gestureIngress, undefined, "in-flight capture is ordinary (no gesture row)");
            const inFlightInline = inFlight.inlineCommands as Array<{ op: string }> | undefined;
            assert.deepEqual(inFlightInline?.map((cmd) => cmd.op), ["select-numbered"]);
            const out = inFlightReport.windows?.find((row) => row.win === "71")?.out;
            assert.ok(out !== undefined, "in-flight report carries the window output");
            const rectBefore = { ...win.rect };

            // The grab begins with no intervening window motion:
            // the grab-op-begin production signal alone must fence
            // the in-flight reply (advance the invalidation floor)
            // before that held reply lands.
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            // The armed gesture wake fires mid-flight: it tickets
            // in runCapture rather than starting a second flight,
            // and is not lost when the stale reply commits.
            __flushGlue();
            await flushMicrotasks();
            assert.equal(
                gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld" && !call.completed).length,
                1,
                "grab-begin coalesces behind the in-flight capture; no second flight starts",
            );

            // Deliver the old ready reply: it would write a tile
            // frame onto the grabbed window and settles the queued
            // command outcome.
            const windows: WorldReply["windows"] = [{
                win: "71", out, ws: "ws-a", alloc: null, frame: [25, 25, 250, 250],
                frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
                frame_op: "", floating: false, float_origin: "", cmdSeq: null,
                visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
            }];
            await acceptCapture({ windows, inlineResults: [{ outcome: "ready", result: null }] });
            assert.deepEqual(win.moveCalls, [], "stale pre-grab reply must not write frames to the dragged window");
            assert.deepEqual(win.rect, rectBefore, "stale pre-grab reply must not move the dragged window");

            // The stale round is covered by a fresh capture riding
            // the coalesced started row exactly once, and the queued
            // command settled by the stale reply is not resent.
            await flushMicrotasks();
            const fresh = pendingPlannerBody("DescribeWorld");
            const freshReport = fresh.report as { gestureIngress?: Record<string, unknown> };
            assert.equal(freshReport.gestureIngress?.phase, "started");
            assert.equal(freshReport.gestureIngress?.win, "71");
            const freshInline = fresh.inlineCommands as Array<{ op: string }> | undefined;
            assert.deepEqual(
                freshInline ?? [],
                [],
                "queued command outcome in the stale reply retires it; the fresh capture does not resend it",
            );
            const startedId = freshReport.gestureIngress?.id;
            await acceptCapture();
            await flushMicrotasks();
            const startedSends = gjsFake.plannerCalls
                .filter((call) => call.method === "DescribeWorld")
                .map((call) => {
                    const parsedBody = JSON.parse(call.body) as { report?: { gestureIngress?: { id?: string } } };
                    return parsedBody.report?.gestureIngress?.id;
                })
                .filter((id) => id !== undefined && id === startedId);
            assert.equal(startedSends.length, 1, "started row is carried exactly once");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("grabbed-window motion ticks during a flight coalesce into the tracker row instead of staling the covering reply", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        let pointer: [number, number] = [5, 5];
        scope.get_pointer = (): [number, number] => pointer;
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            const state = (ext as unknown as { _state: { log: { debug(message: string): void } } })._state;
            let staleCount = 0;
            const realDebug = state.log.debug.bind(state.log);
            state.log.debug = (message: string): void => {
                if (message.includes("event=capture-stale")) {
                    staleCount += 1;
                }
                realDebug(message);
            };
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            pointer = [9, 5];
            win.fire("position-changed", win as never);
            __flushGlue();
            await flushMicrotasks();
            const first = pendingPlannerBody("DescribeWorld");
            const firstReport = first.report as { gestureIngress?: Record<string, unknown> };
            assert.equal(firstReport.gestureIngress?.phase, "updated");
            assert.deepEqual(firstReport.gestureIngress?.cursor, [9, 5]);
            // A user command pressed mid-drag queues behind the
            // in-flight covering capture, in order.
            assert.equal(__pressWmAction("workspace-select-2"), true);
            // Motion ticks landing during the flight coalesce into
            // the tracker row: they must not advance the floor and
            // stale the reply the first tick already paid for.
            pointer = [30, 5];
            win.fire("position-changed", win as never);
            pointer = [40, 5];
            win.fire("position-changed", win as never);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(
                gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld" && !call.completed).length,
                1,
                "ticks during the flight start no second flight",
            );
            await acceptCapture();
            assert.equal(staleCount, 0, "the covering reply commits instead of landing stale");
            // The queued command rides the next capture in order,
            // carrying the latest coalesced row, never the stale one.
            const second = pendingPlannerBody("DescribeWorld");
            const secondReport = second.report as { gestureIngress?: Record<string, unknown> };
            assert.equal(secondReport.gestureIngress?.phase, "updated");
            assert.deepEqual(secondReport.gestureIngress?.cursor, [40, 5], "latest tick wins the row slot");
            const secondInline = second.inlineCommands as Array<{ op: string }> | undefined;
            assert.deepEqual(secondInline?.map((cmd) => cmd.op), ["select-numbered"]);
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
            // The terminal still rides its own capture after the end.
            gjsFake.currentEvent = grabEvent(7, 1, 0);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            __flushGlue();
            await flushMicrotasks();
            const terminal = pendingPlannerBody("DescribeWorld");
            const terminalReport = terminal.report as { gestureIngress?: Record<string, unknown> };
            assert.equal(terminalReport.gestureIngress?.phase, "released");
            assert.equal(terminalReport.gestureIngress?.win, "71");
            await acceptCapture();
            assert.equal(staleCount, 0);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("grab-op-begin in the idle case sends exactly one capture, via the armed wake", async () => {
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
        try {
            await bootParked(ext);
            const captureCount = (): number =>
                gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length;
            const before = captureCount();
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            await flushMicrotasks();
            assert.equal(captureCount(), before, "the floor-only fence itself sends no capture");
            __flushGlue();
            await flushMicrotasks();
            assert.equal(captureCount(), before + 1, "the armed wake sends exactly one capture");
            const bodyReport = pendingPlannerBody("DescribeWorld").report as { gestureIngress?: Record<string, unknown> };
            assert.equal(bodyReport.gestureIngress?.phase, "started");
            assert.equal(bodyReport.gestureIngress?.win, "71");
            await acceptCapture();
            await flushMicrotasks();
            assert.equal(captureCount(), before + 1, "no duplicate capture follows the idle grab-begin");
            assert.equal(
                gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld" && !call.completed).length,
                0,
            );
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("rowless grab-op-begin (unresolvable window) still sends exactly one covering capture, via the floor wake", async () => {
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
        try {
            await bootParked(ext);
            const captureCount = (): number =>
                gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length;
            const before = captureCount();
            // A window outside the live roster never resolves a
            // token, so grabBegin tracks the grab but offers no
            // started row and no row wake arms. The covering
            // capture can then only come from raiseInvalidFloor's
            // own scheduleCaptureWake: deleting that call leaves
            // this test with no capture at all.
            const foreign = new FakeWindow(72, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
            display.fire("grab-op-begin", display as never, foreign as never, 1 as never);
            await flushMicrotasks();
            assert.equal(captureCount(), before, "the floor-only fence itself sends no capture");
            __flushGlue();
            await flushMicrotasks();
            assert.equal(captureCount(), before + 1, "the floor wake sends exactly one covering capture");
            const bodyReport = pendingPlannerBody("DescribeWorld").report as { gestureIngress?: Record<string, unknown> };
            assert.equal(bodyReport.gestureIngress, undefined, "rowless begin: no started row rides the capture");
            await acceptCapture();
            await flushMicrotasks();
            assert.equal(captureCount(), before + 1, "no duplicate capture follows the rowless grab-begin");
            assert.equal(
                gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld" && !call.completed).length,
                0,
            );
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("managed title-only change does not capture; unrelated event refreshes native title", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(950, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            const capturesBefore = gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length;
            win.titleText = "Renamed by the app";
            win.fire("notify::title", win as never);
            await flushMicrotasks();
            assert.equal(
                gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length,
                capturesBefore,
                "title-only change must not start a capture",
            );
            // The next unrelated invalidation captures fresh
            // observation, and the new native title rides it.
            win.fire("position-changed", win as never);
            await flushMicrotasks();
            const refreshedReport = pendingPlannerBody("DescribeWorld").report as {
                windows?: Array<{ win?: string; title?: string }>;
            };
            const refreshed = refreshedReport.windows?.find((row) => row.win === "950");
            assert.equal(refreshed?.title, "Renamed by the app");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("title changes never invalidate; scope transitions stay structural", () => {
        const manager = new FakeManager(1);
        const state = createState();
        state.scope = ["OmniTilerTestWindow"];
        const rect = { x: 0, y: 0, width: 200, height: 200 };
        const foreign = new FakeWindow(901, "OmniTilerTitleProbe", rect, manager.workspaces[0] as WorkspaceLike);
        const scoped = new FakeWindow(902, "OmniTilerTestWindow", rect, manager.workspaces[0] as WorkspaceLike);
        wireWindow(state, foreign);
        wireWindow(state, scoped);
        try {
            // notify::title is not wired at all: churn from any
            // window, in or out of scope, must not advance either
            // counter (no capture, no structural fence).
            for (let i = 0; i < 2; i += 1) {
                foreign.fire("notify::title", foreign as never);
            }
            scoped.fire("notify::title", scoped as never);
            assert.equal(state.invalidCounter, 0);
            assert.equal(state.structuralCounter, 0);
            assert.equal(state.windowWiring.get(foreign)?.length, 13);
            // Scope transitions stay structural in both directions:
            // a wm-class change still fences and invalidates,
            // because the class may have moved the window into
            // (or out of) scope. Title edits on either side of the
            // transition remain silent.
            foreign.fire("notify::wm-class", foreign as never);
            assert.equal(state.structuralCounter, 1);
            assert.equal(state.invalidCounter, 1);
            foreign.appId = "OmniTilerTestWindow";
            foreign.fire("notify::title", foreign as never);
            assert.equal(state.invalidCounter, 1);
            foreign.appId = "OmniTilerTitleProbe";
            foreign.fire("notify::title", foreign as never);
            assert.equal(state.invalidCounter, 1);
            assert.equal(state.structuralCounter, 1);
        } finally {
            unwireWindow(state, foreign);
            unwireWindow(state, scoped);
        }
        // Unscoped production is the same: title churn is silent.
        const plain = createState();
        const other = new FakeWindow(903, "ForeignApp", rect, manager.workspaces[0] as WorkspaceLike);
        wireWindow(plain, other);
        try {
            other.fire("notify::title", other as never);
            assert.equal(plain.invalidCounter, 0);
            assert.equal(plain.structuralCounter, 0);
        } finally {
            unwireWindow(plain, other);
        }
    });

    it("production wireWindow marks an out-of-scope parent closed for the observe read", () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const manager = new FakeManager(1);
        const rect = { x: 0, y: 0, width: 200, height: 200 };
        const ws = manager.workspaces[0] as WorkspaceLike;
        const parent = new FakeWindow(961, "ForeignParent", rect, ws);
        const child = new FakeWindow(962, "App", rect, ws);
        child.windowType = 4;
        child.transientForWin = parent;
        const wins = [parent, child];
        const display = new FakeDisplay(manager, wins, child);
        const scopeG = installFakeGlobal(display, manager);
        const state = createState();
        state.scope = ["App"];
        try {
            // window-created wiring (wireWindow) is scope-blind:
            // the parent is wired (and so observed unmanaging)
            // even though it is never admitted to scope.
            wireWindow(state, parent);
            wireWindow(state, child);
            const host = productionShellHost(state);
            const row = (): { transient: boolean; transientFor: string | null; modal: boolean } => {
                const snap = captureObservation(host, [], readyConfig());
                assert.ok(snap !== null);
                const found = snap.windows.find((w) => w.win === "962");
                assert.ok(found !== undefined, "child captured");
                return { transient: found.transient, transientFor: found.transientFor, modal: found.modal };
            };
            assert.deepEqual(row(), { transient: true, transientFor: "961", modal: true });
            parent.fire("unmanaging", parent as never);
            assert.equal(state.unmanagedWindows.has(parent), true, "production wiring recorded the close");
            parent.destroyed = true;
            wins.splice(wins.indexOf(parent), 1);
            assert.equal(child.transientForWin, parent, "fixture: child retains its closed-parent pointer");
            assert.deepEqual(row(), { transient: true, transientFor: null, modal: true });
        } finally {
            unwireWindow(state, parent);
            unwireWindow(state, child);
            cleanGlobal(scopeG);
        }
    });

    it("late dialog and modal changes capture the new window type", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(951, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            // Mutter has no `modal` property: modality is a window type.
            for (const [type, modal] of [[Meta.WindowType.MODAL_DIALOG, true], [Meta.WindowType.NORMAL, false]] as const) {
                win.windowType = type;
                win.fire("notify::window-type", win as never);
                await flushMicrotasks();
                const report = pendingPlannerBody("DescribeWorld").report as {
                    windows?: Array<{ win?: string; modal?: boolean }>;
                };
                assert.equal(report.windows?.find((row) => row.win === "951")?.modal, modal);
                await acceptCapture();
            }
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("debug-logging gate is signal-driven, cached, and disconnected at teardown", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans: Record<string, boolean> = { "debug-logging": false };
        const gateHandlers = new Map<number, () => void>();
        const disconnected: number[] = [];
        let nextId = 0;
        let debugReads = 0;
        const originalConsoleLog = console.log;
        const lines: string[] = [];
        console.log = (...args: unknown[]): void => {
            lines.push(args.map((arg) => String(arg)).join(" "));
        };
        const baseSettings = shortcutSettings({}, booleans);
        gjsFake.settings = {
            ...baseSettings,
            get_boolean: (key: string): boolean => {
                if (key === "debug-logging") {
                    debugReads += 1;
                }
                return booleans[key] ?? false;
            },
            connect: (signal, handler) => {
                if (signal === "changed::debug-logging") {
                    nextId += 1;
                    gateHandlers.set(nextId, () => { handler(); });
                    return nextId;
                }
                return baseSettings.connect(signal, handler);
            },
            disconnect: (id) => {
                disconnected.push(id);
                gateHandlers.delete(id);
                baseSettings.disconnect(id);
            },
        };
        const manager = new FakeManager(1);
        const win = new FakeWindow(86, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const fireGate = (): void => {
            for (const handler of [...gateHandlers.values()]) {
                handler();
            }
        };
        const overviewLine = (): boolean => lines.some((line) => line.includes("[omnitiler] debug: event=overview-showing-writes-deferred"));
        const logInlineRefusal = async (): Promise<string[]> => {
            const start = lines.length;
            assert.equal(__pressWmAction("focus-left"), true);
            assert.equal(__pressWmAction("send-output-right"), true);
            __flushGlue();
            await flushMicrotasks();
            await acceptCapture({
                inlineResults: [
                    { outcome: "ready", result: null },
                    { outcome: "failed", kind: "view-output-unknown", message: "view-output-unknown" },
                ],
            });
            return lines.slice(start).filter((line) => line.includes("event=inline-command"));
        };
        try {
            await bootParked(ext);
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            assert.deepEqual(await logInlineRefusal(), [
                "[omnitiler] warn: event=inline-commands-failed count=1 total=2",
            ]);
            booleans["debug-logging"] = true;
            fireGate();
            assert.deepEqual(await logInlineRefusal(), [
                "[omnitiler] debug: event=inline-command-failed index=1 kind=view-output-unknown",
                "[omnitiler] warn: event=inline-commands-failed count=1 total=2",
            ]);
            booleans["debug-logging"] = false;
            fireGate();
            assert.equal(gateHandlers.size, 1, "exactly one instance gate handler must be connected");
            const gateId = [...gateHandlers.keys()][0] as number;
            const readsAfterBoot = debugReads;
            __fireOverview("showing");
            assert.equal(overviewLine(), false, `debug leaked while off: ${lines.join("|")}`);
            assert.equal(debugReads, readsAfterBoot, "debug path polled GSettings");

            booleans["debug-logging"] = true;
            fireGate();
            const readsAfterEnable = debugReads;
            __fireOverview("showing");
            assert.equal(overviewLine(), true, `debug missing while on: ${lines.join("|")}`);
            assert.equal(debugReads, readsAfterEnable, "debug path polled GSettings after enable");

            booleans["debug-logging"] = false;
            fireGate();
            lines.length = 0;
            __fireOverview("showing");
            assert.equal(overviewLine(), false, "debug stayed on after the signal turned it off");

            ext.disable();
            assert.ok(disconnected.includes(gateId), `gate not disconnected: ${disconnected.join(",")}`);
            assert.equal(gateHandlers.size, 0, "teardown left a live gate handler");
            booleans["debug-logging"] = true;
            fireGate();
            lines.length = 0;
            __fireOverview("showing");
            assert.equal(overviewLine(), false, "stale gate callback revived a debug line");
        } finally {
            console.log = originalConsoleLog;
            ext.disable();
            cleanGlobal(scope);
            console.log = originalConsoleLog;
        }
    });

    it("publishes focus-follows-cursor before capture and stops motion wakes on a live disable", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans = { "focus-follows-cursor": true };
        const changeHandlers: Array<() => void> = [];
        gjsFake.settings = {
            ...shortcutSettings({}, booleans),
            connect: (signal, handler) => {
                if (signal === "changed::focus-follows-cursor") {
                    changeHandlers.push(() => { handler(); });
                }
                return 1;
            },
        };
        const manager = new FakeManager(1);
        const win = new FakeWindow(84, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        let pointer: [number, number] = [10, 10];
        scope.get_pointer = (): [number, number] => pointer;
        // Stage pick: the window actor over win, null elsewhere.
        // The lane picks only at coalesced-check / capture time.
        let pickActor: unknown = null;
        scope.stage = { get_actor_at_pos: (): unknown => pickActor };
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            const ffcSettings = gjsFake.plannerCalls
                .filter((call) => call.method === "DiscoverWorld")
                .map((call) => JSON.parse(call.body) as { values?: Record<string, unknown> })
                .find((body) => body.values !== undefined && "focusFollowsCursor" in body.values);
            // The bind flight is the complete snapshot in one
            // message: FFC rides with the computational siblings.
            assert.equal(ffcSettings?.values?.["focusFollowsCursor"], true);
            assert.equal(ffcSettings?.values?.["gap"], 8);
            assert.equal(ffcSettings?.values?.["borderWidth"], 3);
            assert.equal(display.cursorTracker.subscriberCount(), 1);
            __flushGlue();
            await flushMicrotasks();
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                await acceptCapture();
            }
            win.fullscreen = true;
            win.fire("notify::fullscreen", win as never);
            assert.equal(display.cursorTracker.subscriberCount(), 0);
            await acceptCapture();
            win.fullscreen = false;
            win.fire("notify::fullscreen", win as never);
            assert.equal(display.cursorTracker.subscriberCount(), 1);
            await acceptCapture();

            pointer = [400, 300];
            const winActor = {
                get_meta_window: (): FakeWindow => win,
                get_parent: (): null => null,
            };
            pickActor = winActor;
            // The production ingress: a tracker invalidation
            // (the MOTION the old FIFO filter never saw) arms
            // one coalesced before-redraw check - no glue, no
            // capture yet.
            firePointerInvalidated(display);
            assert.equal(display.laters.pendingCount(), 1);
            assert.equal(__pendingGlue(), 0);
            display.modelShowPass();
            assert.equal(display.laters.pendingCount(), 0);
            assert.equal(__pendingGlue() >= 1, true);
            assert.equal(gjsFake.glueQueue.every((entry) => entry.kind === "idle"), true);
            __flushGlue();
            await flushMicrotasks();
            const body = pendingPlannerBody("DescribeWorld");
            const report = body.report as { cursor?: readonly [number, number] | null; cursorHit?: string | null };
            assert.deepEqual(report.cursor, [400, 300]);
            assert.equal(report.cursorHit, "84");
            assert.equal(gjsFake.glueQueue.every((entry) => entry.kind === "idle"), true);
            // A stationary re-invalidation (repick) enqueues one
            // check, but at redraw the sample still equals the
            // prior point: no pick, no wake, no second capture.
            firePointerInvalidated(display);
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            assert.equal(display.laters.pendingCount(), 0);
            assert.equal(__pendingGlue(), 0);
            await acceptCapture();
            booleans["focus-follows-cursor"] = false;
            assert.equal(changeHandlers.length, 1);
            changeHandlers[0]?.();
            assert.equal(display.cursorTracker.subscriberCount(), 0);
            __flushGlue();
            await flushMicrotasks();
            const update = pendingPlannerBody("DiscoverWorld");
            assert.equal(update.adapter, body.adapter);
            assert.equal(update.rev, "2");
            await acceptPlannerSettings(false);
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("focus-follows-cursor enable applies fullscreen suspension before arming tracking", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans = { "focus-follows-cursor": false };
        const changeHandlers: Array<() => void> = [];
        gjsFake.settings = {
            ...shortcutSettings({}, booleans),
            connect: (signal, handler) => {
                if (signal === "changed::focus-follows-cursor") {
                    changeHandlers.push(() => { handler(); });
                }
                return 1;
            },
        };
        const manager = new FakeManager(1);
        const win = new FakeWindow(84, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        win.fullscreen = true;
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            assert.equal(display.cursorTracker.subscriberCount(), 0);
            booleans["focus-follows-cursor"] = true;
            assert.equal(changeHandlers.length, 1);
            changeHandlers[0]?.();
            // The focused window is fullscreen: enabling FFC must
            // land suspended, so no tracker subscription arms.
            assert.equal(display.cursorTracker.subscriberCount(), 0);
            await flushMicrotasks();
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                await acceptCapture();
            }
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("startup with FFC already on seeds point and hit on the first capture, no null round", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans = { "focus-follows-cursor": true };
        gjsFake.settings = shortcutSettings({}, booleans);
        const manager = new FakeManager(1);
        const win = new FakeWindow(84, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [10, 10];
        const winActor = { get_meta_window: (): FakeWindow => win, get_parent: (): null => null };
        scope.stage = { get_actor_at_pos: (): unknown => winActor };
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            const first = gjsFake.plannerCalls.find((call) => call.method === "DescribeWorld");
            assert.ok(first !== undefined, "boot capture recorded");
            const report = (JSON.parse(first.body) as { report: { cursor?: unknown; cursorHit?: unknown } }).report;
            assert.deepEqual(report.cursor, [10, 10]);
            assert.equal(report.cursorHit, "84");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("enable transition: unsent null stays pending, accepted null is followed by exactly one seed capture", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans = { "focus-follows-cursor": false };
        const changeHandlers: Array<() => void> = [];
        gjsFake.settings = {
            ...shortcutSettings({}, booleans),
            connect: (signal, handler) => {
                if (signal === "changed::focus-follows-cursor") {
                    changeHandlers.push(() => { handler(); });
                }
                return 1;
            },
        };
        const manager = new FakeManager(1);
        const winA = new FakeWindow(84, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(85, "App", { x: 200, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const scope = installFakeGlobal(display, manager);
        let pointer: [number, number] = [10, 10];
        scope.get_pointer = (): [number, number] => pointer;
        const actorFor = (win: FakeWindow): unknown => ({ get_meta_window: (): FakeWindow => win, get_parent: (): null => null });
        scope.stage = { get_actor_at_pos: (_kind: number, x: number): unknown => actorFor(x < 200 ? winA : winB) };
        const ext = new OmnitilerExtension();
        const reportOf = (): { cursor?: readonly [number, number] | null; cursorHit?: string | null } =>
            pendingPlannerBody("DescribeWorld").report as { cursor?: readonly [number, number] | null; cursorHit?: string | null };
        try {
            await bootParked(ext);
            // Off-mode boot captures already rode the point, so
            // enabling owes the transition null.
            booleans["focus-follows-cursor"] = true;
            changeHandlers[0]?.();
            __flushGlue();
            await flushMicrotasks();
            await acceptPlannerSettings(true);
            __flushGlue();
            await flushMicrotasks();
            assert.deepEqual(reportOf().cursor, null, "transition capture rides cursor null");
            assert.ok(reportOf().cursorHit == null);
            // Unsent (transport failure): pending survives and the
            // next event-driven capture still rides null.
            assert.equal(__completeNextPlannerCall(new Error("Timeout was reached"), "DescribeWorld"), true);
            await flushMicrotasks();
            display.fire("notify::focus-window");
            __flushGlue();
            await flushMicrotasks();
            assert.deepEqual(reportOf().cursor, null, "unsent null stays pending");
            await acceptCapture();
            // Acknowledged: exactly one follow-up seed capture
            // follows with no new event, carrying point + hit.
            __flushGlue();
            await flushMicrotasks();
            assert.deepEqual(reportOf().cursor, [10, 10]);
            assert.equal(reportOf().cursorHit, "84");
            await acceptCapture();
            // One further pre-existing follow-up round (the
            // settings-landing ticket) may already be queued; it
            // idempotently re-seeds and then the lane parks.
            __flushGlue();
            await flushMicrotasks();
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                assert.deepEqual(reportOf().cursor, [10, 10]);
                assert.equal(reportOf().cursorHit, "84");
                await acceptCapture();
            }
            assert.equal(
                gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld" && !call.completed).length,
                0,
                "no further seed round follows",
            );
            // A later genuine entry delivers through the wake lane.
            pointer = [210, 10];
            firePointerInvalidated(display);
            display.modelShowPass();
            __flushGlue();
            await flushMicrotasks();
            assert.deepEqual(reportOf().cursor, [210, 10]);
            assert.equal(reportOf().cursorHit, "85");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("accepted transition null alone drives the seed follow-up (direct tracker seam)", async () => {
        // Arms the tracker transition directly, with no settings
        // flight in the driven capture: the ack ticket is the only
        // follow-up source that flight can produce.
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings({}, { "focus-follows-cursor": false });
        const manager = new FakeManager(1);
        const winA = new FakeWindow(84, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA], winA);
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [10, 10];
        const actorFor = (win: FakeWindow): unknown => ({ get_meta_window: (): FakeWindow => win, get_parent: (): null => null });
        scope.stage = { get_actor_at_pos: (): unknown => actorFor(winA) };
        const ext = new OmnitilerExtension();
        const reportOf = (): { cursor?: readonly [number, number] | null; cursorHit?: string | null } =>
            pendingPlannerBody("DescribeWorld").report as { cursor?: readonly [number, number] | null; cursorHit?: string | null };
        try {
            await bootParked(ext);
            const state = (ext as unknown as { _state: RuntimeState })._state;
            const tracker = state.inputTracker;
            assert.ok(tracker !== null);
            tracker.setFocusFollowsCursor(true);
            state.focusFollowsCursor = true;
            display.fire("notify::focus-window");
            await waitForPendingPlannerBody("DescribeWorld");
            assert.deepEqual(reportOf().cursor, null, "driven capture rides cursor null");
            await acceptCapture();
            await waitForPendingPlannerBody("DescribeWorld");
            assert.deepEqual(reportOf().cursor, [10, 10], "ack ticket alone follows with the seed");
            assert.equal(reportOf().cursorHit, "84");
            await acceptCapture();
            // One further pre-existing follow-up round may already
            // be queued; it idempotently re-seeds and then parks.
            __flushGlue();
            await flushMicrotasks();
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                assert.deepEqual(reportOf().cursor, [10, 10]);
                assert.equal(reportOf().cursorHit, "84");
                await acceptCapture();
            }
            assert.equal(
                gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld" && !call.completed).length,
                0,
                "no further seed round follows",
            );
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("fullscreen on, FFC off, then exit: off point rides and enable refreshes suspension before the seed", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans = { "focus-follows-cursor": true };
        const changeHandlers: Array<() => void> = [];
        gjsFake.settings = {
            ...shortcutSettings({}, booleans),
            connect: (signal, handler) => {
                if (signal === "changed::focus-follows-cursor") {
                    changeHandlers.push(() => { handler(); });
                }
                return 1;
            },
        };
        const manager = new FakeManager(1);
        const win = new FakeWindow(84, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        win.fullscreen = true;
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [10, 10];
        const winActor = { get_meta_window: (): FakeWindow => win, get_parent: (): null => null };
        scope.stage = { get_actor_at_pos: (): unknown => winActor };
        const ext = new OmnitilerExtension();
        const reportOf = (): { cursor?: readonly [number, number] | null; cursorHit?: string | null } =>
            pendingPlannerBody("DescribeWorld").report as { cursor?: readonly [number, number] | null; cursorHit?: string | null };
        try {
            await bootParked(ext);
            assert.equal(display.cursorTracker.subscriberCount(), 0, "fullscreen focus lands suspended");
            // FFC off under focused fullscreen: the default point
            // rides (no pick) instead of inheriting the stale
            // suspension flag forever.
            booleans["focus-follows-cursor"] = false;
            changeHandlers[0]?.();
            __flushGlue();
            await flushMicrotasks();
            await acceptPlannerSettings(false);
            __flushGlue();
            await flushMicrotasks();
            assert.deepEqual(reportOf().cursor, [10, 10]);
            assert.ok(reportOf().cursorHit == null);
            await acceptCapture();
            // Exit fullscreen while off, then enable: suspension
            // refreshes on enable, the transition null rides, and
            // the acknowledged null is followed by the seed capture.
            win.fullscreen = false;
            win.fire("notify::fullscreen", win as never);
            __flushGlue();
            await flushMicrotasks();
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                await acceptCapture();
            }
            booleans["focus-follows-cursor"] = true;
            changeHandlers[0]?.();
            display.fire("notify::focus-window");
            __flushGlue();
            await flushMicrotasks();
            await waitForPendingPlannerBody("DiscoverWorld");
            await acceptPlannerSettings(true);
            assert.equal(display.cursorTracker.subscriberCount(), 1, "enable after exit arms tracking");
            __flushGlue();
            await flushMicrotasks();
            assert.deepEqual(reportOf().cursor, null, "transition null after enable");
            await acceptCapture();
            __flushGlue();
            await flushMicrotasks();
            assert.deepEqual(reportOf().cursor, [10, 10], "follow-up seed capture");
            assert.equal(reportOf().cursorHit, "84");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("a missing cursor-tracker API fails FFC closed: no subscription, no cursor facts, tiling proceeds", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans = { "focus-follows-cursor": true };
        gjsFake.settings = shortcutSettings({}, booleans);
        const manager = new FakeManager(1);
        const win = new FakeWindow(84, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        omitCursorTrackerAccess(scope);
        let pointer: [number, number] = [10, 10];
        scope.get_pointer = (): [number, number] => pointer;
        scope.stage = { get_actor_at_pos: (): unknown => null };
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            // Settings still publish FFC=true (core accepts it);
            // only the ingress subscription is absent.
            const ffcSettings = gjsFake.plannerCalls
                .filter((call) => call.method === "DiscoverWorld")
                .map((call) => JSON.parse(call.body) as { values?: Record<string, unknown> })
                .find((body) => body.values !== undefined && "focusFollowsCursor" in body.values);
            assert.equal(ffcSettings?.values?.["focusFollowsCursor"], true);
            assert.equal(display.cursorTracker.connectCount, 0);
            // Even a fired invalidation reaches nobody, and an
            // unrelated capture carries no cursor authority.
            pointer = [400, 300];
            firePointerInvalidated(display);
            assert.equal(display.laters.pendingCount(), 0);
            assert.equal(__pendingGlue(), 0);
            display.fire("notify::focus-window");
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            const body = pendingPlannerBody("DescribeWorld");
            const report = body.report as { cursor?: unknown; cursorHit?: unknown };
            assert.deepEqual(report.cursor, [400, 300]);
            assert.ok(report.cursorHit == null);
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("a stationary pointer publishes the truthful hit on an unrelated capture (core crossing rule decides)", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans = { "focus-follows-cursor": true };
        gjsFake.settings = shortcutSettings({}, booleans);
        const manager = new FakeManager(1);
        const win = new FakeWindow(84, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        let pointer: [number, number] = [10, 10];
        scope.get_pointer = (): [number, number] => pointer;
        const winActor = {
            get_meta_window: (): FakeWindow => win,
            get_parent: (): null => null,
        };
        scope.stage = { get_actor_at_pos: (): unknown => winActor };
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            assert.equal(display.cursorTracker.subscriberCount(), 1);
            // No motion at all: a stationary repick enqueues a
            // check that redraw proves movement-free (no pick,
            // no wake), and the unrelated capture below publishes
            // the truthful hit over win; the core crossing rule
            // (no movement, no entry) mints no hover from it.
            firePointerInvalidated(display);
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            assert.equal(display.laters.pendingCount(), 0);
            display.fire("notify::focus-window");
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            const body = pendingPlannerBody("DescribeWorld");
            const report = body.report as { cursor?: readonly [number, number] | null; cursorHit?: string | null };
            assert.deepEqual(report.cursor, [10, 10]);
            assert.equal(report.cursorHit, "84");
            await acceptCapture();
            // Honest motion still works afterwards.
            pointer = [50, 50];
            firePointerInvalidated(display);
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            __flushGlue();
            await flushMicrotasks();
            const moved = pendingPlannerBody("DescribeWorld");
            const movedReport = moved.report as { cursor?: readonly [number, number] | null; cursorHit?: string | null };
            assert.deepEqual(movedReport.cursor, [50, 50]);
            assert.equal(movedReport.cursorHit, "84");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("lease gates shortcut binding; presses ride inline in order; failures retire", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        // Super+L proves the protected-chord refusal end to end:
        // the token is never probed and never added.
        gjsFake.settings = shortcutSettings({ "toggle-workspace-tiling": ["<Super>l"] });
        const manager = new FakeManager(1);
        const win = new FakeWindow(85, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __flushGlue();
            await flushMicrotasks();
            // Fail-closed: no bootstrap lease proof yet, no binds.
            assert.equal(gjsFake.wmAddLog.length, 0);
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.wmAddLog.includes("omnitiler-focus-left"), true);
            assert.equal(gjsFake.wmAddLog.includes("omnitiler-toggle-workspace-tiling"), false);
            assert.equal(display.acceleratorChords.length > 0, true);
            assert.equal(__pressWmAction("focus-left"), true);
            __flushGlue();
            await flushMicrotasks();
            const first = pendingPlannerBody("DescribeWorld");
            const inline1 = first.inlineCommands as Array<Record<string, unknown>>;
            assert.equal(inline1.length, 1);
            assert.equal(inline1[0]?.op, "focus-directional");
            assert.deepEqual(inline1[0]?.win, { currentFocus: true });
            // Second press while the first capture is in flight
            // coalesces behind it, preserving press order.
            assert.equal(__pressWmAction("move-right"), true);
            __flushGlue();
            await acceptCapture({
                inlineResults: [{ outcome: "failed", kind: "test", message: "boom" }],
            });
            const second = pendingPlannerBody("DescribeWorld");
            const inline2 = second.inlineCommands as Array<Record<string, unknown>>;
            assert.equal(inline2.length, 1);
            assert.equal(inline2[0]?.op, "move-directional");
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });

            assert.equal(__pressWmAction("focus-left"), true);
            __flushGlue();
            await flushMicrotasks();
            const timedOut = pendingPlannerBody("DescribeWorld");
            assert.equal(__completeNextPlannerCall(new Error("Timeout was reached"), "DescribeWorld"), true);
            await flushMicrotasks();
            assert.deepEqual(pendingPlannerBody("DescribeWorld"), timedOut);
            assert.equal(__completeNextPlannerCall("not-a-reply", "DescribeWorld"), true);
            await flushMicrotasks();
            // Exhausted exact replay is ambiguous admission: the
            // generation resets and rebinds, and the lost cut never
            // executes under the new generation (L4).
            pendingPlannerBody("DiscoverWorld");
            await acceptPlannerBind();
            assert.equal(pendingPlannerBody("DescribeWorld").inlineCommands, undefined);
            await acceptCapture();

            // Lease loss unbinds synchronously.
            __fireCapturePause(true);
            assert.equal(gjsFake.wmBindings.has("omnitiler-focus-left"), false);
            assert.equal(gjsFake.wmRemoveLog.includes("omnitiler-focus-left"), true);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("same-axis move setting rides shortcut moves live from extension settings", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const baseSettings = shortcutSettings();
        let sameAxis = "swap-with-neighbor";
        gjsFake.settings = {
            ...baseSettings,
            get_string: (key: string): string => (key === "move-same-axis" ? sameAxis : baseSettings.get_string(key)),
        };
        const manager = new FakeManager(1);
        const win = new FakeWindow(86, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(__pressWmAction("move-right"), true);
            __flushGlue();
            await flushMicrotasks();
            const first = pendingPlannerBody("DescribeWorld");
            const firstInline = first.inlineCommands as Array<Record<string, unknown>>;
            assert.equal(firstInline.length, 1);
            assert.equal(firstInline[0]?.op, "move-directional");
            assert.equal(firstInline[0]?.sameAxis, "swap-with-neighbor");
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
            // Live re-read per press (KDE parity) with the binder's
            // validated fallback: a non-swap token rides the default.
            sameAxis = "bogus";
            assert.equal(__pressWmAction("move-left"), true);
            __flushGlue();
            await flushMicrotasks();
            const second = pendingPlannerBody("DescribeWorld");
            const secondInline = second.inlineCommands as Array<Record<string, unknown>>;
            assert.equal(secondInline.length, 1);
            assert.equal(secondInline[0]?.op, "move-directional");
            assert.equal(secondInline[0]?.direction, "left");
            assert.equal(secondInline[0]?.sameAxis, "group-with-neighbor");
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("stale implicit cut refuses as foreground-changed; independent select survives", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const winA = new FakeWindow(961, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(962, "App", { x: 200, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            // Press on A, then an independent no-subject select, both
            // queued before any capture runs. The user then focuses
            // B (external transition) before the wake sends: the
            // implicit A press must refuse on the host and never
            // retarget B, while the select still rides.
            assert.equal(__pressWmAction("focus-right"), true);
            assert.equal(__pressWmAction("workspace-select-2"), true);
            display.focus = winB;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const body = pendingPlannerBody("DescribeWorld");
            const inline = body.inlineCommands as Array<Record<string, unknown>> | undefined;
            assert.deepEqual(
                inline?.map((cmd) => cmd.op),
                ["select-numbered"],
                `stale focus press must refuse without dropping the select: ${JSON.stringify(inline)}`,
            );
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("sends a queued shortcut even when the only monitor scale is unreadable", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const display = new FakeDisplay(manager, [], null);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            display.get_monitor_scale = (): number => { throw new Error("unreadable monitor scale"); };
            assert.equal(__pressWmAction("workspace-select-2"), true);
            __flushGlue();
            await flushMicrotasks();
            const body = pendingPlannerBody("DescribeWorld");
            const report = body.report as { screens: Array<{ scale: number | null }> };
            const inline = body.inlineCommands as Array<{ op: string }>;
            assert.deepEqual(report.screens.map((screen) => screen.scale), [null]);
            assert.deepEqual(inline.map((cmd) => cmd.op), ["select-numbered"]);
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("rapid same-focus presses share one CurrentFocus cut in one capture", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(963, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(__pressWmAction("focus-right"), true);
            assert.equal(__pressWmAction("focus-right"), true);
            assert.equal(__pressWmAction("move-left"), true);
            __flushGlue();
            await flushMicrotasks();
            const body = pendingPlannerBody("DescribeWorld");
            const inline = body.inlineCommands as Array<Record<string, unknown>>;
            assert.deepEqual(inline.map((cmd) => cmd.op), ["focus-directional", "focus-directional", "move-directional"]);
            for (const cmd of inline) {
                assert.deepEqual(cmd.win, { currentFocus: true });
            }
            await acceptCapture({
                inlineResults: [
                    { outcome: "ready", result: null },
                    { outcome: "ready", result: null },
                    { outcome: "ready", result: null },
                ],
            });
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("focusless workspace select and directional focus ride their lanes unsentenced by a focus stamp", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(965, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], null);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(__pressWmAction("workspace-select-2"), true);
            assert.equal(__pressWmAction("focus-right"), true);
            __flushGlue();
            await flushMicrotasks();
            const body = pendingPlannerBody("DescribeWorld");
            const inline = body.inlineCommands as Array<Record<string, unknown>>;
            assert.deepEqual(inline.map((cmd) => cmd.op), ["select-numbered", "focus-directional"]);
            assert.equal(inline[0]?.out, null);
            assert.equal(inline[0]?.index, 2);
            assert.deepEqual(inline[1]?.win, { currentFocus: true });
            await acceptCapture({
                inlineResults: [
                    { outcome: "ready", result: null },
                    { outcome: "ready", result: null },
                ],
            });
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("resize press index resets on a live focus change without enumerating windows", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const winA = new FakeWindow(967, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(968, "App", { x: 200, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(__pressWmAction("resize-grow-right"), true);
            assert.equal(__pressWmAction("resize-grow-right"), true);
            __flushGlue();
            await flushMicrotasks();
            const first = pendingPlannerBody("DescribeWorld");
            const firstInline = first.inlineCommands as Array<Record<string, unknown>>;
            assert.deepEqual(firstInline.map((cmd) => cmd.press), [0, 1]);
            await acceptCapture({
                inlineResults: [
                    { outcome: "ready", result: null },
                    { outcome: "ready", result: null },
                ],
            });
            // Bare live focus change: no signal, no capture, so the
            // stale last observation still names A. The next press
            // must read the live identity (and enumerate nothing).
            const listedBefore = display.listAllWindowsCalls;
            display.focus = winB;
            assert.equal(__pressWmAction("resize-grow-right"), true);
            assert.equal(display.listAllWindowsCalls, listedBefore, "resize press enumerated windows");
            __flushGlue();
            await flushMicrotasks();
            const second = pendingPlannerBody("DescribeWorld");
            const secondInline = second.inlineCommands as Array<Record<string, unknown>>;
            assert.deepEqual(secondInline.map((cmd) => cmd.press), [0], "live focus change must reset the press index");
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });
    it("adapter converts unreadable ungrab outcomes to binder-retained unknowns, never coercing them", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        // One configured action only, so probe ids and attempts are exact.
        const onlyFocusLeft: Record<string, string[]> = {};
        for (const entry of GNOME_SHORTCUT_CATALOG) {
            onlyFocusLeft[entry.token] = [];
        }
        onlyFocusLeft["focus-left"] = ["<Super>h"];
        gjsFake.settings = shortcutSettings(onlyFocusLeft);
        const manager = new FakeManager(1);
        const win = new FakeWindow(94, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const lines: string[] = [];
        const originalLog = console.log;
        console.log = (...args: unknown[]): void => {
            lines.push(args.map((arg) => String(arg)).join(" "));
        };
        const ungrabFailedLines = (): string[] =>
            lines.filter((line) => line.includes("event=shortcut-ungrab-failed"));
        const attemptsFor = (id: number): number =>
            display.ungrabAttempts.filter((attempt) => attempt === id).length;
        const resumeAndFlush = async (): Promise<void> => {
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
        };
        try {
            await bootParked(ext);
            __flushGlue();
            await flushMicrotasks();

            // Missing release surface: the adapter refuses before
            // grabbing, so no probe is acquired and nothing binds.
            Object.defineProperty(display, "ungrab_accelerator", {
                value: undefined,
                configurable: true,
                writable: true,
            });
            await resumeAndFlush();
            assert.deepEqual(display.acceleratorChords, [], "no grab is acquired without a release surface");
            assert.equal(gjsFake.wmAddLog.includes("omnitiler-focus-left"), false);
            assert.equal(display.ungrabAttempts.length, 0);
            assert.equal(
                lines.some((line) => line.includes("event=shortcut-refused token=focus-left status=refused-none")),
                true,
            );
            assert.deepEqual(ungrabFailedLines(), []);

            // Non-boolean result: the adapter throws and the binder
            // collector retains the exact probe id as unknown. A
            // coerced true/false would resolve in one attempt with
            // no warning and no retention blocking the next claim.
            Reflect.deleteProperty(display, "ungrab_accelerator");
            display.ungrabMode = "nonboolean";
            __fireCapturePause(true);
            await resumeAndFlush();
            assert.deepEqual(display.acceleratorChords, ["<Super>h"]);
            assert.equal(
                gjsFake.wmAddLog.filter((name) => name === "omnitiler-focus-left").length,
                1,
                "winner binds before its probe release is attempted",
            );
            const probeId = display.ungrabAttempts[0];
            assert.ok(probeId !== undefined, "release was attempted through the adapter");
            assert.equal(attemptsFor(probeId), 3, "unreadable result stays unknown through bounded retries");
            assert.deepEqual(ungrabFailedLines(), [
                `[omnitiler] warn: event=shortcut-ungrab-failed idx=${probeId}`,
            ]);
            assert.equal(lines.some((line) => line.includes("<Super>h")), false, "ungrab warning logs no chord");

            // Retention blocks a fresh claim on the chord while the
            // release stays unknown; retries warn only once per id.
            __fireCapturePause(true);
            assert.equal(attemptsFor(probeId), 6, "pause retries the retained id");
            assert.equal(ungrabFailedLines().length, 1, "warned once per id");
            await resumeAndFlush();
            assert.equal(attemptsFor(probeId), 9, "bind retries the retained id before probing");
            assert.deepEqual(display.acceleratorChords, ["<Super>h"], "no fresh grab on the retained chord");
            assert.equal(gjsFake.wmAddLog.filter((name) => name === "omnitiler-focus-left").length, 1);
            assert.equal(
                lines.some((line) => line.includes("event=shortcut-refused token=focus-left status=refused-conflict")),
                true,
            );

            // Recovery: a proved release resolves the retention and
            // the chord binds again within this binder instance.
            display.ungrabMode = "true";
            __fireCapturePause(true);
            assert.equal(attemptsFor(probeId), 10, "proved release resolves on the pause retry");
            await resumeAndFlush();
            assert.deepEqual(display.acceleratorChords, ["<Super>h", "<Super>h"]);
            assert.equal(gjsFake.wmAddLog.filter((name) => name === "omnitiler-focus-left").length, 2);
            assert.equal(attemptsFor(probeId + 1), 1, "proved release resolves on the first attempt");
            assert.equal(ungrabFailedLines().length, 1);
            __fireCapturePause(true);
            assert.equal(gjsFake.wmBindings.has("omnitiler-focus-left"), false);
        } finally {
            // Restore a proved surface before disable so its final
            // retry resolves any id still retained on failure paths.
            display.ungrabMode = "true";
            Reflect.deleteProperty(display, "ungrab_accelerator");
            console.log = originalLog;
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("capture-pause subscription precedes the handshake; binder unpauses only after baseline acceptance", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(95, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            ext.enable();
            await flushMicrotasks();
            // No planner at enable: the initial bind is deferred
            // until the transport reports ready, so no handshake
            // is burned against an absent owner.
            assert.equal(gjsFake.plannerCalls.length, 0, "no bind attempt before planner appearance");
            // Appearance is delivered synchronously by the fake
            // watcher, mirroring the transport installing the
            // capture-pause filter before appeared subscribers
            // run: the resume-first bind is already in flight in
            // the same turn, with the pause subscription live.
            __appearPlanner(":1.42");
            assert.equal(pendingPlannerBody("DiscoverWorld").type, "resume");
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.wmAddLog.length, 0, "baseline unaccepted: shortcuts stay paused despite the lease proof");
            await acceptPlannerBind();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.wmAddLog.includes("omnitiler-focus-left"), true, "acceptance unpauses from the recorded lease proof, no new unicast needed");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("bind exhaustion re-pauses shortcuts and a native event re-arms recovery", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(96, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            await flushMicrotasks();
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            // Exhaust the bounded bind: every handshake reply is
            // malformed, so the baseline never accepts.
            await drainPlannerCalls();
            await flushMicrotasks();
            assert.equal(gjsFake.wmAddLog.length, 0, "settings unaccepted after exhaustion: shortcuts stay paused");
            assert.equal(gjsFake.wmBindings.has("omnitiler-focus-left"), false);
            // Event-driven recovery survives the re-pause: the next
            // native event re-arms one bounded bind, and the
            // already-recorded lease proof unpauses on acceptance.
            display.fire("notify::focus-window");
            await flushMicrotasks();
            await acceptPlannerBind();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.wmAddLog.includes("omnitiler-focus-left"), true, "recovered bind unpauses shortcuts");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("generation teardown discards queued gesture rows; an active grab rides the rebind as barrier only", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(91, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [5, 5];
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            // A finished grab's terminal sits unacknowledged when
            // the generation tears down: it must not replay into
            // the next bind's first capture.
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            gjsFake.currentEvent = grabEvent(7, 1, 0);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            __fireMutterChanged("changed::dynamic-workspaces");
            await acceptPlannerBind();
            const afterTeardown = pendingPlannerBody("DescribeWorld").report as { gestureIngress?: unknown; gesture?: boolean };
            assert.equal(afterTeardown.gestureIngress, undefined);
            assert.equal(afterTeardown.gesture, false);
            await acceptCapture();

            // A grab still in flight across the teardown keeps the
            // native barrier (gesture:true, no ingress row) while
            // its queued started row is discarded.
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            __fireMutterChanged("changed::dynamic-workspaces");
            await acceptPlannerBind();
            const barrier = pendingPlannerBody("DescribeWorld").report as { gestureIngress?: unknown; gesture?: boolean };
            assert.equal(barrier.gesture, true);
            assert.equal(barrier.gestureIngress, undefined);
            await acceptCapture();

            // Ending the stale grab produces no released drop intent.
            gjsFake.currentEvent = grabEvent(7, 1, 0);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const staleEnd = pendingPlannerBody("DescribeWorld").report as { gestureIngress?: unknown; gesture?: boolean };
            assert.equal(staleEnd.gestureIngress, undefined);
            assert.equal(staleEnd.gesture, false);
            await acceptCapture();

            // A fresh grab after the stale one tracks normally.
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            gjsFake.currentEvent = grabEvent(7, 1, 0);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const fresh = pendingPlannerBody("DescribeWorld").report as { gestureIngress?: { phase?: string; id?: string; win?: string } };
            assert.equal(fresh.gestureIngress?.phase, "released");
            assert.equal(fresh.gestureIngress?.id, "3");
            assert.equal(fresh.gestureIngress?.win, "91");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("gesture overflow logs once per episode at capture and recovers after drain", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(92, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [5, 5];
        const ext = new OmnitilerExtension();
        const lines: string[] = [];
        const originalLog = console.log;
        console.log = (...args: unknown[]): void => {
            lines.push(args.map((arg) => String(arg)).join(" "));
        };
        const overflowLines = (): number =>
            lines.filter((line) => line.includes("event=gesture-ingress-overflow")).length;
        const fillPastBound = (): void => {
            for (let grab = 0; grab < 9; grab += 1) {
                display.fire("grab-op-begin", display as never, win as never, 1 as never);
                gjsFake.currentEvent = grabEvent(7, 1, 0);
                display.fire("grab-op-end", display as never, win as never, 1 as never);
                gjsFake.currentEvent = null;
            }
        };
        const drainCaptures = async (count: number): Promise<string[]> => {
            const ids: string[] = [];
            for (let index = 0; index < count; index += 1) {
                __flushGlue();
                await flushMicrotasks();
                const report = pendingPlannerBody("DescribeWorld").report as { gestureIngress?: { id?: string } };
                assert.ok(report.gestureIngress?.id !== undefined, `capture ${index} carries a gesture row`);
                ids.push(report.gestureIngress?.id as string);
                await acceptCapture();
            }
            return ids;
        };
        try {
            await bootParked(ext);
            fillPastBound();
            const firstEpisode = await drainCaptures(8);
            assert.deepEqual(firstEpisode, ["1", "2", "3", "4", "5", "6", "7", "8"]);
            assert.equal(overflowLines(), 1);
            fillPastBound();
            const secondEpisode = await drainCaptures(8);
            assert.deepEqual(secondEpisode, ["10", "11", "12", "13", "14", "15", "16", "17"]);
            assert.equal(overflowLines(), 2);
            ext.disable();
        } finally {
            console.log = originalLog;
            cleanGlobal(scope);
        }
    });

    it("focus-follows-cursor diagnostic and transport refusals never block capture; retries are per-event", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans = { "focus-follows-cursor": true };
        gjsFake.settings = shortcutSettings({}, booleans);
        const manager = new FakeManager(1);
        const win = new FakeWindow(93, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [10, 10];
        let pickCalls = 0;
        scope.stage = {
            get_actor_at_pos: (): null => {
                pickCalls += 1;
                return null;
            },
        };
        const ext = new OmnitilerExtension();
        const ffcSettingsCalls = (): number => gjsFake.plannerCalls
            .filter((call) => call.method === "DiscoverWorld")
            .filter((call) => {
                try {
                    const body = JSON.parse(call.body) as { values?: Record<string, unknown> };
                    return body.values !== undefined && "focusFollowsCursor" in body.values;
                } catch (error) {
                    void error;
                    return false;
                }
            }).length;
        try {
            __appearPlanner(":1.42");
            ext.enable();
            await flushMicrotasks();
            await completePendingHandshake();
            // The one bind publication is the complete snapshot:
            // FFC rides with its computational siblings.
            const ffc = pendingPlannerBody("DiscoverWorld");
            assert.equal((ffc.values as Record<string, unknown>)["focusFollowsCursor"], true);
            assert.equal((ffc.values as Record<string, unknown>)["gap"], 8);
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                type: "settings-reply", v: 4, adapter: ffc.adapter, gen: ffc.gen, req: ffc.req,
                rev: ffc.rev, status: "accepted",
                diagnostics: [{ key: "focusFollowsCursor", kind: "wrong-type" }],
            }), "DiscoverWorld"), true);
            await flushMicrotasks();
            // The snapshot accepted above (diagnostics keep the
            // sibling values), so capture proceeds in the same
            // bind flight with the tracker disarmed: no tracker
            // subscription and no pick, but the default cursor
            // point still rides for core output targeting.
            const refusedReport = pendingPlannerBody("DescribeWorld").report as { cursor?: unknown; cursorHit?: unknown };
            assert.deepEqual(refusedReport.cursor, [10, 10]);
            assert.ok(refusedReport.cursorHit == null);
            assert.equal(pickCalls, 0);
            assert.equal(display.cursorTracker.subscriberCount(), 0);
            assert.equal(ffcSettingsCalls(), 1);
            await acceptCapture();
            pendingPlannerBody("WaitWorldWake");

            // The next native event retries the publication once;
            // a transport refusal there likewise proceeds to capture.
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const retry = pendingPlannerBody("DiscoverWorld");
            assert.equal((retry.values as Record<string, unknown>)["focusFollowsCursor"], true);
            assert.equal((retry.values as Record<string, unknown>)["gap"], 8);
            assert.equal(__completeNextPlannerCall(new Error("Timeout was reached"), "DiscoverWorld"), true);
            await flushMicrotasks();
            const retryReport = pendingPlannerBody("DescribeWorld").report as { cursor?: unknown };
            assert.deepEqual(retryReport.cursor, [10, 10]);
            assert.equal(pickCalls, 0);
            assert.equal(display.cursorTracker.subscriberCount(), 0);
            assert.equal(ffcSettingsCalls(), 2);
            await acceptCapture();
            // No timer retries behind the events: idle glue only,
            // and no further publication attempt without an event.
            await flushMicrotasks();
            assert.equal(ffcSettingsCalls(), 2);
            assert.equal(gjsFake.glueQueue.every((entry) => entry.kind === "idle"), true);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("complete settings refusal blocks capture in bounded attempts, then a later event recovers", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(94, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const completeHandshake = async (): Promise<void> => {
            await completePendingHandshake();
        };
        try {
            __appearPlanner(":1.42");
            ext.enable();
            for (let attempt = 0; attempt < 3; attempt += 1) {
                await completeHandshake();
                await acceptBaselineSettings("stale");
            }
            await flushMicrotasks();
            // Bounded exhaustion: no capture was ever issued and
            // no self-retry is queued behind a timer.
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length, 0);
            // Resume-first adds one send to the first attempt only:
            // resume + 3x(handshake+settings) = 7, never a re-send.
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DiscoverWorld").length, 7);
            assert.equal(gjsFake.glueQueue.every((entry) => entry.kind === "idle"), true);

            // The next native event re-arms one bounded sequence;
            // with the snapshot accepted, capture resumes.
            display.fire("notify::focus-window");
            await acceptPlannerBind();
            pendingPlannerBody("DescribeWorld");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("losing the generation during focus-follows-cursor publication captures nothing under it", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans = { "focus-follows-cursor": true };
        gjsFake.settings = shortcutSettings({}, booleans);
        const manager = new FakeManager(1);
        const win = new FakeWindow(95, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            await flushMicrotasks();
            await completePendingHandshake();
            const ffc = pendingPlannerBody("DiscoverWorld");
            assert.equal((ffc.values as Record<string, unknown>)["focusFollowsCursor"], true);
            assert.equal((ffc.values as Record<string, unknown>)["gap"], 8);
            // Owner vanishes mid-publication; the accepted reply
            // lands in a lost generation and must not capture.
            __vanishPlanner();
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                type: "settings-reply", v: 4, adapter: ffc.adapter, gen: ffc.gen, req: ffc.req,
                rev: ffc.rev, status: "accepted", diagnostics: [],
            }), "DiscoverWorld"), true);
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length, 0);

            // A later appearance plus event rebinds cleanly.
            __appearPlanner(":1.42");
            display.fire("notify::focus-window");
            await acceptPlannerBind();
            pendingPlannerBody("DescribeWorld");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("unreadable Mutter gates between captures withhold the report (no guessed selector) and resume on recovery", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(96, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            const callsBefore = gjsFake.plannerCalls.length;
            const capturesBefore = gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length;
            gjsFake.mutterBooleansThrow = true;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsBefore);
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length, capturesBefore);

            gjsFake.mutterBooleansThrow = false;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            pendingPlannerBody("DescribeWorld");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("changed Mutter gates without a signal rebind under the new mode before any capture", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(97, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            const capturesBefore = gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length;
            gjsFake.mutterBooleans.set("dynamic-workspaces", false);
            display.fire("notify::focus-window");
            await flushMicrotasks();
            // No report rides the stale bound mode: the rebind
            // handshake declares the fresh gates first.
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length, capturesBefore);
            const { capabilities } = pendingPlannerBody("DiscoverWorld");
            assert.ok(capabilities && typeof capabilities === "object" && "nativeDynamicRoster" in capabilities);
            assert.equal((capabilities as Record<string, unknown>).nativeDynamicRoster, false);
            await acceptPlannerBind();
            pendingPlannerBody("DescribeWorld");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("non-lock disable requests shortcut preimage restore", async () => {
        gjsFake.reset();
        __resetMain();
        __setSessionLocked(false);
        layoutManager.monitors = [{}];
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const display = new FakeDisplay(manager, [], null);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            ext.disable();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.some((call) => call.method === "RestoreShortcutPreimage"), true);
            const hint = gjsFake.plannerCalls
                .filter((call) => call.method === "DiscoverWorld")
                .map((call) => JSON.parse(call.body) as Record<string, unknown>)
                .find((body) => body.type === "reset");
            assert.ok(hint !== undefined, "unlocked disable sends the reset hint");
            assert.equal(hint.gen, "gen-1");
            assert.equal(typeof hint.adapter, "string");
            assert.equal(typeof hint.req, "string");
        } finally {
            cleanGlobal(scope);
        }
    });

    it("locked disable does not request shortcut preimage restore", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const display = new FakeDisplay(manager, [], null);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __setSessionLocked(true);
            ext.disable();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.some((call) => call.method === "RestoreShortcutPreimage"), false);
            const hint = gjsFake.plannerCalls
                .filter((call) => call.method === "DiscoverWorld")
                .map((call) => JSON.parse(call.body) as Record<string, unknown>)
                .find((body) => body.type === "suspend-for-lock");
            assert.ok(hint !== undefined, "locked disable sends the suspend hint");
            assert.equal(hint.gen, "gen-1");
            assert.equal(typeof hint.adapter, "string");
            assert.equal(typeof hint.req, "string");
        } finally {
            cleanGlobal(scope);
        }
    });

    it("disable with a throwing lock read does not request shortcut preimage restore", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const display = new FakeDisplay(manager, [], null);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __setSessionLockUnreadable("throw");
            ext.disable();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.some((call) => call.method === "RestoreShortcutPreimage"), false);
            const hint = gjsFake.plannerCalls
                .filter((call) => call.method === "DiscoverWorld")
                .map((call) => JSON.parse(call.body) as Record<string, unknown>)
                .find((body) => body.type === "reset");
            assert.ok(hint !== undefined, "unreadable lock state resets, never suspends");
            assert.equal(hint.gen, "gen-1");
        } finally {
            cleanGlobal(scope);
        }
    });

    it("disable with an unknown (non-boolean) lock read does not request shortcut preimage restore", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const display = new FakeDisplay(manager, [], null);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __setSessionLockUnreadable("unknown");
            ext.disable();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.some((call) => call.method === "RestoreShortcutPreimage"), false);
            const hint = gjsFake.plannerCalls
                .filter((call) => call.method === "DiscoverWorld")
                .map((call) => JSON.parse(call.body) as Record<string, unknown>)
                .find((body) => body.type === "reset");
            assert.ok(hint !== undefined, "unknown lock state resets, never suspends");
            assert.equal(hint.gen, "gen-1");
        } finally {
            cleanGlobal(scope);
        }
    });

    it("paints the real broker's drop preview above the insertion neighbour", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const workspace = manager.workspaces[0] as WorkspaceLike;
        const mover = new FakeWindow(71, "App", { x: 0, y: 0, width: 960, height: 1040 }, workspace);
        const neighbour = new FakeWindow(72, "Neighbour", { x: 960, y: 0, width: 960, height: 1040 }, workspace);
        const display = new FakeDisplay(manager, [mover, neighbour], mover);
        const scope = installFakeGlobal(display, manager);
        const group = new FakeWindowGroup();
        group.insert_child_above(mover.get_compositor_private() as never, null);
        const neighbourActor = neighbour.get_compositor_private() as never;
        group.insert_child_above(neighbourActor, null);
        scope.window_group = group;
        const offset = [20, 10] as const;
        let pointer: [number, number] = [0, 0];
        scope.get_pointer = (): [number, number] => pointer;
        const widgetsBefore = FakeStWidget.instances.length;
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            assert.equal(lastCaptureReply(replies)["ready"], true);
            assert.ok(mover.rect.x !== neighbour.rect.x || mover.rect.y !== neighbour.rect.y, "broker settled two distinct tiles");

            pointer = [mover.rect.x + offset[0], mover.rect.y + offset[1]];
            display.fire("grab-op-begin", display as never, mover as never, 1 as never);
            __flushGlue();
            await drainPlannerToBroker(transport, replies);

            // Use the far edge of the settled neighbour to change the tile order.
            const { x, y, width, height } = neighbour.rect;
            pointer = mover.rect.x !== x
                ? [x + (mover.rect.x < x ? width - 10 : 10), y + Math.floor(height / 2)]
                : [x + Math.floor(width / 2), y + (mover.rect.y < y ? height - 10 : 10)];
            mover.rect = { ...mover.rect, x: pointer[0] - offset[0], y: pointer[1] - offset[1] };
            mover.fire("position-changed", mover as never);
            __flushGlue();
            await drainPlannerToBroker(transport, replies);

            const reply = lastCaptureReply(replies);
            const preview = reply["dragPreview"] as WorldDragPreview | null | undefined;
            assert.ok(preview != null, "broker returned a drop preview for the neighbour");
            assert.equal(preview.hover?.win, "71");
            assert.equal(preview.win, "72");
            assert.notEqual(preview.domainWs, "w0", "the broker's logical workspace is not the Shell workspace id");
            const widget = m3PreviewWidget(widgetsBefore);
            assert.ok(widget?.visible, "GNOME paints the broker preview without rewriting its wire fields");
            assert.deepEqual([widget.positionX, widget.positionY, widget.widthValue, widget.heightValue], preview.rect);
            const children = group.get_children() as unknown[];
            const neighbourIndex = children.indexOf(neighbourActor);
            assert.ok(neighbourIndex >= 0 && children.indexOf(widget) > neighbourIndex, "preview stacks above the neighbour");
        } finally {
            ext.disable();
            delete scope.window_group;
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("Super+F11 enters then exits fullscreen through the real broker", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const workspace = manager.workspaces[0] as WorkspaceLike;
        const win = new FakeWindow(71, "App", { x: 0, y: 0, width: 800, height: 600 }, workspace);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            assert.equal(win.fullscreen, false);

            // Entry: the broker reply's fullscreen target actuates.
            assert.equal(__pressWmAction("toggle-fullscreen"), true);
            __flushGlue();
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            assert.equal(win.fullscreen, true, "first press enters fullscreen");

            // Settle the entry attempt on a fresh capture, then exit:
            // the readable fullscreen row must report exitable so the
            // core exit gate passes instead of consuming state-unknown.
            display.fire("notify::focus-window");
            __flushGlue();
            await drainPlannerToBroker(transport, replies);
            assert.equal(__pressWmAction("toggle-fullscreen"), true);
            __flushGlue();
            await drainPlannerToBroker(transport, replies);
            assert.equal(win.fullscreen, false, "second press exits fullscreen");
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("toggle-maximize clears native fullscreen through the real broker", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const workspace = manager.workspaces[0] as WorkspaceLike;
        const win = new FakeWindow(71, "App", { x: 0, y: 0, width: 800, height: 600 }, workspace);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);

            assert.equal(__pressWmAction("toggle-fullscreen"), true);
            __flushGlue();
            await drainPlannerToBroker(transport, replies);
            assert.equal(win.fullscreen, true, "entered fullscreen");
            display.fire("notify::focus-window");
            __flushGlue();
            await drainPlannerToBroker(transport, replies);

            // Maximize on a fullscreen window clears the fullscreen
            // leg first; that clear needs the same exitable fact.
            assert.equal(__pressWmAction("toggle-maximize"), true);
            __flushGlue();
            await drainPlannerToBroker(transport, replies);
            assert.equal(win.fullscreen, false, "maximize press leaves fullscreen");
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("a stale crossing reply spends no focus; the fresh retry still carries the hit", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans = { "focus-follows-cursor": true };
        gjsFake.settings = shortcutSettings({}, booleans);
        const manager = new FakeManager(1);
        const workspace = manager.workspaces[0] as WorkspaceLike;
        const winA = new FakeWindow(71, "App", { x: 0, y: 0, width: 200, height: 200 }, workspace);
        const winB = new FakeWindow(72, "App", { x: 200, y: 0, width: 200, height: 200 }, workspace);
        const display = new FakeDisplay(manager, [winA, winB], winB);
        const scope = installFakeGlobal(display, manager);
        let pointer: [number, number] = [250, 50];
        scope.get_pointer = (): [number, number] => pointer;
        let pickActor: unknown = null;
        scope.stage = { get_actor_at_pos: (): unknown => pickActor };
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            assert.equal(lastCaptureReply(replies)["ready"], true);
            assert.equal(display.cursorTracker.subscriberCount(), 1);

            // Crossing onto winA: witness mints at redraw, the
            // woken capture C1 carries the winA hit.
            pickActor = { get_meta_window: (): FakeWindow => winA, get_parent: (): null => null };
            pointer = [50, 50];
            firePointerInvalidated(display);
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            __flushGlue();
            await flushMicrotasks();
            const c1 = gjsFake.plannerCalls.find((call) => call.method === "DescribeWorld" && !call.completed);
            assert.ok(c1 !== undefined);
            const c1Report = (JSON.parse(c1.body) as { report: { cursor?: unknown; cursorHit?: string | null } }).report;
            assert.equal(c1Report.cursorHit, "71");

            // The real broker commits C1; hold its bytes undelivered.
            const heldBytes = await transport.call("DescribeWorld", c1.body);
            const heldReply = JSON.parse(heldBytes) as Record<string, unknown>;
            assert.equal(heldReply["ready"], true);
            replies.push({ method: "DescribeWorld", reply: heldReply });

            // Advance the client floor between commit and delivery:
            // a native invalidation notes a newer watermark while C1
            // is still in flight, so the held reply arrives stale.
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(__completeNextPlannerCall(heldBytes, "DescribeWorld"), true);
            await flushMicrotasks();

            // Stale: nothing published, no native focus spent.
            assert.equal(winA.activated, false);

            // The queued ticket replays immediately as a fresh
            // capture; the witness survived the stale reply, so
            // the retry still carries the winA hit.
            __flushGlue();
            await flushMicrotasks();
            const retry = pendingPlannerBody("DescribeWorld");
            const retryReport = retry.report as { cursorHit?: string | null };
            assert.equal(retryReport.cursorHit, "71");

            await drainPlannerToBroker(transport, replies);
            const freshReply = lastCaptureReply(replies);
            assert.equal(freshReply["ready"], true);
            assert.equal(winA.activated, true, "fresh retry focuses winA through the real broker");
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("paints a cross-output preview after Mutter rehomes the grab onto a static secondary", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}, {}];
        gjsFake.settings = shortcutSettings();
        gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
        const manager = new FakeManager(1);
        const workspace = manager.workspaces[0] as WorkspaceLike;
        const mover = new FakeWindow(71, "App", { x: 20, y: 30, width: 200, height: 150 }, workspace);
        const neighbour = new FakeWindow(72, "Neighbour", { x: 1920, y: 0, width: 1280, height: 1024 }, workspace);
        neighbour.monitor = 1;
        neighbour.onAllWorkspaces = true;
        const display = new FakeDisplay(manager, [mover, neighbour], mover);
        display.monitorGeometries = [
            { x: 0, y: 0, width: 1920, height: 1080 },
            { x: 1920, y: 0, width: 1280, height: 1024 },
        ];
        const scope = installFakeGlobal(display, manager);
        setMonitorConnectorIndex("HDMI-1", 0);
        setMonitorConnectorIndex("DP-1", 1);
        const group = new FakeWindowGroup();
        const moverActor = mover.get_compositor_private() as never;
        const neighbourActor = neighbour.get_compositor_private() as never;
        group.insert_child_above(neighbourActor, null);
        group.insert_child_above(moverActor, neighbourActor);
        scope.window_group = group;
        let pointer: [number, number] = [40, 40];
        scope.get_pointer = (): [number, number] => pointer;
        const widgetsBefore = FakeStWidget.instances.length;
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"], ["DP-1", "ACME", "MonTwo", "S2"]]);
            await acceptPlannerBind();
            await acceptCapture();

            display.fire("grab-op-begin", display as never, mover as never, 1 as never);
            __flushGlue();
            await flushMicrotasks();
            await acceptCapture();
            pointer = [1960, 400];
            mover.rect = { ...mover.rect, x: 1940, y: 390 };
            mover.monitor = 1;
            mover.onAllWorkspaces = true;
            display.fire("window-left-monitor", display as never, 0 as never, mover as never);
            display.fire("window-entered-monitor", display as never, 1 as never, mover as never);
            mover.fire("position-changed", mover as never);
            // The second monitor signal supersedes the capture started by the first.
            await acceptCapture();

            const report = pendingPlannerBody("DescribeWorld").report as {
                native: Array<{ out: string; current: string }>;
                windows: Array<{ win: string; out: string; nativeWs: string; sticky: boolean | null }>;
                gestureIngress?: { id: string; phase: string };
            };
            const [source, domain] = report.native;
            assert.ok(source && domain, "the capture has both native rosters");
            assert.ok(report.gestureIngress, "the capture has an active gesture update");
            assert.equal(report.gestureIngress.phase, "updated");
            const observed = report.windows.find((row) => row.win === "71");
            assert.equal(observed?.out, domain.out);
            assert.equal(observed.nativeWs, domain.current);
            assert.equal(observed.sticky, null);
            const rect: [number, number, number, number] = [1920, 0, 640, 1024];
            await acceptCapture({
                workspaces: [source, domain].map(({ out, current }, index) => ({
                    id: index === 0 ? "source-ws" : "domain-ws", out, bind: current, scope: { kind: "output", out },
                    order: 0, mode: "tiled", exist: true, hold: "", trailing: false,
                })),
                presentation: {
                    foreground: "71",
                    border: { visible: false, reason: "no-target", subject: null, outsets: null, width: null, radius: null, witness: null },
                    underlay: { status: "hidden", reason: "idle", baseRev: null },
                    rev: "1", suspendedOutput: null, pager: [],
                },
                dragPreview: {
                    id: report.gestureIngress.id, rev: "1",
                    sourceOut: source.out, sourceWs: "source-ws", domainOut: domain.out, domainWs: "domain-ws",
                    rect, win: "72",
                    hover: {
                        domainOut: source.out, domainWs: "source-ws", leaf: "71", win: "71",
                        rev: "1", prior: null, priorOut: domain.out, priorWs: "domain-ws",
                    },
                },
            });
            const widget = m3PreviewWidget(widgetsBefore);
            assert.ok(widget?.visible, "the fresh preview paints despite the native monitor change");
            assert.deepEqual([widget.positionX, widget.positionY, widget.widthValue, widget.heightValue], rect);
            const children = group.get_children() as unknown[];
            const moverIndex = children.indexOf(moverActor);
            const neighbourIndex = children.indexOf(neighbourActor);
            assert.ok(neighbourIndex >= 0 && moverIndex > neighbourIndex && children.indexOf(widget) > moverIndex);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    // Core clear through runCapture: the reply carries the core
    // sole-close clear (positive-close, cmdSeq null); the capture
    // epoch fence decides the spend. A broken epoch (a focus
    // transition landed after the exact cut, same-window ABA
    // included) stands the spend down with no unset.
    async function soleCloseClearRig(
        breakEpoch: boolean,
        mode: "spend" | "unknown-then-spend" = "spend",
    ): Promise<number> {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}, {}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const workspace = manager.workspaces[0] as WorkspaceLike;
        const sole = new FakeWindow(71, "Sole", { x: 20, y: 30, width: 200, height: 150 }, workspace);
        const foreign = new FakeWindow(72, "Foreign", { x: 1960, y: 30, width: 200, height: 150 }, workspace);
        foreign.monitor = 1;
        const display = new FakeDisplay(manager, [sole, foreign], sole);
        display.monitorGeometries = [
            { x: 0, y: 0, width: 1920, height: 1080 },
            { x: 1920, y: 0, width: 1280, height: 1024 },
        ];
        const scope = installFakeGlobal(display, manager);
        setMonitorConnectorIndex("HDMI-1", 0);
        setMonitorConnectorIndex("DP-1", 1);
        let unsetCalls = 0;
        Object.assign(display, {
            unset_input_focus: (): void => {
                unsetCalls += 1;
                display.focus = null;
            },
        });
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"], ["DP-1", "ACME", "MonTwo", "S2"]]);
            await acceptPlannerBind();
            await acceptCapture();
            assert.equal(unsetCalls, 0, "first publication clears nothing");
            sole.fire("unmanaging", sole as never);
            display.windows = display.windows.filter((win) => win !== sole);
            display.focus = foreign;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const sentReport = pendingPlannerBody("DescribeWorld").report as { closed?: string[]; focused?: string };
            assert.deepEqual(sentReport.closed, ["71"], "the sole close rides positive evidence");
            assert.equal(sentReport.focused, "72");
            if (breakEpoch) {
                // Two intervening transitions (foreign -> other ->
                // foreign) break the capture epoch exactly as the
                // synchronous focus signal would, before apply.
                const extWithState = ext as unknown as { readonly _state: RuntimeState };
                extWithState._state.focusBreakEpoch += 2;
            }
            const clearReply = {
                focusRequest: {
                    kind: "clear", id: "focus-2", rev: "2", cause: "positive-close",
                    out: "o0", ws: "ws-a", cmdSeq: null, afterShown: null,
                },
            } as const;
            if (mode === "unknown-then-spend") {
                const originalGetFocus = display.get_focus_window.bind(display);
                display.get_focus_window = (): never => { throw new Error("focus unreadable"); };
                await acceptCapture(clearReply);
                assert.equal(unsetCalls, 0, "unknown live foreground defers the clear unspent");
                display.get_focus_window = originalGetFocus;
                // An ordinary later capture re-emits the retained
                // clear; the readable foreground still equals the
                // cut, so it spends exactly once.
                display.fire("notify::focus-window");
                await flushMicrotasks();
                await acceptCapture(clearReply);
                assert.equal(unsetCalls, 1, "ordinary capture after the unknown read spends the retained clear");
                assert.equal(display.focus, null);
                return unsetCalls;
            }
            await acceptCapture(clearReply);
            return unsetCalls;
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    }

    it("core sole-close clear through runCapture unfocuses the foreign fallback exactly once", async () => {
        assert.equal(await soleCloseClearRig(false), 1, "intact epoch spends the core clear");
    });

    it("core sole-close clear through runCapture stands down on a broken focus epoch (ABA)", async () => {
        assert.equal(await soleCloseClearRig(true), 0, "broken epoch refuses the clear superseded, no unset");
    });

    it("core sole-close clear through runCapture defers on unknown foreground, then spends on the next ordinary capture", async () => {
        assert.equal(await soleCloseClearRig(false, "unknown-then-spend"), 1, "unknown foreground defers unspent, retained clear spends when readable");
    });

    it("sole close in owned mode clears the foreign fallback despite a suppressed off-view window", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}, {}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const workspace = manager.workspaces[0] as WorkspaceLike;
        const sole = new FakeWindow(71, "Sole", { x: 20, y: 30, width: 200, height: 150 }, workspace);
        const foreign = new FakeWindow(72, "Foreign", { x: 1960, y: 30, width: 200, height: 150 }, workspace);
        foreign.monitor = 1;
        const offView = new FakeWindow(73, "OffView", { x: 300, y: 30, width: 200, height: 150 }, workspace);
        const display = new FakeDisplay(manager, [sole, foreign, offView], sole);
        display.monitorGeometries = [
            { x: 0, y: 0, width: 1920, height: 1080 },
            { x: 1920, y: 0, width: 1280, height: 1024 },
        ];
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [100, 100];
        setMonitorConnectorIndex("HDMI-1", 0);
        setMonitorConnectorIndex("DP-1", 1);
        let unsetCalls = 0;
        Object.assign(display, {
            unset_input_focus: (): void => {
                unsetCalls += 1;
                display.focus = null;
            },
        });
        const ext = new OmnitilerExtension();
        try {
            await bootOwnedParked(ext);
            // Complete the boot DisplayConfig fetch so later
            // captures are complete and join outputs through the
            // proved connector roster (owned-hotplug rig pattern).
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"], ["DP-1", "ACME", "MonTwo", "S2"]]);
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            // Baseline accepted publication on the proved roster:
            // a complete capture still focused on the sole window,
            // so the closing cut's prior focus names this output.
            display.fire("notify::focus-window");
            for (let attempt = 0; attempt < 12; attempt += 1) {
                await flushMicrotasks();
                __flushGlue();
                if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                    break;
                }
                display.fire("notify::focus-window");
            }
            const baselineReport = pendingPlannerBody("DescribeWorld").report as { complete?: boolean; focused?: string };
            assert.equal(baselineReport.complete, true, "baseline capture is complete");
            assert.equal(baselineReport.focused, "71", "baseline focus is the sole window");
            await acceptCapture();
            assert.equal(unsetCalls, 0, "baseline publication clears nothing");
            // Settle any follow-up capture the baseline reply owed
            // so the closing capture below is the first in flight.
            for (let attempt = 0; attempt < 8; attempt += 1) {
                await flushMicrotasks();
                __flushGlue();
                await flushMicrotasks();
                if (!gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                    break;
                }
                await acceptCapture();
            }
            assert.equal(
                gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed),
                false, "no capture in flight before the close",
            );
            assert.equal(unsetCalls, 0, "settled baseline publications clear nothing");
            // Test-only reach into the extension's runtime state.
            const extWithState = ext as unknown as { readonly _state: RuntimeState };
            const state = extWithState._state;
            // Actual tiler hide: the off-view window is ledger-
            // suppressed on the same native workspace, so the
            // exact sent capture must not read it as a survivor
            // on the closing display's shown view.
            assert.equal(state.visibility?.hideFamilyContaining(offView as unknown as WindowLike), true);
            assert.equal(offView.mappedInhibitCount, 1, "off-view window really inhibited");
            assert.equal(state.visibility?.isLedgered(offView as unknown as WindowLike), true);
            display.modelShowPass();
            sole.fire("unmanaging", sole as never);
            display.windows = display.windows.filter((win) => win !== sole);
            display.focus = foreign;
            display.fire("notify::focus-window");
            for (let attempt = 0; attempt < 12; attempt += 1) {
                await flushMicrotasks();
                __flushGlue();
                if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                    break;
                }
                display.fire("notify::focus-window");
            }
            const sentReport = pendingPlannerBody("DescribeWorld").report as {
                closed?: string[];
                complete?: boolean;
                focused?: string;
                windows?: Array<{
                    win?: string;
                    out?: string;
                    visibility?: { visible?: boolean; suppressionOwned?: boolean };
                }>;
            };
            assert.deepEqual(sentReport.closed, ["71"], "the sole close rides positive evidence");
            assert.equal(sentReport.complete, true, "closing capture is complete");
            assert.equal(sentReport.focused, "72", "B is the host fallback on the other display");
            const offViewRow = sentReport.windows?.find((row) => row.win === "73");
            assert.equal(offViewRow?.visibility?.suppressionOwned, true, "sent capture proves tiler suppression");
            assert.equal(offViewRow?.visibility?.visible, false, "sent capture proves the off-view window is not shown");
            const foreignRow = sentReport.windows?.find((row) => row.win === "72");
            assert.notEqual(foreignRow?.out, offViewRow?.out, "fallback is on another display than the closing window");
            // The core mints the sole-close clear (positive-close);
            // the owned capture epoch fence decides the spend.
            await acceptCapture({
                focusRequest: {
                    kind: "clear", id: "focus-2", rev: "2", cause: "positive-close",
                    out: "o0", ws: "ws-a", cmdSeq: null, afterShown: null,
                },
            });
            assert.equal(unsetCalls, 1, "owned sole-close arm unfocuses the foreign fallback");
            assert.deepEqual(display.inhibitViolations, []);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    async function checkPreviewTerminal(terminal: "Escape" | "mover close"): Promise<void> {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const mover = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const neighbour = new FakeWindow(72, "Neighbour", { x: 300, y: 300, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [mover, neighbour], mover);
        const scope = installFakeGlobal(display, manager);
        const group = new FakeWindowGroup();
        const actor = mover.get_compositor_private() as never;
        group.insert_child_above(actor, null);
        const neighbourActor = neighbour.get_compositor_private() as never;
        group.insert_child_above(neighbourActor, null);
        scope.window_group = group;
        let pointer: [number, number] = [100, 30];
        scope.get_pointer = (): [number, number] => pointer;
        const widgetsBefore = FakeStWidget.instances.length;
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            // Keep the titlebar offset as the mover crosses onto the neighbour.
            display.fire("grab-op-begin", display as never, mover as never, 1 as never);
            mover.rect = { x: 220, y: 390, width: 200, height: 150 };
            pointer = [310, 400];
            mover.fire("position-changed", mover as never);
            __flushGlue();
            await flushMicrotasks();
            const started = pendingPlannerBody("DescribeWorld");
            const sReport = started.report as {
                gestureIngress?: { id?: string; phase?: string; win?: string; start?: readonly number[]; cursor?: readonly number[]; startCursor?: readonly number[] };
                native?: Array<{ out: string; current: string }>;
            };
            const native0 = sReport.native?.[0];
            assert.ok(native0 !== undefined, "native lane present");
            const grabId = sReport.gestureIngress?.id;
            assert.ok(grabId !== undefined, "exact gesture id present on the wire");
            assert.equal(sReport.gestureIngress?.phase, "updated", "updated row rides the covering capture");
            assert.equal(sReport.gestureIngress?.win, "71", "grabbed mover rides the gesture row");
            assert.deepEqual(sReport.gestureIngress?.start, [10, 20, 200, 150], "start snapshot is the pre-shift frame");
            assert.deepEqual(sReport.gestureIngress?.startCursor, [100, 30], "start cursor is the grab-begin pointer");
            assert.deepEqual(sReport.gestureIngress?.cursor, [310, 400], "cursor moved over the neighbour (zero-move fence passes)");
            // The covering reply's target (72) is not the mover (71).
            const logical = "ws-1";
            const previewReply: NonNullable<Parameters<typeof acceptCapture>[0]> = {
                workspaces: [{
                    id: logical, out: native0.out, bind: native0.current,
                    order: 0, exist: true, mode: "tiled", hold: "", trailing: false, scope: { kind: "output", out: native0.out },
                }],
                presentation: {
                    foreground: "71",
                    border: { visible: false, reason: "no-target", subject: null, outsets: null, width: null, radius: null, witness: null },
                    underlay: { status: "hidden", reason: "idle", baseRev: null },
                    rev: "1",
                    suspendedOutput: null,
                    pager: [],
                },
                dragPreview: {
                    id: grabId, rev: "1", domainOut: native0.out, domainWs: logical,
                    sourceOut: native0.out, sourceWs: logical,
                    rect: [300, 300, 100, 200],
                    hover: {
                        domainOut: native0.out, domainWs: logical, leaf: "71", win: "71",
                        rev: "1", prior: null, priorOut: native0.out, priorWs: logical,
                    },
                    win: "72",
                },
            };
            await acceptCapture(previewReply);
            const preview = m3PreviewWidget(widgetsBefore);
            assert.ok(preview !== undefined && preview.visible === true, "quiet covering preview paints for neighbour target");
            const children = group.get_children() as unknown[];
            const neighbourIndex = children.indexOf(neighbourActor);
            const previewIndex = children.indexOf(preview);
            assert.ok(neighbourIndex >= 0 && previewIndex > neighbourIndex, "preview stacks above the neighbour actor");

            mover.rect = { x: 225, y: 390, width: 200, height: 150 };
            pointer = [315, 400];
            mover.fire("position-changed", mover as never);
            __flushGlue();
            await flushMicrotasks();
            const pending = pendingPlannerBody("DescribeWorld").report as typeof sReport;
            assert.equal(pending.gestureIngress?.phase, "updated");
            assert.equal(pending.gestureIngress?.id, grabId);
            assert.equal(preview.visible, true);

            if (terminal === "mover close") {
                mover.fire("unmanaging", mover as never);
                assert.equal(preview.visible, false, "preview hides as the mover starts closing");
            }
            gjsFake.currentEvent = terminal === "Escape" ? grabEvent(1, 0, 0xff1b) : grabEvent(7, 1, 0);
            display.fire("grab-op-end", display as never, mover as never, 1 as never);
            gjsFake.currentEvent = null;
            assert.equal(preview.visible, false, "preview hides synchronously at grab end");

            await acceptCapture(previewReply);
            assert.equal(m3PreviewWidget(widgetsBefore)?.visible, false, "late update cannot repaint the cancelled preview");
            __flushGlue();
            await flushMicrotasks();
            const cancelled = pendingPlannerBody("DescribeWorld").report as {
                gestureIngress?: { id?: string; phase?: string; esc?: boolean };
            };
            assert.equal(cancelled.gestureIngress?.id, grabId);
            assert.equal(cancelled.gestureIngress?.phase, "cancelled");
            assert.equal(cancelled.gestureIngress?.esc, terminal === "Escape");
            await acceptCapture();
            assert.equal(m3PreviewWidget(widgetsBefore)?.visible, false, "cancelled grab stays hidden after settlement");
        } finally {
            ext.disable();
            delete scope.window_group;
            cleanGlobal(scope);
        }
    }

    it("quiet covering preview with neighbour target paints and retires on Escape", () => checkPreviewTerminal("Escape"));
    it("quiet covering preview with neighbour target paints and retires on mover close", () => checkPreviewTerminal("mover close"));
});

// Workspace activation visibility gap: Mutter flips the active
// workspace and emits "active-workspace-changed" BEFORE the queued
// calc-showing pass clears raw is_hidden (workspace.c
// meta_workspace_activate_with_focus; display.c META_LATER_*
// queue; meta-later.c before-update pass). A capture taken in
// that window reports newly-active windows as host-hidden. The
// capture lane must gate captureObservation until a
// BEFORE_REDRAW later (after CALC_SHOWING in the same pass)
// settles, while the structural fence stays synchronous.
describe("workspace activation show-settle gate", () => {
    const RECT = { x: 0, y: 0, width: 200, height: 200 };
    const captureCount = (): number =>
        gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length;
    const reportRow = (win: string): Record<string, unknown> => {
        const report = pendingPlannerBody("DescribeWorld").report as {
            windows?: Array<Record<string, unknown>>;
            native?: Array<{ out: string; current: string }>;
        };
        const row = report.windows?.find((w) => w.win === win);
        assert.ok(row !== undefined, `report row for ${win}`);
        return row;
    };
    const nativeCurrent = (): string => {
        const report = pendingPlannerBody("DescribeWorld").report as {
            native?: Array<{ out: string; current: string }>;
        };
        return report.native?.[0]?.current ?? "";
    };
    const reportOuts = (): string[] => {
        const report = pendingPlannerBody("DescribeWorld").report as {
            native?: Array<{ out: string }>;
        };
        return (report.native ?? []).map((row) => row.out);
    };

    function bootTwoWorkspaces(winBHidden: boolean): { ext: OmnitilerExtension; manager: FakeManager; display: FakeDisplay; scope: Record<string, unknown>; winA: FakeWindow; winB: FakeWindow } {
        const manager = new FakeManager(2);
        const winA = new FakeWindow(960, "App", RECT, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(961, "App", RECT, manager.workspaces[1] as WorkspaceLike);
        winB.hidden = winBHidden;
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        return { ext, manager, display, scope, winA, winB };
    }

    it("gates capture after a native switch until the modelled show pass, then switch back", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, manager, display, scope } = bootTwoWorkspaces(true);
        try {
            await bootParked(ext);
            const booted = captureCount();
            // Native switch: active flips and the signal fires
            // while winB is still raw-hidden (calc-showing queued
            // behind the signal, per Mutter ordering).
            manager.modelActivate(1);
            await flushMicrotasks();
            assert.equal(captureCount(), booted, "no capture may observe in the deferred-show window");
            assert.equal(display.laters.pendingCount(), 1, "exactly one settle wait is armed");
            // Other signals landing after the flip stay gated too.
            display.fire("notify::focus-window");
            manager.fire("workspaces-reordered", manager as never);
            await flushMicrotasks();
            assert.equal(captureCount(), booted, "later signals must not bypass the gate");
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "the show pass releases exactly one capture");
            assert.equal(reportRow("961").hostHidden, false, "newly active window reads host-visible after calc-showing");
            assert.equal(reportRow("960").hostHidden, false, "off-workspace resident normalises to host-visible (GN4)");
            assert.equal(nativeCurrent(), "w1");
            await acceptCapture();
            // Switch back: same deferred ordering in reverse.
            manager.modelActivate(0);
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "switch-back also gates until its show pass");
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(reportRow("960").hostHidden, false);
            assert.equal(reportRow("961").hostHidden, false);
            assert.equal(nativeCurrent(), "w0");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("captures foreground minimization together with Mutter's settled fallback", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, display, scope, winA, winB, manager } = bootTwoWorkspaces(false);
        winB.change_workspace(manager.workspaces[0] as WorkspaceLike);
        try {
            await bootParked(ext);
            const booted = captureCount();
            winA.minimized = true;
            winA.fire("notify::minimized", winA as never);
            await flushMicrotasks();
            assert.equal(captureCount(), booted, "must not report the still-focused minimized window");
            display.focus = winB;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(captureCount(), booted, "the focus wake must respect the show barrier");
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1);
            assert.equal(reportRow("960").minimized, true);
            assert.equal(reportRow("960").hostHidden, false);
            const report = pendingPlannerBody("DescribeWorld").report as { focused?: string };
            assert.equal(report.focused, "961");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("gates the in-flight loop continuation when the flip lands mid-capture", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, manager, display, scope } = bootTwoWorkspaces(true);
        try {
            await bootParked(ext);
            const booted = captureCount();
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "pre-flip capture is in flight");
            manager.modelActivate(1);
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "no second capture starts mid-flight");
            await acceptCapture();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "the loop continuation must re-check the gate before observing");
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 2);
            assert.equal(reportRow("961").hostHidden, false);
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("keeps a minimized window invisible without claiming an independent host hide", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, manager, display, scope, winB } = bootTwoWorkspaces(true);
        winB.minimized = true;
        try {
            await bootParked(ext);
            const booted = captureCount();
            manager.modelActivate(1);
            await flushMicrotasks();
            assert.equal(captureCount(), booted);
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "the gate releases even though the minimized window never shows");
            assert.equal(reportRow("961").hostHidden, false, "effective hide is not an independent host hide");
            const visibility = reportRow("961").visibility;
            assert.ok(visibility && typeof visibility === "object" && "visible" in visibility);
            assert.equal(visibility.visible, false);
            assert.equal(reportRow("961").minimized, true);
            assert.equal(reportRow("960").hostHidden, false);
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("releases the gate when the show pass shows no window at all", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(3);
        const winA = new FakeWindow(960, "App", RECT, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            const booted = captureCount();
            manager.modelActivate(2);
            await flushMicrotasks();
            assert.equal(captureCount(), booted);
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "an empty target workspace still settles the wait");
            assert.equal(reportRow("960").hostHidden, false, "inactive resident normalises (GN4)");
            assert.equal(nativeCurrent(), "w2");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("cancels the settle wait on disable while waiting", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, manager, display, scope } = bootTwoWorkspaces(true);
        try {
            await bootParked(ext);
            const booted = captureCount();
            manager.modelActivate(1);
            await flushMicrotasks();
            assert.equal(display.laters.pendingCount(), 1);
            ext.disable();
            assert.equal(display.laters.pendingCount(), 0, "teardown removes the pending later");
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted, "no capture after disable");
        } finally {
            cleanGlobal(scope);
        }
    });

    it("retains the settle wait through sleep on the retained binding and gates the wake capture until the pass", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, manager, display, scope } = bootTwoWorkspaces(true);
        try {
            await bootParked(ext);
            const booted = captureCount();
            manager.modelActivate(1);
            await flushMicrotasks();
            assert.equal(display.laters.pendingCount(), 1);
            __firePrepareForSleep(true);
            await flushMicrotasks();
            assert.equal(display.laters.pendingCount(), 1, "the generation-independent wait is retained through sleep retirement");
            __firePrepareForSleep(false);
            completeDisplayConfig();
            await flushMicrotasks();
            assert.equal(
                gjsFake.plannerCalls.some((call) => call.method === "DiscoverWorld" && !call.completed),
                false,
                "wake rebinds by handshake instead of capturing the retained generation",
            );
            assert.equal(captureCount(), booted, "wake capture stays gated until the pass");
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(reportRow("961").hostHidden, false, "post-pass capture observes the settled show state");
            await acceptCapture();
            // A pass completing while asleep settles the gate
            // causally but must not send.
            manager.modelActivate(0);
            await flushMicrotasks();
            assert.equal(display.laters.pendingCount(), 1);
            const beforeSleepPass = captureCount();
            __firePrepareForSleep(true);
            await flushMicrotasks();
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), beforeSleepPass, "pass while asleep sends nothing");
            assert.equal(display.laters.pendingCount(), 0, "pass settled the wait; the sleeping guard withheld the send");
            __firePrepareForSleep(false);
            completeDisplayConfig();
            await flushMicrotasks();
            assert.equal(captureCount(), beforeSleepPass + 1, "post-wake capture flows exactly once after the pass settled the gate");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("sleep fence drops a pre-sleep in-flight reply and gestures recorded asleep; wake captures live facts", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, display, scope, winA } = bootTwoWorkspaces(true);
        try {
            await bootParked(ext);
            const booted = captureCount();
            // A capture goes in flight, then sleep fences it: its
            // ready reply (which would tile winA to a new frame)
            // lands across the edge and must write nothing.
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const inFlight = pendingPlannerBody("DescribeWorld");
            const inFlightReport = inFlight.report as { windows?: Array<{ win: string; out: string }> };
            const out = inFlightReport.windows?.find((row) => row.win === "960")?.out;
            assert.ok(out !== undefined, "in-flight report carries the window output");
            const rectBefore = { ...winA.rect };
            __firePrepareForSleep(true);
            await flushMicrotasks();
            const windows: WorldReply["windows"] = [{
                win: "960", out, ws: "ws-a", alloc: null, frame: [25, 25, 250, 250],
                frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
                frame_op: "", floating: false, float_origin: "", cmdSeq: null,
                visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
            }];
            await acceptCapture({ windows });
            assert.deepEqual(winA.moveCalls, [], "pre-sleep reply must not write frames across the sleep edge");
            assert.deepEqual(winA.rect, rectBefore, "pre-sleep reply must not move the window");
            assert.equal(captureCount(), booted + 1, "only the fenced flight was sent");
            // A grab recorded while asleep never rides the wake
            // capture: the wake fence resets the gesture inbox.
            display.fire("grab-op-begin", display as never, winA as never, 1 as never);
            winA.fire("position-changed", winA as never);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "asleep gesture sent a capture");
            __firePrepareForSleep(false);
            completeDisplayConfig();
            await flushMicrotasks();
            const wakeBody = pendingPlannerBody("DescribeWorld");
            const wakeReport = wakeBody.report as { gestureIngress?: unknown; windows?: Array<{ win: string }> };
            assert.equal(wakeReport.gestureIngress, undefined, "gesture recorded during sleep rode the wake capture");
            assert.deepEqual(wakeReport.windows?.map((row) => row.win), ["960", "961"]);
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("retains the settle wait through the hotplug gate and gates the early capture until the pass", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, manager, display, scope } = bootTwoWorkspaces(true);
        try {
            await bootParked(ext);
            const booted = captureCount();
            manager.modelActivate(1);
            await flushMicrotasks();
            assert.equal(display.laters.pendingCount(), 1);
            fireMonitorsChanged();
            await flushMicrotasks();
            assert.equal(display.laters.pendingCount(), 1, "the hotplug gate retains the generation-independent wait");
            completeDisplayConfig();
            await flushMicrotasks();
            assert.equal(
                gjsFake.plannerCalls.some((call) => call.method === "DiscoverWorld" && !call.completed),
                false,
                "fresh config resumes in place: no early rebind flight",
            );
            assert.equal(captureCount(), booted, "gated generation does not observe before the pass");
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(reportRow("961").hostHidden, false);
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("gates a core-driven follow to a static secondary's inactive primary workspace", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}, {}];
        gjsFake.settings = shortcutSettings();
        gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
        gjsFake.mutterBooleans.set("dynamic-workspaces", false);
        const manager = new FakeManager(2);
        const winPri = new FakeWindow(964, "App", RECT, manager.workspaces[0] as WorkspaceLike);
        const winSec = new FakeWindow(963, "App", { x: 1930, y: 50, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        winSec.monitor = 1;
        winSec.onAllWorkspaces = true;
        winSec.hidden = true;
        const display = new FakeDisplay(manager, [winPri, winSec], winPri);
        display.monitorGeometries = [
            { x: 0, y: 0, width: 1920, height: 1080 },
            { x: 1920, y: 0, width: 1280, height: 1024 },
        ];
        const scope = installFakeGlobal(display, manager);
        setMonitorConnectorIndex("HDMI-1", 0);
        setMonitorConnectorIndex("DP-1", 1);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"], ["DP-1", "ACME", "MonTwo", "S2"]]);
            await flushMicrotasks();
            await acceptPlannerBind();
            await flushMicrotasks();
            // Boot capture parks fact-based: the static-secondary
            // window is a deferred-show candidate (monitor 1,
            // onAllWorkspaces true, raw hidden, not minimized,
            // showing on its workspace) until its show pass.
            assert.equal(captureCount(), 0, "boot capture parks on the static-secondary candidate");
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), 1);
            assert.equal(reportRow("963").hostHidden, false);
            await acceptCapture();
            const booted = captureCount();
            // Core-driven follow through the real reply path: a
            // trigger capture answered with a view transfer on the
            // proved primary binds ws1; apply dispatches
            // compatActivateWorkspace -> ws.activate -> Mutter
            // flips active and emits the signal before calc-showing
            // clears the secondary window's raw hide (modelled:
            // the deferred flag is set stale inside activate).
            const ws1 = manager.workspaces[1] as FakeWorkspace;
            ws1.activate = (time: number): void => {
                ws1.activatedAt = time;
                winSec.hidden = true;
                manager.modelActivate(1);
            };
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "trigger capture in flight");
            const [priOut, secOut] = reportOuts();
            assert.ok(priOut !== undefined && secOut !== undefined);
            await acceptCapture({
                workspaces: [
                    { id: "ws-a", out: priOut, bind: "w0", scope: { kind: "output", out: priOut }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                    { id: "ws-b", out: priOut, bind: "w1", scope: { kind: "output", out: priOut }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
                    { id: "ws-sec", out: secOut, bind: "", scope: { kind: "output", out: secOut }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [
                    { out: priOut, view: "ws-b", mode: "tiled", hold: "" },
                    { out: secOut, view: "ws-sec", mode: "tiled", hold: "" },
                ],
                transfers: [{ op: "op-view-sec", kind: "view", win: "", out: priOut, ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
            });
            assert.equal(ws1.activatedAt, 42, "the reply view dispatch activated the bound workspace");
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "core-driven activation gates identically");
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 2, "the show pass releases exactly one capture");
            assert.equal(reportRow("963").hostHidden, false, "static-secondary window shows once its primary workspace settles");
            assert.equal(nativeCurrent(), "w1");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("does not repark a consumed hidden static-secondary window after a primary switch", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}, {}];
        gjsFake.settings = shortcutSettings();
        gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
        gjsFake.mutterBooleans.set("dynamic-workspaces", false);
        const manager = new FakeManager(2);
        const winPri = new FakeWindow(967, "App", RECT, manager.workspaces[0] as WorkspaceLike);
        const winSec = new FakeWindow(968, "App", { x: 1930, y: 50, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        winSec.monitor = 1;
        winSec.onAllWorkspaces = true;
        winSec.hidden = true;
        const display = new FakeDisplay(manager, [winPri, winSec], winPri);
        display.monitorGeometries = [
            { x: 0, y: 0, width: 1920, height: 1080 },
            { x: 1920, y: 0, width: 1280, height: 1024 },
        ];
        const scope = installFakeGlobal(display, manager);
        setMonitorConnectorIndex("HDMI-1", 0);
        setMonitorConnectorIndex("DP-1", 1);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"], ["DP-1", "ACME", "MonTwo", "S2"]]);
            await flushMicrotasks();
            await acceptPlannerBind();
            await flushMicrotasks();
            // Boot capture parks fact-based on the static-secondary
            // candidate. A laters-only pass leaves raw hidden true,
            // so the released capture reports truthfully and
            // consumes the allowance for this placement. The
            // sticky window's home read tracks the active primary
            // workspace (FakeWindow.get_workspace modelled on
            // Mutter), so the consumed placement must not carry
            // either primary workspace's id.
            assert.equal(captureCount(), 0, "boot capture parks on the static-secondary candidate");
            assert.equal(display.laters.pendingCount(), 1);
            display.laters.runPass();
            await flushMicrotasks();
            assert.equal(captureCount(), 1);
            assert.equal(reportRow("968").hostHidden, true, "consumed static-secondary hide reports truthfully");
            await acceptCapture();
            const booted = captureCount();
            // Primary switch: the activation gate arms, and a
            // laters-only pass releases it without a show pass, so
            // the secondary window is still genuinely raw-hidden
            // when the released capture observes it. Its home read
            // now names the newly active primary workspace; that
            // must not mint a fresh placement and repark.
            manager.modelActivate(1);
            await flushMicrotasks();
            assert.equal(captureCount(), booted, "the activation gate holds the switch capture");
            assert.equal(display.laters.pendingCount(), 1);
            display.laters.runPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "the consumed static-secondary placement does not repark after the primary switch");
            assert.equal(display.laters.pendingCount(), 0);
            assert.equal(reportRow("968").hostHidden, true);
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("FakeLaters honours the callback result: true re-arms, false is one-shot", () => {
        const laters = new FakeLaters();
        let againCalls = 0;
        let onceCalls = 0;
        const againId = laters.add(4, (): boolean => { againCalls += 1; return true; });
        laters.add(4, (): boolean => { onceCalls += 1; return false; });
        laters.runPass();
        assert.equal(againCalls, 1);
        assert.equal(onceCalls, 1);
        assert.equal(laters.pendingCount(), 1, "a true result keeps the later armed for the next pass");
        laters.runPass();
        assert.equal(againCalls, 2);
        assert.equal(onceCalls, 1, "a false result is removed");
        laters.remove(againId);
        assert.equal(laters.pendingCount(), 0);
        // A callback that removes itself mid-pass and returns
        // true must not be reinserted by the pass.
        let selfRemovedId = -1;
        let selfRemovedCalls = 0;
        selfRemovedId = laters.add(4, (): boolean => {
            selfRemovedCalls += 1;
            laters.remove(selfRemovedId);
            return true;
        });
        laters.runPass();
        assert.equal(selfRemovedCalls, 1);
        assert.equal(laters.pendingCount(), 0, "a self-removed later is not reinserted even when it returns true");
        laters.runPass();
        assert.equal(selfRemovedCalls, 1, "a self-removed later never runs again");
    });

    it("only proven visibility transitions reset a consumed park; generic events do not", () => {
        gjsFake.reset();
        __resetMain();
        const manager = new FakeManager(2);
        const win = new FakeWindow(973, "App", RECT, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], null);
        const scope = installFakeGlobal(display, manager);
        const state = createState();
        try {
            wireWindow(state, win);
            wireSignals(state);
            state.showSettleParked.set("973", "w0@0");
            win.fire("position-changed", win as never);
            assert.equal(state.showSettleParked.get("973"), "w0@0", "generic geometry must not re-acquire the window");
            win.fire("notify::fullscreen", win as never);
            assert.equal(state.showSettleParked.get("973"), "w0@0", "non-visibility structural events must not re-acquire");
            display.fire("window-created", display as never, win as never);
            assert.equal(state.showSettleParked.get("973"), "w0@0", "window-created is not a visibility transition for it");
            win.fire("notify::minimized", win as never);
            assert.equal(state.showSettleParked.has("973"), false, "a minimized transition resets the consumed park");
            state.showSettleParked.set("973", "w0@0");
            win.fire("workspace-changed", win as never);
            assert.equal(state.showSettleParked.has("973"), false, "a membership transition resets the consumed park");
            state.showSettleParked.set("973", "w0@0");
            display.fire("window-entered-monitor", display as never, 0 as never, win as never);
            assert.equal(state.showSettleParked.has("973"), false, "a monitor-enter transition resets the consumed park");
            state.showSettleParked.set("973", "w0@0");
            display.fire("window-left-monitor", display as never, 0 as never, win as never);
            assert.equal(state.showSettleParked.has("973"), false, "a monitor-left transition resets the consumed park");
        } finally {
            unwireWindow(state, win);
            for (const disconnect of [...state.signalIds].reverse()) {
                disconnect();
            }
            state.signalIds = [];
            cleanGlobal(scope);
        }
    });

    it("shown wakes capture only for a deferred-show candidate, and disconnects on unwire", () => {
        gjsFake.reset();
        __resetMain();
        const manager = new FakeManager(1);
        const win = new FakeWindow(974, "App", RECT, manager.workspaces[0] as WorkspaceLike);
        const other = new FakeWindow(975, "App", RECT, manager.workspaces[0] as WorkspaceLike);
        const scope = installFakeGlobal(new FakeDisplay(manager, [win, other], win), manager);
        const state = createState();
        try {
            wireWindow(state, win);
            wireWindow(state, other);
            // Workspace switches fire "shown" for every window on
            // the newly active workspace. None of these windows
            // has a deferred-show park, so the burst spends no
            // capture and no structural fence.
            win.fire("shown", win as never);
            other.fire("shown", other as never);
            assert.equal(state.invalidCounter, 0, "unparked shown spends no invalidation");
            assert.equal(state.structuralCounter, 0, "unparked shown spends no structural fence");
            // A parked candidate's first showing is the release:
            // exactly one structural wake.
            state.showSettleParked.set("974", "w0@0");
            win.fire("shown", win as never);
            assert.equal(state.structuralCounter, 1, "parked candidate shown structures");
            assert.equal(state.invalidCounter, 1, "parked candidate shown invalidates");
            // The capture that follows observes it shown and the
            // collector clears the park; after that, shown is
            // silent again.
            state.showSettleParked.delete("974");
            win.fire("shown", win as never);
            assert.equal(state.structuralCounter, 1, "cleared candidate shown is silent");
            // Unwiring disconnects the shown handler with the rest.
            state.showSettleParked.set("974", "w0@0");
            unwireWindow(state, win);
            win.fire("shown", win as never);
            assert.equal(state.structuralCounter, 1, "unwired shown handler is gone");
        } finally {
            unwireWindow(state, win);
            unwireWindow(state, other);
            cleanGlobal(scope);
        }
    });

    it("publishes a postponed newcomer hidden, then shown on its shown wake", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const base = new FakeWindow(976, "App", RECT, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [base], base);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                await acceptCapture();
            }
            const before = captureCount();
            // A newcomer created after enable whose showing
            // Mutter has postponed: raw hidden, not minimized,
            // showing on its (active) workspace - the deferred-
            // show candidate shape. Its window-created capture
            // parks on the candidate gate, then the settle pass
            // still finds it postponed and publishes the hidden
            // row truthfully (core marks nothing for it).
            const newcomer = new FakeWindow(977, "App", RECT, manager.workspaces[0] as WorkspaceLike);
            newcomer.hidden = true;
            newcomer.manager = manager;
            newcomer.ownerDisplay = display;
            display.windows.push(newcomer);
            display.fire("window-created", display as never, newcomer as never);
            await flushMicrotasks();
            assert.equal(captureCount(), before, "candidate capture parks unpublished");
            assert.equal(display.laters.pendingCount(), 1, "one settle wait armed");
            display.laters.runPass();
            await flushMicrotasks();
            assert.equal(captureCount(), before + 1, "still-postponed newcomer publishes hidden");
            assert.equal(reportRow("977").hostHidden, true, "postponed row reads host-hidden");
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                await acceptCapture();
            }
            // A shown burst for an established window (the
            // workspace-switch shape) spends nothing.
            base.fire("shown", base as never);
            await flushMicrotasks();
            assert.equal(captureCount(), before + 1, "established window shown spends no capture");
            // Mutter shows the newcomer: the gated shown wake
            // captures and publishes it, shown.
            newcomer.hidden = false;
            newcomer.fire("shown", newcomer as never);
            await flushMicrotasks();
            display.laters.runPass();
            await flushMicrotasks();
            assert.equal(captureCount(), before + 2, "shown newcomer publishes on the wake");
            assert.equal(reportRow("977").hostHidden, false, "shown row reads host-visible");
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                await acceptCapture();
            }
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    // Shared arrange for the deferred-born-clear edge tests: boot,
    // overview showing, maximised newcomer appears shown, its born
    // clear reply lands vetoed. Returns the live handles.
    async function bootDeferredBorn(): Promise<{
        ext: OmnitilerExtension;
        manager: FakeManager;
        display: FakeDisplay;
        scope: Record<string, unknown>;
        newcomer: FakeWindow;
        out: string;
        bornRow: (out: string, value: boolean) => WorldReply["windows"][number];
    }> {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const base = new FakeWindow(976, "App", RECT, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [base], base);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const bornRow = (out: string, value: boolean): WorldReply["windows"][number] => ({
            win: "977", out, ws: "ws-a", alloc: [RECT.x, RECT.y, RECT.width, RECT.height],
            frame: [RECT.x, RECT.y, RECT.width, RECT.height],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "",
            state: [{ property: "maximized", value, auth: "controlled", reason: "", cmdSeq: "10" }],
        });
        await bootParked(ext);
        if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
            await acceptCapture();
        }
        overview.visible = true;
        const newcomer = new FakeWindow(977, "App", RECT, manager.workspaces[0] as WorkspaceLike);
        newcomer.maximizedH = true;
        newcomer.maximizedV = true;
        newcomer.manager = manager;
        newcomer.ownerDisplay = display;
        display.windows.push(newcomer);
        display.fire("window-created", display as never, newcomer as never);
        await flushMicrotasks();
        display.laters.runPass();
        await flushMicrotasks();
        const inFlight = pendingPlannerBody("DescribeWorld");
        const out = (inFlight.report as { windows?: Array<{ win?: string; out?: string }> }).windows?.find((row) => row.win === "977")?.out;
        assert.ok(out !== undefined, "newcomer rides the capture report");
        await acceptCapture({ windows: [bornRow(out, false)] });
        assert.equal(newcomer.unmaximizeFlags, null, "overview veto defers the born clear");
        return { ext, manager, display, scope, newcomer, out, bornRow };
    }

    it("applies a born clear deferred by the overview on the overview-hidden wake", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const base = new FakeWindow(976, "App", RECT, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [base], base);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const bornRow = (out: string): WorldReply["windows"][number] => ({
            win: "977", out, ws: "ws-a", alloc: [RECT.x, RECT.y, RECT.width, RECT.height],
            frame: [RECT.x, RECT.y, RECT.width, RECT.height],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "",
            state: [{ property: "maximized", value: false, auth: "controlled", reason: "", cmdSeq: "10" }],
        });
        try {
            await bootParked(ext);
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                await acceptCapture();
            }
            // The overview is showing when a maximised newcomer
            // appears and is shown behind it: the reply's born
            // clear is vetoed wholesale by the overview fence.
            overview.visible = true;
            const newcomer = new FakeWindow(977, "App", RECT, manager.workspaces[0] as WorkspaceLike);
            newcomer.maximizedH = true;
            newcomer.maximizedV = true;
            newcomer.rect = { x: 10, y: 10, width: 100, height: 100 };
            newcomer.manager = manager;
            newcomer.ownerDisplay = display;
            display.windows.push(newcomer);
            display.fire("window-created", display as never, newcomer as never);
            await flushMicrotasks();
            display.laters.runPass();
            await flushMicrotasks();
            const inFlight = pendingPlannerBody("DescribeWorld");
            const out = (inFlight.report as { windows?: Array<{ win?: string; out?: string }> }).windows?.find((row) => row.win === "977")?.out;
            assert.ok(out !== undefined, "newcomer rides the capture report");
            await acceptCapture({ windows: [bornRow(out)] });
            assert.equal(newcomer.unmaximizeFlags, null, "overview veto defers the born clear");
            assert.equal(newcomer.maximizedH, true, "still maximised behind the overview");
            assert.equal(newcomer.moveCalls.length, 0, "the veto defers frame writes wholesale too");
            // The overview hides (the user launched the app from
            // it): the hidden wake captures afresh, the still-
            // current desire rides the new reply, and the normal
            // apply path spends it.
            overview.visible = false;
            __fireOverview("hidden");
            await flushMicrotasks();
            display.laters.runPass();
            await flushMicrotasks();
            const woken = pendingPlannerBody("DescribeWorld");
            const wokenOut = (woken.report as { windows?: Array<{ win?: string; out?: string }> }).windows?.find((row) => row.win === "977")?.out;
            assert.ok(wokenOut !== undefined, "hidden wake capture reports the newcomer");
            await acceptCapture({ windows: [bornRow(wokenOut)] });
            assert.equal(newcomer.maximizedH, false, "born clear applies on the hidden wake");
            assert.notEqual(newcomer.unmaximizeFlags, null, "unmaximize was called");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("hidden wake presents a deferred born clear even while a show-settle wait is armed", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const base = new FakeWindow(976, "App", RECT, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [base], base);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const bornRow = (out: string): WorldReply["windows"][number] => ({
            win: "977", out, ws: "ws-a", alloc: [RECT.x, RECT.y, RECT.width, RECT.height],
            frame: [RECT.x, RECT.y, RECT.width, RECT.height],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "",
            state: [{ property: "maximized", value: false, auth: "controlled", reason: "", cmdSeq: "10" }],
        });
        try {
            await bootParked(ext);
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                await acceptCapture();
            }
            overview.visible = true;
            const newcomer = new FakeWindow(977, "App", RECT, manager.workspaces[0] as WorkspaceLike);
            newcomer.maximizedH = true;
            newcomer.maximizedV = true;
            newcomer.manager = manager;
            newcomer.ownerDisplay = display;
            display.windows.push(newcomer);
            display.fire("window-created", display as never, newcomer as never);
            await flushMicrotasks();
            display.laters.runPass();
            await flushMicrotasks();
            const inFlight = pendingPlannerBody("DescribeWorld");
            const out = (inFlight.report as { windows?: Array<{ win?: string; out?: string }> }).windows?.find((row) => row.win === "977")?.out;
            assert.ok(out !== undefined, "newcomer rides the capture report");
            await acceptCapture({ windows: [bornRow(out)] });
            assert.equal(newcomer.unmaximizeFlags, null, "overview veto defers the born clear");
            // Hiding the overview activates its workspace: the
            // show-settle gate arms on the activation. The hidden
            // wake must still present the deferred desire through
            // a fresh capture without waiting for the settle pass
            // (whose before-redraw later may not fire promptly).
            manager.modelActivate(0);
            await flushMicrotasks();
            assert.equal(display.laters.pendingCount(), 1, "settle wait armed by the activation");
            overview.visible = false;
            __fireOverview("hidden");
            await flushMicrotasks();
            const woken = pendingPlannerBody("DescribeWorld");
            const wokenOut = (woken.report as { windows?: Array<{ win?: string; out?: string }> }).windows?.find((row) => row.win === "977")?.out;
            assert.ok(wokenOut !== undefined, "hidden wake capture reports the newcomer despite the armed settle wait");
            await acceptCapture({ windows: [bornRow(wokenOut)] });
            assert.equal(newcomer.maximizedH, false, "born clear applies on the hidden wake");
            assert.notEqual(newcomer.unmaximizeFlags, null, "unmaximize was called");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("hidden wake after the deferred window closed spends nothing on it", async () => {
        const { ext, display, scope, newcomer } = await bootDeferredBorn();
        try {
            // The window closes while the overview is still up:
            // unmanaging unwires it before any hidden wake.
            display.windows.splice(display.windows.indexOf(newcomer), 1);
            newcomer.fire("unmanaging", newcomer as never);
            await flushMicrotasks();
            display.laters.runPass();
            await flushMicrotasks();
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                await acceptCapture();
            }
            overview.visible = false;
            __fireOverview("hidden");
            await flushMicrotasks();
            display.laters.runPass();
            await flushMicrotasks();
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                await acceptCapture();
            }
            assert.equal(newcomer.unmaximizeFlags, null, "closed window is never actuated");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("hidden wake applies the newest reply, not a deferred desire the user replaced", async () => {
        const { ext, display, scope, newcomer, out, bornRow } = await bootDeferredBorn();
        try {
            // While the overview hides, the user re-maximises the
            // window by hand; the wake capture's fresh reply now
            // wants it maximised. The deferred unmaximize must not
            // replay: only the still-current desire applies.
            newcomer.maximizedH = true;
            newcomer.maximizedV = true;
            overview.visible = false;
            __fireOverview("hidden");
            await flushMicrotasks();
            display.laters.runPass();
            await flushMicrotasks();
            const woken = pendingPlannerBody("DescribeWorld");
            const wokenOut = (woken.report as { windows?: Array<{ win?: string; out?: string }> }).windows?.find((row) => row.win === "977")?.out;
            assert.equal(wokenOut, out);
            await acceptCapture({ windows: [bornRow(wokenOut, true)] });
            assert.equal(newcomer.unmaximizeFlags, null, "superseded deferred clear never replays");
            assert.equal(newcomer.maximizedH, true, "newest reply keeps the user's maximised state");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("reopened overview re-defers until the next hidden wake", async () => {
        const { ext, display, scope, newcomer, bornRow } = await bootDeferredBorn();
        try {
            // The overview hides and reopens before the wake
            // capture's reply lands: that reply is vetoed again.
            overview.visible = false;
            __fireOverview("hidden");
            await flushMicrotasks();
            display.laters.runPass();
            await flushMicrotasks();
            const woken = pendingPlannerBody("DescribeWorld");
            const wokenOut = (woken.report as { windows?: Array<{ win?: string; out?: string }> }).windows?.find((row) => row.win === "977")?.out;
            assert.ok(wokenOut !== undefined, "hidden wake capture reports the newcomer");
            overview.visible = true;
            await acceptCapture({ windows: [bornRow(wokenOut, false)] });
            assert.equal(newcomer.unmaximizeFlags, null, "reopened overview re-defers the clear");
            assert.equal(newcomer.maximizedH, true);
            // The second hide wakes afresh and the still-current
            // desire applies through the normal path.
            overview.visible = false;
            __fireOverview("hidden");
            await flushMicrotasks();
            display.laters.runPass();
            await flushMicrotasks();
            const rewoken = pendingPlannerBody("DescribeWorld");
            const rewokenOut = (rewoken.report as { windows?: Array<{ win?: string; out?: string }> }).windows?.find((row) => row.win === "977")?.out;
            assert.ok(rewokenOut !== undefined, "second hidden wake captures afresh");
            await acceptCapture({ windows: [bornRow(rewokenOut, false)] });
            assert.equal(newcomer.maximizedH, false, "born clear applies on the second hidden wake");
            assert.notEqual(newcomer.unmaximizeFlags, null, "unmaximize was called");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("disable during the hide leaves no wake and actuates nothing", async () => {
        const { ext, manager, display, scope, newcomer } = await bootDeferredBorn();
        try {
            manager.modelActivate(0);
            await flushMicrotasks();
            const callsBefore = gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length;
            ext.disable();
            overview.visible = false;
            __fireOverview("hidden");
            await flushMicrotasks();
            display.laters.runPass();
            await flushMicrotasks();
            assert.equal(
                gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length,
                callsBefore,
                "no capture rides the hidden wake after disable",
            );
            assert.equal(newcomer.unmaximizeFlags, null, "nothing actuates after disable");
        } finally {
            cleanGlobal(scope);
        }
    });

    it("gates a native move onto the already-active workspace until the show pass", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, manager, display, scope, winB } = bootTwoWorkspaces(true);
        try {
            await bootParked(ext);
            const booted = captureCount();
            // Native move onto the active workspace: membership
            // flips and workspace-changed fires synchronously while
            // raw hidden stays stale (calc-showing queued behind
            // the notification, per Mutter ordering).
            winB.change_workspace(manager.workspaces[0] as WorkspaceLike);
            winB.hidden = true;
            winB.fire("workspace-changed", winB as never);
            await flushMicrotasks();
            assert.equal(captureCount(), booted, "no capture may observe the stale hide after the move");
            assert.equal(display.laters.pendingCount(), 1, "the deferred-show candidate parks one settle wait");
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "the show pass releases exactly one capture");
            assert.equal(reportRow("961").hostHidden, false, "moved window reads host-visible after calc-showing");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("gates a native unminimise on the active workspace until the show pass", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, display, scope, winA } = bootTwoWorkspaces(true);
        winA.minimized = true;
        winA.hidden = true;
        try {
            await bootParked(ext);
            const booted = captureCount();
            // Native unminimise: minimized clears and
            // notify::minimized fires synchronously while raw
            // hidden stays stale until calc-showing runs.
            winA.minimized = false;
            winA.fire("notify::minimized", winA as never);
            await flushMicrotasks();
            assert.equal(captureCount(), booted, "no capture may observe the stale hide after unminimise");
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "the show pass releases exactly one capture");
            assert.equal(reportRow("960").hostHidden, false, "unminimised window reads host-visible after calc-showing");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("gates the core member-only continuation after a reply move onto the active workspace", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, display, scope, winB } = bootTwoWorkspaces(true);
        try {
            await bootParked(ext);
            const booted = captureCount();
            // Modelled Mutter setter: change_workspace flips
            // membership and fires workspace-changed synchronously
            // while raw hidden stays stale (queued calc-showing).
            winB.change_workspace = (ws: WorkspaceLike): void => {
                winB.workspace = ws;
                winB.workspaceCalls.push(ws);
                winB.hidden = true;
                winB.fire("workspace-changed", winB as never);
            };
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "trigger capture in flight");
            const [priOut] = reportOuts();
            assert.ok(priOut !== undefined);
            await acceptCapture({
                workspaces: [
                    { id: "ws-a", out: priOut, bind: "w0", scope: { kind: "output", out: priOut }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                    { id: "ws-b", out: priOut, bind: "w1", scope: { kind: "output", out: priOut }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out: priOut, view: "ws-a", mode: "tiled", hold: "" }],
                transfers: [{ op: "op-move-active", kind: "window", win: "961", out: priOut, ws: "ws-a", follow: false, held: false, cmdSeq: null, parent: null }],
            });
            await flushMicrotasks();
            assert.equal(winB.workspaceCalls.length, 1, "the member lane called change_workspace");
            assert.equal(captureCount(), booted + 1, "the member-only continuation must park on the deferred show");
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 2, "the show pass releases exactly one continuation capture");
            assert.equal(reportRow("961").hostHidden, false, "moved window reads host-visible after calc-showing");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("gates a core move from an inactive primary workspace to a static secondary", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}, {}];
        gjsFake.settings = shortcutSettings();
        gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
        gjsFake.mutterBooleans.set("dynamic-workspaces", false);
        const manager = new FakeManager(2);
        const winX = new FakeWindow(965, "App", RECT, manager.workspaces[1] as WorkspaceLike);
        winX.hidden = true;
        const display = new FakeDisplay(manager, [winX], null);
        display.monitorGeometries = [
            { x: 0, y: 0, width: 1920, height: 1080 },
            { x: 1920, y: 0, width: 1280, height: 1024 },
        ];
        const scope = installFakeGlobal(display, manager);
        setMonitorConnectorIndex("HDMI-1", 0);
        setMonitorConnectorIndex("DP-1", 1);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"], ["DP-1", "ACME", "MonTwo", "S2"]]);
            await flushMicrotasks();
            await acceptPlannerBind();
            await acceptCapture();
            const booted = captureCount();
            // Modelled Mutter monitor move: membership flips to
            // the secondary (effective on-all under the policy),
            // window-entered-monitor fires synchronously, and raw
            // hidden stays stale until calc-showing runs.
            winX.move_to_monitor = (monitor: number): void => {
                winX.monitor = monitor;
                winX.monitorCalls.push(monitor);
                winX.onAllWorkspaces = true;
                winX.hidden = true;
                display.fire("window-entered-monitor", display as never, monitor as never, winX as never);
            };
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "trigger capture in flight");
            const [priOut, secOut] = reportOuts();
            assert.ok(priOut !== undefined && secOut !== undefined);
            await acceptCapture({
                workspaces: [
                    { id: "ws-a", out: priOut, bind: "w0", scope: { kind: "output", out: priOut }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                    { id: "ws-b", out: priOut, bind: "w1", scope: { kind: "output", out: priOut }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
                    { id: "ws-sec", out: secOut, bind: "", scope: { kind: "output", out: secOut }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [
                    { out: priOut, view: "ws-a", mode: "tiled", hold: "" },
                    { out: secOut, view: "ws-sec", mode: "tiled", hold: "" },
                ],
                transfers: [{ op: "op-to-secondary", kind: "window", win: "965", out: secOut, ws: "ws-sec", follow: false, held: false, cmdSeq: null, parent: null }],
            });
            await flushMicrotasks();
            assert.deepEqual(winX.monitorCalls, [1], "the member lane called move_to_monitor");
            assert.equal(winX.onAllWorkspaces, true);
            assert.equal(captureCount(), booted + 1, "the member-only continuation must park on the deferred show");
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 2, "the show pass releases exactly one continuation capture");
            assert.equal(reportRow("965").hostHidden, false, "secondary-resident window reads host-visible after calc-showing");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("gates a core move from a static secondary to the active primary workspace", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}, {}];
        gjsFake.settings = shortcutSettings();
        gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
        gjsFake.mutterBooleans.set("dynamic-workspaces", false);
        const manager = new FakeManager(2);
        const winY = new FakeWindow(966, "App", { x: 1930, y: 50, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        winY.monitor = 1;
        winY.onAllWorkspaces = true;
        const display = new FakeDisplay(manager, [winY], null);
        display.monitorGeometries = [
            { x: 0, y: 0, width: 1920, height: 1080 },
            { x: 1920, y: 0, width: 1280, height: 1024 },
        ];
        const scope = installFakeGlobal(display, manager);
        setMonitorConnectorIndex("HDMI-1", 0);
        setMonitorConnectorIndex("DP-1", 1);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"], ["DP-1", "ACME", "MonTwo", "S2"]]);
            await flushMicrotasks();
            await acceptPlannerBind();
            await acceptCapture();
            const booted = captureCount();
            // Modelled Mutter setters: the monitor leg lifts the
            // secondary policy (effective on-all clears), then
            // change_workspace homes onto the active primary
            // workspace; both fire synchronously while raw hidden
            // stays stale until calc-showing runs.
            winY.move_to_monitor = (monitor: number): void => {
                winY.monitor = monitor;
                winY.monitorCalls.push(monitor);
                winY.onAllWorkspaces = false;
                winY.hidden = true;
                display.fire("window-entered-monitor", display as never, monitor as never, winY as never);
            };
            winY.change_workspace = (ws: WorkspaceLike): void => {
                winY.workspace = ws;
                winY.workspaceCalls.push(ws);
                winY.hidden = true;
                winY.fire("workspace-changed", winY as never);
            };
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "trigger capture in flight");
            const [priOut, secOut] = reportOuts();
            assert.ok(priOut !== undefined && secOut !== undefined);
            await acceptCapture({
                workspaces: [
                    { id: "ws-a", out: priOut, bind: "w0", scope: { kind: "output", out: priOut }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                    { id: "ws-b", out: priOut, bind: "w1", scope: { kind: "output", out: priOut }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
                    { id: "ws-sec", out: secOut, bind: "", scope: { kind: "output", out: secOut }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [
                    { out: priOut, view: "ws-a", mode: "tiled", hold: "" },
                    { out: secOut, view: "ws-sec", mode: "tiled", hold: "" },
                ],
                transfers: [{ op: "op-to-primary", kind: "window", win: "966", out: priOut, ws: "ws-a", follow: false, held: false, cmdSeq: null, parent: null }],
            });
            await flushMicrotasks();
            assert.deepEqual(winY.monitorCalls, [0], "the member lane called move_to_monitor");
            assert.equal(winY.workspaceCalls.length, 1, "the member lane called change_workspace");
            assert.equal(captureCount(), booted + 1, "the member-only continuation must park on the deferred show");
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 2, "the show pass releases exactly one continuation capture");
            assert.equal(reportRow("966").hostHidden, false, "primary-resident window reads host-visible after calc-showing");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("reports truthfully after one pass, parks once per placement, and re-parks on later move/unminimise", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, manager, display, scope, winB } = bootTwoWorkspaces(true);
        try {
            await bootParked(ext);
            const booted = captureCount();
            // Move onto the active workspace and park once. The
            // modelled pass runs the laters only: raw hidden stays
            // true, so the released capture reports it truthfully.
            winB.change_workspace(manager.workspaces[0] as WorkspaceLike);
            winB.hidden = true;
            winB.fire("workspace-changed", winB as never);
            await flushMicrotasks();
            assert.equal(captureCount(), booted);
            assert.equal(display.laters.pendingCount(), 1);
            display.laters.runPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "the pass releases exactly one capture even when still hidden");
            assert.equal(reportRow("961").hostHidden, true, "still raw-hidden after one pass reports truthfully");
            await acceptCapture();
            // Same placement, no new transition: never park again.
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 2, "a later ordinary capture observes without re-parking");
            assert.equal(display.laters.pendingCount(), 0);
            assert.equal(reportRow("961").hostHidden, true);
            await acceptCapture();
            // A genuine later move away clears the consumed park;
            // the inactive home captures normally (GN4).
            winB.change_workspace(manager.workspaces[1] as WorkspaceLike);
            winB.fire("workspace-changed", winB as never);
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 3);
            assert.equal(reportRow("961").hostHidden, false, "inactive resident normalises (GN4)");
            await acceptCapture();
            // Moving back onto the active workspace is a new
            // placement: park again until the show pass.
            winB.change_workspace(manager.workspaces[0] as WorkspaceLike);
            winB.hidden = true;
            winB.fire("workspace-changed", winB as never);
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 3, "the return move parks again");
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 4);
            assert.equal(reportRow("961").hostHidden, false);
            await acceptCapture();
            // Same-window unminimise after a consumed park at the
            // same placement: the minimised capture clears the
            // consumed park, so unminimise parks afresh.
            winB.minimized = true;
            winB.hidden = true;
            winB.fire("notify::minimized", winB as never);
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 5);
            assert.equal(reportRow("961").minimized, true);
            assert.equal(reportRow("961").hostHidden, false);
            await acceptCapture();
            winB.minimized = false;
            winB.fire("notify::minimized", winB as never);
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 5, "unminimise at the same placement parks again");
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 6);
            assert.equal(reportRow("961").hostHidden, false);
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("re-parks on proven transitions landing back on the same placement with no intervening capture", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, manager, display, scope, winB } = bootTwoWorkspaces(true);
        try {
            await bootParked(ext);
            // Consume one park at the active placement: the
            // laters-only pass leaves raw hidden true, so the
            // released capture reports truthfully and records
            // the consumed allowance for w0@0.
            winB.change_workspace(manager.workspaces[0] as WorkspaceLike);
            winB.hidden = true;
            winB.fire("workspace-changed", winB as never);
            await flushMicrotasks();
            assert.equal(display.laters.pendingCount(), 1);
            display.laters.runPass();
            await flushMicrotasks();
            assert.equal(reportRow("961").hostHidden, true);
            await acceptCapture();
            // Minimise + unminimise while a capture is in flight:
            // no scan observes the minimised state, and the
            // window lands back on the exact consumed tuple.
            // Only the proven minimized-transition events can
            // allow the continuation to park again.
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const inFlight = captureCount();
            winB.minimized = true;
            winB.fire("notify::minimized", winB as never);
            winB.minimized = false;
            winB.fire("notify::minimized", winB as never);
            await acceptCapture();
            await flushMicrotasks();
            assert.equal(captureCount(), inFlight, "the continuation parks again on the reset allowance");
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), inFlight + 1);
            assert.equal(reportRow("961").hostHidden, false);
            await acceptCapture();
            // Same for an away-and-back membership move during
            // flight, landing again on the consumed tuple.
            winB.hidden = true;
            const consumedAt = captureCount();
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(captureCount(), consumedAt, "the fresh stale hide parks at entry");
            display.laters.runPass();
            await flushMicrotasks();
            assert.equal(captureCount(), consumedAt + 1);
            assert.equal(reportRow("961").hostHidden, true, "consumed again at the same tuple");
            await acceptCapture();
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const inFlightMove = captureCount();
            winB.change_workspace(manager.workspaces[1] as WorkspaceLike);
            winB.fire("workspace-changed", winB as never);
            winB.change_workspace(manager.workspaces[0] as WorkspaceLike);
            winB.hidden = true;
            winB.fire("workspace-changed", winB as never);
            await acceptCapture();
            await flushMicrotasks();
            assert.equal(captureCount(), inFlightMove, "the away-and-back move re-parks the continuation");
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), inFlightMove + 1);
            assert.equal(reportRow("961").hostHidden, false);
            await acceptCapture();
            // Same for an away-and-back monitor move during
            // flight, landing again on the consumed tuple. Only
            // the monitor transition events (window-left-monitor
            // carrying the monitor it left, window-entered-monitor
            // carrying the monitor it entered, window last in
            // both) can allow the continuation to park again.
            winB.hidden = true;
            const consumedMonitorAt = captureCount();
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(captureCount(), consumedMonitorAt, "the fresh stale hide parks at entry");
            display.laters.runPass();
            await flushMicrotasks();
            assert.equal(captureCount(), consumedMonitorAt + 1);
            assert.equal(reportRow("961").hostHidden, true, "consumed again at the same tuple");
            await acceptCapture();
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const inFlightMonitor = captureCount();
            winB.monitor = 1;
            display.fire("window-left-monitor", display as never, 1 as never, winB as never);
            winB.monitor = 0;
            display.fire("window-entered-monitor", display as never, 0 as never, winB as never);
            await acceptCapture();
            await flushMicrotasks();
            assert.equal(captureCount(), inFlightMonitor, "the away-and-back monitor move re-parks the continuation");
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(captureCount(), inFlightMonitor + 1);
            assert.equal(reportRow("961").hostHidden, false);
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("replays a pending ticket exactly once after a pre-ready reply break", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, display, scope } = bootTwoWorkspaces(true);
        try {
            await bootParked(ext);
            const booted = captureCount();
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "first capture in flight");
            // A second wake while in flight coalesces onto the
            // pending ticket instead of starting a parallel round.
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 1, "in-flight wake marks pending only");
            // The pre-ready reply breaks the loop; the pending
            // ticket must replay exactly one fresh capture with
            // no further native event.
            await acceptCapture({ ready: false });
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 2, "finally replay sends exactly one fresh capture after the pre-ready break");
            await acceptCapture();
            await flushMicrotasks();
            assert.equal(captureCount(), booted + 2, "the replay capture settles exactly once");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("uses one fresh window roster on each side of a deferred-show wait", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const { ext, manager, display, scope, winB } = bootTwoWorkspaces(true);
        try {
            await bootParked(ext);
            const booted = captureCount();
            display.listAllWindowsCalls = 0;
            winB.change_workspace(manager.workspaces[0] as WorkspaceLike);
            winB.hidden = true;
            winB.fire("workspace-changed", winB as never);
            await flushMicrotasks();
            assert.equal(display.listAllWindowsCalls, 1, "the parked capture enumerates once");
            assert.equal(captureCount(), booted, "the post-observe gate parks before sending");
            assert.equal(display.laters.pendingCount(), 1);
            const arrivedWhileParked = new FakeWindow(962, "App", RECT, manager.workspaces[0] as WorkspaceLike);
            display.windows = [...display.windows, arrivedWhileParked];
            display.modelShowPass();
            await flushMicrotasks();
            assert.equal(display.listAllWindowsCalls, 2, "the released capture enumerates once, afresh");
            assert.equal(captureCount(), booted + 1);
            assert.equal(reportRow("961").hostHidden, false);
            assert.equal(reportRow("962").hostHidden, false);
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    async function applyTwoFrames(roster: "static" | "removed" | "dynamic"): Promise<void> {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        gjsFake.mutterBooleans.set("dynamic-workspaces", roster === "dynamic");
        const { ext, manager, display, scope, winA, winB } = bootTwoWorkspaces(false);
        winB.change_workspace(manager.workspaces[0] as WorkspaceLike);
        try {
            await bootParked(ext);
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const out = reportRow("960").out as string;
            let enumerations = 0;
            const count = manager.get_n_workspaces.bind(manager);
            manager.get_n_workspaces = (): number => {
                enumerations += 1;
                return count();
            };
            const firstWrite = winA.move_resize_frame.bind(winA);
            winA.move_resize_frame = (...args): void => {
                firstWrite(...args);
                if (roster === "removed") {
                    const removed = manager.workspaces.shift();
                    manager.fire("workspace-removed", manager as never, removed as never);
                }
            };
            let enumerationsAtSecondWrite: number | null = null;
            const secondWrite = winB.move_resize_frame.bind(winB);
            winB.move_resize_frame = (...args): void => {
                enumerationsAtSecondWrite = enumerations;
                secondWrite(...args);
            };
            const windows: WorldReply["windows"] = ["960", "961"].map((win) => ({
                win, out, ws: "ws-a", alloc: null, frame: [25, 25, 250, 250],
                frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
                frame_op: "", floating: false, float_origin: "", cmdSeq: null,
                visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
            }));
            await acceptCapture({ windows });
            assert.deepEqual(winA.moveCalls, [[false, 25, 25, 250, 250]]);
            if (roster === "removed") {
                assert.deepEqual(winB.moveCalls, [], "a removed native workspace must not prove the next frame write");
            } else {
                assert.deepEqual(winB.moveCalls, [[false, 25, 25, 250, 250]]);
                assert.equal(enumerationsAtSecondWrite, roster === "dynamic" ? 2 : 1);
            }
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    }

    it("enumerates a stable workspace roster once across two native frame writes", () => applyTwoFrames("static"));
    it("does not reuse a workspace roster removed during an earlier frame write", () => applyTwoFrames("removed"));
    it("enumerates the dynamic workspace roster before each native frame write", () => applyTwoFrames("dynamic"));

    it("arms synchronously with the structural fence and re-arms when a flip lands mid-pass", () => {
        gjsFake.reset();
        __resetMain();
        const manager = new FakeManager(2);
        const win = new FakeWindow(970, "App", RECT, manager.workspaces[1] as WorkspaceLike);
        win.hidden = true;
        const display = new FakeDisplay(manager, [win], null);
        const scope = installFakeGlobal(display, manager);
        const state = createState();
        try {
            wireSignals(state);
            manager.modelActivate(1);
            assert.equal(state.structuralCounter, 1, "structural fence stays synchronous with the gate arm");
            assert.equal(state.showSettleEpoch, 1);
            assert.ok(state.pendingShowSettleCancel !== null);
            assert.equal(display.laters.pendingCount(), 1);
            manager.modelActivate(0);
            assert.equal(state.showSettleEpoch, 2);
            assert.equal(display.laters.pendingCount(), 1, "one armed wait covers rapid successive flips");
            display.modelShowPass();
            assert.ok(state.pendingShowSettleCancel !== null, "a flip landing before the pass re-arms for the next pass");
            assert.equal(display.laters.pendingCount(), 1);
            display.modelShowPass();
            assert.equal(state.pendingShowSettleCancel, null);
            assert.equal(display.laters.pendingCount(), 0);
            manager.modelActivate(1);
            assert.ok(state.pendingShowSettleCancel !== null);
            retireAuthority(state, "test-retire");
            assert.ok(state.pendingShowSettleCancel !== null, "retirement retains the generation-independent wait");
            assert.equal(display.laters.pendingCount(), 1);
            cancelShowSettleWait(state);
            assert.equal(state.pendingShowSettleCancel, null, "teardown cancel clears synchronously");
            assert.equal(display.laters.pendingCount(), 0);
        } finally {
            for (const disconnect of [...state.signalIds].reverse()) {
                disconnect();
            }
            state.signalIds = [];
            cleanGlobal(scope);
        }
    });

    it("falls back to one bounded GLib idle turn without the laters chain, logging once", () => {
        gjsFake.reset();
        __resetMain();
        const manager = new FakeManager(2);
        const win = new FakeWindow(971, "App", RECT, manager.workspaces[1] as WorkspaceLike);
        win.hidden = true;
        const display = new FakeDisplay(manager, [win], null);
        Object.defineProperty(display, "get_compositor", { value: undefined, configurable: true });
        const stage = new FakeStage();
        const scope = installFakeGlobal(display, manager);
        (scope as unknown as Record<string, unknown>)["stage"] = stage;
        const state = createState();
        const warns: string[] = [];
        state.log = {
            info: (): void => undefined,
            warn: (message: string): void => { warns.push(message); },
            debug: (): void => undefined,
        };
        try {
            wireSignals(state);
            manager.modelActivate(1);
            assert.ok(state.pendingShowSettleCancel !== null, "gate held by the bounded fallback when the laters chain is absent");
            assert.equal(stage.connectCalls, 0, "no stage fallback connection");
            assert.equal(display.laters.pendingCount(), 0);
            assert.equal(__pendingGlue(), 1, "exactly one GLib idle fallback turn is scheduled");
            assert.equal(warns.filter((line) => line.includes("workspace-show-settle-fallback")).length, 1, "the fallback logs once");
            assert.ok(warns[0]?.includes("no-calc-showing-order-guarantee"), "the fallback plainly disclaims calc-showing order");
            stage.fire("before-update");
            display.modelShowPass();
            assert.ok(state.pendingShowSettleCancel !== null, "stage activity alone never releases the fallback wait");
            __flushGlue();
            assert.equal(state.pendingShowSettleCancel, null, "the idle turn releases the gate");
            assert.equal(__pendingGlue(), 0);
            // A second episode re-arms the same single turn and
            // does not log again this enable.
            manager.modelActivate(0);
            assert.ok(state.pendingShowSettleCancel !== null);
            assert.equal(__pendingGlue(), 1);
            __flushGlue();
            assert.equal(state.pendingShowSettleCancel, null);
            assert.equal(warns.filter((line) => line.includes("workspace-show-settle-fallback")).length, 1, "the fallback logs once per enable");
            // Teardown cancels a pending fallback turn.
            manager.modelActivate(1);
            assert.equal(__pendingGlue(), 1);
            cancelShowSettleWait(state);
            assert.equal(state.pendingShowSettleCancel, null);
            assert.equal(__pendingGlue(), 0, "teardown removes the idle fallback source");
            __flushGlue();
            assert.equal(state.pendingShowSettleCancel, null, "no release fires after teardown cancel");
        } finally {
            delete (scope as unknown as Record<string, unknown>)["stage"];
            for (const disconnect of [...state.signalIds].reverse()) {
                disconnect();
            }
            state.signalIds = [];
            cleanGlobal(scope);
        }
    });

    it("releases through the idle fallback when the laters API throws", () => {
        gjsFake.reset();
        __resetMain();
        const manager = new FakeManager(2);
        const win = new FakeWindow(972, "App", RECT, manager.workspaces[1] as WorkspaceLike);
        win.hidden = true;
        const display = new FakeDisplay(manager, [win], null);
        Object.defineProperty(display, "get_compositor", {
            value: (): never => { throw new Error("laters chain gone"); },
            configurable: true,
        });
        const scope = installFakeGlobal(display, manager);
        const state = createState();
        try {
            wireSignals(state);
            manager.modelActivate(1);
            assert.ok(state.pendingShowSettleCancel !== null, "a throwing laters API still arms the bounded fallback");
            assert.equal(__pendingGlue(), 1);
            __flushGlue();
            assert.equal(state.pendingShowSettleCancel, null, "the fallback releases even under a throwing later API");
        } finally {
            for (const disconnect of [...state.signalIds].reverse()) {
                disconnect();
            }
            state.signalIds = [];
            cleanGlobal(scope);
        }
    });
});
