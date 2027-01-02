// Stage 4b-2 owned send settlement through the real
// extension/capture loop (bootOwnedParked, fake planner replies):
// same-output already-at-target receipts, cross-output modal
// family moves with at-most-once fencing (throwing and refused
// moves never repeat), hidden targets, grab/overview/stale
// deferral, post-retirement follow focus, and capture-count
// quiescence to a steady state.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WindowLike, WorkspaceLike } from "gi://Meta";
import type { WorldReply } from "../../ts/world-client/src/index";
import OmnitilerExtension from "../src/extension";
import type { RuntimeState } from "../src/runtime-state";
import { __flushGlue } from "./gjs/GLib";
import { __fireOverview, __resetMain, __setPagerSurfacePresent, layoutManager, overview, panel } from "./gjs/main";
import { gjsFake } from "./gjs/state";
import { FakeDisplay, FakeManager, FakeWindow } from "./support/shell-fakes";
import {
    acceptCapture,
    bindShortcutLane,
    bootOwnedParked,
    cleanGlobal,
    flushMicrotasks,
    installFakeGlobal,
    pendingPlannerBody,
    pressToggleWorkspaceTiling,
    shortcutSettings,
} from "./support/shell-harness";

function visRow(
    win: string,
    out: string,
    ws: string,
    shown: boolean,
    frame: [number, number, number, number] | null,
): WorldReply["windows"][number] {
    return {
        win, out, ws, alloc: null, frame,
        frame_auth: frame !== null ? "controlled" : "untouched",
        frame_hold: "", member_auth: "controlled", member_hold: "",
        frame_op: "", floating: false, float_origin: "", cmdSeq: null,
        visibility: { shown, rev: "1", fallback: false },
        visibility_auth: "controlled", visibility_hold: "", state: [],
    };
}

interface Rig {
    ext: OmnitilerExtension;
    scope: Record<string, unknown>;
    display: FakeDisplay;
    winP: FakeWindow;
    winD: FakeWindow;
    winSolo: FakeWindow;
    state: RuntimeState;
    order: string[];
    outA: string;
    outB: string;
    obsSeq: number;
}

const WS_A = "ws-a";
const WS_A2 = "ws-a2";
const WS_B = "ws-b";
const WS_B2 = "ws-b2";
const CROSS_FRAME: [number, number, number, number] = [1930, 10, 300, 300];

function hasPendingCapture(): boolean {
    return gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed);
}

function captureCount(): number {
    return gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length;
}

async function setup(monitors: 1 | 2, opts?: { readonly pager?: boolean }): Promise<Rig> {
    gjsFake.reset();
    __resetMain();
    if (opts?.pager === true) {
        __setPagerSurfacePresent(true);
    }
    layoutManager.monitors = monitors === 2 ? [{}, {}] : [{}];
    gjsFake.settings = shortcutSettings();
    const manager = new FakeManager(1);
    const ws0 = manager.workspaces[0] as WorkspaceLike;
    const winP = new FakeWindow(71, "App", { x: 0, y: 0, width: 800, height: 600 }, ws0);
    const winD = new FakeWindow(72, "App", { x: 810, y: 0, width: 400, height: 300 }, ws0);
    winD.windowType = 4;
    winD.transientForWin = winP as unknown as WindowLike;
    const winSolo = new FakeWindow(73, "App", { x: monitors === 2 ? 1920 : 1220, y: 0, width: 800, height: 600 }, ws0);
    winSolo.monitor = monitors === 2 ? 1 : 0;
    const display = new FakeDisplay(manager, [winP, winD, winSolo], winSolo);
    if (monitors === 2) {
        display.monitorGeometries = [
            { x: 0, y: 0, width: 1920, height: 1080 },
            { x: 1920, y: 0, width: 1920, height: 1080 },
        ];
    }
    const scope = installFakeGlobal(display, manager);
    scope.get_pointer = (): [number, number] => [100, 100];
    const ext = new OmnitilerExtension();
    await bootOwnedParked(ext);
    const state = (ext as unknown as { _state: RuntimeState })._state;
    assert.equal(state.visibilityArmed, true);
    const order: string[] = [];
    const wrap = (win: FakeWindow, method: "inhibit_mapped" | "uninhibit_mapped" | "activate" | "move_resize_frame" | "move_to_monitor"): void => {
        const original = (win[method] as (...args: never[]) => void).bind(win);
        const label = `${method === "move_resize_frame" ? "frame" : method === "move_to_monitor" ? "move-monitor" : method === "inhibit_mapped" ? "inhibit" : method === "uninhibit_mapped" ? "uninhibit" : "activate"}:${win.stableSequence}`;
        (win as unknown as Record<string, unknown>)[method] = (...args: never[]): void => {
            order.push(label);
            original(...args);
        };
    };
    for (const win of [winP, winD, winSolo]) {
        wrap(win, "move_resize_frame");
        wrap(win, "move_to_monitor");
        wrap(win, "activate");
    }
    wrap(winP, "inhibit_mapped");
    wrap(winD, "inhibit_mapped");
    return { ext, scope, display, winP, winD, winSolo, state, order, outA: "", outB: "", obsSeq: 1000 };
}

function nextObs(rig: Rig): string {
    rig.obsSeq += 1;
    return String(rig.obsSeq);
}

