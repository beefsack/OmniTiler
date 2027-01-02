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
// extension's monitors-changed handler (gate + recovery fetch)
// follow in the public phase. Every indexed Mutter read is recorded
// when its index falls outside the current logical range, mirroring
// the g_return_if_fail assertion Mutter logs for such reads.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import { readGnomeAppMenuState } from "../src/capture-loop";
import OmnitilerExtension from "../src/extension";
import { silentLogger } from "../src/log";
import type { RuntimeState } from "../src/runtime-state";
import { createPresentationPort } from "../src/shell-host";
import { gjsFake } from "./gjs/state";
import { __appearPlanner, __completeNextPlannerCall, __firePrepareForSleep } from "./gjs/Gio";
import { __flushGlue, __setTimeoutFailure } from "./gjs/GLib";
import { __pressWmAction, __resetMain, layoutManager, overview } from "./gjs/main";
import { BrokerEvalTransport, FakeDisplay, FakeManager, FakeWindow } from "./support/shell-fakes";
import { bindShortcutLane, cleanGlobal, completeDisplayConfig, drainPlannerToBroker, failDisplayConfig, fireMonitorsChanged, flushMicrotasks, grabEvent, installFakeGlobal, lastCaptureReply, pressToggleWorkspaceTiling, setMonitorConnectorIndex, shortcutSettings, type BrokerReplyRecord } from "./support/shell-harness";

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

type PlannerCall = (typeof gjsFake.plannerCalls)[number];

function pendingDescribe(): PlannerCall {
    const call = gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method === "DescribeWorld");
    assert.ok(call, "no in-flight DescribeWorld capture");
    return call;
}

function inlineOpsOf(body: string): string[] {
    const parsed = JSON.parse(body) as { inlineCommands?: Array<{ op?: string }> };
    return (parsed.inlineCommands ?? []).map((cmd) => cmd.op ?? "");
}

// Send one in-flight capture to the real broker, record its reply
// like the drain helper, but withhold delivery into the adapter:
// the reply lands only when the caller completes the planner call.
async function forwardWithheld(boot: HotplugBoot, call: PlannerCall): Promise<{ replyText: string; parsed: Record<string, unknown> }> {
    const replyText = await boot.transport.call(call.method, call.body);
    let parsed: Record<string, unknown> = {};
    try {
        parsed = JSON.parse(replyText) as Record<string, unknown>;
    } catch (error) {
        void error;
    }
    boot.replies.push({ method: call.method, reply: parsed });
    return { replyText, parsed };
}

async function deliverReply(replyText: string): Promise<void> {
    assert.equal(__completeNextPlannerCall(replyText, "DescribeWorld"), true);
    await flushMicrotasks();
    await flushMicrotasks();
}

// Bounded drain after a press: the press rides a capture; drain to
// park and return the freshest capture reply.
async function pressAndPark(boot: HotplugBoot, token: string): Promise<Record<string, unknown>> {
    assert.equal(__pressWmAction(token), true, `press ${token} failed closed`);
    __flushGlue();
    await drainPlannerToBroker(boot.transport, boot.replies);
    return lastCaptureReply(boot.replies);
}

