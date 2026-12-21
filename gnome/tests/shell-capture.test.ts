// Extension enable/disable sequencing (capture/input subset)
// through the Node GJS shims: grab and focus-follows-cursor lanes,
// shortcut binding, capture-pause/generation fences, and
// Mutter-gate recovery. Split from shell-bridge.test.ts; see
// tests/support for the shared fakes and harness.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WorkspaceLike } from "gi://Meta";
import type { WorldDragPreview } from "../../ts/world-client/src/index";
import OmnitilerExtension from "../src/extension";
import { GNOME_SHORTCUT_CATALOG } from "../src/shortcuts";
import { gjsFake } from "./gjs/state";
import { __appearPlanner, __completeNextPlannerCall, __fireCapturePause, __fireMutterChanged, __vanishPlanner } from "./gjs/Gio";
import { __clutterFilterCount, __fireClutterFilter } from "./gjs/Clutter";
import { __flushGlue, __pendingGlue } from "./gjs/GLib";
import { __fireOverview, __pressWmAction, __resetMain, __setSessionLocked, __setSessionLockUnreadable, layoutManager } from "./gjs/main";
import { unwireWindow, wireWindow } from "../src/capture-loop";
import { createState } from "../src/runtime-state";
import { BrokerEvalTransport, FakeDisplay, FakeManager, FakeWindow, FakeWindowGroup } from "./support/shell-fakes";
import { Widget as FakeStWidget } from "./gjs/St";
import { acceptBaselineSettings, acceptCapture, acceptPlannerBind, acceptPlannerSettings, bootParked, cleanGlobal, completeDisplayConfig, completePendingHandshake, drainPlannerCalls, drainPlannerToBroker, fakeSettings, flushMicrotasks, grabEvent, installFakeGlobal, lastCaptureReply, m3PreviewWidget, pendingPlannerBody, shortcutSettings, type BrokerReplyRecord } from "./support/shell-harness";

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
            assert.equal(state.windowWiring.get(foreign)?.length, 12);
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
        scope.stage = { get_actor_at_pos: (): null => null };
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
            assert.equal(__clutterFilterCount(), 1);
            __flushGlue();
            await flushMicrotasks();
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                await acceptCapture();
            }
            win.fullscreen = true;
            win.fire("notify::fullscreen", win as never);
            assert.equal(__clutterFilterCount(), 0);
            await acceptCapture();
            win.fullscreen = false;
            win.fire("notify::fullscreen", win as never);
            assert.equal(__clutterFilterCount(), 1);
            await acceptCapture();

            pointer = [400, 300];
            const winActor = {
                get_meta_window: (): FakeWindow => win,
                get_parent: (): null => null,
            };
            __fireClutterFilter(grabEvent(3, 0, 0), winActor);
            assert.equal(__pendingGlue() >= 1, true);
            assert.equal(gjsFake.glueQueue.every((entry) => entry.kind === "idle"), true);
            __flushGlue();
            await flushMicrotasks();
            const body = pendingPlannerBody("DescribeWorld");
            const report = body.report as { cursor?: readonly [number, number] | null };
            assert.deepEqual(report.cursor, [400, 300]);
            assert.equal(gjsFake.glueQueue.every((entry) => entry.kind === "idle"), true);
            booleans["focus-follows-cursor"] = false;
            assert.equal(changeHandlers.length, 1);
            changeHandlers[0]?.();
            assert.equal(__clutterFilterCount(), 0);
            await acceptCapture();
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

    it("focus-follows-cursor enable applies fullscreen suspension before arming the filter", async () => {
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
            assert.equal(__clutterFilterCount(), 0);
            booleans["focus-follows-cursor"] = true;
            assert.equal(changeHandlers.length, 1);
            changeHandlers[0]?.();
            // The focused window is fullscreen: enabling FFC must
            // land suspended, so no motion filter arms.
            assert.equal(__clutterFilterCount(), 0);
            await flushMicrotasks();
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                await acceptCapture();
            }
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
            display.fire("notify::focus-window");
            await flushMicrotasks();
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
        scope.stage = { get_actor_at_pos: (): null => null };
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
            // bind flight with the tracker disarmed: no filter
            // installed, no cursor facts sampled.
            const refusedReport = pendingPlannerBody("DescribeWorld").report as { cursor?: unknown; cursorHit?: unknown };
            assert.ok(refusedReport.cursor == null);
            assert.ok(refusedReport.cursorHit == null);
            assert.equal(__clutterFilterCount(), 0);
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
            assert.ok(retryReport.cursor == null);
            assert.equal(__clutterFilterCount(), 0);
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
