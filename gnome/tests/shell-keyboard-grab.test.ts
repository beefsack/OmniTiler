// Keyboard grab-end regressions through the real broker
// (BrokerEvalTransport, gnome host mode): Alt+F8 resize and
// Alt+F7 held move on the static secondary output, with
// Mutter-faithful warp/event order (meta-window-drag.c).

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import OmnitilerExtension from "../src/extension";
import { gjsFake } from "./gjs/state";
import { __appearPlanner, __completeNextPlannerCall } from "./gjs/Gio";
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
    readonly windows: FakeWindow[];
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

// The fake workspace must name the static secondary's work area
// (default x=0 would home the tiles on the primary geometry).
async function bootRig(threeTiles = false): Promise<Rig> {
    gjsFake.reset();
    __resetMain();
    layoutManager.monitors = [{}, {}];
    gjsFake.settings = shortcutSettings();
    gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
    const manager = new FakeManager(1);
    const workspace = manager.workspaces[0]!;
    workspace.workAreas.set(1, { x: 1920, y: 0, width: 1920, height: 1045 });
    const tileW = threeTiles ? 632 : 948;
    const first = new FakeWindow(71, "App", { x: 1920, y: 8, width: tileW, height: 1029 }, workspace);
    const second = new FakeWindow(72, "Neighbour", { x: 1920 + tileW + 16, y: 8, width: tileW, height: 1029 }, workspace);
    const all = [first, second];
    if (threeTiles) {
        all.push(new FakeWindow(73, "Far", { x: 1920 + 2 * (tileW + 16), y: 8, width: tileW, height: 1029 }, workspace));
    }
    for (const win of all) {
        win.monitor = 1;
        // Policy-sticky: effective on-all true, no always-sticky
        // surface, so the wire sticky fact is ambiguous null.
        win.onAllWorkspaces = true;
        win.alwaysOnAll = false;
    }
    const display = new FakeDisplay(manager, all, first);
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
        mover: first, neighbour: second, windows: all, pointerState,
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
        const diag = JSON.stringify({ mover: rig.mover.rect, neighbour: rig.neighbour.rect, windows: rig.windows.map((w) => w.rect) });
        assert.equal(rig.mover.monitor, 1, diag);
        assert.equal(rig.neighbour.monitor, 1, diag);
        // The boot capture tiles the roster onto the secondary work
        // area, so the seated natives are broker-derived: the seeded
        // gap is absorbed when the tiles fill the output exactly.
        assert.equal(rig.mover.rect.height, 1029, diag);
        assert.ok(rig.mover.rect.width > 0 && rig.neighbour.rect.width > 0, diag);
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
    __flushGlue();
    await flushMicrotasks();
    await park(rig);
}

type PendingCall = (typeof gjsFake.plannerCalls)[number];

function pendingCaptureCall(): PendingCall | undefined {
    return gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method === "DescribeWorld");
}

function bodyIngress(body: Record<string, unknown>): Ingress | undefined {
    const report = body["report"] as { gestureIngress?: Ingress } | undefined;
    return report?.gestureIngress;
}

// Forward one held planner call to the real broker, then deliver
// its reply into the adapter. The call stays in flight until
// delivery, exactly like a broker reply landing late in the shell.
async function forwardHeldCall(rig: Rig, call: PendingCall): Promise<Record<string, unknown>> {
    const replyText = await rig.transport.call(call.method, call.body);
    let parsed: Record<string, unknown> = {};
    try {
        parsed = JSON.parse(replyText) as Record<string, unknown>;
    } catch (error) {
        void error;
    }
    rig.replies.push({ method: call.method, reply: parsed });
    assert.equal(__completeNextPlannerCall(replyText, call.method), true);
    await flushMicrotasks();
    await flushMicrotasks();
    return parsed;
}

// One Mutter-order held step whose capture is left in flight:
// centre sample, frame +dx, position-changed, warp to the new
// centre, then the coalesced wake idle (which starts the capture
// run, or parks `capturePending` behind the in-flight one). A
// second step's own tick only coalesces the row; callers land a
// separate ordinary invalidation (restacked) when the held reply
// must land stale - no synthetic cursor, no pre-cooked reply.
async function heldStepInFlight(rig: Rig, dx = 10): Promise<PendingCall> {
    const before = cloneRect(rig.mover.rect);
    rig.pointerState.value = centreOf(before);
    rig.mover.rect = { ...before, x: before.x + dx };
    rig.mover.fire("position-changed", rig.mover as never);
    rig.pointerState.value = centreOf(rig.mover.rect);
    await flushMicrotasks();
    __flushGlue();
    await flushMicrotasks();
    await flushMicrotasks();
    const call = pendingCaptureCall();
    assert.ok(call, "held step produced no in-flight capture");
    return call;
}

