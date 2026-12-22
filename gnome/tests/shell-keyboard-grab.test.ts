// Keyboard grab-end regressions through the real broker
// (BrokerEvalTransport, gnome host mode): Alt+F8 resize and
// Alt+F7 held move on the static secondary output, with
// Mutter-faithful warp/event order (meta-window-drag.c).

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import OmnitilerExtension from "../src/extension";
import { gjsFake } from "./gjs/state";
import { __appearPlanner } from "./gjs/Gio";
import { __flushGlue } from "./gjs/GLib";
import { __resetMain, layoutManager } from "./gjs/main";
import { BrokerEvalTransport, FakeDisplay, FakeManager, FakeWindow } from "./support/shell-fakes";
import { cleanGlobal, completeDisplayConfig, drainPlannerToBroker, flushMicrotasks, grabEvent, installFakeGlobal, lastCaptureReply, setMonitorConnectorIndex, shortcutSettings, type BrokerReplyRecord } from "./support/shell-harness";

type Rect = { x: number; y: number; width: number; height: number };
interface Rig {
    readonly ext: OmnitilerExtension;
    readonly transport: BrokerEvalTransport;
    readonly replies: BrokerReplyRecord[];
    readonly display: FakeDisplay;
    readonly scope: Record<string, unknown>;
    mover: FakeWindow;
    neighbour: FakeWindow;
    readonly pointerState: { value: [number, number] };
    startRect: Rect;
    neighbourStartRect: Rect;
}

const cloneRect = (r: Rect): Rect => ({ x: r.x, y: r.y, width: r.width, height: r.height });
const centreOf = (r: Rect): [number, number] => [r.x + Math.floor(r.width / 2), r.y + Math.floor(r.height / 2)];
const eastCentreOf = (r: Rect): [number, number] => [r.x + r.width - 1, r.y + Math.floor(r.height / 2)];

interface Ingress {
    readonly id?: string; readonly win?: string; readonly kind?: string;
    readonly phase?: string; readonly esc?: boolean; readonly modal?: boolean;
    readonly cursor?: readonly number[] | null;
}
interface DescribeBody {
    readonly source: string;
    readonly report?: { readonly gestureIngress?: Ingress };
}

function describeBodies(): DescribeBody[] {
    return gjsFake.plannerCalls
        .filter((entry) => entry.method === "DescribeWorld")
        .map((entry) => JSON.parse(entry.body) as DescribeBody);
}
function lastIngress(): Ingress | undefined {
    return [...describeBodies()].reverse().find((b) => b.report?.gestureIngress !== undefined)?.report?.gestureIngress;
}
// Drain to park via the shared helper; terminal facts are read
// from completed DescribeWorld bodies and their replies.
interface Terminal {
    readonly ingress: Ingress;
    readonly settled: { id: string; committed: boolean };
    readonly reply: Record<string, unknown>;
}

async function drainToTerminal(rig: Rig): Promise<Terminal> {
    await drainPlannerToBroker(rig.transport, rig.replies);
    // Terminal rows sit behind earlier updated captures (Escape
    // restores natively first); scan completed bodies/replies.
    const body = [...describeBodies()].reverse().find((b) => {
        const ph = b.report?.gestureIngress?.phase;
        return ph === "released" || ph === "cancelled";
    });
    assert.ok(body, "no terminal gesture capture reached the broker");
    const ingress = body.report?.gestureIngress;
    assert.ok(ingress?.id, "terminal gesture capture is missing its identity");
    const reply = rig.replies.find((r) => r.method === "DescribeWorld" && r.reply["source"] === body.source)?.reply;
    assert.ok(reply, "no correlated terminal reply");
    const settled = reply["gestureSettled"] as Terminal["settled"] | null | undefined;
    assert.equal(settled?.id, ingress.id, "broker settled the terminal gesture rather than a prior one");
    assert.ok(settled);
    return { ingress, settled, reply };
}

async function park(rig: Rig): Promise<void> {
    await drainPlannerToBroker(rig.transport, rig.replies);
}