async function bootHotplug(twoOutputs: boolean, options: { primaryOnly?: boolean } = {}): Promise<HotplugBoot> {
    gjsFake.reset();
    __resetMain();
    gjsFake.settings = shortcutSettings();
    gjsFake.mutterBooleans.set("workspaces-only-on-primary", options.primaryOnly ?? true);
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

// Gated success: the fresh DisplayConfig proves the live roster
// before the bounded gate expires, so the session, its settings
// generation and every retained behaviour stand - no retire, no
// fresh handshake, no resume replay. Only captures move.
async function settleGated(boot: HotplugBoot, segmentStart: number): Promise<Record<string, unknown>> {
    await drainPlannerToBroker(boot.transport, boot.replies);
    const segment = boot.replies.slice(segmentStart);
    assert.equal(segment.some((record) => record.reply["type"] === "handshake-reply"), false,
        "gated hotplug retired the session instead of resuming in place");
    assert.equal(segment.some((record) => record.reply["type"] === "resume-reply"), false,
        "gated hotplug replayed a resume instead of capturing fresh");
    const ready = lastCaptureReply(boot.replies);
    assert.equal(ready["ready"], true, `gated capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
    assert.equal(ready["gen"], boot.gen1, "gated hotplug changed the session generation");
    return ready;
}

// Safe restart: exactly one fresh handshake, no resume replay,
// and the settled capture runs on a new generation.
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

function glueTimeouts(): Array<{ id: number; interval: number }> {
    return (gjsFake.glueQueue as unknown as Array<{ id: number; kind: string; interval: number }>)
        .filter((entry) => entry.kind === "timeout");
}

// Topology choreography shared by the gate regressions below. Each
// helper models the public phase only: Shell's roster and every
// window monitor already moved, then monitors-changed fires (the
// extension gates and fetches). Returns the reply segment start.
async function unplugSecondaryDp(boot: HotplugBoot): Promise<number> {
    const { display, manager, winA, winB, winC, primary, scales } = boot;
    const ws0 = manager.workspaces[0] as FakeManager["workspaces"][number];
    display.monitorGeometries = [HDMI_ALONE_RECT];
    primary.value = 0;
    scales.length = 0;
    scales.push(1.5);
    ws0.workAreas.set(0, HDMI_ALONE_WORK);
    winA.monitor = 0;
    winB.monitor = 0;
    winC.monitor = 0;
    layoutManager.monitors = [{}];
    const segmentStart = boot.replies.length;
    setMonitorConnectorIndex("HDMI-1", 0);
    fireMonitorsChanged();
    await flushMicrotasks();
    return segmentStart;
}

async function unplugPrimaryHdmi(boot: HotplugBoot): Promise<number> {
    const { display, manager, winA, winB, winC, primary, scales } = boot;
    const ws0 = manager.workspaces[0] as FakeManager["workspaces"][number];
    display.monitorGeometries = [DP_RECT];
    primary.value = 0;
    scales.length = 0;
    scales.push(1);
    ws0.workAreas.set(0, DP_WORK);
    winA.monitor = 0;
    winB.monitor = 0;
    winC.monitor = 0;
    layoutManager.monitors = [{}];
    const segmentStart = boot.replies.length;
    setMonitorConnectorIndex("DP-1", 0);
    fireMonitorsChanged();
    await flushMicrotasks();
    return segmentStart;
}

async function replugBoth(boot: HotplugBoot): Promise<number> {
    const { display, manager, winA, winB, winC, primary, scales } = boot;
    const ws0 = manager.workspaces[0] as FakeManager["workspaces"][number];
    display.monitorGeometries = [DP_RECT, HDMI_RECT];
    primary.value = 1;
    scales.length = 0;
    scales.push(1, 1.5);
    ws0.workAreas.set(0, DP_WORK);
    ws0.workAreas.set(1, HDMI_WORK);
    winA.monitor = 1;
    winB.monitor = 1;
    winC.monitor = 0;
    layoutManager.monitors = [{}, {}];
    const segmentStart = boot.replies.length;
    setMonitorConnectorIndex("DP-1", 0);
    setMonitorConnectorIndex("HDMI-1", 1);
    fireMonitorsChanged();
    await flushMicrotasks();
    return segmentStart;
}

const BOTH_ROWS: Array<readonly [string, string, string, string]> = [["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]];

function displayConfigFetches(): number {
    return gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length;
}

function workspaceModeOf(reply: Record<string, unknown>, out: string): string | undefined {
    const rows = reply["workspaces"] as Array<Record<string, unknown>> | undefined;
    return rows?.find((row) => row["out"] === out)?.["mode"] as string | undefined;
}

// Two live monitors and a running broker lease, then a
// monitors-changed signal whose fetched config proves only the
// surviving DP output: short of the two-monitor roster, so the
// gate stands, the binder is truly unbound and the menu reads
// Paused. The catch-up then drops the second monitor from
// Mutter and Shell's layout WITHOUT delivering a second config,
// so the very same held DP-only config now covers the proved
// count and is fresh - yet nothing unpauses until a native event
// or the gate timer spends the gate. Returns the segment and
// the fetch count at the signal, for the endpoint assertions.
async function bootPausedOnShortReadyGoneFresh(boot: HotplugBoot): Promise<{
    readonly state: RuntimeState;
    readonly segmentStart: number;
    readonly fetchesAfterSignal: number;
}> {
    const { display, manager, winA, winB, winC, primary, scales } = boot;
    // Test-only seam: the extension keeps its state private and rigs read it back.
    const state = (boot.ext as unknown as { readonly _state: RuntimeState })._state;
    bindShortcutLane();
    await flushMicrotasks();
    assert.equal(readGnomeAppMenuState(state).statusLabel, "Status: Running",
        "broker lease not running before the signal");

    const callsBefore = gjsFake.plannerCalls.length;
    const segmentStart = boot.replies.length;
    fireMonitorsChanged();
    await flushMicrotasks();
    const fetchesAfterSignal = displayConfigFetches();
    completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"]]);
    await flushMicrotasks();

    assert.equal(state.hotplugPaused, true, "short ready config lifted the gate");
    assert.equal(state.shortcutBinder?.isPaused, true, "binder not latched paused under the short-ready gate");
    assert.equal(readGnomeAppMenuState(state).statusLabel, "Status: Paused",
        "menu did not read Paused under the short-ready gate");
    assert.equal(__pressWmAction("resize-grow-right"), false,
        "shortcut still bound while the short-ready gate stands");
    assert.equal(gjsFake.plannerCalls.length, callsBefore,
        "planner traffic moved while the short-ready gate stands");

    // Catch-up only: Mutter's logical count and Shell's layout
    // roster drop to the lone DP output. No second config is
    // delivered, so freshness can only come from the held
    // DP-only config now covering the proved count.
    const ws0 = manager.workspaces[0] as FakeManager["workspaces"][number];
    display.monitorGeometries = [DP_RECT];
    primary.value = 0;
    scales.length = 0;
    scales.push(1);
    ws0.workAreas.delete(1);
    ws0.workAreas.set(0, DP_WORK);
    winA.monitor = 0;
    winB.monitor = 0;
    winC.monitor = 0;
    layoutManager.monitors = [{}];
    await flushMicrotasks();

    assert.equal(state.hotplugPaused, true, "catch-up alone lifted the gate before any endpoint ran");
    assert.equal(state.shortcutBinder?.isPaused, true, "catch-up alone unpaused the binder");
    assert.equal(readGnomeAppMenuState(state).statusLabel, "Status: Paused",
        "catch-up alone flipped the menu off Paused");
    assert.equal(displayConfigFetches(), fetchesAfterSignal,
        "catch-up refetched instead of reusing the held short config");
    return { state, segmentStart, fetchesAfterSignal };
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
            // extension gates and fetches a fresh DisplayConfig.
            layoutManager.monitors = [{}];
            const segmentStart = boot.replies.length;
            const moves0 = [winA.moveCalls.length, winB.moveCalls.length, winC.moveCalls.length];
            fireMonitorsChanged();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsBefore,
                "planner traffic moved while hotplug DisplayConfig pending");
            setMonitorConnectorIndex("HDMI-1", 0);
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"]]);
            const ready = await settleGated(boot, segmentStart);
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

    it("reconnect: internal-phase captures are held, not encode-refused, then the gated session retiles in place", async () => {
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
            const ready = await settleGated(boot, segmentStart);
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

    it("scale-only change: counts stay equal, captures keep flowing, and the session is preserved", async () => {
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
            const ready = await settleGated(boot, segmentStart);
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

    it("primary change: counts stay equal, windows renumber in range, and the session is preserved", async () => {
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
            const ready = await settleGated(boot, segmentStart);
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

    it("repeated signals arm exactly one bounded gate and never extend it", async () => {
        const boot = await bootHotplug(true);
        const { oor } = boot;
        try {
            const callsBefore = gjsFake.plannerCalls.length;
            fireMonitorsChanged();
            await flushMicrotasks();
            const armed = glueTimeouts().filter((entry) => entry.interval === 5000);
            assert.equal(armed.length, 1, "first signal arms the one-shot gate");
            fireMonitorsChanged();
            fireMonitorsChanged();
            await flushMicrotasks();
            const repeated = glueTimeouts().filter((entry) => entry.interval === 5000);
            assert.equal(repeated.length, 1, "repeats arm no second gate timer");
            assert.equal(repeated[0]?.id, armed[0]?.id, "the gate stays anchored at the first signal");
            assert.equal(gjsFake.plannerCalls.length, callsBefore, "no planner traffic while gated");

            const segmentStart = boot.replies.length;
            completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]]);
            await settleGated(boot, segmentStart);
            assert.equal(glueTimeouts().filter((entry) => entry.interval === 5000).length, 0,
                "the successful capture cancels the gate timer");
            assert.deepEqual(oor, []);
        } finally {
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("pending config at expiry keeps the gate standing with a spent timer and no bind; landing a fresh config retains the session", async () => {
        const boot = await bootHotplug(true, { primaryOnly: false });
        const { oor } = boot;
        // Test-only seam: the extension keeps its state private and rigs read it back.
        const extInternals = boot.ext as unknown as { readonly _state: RuntimeState };
        const state = extInternals._state;
        try {
            const callsBefore = gjsFake.plannerCalls.length;
            const segmentStart = boot.replies.length;
            fireMonitorsChanged();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsBefore, "planner traffic moved while gated");
            const fetchesBefore = gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length;

            __flushGlue();
            await flushMicrotasks();
            // The timer is spent but the gate still stands: with
            // the config still pending the recovery debt stands,
            // expiry starts no bind and no fetch of its own, and
            // freshness is only judged when a config lands.
            assert.equal(state.hotplugPaused, true, "pending-config expiry lifted the gate before any config landed");
            assert.equal(state.hotplugGateTimerId, null, "pending-config expiry left a live gate timer");
            assert.equal(state.awaitingRecoveryDisplayConfig, true, "pending-config expiry dropped the recovery debt");
            assert.equal(gjsFake.plannerCalls.length, callsBefore,
                "pending-config expiry started planner traffic instead of keeping the debt");
            assert.equal(
                gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length,
                fetchesBefore,
                "pending-config expiry started a fetch instead of keeping the debt",
            );

            completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]]);
            await settleGated(boot, segmentStart);
            assert.deepEqual(oor, []);
        } finally {
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("ready-but-short config at expiry restarts fresh exactly once, with no old-session capture and no displacement", async () => {
        const boot = await bootHotplug(true, { primaryOnly: false });
        const { winA, winB, winC, oor } = boot;
        try {
            const callsBefore = gjsFake.plannerCalls.length;
            const segmentStart = boot.replies.length;
            fireMonitorsChanged();
            await flushMicrotasks();
            // The sole proved row is the primary (HDMI): the
            // secondary connector is the missing one, so the held
            // config is persistently short of the live roster
            // without changing the proved scope's identity. Not
            // fresh, so the gate holds to the deadline; at expiry
            // a ready-but-unmatched roster is not trusted in
            // place - it takes the safe restart on the held
            // config, exactly one fresh handshake.
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"]]);
            await flushMicrotasks();
            const fetchesBeforeExpiry = displayConfigFetches();
            assert.equal(gjsFake.plannerCalls.length, callsBefore,
                "short config captured through the gate before the timeout");
            const movesBefore = [winA.moveCalls.length, winB.moveCalls.length, winC.moveCalls.length];
            const rectsBefore = [winA, winB, winC].map((win) => ({ ...win.rect }));
            const repliesBeforeExpiry = boot.replies.length;
            __flushGlue();
            await flushMicrotasks();
            // No old-session capture and no displacement ride the
            // expiry: the restart is parked at the broker, so no
            // frame has been written by anything yet.
            assert.deepEqual(
                [winA.moveCalls.length, winB.moveCalls.length, winC.moveCalls.length],
                movesBefore,
                "ready-short expiry displaced a frame on the old session",
            );
            assert.deepEqual(
                [winA, winB, winC].map((win) => ({ ...win.rect })),
                rectsBefore,
                "ready-short expiry moved a frame on the old session",
            );

            await settleRebind(boot, segmentStart);
            assert.equal(displayConfigFetches(), fetchesBeforeExpiry,
                "ready-short expiry refetched instead of using the held config");
            const oldSessionCaptures = boot.replies.slice(repliesBeforeExpiry)
                .filter((record) => record.method === "DescribeWorld" && record.reply["gen"] === boot.gen1).length;
            assert.equal(oldSessionCaptures, 0,
                "ready-short restart issued a capture on the old generation after expiry");
            assert.deepEqual(oor, []);
        } finally {
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("pending config at expiry keeps the gate standing with a spent timer and no bind; a late short config takes the same safe restart", async () => {
        const boot = await bootHotplug(true, { primaryOnly: false });
        const { winA, winB, winC, oor } = boot;
        // Test-only seam: the extension keeps its state private and rigs read it back.
        const extInternals = boot.ext as unknown as { readonly _state: RuntimeState };
        const state = extInternals._state;
        try {
            const callsBefore = gjsFake.plannerCalls.length;
            const segmentStart = boot.replies.length;
            fireMonitorsChanged();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsBefore, "planner traffic moved while gated");
            const fetchesBefore = gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length;
            const movesBefore = [winA.moveCalls.length, winB.moveCalls.length, winC.moveCalls.length];

            __flushGlue();
            await flushMicrotasks();
            // Spent timer, standing gate, no bind: freshness is
            // judged only when the pending config finally lands.
            assert.equal(state.hotplugPaused, true, "pending-config expiry lifted the gate before any config landed");
            assert.equal(state.hotplugGateTimerId, null, "pending-config expiry left a live gate timer");
            assert.equal(state.awaitingRecoveryDisplayConfig, true, "pending-config expiry dropped the recovery debt");
            assert.equal(gjsFake.plannerCalls.length, callsBefore,
                "pending-config expiry started a bind instead of holding the gate");
            assert.equal(
                gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length,
                fetchesBefore,
                "pending-config expiry started a fetch instead of holding the gate",
            );

            // A repeat signal after the spent checkpoint gets no
            // new grace: no new 5s timer, no bind and no handshake
            // before the latest fetch finishes, and the old
            // delivery is not revived. The short config is then
            // landed on that latest fetch.
            const fiveSecondTimersBeforeRepeat = glueTimeouts().filter((entry) => entry.interval === 5000).length;
            fireMonitorsChanged();
            await flushMicrotasks();
            assert.equal(state.hotplugPaused, true, "repeat signal lifted the held gate");
            assert.equal(state.hotplugGateTimerId, null, "repeat signal revived a gate timer (new grace)");
            assert.equal(
                glueTimeouts().filter((entry) => entry.interval === 5000).length,
                fiveSecondTimersBeforeRepeat,
                "repeat signal armed a new 5s timer (new grace)",
            );
            assert.equal(gjsFake.plannerCalls.length, callsBefore,
                "repeat signal started a bind before the latest fetch landed");
            assert.equal(
                boot.replies.slice(segmentStart).filter((record) => record.reply["type"] === "handshake-reply").length,
                0,
                "repeat signal handshook before the latest fetch landed",
            );

            // The late config lands short (secondary connector
            // missing) on the latest fetch: the freshness branch
            // taken at landing is the same safe restart as a
            // ready-short at expiry.
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"]]);
            await flushMicrotasks();
            assert.deepEqual(
                [winA.moveCalls.length, winB.moveCalls.length, winC.moveCalls.length],
                movesBefore,
                "late short config displaced a frame before the restart settled",
            );
            const repliesBeforeRestart = boot.replies.length;
            await settleRebind(boot, segmentStart);
            const oldSessionCaptures = boot.replies.slice(repliesBeforeRestart)
                .filter((record) => record.method === "DescribeWorld" && record.reply["gen"] === boot.gen1).length;
            assert.equal(oldSessionCaptures, 0,
                "late-short restart issued a capture on the old generation");
            assert.deepEqual(oor, []);
        } finally {
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("gate timeout on unavailable config stays held past the bound with the debt and writes nothing; one structural signal refetches once and a fresh config retains the session", async () => {
        const boot = await bootHotplug(true);
        const { manager, winA, winB, winC, oor } = boot;
        // Test-only seam: the extension keeps its state private and rigs read it back.
        const extInternals = boot.ext as unknown as { readonly _state: RuntimeState };
        const state = extInternals._state;
        try {
            const callsBefore = gjsFake.plannerCalls.length;
            const segmentStart = boot.replies.length;
            fireMonitorsChanged();
            await flushMicrotasks();
            failDisplayConfig();
            await flushMicrotasks();
            const fetchesBefore = gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length;
            const movesBefore = [winA.moveCalls.length, winB.moveCalls.length, winC.moveCalls.length];
            const rectsBefore = [winA, winB, winC].map((win) => ({ ...win.rect }));
            __flushGlue();
            await flushMicrotasks();
            // No positive config is held, so the gate remains
            // held past the bound: timer spent, gate standing,
            // recovery debt kept, no bind and no fetch started,
            // and nothing from the old generation written.
            assert.equal(state.hotplugPaused, true, "unavailable-config expiry lifted the gate with no config held");
            assert.equal(state.hotplugGateTimerId, null, "unavailable-config expiry left a live gate timer");
            assert.equal(state.awaitingRecoveryDisplayConfig, true, "unavailable-config expiry dropped the recovery debt");
            assert.equal(gjsFake.plannerCalls.length, callsBefore,
                "unavailable-config expiry started planner traffic instead of keeping the debt");
            assert.equal(
                gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length,
                fetchesBefore,
                "unavailable-config expiry started a fetch instead of awaiting a structural signal",
            );
            assert.deepEqual(
                [winA.moveCalls.length, winB.moveCalls.length, winC.moveCalls.length],
                movesBefore,
                "unavailable-config expiry produced old-generation writes",
            );
            assert.deepEqual(
                [winA, winB, winC].map((win) => ({ ...win.rect })),
                rectsBefore,
                "unavailable-config expiry moved a frame on the old generation",
            );

            // Exactly one genuine structural signal re-arms
            // exactly one bounded fetch; landing the positive
            // config then settles the same session in place.
            manager.fire("workspaces-reordered");
            await flushMicrotasks();
            const fetchesAfter = gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length;
            assert.equal(fetchesAfter, fetchesBefore + 1, "structural event did not re-arm exactly one bounded fetch");

            completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]]);
            await settleGated(boot, segmentStart);
            assert.deepEqual(oor, []);
        } finally {
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("B1: deadline with a fresh config and a capture in flight fences the late reply (no accept, no settlement), next capture commits on the same generation", async () => {
        const boot = await bootHotplug(true);
        const { display, manager, winA, winB, winC, oor } = boot;
        // Test-only seam: the extension keeps its state private and rigs read it back.
        const extInternals = boot.ext as unknown as { readonly _state: RuntimeState };
        const state = extInternals._state;
        try {
            bindShortcutLane();
            await flushMicrotasks();
            const segmentStart = boot.replies.length;
            fireMonitorsChanged();
            await flushMicrotasks();
            // A window born during the gate rides the fresh-config
            // capture below. Its born tracking is the acceptance
            // oracle: lastEmittedIds advances only when that
            // capture's reply is accepted (acceptReport), so a
            // fenced late reply leaves the newcomer unemitted while
            // a settled one would advance tracking even with no
            // native writes (the client floor already marks the
            // result stale and bars apply on its own).
            const ws0 = manager.workspaces[0] as FakeManager["workspaces"][number];
            const newcomer = new FakeWindow(404, "NewApp", { x: 1400, y: 60, width: 320, height: 240 }, ws0);
            newcomer.monitor = 1;
            display.addWindow(newcomer);
            display.fire("window-created", display as never, newcomer as never);
            await flushMicrotasks();
            completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]]);
            await flushMicrotasks();
            const call = pendingDescribe();
            assert.equal(call.completed, false, "fresh-config capture not in flight at the deadline");
            const sentBody = JSON.parse(call.body) as { report?: { windows?: Array<Record<string, unknown>> } };
            const sentReport = sentBody.report;
            const bornRow = sentReport?.windows?.find((row) => row["win"] === String(newcomer.stableSequence));
            assert.ok(bornRow !== undefined, "in-flight capture does not carry the newcomer born during the gate");
            const bornId = bornRow["win"] as string;
            assert.equal(state.lastEmittedIds.includes(bornId), false,
                "newcomer already emitted before its capture was accepted");
            // Broker accepts the capture; delivery into the
            // adapter is withheld so its reply lands late.
            const { replyText, parsed } = await forwardWithheld(boot, call);
            assert.equal(parsed["ready"], true, `in-flight capture not ready at the broker: ${JSON.stringify(parsed).slice(0, 400)}`);
            assert.equal(parsed["gen"], boot.gen1);

            const movesBefore = [winA.moveCalls.length, winB.moveCalls.length, winC.moveCalls.length];
            const rectsBefore = [winA, winB, winC].map((win) => ({ ...win.rect }));

            // Expiry with a fresh held config recovers in place:
            // the gate lifts on the same generation, but the
            // capture begun before expiry is fenced by epoch, so
            // its late reply writes nothing.
            __flushGlue();
            await flushMicrotasks();
            await deliverReply(replyText);
            await flushMicrotasks();
            assert.deepEqual(
                [winA.moveCalls.length, winB.moveCalls.length, winC.moveCalls.length],
                movesBefore,
                "late in-flight reply wrote frames after gate expiry",
            );
            assert.deepEqual(
                [winA, winB, winC].map((win) => ({ ...win.rect })),
                rectsBefore,
                "late in-flight reply moved a frame after gate expiry",
            );
            // No settlement either: acceptReport never ran for
            // the fenced reply, so born tracking did not advance
            // even though the broker accepted the report.
            assert.equal(state.lastEmittedIds.includes(bornId), false,
                "late reply was accepted/settled: born tracking advanced for the fenced capture");

            // The next capture commits on the same generation.
            // Drain first in case expiry itself issued that
            // capture, then a real shortcut press: it settles
            // ready, writes, and the segment holds no handshake.
            await drainPlannerToBroker(boot.transport, boot.replies);
            display.focus = winA;
            const pressed = await pressAndPark(boot, "resize-grow-right");
            assert.equal(pressed["ready"], true, `next capture not ready after expiry: ${JSON.stringify(pressed).slice(0, 400)}`);
            assert.equal(pressed["gen"], boot.gen1, "next capture after expiry changed generation instead of committing in place");
            assert.ok(winA.moveCalls.length > (movesBefore[0] as number), "next capture wrote nothing after expiry");
            assert.equal(state.lastEmittedIds.includes(bornId), true,
                "next capture committed without accepting the born window tracking");
            const handshakes = boot.replies.slice(segmentStart)
                .filter((record) => record.reply["type"] === "handshake-reply").length;
            assert.equal(handshakes, 0, "expiry with a fresh config forced a fresh handshake");
            assert.deepEqual(oor, []);
        } finally {
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("short ready gone fresh by catch-up: a native event's accepted capture clears the gate in place, shortcut visibly works and the menu reads Running", async () => {
        const boot = await bootHotplug(true);
        const { display, manager, winA, oor } = boot;
        try {
            const { state, segmentStart, fetchesAfterSignal } = await bootPausedOnShortReadyGoneFresh(boot);

            // Native endpoint: a window born after the catch-up is a
            // genuine structural event. The held config is fresh now,
            // so its capture runs and its acceptance - not the
            // catch-up, not a refetch - clears the gate.
            const ws0 = manager.workspaces[0] as FakeManager["workspaces"][number];
            const newcomer = new FakeWindow(404, "NewApp", { x: 60, y: 60, width: 320, height: 240 }, ws0);
            newcomer.monitor = 0;
            display.addWindow(newcomer);
            display.fire("window-created", display as never, newcomer as never);
            await flushMicrotasks();

            const ready = await settleGated(boot, segmentStart);
            assert.equal(ready["gen"], boot.gen1, "native-event recovery changed the session generation");
            assert.equal(state.hotplugPaused, false, "accepted native-event capture did not clear the gate");
            assert.equal(displayConfigFetches(), fetchesAfterSignal,
                "native-event recovery refetched instead of reusing the held config");

            // The lane unpaused on the accepted capture, but its
            // rebind rides a scheduled idle: let it land (a flush,
            // not a lease) before pressing.
            __flushGlue();
            await flushMicrotasks();
            assert.equal(readGnomeAppMenuState(state).statusLabel, "Status: Running",
                "menu did not read Running after the accepted native-event capture");

            // A resize would need an adjacent tiled neighbour the
            // catch-up roster may not give the focused window, so
            // prove the shortcut through the workspace tiling
            // toggle: the broker must accept the inline command and
            // flip the focused workspace's mode.
            display.focus = winA;
            // Real Shell always reports a pointer; the implicit
            // toggle's active output resolves from it when no
            // latch is retained (DP is the surviving output).
            boot.scope.get_pointer = (): [number, number] => [100, 100];
            const modeBefore = workspaceModeOf(ready, "o-DP-1");
            assert.notEqual(modeBefore, "floating", "focused workspace already floating before the shortcut press");
            const pressed = await pressAndPark(boot, "toggle-workspace-tiling");
            assert.equal(pressed["ready"], true, `shortcut capture not ready after recovery: ${JSON.stringify(pressed).slice(0, 400)}`);
            assert.equal(pressed["gen"], boot.gen1, "shortcut capture after recovery changed generation");
            const inlineResults = pressed["inlineResults"] as Array<Record<string, unknown>> | undefined;
            assert.equal(inlineResults?.[0]?.["outcome"], "ready",
                `broker did not accept the shortcut command after recovery: ${JSON.stringify(inlineResults)}`);
            assert.equal(workspaceModeOf(pressed, "o-DP-1"), "floating",
                "shortcut press did not flip the focused workspace to floating after native-event recovery");
            assert.deepEqual(oor, []);
        } finally {
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("short ready gone fresh by catch-up: gate timer expiry fresh clears the gate in the same session, shortcut visibly works and the menu reads Running", async () => {
        const boot = await bootHotplug(true);
        const { display, winA, oor } = boot;
        try {
            const { state, segmentStart, fetchesAfterSignal } = await bootPausedOnShortReadyGoneFresh(boot);

            // Timer endpoint: no native event intervenes. Expiry
            // judges the held config against the caught-up roster:
            // fresh now, so the gate ends in place on the same
            // session - no retire, no refetch, no second config.
            __flushGlue();
            await flushMicrotasks();

            const ready = await settleGated(boot, segmentStart);
            assert.equal(ready["gen"], boot.gen1, "fresh timer expiry changed the session generation");
            assert.equal(state.hotplugPaused, false, "fresh timer expiry did not clear the gate");
            assert.equal(displayConfigFetches(), fetchesAfterSignal,
                "fresh timer expiry refetched instead of reusing the held config");

            // As above, the unpaused lane's rebind rides an idle.
            __flushGlue();
            await flushMicrotasks();
            assert.equal(readGnomeAppMenuState(state).statusLabel, "Status: Running",
                "menu did not read Running after fresh timer expiry");

            // As above: prove the shortcut through the tiling
            // toggle's broker-accepted mode flip, which needs no
            // adjacent tiled neighbour.
            display.focus = winA;
            // Real Shell always reports a pointer; the implicit
            // toggle's active output resolves from it when no
            // latch is retained (DP is the surviving output).
            boot.scope.get_pointer = (): [number, number] => [100, 100];
            const modeBefore = workspaceModeOf(ready, "o-DP-1");
            assert.notEqual(modeBefore, "floating", "focused workspace already floating before the shortcut press");
            const pressed = await pressAndPark(boot, "toggle-workspace-tiling");
            assert.equal(pressed["ready"], true, `shortcut capture not ready after expiry recovery: ${JSON.stringify(pressed).slice(0, 400)}`);
            assert.equal(pressed["gen"], boot.gen1, "shortcut capture after expiry changed generation");
            const inlineResults = pressed["inlineResults"] as Array<Record<string, unknown>> | undefined;
            assert.equal(inlineResults?.[0]?.["outcome"], "ready",
                `broker did not accept the shortcut command after expiry recovery: ${JSON.stringify(inlineResults)}`);
            assert.equal(workspaceModeOf(pressed, "o-DP-1"), "floating",
                "shortcut press did not flip the focused workspace to floating after fresh timer expiry");
            assert.deepEqual(oor, []);
        } finally {
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("B2: sleep clears the gate, signals while asleep are ignored, wake binds fresh on a ready-short config", async () => {
        const boot = await bootHotplug(true);
        const { oor } = boot;
        // Test-only seam: the extension keeps its state private and rigs read it back.
        const extInternals = boot.ext as unknown as { readonly _state: RuntimeState };
        const state = extInternals._state;
        try {
            const segmentStart = boot.replies.length;
            fireMonitorsChanged();
            await flushMicrotasks();
            assert.equal(state.hotplugPaused, true, "gate stands before sleep");

            __firePrepareForSleep(true);
            await flushMicrotasks();
            assert.equal(state.hotplugPaused, false, "sleep clears the gate pause");
            assert.equal(state.hotplugGateTimerId, null, "sleep clears the gate timer");

            const fetchesBefore = gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length;
            fireMonitorsChanged();
            await flushMicrotasks();
            const fetchesAfterSignal = gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length;
            assert.equal(fetchesAfterSignal, fetchesBefore, "monitor signal while asleep starts no fetch");
            assert.equal(state.hotplugPaused, false, "monitor signal while asleep raises no gate");

            __firePrepareForSleep(false);
            await flushMicrotasks();
            // Wake replay gates on the fresh fetch; a config
            // short of the proved roster never lifts the gate,
            // so expiry holds until the deadline - then the
            // held ready-short config takes the safe restart:
            // the wake binds fresh on it, exactly one handshake.
            completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"]]);
            await flushMicrotasks();
            assert.equal(state.hotplugPaused, true, "wake gate not standing before expiry on the ready-short config");
            assert.notEqual(state.hotplugGateTimerId, null, "wake gate timer not armed before expiry");
            __flushGlue();
            await flushMicrotasks();
            await settleRebind(boot, segmentStart);
            assert.deepEqual(oor, []);
        } finally {
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("B3: gate timer arm failure keeps the gate standing with no timer until a config lands, instead of waiting unbounded", async () => {
        const boot = await bootHotplug(true);
        const { oor } = boot;
        // Test-only seam: the extension keeps its state private and rigs read it back.
        const extInternals = boot.ext as unknown as { readonly _state: RuntimeState };
        const state = extInternals._state;
        try {
            const segmentStart = boot.replies.length;
            const callsBefore = gjsFake.plannerCalls.length;
            __setTimeoutFailure(true);
            try {
                fireMonitorsChanged();
            } finally {
                __setTimeoutFailure(false);
            }
            await flushMicrotasks();
            // Arm failure runs the same expiry immediately: the
            // gate stays standing with no timer, the
            // still-pending config keeps its recovery debt, and
            // no bind starts at expiry. Freshness is judged when
            // the pending config lands.
            assert.equal(state.hotplugPaused, true, "arm-failure expiry lifted the gate before any config landed");
            assert.equal(state.hotplugGateTimerId, null, "arm-failure expiry left a live gate timer");
            assert.equal(state.awaitingRecoveryDisplayConfig, true, "arm-failure expiry dropped the recovery debt");
            assert.equal(gjsFake.plannerCalls.length, callsBefore,
                "arm-failure expiry started planner traffic instead of keeping the debt");

            completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]]);
            await settleGated(boot, segmentStart);
            assert.deepEqual(oor, []);
        } finally {
            __setTimeoutFailure(false);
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

    it("withheld command reply landing after primary removal writes nothing old, replays nothing, and a later command still runs", async () => {
        const boot = await bootHotplug(true);
        const { display, winA, winB, winC, oor } = boot;
        try {
            bindShortcutLane();
            await flushMicrotasks();
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), true);
            // Real registered press (focused winA on the HDMI primary).
            // Real Shell always reports a pointer; the implicit
            // toggle's active output resolves from it.
            boot.scope.get_pointer = (): [number, number] => [1400, 100];
            const inline = await pressToggleWorkspaceTiling();
            assert.equal(inline?.["op"], "toggle-workspace-tiling");
            const call = pendingDescribe();
            assert.deepEqual(inlineOpsOf(call.body), ["toggle-workspace-tiling"]);
            const withheldAt = gjsFake.plannerCalls.length;
            // Broker accepts the command; delivery to GNOME withheld.
            const { replyText, parsed } = await forwardWithheld(boot, call);
            const inlineResults = parsed["inlineResults"] as Array<Record<string, unknown>> | undefined;
            assert.equal(inlineResults?.[0]?.["outcome"], "ready",
                `broker did not accept the withheld command: ${JSON.stringify(parsed).slice(0, 600)}`);
            assert.equal(parsed["ready"], true);
            const movesBefore = [winA.moveCalls.length, winB.moveCalls.length, winC.moveCalls.length];
            const rectsBefore = [winA.rect, winB.rect, winC.rect].map((r) => ({ ...r }));

            // The command's destination output (HDMI primary) is
            // removed while its reply is still in flight.
            const segmentStart = await unplugPrimaryHdmi(boot);
            assert.equal(call.completed, false, "withheld reply delivered early");

            // Deliver the now-stale reply into the gated adapter.
            // (No glue flush here: it would fire the gate timer.)
            await deliverReply(replyText);
            await flushMicrotasks();
            assert.deepEqual(
                [winA.moveCalls.length, winB.moveCalls.length, winC.moveCalls.length],
                movesBefore,
                "stale reply produced old native writes",
            );
            assert.deepEqual(
                [winA.rect, winB.rect, winC.rect].map((r) => ({ ...r })),
                rectsBefore,
                "stale reply moved a native frame",
            );
            const replayed = gjsFake.plannerCalls.slice(withheldAt)
                .filter((entry) => entry.method === "DescribeWorld")
                .some((entry) => inlineOpsOf(entry.body).includes("toggle-workspace-tiling"));
            assert.equal(replayed, false, "stale reply replayed the consumed command");

            // First fresh report after the gate proves the roster:
            // writes land only inside the surviving DP output.
            completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"]]);
            const ready = await settleGated(boot, segmentStart);
            assert.deepEqual(
                (ready["outputs"] as Array<Record<string, unknown>>).map((row) => row["out"]),
                ["o-DP-1"],
            );
            for (const [index, win] of [winA, winB, winC].entries()) {
                assertRetiled(win, movesBefore[index] as number, [DP_RECT]);
            }
            assert.deepEqual(oor, []);

            // The disappeared destination settled (it did not strand
            // the lane): a later real command runs through the broker.
            // The lane unpaused when the gate settled, but its
            // rebind rides a scheduled idle: let it land before
            // pressing (the press helper flushes only after the
            // press is submitted).
            __flushGlue();
            await flushMicrotasks();
            display.focus = winA;
            // The pointer follows the user onto the surviving DP
            // output before the later press.
            boot.scope.get_pointer = (): [number, number] => [100, 100];
            const later = await pressAndPark(boot, "toggle-workspace-tiling");
            assert.equal(later["ready"], true, `later capture not ready: ${JSON.stringify(later).slice(0, 400)}`);
            const laterResults = later["inlineResults"] as Array<Record<string, unknown>> | undefined;
            assert.ok(
                laterResults?.some((row) => row["outcome"] === "ready" || row["outcome"] === "refused"),
                `later command never settled: ${JSON.stringify(laterResults)}`,
            );
            const toggleSends = gjsFake.plannerCalls
                .filter((entry) => entry.method === "DescribeWorld")
                .filter((entry) => inlineOpsOf(entry.body).includes("toggle-workspace-tiling"));
            assert.equal(toggleSends.length, 2,
                "expected exactly the withheld send and the later send (no replay, no loss)");
        } finally {
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("new native window opened during the gate stays visible and untouched, then tiles after the gate settles", async () => {
        const boot = await bootHotplug(true);
        const { display, manager, winA, oor } = boot;
        try {
            const segmentStart = await unplugSecondaryDp(boot);
            const callsBefore = gjsFake.plannerCalls.length;
            // A genuinely new native fixture created while gated.
            const ws0 = manager.workspaces[0] as FakeManager["workspaces"][number];
            const newcomer = new FakeWindow(404, "NewApp", { x: 60, y: 60, width: 320, height: 240 }, ws0);
            newcomer.monitor = 0;
            display.addWindow(newcomer);
            display.fire("window-created", display as never, newcomer as never);
            await flushMicrotasks();
            // (No glue flush here: it would fire the gate timer.)
            await flushMicrotasks();
            assert.equal(newcomer.mappedInhibitCount, 0, "native newcomer was inhibited during the gate");
            assert.equal(newcomer.hidden, false, "native newcomer was hidden during the gate");
            assert.deepEqual({ ...newcomer.rect }, { x: 60, y: 60, width: 320, height: 240 },
                "native newcomer was moved during the gate");
            assert.equal(newcomer.moveCalls.length, 0, "native newcomer took a write during the gate");
            assert.equal(gjsFake.plannerCalls.length, callsBefore, "planner traffic moved while gated");

            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"]]);
            await settleGated(boot, segmentStart);
            assert.ok(newcomer.moveCalls.length > 0, "newcomer was never tiled after the gate settled");
            assertRetiled(newcomer, 0, [HDMI_ALONE_RECT]);
            assert.ok(winA.moveCalls.length > 0);
            assert.deepEqual(oor, []);
        } finally {
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("keyboard drag begun before the gate and released after it settles cleanly through the real broker", async () => {
        const boot = await bootHotplug(true);
        const { display, winA, oor } = boot;
        const pointer = { value: [0, 0] as [number, number] };
        boot.scope.get_pointer = (): [number, number] => pointer.value;
        const centre = (r: FakeWindow["rect"]): [number, number] => [r.x + Math.floor(r.width / 2), r.y + Math.floor(r.height / 2)];
        try {
            display.focus = winA;
            pointer.value = centre(winA.rect);
            const startRect = { ...winA.rect };
            display.fire("grab-op-begin", display as never, winA as never, 257 as never);
            __flushGlue();
            await drainPlannerToBroker(boot.transport, boot.replies);
            // One ordinary held step, parked at the broker.
            pointer.value = centre(winA.rect);
            winA.rect = { ...winA.rect, x: winA.rect.x + 10 };
            winA.fire("position-changed", winA as never);
            pointer.value = centre(winA.rect);
            await flushMicrotasks();
            __flushGlue();
            await drainPlannerToBroker(boot.transport, boot.replies);

            // Gate stands while the drag is held; the held window
            // keeps following the pointer (no capture writes it).
            await unplugSecondaryDp(boot);
            const heldRect = { ...winA.rect };
            pointer.value = centre(winA.rect);
            winA.rect = { ...winA.rect, x: winA.rect.x + 10 };
            winA.fire("position-changed", winA as never);
            pointer.value = centre(winA.rect);
            await flushMicrotasks();
            // (No glue flush here: it would fire the gate timer.)
            await flushMicrotasks();
            assert.deepEqual({ ...winA.rect }, { x: heldRect.x + 10, y: heldRect.y, width: heldRect.width, height: heldRect.height },
                "held drag frame was rewritten during the gate");

            // Gate settles on the surviving roster; the drag is
            // still held and keeps stepping before release.
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"]]);
            await drainPlannerToBroker(boot.transport, boot.replies);
            assert.equal(lastCaptureReply(boot.replies)["ready"], true);
            pointer.value = centre(winA.rect);
            winA.rect = { ...winA.rect, x: winA.rect.x + 10 };
            winA.fire("position-changed", winA as never);
            pointer.value = centre(winA.rect);
            await flushMicrotasks();
            __flushGlue();
            await drainPlannerToBroker(boot.transport, boot.replies);
            assert.notDeepEqual({ ...winA.rect }, startRect, "held drag never moved the frame");

            // Release (Return) after the gate: terminal capture must
            // settle through the real broker, not hang or snap home.
            gjsFake.currentEvent = grabEvent(1, 0, 0xff0d);
            display.fire("grab-op-end", display as never, winA as never, 257 as never);
            gjsFake.currentEvent = null;
            __flushGlue();
            await drainPlannerToBroker(boot.transport, boot.replies);
            const settled = boot.replies
                .filter((record) => record.method === "DescribeWorld" && record.reply["gestureSettled"] != null)
                .map((record) => record.reply["gestureSettled"] as { committed?: boolean })
                .reverse()[0];
            assert.ok(settled, "no terminal gesture settlement after release across the gate");
            assert.equal(settled.committed, true, `drag across the gate did not commit: ${JSON.stringify(settled)}`);
            assert.equal(lastCaptureReply(boot.replies)["ready"], true);
            assert.deepEqual(oor, []);
        } finally {
            gjsFake.currentEvent = null;
            boot.ext.disable();
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    for (const primaryOnly of [true, false]) {
        it(`split ratio retained across scale/resolution and unplug/replug while tiled, then tiling-off/float/sticky retained across edges (${primaryOnly ? "PrimaryOnly" : "AllOutputs"})`, async () => {
            const boot = await bootHotplug(true, { primaryOnly });
            const { display, manager, winA, winB, winC, oor, scales } = boot;
            const wsMode = (reply: Record<string, unknown>, out: string): string | undefined => {
                const rows = reply["workspaces"] as Array<Record<string, unknown>> | undefined;
                return rows?.find((row) => row["out"] === out)?.["mode"] as string | undefined;
            };
            const ratio = (): number => winA.rect.width / (winA.rect.width + winB.rect.width);
            // Observed sticky fact from the freshest DescribeWorld
            // report body (the wire fact core consumes).
            const lastReportedSticky = (seq: number): unknown => {
                const bodies = gjsFake.plannerCalls.filter((c) => c.method === "DescribeWorld");
                for (let i = bodies.length - 1; i >= 0; i -= 1) {
                    const parsed: { report?: { windows?: Array<Record<string, unknown>> } } = JSON.parse(bodies[i]?.body ?? "{}") as { report?: { windows?: Array<Record<string, unknown>> } };
                const report = parsed.report;
                const row = report?.windows?.find((w) => w["win"] === String(seq));
                    if (row !== undefined && "sticky" in row) {
                        return row["sticky"];
                    }
                }
                return undefined;
            };
            // FakeWindow exposes no unstickCalls counter (unstick()
            // decrements stickCalls), so count unstick() calls here.
            let unstickCalls = 0;
            const origUnstick = winA.unstick.bind(winA);
            winA.unstick = (): void => { unstickCalls += 1; origUnstick(); };
            try {
                bindShortcutLane();
                await flushMicrotasks();

                // Non-default split ratio via real resize presses.
                display.focus = winA;
                for (let press = 0; press < 8; press += 1) {
                    await pressAndPark(boot, "resize-grow-right");
                }
                const ratioBefore = ratio();
                assert.ok(Math.abs(ratioBefore - 0.5) > 0.04,
                    `resize presses left a default split: ratio=${ratioBefore} A=${JSON.stringify(winA.rect)} B=${JSON.stringify(winB.rect)}`);

                // Scale + resolution change on the primary output:
                // counts equal, gate settles in place, ratio retained.
                const bigHdmi = { x: 1280, y: 0, width: 2560, height: 1440 };
                display.monitorGeometries = [DP_RECT, bigHdmi];
                scales[1] = 2;
                const ws0 = manager.workspaces[0] as FakeManager["workspaces"][number];
                ws0.workAreas.set(1, { x: 1280, y: 0, width: 2560, height: 1400 });
                const scaleSegment = boot.replies.length;
                fireMonitorsChanged();
                await flushMicrotasks();
                completeDisplayConfig(BOTH_ROWS);
                await settleGated(boot, scaleSegment);
                assert.ok(Math.abs(ratio() - ratioBefore) <= 0.06,
                    `split ratio not retained across scale/resolution: before=${ratioBefore} after=${ratio()}`);
                assertRetiled(winA, 0, [bigHdmi]);

                // Ratio across secondary unplug/replug WHILE TILED.
                // Legitimate transition vs preserved split: winC's
                // workspace merges onto the primary, so winC joins
                // the tiled set and splits winA's original slot
                // (observed A+C ~= A's old width, B unchanged). The
                // ancestral A-side:B proportion is what must be
                // preserved during the merge; after replug the
                // two-member ratio itself is restored.
                let seg = await unplugSecondaryDp(boot);
                completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"]]);
                await settleGated(boot, seg);
                const mergedTotal = winA.rect.width + winB.rect.width + winC.rect.width;
                assert.ok(Math.abs((winA.rect.width + winC.rect.width) / mergedTotal - ratioBefore) <= 0.06,
                    `ancestral split A-side not preserved across secondary unplug while tiled: before=${ratioBefore} merged=${(winA.rect.width + winC.rect.width) / mergedTotal} A=${JSON.stringify(winA.rect)} B=${JSON.stringify(winB.rect)} C=${JSON.stringify(winC.rect)}`);
                assert.ok(Math.abs(winB.rect.width / mergedTotal - (1 - ratioBefore)) <= 0.06,
                    `ancestral split B-side not preserved across secondary unplug while tiled: before=${ratioBefore} Bshare=${winB.rect.width / mergedTotal}`);
                seg = await replugBoth(boot);
                display.monitorGeometries = [DP_RECT, bigHdmi];
                completeDisplayConfig(BOTH_ROWS);
                await settleGated(boot, seg);
                assert.ok(Math.abs(ratio() - ratioBefore) <= 0.06,
                    `split ratio not restored across secondary replug while tiled: before=${ratioBefore} after=${ratio()}`);

                // Discriminator for the secondary-home leg: a second
                // DP member with its own non-default split. After DP
                // unplug both secondary windows must take distinct
                // frames on the surviving primary (GNOME-native home
                // route), not keep their DP tiles. The return route
                // claims home/output only, below - whether core
                // retains the DP-internal ratio on return is not
                // asserted either way.
                const ws0d = manager.workspaces[0] as FakeManager["workspaces"][number];
                const winD = new FakeWindow(405, "App", { x: 20, y: 20, width: 300, height: 200 }, ws0d);
                winD.monitor = 0;
                display.addWindow(winD);
                display.fire("window-created", display as never, winD as never);
                await flushMicrotasks();
                await drainPlannerToBroker(boot.transport, boot.replies);
                const inside = (r: FakeWindow["rect"], o: typeof DP_RECT): boolean =>
                    r.x >= o.x && r.y >= o.y && r.x + r.width <= o.x + o.width && r.y + r.height <= o.y + o.height;
                assert.ok(inside(winC.rect, DP_RECT) && inside(winD.rect, DP_RECT),
                    `discriminator precondition: secondary members not both tiled on DP: C=${JSON.stringify(winC.rect)} D=${JSON.stringify(winD.rect)}`);
                // Distinct DP tiles: the two-member secondary layout
                // is observable, so "kept its DP tile" below is a
                // meaningful failure. (A non-default DP-internal
                // ratio is not asserted: resize presses on the
                // sticky singleton / boundary member do not move it
                // in either scope, and claiming it would overclaim.)
                assert.notDeepEqual({ ...winC.rect }, { ...winD.rect },
                    "discriminator precondition: secondary members share one tile");
                const cTile = { ...winC.rect };
                const dTile = { ...winD.rect };
                seg = await unplugSecondaryDp(boot);
                completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"]]);
                await settleGated(boot, seg);
                for (const [win, oldTile, name] of [[winC, cTile, "winC"], [winD, dTile, "winD"]] as const) {
                    assert.equal(win.get_monitor(), display.get_primary_monitor(),
                        `${name} did not follow Mutter's native home to the active primary`);
                    assert.ok(inside(win.rect, HDMI_ALONE_RECT), `${name} frame left the surviving primary`);
                    assert.notDeepEqual({ ...win.rect }, oldTile,
                        `${name} kept its old DP tile after secondary unplug`);
                }
                seg = await replugBoth(boot);
                display.monitorGeometries = [DP_RECT, bigHdmi];
                winD.monitor = 0;
                completeDisplayConfig(BOTH_ROWS);
                await settleGated(boot, seg);
                assert.ok(inside(winC.rect, DP_RECT) && inside(winD.rect, DP_RECT),
                    "secondary members did not return inside DP after replug");
                assert.ok(Math.abs(ratio() - ratioBefore) <= 0.08,
                    `primary split ratio not retained after discriminator round-trip: before=${ratioBefore} after=${ratio()}`);

                // Primary swap WHILE TILED. Legitimate transition:
                // with the HDMI primary gone all four windows share
                // the surviving DP output and retile as a merged
                // four-window layout there - the A:B two-split
                // proportion is not the operative layout during the
                // absence (observed: A/B equal quadrant halves), so
                // no proportion is asserted for that leg, only that
                // every frame lands on DP. The retained ratio is
                // proven on return, where it is restored.
                seg = await unplugPrimaryHdmi(boot);
                completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"]]);
                await settleGated(boot, seg);
                for (const [win, name] of [[winA, "winA"], [winB, "winB"], [winC, "winC"], [winD, "winD"]] as const) {
                    assert.ok(inside(win.rect, DP_RECT),
                        `${name} not on surviving DP during primary absence: ${JSON.stringify(win.rect)}`);
                }
                seg = await replugBoth(boot);
                display.monitorGeometries = [DP_RECT, bigHdmi];
                completeDisplayConfig(BOTH_ROWS);
                await settleGated(boot, seg);
                assert.ok(Math.abs(ratio() - ratioBefore) <= 0.06,
                    `split ratio not restored after primary return while tiled: before=${ratioBefore} after=${ratio()}`);
                assertRetiled(winA, 0, [bigHdmi]);

                // Floating retained native frame for winB.
                // As above: let the unpaused lane's scheduled
                // rebind idle land before pressing.
                __flushGlue();
                await flushMicrotasks();
                display.focus = winB;
                await pressAndPark(boot, "toggle-float");
                const floatRect = { ...winB.rect };
                display.fire("restacked");
                await flushMicrotasks();
                await drainPlannerToBroker(boot.transport, boot.replies);
                assert.deepEqual({ ...winB.rect }, floatRect, "floated window was tiled by an ordinary capture");

                // Sticky winA through the real toggle; FakeWindow.stick
                // only counts, so model Mutter's always-sticky surface
                // the real stick() call would set. Retention below is
                // proven by unstickCalls staying 0 plus the observed
                // sticky fact in fresh reports, not by stickCalls.
                display.focus = winA;
                const stickBefore = winA.stickCalls;
                await pressAndPark(boot, "toggle-sticky");
                assert.ok(winA.stickCalls > stickBefore, `toggle-sticky never reached the native stick(): ${JSON.stringify(lastCaptureReply(boot.replies)).slice(0, 400)}`);
                winA.alwaysOnAll = true;
                winA.onAllWorkspaces = true;
                display.fire("restacked");
                await flushMicrotasks();
                await drainPlannerToBroker(boot.transport, boot.replies);
                assert.equal(lastReportedSticky(winA.stableSequence), true,
                    "fresh report does not carry sticky=true for winA after toggle");
                assert.equal(unstickCalls, 0, "winA was unstuck by the toggle round itself");

                // Tiling off for the focused workspace.
                const tilingOffReply = await pressAndPark(boot, "toggle-workspace-tiling");
                assert.equal(wsMode(tilingOffReply, "o-HDMI-1"), "floating",
                    `tiling toggle did not land: ${JSON.stringify(tilingOffReply).slice(0, 600)}`);

                // Unplug the static secondary (DP): winC's native home
                // becomes the active primary, never the old DP layout.
                const dpSegment = await unplugSecondaryDp(boot);
                completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"]]);
                const afterDp = await settleGated(boot, dpSegment);
                assert.equal(wsMode(afterDp, "o-HDMI-1"), "floating", "tiling-off lost across secondary unplug");
                assert.deepEqual({ ...winB.rect }, floatRect, "floating frame lost across secondary unplug");
                assert.equal(unstickCalls, 0, "sticky winA was unstuck across secondary unplug");
                assert.equal(lastReportedSticky(winA.stableSequence), true,
                    "observed sticky fact lost across secondary unplug");
                // Native-home leg (tiling-off phase; the tiled-phase
                // discriminator above is the layout proof): winC's
                // monitor index is the active primary's, and its frame
                // lies on the surviving primary output. Under retained
                // tiling-off the core issues no frame write for it, so
                // no layout-restoration claim is made here.
                assert.equal(winC.get_monitor(), display.get_primary_monitor(),
                    "static-secondary window did not follow Mutter's native home to the active primary");
                assert.ok(
                    winC.rect.x >= HDMI_ALONE_RECT.x && winC.rect.y >= HDMI_ALONE_RECT.y
                    && winC.rect.x + winC.rect.width <= HDMI_ALONE_RECT.x + HDMI_ALONE_RECT.width,
                    `static-secondary window frame ${JSON.stringify(winC.rect)} left the primary output`,
                );
                assert.deepEqual(oor, []);

                // Replug: retained state returns on the same roster.
                const replugSegment = await replugBoth(boot);
                // Restore the big/scale-2 primary geometry the float
                // frame was taken under.
                display.monitorGeometries = [DP_RECT, bigHdmi];
                completeDisplayConfig(BOTH_ROWS);
                const afterReplug = await settleGated(boot, replugSegment);
                assert.equal(wsMode(afterReplug, "o-HDMI-1"), "floating", "tiling-off lost across secondary replug");
                assert.deepEqual({ ...winB.rect }, floatRect, "floating frame lost across secondary replug");
                assert.equal(unstickCalls, 0, "sticky winA was unstuck across secondary replug");
                assert.equal(lastReportedSticky(winA.stableSequence), true,
                    "observed sticky fact lost across secondary replug");

                // Primary unplug: DP becomes primary; original
                // primary returns. Retained state must survive both.
                const primarySegment = await unplugPrimaryHdmi(boot);
                completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"]]);
                await settleGated(boot, primarySegment);
                assert.deepEqual(oor, []);
                const returnSegment = await replugBoth(boot);
                display.monitorGeometries = [DP_RECT, bigHdmi];
                completeDisplayConfig(BOTH_ROWS);
                const afterReturn = await settleGated(boot, returnSegment);
                assert.deepEqual(
                    (afterReturn["outputs"] as Array<Record<string, unknown>>).map((row) => row["out"]).sort(),
                    ["o-DP-1", "o-HDMI-1"],
                );
                assert.equal(wsMode(afterReturn, "o-HDMI-1"), "floating", "tiling-off lost across primary swap");
                assert.deepEqual({ ...winB.rect }, floatRect, "floating frame lost across primary swap");
                assert.equal(unstickCalls, 0, "sticky winA was unstuck across primary swap");
                assert.equal(lastReportedSticky(winA.stableSequence), true,
                    "observed sticky fact lost across primary swap");
                assert.deepEqual(oor, []);
            } finally {
                boot.ext.disable();
                cleanGlobal(boot.scope);
                await boot.transport.close();
            }
        });
    }
});
