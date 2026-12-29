// Monitor hotplug quieting (M4.4 transient noise): Mutter replaces
// its logical monitors BEFORE notifying, emits the internal
// monitors-changed phase (display on_monitors_changed_internal
// rewrites every window's monitor and emits window-left/entered-
// monitor), and only then the public monitors-changed the Shell
// LayoutManager and this extension listen to (mutter
// meta-monitor-manager.c notify + display.c, 48.0 and 51.1;
// gnome-shell layout.js _updateMonitors runs on the public signal).
// Captures triggered by the internal-phase window signals therefore
// observe the NEW logical count through Meta.Display while
// Main.layoutManager.monitors still holds the OLD roster. The fake
// host below models exactly that phase order: logical state (and
// window monitors) switch first, layoutManager.monitors and the
// extension's monitors-changed handler (retire + recovery fetch)
// follow in the public phase. Every indexed Mutter read is recorded
// when its index falls outside the current logical range, mirroring
// the g_return_if_fail assertion Mutter logs for such reads.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import OmnitilerExtension from "../src/extension";
import { silentLogger } from "../src/log";
import type { RuntimeState } from "../src/runtime-state";
import { createPresentationPort } from "../src/shell-host";
import { gjsFake } from "./gjs/state";
import { __appearPlanner } from "./gjs/Gio";
import { __flushGlue } from "./gjs/GLib";
import { __resetMain, layoutManager, overview } from "./gjs/main";
import { BrokerEvalTransport, FakeDisplay, FakeManager, FakeWindow } from "./support/shell-fakes";
import { cleanGlobal, completeDisplayConfig, drainPlannerToBroker, fireMonitorsChanged, flushMicrotasks, installFakeGlobal, lastCaptureReply, setMonitorConnectorIndex, shortcutSettings, type BrokerReplyRecord } from "./support/shell-harness";

const DP_RECT = { x: 0, y: 0, width: 1280, height: 1024 };
const HDMI_RECT = { x: 1280, y: 0, width: 1920, height: 1080 };
const HDMI_ALONE_RECT = { x: 0, y: 0, width: 1920, height: 1080 };
const DP_WORK = { x: 0, y: 0, width: 1280, height: 984 };
const HDMI_WORK = { x: 1280, y: 0, width: 1920, height: 1040 };
const HDMI_ALONE_WORK = { x: 0, y: 0, width: 1920, height: 1040 };

interface HotplugBoot {
    readonly ext: OmnitilerExtension;
    readonly display: FakeDisplay;
    readonly manager: FakeManager;
    readonly winA: FakeWindow;
    readonly winB: FakeWindow;
    readonly winC: FakeWindow;
    readonly transport: BrokerEvalTransport;
    readonly replies: BrokerReplyRecord[];
    readonly scope: Record<string, unknown>;
    readonly oor: string[];
    readonly logs: string[];
    readonly primary: { value: number };
    readonly scales: number[];
    readonly gen1: string;
}

function fireMonitorCycle(display: FakeDisplay, win: FakeWindow, leftIndex: number, enteredIndex: number): void {
    display.fire("window-left-monitor", display as never, leftIndex as never, win as never);
    display.fire("window-entered-monitor", display as never, enteredIndex as never, win as never);
}

function encodeRefusals(logs: readonly string[]): number {
    return logs.filter((line) => line.includes("event=report-encode-refused")).length;
}

function assertRetiled(win: FakeWindow, baseline: number, rects: ReadonlyArray<typeof DP_RECT>): void {
    assert.ok(win.moveCalls.length > baseline, `window ${win.stableSequence} was not retiled after rebind`);
    const last = win.moveCalls[win.moveCalls.length - 1];
    assert.ok(last !== undefined);
    const [, x, y, w, h] = last;
    const inside = rects.some((r) => x >= r.x && y >= r.y && x + w <= r.x + r.width && y + h <= r.y + r.height);
    assert.equal(inside, true, `window ${win.stableSequence} frame [${x},${y},${w},${h}] outside every output`);
}

