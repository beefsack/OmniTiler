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

async function boot(): Promise<Boot> {
    gjsFake.reset();
    __resetMain();
    gjsFake.settings = shortcutSettings();
    gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
    gjsFake.mutterBooleans.set("dynamic-workspaces", false);
    const primary = { value: 1 };
    const scales = [1, 1.5];
    const oor: string[] = [];
    const manager = new FakeManager(2);
    const ws0 = manager.workspaces[0] as InstanceType<typeof FakeManager>["workspaces"][number];
    ws0.workAreas.set(0, DP_WORK);
    ws0.workAreas.set(1, HDMI_WORK);
    const winA = new FakeWindow(401, "App", { x: 1300, y: 20, width: 200, height: 200 }, ws0);
    const winB = new FakeWindow(402, "App", { x: 1600, y: 20, width: 200, height: 200 }, ws0);
    const winC = new FakeWindow(403, "App", { x: 100, y: 20, width: 200, height: 200 }, ws0);
    winC.onAllWorkspaces = true; // pinned survivor
    winC.alwaysOnAll = true; // proved sticky even on the secondary (observe.ts nativeStickyOf)
    winA.monitor = 1;
    winB.monitor = 1;
    winC.monitor = 0;
    // Independent tiled pair with winA for split-ratio proof,
    // untouched by winB's float designation.
    const winE = new FakeWindow(404, "App", { x: 1850, y: 20, width: 200, height: 200 }, ws0);
    winE.monitor = 1;
    const display = new FakeDisplay(manager, [winA, winB, winC, winE], winA);
    display.monitorGeometries = [DP_RECT, HDMI_RECT];
    layoutManager.monitors = [{}, {}];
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
    setMonitorConnectorIndex("DP-1", 0);
    setMonitorConnectorIndex("HDMI-1", 1);
    const ext = new OmnitilerExtension();
    const transport = BrokerEvalTransport.start({ gnome: true });
    const replies: BrokerReplyRecord[] = [];
    __appearPlanner(":1.42");
    ext.enable();
    completeDisplayConfig(BOTH_ROWS);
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
});