// Two sticky windows on the static secondary (workspaces-only-on-
// primary). The fake workspace must name the secondary work area
// (default x=0 would home the tiles on the primary geometry).
async function bootRig(): Promise<Rig> {
    gjsFake.reset();
    __resetMain();
    layoutManager.monitors = [{}, {}];
    gjsFake.settings = shortcutSettings();
    gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
    const manager = new FakeManager(1);
    const workspace = manager.workspaces[0]!;
    workspace.workAreas.set(1, { x: 1920, y: 0, width: 1920, height: 1045 });
    const first = new FakeWindow(71, "App", { x: 1920, y: 8, width: 948, height: 1029 }, workspace);
    const second = new FakeWindow(72, "Neighbour", { x: 2884, y: 8, width: 948, height: 1029 }, workspace);
    for (const win of [first, second]) {
        win.monitor = 1;
        // Policy-sticky: effective on-all true, no always-sticky
        // surface, so the wire sticky fact is ambiguous null.
        win.onAllWorkspaces = true;
        win.alwaysOnAll = false;
    }
    const display = new FakeDisplay(manager, [first, second], first);
    display.monitorGeometries = [
        { x: 0, y: 0, width: 1920, height: 1080 },
        { x: 1920, y: 0, width: 1920, height: 1080 },
    ];
    const scope = installFakeGlobal(display, manager);
    setMonitorConnectorIndex("HDMI-1", 0);
    setMonitorConnectorIndex("DP-1", 1);
    const pointerState = { value: [0, 0] as [number, number] };
    scope.get_pointer = (): [number, number] => pointerState.value;
    const ext = new OmnitilerExtension();
    const transport = BrokerEvalTransport.start({ gnome: true });
    const replies: BrokerReplyRecord[] = [];
    const rig: Rig = {
        ext, transport, replies, display, scope,
        mover: first, neighbour: second, pointerState,
        startRect: cloneRect(first.rect), neighbourStartRect: cloneRect(second.rect),
    };
    try {
        __appearPlanner(":1.42");
        ext.enable();
        completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"], ["DP-1", "ACME", "MonTwo", "S2"]]);
        await drainPlannerToBroker(transport, replies);
        assert.equal(lastCaptureReply(replies)["ready"], true);
        if (rig.mover.rect.x > rig.neighbour.rect.x) {
            const tmp = rig.mover;
            rig.mover = rig.neighbour;
            rig.neighbour = tmp;
        }
        rig.startRect = cloneRect(rig.mover.rect);
        rig.neighbourStartRect = cloneRect(rig.neighbour.rect);
        const diag = JSON.stringify({ mover: rig.mover.rect, neighbour: rig.neighbour.rect });
        assert.equal(rig.mover.monitor, 1, diag);
        assert.equal(rig.neighbour.monitor, 1, diag);
        assert.equal(rig.mover.rect.width, 948, diag);
        assert.equal(rig.mover.rect.height, 1029, diag);
        assert.ok(rig.mover.rect.x >= 1920 && rig.neighbour.rect.x >= 1920, diag);
        return rig;
    } catch (error) {
        ext.disable();
        cleanGlobal(scope);
        await transport.close();
        throw error;
    }
}

async function teardownRig(rig: Rig): Promise<void> {
    rig.ext.disable();
    gjsFake.currentEvent = null;
    cleanGlobal(rig.scope);
    await rig.transport.close();
}

// Resize step: size-changed during the resize, then pointer warps
// to the new east edge (E gravity is WEST: x fixed, width +10).
async function resizeEastStep(rig: Rig): Promise<void> {
    const before = cloneRect(rig.mover.rect);
    rig.mover.rect = { ...before, width: before.width + 10 };
    rig.mover.fire("size-changed", rig.mover as never);
    rig.pointerState.value = eastCentreOf(rig.mover.rect);
    await flushMicrotasks();
    await park(rig);
}

// Held move step: frame +10px, tracker samples pre-warp centre,
// pointer warps to the new centre (Mutter order).
async function heldMoveStep(rig: Rig): Promise<void> {
    const before = cloneRect(rig.mover.rect);
    rig.pointerState.value = centreOf(before);
    rig.mover.rect = { ...before, x: before.x + 10 };
    rig.mover.fire("position-changed", rig.mover as never);
    rig.pointerState.value = centreOf(rig.mover.rect);
    await flushMicrotasks();
    await park(rig);
}

function endGrab(rig: Rig, keycode: number, restore: Rect | null, kind: "move" | "resize"): void {
    if (restore !== null) {
        rig.mover.rect = cloneRect(restore);
        rig.mover.fire(kind === "move" ? "position-changed" : "size-changed", rig.mover as never);
    }
    gjsFake.currentEvent = keycode === 0 ? null : grabEvent(1, 0, keycode);
    rig.display.fire("grab-op-end", rig.display as never, rig.mover as never, (kind === "move" ? 257 : 8449) as never);
    gjsFake.currentEvent = null;
    __flushGlue();
}

