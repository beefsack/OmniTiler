// Monitor change around logind sleep/wake (PrepareForSleep),
// driven through the production signal path (backend
// monitors-changed + logind subscription) against the real
// broker. Fake Mutter logical state moves first, then the
// public monitors-changed signal fires, mirroring shell-hotplug.
// The 5 s hotplug gate is fake-GLib time: not flushing glue
// means "inside the gate window", flushing means expiry.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import OmnitilerExtension from "../src/extension";
import type { RuntimeState } from "../src/runtime-state";
import { gjsFake } from "./gjs/state";
import { __appearPlanner, __firePrepareForSleep } from "./gjs/Gio";
import { __flushGlue } from "./gjs/GLib";
import { __pressWmAction, __resetMain, __setSessionLocked, layoutManager } from "./gjs/main";
import { BrokerEvalTransport, FakeDisplay, FakeManager, FakeWindow } from "./support/shell-fakes";
import { bindShortcutLane, cleanGlobal, completeDisplayConfig, drainPlannerToBroker, failDisplayConfig, fireMonitorsChanged, flushMicrotasks, installFakeGlobal, lastCaptureReply, setMonitorConnectorIndex, shortcutSettings, type BrokerReplyRecord } from "./support/shell-harness";

const DP_RECT = { x: 0, y: 0, width: 1280, height: 1024 };
const HDMI_RECT = { x: 1280, y: 0, width: 1920, height: 1080 };
const HDMI_ALONE_RECT = { x: 0, y: 0, width: 1920, height: 1080 };
const DP_WORK = { x: 0, y: 0, width: 1280, height: 984 };
const HDMI_WORK = { x: 1280, y: 0, width: 1920, height: 1040 };
const HDMI_ALONE_WORK = { x: 0, y: 0, width: 1920, height: 1040 };
const BOTH_ROWS: Array<readonly [string, string, string, string]> = [["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]];
const HDMI_ONLY_ROWS: Array<readonly [string, string, string, string]> = [["HDMI-1", "ACME", "Mon", "S1"]];

interface Boot {
    readonly ext: OmnitilerExtension;
    readonly display: FakeDisplay;
    readonly manager: FakeManager;
    readonly winA: FakeWindow;
    readonly winB: FakeWindow;
    readonly winC: FakeWindow;
    readonly winE: FakeWindow;
    readonly transport: BrokerEvalTransport;
    readonly replies: BrokerReplyRecord[];
    readonly scope: Record<string, unknown>;
    readonly oor: string[];
    readonly primary: { value: number };
    readonly scales: number[];
    readonly gen1: string;
}

async function boot(options: { dynamic?: boolean; hdmiOnly?: boolean } = {}): Promise<Boot> {
    const hdmiOnly = options.hdmiOnly === true;
    gjsFake.reset();
    __resetMain();
    gjsFake.settings = shortcutSettings();
    gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
    gjsFake.mutterBooleans.set("dynamic-workspaces", options.dynamic === true);
    const primary = { value: hdmiOnly ? 0 : 1 };
    const scales = hdmiOnly ? [1.5] : [1, 1.5];
    const oor: string[] = [];
    const manager = new FakeManager(2);
    const ws0 = manager.workspaces[0] as InstanceType<typeof FakeManager>["workspaces"][number];
    if (hdmiOnly) {
        ws0.workAreas.set(0, HDMI_WORK);
    } else {
        ws0.workAreas.set(0, DP_WORK);
        ws0.workAreas.set(1, HDMI_WORK);
    }
    const winA = new FakeWindow(401, "App", { x: 1300, y: 20, width: 200, height: 200 }, ws0);
    const winB = new FakeWindow(402, "App", { x: 1600, y: 20, width: 200, height: 200 }, ws0);
    const winC = new FakeWindow(403, "App", { x: 100, y: 20, width: 200, height: 200 }, ws0);
    winC.onAllWorkspaces = true; // pinned survivor
    winC.alwaysOnAll = true; // proved sticky even on the secondary (observe.ts nativeStickyOf)
    winA.monitor = hdmiOnly ? 0 : 1;
    winB.monitor = hdmiOnly ? 0 : 1;
    winC.monitor = 0;
    // Independent tiled pair with winA for split-ratio proof,
    // untouched by winB's float designation.
    const winE = new FakeWindow(404, "App", { x: 1850, y: 20, width: 200, height: 200 }, ws0);
    winE.monitor = hdmiOnly ? 0 : 1;
    const display = new FakeDisplay(manager, [winA, winB, winC, winE], winA);
    display.monitorGeometries = hdmiOnly ? [HDMI_ALONE_RECT] : [DP_RECT, HDMI_RECT];
    layoutManager.monitors = hdmiOnly ? [{}] : [{}, {}];
    const origGeometry = display.get_monitor_geometry.bind(display);
    display.get_monitor_geometry = (m: number) => {
        if (m < 0 || m >= display.get_n_monitors()) oor.push(`geometry:${m}`);
        return origGeometry(m);
    };
    display.get_monitor_scale = (m: number) => {
        if (m < 0 || m >= display.get_n_monitors()) oor.push(`scale:${m}`);
        return scales[m] ?? 1;
    };
    const origFullscreen = display.get_monitor_in_fullscreen.bind(display);
    display.get_monitor_in_fullscreen = (m: number) => {
        if (m < 0 || m >= display.get_n_monitors()) oor.push(`fullscreen:${m}`);
        return origFullscreen(m);
    };
    display.get_primary_monitor = () => primary.value;
    for (const ws of manager.workspaces) {
        const origWorkArea = ws.get_work_area_for_monitor.bind(ws);
        ws.get_work_area_for_monitor = (m: number) => {
            if (m < 0 || m >= display.get_n_monitors()) oor.push(`workarea:${m}`);
            return origWorkArea(m);
        };
    }
    const scope = installFakeGlobal(display, manager);
    if (hdmiOnly) {
        setMonitorConnectorIndex("HDMI-1", 0);
    } else {
        setMonitorConnectorIndex("DP-1", 0);
        setMonitorConnectorIndex("HDMI-1", 1);
    }
    const ext = new OmnitilerExtension();
    const transport = BrokerEvalTransport.start({ gnome: true });
    const replies: BrokerReplyRecord[] = [];
    __appearPlanner(":1.42");
    ext.enable();
    completeDisplayConfig(hdmiOnly ? HDMI_ONLY_ROWS : BOTH_ROWS);
    await drainPlannerToBroker(transport, replies);
    const first = lastCaptureReply(replies);
    assert.equal(first["ready"], true, `boot capture not ready: ${JSON.stringify(first).slice(0, 400)}`);
    oor.length = 0;
    return { ext, display, manager, winA, winB, winC, winE, transport, replies, scope, oor, primary, scales, gen1: first["gen"] as string };
}

async function pressAndPark(b: Boot, token: string): Promise<Record<string, unknown>> {
    assert.equal(__pressWmAction(token), true, `press ${token} failed closed`);
    __flushGlue();
    await drainPlannerToBroker(b.transport, b.replies);
    return lastCaptureReply(b.replies);
}

function lastReportedSticky(seq: number): unknown {
    const bodies = gjsFake.plannerCalls.filter((c) => c.method === "DescribeWorld");
    for (let i = bodies.length - 1; i >= 0; i -= 1) {
        const parsed = JSON.parse(bodies[i]?.body ?? "{}") as { report?: { windows?: Array<Record<string, unknown>> } };
        const row = parsed.report?.windows?.find((w) => w["win"] === String(seq));
        if (row !== undefined && "sticky" in row) return row["sticky"];
    }
    return undefined;
}

function wsMode(reply: Record<string, unknown>, out: string): string | undefined {
    const rows = reply["workspaces"] as Array<Record<string, unknown>> | undefined;
    return rows?.find((row) => row["out"] === out)?.["mode"] as string | undefined;
}

function rowsFor(reply: Record<string, unknown>, out: string): Array<Record<string, unknown>> {
    const rows = reply["workspaces"] as Array<Record<string, unknown>> | undefined;
    assert.ok(Array.isArray(rows), `capture reply carries no workspaces: ${JSON.stringify(reply).slice(0, 400)}`);
    return rows.filter((row) => row["out"] === out);
}

function windowHome(reply: Record<string, unknown>, seq: number): { out: unknown; ws: unknown } {
    const windows = reply["windows"] as Array<Record<string, unknown>> | undefined;
    const row = windows?.find((w) => w["win"] === String(seq));
    assert.ok(row !== undefined, `window ${seq} absent from reply windows: ${JSON.stringify(reply).slice(0, 800)}`);
    return { out: row["out"], ws: row["ws"] };
}

// Baseline state whose retention the wake cases assert: winB
// floated (native frame recorded), winC pinned, focus on winB,
// and a non-default A:E split on the HDMI primary (independent
// of winB's float, so a ratio reset is distinguishable from
// winB merely rejoining the tiled set).
async function baseline(b: Boot): Promise<{ floatFrame: typeof b.winB.rect; ratioAE: number; modeBefore: string | undefined }> {
    bindShortcutLane();
    await flushMicrotasks();
    // Float winB first so winA/winE are the sole tiled pair on
    // the primary and the resize presses move their boundary.
    b.display.focus = b.winB;
    const floated = await pressAndPark(b, "toggle-float");
    assert.equal(floated["ready"], true);
    b.display.focus = b.winA;
    for (let i = 0; i < 8; i += 1) await pressAndPark(b, "resize-grow-right");
    const ratioAE = b.winA.rect.width / (b.winA.rect.width + b.winE.rect.width);
    assert.ok(Math.abs(ratioAE - 0.5) > 0.04, `baseline split is default: ratioAE=${ratioAE}`);
    b.display.focus = b.winB;
    const reply = lastCaptureReply(b.replies);
    return { floatFrame: { ...b.winB.rect }, ratioAE, modeBefore: wsMode(reply, "o-HDMI-1") };
}

// get_focus_window() returns the loose WindowLike type, which has
// no stableSequence; resolve the fixture sequence by identity.
function focusSeq(b: Boot): number | null {
    const focus = b.display.get_focus_window();
    return [b.winA, b.winB, b.winC, b.winE].find((win) => win === focus)?.stableSequence ?? null;
}

function ratioAEOf(b: Boot): number {
    return b.winA.rect.width / (b.winA.rect.width + b.winE.rect.width);
}

function unplugSecondary(b: Boot): void {
    const ws0 = b.manager.workspaces[0] as InstanceType<typeof FakeManager>["workspaces"][number];
    b.display.monitorGeometries = [HDMI_ALONE_RECT];
    b.primary.value = 0;
    b.scales.length = 0;
    b.scales.push(1.5);
    ws0.workAreas.set(0, HDMI_ALONE_WORK);
    b.winA.monitor = 0;
    b.winB.monitor = 0;
    b.winC.monitor = 0;
    b.winE.monitor = 0;
    layoutManager.monitors = [{}];
    setMonitorConnectorIndex("HDMI-1", 0);
}

function replugBoth(b: Boot): void {
    const ws0 = b.manager.workspaces[0] as InstanceType<typeof FakeManager>["workspaces"][number];
    b.display.monitorGeometries = [DP_RECT, HDMI_RECT];
    b.primary.value = 1;
    b.scales.length = 0;
    b.scales.push(1, 1.5);
    ws0.workAreas.set(0, DP_WORK);
    ws0.workAreas.set(1, HDMI_WORK);
    b.winA.monitor = 1;
    b.winB.monitor = 1;
    b.winC.monitor = 0;
    b.winE.monitor = 1;
    layoutManager.monitors = [{}, {}];
    setMonitorConnectorIndex("DP-1", 0);
    setMonitorConnectorIndex("HDMI-1", 1);
}

function segmentHandshakeCount(b: Boot, start: number): number {
    return b.replies.slice(start).filter((r) => r.reply["type"] === "handshake-reply").length;
}

// Same-generation retention: no fresh handshake, float frame
// verbatim (roster restored), pin reported sticky, workspace
// mode and focus stand, no out-of-range monitor reads.
function assertRetained(b: Boot, reply: Record<string, unknown>, floatFrame: typeof b.winB.rect, modeBefore: string | undefined, label: string, opts: { expectedGen?: string; ratioAE?: number } = {}): void {
    assert.equal(reply["gen"], opts.expectedGen ?? b.gen1, `${label}: generation changed (${JSON.stringify({
        gen: reply["gen"], gen1: b.gen1, ready: reply["ready"],
        outputs: (reply["outputs"] as Array<Record<string, unknown>> | undefined)?.map((r) => r["out"]),
        workspaces: reply["workspaces"],
        winBRect: b.winB.rect, floatFrame, ratioAE: ratioAEOf(b), ratioAEBefore: opts.ratioAE,
        stickyC: lastReportedSticky(b.winC.stableSequence),
        focus: focusSeq(b), oor: b.oor,
    }).slice(0, 1200)})`);
    assert.equal(reply["ready"], true, `${label}: settle capture not ready`);
    assert.deepEqual({ ...b.winB.rect }, floatFrame, `${label}: floated frame not retained verbatim: got ${JSON.stringify(b.winB.rect)} want ${JSON.stringify(floatFrame)}`);
    if (opts.ratioAE !== undefined) {
        assert.ok(Math.abs(ratioAEOf(b) - opts.ratioAE) <= 0.06,
            `${label}: independent A:E split reset: ratioAE=${ratioAEOf(b)} before=${opts.ratioAE} A=${JSON.stringify(b.winA.rect)} E=${JSON.stringify(b.winE.rect)}`);
    }
    assert.equal(lastReportedSticky(b.winC.stableSequence), true, `${label}: pin (sticky fact) lost`);
    assert.equal(wsMode(reply, "o-HDMI-1"), modeBefore, `${label}: workspace mode changed`);
    assert.equal(b.display.get_focus_window(), b.winB, `${label}: focus moved`);
    assert.deepEqual(b.oor, [], `${label}: out-of-range monitor reads`);
}

describe("monitor change around sleep/wake", () => {
    it("change during sleep and back before wake: wake retains generation, float, pin, mode, focus", async () => {
        const b = await boot();
        try {
            const { floatFrame, ratioAE, modeBefore } = await baseline(b);
            const start = b.replies.length;
            __firePrepareForSleep(true);
            await flushMicrotasks();
            unplugSecondary(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            replugBoth(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            __firePrepareForSleep(false);
            await flushMicrotasks();
            completeDisplayConfig(BOTH_ROWS);
            await drainPlannerToBroker(b.transport, b.replies);
            assert.equal(segmentHandshakeCount(b, start), 0, "transient asleep change forced a fresh handshake");
            assertRetained(b, lastCaptureReply(b.replies), floatFrame, modeBefore, "change-and-back asleep", { ratioAE });
        } finally {
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    it("undocked at wake, display returns inside the 5s gate: wake retains generation, float, pin, mode, focus", async () => {
        const b = await boot();
        try {
            const { floatFrame, ratioAE, modeBefore } = await baseline(b);
            const start = b.replies.length;
            __firePrepareForSleep(true);
            await flushMicrotasks();
            unplugSecondary(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            __firePrepareForSleep(false);
            await flushMicrotasks();
            // Gate stands (no glue flush = inside 5 s); the
            // display returns before its DisplayConfig lands.
            replugBoth(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            completeDisplayConfig(BOTH_ROWS);
            await drainPlannerToBroker(b.transport, b.replies);
            assert.equal(segmentHandshakeCount(b, start), 0, "return inside gate forced a fresh handshake");
            assertRetained(b, lastCaptureReply(b.replies), floatFrame, modeBefore, "return inside gate", { ratioAE });
        } finally {
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    it("undocked at wake, display returns after gate expiry: generation, float, pin, mode, focus recorded", async () => {
        const b = await boot();
        try {
            const { floatFrame, ratioAE, modeBefore } = await baseline(b);
            const start = b.replies.length;
            __firePrepareForSleep(true);
            await flushMicrotasks();
            unplugSecondary(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            __firePrepareForSleep(false);
            await flushMicrotasks();
            // Realistic expiry leg (DisplayConfig D-Bus timeout
            // is 2s): the wake fetch completes unavailable
            // promptly, no capture is accepted, gate timer stays
            // active, then the 5s bound expires with the gate
            // still held and the timer spent.
            const callsAtWake = gjsFake.plannerCalls.length;
            failDisplayConfig();
            await flushMicrotasks();
            const state = (b.ext as unknown as { readonly _state: RuntimeState })._state;
            assert.equal(state.hotplugPaused, true, "gate not standing after unavailable wake fetch");
            assert.notEqual(state.hotplugGateTimerId, null, "gate timer not active after unavailable fetch");
            assert.equal(gjsFake.plannerCalls.length, callsAtWake, "capture issued on unavailable wake fetch");
            assert.equal(b.replies.slice(start).some((r) => r.method === "DescribeWorld" && r.reply["ready"] === true), false,
                "a capture was accepted before gate expiry");
            __flushGlue();
            await flushMicrotasks();
            assert.equal(state.hotplugPaused, true, "gate lifted on unavailable expiry instead of staying held past the bound");
            assert.equal(state.hotplugGateTimerId, null, "gate timer still live after expiry");
            replugBoth(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            completeDisplayConfig(BOTH_ROWS);
            await drainPlannerToBroker(b.transport, b.replies);
            assertRetained(b, lastCaptureReply(b.replies), floatFrame, modeBefore, "return after expiry", { ratioAE });
        } finally {
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    it("plain wake with a lost DisplayConfig call: exactly one immediate retry through the same request succeeds and the wake then retains the generation", async () => {
        const b = await boot();
        try {
            const { floatFrame, ratioAE, modeBefore } = await baseline(b);
            const start = b.replies.length;
            const state = (b.ext as unknown as { readonly _state: RuntimeState })._state;
            const fetches = (): number => gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length;
            __firePrepareForSleep(true);
            await flushMicrotasks();
            __firePrepareForSleep(false);
            await flushMicrotasks();
            assert.equal(state.hotplugPaused, false, "plain wake unexpectedly stood a hotplug gate");
            const fetchesBefore = fetches();
            const callsBefore = gjsFake.plannerCalls.length;
            // The wake call is lost (error or D-Bus timeout lands
            // the same unavailable finish): exactly one immediate
            // retry starts through the same request path, with no
            // GLib timer armed, recovery still owed, and no
            // capture accepted on the old roster.
            failDisplayConfig();
            await flushMicrotasks();
            assert.equal(fetches(), fetchesBefore + 1, "first lost wake call did not re-arm exactly one immediate retry");
            assert.equal(state.displayConfig.kind, "pending", "retry fetch did not supersede the lost call");
            assert.equal(state.awaitingRecoveryDisplayConfig, true, "lost wake call dropped the recovery debt");
            assert.equal(gjsFake.glueQueue.filter((entry) => entry.kind === "timeout" && entry.interval === 5000).length, 0,
                "wake retry armed a GLib timer instead of reusing the request");
            assert.equal(gjsFake.plannerCalls.length, callsBefore, "planner traffic moved while recovery-blocked");
            assert.equal(b.replies.slice(start).some((r) => r.method === "DescribeWorld" && r.reply["ready"] === true), false,
                "a capture was accepted before the retry fetch landed");
            completeDisplayConfig(BOTH_ROWS);
            await drainPlannerToBroker(b.transport, b.replies);
            assert.equal(segmentHandshakeCount(b, start), 0, "recovered wake forced a fresh handshake");
            assertRetained(b, lastCaptureReply(b.replies), floatFrame, modeBefore, "plain wake after failed fetch", { ratioAE });
            // Healthy idle: the ready finish spent the debt, so
            // further fake-clock turns start no fetch and no
            // repeated work, and no timer was ever armed.
            assert.equal(state.awaitingRecoveryDisplayConfig, false, "ready retry fetch did not clear the recovery debt");
            const fetchesAfterRecovery = fetches();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.glueQueue.filter((entry) => entry.kind === "timeout" && entry.interval === 5000).length, 0,
                "healthy wake left a live retry deadline");
            assert.equal(fetches(), fetchesAfterRecovery, "healthy idle wake repeated DisplayConfig fetches");
        } finally {
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    it("plain wake with both DisplayConfig calls lost: the one retry settles unavailable and fake-clock turns start no retry pump", async () => {
        const b = await boot();
        try {
            const start = b.replies.length;
            const state = (b.ext as unknown as { readonly _state: RuntimeState })._state;
            const fetches = (): number => gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length;
            __firePrepareForSleep(true);
            await flushMicrotasks();
            __firePrepareForSleep(false);
            await flushMicrotasks();
            const fetchesBefore = fetches();
            failDisplayConfig();
            await flushMicrotasks();
            assert.equal(fetches(), fetchesBefore + 1, "first lost wake call did not re-arm exactly one immediate retry");
            // The retry is lost too: it settles unavailable with
            // the debt intact - no third fetch, no timer, and no
            // accepted capture on the old roster.
            failDisplayConfig();
            await flushMicrotasks();
            assert.equal(fetches(), fetchesBefore + 1, "lost retry fetch pumped a further DisplayConfig fetch");
            assert.equal(state.displayConfig.kind, "unavailable", "lost retry fetch did not settle unavailable");
            assert.equal(state.awaitingRecoveryDisplayConfig, true, "lost retry fetch dropped the recovery debt");
            assert.equal(gjsFake.glueQueue.filter((entry) => entry.kind === "timeout" && entry.interval === 5000).length, 0,
                "persistent wake failure armed a GLib retry timer");
            assert.equal(b.replies.slice(start).some((r) => r.method === "DescribeWorld" && r.reply["ready"] === true), false,
                "a capture was accepted on the lost wake fetches");
            __flushGlue();
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(fetches(), fetchesBefore + 1, "idle fake-clock turns repeated DisplayConfig fetches after persistent failure");
        } finally {
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    it("permanent undock asleep: same-enable wake accepts the smaller coherent roster in place", async () => {
        const b = await boot();
        try {
            const { floatFrame, modeBefore } = await baseline(b);
            const start = b.replies.length;
            __firePrepareForSleep(true);
            await flushMicrotasks();
            unplugSecondary(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            __firePrepareForSleep(false);
            await flushMicrotasks();
            completeDisplayConfig(HDMI_ONLY_ROWS);
            await drainPlannerToBroker(b.transport, b.replies);
            const reply = lastCaptureReply(b.replies);
            assert.equal(segmentHandshakeCount(b, start), 0, "permanent undock asleep forced a fresh handshake");
            assert.equal(reply["gen"], b.gen1, `permanent undock asleep changed generation: ${JSON.stringify(reply).slice(0, 800)}`);
            assert.equal(reply["ready"], true, "permanent undock asleep: settle capture not ready");
            assert.deepEqual(
                (reply["outputs"] as Array<Record<string, unknown>>).map((r) => r["out"]).sort(),
                ["o-HDMI-1"],
                "permanent undock asleep: roster not the surviving output",
            );
            assert.equal(wsMode(reply, "o-HDMI-1"), modeBefore, "permanent undock asleep: workspace mode changed");
            assert.equal(lastReportedSticky(b.winC.stableSequence), true, "permanent undock asleep: pin lost");
            assert.equal(b.display.get_focus_window(), b.winB, "permanent undock asleep: focus moved");
            assert.deepEqual({ ...b.winB.rect }, floatFrame, `permanent undock asleep: floated frame not retained verbatim: got ${JSON.stringify(b.winB.rect)} want ${JSON.stringify(floatFrame)}`);
            assert.deepEqual(b.oor, []);
        } finally {
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    it("plain unlocked hotplug control: unplug/replug while awake retains generation, float, pin, mode, focus", async () => {
        const b = await boot();
        try {
            const { floatFrame, ratioAE, modeBefore } = await baseline(b);
            const start = b.replies.length;
            unplugSecondary(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            completeDisplayConfig(HDMI_ONLY_ROWS);
            await drainPlannerToBroker(b.transport, b.replies);
            replugBoth(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            completeDisplayConfig(BOTH_ROWS);
            await drainPlannerToBroker(b.transport, b.replies);
            assert.equal(segmentHandshakeCount(b, start), 0, "plain unlocked hotplug forced a fresh handshake");
            assertRetained(b, lastCaptureReply(b.replies), floatFrame, modeBefore, "plain unlocked hotplug", { ratioAE });
        } finally {
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    it("sleep control: accepted smaller roster, return after 5s gate expiry window retains in place", async () => {
        const b = await boot();
        try {
            const { floatFrame, ratioAE, modeBefore } = await baseline(b);
            const start = b.replies.length;
            __firePrepareForSleep(true);
            await flushMicrotasks();
            unplugSecondary(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            __firePrepareForSleep(false);
            await flushMicrotasks();
            // Stable intermediate roster: fetch proves the
            // smaller roster and the capture accepts, lifting
            // the gate (its timer is cancelled) well before 5s.
            completeDisplayConfig(HDMI_ONLY_ROWS);
            await drainPlannerToBroker(b.transport, b.replies);
            assert.equal(lastCaptureReply(b.replies)["gen"], b.gen1, "accepted smaller roster changed generation");
            __flushGlue();
            await flushMicrotasks();
            // Return long after the would-be expiry: a plain
            // awake hotplug on the retained generation.
            replugBoth(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            completeDisplayConfig(BOTH_ROWS);
            await drainPlannerToBroker(b.transport, b.replies);
            assert.equal(segmentHandshakeCount(b, start), 0, "return after accepted-roster expiry forced a handshake");
            assertRetained(b, lastCaptureReply(b.replies), floatFrame, modeBefore, "return after accepted smaller roster", { ratioAE });
        } finally {
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });
});

// --- Actual lock lifecycle: locked disable (suspend-for-lock) ---
// through the real broker, then unlock re-enable + resume proof
// ---

async function lockDisable(b: Boot): Promise<void> {
    const callsBefore = gjsFake.plannerCalls.length;
    __setSessionLocked(true);
    b.ext.disable();
    await drainPlannerToBroker(b.transport, b.replies);
    const hint = gjsFake.plannerCalls.slice(callsBefore)
        .map((c) => { try { return JSON.parse(c.body) as Record<string, unknown>; } catch { return {}; } })
        .find((body) => body["type"] === "suspend-for-lock");
    assert.ok(hint !== undefined, "locked disable sent no suspend-for-lock hint");
    assert.equal(hint["gen"], b.gen1);
}

async function unlockEnable(b: Boot, rows: ReadonlyArray<readonly [string, string, string, string]>): Promise<number> {
    const start = b.replies.length;
    __setSessionLocked(false);
    b.ext.enable();
    await drainPlannerToBroker(b.transport, b.replies);
    completeDisplayConfig([...rows] as Array<readonly [string, string, string, string]>);
    await drainPlannerToBroker(b.transport, b.replies);
    return start;
}

function resumeGrant(b: Boot, start: number): Record<string, unknown> | undefined {
    return b.replies.slice(start).find((r) => r.reply["type"] === "resume-reply")?.reply;
}

describe("monitor change around actual lock disable/enable", () => {
    it("lock a: displays change during lock and back before unlock, resume retains float, ratio, pin, workspace, focus", async () => {
        const b = await boot();
        try {
            const { floatFrame, ratioAE, modeBefore } = await baseline(b);
            await lockDisable(b);
            unplugSecondary(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            replugBoth(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            const start = await unlockEnable(b, BOTH_ROWS);
            const grant = resumeGrant(b, start);
            assert.ok(grant !== undefined, "unlock enable sent no resume grant");
            assert.equal(segmentHandshakeCount(b, start), 0, "changed-and-back lock forced a fresh handshake instead of resume");
            assertRetained(b, lastCaptureReply(b.replies), floatFrame, modeBefore, "lock change-and-back", { ratioAE, expectedGen: grant["gen"] as string });
        } finally {
            __setSessionLocked(false);
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    it("lock b: undocked at unlock, display returns inside the gate before DisplayConfig lands, resume retains", async () => {
        const b = await boot();
        try {
            const { floatFrame, ratioAE, modeBefore } = await baseline(b);
            await lockDisable(b);
            unplugSecondary(b);
            await flushMicrotasks();
            const start = b.replies.length;
            __setSessionLocked(false);
            b.ext.enable();
            await drainPlannerToBroker(b.transport, b.replies);
            // Proof withheld on pending DisplayConfig; the
            // display returns inside that window.
            replugBoth(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            completeDisplayConfig(BOTH_ROWS);
            await drainPlannerToBroker(b.transport, b.replies);
            const grant = resumeGrant(b, start);
            assert.ok(grant !== undefined, "unlock enable sent no resume grant");
            assert.equal(segmentHandshakeCount(b, start), 0, "return inside lock gate forced a fresh handshake");
            assertRetained(b, lastCaptureReply(b.replies), floatFrame, modeBefore, "lock return inside gate", { ratioAE, expectedGen: grant["gen"] as string });
        } finally {
            __setSessionLocked(false);
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    it("lock c: undocked at unlock, timers expire before return, then display returns and resume is probed", async () => {
        const b = await boot();
        try {
            const { floatFrame, ratioAE, modeBefore } = await baseline(b);
            await lockDisable(b);
            unplugSecondary(b);
            await flushMicrotasks();
            const start = b.replies.length;
            __setSessionLocked(false);
            b.ext.enable();
            await drainPlannerToBroker(b.transport, b.replies);
            __flushGlue();
            await flushMicrotasks();
            replugBoth(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            completeDisplayConfig(BOTH_ROWS);
            await drainPlannerToBroker(b.transport, b.replies);
            const grant = resumeGrant(b, start);
            assert.ok(grant !== undefined, "unlock enable sent no resume grant");
            assert.equal(segmentHandshakeCount(b, start), 0, "return after lock timers forced a fresh handshake");
            assertRetained(b, lastCaptureReply(b.replies), floatFrame, modeBefore, "lock return after expiry", { ratioAE, expectedGen: grant["gen"] as string });
        } finally {
            __setSessionLocked(false);
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    it("lock c2: signal after re-enable arms exactly one gate, return before expiry retains", async () => {
        const b = await boot();
        try {
            const { floatFrame, ratioAE, modeBefore } = await baseline(b);
            await lockDisable(b);
            unplugSecondary(b);
            await flushMicrotasks();
            const start = b.replies.length;
            __setSessionLocked(false);
            b.ext.enable();
            await drainPlannerToBroker(b.transport, b.replies);
            const state = (b.ext as unknown as { readonly _state: RuntimeState })._state;
            fireMonitorsChanged();
            await flushMicrotasks();
            assert.equal(state.hotplugPaused, true, "post-enable signal did not arm the gate");
            assert.notEqual(state.hotplugGateTimerId, null, "post-enable signal armed no gate timer");
            const gateTimers = (gjsFake.glueQueue as unknown as Array<{ kind: string; interval: number }>)
                .filter((e) => e.kind === "timeout" && e.interval === 5000).length;
            assert.equal(gateTimers, 1, `expected exactly one 5s gate timer, saw ${gateTimers}`);
            const timerId = state.hotplugGateTimerId;
            // Gate fetch completes unavailable promptly (2s
            // D-Bus timeout scale); return + repeat signal
            // before expiry must not re-arm the timer.
            failDisplayConfig();
            await flushMicrotasks();
            assert.equal(state.hotplugGateTimerId, timerId, "gate timer changed on unavailable fetch");
            assert.equal(b.replies.slice(start).some((r) => r.method === "DescribeWorld" && r.reply["ready"] === true), false,
                "a capture was accepted before the return");
            replugBoth(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            assert.equal(state.hotplugGateTimerId, timerId, "repeat signal re-armed/extended the gate timer");
            completeDisplayConfig(BOTH_ROWS);
            await drainPlannerToBroker(b.transport, b.replies);
            const grant = resumeGrant(b, start);
            assert.ok(grant !== undefined, "unlock enable sent no resume grant");
            assert.equal(segmentHandshakeCount(b, start), 0, "return before gate expiry forced a fresh handshake");
            assertRetained(b, lastCaptureReply(b.replies), floatFrame, modeBefore, "lock return before gate expiry", { ratioAE, expectedGen: grant["gen"] as string });
        } finally {
            __setSessionLocked(false);
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    it("lock c2: signal after re-enable arms exactly one gate, expiry before return retains generation, float, pin, mode, focus", async () => {
        const b = await boot();
        try {
            const { floatFrame, ratioAE, modeBefore } = await baseline(b);
            await lockDisable(b);
            unplugSecondary(b);
            await flushMicrotasks();
            const start = b.replies.length;
            __setSessionLocked(false);
            b.ext.enable();
            await drainPlannerToBroker(b.transport, b.replies);
            const state = (b.ext as unknown as { readonly _state: RuntimeState })._state;
            fireMonitorsChanged();
            await flushMicrotasks();
            assert.equal(state.hotplugPaused, true, "post-enable signal did not arm the gate");
            assert.notEqual(state.hotplugGateTimerId, null, "post-enable signal armed no gate timer");
            const gateTimers = (gjsFake.glueQueue as unknown as Array<{ kind: string; interval: number }>)
                .filter((e) => e.kind === "timeout" && e.interval === 5000).length;
            assert.equal(gateTimers, 1, `expected exactly one 5s gate timer, saw ${gateTimers}`);
            // Realistic expiry leg: the gate fetch completes
            // unavailable promptly, no capture is accepted, the
            // timer stays active, then flush expires it.
            const callsPreFlush = gjsFake.plannerCalls.length;
            failDisplayConfig();
            await flushMicrotasks();
            assert.equal(state.hotplugPaused, true, "gate not standing after unavailable fetch");
            assert.notEqual(state.hotplugGateTimerId, null, "gate timer not active after unavailable fetch");
            assert.equal(gjsFake.plannerCalls.length, callsPreFlush, "capture issued on unavailable fetch");
            assert.equal(b.replies.slice(start).some((r) => r.method === "DescribeWorld" && r.reply["ready"] === true), false,
                "a capture was accepted before gate expiry");
            __flushGlue();
            await flushMicrotasks();
            assert.equal(state.hotplugPaused, true, "gate lifted on unavailable expiry instead of staying held past the bound");
            assert.equal(state.hotplugGateTimerId, null, "gate timer still live after expiry flush");
            replugBoth(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            completeDisplayConfig(BOTH_ROWS);
            await drainPlannerToBroker(b.transport, b.replies);
            const grant = resumeGrant(b, start);
            assert.ok(grant !== undefined, "unlock enable sent no resume grant");
            assertRetained(b, lastCaptureReply(b.replies), floatFrame, modeBefore, "lock return after armed-gate expiry", { ratioAE, expectedGen: grant["gen"] as string });
        } finally {
            __setSessionLocked(false);
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    it("proves an undocked primary when the prior secondary becomes the only display", async () => {
        const b = await boot();
        try {
            const { floatFrame } = await baseline(b);
            await lockDisable(b);
            b.display.monitorGeometries = [DP_RECT];
            b.primary.value = 0;
            b.scales.splice(1);
            b.winA.monitor = 0;
            b.winB.monitor = 0;
            b.winE.monitor = 0;
            layoutManager.monitors = [{}];
            const start = await unlockEnable(b, BOTH_ROWS.slice(0, 1));
            const resumedGen = resumeGrant(b, start)?.["gen"];
            assert.ok(typeof resumedGen === "string", "unlock did not grant resume");
            assert.equal(segmentHandshakeCount(b, start), 0, "primary undock proof forced a fresh handshake");
            const reply = lastCaptureReply(b.replies);
            assert.equal(reply["gen"], resumedGen);
            assert.equal(reply["ready"], true);
            assert.deepEqual((reply["outputs"] as Array<Record<string, unknown>>).map((row) => row["out"]), ["o-DP-1"]);
            assert.deepEqual(b.winB.rect, floatFrame);
            assert.equal(lastReportedSticky(b.winC.stableSequence), true);
            assert.deepEqual(b.oor, []);
        } finally {
            __setSessionLocked(false);
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    it("does not send an unlock proof with an unnamed connected monitor", async () => {
        const b = await boot();
        try {
            await lockDisable(b);
            b.winC.monitor = 1;
            const callsBefore = gjsFake.plannerCalls.length;
            const start = await unlockEnable(b, HDMI_ONLY_ROWS);
            const resumedGen = resumeGrant(b, start)?.["gen"];
            assert.ok(typeof resumedGen === "string", "unlock did not reach proof eligibility");
            assert.equal(gjsFake.plannerCalls.slice(callsBefore).some((call) =>
                call.method === "DescribeWorld" && (JSON.parse(call.body) as Record<string, unknown>)["gen"] === resumedGen), false,
                "an incomplete DisplayConfig roster was sent as proof");
            assert.equal(segmentHandshakeCount(b, start), 1, "local refusal did not rebind through a fresh handshake");
        } finally {
            __setSessionLocked(false);
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    it("proves a locked secondary undock and returns its workspace on replug", async () => {
        const b = await boot();
        try {
            const { floatFrame, ratioAE, modeBefore } = await baseline(b);
            const beforeRows = lastCaptureReply(b.replies)["workspaces"] as Array<Record<string, unknown>>;
            const secondaryId = beforeRows.find((row) => row["out"] === "o-DP-1")?.["id"];
            assert.ok(typeof secondaryId === "string", "baseline secondary workspace missing");

            await lockDisable(b);
            unplugSecondary(b);
            const start = await unlockEnable(b, HDMI_ONLY_ROWS);
            const grant = resumeGrant(b, start);
            const resumedGen = grant?.["gen"];
            assert.ok(typeof resumedGen === "string", "unlock did not grant resume");
            assert.equal(segmentHandshakeCount(b, start), 0, "undock proof forced a fresh handshake");
            const smaller = lastCaptureReply(b.replies);
            assertRetained(b, smaller, floatFrame, modeBefore, "locked undock", { expectedGen: resumedGen });
            assert.deepEqual((smaller["outputs"] as Array<Record<string, unknown>>).map((row) => row["out"]), ["o-HDMI-1"]);

            replugBoth(b);
            fireMonitorsChanged();
            await flushMicrotasks();
            completeDisplayConfig(BOTH_ROWS);
            await drainPlannerToBroker(b.transport, b.replies);
            const returned = lastCaptureReply(b.replies);
            assert.equal(segmentHandshakeCount(b, start), 0, "replug forced a fresh handshake");
            assertRetained(b, returned, floatFrame, modeBefore, "locked undock and return", { ratioAE, expectedGen: resumedGen });
            const returnedRows = returned["workspaces"] as Array<Record<string, unknown>>;
            assert.equal(returnedRows.find((row) => row["out"] === "o-DP-1")?.["id"], secondaryId, "secondary workspace did not return");
        } finally {
            __setSessionLocked(false);
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });

    // D5.2(i) dock-add leg under nativeDynamicRoster: HDMI is
    // the only display (and primary) at lock, with one used
    // workspace plus a bound empty trailing spare. DP docks
    // during the lock as the new primary. The first-capture
    // proof must retain the generation and every window home,
    // drop only the old primary's spare, and hold automatic
    // workspace writes for that one capture.
    it("lock dock-add under dynamic roster: new primary docks, old primary spare drops, homes retained, first capture writes nothing", async () => {
        const b = await boot({ dynamic: true, hdmiOnly: true });
        try {
            const pre = lastCaptureReply(b.replies);
            const hdmiPre = rowsFor(pre, "o-HDMI-1").sort((x, y) => Number(x["order"] ?? 0) - Number(y["order"] ?? 0));
            assert.equal(hdmiPre.length, 2, `pre-lock dynamic HDMI ring is not [used, spare]: ${JSON.stringify(hdmiPre)}`);
            assert.equal(hdmiPre[1]?.["trailing"], true, `pre-lock second HDMI row is not the trailing spare: ${JSON.stringify(hdmiPre)}`);
            const usedId = hdmiPre[0]?.["id"];
            assert.ok(typeof usedId === "string" && usedId !== "", "pre-lock used HDMI workspace id missing");
            const seqs = [b.winA.stableSequence, b.winB.stableSequence, b.winC.stableSequence, b.winE.stableSequence];
            const homesPre = seqs.map((seq) => windowHome(pre, seq));
            for (const home of homesPre) {
                assert.equal(home.out, "o-HDMI-1", `pre-lock window not homed on HDMI: ${JSON.stringify(homesPre)}`);
            }

            await lockDisable(b);

            // Dock DP during the lock as the new primary;
            // HDMI stays connected as the demoted output.
            const ws0 = b.manager.workspaces[0] as InstanceType<typeof FakeManager>["workspaces"][number];
            const ws1 = b.manager.workspaces[1] as InstanceType<typeof FakeManager>["workspaces"][number];
            b.display.monitorGeometries = [HDMI_RECT, DP_RECT];
            b.primary.value = 1;
            b.scales.splice(0, b.scales.length, 1.5, 1);
            ws0.workAreas.set(0, HDMI_WORK);
            ws0.workAreas.set(1, DP_WORK);
            ws1.workAreas.set(0, HDMI_WORK);
            ws1.workAreas.set(1, DP_WORK);
            // The new primary is already showing its trailing
            // spare (ws1) when the unlock proof is captured.
            // Under workspaces-only-on-primary every window on
            // the demoted HDMI display now reads on-all-workspaces
            // (Mutter re-evaluates on monitor change), so its home
            // read tracks the active ws1; only winC's user pin
            // (alwaysOnAll from boot) remains a proved sticky.
            b.manager.activeIndex = 1;
            for (const win of [b.winA, b.winB, b.winC, b.winE]) {
                win.onAllWorkspaces = true;
            }
            layoutManager.monitors = [{}, {}];
            setMonitorConnectorIndex("HDMI-1", 0);
            setMonitorConnectorIndex("DP-1", 1);

            const appendsBefore = b.manager.appendCalls.length;
            const removesBefore = b.manager.removeCalls.length;
            const rosterBefore = b.manager.get_n_workspaces();
            const start = await unlockEnable(b, BOTH_ROWS);
            const grant = resumeGrant(b, start);
            const resumedGen = grant?.["gen"];
            assert.ok(typeof resumedGen === "string" && resumedGen !== "", "dock-add unlock did not grant resume");
            assert.equal(segmentHandshakeCount(b, start), 0, "dock-add proof forced a fresh handshake");
            const proof = b.replies.slice(start).find((r) => r.method === "DescribeWorld" && r.reply["gen"] === resumedGen)?.reply;
            assert.ok(proof !== undefined, "no first-capture proof reply on the resumed generation");
            assert.equal(proof["ready"], true, `dock-add proof capture not ready: ${JSON.stringify(proof).slice(0, 800)}`);

            // Spare loss on the old primary only: HDMI keeps
            // exactly its used row. The newly docked primary
            // is not stripped: it arrives with its own ring
            // ([used, trailing spare]) bound to the existing
            // host roster, which needs no creation write.
            assert.deepEqual(rowsFor(proof, "o-HDMI-1").map((row) => row["id"]), [usedId],
                `old primary ring after proof is not [used]: ${JSON.stringify(rowsFor(proof, "o-HDMI-1"))}`);
            const dpPost = rowsFor(proof, "o-DP-1");
            assert.equal(dpPost.length, 2, `new primary ring after proof is not [used, spare]: ${JSON.stringify(dpPost)}`);
            assert.equal(dpPost[1]?.["trailing"], true, `new primary second row is not its trailing spare: ${JSON.stringify(dpPost)}`);
            assert.notEqual(dpPost[0]?.["id"], usedId, "new primary used row reused the old primary workspace id");
            // Precondition for the birth leg below: the new
            // primary's shown view is its trailing spare row.
            const dpSpare = dpPost.find((row) => row["trailing"] === true);
            assert.ok(dpSpare !== undefined, `new primary has no trailing spare row: ${JSON.stringify(dpPost)}`);
            const dpView = (proof["outputs"] as Array<Record<string, unknown>> | undefined)?.find((row) => row["out"] === "o-DP-1")?.["view"];
            assert.equal(dpView, dpSpare?.["id"], `new primary view is not its trailing spare: view=${String(dpView)} rows=${JSON.stringify(dpPost)}`);

            // Retained homes: every window keeps its pre-lock
            // output and workspace identity.
            seqs.forEach((seq, i) => {
                assert.deepEqual(windowHome(proof, seq), homesPre[i], `window ${seq} home moved across dock-add proof`);
            });

            // One-capture workspace write hold on the proof
            // reply, and no host roster mutation during unlock.
            assert.deepEqual(proof["nativeCreations"], [], `first capture issued workspace creations: ${JSON.stringify(proof["nativeCreations"])}`);
            assert.equal(b.manager.appendCalls.length, appendsBefore, "unlock appended a native workspace during the hold");
            assert.equal(b.manager.removeCalls.length, removesBefore, "unlock removed a native workspace during the hold");
            assert.equal(b.manager.get_n_workspaces(), rosterBefore, "native roster changed during the hold");
            assert.deepEqual(b.oor, []);

            // Birth on the demoted display while the primary
            // stays on its spare: a newcomer there reports the
            // active native workspace (ws1) with monitor 0. It
            // must home to the demoted display's used logical
            // and tile there with a positive allocation.
            const winNew = new FakeWindow(405, "App", { x: 1700, y: 20, width: 200, height: 200 }, ws1 as InstanceType<typeof FakeManager>["workspaces"][number]);
            winNew.monitor = 0;
            winNew.onAllWorkspaces = true; // born on the secondary: on-all by policy, not user-pinned
            b.display.addWindow(winNew);
            b.display.fire("window-created", b.display as never, winNew as never);
            await flushMicrotasks();
            await drainPlannerToBroker(b.transport, b.replies);
            const bornReply = lastCaptureReply(b.replies);
            assert.equal(bornReply["ready"], true, `birth capture not ready: ${JSON.stringify(bornReply).slice(0, 800)}`);
            assert.deepEqual(windowHome(bornReply, 405), { out: "o-HDMI-1", ws: usedId },
                `newborn on demoted display not homed to its used logical: ${JSON.stringify(bornReply["windows"])}`);
            const bornRow = (bornReply["windows"] as Array<Record<string, unknown>>).find((w) => w["win"] === "405");
            assert.ok(bornRow !== undefined, "newborn absent from birth reply");
            assert.equal(bornRow["floating"], false, `newborn is floating: ${JSON.stringify(bornRow)}`);
            const alloc = bornRow["alloc"] as [number, number, number, number] | null;
            assert.ok(alloc !== null && alloc[2] > 0 && alloc[3] > 0,
                `newborn allocation not positive: ${JSON.stringify(bornRow)}`);
            assert.ok(winNew.rect.width > 0 && winNew.rect.height > 0,
                `newborn frame not positive after apply: ${JSON.stringify(winNew.rect)}`);
            assert.deepEqual(b.oor, []);
        } finally {
            __setSessionLocked(false);
            b.ext.disable(); cleanGlobal(b.scope); await b.transport.close();
        }
    });
});