// Begin a keyboard move on the mover (the observed focus, or
// drag admission refuses on focus mismatch) and walk parked
// centre-warp steps until a reply proves a preview: east
// warm-up first (no truthful preview while the lagged centre
// crosses the middle thirds), then diagonal into the bottom
// sibling's top band.
async function grabAndWalkToPreview(rig: Rig): Promise<Ingress | undefined> {
    const { mover, display } = rig;
    display.focus = mover;
    rig.pointerState.value = centreOf(mover.rect);
    display.fire("grab-op-begin", display as never, mover as never, 257 as never);
    __flushGlue();
    await park(rig);
    const grabIngress = lastIngress();
    assert.equal(grabIngress?.kind, "move");
    assert.equal(grabIngress?.modal, true);
    for (let step = 0; step < 26; step += 1) {
        await heldMoveStep(rig);
    }
    assert.ok(mover.rect.x + mover.rect.width > rig.neighbourStartRect.x, `mover overlaps neighbour after warm-up: ${JSON.stringify({ mover: mover.rect, neighbourStart: rig.neighbourStartRect })}`);
    let previewReply: Record<string, unknown> | undefined;
    for (let step = 0; step < 90 && previewReply === undefined; step += 1) {
        const before = cloneRect(mover.rect);
        const dy = before.y + before.height >= 1045 ? 0 : 10;
        rig.pointerState.value = centreOf(before);
        mover.rect = { ...before, x: before.x + 10, y: before.y + dy };
        mover.fire("position-changed", mover as never);
        rig.pointerState.value = centreOf(mover.rect);
        __flushGlue();
        await flushMicrotasks();
        await park(rig);
        const reply = lastCaptureReply(rig.replies);
        if (reply["dragPreview"] !== null && reply["dragPreview"] !== undefined) {
            previewReply = reply;
        }
    }
    assert.ok(previewReply !== undefined, `preview proven before the in-flight leg: ${JSON.stringify({ mover: mover.rect, windows: rig.windows.map((w) => w.rect), grab: grabIngress })}`);
    return grabIngress;
}

// Drive `count` stale rounds inside one capture run: the first
// step starts the run in flight; each bump while a reply is held
// makes it land stale (barrier continue spends the round) and
// the loop immediately offers the next round's body. The mover's
// own tick only coalesces its row; a restack landing during the
// flight is the ordinary invalidation that bumps the watermark.
// Returns the next round's in-flight call. No glue flush during
// bumps.
async function driveStaleRounds(rig: Rig, count: number): Promise<PendingCall> {
    const mover = rig.mover;
    let call = await heldStepInFlight(rig, 10);
    for (let i = 0; i < count; i += 1) {
        const before = cloneRect(mover.rect);
        rig.pointerState.value = centreOf(before);
        mover.rect = { ...before, x: before.x + 10 };
        mover.fire("position-changed", mover as never);
        rig.pointerState.value = centreOf(mover.rect);
        rig.display.fire("restacked");
        await flushMicrotasks();
        const staleReply = await forwardHeldCall(rig, call);
        assert.equal(staleReply["gestureSettled"], null, `stale round settles nothing (round ${i + 1}): ${JSON.stringify({ i, staleReply })}`);
        await flushMicrotasks();
        await flushMicrotasks();
        const next = pendingCaptureCall();
        assert.ok(next, `round ${i + 2} offered a body`);
        call = next;
    }
    return call;
}

// Ordinary (never-grabbed) step whose capture is left in flight:
// frame +10px wide, size-changed, warp to the new east edge, then
// the coalesced wake idle starts the capture run. Mirror of
// heldStepInFlight for the resize axis.
async function resizeStepInFlight(rig: Rig): Promise<PendingCall> {
    const before = cloneRect(rig.mover.rect);
    rig.mover.rect = { ...before, width: before.width + 10 };
    rig.mover.fire("size-changed", rig.mover as never);
    rig.pointerState.value = eastCentreOf(rig.mover.rect);
    await flushMicrotasks();
    __flushGlue();
    await flushMicrotasks();
    await flushMicrotasks();
    const call = pendingCaptureCall();
    assert.ok(call, "resize step produced no in-flight capture");
    return call;
}