function scopeFromPending(rig: Rig): void {
    const inFlight = pendingPlannerBody("DescribeWorld");
    const report = inFlight.report as { windows?: Array<{ win?: string; out?: string }> };
    const rowA = report.windows?.find((entry) => entry.win === "71");
    const rowB = report.windows?.find((entry) => entry.win === "73");
    assert.ok(rowA?.out !== undefined, "pending report carries win71 output");
    rig.outA = rowA.out as string;
    rig.outB = rowB?.out ?? rig.outA;
}

async function trigger(rig: Rig): Promise<void> {
    rig.display.fire("notify::focus-window");
    for (let attempt = 0; attempt < 12 && !hasPendingCapture(); attempt += 1) {
        await flushMicrotasks();
        __flushGlue();
        if (!hasPendingCapture()) {
            rig.display.fire("notify::focus-window");
        }
    }
    await flushMicrotasks();
    scopeFromPending(rig);
}

function workspacesOf(rig: Rig): WorldReply["workspaces"] {
    const rows: WorldReply["workspaces"] = [
        { id: WS_A, out: rig.outA, bind: "", scope: { kind: "output", out: rig.outA }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
        { id: WS_A2, out: rig.outA, bind: "", scope: { kind: "output", out: rig.outA }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
    ];
    if (rig.outB !== rig.outA) {
        rows.push({ id: WS_B, out: rig.outB, bind: "", scope: { kind: "output", out: rig.outB }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false });
    }
    return rows;
}

function outputsOf(rig: Rig): WorldReply["outputs"] {
    const rows: WorldReply["outputs"] = [{ out: rig.outA, view: WS_A, mode: "tiled", hold: "" }];
    if (rig.outB !== rig.outA) {
        rows.push({ out: rig.outB, view: WS_B, mode: "tiled", hold: "" });
    }
    return rows;
}

function liveFrame(win: FakeWindow): [number, number, number, number] {
    const rect = win.get_frame_rect();
    return [rect.x, rect.y, rect.width, rect.height];
}

// Steady-state reply: every window at its current home/ledger
// state, frames at live geometry, no transfers.
function settleReply(rig: Rig, extra: Partial<WorldReply> = {}): Partial<WorldReply> {
    const onB = rig.winP.monitor === 1;
    const home = onB ? { out: rig.outB, ws: WS_B } : { out: rig.outA, ws: WS_A };
    const hidden = rig.state.visibility?.isLedgered(rig.winP as unknown as WindowLike) === true;
    return {
        windows: [
            visRow("71", home.out, home.ws, !hidden, liveFrame(rig.winP)),
            visRow("72", home.out, home.ws, !hidden, liveFrame(rig.winD)),
            visRow("73", rig.outB, WS_B, true, liveFrame(rig.winSolo)),
        ],
        workspaces: workspacesOf(rig),
        outputs: outputsOf(rig),
        obs: nextObs(rig),
        ...extra,
    };
}

async function answerBaseline(rig: Rig): Promise<void> {
    await trigger(rig);
    await acceptCapture(settleReply(rig));
    rig.display.modelShowPass();
    await flushMicrotasks();
}

function crossReply(rig: Rig, op: string, extra: Partial<WorldReply> = {}): Partial<WorldReply> {
    return {
        windows: [
            visRow("71", rig.outB, WS_B, true, CROSS_FRAME),
            visRow("72", rig.outB, WS_B, true, null),
            visRow("73", rig.outB, WS_B, true, liveFrame(rig.winSolo)),
        ],
        workspaces: workspacesOf(rig),
        outputs: outputsOf(rig),
        obs: nextObs(rig),
        transfers: [{
            op, kind: "window", win: "71", out: rig.outB, ws: WS_B,
            follow: false, held: false, cmdSeq: null, parent: null,
        }],
        ...extra,
    };
}

// The envelope core actually emits for a same-output follow send
// (real-broker probe): target at the destination, the mover as
// the sole frozen member at its destination scope, no views, the
// source scope departing.
function sameFollowRequest(rig: Rig, op: string): NonNullable<WorldReply["focusRequest"]> {
    const obs = String(rig.obsSeq);
    return {
        kind: "window", id: "focus-send", target: "71", rev: obs, cause: "explicit-command" as const, out: rig.outA, ws: WS_A2, cmdSeq: "7",
        afterShown: {
            op, obs,
            members: [{ win: "71", out: rig.outA, ws: WS_A2 }],
            views: [],
            selected: [{ out: rig.outA, ws: WS_A2 }],
            departing: [{ out: rig.outA, ws: WS_A }],
        },
    };
}

// Answer the capture that must already be pending (a member-only
// or applied continuation), then let any phase 2 land.
async function answerPending(rig: Rig, reply: Partial<WorldReply>): Promise<void> {
    __flushGlue();
    await flushMicrotasks();
    assert.ok(hasPendingCapture(), "a follow-up capture is owed");
    scopeFromPending(rig);
    await acceptCapture(reply);
    rig.display.modelShowPass();
    __flushGlue();
    await flushMicrotasks();
}

async function assertQuiescent(rig: Rig, before: number): Promise<void> {
    __flushGlue();
    await flushMicrotasks();
    rig.display.modelShowPass();
    __flushGlue();
    await flushMicrotasks();
    assert.equal(hasPendingCapture(), false, "no capture owed at quiescence");
    assert.equal(captureCount(), before, "capture count stable at quiescence");
}

describe("owned send settlement", () => {
    it("same-output send: one already-at-target receipt, then quiescence", async () => {
        const rig = await setup(1);
        try {
            await answerBaseline(rig);
            const before = captureCount();
            await trigger(rig);
            await acceptCapture({
                windows: [
                    visRow("71", rig.outA, WS_A2, true, liveFrame(rig.winP)),
                    visRow("72", rig.outA, WS_A2, true, liveFrame(rig.winD)),
                    visRow("73", rig.outA, WS_A, true, liveFrame(rig.winSolo)),
                ],
                workspaces: workspacesOf(rig),
                outputs: outputsOf(rig),
                obs: nextObs(rig),
                transfers: [{
                    op: "op-send-1", kind: "window", win: "71", out: rig.outA, ws: WS_A2,
                    follow: false, held: false, cmdSeq: null, parent: null,
                }],
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [], "same-output send makes no monitor call");
            assert.deepEqual(rig.winD.monitorCalls, []);
            assert.equal(rig.state.retained.members.length, 1, "exactly one member receipt");
            const receipt = rig.state.retained.members[0] as { disposition: { kind: string }; pre: unknown; post: unknown };
            assert.deepEqual(receipt.disposition, { kind: "already-at-target" });
            assert.deepEqual(receipt.pre, { kind: "logical", out: rig.outA, ws: WS_A2 });
            assert.deepEqual(receipt.post, { kind: "logical", out: rig.outA, ws: WS_A2 });
            await answerPending(rig, settleReply(rig));
            assert.equal(rig.state.retained.members.length, 0, "receipt retired on consumption");
            await assertQuiescent(rig, before + 2);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("cross-output send: family moves once, arrival frame writes, flight retires", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            const before = captureCount();
            await trigger(rig);
            await acceptCapture(crossReply(rig, "op-send-2"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [1]);
            assert.deepEqual(rig.winD.monitorCalls, [1], "modal child moves with its app");
            assert.deepEqual(rig.winSolo.monitorCalls, [], "unrelated window untouched");
            assert.deepEqual(rig.winP.moveCalls, [[false, CROSS_FRAME[0], CROSS_FRAME[1], CROSS_FRAME[2], CROSS_FRAME[3]]], "arrival frame written once");
            const moveAt = rig.order.indexOf("move-monitor:71");
            const frameAt = rig.order.indexOf("frame:71");
            assert.ok(moveAt >= 0 && frameAt > moveAt, `frame writes after the move: ${rig.order.join(",")}`);
            assert.equal(rig.state.retained.members.length, 1);
            const receipt = rig.state.retained.members[0] as { disposition: { kind: string; setter?: string }; pre: unknown; post: unknown };
            assert.deepEqual(receipt.disposition, { kind: "called", setter: "accepted" });
            assert.deepEqual(receipt.pre, { kind: "logical", out: rig.outA, ws: WS_A });
            assert.deepEqual(receipt.post, { kind: "logical", out: rig.outB, ws: WS_B });
            await answerPending(rig, settleReply(rig));
            assert.equal(rig.state.retained.members.length, 0);
            assert.deepEqual(rig.winP.monitorCalls, [1], "no repeated move after retirement");
            assert.deepEqual(rig.winD.monitorCalls, [1]);
            await assertQuiescent(rig, before + 2);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("cross-output send with lagging monitor readback still writes the arrival frame", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            const before = captureCount();
            // Wayland lag (seen live): the setter is accepted but
            // the live monitor readback still reads the source
            // monitor through this apply. The arrival frame must
            // still write after the move; without it the move
            // alone never lands for native Wayland clients.
            rig.winP.move_to_monitor = (monitor: number): void => {
                rig.winP.monitorCalls.push(monitor);
            };
            rig.winD.move_to_monitor = (monitor: number): void => {
                rig.winD.monitorCalls.push(monitor);
            };
            await trigger(rig);
            await acceptCapture(crossReply(rig, "op-send-lag"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [1]);
            assert.deepEqual(rig.winD.monitorCalls, [1], "modal child moves with its app");
            assert.deepEqual(rig.winP.moveCalls, [[false, CROSS_FRAME[0], CROSS_FRAME[1], CROSS_FRAME[2], CROSS_FRAME[3]]], "arrival frame written despite lagging readback");
            const receipt = rig.state.retained.members[0] as { disposition: { kind: string; setter?: string }; post: unknown } | undefined;
            assert.deepEqual(receipt?.disposition, { kind: "called", setter: "accepted" });
            assert.deepEqual(receipt?.post, { kind: "logical", out: rig.outA, ws: WS_A }, "honest lagging post readback");
            // The move lands asynchronously; observation settles.
            rig.winP.monitor = 1;
            rig.winD.monitor = 1;
            await answerPending(rig, settleReply(rig));
            assert.equal(rig.state.retained.members.length, 0);
            await assertQuiescent(rig, before + 2);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("lagging readback with a throwing later family member still writes the accepted arrival frame", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            // Root move accepted but readback lags; the modal
            // child's move then throws and stops the loop. The
            // root's own accepted move still earns its arrival
            // frame; the receipt stays honest about the throw.
            rig.winP.move_to_monitor = (monitor: number): void => {
                rig.winP.monitorCalls.push(monitor);
            };
            rig.winD.move_to_monitor = (monitor: number): void => {
                rig.winD.monitorCalls.push(monitor);
                throw new Error("child monitor move exploded");
            };
            await trigger(rig);
            await acceptCapture(crossReply(rig, "op-send-lag-throw"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [1]);
            assert.deepEqual(rig.winD.monitorCalls, [1], "child attempted after the root");
            assert.deepEqual(rig.winP.moveCalls, [[false, CROSS_FRAME[0], CROSS_FRAME[1], CROSS_FRAME[2], CROSS_FRAME[3]]], "arrival frame written on the root's accepted move despite the later throw");
            const receipt = rig.state.retained.members[0] as { disposition: { kind: string; setter?: string }; post: unknown } | undefined;
            assert.deepEqual(receipt?.disposition, { kind: "called", setter: "threw" });
            assert.deepEqual(receipt?.post, { kind: "logical", out: rig.outA, ws: WS_A }, "honest lagging post readback");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("a throwing move is never repeated on redelivery", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            let attempts = 0;
            const original = rig.winP.move_to_monitor.bind(rig.winP);
            rig.winP.move_to_monitor = (): void => {
                attempts += 1;
                throw new Error("monitor move exploded");
            };
            await trigger(rig);
            await acceptCapture(crossReply(rig, "op-send-3"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(attempts, 1, "one attempted move");
            assert.equal(rig.winP.monitor, 0, "throwing move did not land");
            const receipt = rig.state.retained.members[0] as { disposition: { kind: string; setter?: string } } | undefined;
            assert.deepEqual(receipt?.disposition, { kind: "called", setter: "threw" });
            // Core redelivers the unheld flight: the spend fence
            // must stop any repeat.
            await answerPending(rig, crossReply(rig, "op-send-3"));
            assert.equal(attempts, 1, "throwing move never repeats");
            assert.deepEqual(rig.winD.monitorCalls, [], "root throw stops the family loop: nobody further moves");
            rig.winP.move_to_monitor = original;
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("an absent setter holds the send unspent (no refused receipt), then converges", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            const original = rig.winP.move_to_monitor;
            (rig.winP as unknown as Record<string, unknown>)["move_to_monitor"] = undefined;
            await trigger(rig);
            await acceptCapture(crossReply(rig, "op-send-4"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.winP.monitor, 0);
            assert.deepEqual(rig.winD.monitorCalls, [], "preflight holds before any member moves");
            assert.equal(rig.state.retained.members.length, 0, "no refused receipt is spent for a provable no-call");
            // Redelivery holds again, still unspent: the flight is
            // not latched held core-side by a refusal without a
            // readable preimage.
            await trigger(rig);
            await acceptCapture(crossReply(rig, "op-send-4"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.state.retained.members.length, 0);
            assert.deepEqual(rig.winP.monitorCalls, []);
            assert.deepEqual(rig.winD.monitorCalls, []);
            // Once the setter exists the same send executes.
            (rig.winP as unknown as Record<string, unknown>)["move_to_monitor"] = original;
            await trigger(rig);
            await acceptCapture(crossReply(rig, "op-send-4"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [1]);
            assert.deepEqual(rig.winD.monitorCalls, [1]);
            assert.equal(rig.state.retained.members.length, 1);
            await answerPending(rig, settleReply(rig));
            assert.equal(rig.state.retained.members.length, 0);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("a newly-fullscreen family member holds the whole send unspent, then converges", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            await trigger(rig);
            // The capture is already serialized (child observed
            // non-fullscreen); flip the live read before applying.
            rig.winD.fullscreen = true;
            await acceptCapture(crossReply(rig, "op-send-4b"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [], "fullscreen member holds the root too (preflight)");
            assert.deepEqual(rig.winD.monitorCalls, []);
            assert.equal(rig.state.retained.members.length, 0, "no receipt spent");
            rig.winD.fullscreen = false;
            await trigger(rig);
            await acceptCapture(crossReply(rig, "op-send-4b"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [1], "converges once the member leaves fullscreen");
            assert.deepEqual(rig.winD.monitorCalls, [1]);
            assert.equal(rig.state.retained.members.length, 1);
            await answerPending(rig, settleReply(rig));
            assert.equal(rig.state.retained.members.length, 0);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("an already-at-target member needs no observed fact or setter", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            await trigger(rig);
            // A modal child admitted to the session after the
            // capture snapshot was serialized (no observed fact),
            // already sitting on the target monitor. It needs no
            // move, so it must not hold the root's send; without
            // the waiver the preflight holds forever.
            const lateChild = new FakeWindow(74, "App", { x: 0, y: 0, width: 200, height: 150 }, rig.winP.workspace);
            lateChild.windowType = 4;
            lateChild.transientForWin = rig.winP;
            lateChild.monitor = 1;
            rig.display.addWindow(lateChild);
            await acceptCapture(crossReply(rig, "op-send-late"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.order, ["move-monitor:71", "move-monitor:72", "frame:71"], "root and observed child move; the at-target late child is skipped");
            assert.deepEqual(lateChild.monitorCalls, [], "no move spent on the member already at target");
            assert.equal(rig.state.retained.members.length, 1);
            await answerPending(rig, settleReply(rig));
            assert.equal(rig.state.retained.members.length, 0, "the flight settles normally");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("a cross send with no previous reply home still executes and settles (null preimage)", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            // Simulate first admission in the sending reply (and,
            // by the same code path, an external drag since the
            // last applied reply): no readable logical preimage.
            rig.state.replyHomes.clear();
            await trigger(rig);
            await acceptCapture(crossReply(rig, "op-send-4c"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [1], "accepted move needs no preimage");
            assert.deepEqual(rig.winD.monitorCalls, [1]);
            assert.equal(rig.state.retained.members.length, 1);
            const receipt = rig.state.retained.members[0] as { disposition: { kind: string; setter?: string }; pre: unknown; post: unknown };
            assert.deepEqual(receipt.disposition, { kind: "called", setter: "accepted" });
            assert.equal(receipt.pre, null);
            assert.deepEqual(receipt.post, { kind: "logical", out: rig.outB, ws: WS_B });
            await answerPending(rig, settleReply(rig));
            assert.equal(rig.state.retained.members.length, 0);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("send to a hidden workspace ends ledger-hidden, frame before inhibit, no repeat", async () => {
        const rig = await setup(1);
        try {
            await answerBaseline(rig);
            const before = captureCount();
            rig.order.length = 0;
            await trigger(rig);
            await acceptCapture({
                windows: [
                    visRow("71", rig.outA, WS_A2, false, [10, 10, 800, 600]),
                    visRow("72", rig.outA, WS_A2, false, null),
                    visRow("73", rig.outA, WS_A, true, liveFrame(rig.winSolo)),
                ],
                workspaces: workspacesOf(rig),
                outputs: outputsOf(rig),
                obs: nextObs(rig),
                transfers: [{
                    op: "op-send-5", kind: "window", win: "71", out: rig.outA, ws: WS_A2,
                    follow: false, held: false, cmdSeq: null, parent: null,
                }],
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.state.visibility?.isLedgered(rig.winP as unknown as WindowLike), true, "ends hidden in the ledger");
            assert.equal(rig.winP.mappedInhibitCount, 1);
            assert.equal(rig.winD.mappedInhibitCount, 1);
            const frameAt = rig.order.indexOf("frame:71");
            const inhibitAt = rig.order.indexOf("inhibit:71");
            assert.ok(inhibitAt >= 0, `departing family inhibited: ${rig.order.join(",")}`);
            assert.ok(frameAt >= 0 && frameAt < inhibitAt, "same-output frame writes before the inhibit (no shown flash)");
            assert.ok(rig.order.indexOf("inhibit:72") > inhibitAt, "parent inhibited before modal");
            assert.equal(rig.state.retained.members.length, 1);
            assert.deepEqual(
                (rig.state.retained.members[0] as { disposition: { kind: string } }).disposition,
                { kind: "already-at-target" },
            );
            await answerPending(rig, settleReply(rig));
            assert.equal(rig.winP.mappedInhibitCount, 1, "no repeated hide at quiescence");
            assert.equal(rig.winD.mappedInhibitCount, 1);
            assert.equal(rig.state.retained.members.length, 0);
            await assertQuiescent(rig, before + 2);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("cross-output send to a hidden workspace: inhibit before the move, no frame while hidden, frame on show", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            // Pin the output ids now: once the mover lands, later
            // pending reports home it on the destination, so the
            // rig's scopeFromPending can no longer tell them apart.
            const outA = rig.outA;
            const outB = rig.outB;
            const hiddenWorkspaces = (): WorldReply["workspaces"] => [
                { id: WS_A, out: outA, bind: "", scope: { kind: "output", out: outA }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: WS_A2, out: outA, bind: "", scope: { kind: "output", out: outA }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: WS_B, out: outB, bind: "", scope: { kind: "output", out: outB }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: WS_B2, out: outB, bind: "", scope: { kind: "output", out: outB }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
            ];
            const hiddenOutputs = (): WorldReply["outputs"] => [
                { out: outA, view: WS_A, mode: "tiled", hold: "" },
                { out: outB, view: WS_B, mode: "tiled", hold: "" },
            ];
            rig.order.length = 0;
            await trigger(rig);
            await acceptCapture({
                windows: [
                    visRow("71", outB, WS_B2, false, CROSS_FRAME),
                    visRow("72", outB, WS_B2, false, null),
                    visRow("73", outB, WS_B, true, liveFrame(rig.winSolo)),
                ],
                workspaces: hiddenWorkspaces(),
                outputs: hiddenOutputs(),
                obs: nextObs(rig),
                transfers: [{
                    op: "op-send-hidden-x", kind: "window", win: "71", out: outB, ws: WS_B2,
                    follow: false, held: false, cmdSeq: null, parent: null,
                }],
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            // Real order (cross-output): the phased block inhibits
            // the departing family before the member lane runs, so
            // the monitor move lands while ledger-hidden and the
            // arrival frame is skipped (ledger veto), unlike the
            // same-output lane above whose frame precedes the hide.
            assert.deepEqual(rig.order, ["inhibit:71", "inhibit:72", "move-monitor:71", "move-monitor:72"], `inhibit parent-first, then one family move: ${rig.order.join(",")}`);
            assert.equal(rig.order.indexOf("frame:71"), -1, "no frame write while hidden");
            assert.deepEqual(rig.winP.moveCalls, [], "no frame call while hidden");
            assert.equal(rig.state.visibility?.isLedgered(rig.winP as unknown as WindowLike), true, "ends ledger-hidden at the destination");
            assert.equal(rig.winP.mappedInhibitCount, 1);
            assert.equal(rig.winD.mappedInhibitCount, 1);
            assert.equal(rig.state.retained.members.length, 1, "exactly one receipt");
            const receipt = rig.state.retained.members[0] as { disposition: { kind: string; setter?: string }; pre: unknown; post: unknown };
            assert.deepEqual(receipt.disposition, { kind: "called", setter: "accepted" });
            assert.deepEqual(receipt.pre, { kind: "logical", out: outA, ws: WS_A });
            assert.deepEqual(receipt.post, { kind: "logical", out: outB, ws: WS_B2 });
// Settle reply: still hidden at the destination, the
            // receipt retires and nothing repeats.
            await answerPending(rig, {
                windows: [
                    visRow("71", outB, WS_B2, false, CROSS_FRAME),
                    visRow("72", outB, WS_B2, false, null),
                    visRow("73", outB, WS_B, true, liveFrame(rig.winSolo)),
                ],
                workspaces: hiddenWorkspaces(),
                outputs: hiddenOutputs(),
                obs: nextObs(rig),
            });
            assert.equal(rig.state.retained.members.length, 0);
            assert.deepEqual(rig.winP.monitorCalls, [1], "no repeated move at quiescence");
            assert.equal(rig.order.indexOf("frame:71"), -1, "still no frame while hidden");
            // The destination workspace is shown later (view
            // switch): phase 1 uninhibits, phase 2 writes the
            // deferred destination frame exactly once.
            await trigger(rig);
            await acceptCapture({
                windows: [
                    visRow("71", outB, WS_B2, true, CROSS_FRAME),
                    visRow("72", outB, WS_B2, true, null),
                    visRow("73", outB, WS_B, true, liveFrame(rig.winSolo)),
                ],
                workspaces: hiddenWorkspaces(),
                outputs: [
                    { out: outA, view: WS_A, mode: "tiled", hold: "" },
                    { out: outB, view: WS_B2, mode: "tiled", hold: "" },
                ],
                obs: nextObs(rig),
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.state.visibility?.isLedgered(rig.winP as unknown as WindowLike), false, "shown on the later view switch");
            assert.equal(rig.winP.mappedInhibitCount, 0);
            assert.deepEqual(rig.winP.moveCalls, [[false, CROSS_FRAME[0], CROSS_FRAME[1], CROSS_FRAME[2], CROSS_FRAME[3]]], "deferred destination frame written once on show");
            assert.ok(rig.order.indexOf("frame:71") > rig.order.indexOf("move-monitor:71"), "frame follows the move, on show");
            assert.deepEqual(rig.winP.monitorCalls, [1], "the show makes no monitor move");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("a grab defers the cross-output move, then convergence", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            rig.state.grabWindow = rig.winP as unknown as WindowLike;
            await trigger(rig);
            await acceptCapture(crossReply(rig, "op-send-6"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [], "no move under a grab");
            assert.deepEqual(rig.winD.monitorCalls, []);
            assert.equal(rig.state.retained.members.length, 0, "no receipt spent under a grab");
            rig.state.grabWindow = null;
            await trigger(rig);
            await acceptCapture(crossReply(rig, "op-send-6"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [1], "converges once the grab ends");
            assert.deepEqual(rig.winD.monitorCalls, [1]);
            assert.equal(rig.state.retained.members.length, 1);
            await answerPending(rig, settleReply(rig));
            assert.equal(rig.state.retained.members.length, 0);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("a visible overview defers the move, then convergence on overview-hidden", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            overview.visible = true;
            await trigger(rig);
            await acceptCapture(crossReply(rig, "op-send-7"));
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [], "no move under the overview");
            assert.equal(rig.state.retained.members.length, 0);
            overview.visible = false;
            __fireOverview("hidden");
            await flushMicrotasks();
            assert.ok(hasPendingCapture(), "overview-hidden re-captures directly");
            scopeFromPending(rig);
            await acceptCapture(crossReply(rig, "op-send-7"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [1], "converges after the overview hides");
            assert.equal(rig.state.retained.members.length, 1);
            await answerPending(rig, settleReply(rig));
            assert.equal(rig.state.retained.members.length, 0);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("a stale reply never moves; the fresh redelivery converges", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            const floor = rig.state.client?.nativeInvalidFloor ?? "1";
            assert.ok(BigInt(floor) >= 1n, `client floor advanced by baseline: ${floor}`);
            const staleWatermark = String(BigInt(floor) - 1n);
            await trigger(rig);
            // Rewind the pending call's watermark below the client
            // floor: the harness wires that exact watermark into
            // the reply, so the client marks it stale on receive.
            const pending = gjsFake.plannerCalls.find((call) => call.method === "DescribeWorld" && !call.completed);
            assert.ok(pending !== undefined);
            const body = JSON.parse(pending.body) as Record<string, unknown>;
            body["nativeInvalid"] = staleWatermark;
            pending.body = JSON.stringify(body);
            await acceptCapture(crossReply(rig, "op-send-8"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [], "stale reply applies nothing");
            assert.equal(rig.state.retained.members.length, 0);
            await trigger(rig);
            await acceptCapture(crossReply(rig, "op-send-8"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [1], "fresh redelivery moves once");
            assert.equal(rig.state.retained.members.length, 1);
            await answerPending(rig, settleReply(rig));
            assert.equal(rig.state.retained.members.length, 0);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("same-output follow send focuses only after the flight retires", async () => {
        const rig = await setup(1);
        try {
            await answerBaseline(rig);
            await trigger(rig);
            const sendReply = {
                windows: [
                    visRow("71", rig.outA, WS_A2, true, liveFrame(rig.winP)),
                    visRow("72", rig.outA, WS_A2, true, liveFrame(rig.winD)),
                    visRow("73", rig.outA, WS_A, true, liveFrame(rig.winSolo)),
                ],
                workspaces: workspacesOf(rig),
                outputs: outputsOf(rig),
                obs: nextObs(rig),
                transfers: [{
                    op: "op-send-9", kind: "window" as const, win: "71", out: rig.outA, ws: WS_A2,
                    follow: true, held: false, cmdSeq: null, parent: null,
                }],
            };
            await acceptCapture({ ...sendReply, focusRequest: sameFollowRequest(rig, "op-send-9") });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.winP.activated, false, "follow focus blocked while its flight is pending");
            assert.equal(rig.state.retained.members.length, 1);
            const settle = settleReply(rig);
            (settle.windows as WorldReply["windows"])[0] = visRow("71", rig.outA, WS_A2, true, liveFrame(rig.winP));
            (settle.windows as WorldReply["windows"])[1] = visRow("72", rig.outA, WS_A2, true, liveFrame(rig.winD));
            await answerPending(rig, {
                ...settle,
                outputs: [{ out: rig.outA, view: WS_A2, mode: "tiled", hold: "" }],
                focusRequest: sameFollowRequest(rig, "op-send-9"),
            });
            assert.equal(rig.winP.activated, true, "follow focus spends after retirement");
            assert.equal(rig.state.retained.members.length, 0);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("cross-output follow send focuses only after the flight retires and the mover proves at the destination", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            await trigger(rig);
            // The envelope the real broker emits for a focused
            // cross-output follow send (owned conformance): the
            // request targets the DESTINATION home and its frozen
            // members carry the mover at the destination frame
            // beside the destination tenant. Readiness still
            // defers the spend while the mover is in flight: the
            // bracket samples the pre-move live output.
            const crossFollow = (): NonNullable<WorldReply["focusRequest"]> => ({
                kind: "window", id: "focus-send", target: "71", rev: String(rig.obsSeq), cause: "explicit-command" as const,
                out: rig.outB, ws: WS_B, cmdSeq: "7",
                afterShown: {
                    op: "op-send-10", obs: String(rig.obsSeq),
                    members: [
                        { win: "71", out: rig.outB, ws: WS_B },
                        { win: "73", out: rig.outB, ws: WS_B },
                    ],
                    views: [],
                    selected: [{ out: rig.outB, ws: WS_B }],
                    departing: [],
                },
            });
            await acceptCapture({
                ...crossReply(rig, "op-send-10"),
                transfers: [{
                    op: "op-send-10", kind: "window" as const, win: "71", out: rig.outB, ws: WS_B,
                    follow: true, held: false, cmdSeq: null, parent: null,
                }],
                focusRequest: crossFollow(),
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [1], "window landed on the target monitor");
            assert.equal(rig.winP.activated, false, "follow focus blocked while its flight is pending");
            assert.equal(rig.state.retained.members.length, 1);
            await answerPending(rig, { ...settleReply(rig), focusRequest: crossFollow() });
            assert.equal(rig.winP.monitor, 1);
            assert.equal(rig.winP.activated, true, "follow focus spends once the mover proves at the destination");
            assert.equal(rig.state.retained.members.length, 0, "the send itself settled");
            assert.deepEqual(rig.winP.monitorCalls, [1], "no repeated move after retirement");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("migration settlement never moves a resident already at the target", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            await trigger(rig);
            // Migration expansion settles every reply row on the
            // target (out/ws). The standing destination tenant
            // (73) matches that filter but is not a committed
            // mover: it is already on the target monitor, so it
            // spends only an already-at-target receipt and never
            // a monitor call. Core ignores that receipt anyway:
            // its member latch only ever matches attempts naming
            // a retained migration member.
            await acceptCapture({
                ...crossReply(rig, "op-mig-1"),
                transfers: [{
                    op: "op-mig-1", kind: "migration" as const, win: "", out: rig.outB, ws: WS_B,
                    follow: false, held: false, cmdSeq: null, parent: null,
                }],
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.winP.monitorCalls, [1], "mover lands once");
            assert.deepEqual(rig.winD.monitorCalls, [1], "modal family lands with it");
            assert.deepEqual(rig.winSolo.monitorCalls, [], "resident at the target is never moved");
            const byWin = new Map(rig.state.retained.members.map((m) => [m.win, m] as const));
            assert.deepEqual(byWin.get("71")?.disposition, { kind: "called", setter: "accepted" });
            assert.deepEqual(byWin.get("73")?.disposition, { kind: "already-at-target" });
            assert.deepEqual(byWin.get("73")?.pre, { kind: "logical", out: rig.outB, ws: WS_B });
            assert.deepEqual(byWin.get("73")?.post, { kind: "logical", out: rig.outB, ws: WS_B });
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("replyHomes drops windows missing from the latest applied reply", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            assert.equal(rig.state.replyHomes.has("72"), true, "baseline homes recorded");
            await trigger(rig);
            const settle = settleReply(rig);
            await acceptCapture({ ...settle, windows: (settle.windows as WorldReply["windows"]).filter((row) => row.win !== "72") });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.state.replyHomes.has("72"), false, "closed window home dropped on replace");
            assert.equal(rig.state.replyHomes.has("71"), true);
            assert.equal(rig.state.replyHomes.has("73"), true);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("owned toggle-workspace-tiling shortcut rides the implicit arm regardless of focus, scope or managed state", async () => {
        // One press per rig: the fake planner never acks the
        // inline batch, so a second identical implicit command
        // on the same rig would trip the exact-replay guard.
        const cases: ReadonlyArray<{
            readonly arrange: (rig: Rig) => void;
            readonly scopedCapture: boolean;
        }> = [
            // Focused winSolo(73) lives on monitor 1 (display 2)
            // while the pointer rests on display 1: the press
            // names neither leg, so the core resolves the active
            // display's shown workspace at execution instead of
            // the focused window's output view.
            { arrange: () => undefined, scopedCapture: false },
            // Focused winP(71) lives on monitor 0 (display 1):
            // still neither leg.
            { arrange: (rig) => { rig.display.focus = rig.winP; }, scopedCapture: false },
            // Unmanaged focus (no live workspace membership):
            // the press still rides the implicit arm.
            {
                arrange: (rig) => {
                    rig.display.focus = new FakeWindow(99, "App", { x: 0, y: 0, width: 100, height: 100 }, null);
                },
                scopedCapture: false,
            },
            // Scoped session: the shortcut ignores the focus
            // scope for target selection, but capture scoping
            // itself stays effective - the fixture windows are
            // foreign to the scope and stay out of the capture
            // the press rides.
            {
                arrange: (rig) => {
                    rig.state.scope = ["OtherApp"];
                    rig.display.focus = rig.winP;
                },
                scopedCapture: true,
            },
        ];
        for (const testCase of cases) {
            const rig = await setup(2);
            try {
                await answerBaseline(rig);
                bindShortcutLane();
                await flushMicrotasks();
                assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), true);
                testCase.arrange(rig);
                const pressed = await pressToggleWorkspaceTiling();
                assert.deepEqual(pressed, { op: "toggle-workspace-tiling" });
                if (testCase.scopedCapture) {
                    const scopedBody = pendingPlannerBody("DescribeWorld");
                    const scopedWins = (scopedBody["windows"] as Array<Record<string, unknown>> | undefined) ?? [];
                    assert.equal(scopedWins.some((row) => ["71", "72", "73"].includes(String(row["win"]))), false,
                        "scoped capture leaked fixture windows");
                    // The rig's answer helper derives output
                    // scope from win71 in the pending report,
                    // which a scoped capture rightly omits; the
                    // press and its capture are already proven,
                    // so this rig simply disables.
                } else {
                    await answerPending(rig, settleReply(rig));
                }
            } finally {
                rig.ext.disable();
                cleanGlobal(rig.scope);
            }
        }
    });

    it("owned toggle-workspace-tiling shortcut rides the implicit arm when unfocused", async () => {
        const rig = await setup(2);
        try {
            await answerBaseline(rig);
            bindShortcutLane();
            await flushMicrotasks();
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), true);
            rig.display.focus = null;
            const empty = await pressToggleWorkspaceTiling();
            assert.deepEqual(empty, { op: "toggle-workspace-tiling" });
            await answerPending(rig, settleReply(rig));
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("owned app-menu toggle and checked row resolve the accepted core view", async () => {
        const rig = await setup(2, { pager: true });
        try {
            await answerBaseline(rig);
            type MenuItemLike = {
                label?: { text: string };
                ornament?: number;
                params?: Record<string, unknown>;
                __fireActivate?: () => void;
            };
            const entry = panel.statusArea["omnitiler-pager"] as unknown as {
                menu: { items: MenuItemLike[]; open(): void };
            } | undefined;
            assert.ok(entry !== undefined, "pager panel entry present");
            entry.menu.open();
            const item = entry.menu.items.find((candidate) => candidate.label?.text === "Tile current workspace");
            assert.ok(item !== undefined, `current-workspace menu row missing: ${JSON.stringify(entry.menu.items.map((i) => i.label?.text))}`);
            assert.equal(item.params?.["reactive"], true, "current row enabled when the accepted mode is known");
            assert.equal(item.ornament, 2, "CHECK ornament when the accepted current workspace is tiled");
            item.__fireActivate?.();
            __flushGlue();
            await flushMicrotasks();
            assert.ok(hasPendingCapture(), "menu toggle queued a capture");
            const body = pendingPlannerBody("DescribeWorld");
            const inline = body["inlineCommands"] as Array<Record<string, unknown>> | undefined;
            assert.deepEqual(inline?.[0], { op: "toggle-workspace-tiling", out: rig.outB, ws: WS_B });
            await answerPending(rig, settleReply(rig));
        } finally {
            rig.ext.disable();
            __setPagerSurfacePresent(false);
            cleanGlobal(rig.scope);
        }
    });
});