async function resizeCase(successKey: number): Promise<void> {
    const rig = await bootRig();
    try {
        const { mover, neighbour, display } = rig;
        const start = rig.startRect;
        rig.pointerState.value = centreOf(mover.rect);
        display.fire("grab-op-begin", display as never, mover as never, 769 as never);
        __flushGlue();
        await park(rig);
        const grabId = lastIngress()?.id;
        assert.equal(lastIngress()?.kind, "resize");
        // First Right promotes UNKNOWN -> E only: warp, no capture.
        rig.pointerState.value = eastCentreOf(mover.rect);
        await flushMicrotasks();
        assert.deepEqual(cloneRect(mover.rect), start, "promotion alone moves nothing");
        for (let step = 0; step < 10; step += 1) {
            await resizeEastStep(rig);
        }
        assert.equal(mover.rect.x, start.x, "east resize keeps x fixed");
        assert.equal(mover.rect.width, start.width + 100, "native growth before Return");
        rig.pointerState.value = eastCentreOf(mover.rect);
        endGrab(rig, successKey, null, "resize");
        const t = await drainToTerminal(rig);
        const diag = JSON.stringify({ ingress: t.ingress, settled: t.settled, mover: mover.rect, neighbour: neighbour.rect });
        assert.equal(t.ingress.phase, "released", diag);
        assert.equal(t.ingress.kind, "resize", diag);
        assert.equal(t.ingress.esc, false, diag);
        assert.equal(t.ingress.modal, false, diag);
        assert.equal(t.ingress.id, grabId, diag);
        assert.equal(t.settled.committed, true, diag);
        const rows = t.reply["windows"] as Array<{ win: string; frame: [number, number, number, number] | null }>;
        assert.deepEqual(rows.find((row) => row.win === t.ingress.win)?.frame,
            [mover.rect.x, mover.rect.y, mover.rect.width, mover.rect.height], "terminal reply already carries the committed frame");
        assert.equal(mover.rect.x, start.x, diag);
        assert.ok(mover.rect.width >= start.width + 80, `kept east growth: ${diag}`);
        assert.ok(neighbour.rect.width <= rig.neighbourStartRect.width - 80, `neighbour yielded: ${diag}`);
        assert.equal(mover.rect.height, start.height, diag);
    } finally {
        await teardownRig(rig);
    }
}

describe("keyboard grab regressions (real broker)", () => {
    it("Alt+F8 east resize commits growth on Return", async () => {
        await resizeCase(0xff0d);
    });

    it("Alt+F8 east resize commits growth on KP_Enter", async () => {
        await resizeCase(0xff8d);
    });

    it("Alt+F8 Escape cancels (esc=true); unwitnessed end fails closed", async () => {
        const rig = await bootRig();
        try {
            const { mover, display } = rig;
            const start = rig.startRect;
            rig.pointerState.value = centreOf(mover.rect);
            display.fire("grab-op-begin", display as never, mover as never, 769 as never);
            __flushGlue();
            await park(rig);
            rig.pointerState.value = eastCentreOf(mover.rect);
            for (let step = 0; step < 3; step += 1) {
                await resizeEastStep(rig);
            }
            endGrab(rig, 0xff1b, start, "resize");
            const t = await drainToTerminal(rig);
            const diag = JSON.stringify({ ingress: t.ingress, settled: t.settled, mover: mover.rect });
            assert.equal(t.ingress.phase, "cancelled", diag);
            assert.equal(t.ingress.esc, true, diag);
            assert.equal(t.settled.committed, false, diag);
            assert.deepEqual(cloneRect(mover.rect), start, diag);

            // Second grab, no current event at end: fail closed.
            rig.pointerState.value = centreOf(mover.rect);
            display.fire("grab-op-begin", display as never, mover as never, 769 as never);
            __flushGlue();
            await park(rig);
            rig.pointerState.value = eastCentreOf(mover.rect);
            await resizeEastStep(rig);
            endGrab(rig, 0, start, "resize");
            const bare = await drainToTerminal(rig);
            const bareDiag = JSON.stringify({ ingress: bare.ingress, settled: bare.settled, mover: mover.rect });
            assert.equal(bare.ingress.phase, "cancelled", bareDiag);
            assert.equal(bare.ingress.esc, false, bareDiag);
            assert.notEqual(bare.ingress.id, t.ingress.id, "unwitnessed end belongs to the second grab");
            assert.equal(bare.settled.committed, false, bareDiag);
            assert.deepEqual(cloneRect(mover.rect), start, bareDiag);
        } finally {
            await teardownRig(rig);
        }
    });

    it("held Alt+F7 Escape cancels (esc=true) after overlap", async () => {
        const rig = await bootRig();
        try {
            const { mover, display } = rig;
            const start = rig.startRect;
            rig.pointerState.value = centreOf(mover.rect);
            display.fire("grab-op-begin", display as never, mover as never, 257 as never);
            __flushGlue();
            await park(rig);
            for (let step = 0; step < 60; step += 1) {
                await heldMoveStep(rig);
            }
            assert.ok(mover.rect.x + mover.rect.width > rig.neighbourStartRect.x, "mover overlaps neighbour before Escape");
            endGrab(rig, 0xff1b, start, "move");
            const t = await drainToTerminal(rig);
            const diag = JSON.stringify({ ingress: t.ingress, settled: t.settled, mover: mover.rect, start });
            assert.equal(t.ingress.phase, "cancelled", diag);
            assert.equal(t.ingress.esc, true, diag);
            assert.equal(t.settled.committed, false, diag);
            assert.deepEqual(cloneRect(mover.rect), start, diag);
        } finally {
            await teardownRig(rig);
        }
    });
});