// Ordinary-flight grab race: an ordinary tile capture is already
// in flight (its broker reply will carry a controlled frame back
// to the tile slot), then a grab begins on the mover and the
// grab's first motion lands before that reply is delivered. The
// grab-op-begin handler synchronously raises the native-
// invalidation floor (raiseInvalidFloor), so the old reply lands
// stale: the mover takes no frame setter from it (ordinary
// equality no longer masks this), its grabbed frame stays put,
// and the loop covers the stale round with a fresh capture under
// the barrier. The first motion itself only coalesces its
// tracker row; it does not bump the floor.
async function ordinaryFlightGrabRace(rig: Rig, kind: "move" | "resize"): Promise<void> {
    const { mover, display } = rig;
    const movesBefore = mover.moveCalls.length;
    const call = kind === "move" ? await heldStepInFlight(rig, 10) : await resizeStepInFlight(rig);
    const body = JSON.parse(call.body) as { report?: { gestureIngress?: Ingress; gesture?: boolean } };
    assert.equal(bodyIngress(JSON.parse(call.body) as Record<string, unknown>), undefined,
        `in-flight capture is ordinary (no gesture ingress): ${JSON.stringify(body.report)}`);
    assert.notEqual(body.report?.gesture, true, "in-flight capture carries no gesture barrier");
    const observedRect = cloneRect(mover.rect);

    // Grab begins, then the first grab motion (Mutter order).
    rig.pointerState.value = centreOf(mover.rect);
    display.fire("grab-op-begin", display as never, mover as never, (kind === "move" ? 257 : 769) as never);
    if (kind === "move") {
        const before = cloneRect(mover.rect);
        rig.pointerState.value = centreOf(before);
        mover.rect = { ...before, x: before.x + 10 };
        mover.fire("position-changed", mover as never);
        rig.pointerState.value = centreOf(mover.rect);
    } else {
        const before = cloneRect(mover.rect);
        mover.rect = { ...before, width: before.width + 10 };
        mover.fire("size-changed", mover as never);
        rig.pointerState.value = eastCentreOf(mover.rect);
    }
    await flushMicrotasks();
    const grabbedRect = cloneRect(mover.rect);
    assert.notDeepEqual(grabbedRect, observedRect, "first grab motion left the observed frame");

    // Deliver the old ordinary reply: it names a controlled tile
    // frame the grabbed window no longer sits at, so only the
    // stale floor (not any equality fence) can stop its setter.
    const reply = await forwardHeldCall(rig, call);
    const rows = reply["windows"] as Array<{ win: string; frame: [number, number, number, number] | null; frame_auth: string; frame_op: string }>;
    const row = rows.find((w) => w.win === String(mover.stableSequence));
    assert.ok(row, "old reply carries the mover row");
    assert.equal(row.frame_auth, "controlled", `old reply would write: ${JSON.stringify(row)}`);
    assert.equal(row.frame_op, "");
    assert.notDeepEqual(row.frame, [grabbedRect.x, grabbedRect.y, grabbedRect.width, grabbedRect.height],
        "old reply target differs from the grabbed frame");
    assert.equal(mover.moveCalls.length, movesBefore, "stale ordinary reply must not call move_resize_frame on the grabbed window");
    assert.deepEqual(cloneRect(mover.rect), grabbedRect, "stale ordinary reply must not move the grabbed window");

    // Covering capture: the stale round continues into a fresh
    // round whose snapshot is taken under the grab barrier.
    await flushMicrotasks();
    await flushMicrotasks();
    const covering = pendingCaptureCall();
    assert.ok(covering, "stale reply is covered by a fresh capture");
    const coveringBody = JSON.parse(covering.body) as { report?: { gestureIngress?: Ingress; gesture?: boolean } };
    assert.equal(coveringBody.report?.gesture === true || coveringBody.report?.gestureIngress !== undefined, true,
        `covering capture rides the grab barrier: ${JSON.stringify(coveringBody.report)}`);
    await forwardHeldCall(rig, covering);
    assert.equal(mover.moveCalls.length, movesBefore, "covering barrier reply must not call move_resize_frame");
    assert.deepEqual(cloneRect(mover.rect), grabbedRect, "covering barrier reply leaves the grabbed frame alone");
}