async function bootHotplug(twoOutputs: boolean): Promise<HotplugBoot> {
    gjsFake.reset();
    __resetMain();
    gjsFake.settings = shortcutSettings();
    gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
    gjsFake.mutterBooleans.set("dynamic-workspaces", false);
    const primary = { value: twoOutputs ? 1 : 0 };
    const scales = twoOutputs ? [1, 1.5] : [1.5];
    const oor: string[] = [];
    const logs: string[] = [];

    const manager = new FakeManager(2);
    const ws0 = manager.workspaces[0] as InstanceType<typeof FakeManager>["workspaces"][number];
    if (twoOutputs) {
        ws0.workAreas.set(0, DP_WORK);
        ws0.workAreas.set(1, HDMI_WORK);
    } else {
        ws0.workAreas.set(0, HDMI_ALONE_WORK);
    }
    const winA = new FakeWindow(401, "App", { x: 1300, y: 20, width: 200, height: 200 }, ws0);
    const winB = new FakeWindow(402, "App", { x: 1600, y: 20, width: 200, height: 200 }, ws0);
    const winC = new FakeWindow(403, "App", { x: 100, y: 20, width: 200, height: 200 }, ws0);
    // The secondary fixture rides every workspace (primary-only
    // static secondary), exactly as Mutter presents it there.
    winC.onAllWorkspaces = true;
    if (twoOutputs) {
        winA.monitor = 1;
        winB.monitor = 1;
        winC.monitor = 0;
    }
    const display = new FakeDisplay(manager, [winA, winB, winC], winA);
    display.monitorGeometries = twoOutputs ? [DP_RECT, HDMI_RECT] : [HDMI_ALONE_RECT];
    layoutManager.monitors = twoOutputs ? [{}, {}] : [{}];

    // Strict indexed-read recording: an index outside the CURRENT
    // logical range is the Mutter assertion case. Reads still answer
    // with the pre-fix fallback shapes so the old behaviour plays out.
    const origGeometry = display.get_monitor_geometry.bind(display);
    display.get_monitor_geometry = (m: number) => {
        if (m < 0 || m >= display.get_n_monitors()) {
            oor.push(`geometry:${m}`);
        }
        return origGeometry(m);
    };
    display.get_monitor_scale = (m: number) => {
        if (m < 0 || m >= display.get_n_monitors()) {
            oor.push(`scale:${m}`);
        }
        return scales[m] ?? 1;
    };
    const origFullscreen = display.get_monitor_in_fullscreen.bind(display);
    display.get_monitor_in_fullscreen = (m: number) => {
        if (m < 0 || m >= display.get_n_monitors()) {
            oor.push(`fullscreen:${m}`);
        }
        return origFullscreen(m);
    };
    display.get_primary_monitor = () => primary.value;
    for (const ws of manager.workspaces) {
        const origWorkArea = ws.get_work_area_for_monitor.bind(ws);
        ws.get_work_area_for_monitor = (m: number) => {
            if (m < 0 || m >= display.get_n_monitors()) {
                oor.push(`workarea:${m}`);
            }
            return origWorkArea(m);
        };
    }

    const scope = installFakeGlobal(display, manager);
    if (twoOutputs) {
        setMonitorConnectorIndex("DP-1", 0);
        setMonitorConnectorIndex("HDMI-1", 1);
    } else {
        setMonitorConnectorIndex("HDMI-1", 0);
    }
    const ext = new OmnitilerExtension();
    const transport = BrokerEvalTransport.start({ gnome: true });
    const replies: BrokerReplyRecord[] = [];
    __appearPlanner(":1.42");
    ext.enable();
    completeDisplayConfig(twoOutputs
        ? [["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]]
        : [["HDMI-1", "ACME", "Mon", "S1"]]);
    await drainPlannerToBroker(transport, replies);
    const first = lastCaptureReply(replies);
    assert.equal(first["ready"], true, `boot capture not ready: ${JSON.stringify(first).slice(0, 400)}`);
    oor.length = 0;
    logs.length = 0;
    return {
        ext, display, manager, winA, winB, winC, transport, replies, scope,
        oor, logs, primary, scales, gen1: first["gen"] as string,
    };
}

async function settleRebind(boot: HotplugBoot, segmentStart: number): Promise<Record<string, unknown>> {
    await drainPlannerToBroker(boot.transport, boot.replies);
    const segment = boot.replies.slice(segmentStart);
    assert.equal(segment.some((record) => record.reply["type"] === "resume-reply"), false,
        "hotplug replayed a resume instead of a fresh handshake");
    assert.equal(
        segment.filter((record) => record.reply["type"] === "handshake-reply").length,
        1,
        "edge did not produce exactly one fresh handshake",
    );
    const ready = lastCaptureReply(boot.replies);
    assert.equal(ready["ready"], true, `rebind capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
    assert.notEqual(ready["gen"], boot.gen1);
    return ready;
}

describe("monitor hotplug quieting", () => {
    it("disconnect: internal-phase captures read no out-of-range monitor and encode nothing refused", async () => {
        const boot = await bootHotplug(true);
        const { display, manager, winA, winB, winC, oor, logs, primary, scales } = boot;
        const origLog = console.log;
        console.log = (...args: unknown[]): void => { logs.push(args.map(String).join(" ")); };
        try {
            const ws0 = manager.workspaces[0] as FakeManager["workspaces"][number];
            // INTERNAL phase: logical monitors already shrank to the
            // lone primary (numbered 0 now), Mutter rewrote every
            // window's monitor, Shell layout still lists two.
            display.monitorGeometries = [HDMI_ALONE_RECT];
            primary.value = 0;
            scales.length = 0;
            scales.push(1.5);
            ws0.workAreas.set(0, HDMI_ALONE_WORK);
            winA.monitor = 0;
            winB.monitor = 0;
            winC.monitor = 0;
            const callsBefore = gjsFake.plannerCalls.length;
            fireMonitorCycle(display, winA, 1, 0);
            fireMonitorCycle(display, winB, 1, 0);
            fireMonitorCycle(display, winC, 0, 0);
            await flushMicrotasks();
            __flushGlue();
            assert.deepEqual(oor, [], "internal-phase capture read a monitor outside the current range");
            assert.equal(encodeRefusals(logs), 0, "internal-phase capture was encode-refused");
            assert.equal(gjsFake.plannerCalls.length, callsBefore,
                "capture started while the layout roster was known stale");

            // PUBLIC phase: Shell updates its roster first, then the
            // extension retires and fetches a fresh DisplayConfig.
            layoutManager.monitors = [{}];
            const segmentStart = boot.replies.length;
            const moves0 = [winA.moveCalls.length, winB.moveCalls.length, winC.moveCalls.length];
            fireMonitorsChanged();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsBefore,
                "planner traffic moved while hotplug DisplayConfig pending");
            setMonitorConnectorIndex("HDMI-1", 0);
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"]]);
            const ready = await settleRebind(boot, segmentStart);
            assert.deepEqual(
                (ready["outputs"] as Array<Record<string, unknown>>).map((row) => row["out"]),
                ["o-HDMI-1"],
            );
            assertRetiled(winA, moves0[0] as number, [HDMI_ALONE_RECT]);
            assertRetiled(winB, moves0[1] as number, [HDMI_ALONE_RECT]);
            assertRetiled(winC, moves0[2] as number, [HDMI_ALONE_RECT]);
            assert.deepEqual(oor, [], "rebound capture read a monitor outside the current range");
            assert.equal(encodeRefusals(logs), 0);
        } finally {
            console.log = origLog;
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("reconnect: internal-phase captures are held, not encode-refused, then one retire and rebind retile", async () => {
        const boot = await bootHotplug(false);
        const { display, manager, winA, winB, winC, oor, logs, primary, scales } = boot;
        const origLog = console.log;
        console.log = (...args: unknown[]): void => { logs.push(args.map(String).join(" ")); };
        try {
            const ws0 = manager.workspaces[0] as FakeManager["workspaces"][number];
            // INTERNAL phase: the secondary logical monitor exists
            // again at index 0 and the primary renumbered to 1
            // (config order), every window rewritten to the primary's
            // new number, Shell layout still lists only one monitor.
            display.monitorGeometries = [DP_RECT, HDMI_RECT];
            primary.value = 1;
            scales.length = 0;
            scales.push(1, 1.5);
            ws0.workAreas.set(0, DP_WORK);
            ws0.workAreas.set(1, HDMI_WORK);
            winA.monitor = 1;
            winB.monitor = 1;
            winC.monitor = 1;
            const callsBefore = gjsFake.plannerCalls.length;
            fireMonitorCycle(display, winA, 0, 1);
            fireMonitorCycle(display, winB, 0, 1);
            fireMonitorCycle(display, winC, 0, 1);
            await flushMicrotasks();
            __flushGlue();
            assert.deepEqual(oor, [], "internal-phase capture read a monitor outside the current range");
            assert.equal(encodeRefusals(logs), 0, "internal-phase capture was encode-refused");
            assert.equal(gjsFake.plannerCalls.length, callsBefore,
                "capture started while the layout roster was known stale");

            // PUBLIC phase as above; the roster grows back to two.
            layoutManager.monitors = [{}, {}];
            const segmentStart = boot.replies.length;
            const moves0 = [winA.moveCalls.length, winB.moveCalls.length, winC.moveCalls.length];
            fireMonitorsChanged();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsBefore,
                "planner traffic moved while hotplug DisplayConfig pending");
            setMonitorConnectorIndex("DP-1", 0);
            setMonitorConnectorIndex("HDMI-1", 1);
            completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]]);
            const ready = await settleRebind(boot, segmentStart);
            assert.deepEqual(
                (ready["outputs"] as Array<Record<string, unknown>>).map((row) => row["out"]).sort(),
                ["o-DP-1", "o-HDMI-1"],
            );
            assertRetiled(winA, moves0[0] as number, [DP_RECT, HDMI_RECT]);
            assertRetiled(winB, moves0[1] as number, [DP_RECT, HDMI_RECT]);
            assertRetiled(winC, moves0[2] as number, [DP_RECT, HDMI_RECT]);
            assert.deepEqual(oor, [], "rebound capture read a monitor outside the current range");
            assert.equal(encodeRefusals(logs), 0);
        } finally {
            console.log = origLog;
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("scale-only change: counts stay equal, captures keep flowing, retire and rebind still land once", async () => {
        const boot = await bootHotplug(true);
        const { display, winA, oor, logs, scales } = boot;
        const origLog = console.log;
        console.log = (...args: unknown[]): void => { logs.push(args.map(String).join(" ")); };
        try {
            // Internal phase with an unchanged roster: the primary's
            // scale changes under the same logical count, so no
            // capture is held and none reads out of range.
            scales[1] = 2;
            const callsBefore = gjsFake.plannerCalls.length;
            fireMonitorCycle(display, winA, 1, 1);
            await flushMicrotasks();
            __flushGlue();
            assert.deepEqual(oor, []);
            assert.equal(encodeRefusals(logs), 0);
            await drainPlannerToBroker(boot.transport, boot.replies);
            assert.ok(gjsFake.plannerCalls.length > callsBefore,
                "equal-count capture was held instead of flowing");

            const segmentStart = boot.replies.length;
            fireMonitorsChanged();
            await flushMicrotasks();
            completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]]);
            const ready = await settleRebind(boot, segmentStart);
            assert.deepEqual(
                (ready["outputs"] as Array<Record<string, unknown>>).map((row) => row["out"]).sort(),
                ["o-DP-1", "o-HDMI-1"],
            );
            const describe = [...gjsFake.plannerCalls].reverse()
                .find((call) => call.method === "DescribeWorld" && call.completed);
            assert.ok(describe !== undefined);
            const report = (JSON.parse(describe.body) as Record<string, unknown>)["report"] as Record<string, unknown>;
            const screens = report["screens"] as Array<Record<string, unknown>>;
            assert.equal(screens.find((row) => row["out"] === "o-HDMI-1")?.["scale"], 2,
                "rebound capture did not carry the new primary scale");
            assert.deepEqual(oor, []);
            assert.equal(encodeRefusals(logs), 0);
        } finally {
            console.log = origLog;
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("primary change: counts stay equal, windows renumber in range, retire and rebind still land once", async () => {
        const boot = await bootHotplug(true);
        const { display, manager, winA, winB, winC, oor, logs, primary, scales } = boot;
        const origLog = console.log;
        console.log = (...args: unknown[]): void => { logs.push(args.map(String).join(" ")); };
        try {
            const ws0 = manager.workspaces[0] as FakeManager["workspaces"][number];
            // Internal phase: logical order swapped (primary now
            // index 0), roster size unchanged, Shell layout still
            // holds two entries.
            display.monitorGeometries = [
                { x: 0, y: 0, width: 1920, height: 1080 },
                { x: 1920, y: 0, width: 1280, height: 1024 },
            ];
            primary.value = 0;
            scales[0] = 1.5;
            scales[1] = 1;
            ws0.workAreas.set(0, { x: 0, y: 0, width: 1920, height: 1040 });
            ws0.workAreas.set(1, { x: 1920, y: 0, width: 1280, height: 984 });
            winA.monitor = 0;
            winB.monitor = 0;
            winC.monitor = 1;
            fireMonitorCycle(display, winA, 1, 0);
            fireMonitorCycle(display, winC, 0, 1);
            await flushMicrotasks();
            __flushGlue();
            assert.deepEqual(oor, [], "primary-change capture read a monitor outside the current range");
            assert.equal(encodeRefusals(logs), 0);

            const segmentStart = boot.replies.length;
            layoutManager.monitors = [{}, {}];
            fireMonitorsChanged();
            await flushMicrotasks();
            setMonitorConnectorIndex("HDMI-1", 0);
            setMonitorConnectorIndex("DP-1", 1);
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"], ["DP-1", "ACME", "MonTwo", "S2"]]);
            const ready = await settleRebind(boot, segmentStart);
            assert.deepEqual(
                (ready["outputs"] as Array<Record<string, unknown>>).map((row) => row["out"]).sort(),
                ["o-DP-1", "o-HDMI-1"],
            );
            assert.deepEqual(oor, []);
            assert.equal(encodeRefusals(logs), 0);
        } finally {
            console.log = origLog;
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("fullscreen port: a held row for a removed monitor never reaches the indexed getter", () => {
        gjsFake.reset();
        __resetMain();
        const manager = new FakeManager(1);
        const display = new FakeDisplay(manager, [], null);
        // Post-disconnect: Mutter's logical range is the lone primary.
        display.monitorGeometries = [{ x: 0, y: 0, width: 1920, height: 1080 }];
        const calls: number[] = [];
        const origFullscreen = display.get_monitor_in_fullscreen.bind(display);
        display.get_monitor_in_fullscreen = (m: number) => {
            calls.push(m);
            return origFullscreen(m);
        };
        const scope = installFakeGlobal(display, manager);
        try {
            // Held outputs still carry the removed secondary (index 1)
            // until the rebound snapshot replaces them.
            const state = {
                outputs: [
                    { out: "o-HDMI-1", monitorIndex: 0 },
                    { out: "o-DP-1", monitorIndex: 1 },
                ],
                scope: [],
                unmanagedWindows: new WeakSet(),
                log: silentLogger,
            } as unknown as RuntimeState;
            const port = createPresentationPort(state);
            assert.equal(port.outputPaintable("o-DP-1"), false,
                "removed monitor must fail the paint gate closed");
            assert.deepEqual(calls, [],
                "guard let an out-of-range index reach get_monitor_in_fullscreen");
            // Control: the surviving monitor still reads through.
            assert.equal(port.outputPaintable("o-HDMI-1"), true);
            assert.deepEqual(calls, [0]);
        } finally {
            cleanGlobal(scope);
        }
    });

    it("border paint gate: live focused window's own fullscreen state, not the monitor-wide veto", () => {
        gjsFake.reset();
        __resetMain();
        const manager = new FakeManager(1);
        const ws0 = manager.workspaces[0] as InstanceType<typeof FakeManager>["workspaces"][number];
        const ordinary = new FakeWindow(501, "Calc", { x: 10, y: 10, width: 200, height: 150 }, ws0);
        ordinary.monitor = 0;
        const game = new FakeWindow(502, "Game", { x: 0, y: 0, width: 1920, height: 1080 }, ws0);
        game.monitor = 0;
        game.fullscreen = true;
        const display = new FakeDisplay(manager, [ordinary, game], ordinary);
        display.monitorGeometries = [{ x: 0, y: 0, width: 1920, height: 1080 }, { x: 1920, y: 0, width: 1920, height: 1080 }];
        // An unfocused fullscreen window occupies monitor 0.
        display.monitorFullscreen = true;
        const scope = installFakeGlobal(display, manager);
        try {
            const state = {
                outputs: [
                    { out: "o-HDMI-1", monitorIndex: 0 },
                    { out: "o-DP-1", monitorIndex: 1 },
                ],
                scope: [],
                unmanagedWindows: new WeakSet(),
                log: silentLogger,
            } as unknown as RuntimeState;
            const port = createPresentationPort(state);
            // Ordinary focused window above the fullscreen one: the
            // border gate opens while the monitor-wide (preview) gate
            // stays shut on that monitor.
            assert.equal(port.borderPaintable("o-HDMI-1"), true);
            assert.equal(port.outputPaintable("o-HDMI-1"), false);
            // The fullscreen window takes focus back: same live read,
            // no cached verdict, the next call already fails closed.
            display.focus = game;
            assert.equal(port.borderPaintable("o-HDMI-1"), false);
            display.focus = ordinary;
            assert.equal(port.borderPaintable("o-HDMI-1"), true);
            // The focused window itself transitions into fullscreen:
            // the very next read hides, without any new focus event.
            ordinary.make_fullscreen();
            assert.equal(port.borderPaintable("o-HDMI-1"), false);
            ordinary.unmake_fullscreen();
            assert.equal(port.borderPaintable("o-HDMI-1"), true);
            // Focus on another monitor proves nothing for this
            // monitor while it has a fullscreen window: fail
            // closed there, and on the focused window's own output.
            game.monitor = 1;
            display.focus = game;
            assert.equal(port.borderPaintable("o-HDMI-1"), false);
            assert.equal(port.borderPaintable("o-DP-1"), false);
            display.focus = ordinary;
            // Null or throwing focus proves nothing over a
            // fullscreen monitor, but with no fullscreen on the
            // monitor the gate matches HEAD (paints).
            display.focus = null;
            assert.equal(port.borderPaintable("o-HDMI-1"), false);
            display.monitorFullscreen = false;
            assert.equal(port.borderPaintable("o-HDMI-1"), true);
            display.monitorFullscreen = true;
            const origFocusWindow = display.get_focus_window.bind(display);
            display.get_focus_window = (): never => { throw new Error("unreadable"); };
            assert.equal(port.borderPaintable("o-HDMI-1"), false);
            display.get_focus_window = origFocusWindow;
            display.focus = ordinary;
            // Overview visible or unproven fails closed everywhere.
            overview.visible = true;
            assert.equal(port.borderPaintable("o-HDMI-1"), false);
            Reflect.set(overview, "visible", "yes");
            assert.equal(port.borderPaintable("o-HDMI-1"), false);
            overview.visible = false;
            // Unknown focused-window state fails closed: unreadable
            // fullscreen flag, then unreadable monitor.
            const origFullscreen = ordinary.is_fullscreen.bind(ordinary);
            ordinary.is_fullscreen = (): boolean => { throw new Error("unreadable"); };
            assert.equal(port.borderPaintable("o-HDMI-1"), false);
            Reflect.set(ordinary, "is_fullscreen", undefined);
            assert.equal(port.borderPaintable("o-HDMI-1"), false);
            Reflect.set(ordinary, "is_fullscreen", "yes");
            assert.equal(port.borderPaintable("o-HDMI-1"), false);
            ordinary.is_fullscreen = origFullscreen;
            const origMonitor = ordinary.get_monitor.bind(ordinary);
            ordinary.get_monitor = (): number => { throw new Error("unreadable"); };
            assert.equal(port.borderPaintable("o-HDMI-1"), false);
            ordinary.get_monitor = origMonitor;
            // Unproved/unknown output rows fail closed too.
            assert.equal(port.borderPaintable("o-missing"), false);
        } finally {
            overview.visible = false;
            cleanGlobal(scope);
        }
    });
});