// The committed-terminal contract shared by the held-move legs:
// owned released row at the pre-Return cursor, broker-committed,
// terminal wire frames equal to the promptly actuated natives,
// mover not snapped home.
function assertCommittedTerminal(rig: Rig, t: Terminal, grabIngress: Ingress | undefined, pointerBeforeReturn: readonly number[], diag: string): void {
    assert.equal(t.ingress.phase, "released", diag);
    assert.equal(t.ingress.kind, "move", diag);
    assert.equal(t.ingress.esc, false, diag);
    assert.equal(t.ingress.modal, true, diag);
    assert.equal(t.ingress.id, grabIngress?.id, diag);
    assert.deepEqual(t.ingress.cursor, pointerBeforeReturn, `terminal cursor is the pre-Return warped centre: ${diag}`);
    assert.equal(t.settled.committed, true, diag);
    const rows = t.reply["windows"] as Array<{ win: string; frame: [number, number, number, number] | null }>;
    for (const w of rig.windows) {
        const expected: [number, number, number, number] = [w.rect.x, w.rect.y, w.rect.width, w.rect.height];
        assert.deepEqual(rows.find((row) => row.win === String(w.stableSequence))?.frame, expected, `terminal row frame for win${w.stableSequence}: ${diag}`);
    }
    assert.notDeepEqual(cloneRect(rig.mover.rect), rig.startRect, `mover did not snap home: ${diag}`);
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

    it("held Alt+F7 Return commits a three-tile overlap while a stale updated capture is in flight", async () => {
        const rig = await bootRig(true);
        try {
            const { mover } = rig;
            const grabIngress = await grabAndWalkToPreview(rig);

            // Last updated capture in flight: one discrete step
            // starts a capture; a second step parks behind it,
            // and a restack landing during the flight bumps the
            // native invalidation watermark through the ordinary
            // signal handler, so the in-flight updated reply
            // lands stale (the mover's own tick alone no longer
            // bumps it).
            const inflight = await heldStepInFlight(rig, 10);
            // The in-flight capture must carry the held `updated`
            // row (before Return replaced it), and a visible
            // preview must already be proven by then.
            const inflightBody = JSON.parse(inflight.body) as Record<string, unknown>;
            const inflightIngress = bodyIngress(inflightBody);
            assert.equal(inflightIngress?.phase, "updated", `in-flight row is updated: ${JSON.stringify(inflightIngress)}`);
            assert.equal(inflightIngress?.id, grabIngress?.id);
            const staleStep = await heldStepInFlight(rig, 10);
            assert.equal(staleStep, inflight, "second step parks behind the in-flight capture");
            rig.display.fire("restacked");
            const moverBeforeReturn = cloneRect(mover.rect);
            const pointerBeforeReturn = [...rig.pointerState.value] as [number, number];

            // The terminal replaces the queued update, and its idle
            // runs while the older (now stale) capture is still in flight.
            endGrab(rig, 0xff0d, null, "move");
            const inflightReply = await forwardHeldCall(rig, inflight);
            assert.equal(inflightReply["gestureSettled"], null, "the older update settles nothing");
            assert.deepEqual(cloneRect(mover.rect), moverBeforeReturn, "the stale reply does not move the window");
            const t = await drainToTerminal(rig);
            assertCommittedTerminal(rig, t, grabIngress, pointerBeforeReturn, JSON.stringify({ ingress: t.ingress, settled: t.settled }));
        } finally {
            await teardownRig(rig);
        }
    });

    it("held Alt+F7 Return at the 32-round capture cap still commissions the terminal", async () => {
        const rig = await bootRig(true);
        try {
            const { mover } = rig;
            const grabIngress = await grabAndWalkToPreview(rig);

            // Spend 31 rounds stale inside one capture run, so
            // the next body in flight is round 32.
            const repliesBefore = rig.replies.length;
            const round32 = await driveStaleRounds(rig, 31);
            assert.equal(rig.replies.length, repliesBefore + 31, "31 stale barrier replies spent");
            const round32Ingress = bodyIngress(JSON.parse(round32.body) as Record<string, unknown>);
            assert.equal(round32Ingress?.phase, "updated", `round 32 carries updated: ${JSON.stringify(round32Ingress)}`);
            assert.equal(round32Ingress?.id, grabIngress?.id);
            const moverBeforeReturn = cloneRect(mover.rect);
            const pointerBeforeReturn = [...rig.pointerState.value] as [number, number];

            // Return replaces the in-flight round-32 handle in the
            // tracker queue. endGrab flushes the wake idle BEFORE
            // the round-32 reply is delivered (capturePending is
            // set behind the in-flight run), and Return alone does
            // not bump the native watermark, so the round-32 reply
            // lands fresh.
            endGrab(rig, 0xff0d, null, "move");
            const lastReply = await forwardHeldCall(rig, round32);
            assert.equal(lastReply["gestureSettled"], null, "round 32 still carries the update, not the terminal");
            assert.deepEqual(cloneRect(mover.rect), moverBeforeReturn, "round 32 does not move the window");

            // The queued Return must reach the broker without another native event.
            const t = await drainToTerminal(rig);
            assertCommittedTerminal(rig, t, grabIngress, pointerBeforeReturn, JSON.stringify({ ingress: t.ingress, settled: t.settled }));
        } finally {
            await teardownRig(rig);
        }
    });

    it("replays the pending capture once at the cap without a terminal head", async () => {
        const rig = await bootRig(true);
        try {
            const { mover } = rig;
            const grabIngress = await grabAndWalkToPreview(rig);
            const repliesBefore = rig.replies.length;
            const round32 = await driveStaleRounds(rig, 31);
            assert.equal(rig.replies.length, repliesBefore + 31, "31 stale barrier replies spent");
            const round32Ingress = bodyIngress(JSON.parse(round32.body) as Record<string, unknown>);
            assert.equal(round32Ingress?.phase, "updated", `round 32 carries updated: ${JSON.stringify(round32Ingress)}`);
            assert.equal(round32Ingress?.id, grabIngress?.id);

            // Resolve round 32 fresh without a new event or Return.
            // The pending ticket carries over from the stale rounds
            // and buys one replay, not another chain of captures.
            const capturesBefore = gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length;
            await forwardHeldCall(rig, round32);
            assert.equal(rig.replies.length - repliesBefore, 32, "round 32 spent the run");
            const replay = pendingCaptureCall();
            assert.ok(replay, "pending ticket replays past the cap");
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length, capturesBefore + 1);
            const replayReply = await forwardHeldCall(rig, replay);
            assert.equal(replayReply["ready"], true);
            assert.equal(pendingCaptureCall(), undefined, "replay leaves no capture in flight");
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length, capturesBefore + 1);

            // Clean finish: Escape cancels the still-held grab.
            endGrab(rig, 0xff1b, rig.startRect, "move");
            const t = await drainToTerminal(rig);
            const endDiag = JSON.stringify({ ingress: t.ingress, settled: t.settled, mover: mover.rect });
            assert.equal(t.ingress.phase, "cancelled", endDiag);
            assert.equal(t.settled.committed, false, endDiag);
        } finally {
            await teardownRig(rig);
        }
    });

    it("grab move during an ordinary flight: old reply writes nothing, fresh capture covers", async () => {
        const rig = await bootRig();
        try {
            await ordinaryFlightGrabRace(rig, "move");
            endGrab(rig, 0xff1b, rig.startRect, "move");
            const t = await drainToTerminal(rig);
            assert.equal(t.ingress.phase, "cancelled");
            assert.equal(t.ingress.esc, true);
            assert.deepEqual(cloneRect(rig.mover.rect), rig.startRect);
        } finally {
            await teardownRig(rig);
        }
    });

    it("grab resize during an ordinary flight: old reply writes nothing, fresh capture covers", async () => {
        const rig = await bootRig();
        try {
            await ordinaryFlightGrabRace(rig, "resize");
            endGrab(rig, 0xff1b, rig.startRect, "resize");
            const t = await drainToTerminal(rig);
            assert.equal(t.ingress.phase, "cancelled");
            assert.equal(t.ingress.esc, true);
            assert.deepEqual(cloneRect(rig.mover.rect), rig.startRect);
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
