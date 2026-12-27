// Owned-mode native-workspace carry (design sections 3, 4, 5, 7):
// first start gathers windows spread over native workspaces onto
// the active one only after core consumed the original homeSeed
// and the durable intent write accepted; a settled desktop then
// re-gathers on every native switch, later admission and single
// window move-away, whole modal families at a time. Pinned,
// fullscreen/unknown-fullscreen, excluded and unreadable windows
// are never moved; grab/overview turns defer. Driven through the
// real enable (bootOwnedParked) like owned-visibility.test.ts.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WindowLike, WorkspaceLike } from "gi://Meta";
import type { WorldReply } from "../../ts/world-client/src/index";
import OmnitilerExtension from "../src/extension";
import { advanceCounter, clearRetained, type RuntimeState } from "../src/runtime-state";
import { __flushGlue, __pendingGlue } from "./gjs/GLib";
import { __resetMain, __fireOverview, layoutManager, overview, sessionMode } from "./gjs/main";
import { gjsFake } from "./gjs/state";
import { FakeDisplay, FakeManager, FakeWindow } from "./support/shell-fakes";
import {
    acceptCapture,
    answerPendingIntentWrite,
    bootOwnedParked,
    cleanGlobal,
    completeDisplayConfig,
    flushMicrotasks,
    installFakeGlobal,
    intentWriteCount,
    pendingPlannerBody,
    setMonitorConnectorIndex,
    shortcutSettings,
} from "./support/shell-harness";

type Row = WorldReply["windows"][number];

function visRow(
    win: string,
    out: string,
    ws: string,
    shown: boolean,
    frame: [number, number, number, number] | null,
): Row {
    return {
        win, out, ws, alloc: null, frame,
        frame_auth: frame !== null ? "controlled" : "untouched",
        frame_hold: "", member_auth: "controlled", member_hold: "",
        frame_op: "", floating: false, float_origin: "", cmdSeq: null,
        visibility: { shown, rev: "1", fallback: false },
        visibility_auth: "controlled", visibility_hold: "", state: [],
    };
}

interface WinSpec {
    seq: number;
    ws: number;
    type?: number;
    parent?: number;
    monitor?: number;
    onAll?: boolean;
    fullscreen?: boolean;
}

interface Rig {
    ext: OmnitilerExtension;
    scope: Record<string, unknown>;
    display: FakeDisplay;
    manager: FakeManager;
    state: RuntimeState;
    wins: Map<number, FakeWindow>;
    seqs: number[];
    order: string[];
    inhibitedAtCarry: Map<number, boolean[]>;
    logical: Map<number, string>;
    frameTarget: Map<number, [number, number, number, number]>;
    out: string;
    bootSeeds: Map<string, unknown>;
}

function hasPendingCapture(): boolean {
    return gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed);
}

async function setupCarry(specs: WinSpec[], opts: {
    workspaceCount?: number;
    primaryOnly?: boolean;
    monitors?: number;
} = {}): Promise<Rig> {
    gjsFake.reset();
    __resetMain();
    const monitors = opts.monitors ?? 1;
    layoutManager.monitors = Array.from({ length: monitors }, () => ({}));
    gjsFake.settings = shortcutSettings();
    if (opts.primaryOnly === true) {
        gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
    }
    const manager = new FakeManager(opts.workspaceCount ?? 3);
    const wins = new Map<number, FakeWindow>();
    const built: FakeWindow[] = [];
    for (const [index, spec] of specs.entries()) {
        const win = new FakeWindow(
            spec.seq,
            "App",
            { x: index * 220, y: 300, width: 200, height: 200 },
            manager.workspaces[spec.ws] as WorkspaceLike,
        );
        if (spec.type !== undefined) {
            win.windowType = spec.type;
        }
        if (spec.monitor !== undefined) {
            win.monitor = spec.monitor;
        }
        if (spec.onAll === true) {
            win.onAllWorkspaces = true;
        }
        if (spec.fullscreen === true) {
            win.fullscreen = true;
        }
        wins.set(spec.seq, win);
        built.push(win);
    }
    for (const spec of specs) {
        if (spec.parent !== undefined) {
            const parent = wins.get(spec.parent);
            assert.ok(parent !== undefined, `parent ${spec.parent} exists`);
            (wins.get(spec.seq) as FakeWindow).transientForWin = parent as unknown as WindowLike;
        }
    }
    const display = new FakeDisplay(manager, built, built[0] as FakeWindow);
    if (monitors > 1) {
        display.monitorGeometries = [
            { x: 0, y: 0, width: 1920, height: 1080 },
            { x: 1920, y: 0, width: 1280, height: 1024 },
        ];
        setMonitorConnectorIndex("HDMI-1", 0);
        setMonitorConnectorIndex("DP-1", 1);
    }
    const scope = installFakeGlobal(display, manager);
    scope.get_pointer = (): [number, number] => [100, 400];
    const ext = new OmnitilerExtension();
    const boot = await bootOwnedParked(ext);
    if (monitors > 1) {
        completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"], ["DP-1", "ACME", "MonTwo", "S2"]]);
        await flushMicrotasks();
    }
    const state = (ext as unknown as { _state: RuntimeState })._state;
    const report = boot.capture.report as { windows?: Array<Record<string, unknown>> };
    const bootSeeds = new Map<string, unknown>();
    let out = "";
    for (const row of report.windows ?? []) {
        bootSeeds.set(String(row.win), row.homeSeed);
        out = String(row.out ?? out);
    }
    const rig: Rig = {
        ext, scope, display, manager, state, wins,
        seqs: specs.map((spec) => spec.seq),
        order: [] as string[], inhibitedAtCarry: new Map(), logical: new Map(), frameTarget: new Map(),
        out, bootSeeds,
    };
    for (const win of wins.values()) {
        wrapOrderFor(rig, win);
    }
    return rig;
}

function winOf(rig: Rig, seq: number): FakeWindow {
    const win = rig.wins.get(seq);
    assert.ok(win !== undefined, `window ${seq} exists`);
    return win;
}

function rectOf(win: FakeWindow): [number, number, number, number] {
    return [win.rect.x, win.rect.y, win.rect.width, win.rect.height];
}

function liveRows(rig: Rig): Row[] {
    return rig.seqs.map((seq) => {
        const win = winOf(rig, seq);
        const suppressed = rig.state.visibility?.isLedgered(win as unknown as WindowLike) === true;
        const shown = !suppressed && (rig.logical.get(seq) ?? "ws-a") === "ws-a";
        return visRow(
            String(seq), rig.out, rig.logical.get(seq) ?? "ws-a", shown,
            shown ? (rig.frameTarget.get(seq) ?? rectOf(win)) : null,
        );
    });
}

let obsSeq = 7000;

async function answer(rig: Rig, rows: Row[], opts: { view?: string; intent?: Array<{ win: string; data: string }> } = {}): Promise<void> {
    const seen = new Map<string, { id: string; out: string }>();
    for (const row of rows) {
        seen.set(`${row.out}/${row.ws}`, { id: row.ws, out: row.out });
    }
    const workspaces = [...seen.values()].map((entry, index) => ({
        id: entry.id, out: entry.out, bind: "", scope: { kind: "output" as const, out: entry.out },
        order: index, mode: "tiled" as const, exist: true, hold: "" as const, trailing: false,
    }));
    const view = opts.view ?? rows[0]?.ws ?? "ws-a";
    await acceptCapture({
        windows: rows,
        workspaces,
        outputs: [{ out: rig.out, view, mode: "tiled", hold: "" }],
        obs: String(obsSeq += 1),
        intentDesired: opts.intent ?? [],
    });
}

// Drive captures (firing the focus wake between attempts like the
// owned-visibility rig) until one is in flight; return its report
// window rows for seed/sticky assertions.
async function trigger(rig: Rig): Promise<Array<Record<string, unknown>>> {
    for (let attempt = 0; attempt < 16 && !hasPendingCapture(); attempt += 1) {
        rig.display.fire("notify::focus-window");
        await flushMicrotasks();
        __flushGlue();
        await flushMicrotasks();
    }
    assert.ok(hasPendingCapture(), "a capture is in flight after the trigger");
    const body = pendingPlannerBody("DescribeWorld");
    const report = body.report as { windows?: Array<Record<string, unknown>> };
    const rows = report.windows ?? [];
    const firstOut = rows[0]?.out;
    if (typeof firstOut === "string" && firstOut !== "") {
        rig.out = firstOut;
    }
    return rows;
}

async function flushUntilPending(rig: Rig): Promise<void> {
    for (let attempt = 0; attempt < 16 && !hasPendingCapture(); attempt += 1) {
        __flushGlue();
        await flushMicrotasks();
        if (!hasPendingCapture()) {
            rig.display.fire("notify::focus-window");
        }
    }
    await flushMicrotasks();
    assert.ok(hasPendingCapture(), "a capture is in flight");
}

// Answer owed captures with live level-triggered rows until the
// desktop settles to quiescence (no DescribeWorld in flight).
async function drain(rig: Rig, rounds = 10): Promise<void> {
    for (let round = 0; round < rounds; round += 1) {
        __flushGlue();
        await flushMicrotasks();
        if (!hasPendingCapture()) {
            break;
        }
        await answer(rig, liveRows(rig), { view: "ws-a" });
        rig.display.modelShowPass();
        await flushMicrotasks();
    }
    __flushGlue();
    await flushMicrotasks();
    assert.equal(hasPendingCapture(), false, "settled to quiescence");
}

function callCount(rig: Rig, seq: number): number {
    return winOf(rig, seq).workspaceCalls.length;
}

function totalCalls(rig: Rig): number {
    return rig.seqs.reduce((sum, seq) => sum + callCount(rig, seq), 0);
}

function assertOnActive(rig: Rig, seq: number, activeIndex = 0): void {
    const win = winOf(rig, seq);
    assert.equal(win.workspace, rig.manager.workspaces[activeIndex], `window ${seq} gathers on the active native workspace`);
}

function captureWarns(rig: Rig): string[] {
    const warns: string[] = [];
    const state = rig.state;
    const original = state.log.warn.bind(state.log);
    state.log.warn = (message: string): void => {
        warns.push(message);
        original(message);
    };
    return warns;
}

function captureDebugs(rig: Rig): string[] {
    const debugs: string[] = [];
    const state = rig.state;
    const original = state.log.debug.bind(state.log);
    state.log.debug = (message: string): void => {
        debugs.push(message);
        original(message);
    };
    return debugs;
}

describe("owned native-workspace carry", () => {
    it("carry startup: original home seeds survive until intent accepts, then windows gather with no flash", async () => {
        const rig = await setupCarry([
            { seq: 80, ws: 1 },
            { seq: 81, ws: 2 },
            { seq: 82, ws: 2, type: 4, parent: 81 },
            { seq: 83, ws: 0 },
        ]);
        try {
            assert.deepEqual(
                [80, 81, 82, 83].map((seq) => rig.bootSeeds.get(String(seq))),
                [1, 2, 2, 0],
                "first report seeds each window from its original native workspace",
            );
            assert.equal(totalCalls(rig), 0, "boot alone mutates no native workspace");
            rig.logical.set(81, "ws-b");
            rig.logical.set(82, "ws-b");
            rig.frameTarget.set(80, [10, 10, 300, 300]);
            const rows = await trigger(rig);
            assert.deepEqual(
                rows.map((row) => row.homeSeed),
                [1, 2, 2, 0],
                "seeds still original on the seed-consuming capture",
            );
            await answer(rig, [
                visRow("80", rig.out, "ws-a", true, [10, 10, 300, 300]),
                visRow("81", rig.out, "ws-b", false, null),
                visRow("82", rig.out, "ws-b", false, null),
                visRow("83", rig.out, "ws-a", true, rectOf(winOf(rig, 83))),
            ], { view: "ws-a", intent: [{ win: "80", data: "home-80" }] });
            await flushMicrotasks();
            assert.equal(intentWriteCount(), 1, "the seed-derived homes ride one intent write");
            assert.equal(totalCalls(rig), 0, "nothing mutates before durable intent accepts");
            assert.deepEqual(rig.order, [], "nothing hidden, shown or framed while held");
            await answerPendingIntentWrite(false);
            await flushMicrotasks();
            assert.equal(totalCalls(rig), 0, "a failed intent write mutates nothing");
            assert.deepEqual(rig.order, []);
            // Retry on the next accepted reply: the seeds in its
            // report are still the originals, because no gather ran.
            const retryRows = await trigger(rig);
            assert.deepEqual(retryRows.map((row) => row.homeSeed), [1, 2, 2, 0], "failed intent leaves the original seeds intact");
            await answer(rig, [
                visRow("80", rig.out, "ws-a", true, [10, 10, 300, 300]),
                visRow("81", rig.out, "ws-b", false, null),
                visRow("82", rig.out, "ws-b", false, null),
                visRow("83", rig.out, "ws-a", true, rectOf(winOf(rig, 83))),
            ], { view: "ws-a", intent: [{ win: "80", data: "home-80" }] });
            await flushMicrotasks();
            await answerPendingIntentWrite(true);
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            for (const seq of [80, 81, 82, 83]) {
                assertOnActive(rig, seq);
            }
            assert.equal(callCount(rig, 80), 1);
            assert.equal(callCount(rig, 81), 1);
            assert.equal(callCount(rig, 82), 0, "dialog gathered by the cascade, no direct call");
            assert.equal(callCount(rig, 83), 0, "already on the active workspace: zero writes");
            assert.equal(winOf(rig, 81).mappedInhibitCount, 1);
            assert.equal(winOf(rig, 82).mappedInhibitCount, 1);
            assert.equal(winOf(rig, 80).mappedInhibitCount, 0);
            // No flash: each hidden family member was already
            // inhibited at the moment it moved onto the active
            // workspace, and the shown window's frame landed only
            // after its gather.
            assert.deepEqual(rig.inhibitedAtCarry.get(81), [true]);
            const order: string[] = rig.order;
            assert.ok(order.indexOf("inhibit:81") < order.indexOf("carry:81"), "hide precedes gather");
            assert.ok(order.indexOf("inhibit:82") < order.indexOf("carry:81"), "whole family hidden before the cascaded gather");
            assert.ok(order.indexOf("carry:80") < order.indexOf("frame:80"), "gather precedes the deferred frame");
            assert.deepEqual(rectOf(winOf(rig, 80)), [10, 10, 300, 300]);
            assert.equal(winOf(rig, 81).hidden, true, "hidden stays hidden after the gather pass");
            assert.equal(winOf(rig, 80).hidden, false);
            assert.deepEqual(rig.display.inhibitViolations, []);
            // Converged: another full round writes nothing native.
            const settled = totalCalls(rig);
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(totalCalls(rig), settled, "zero writes on converged state");
            assert.equal(hasPendingCapture(), false, "converged round owes no follow-up");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry native switch: active-workspace-changed gathers every managed window onto the new workspace", async () => {
        const rig = await setupCarry([
            { seq: 90, ws: 0 },
            { seq: 91, ws: 0 },
            { seq: 92, ws: 0, type: 4, parent: 91 },
            { seq: 93, ws: 0 },
        ]);
        try {
            rig.logical.set(91, "ws-b");
            rig.logical.set(92, "ws-b");
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assert.equal(winOf(rig, 91).mappedInhibitCount, 1, "departing family hidden before the switch");
            assert.equal(totalCalls(rig), 0, "settled desktop on the active workspace");
            rig.manager.modelActivate(1);
            await flushMicrotasks();
            assert.equal(hasPendingCapture(), false, "capture waits for the calc-showing pass");
            assert.equal(totalCalls(rig), 0, "the signal turn itself mutates nothing");
            rig.display.modelShowPass();
            await flushUntilPending(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            for (const seq of [90, 91, 92, 93]) {
                assertOnActive(rig, seq, 1);
            }
            assert.equal(callCount(rig, 90), 1, "carried exactly once to the new active workspace");
            assert.equal(callCount(rig, 91), 1);
            assert.equal(callCount(rig, 93), 1);
            assert.equal(callCount(rig, 92), 0, "transient dialog rides the cascade, no direct call");
            assert.equal(winOf(rig, 91).mappedInhibitCount, 1, "hidden family stays hidden across the switch");
            assert.equal(winOf(rig, 92).mappedInhibitCount, 1);
            assert.equal(winOf(rig, 90).mappedInhibitCount, 0);
            assert.equal(winOf(rig, 91).hidden, true);
            assert.equal(winOf(rig, 90).hidden, false);
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry later admission: a window mapping first on an inactive workspace joins the active one after admission", async () => {
        const rig = await setupCarry([{ seq: 100, ws: 0 }]);
        try {
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            const late = new FakeWindow(101, "App", { x: 400, y: 0, width: 150, height: 150 }, rig.manager.workspaces[1] as WorkspaceLike);
            rig.display.addWindow(late);
            rig.wins.set(101, late);
            rig.seqs.push(101);
            wrapOrderFor(rig, late);
            rig.display.fire("window-created", rig.display as never, late as never);
            assert.equal(late.mappedInhibitCount, 1, "new-window hold inhibits synchronously");
            assert.equal(rig.state.visibility?.isHeldNewcomer(late as unknown as WindowLike), true);
            late.fire("notify::mapped", late as never);
            rig.display.modelShowPass();
            assert.equal(late.mappedInhibitCount, 0, "mapped release lands at the redraw");
            assert.equal(late.workspaceCalls.length, 0, "the hold/mapped lane never carries");
            rig.frameTarget.set(101, [11, 12, 150, 150]);
            const rows = await trigger(rig);
            const lateRow = rows.find((row) => row.win === "101");
            assert.ok(lateRow !== undefined, "admission capture carries the late window");
            assert.equal(lateRow.homeSeed, null, "windows created after arming ride no seed");
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assert.equal(late.workspace, rig.manager.workspaces[0], "admitted on an inactive workspace, gathered to the active one");
            assert.equal(late.workspaceCalls.length, 1);
            assert.ok(rig.order.indexOf("carry:101") < rig.order.indexOf("frame:101"), "gather precedes its first frame");
            assert.deepEqual(rectOf(late), [11, 12, 150, 150]);
            assert.equal(callCount(rig, 100), 0);
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry held newcomer: a held window's family is not gathered until the mapped judgement releases it", async () => {
        const rig = await setupCarry([
            { seq: 210, ws: 0 },
            { seq: 213, ws: 1 },
        ]);
        try {
            const dlg = new FakeWindow(212, "App", { x: 440, y: 0, width: 150, height: 150 }, rig.manager.workspaces[2] as WorkspaceLike);
            dlg.windowType = 4;
            dlg.transientForWin = winOf(rig, 210) as unknown as WindowLike;
            rig.display.addWindow(dlg);
            rig.wins.set(212, dlg);
            rig.seqs.push(212);
            wrapOrderFor(rig, dlg);
            rig.display.fire("window-created", rig.display as never, dlg as never);
            assert.equal(dlg.mappedInhibitCount, 1);
            assert.equal(rig.state.visibility?.isHeldNewcomer(dlg as unknown as WindowLike), true);
            await trigger(rig);
            // The held newcomer's row carries no controlled
            // visibility yet: no authority to place its family.
            const heldRows = [
                visRow("210", rig.out, "ws-a", true, rectOf(winOf(rig, 210))),
                { ...visRow("212", rig.out, "ws-a", false, null), visibility: null, visibility_auth: "untouched" as const },
                visRow("213", rig.out, "ws-a", true, rectOf(winOf(rig, 213))),
            ];
            await answer(rig, heldRows, { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            // The follow-up round the 213 gather owes answers with
            // the same untouched held row (liveRows would invent a
            // controlled judgement core has not made).
            if (hasPendingCapture()) {
                await answer(rig, heldRows, { view: "ws-a" });
                rig.display.modelShowPass();
                await flushMicrotasks();
            }
            assertOnActive(rig, 213);
            assert.equal(callCount(rig, 210), 0, "parent already active");
            assert.equal(dlg.workspaceCalls.length, 0, "held family member is not carried under the hold");
            assert.equal(dlg.workspace, rig.manager.workspaces[2]);
            dlg.fire("notify::mapped", dlg as never);
            rig.display.modelShowPass();
            assert.equal(rig.state.visibility?.isHeldNewcomer(dlg as unknown as WindowLike), false, "shown family releases at mapped");
            assert.equal(dlg.mappedInhibitCount, 0);
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assertOnActive(rig, 212);
            assert.equal(dlg.workspaceCalls.length, 0, "released newcomer rides the root call cascade, never a direct call");
            assert.equal(callCount(rig, 210), 1, "the on-target root is called so the descendant cascade reaches the dialog");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry modal family: nested dialogs move root-first together; unresolved chains never split", async () => {
        const rig = await setupCarry([
            { seq: 110, ws: 2 },
            { seq: 111, ws: 1, type: 4, parent: 110 },
            { seq: 112, ws: 0, type: 4, parent: 111 },
            { seq: 113, ws: 1, type: 3, parent: 110 },
            { seq: 114, ws: 1, type: 4 },
        ]);
        try {
            // 114's modal owner is outside the managed roster: its
            // chain is unresolved, so it must never move alone.
            const external = new FakeWindow(999, "Other", { x: 0, y: 0, width: 100, height: 100 }, rig.manager.workspaces[0] as WorkspaceLike);
            winOf(rig, 114).transientForWin = external as unknown as WindowLike;
            rig.logical.set(110, "ws-b");
            rig.logical.set(111, "ws-b");
            rig.logical.set(112, "ws-b");
            await trigger(rig);
            await answer(rig, [
                visRow("110", rig.out, "ws-b", false, null),
                visRow("111", rig.out, "ws-b", false, null),
                visRow("112", rig.out, "ws-b", false, null),
                visRow("113", rig.out, "ws-a", true, rectOf(winOf(rig, 113))),
                visRow("114", rig.out, "ws-a", true, rectOf(winOf(rig, 114))),
            ], { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assertOnActive(rig, 110);
            assertOnActive(rig, 111);
            assert.equal(callCount(rig, 112), 0, "dialog already on the active workspace takes no write");
            assert.equal(callCount(rig, 111), 0, "modal dialog rides the root's cascaded call");
            assert.ok(rig.order.indexOf("inhibit:111") < rig.order.indexOf("carry:110"), "whole family hidden before the root gathers");
            assert.deepEqual(rig.inhibitedAtCarry.get(110), [true], "hidden root gathered while inhibited");
            assert.equal(winOf(rig, 110).mappedInhibitCount, 1);
            assert.equal(winOf(rig, 112).mappedInhibitCount, 1);
            assertOnActive(rig, 113);
            assert.equal(callCount(rig, 113), 0, "non-modal transient rides the group cascade and is never split from it");
            assert.equal(callCount(rig, 114), 0, "unresolved modal chain never splits its family");
            assert.equal(winOf(rig, 114).workspace, rig.manager.workspaces[1]);
            assert.equal(winOf(rig, 113).mappedInhibitCount, 0);
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry sticky skip: pinned windows and pinned-root families never take change_workspace", async () => {
        const rig = await setupCarry([
            { seq: 120, ws: 1, onAll: true },
            { seq: 121, ws: 2, onAll: true },
            { seq: 122, ws: 1, type: 4, parent: 121 },
            { seq: 123, ws: 2 },
            { seq: 124, ws: 1, type: 3, parent: 121 },
        ]);
        try {
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assert.equal(callCount(rig, 120), 0, "pinned window skipped");
            assert.equal(winOf(rig, 120).onAllWorkspaces, true, "pin intact");
            assert.equal(callCount(rig, 121), 0, "pinned root skipped");
            assert.equal(callCount(rig, 122), 0, "dialog of a pinned root not split away");
            assert.equal(winOf(rig, 122).workspace, rig.manager.workspaces[1]);
            assert.equal(callCount(rig, 124), 0, "non-modal transient of a pinned root is not split away either");
            assert.equal(winOf(rig, 124).workspace, rig.manager.workspaces[1]);
            assert.equal(winOf(rig, 121).onAllWorkspaces, true, "pin intact after the skipped group");
            assertOnActive(rig, 123);
            assert.equal(callCount(rig, 123), 1, "ordinary sibling still gathers");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry primary-only: secondary windows stay put while primary windows and their dialogs gather", async () => {
        const rig = await setupCarry([
            { seq: 130, ws: 1 },
            { seq: 131, ws: 2, monitor: 1, onAll: true },
            { seq: 132, ws: 0, monitor: 1, onAll: true },
            { seq: 133, ws: 1, type: 4, parent: 132 },
        ], { primaryOnly: true, monitors: 2 });
        try {
            const rows = await trigger(rig);
            const byWin = new Map(rows.map((row) => [String(row.win), row]));
            assert.equal(byWin.get("131")?.sticky, null, "primary-only secondary pin is unobservable");
            assert.equal(byWin.get("132")?.sticky, null);
            assert.equal(byWin.get("130")?.sticky, false);
            const debugs = captureDebugs(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assertOnActive(rig, 130);
            assert.equal(callCount(rig, 130), 1, "primary ordinary window gathers");
            assert.equal(callCount(rig, 131), 0, "forced on-all secondary takes no move");
            assert.equal(winOf(rig, 131).workspace, rig.manager.workspaces[2], "secondary stored workspace untouched");
            assert.equal(callCount(rig, 132), 0, "secondary root takes no move");
            assert.equal(callCount(rig, 133), 0, "primary dialog of a masked-pin root: whole group blocked, cascade ambiguity");
            assert.equal(winOf(rig, 133).workspace, rig.manager.workspaces[1], "dialog stays with its root's native workspace");
            assert.equal(
                debugs.filter((line) => line.includes("event=owned-carry-skipped") && line.includes("win=132") && line.includes("reason=pin-unproved")).length,
                1,
                "masked pin distinguished from a known user pin in the skip reason",
            );
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    // Parent escalation (2026-12-28): moving a fullscreen window
    // unasked is not approved. The carry therefore never moves a
    // proved-fullscreen or unknown-fullscreen family member, and
    // never splits such a family by moving its relatives.
    it("carry fullscreen skip: fullscreen and unknown-fullscreen families are never moved unasked", async () => {
        const rig = await setupCarry([
            { seq: 140, ws: 1, fullscreen: true },
            { seq: 141, ws: 2, type: 4, parent: 140 },
            { seq: 142, ws: 1 },
            { seq: 143, ws: 2 },
        ]);
        try {
            const unknown = winOf(rig, 143) as unknown as Record<string, unknown>;
            unknown.is_fullscreen = (): undefined => undefined;
            const debugs = captureDebugs(rig);
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assertOnActive(rig, 142);
            assert.equal(callCount(rig, 142), 1, "ordinary sibling still gathers");
            assert.equal(callCount(rig, 140), 0, "fullscreen window never moved unasked");
            assert.equal(winOf(rig, 140).workspace, rig.manager.workspaces[1]);
            assert.equal(callCount(rig, 141), 0, "its dialog is not split away from it");
            assert.equal(winOf(rig, 141).workspace, rig.manager.workspaces[2]);
            assert.equal(callCount(rig, 143), 0, "unknown fullscreen state blocks the move");
            assert.equal(debugs.filter((line) => line.includes("event=owned-carry-skipped") && line.includes("win=140") && line.includes("reason=fullscreen")).length, 1);
            assert.equal(debugs.filter((line) => line.includes("event=owned-carry-skipped") && line.includes("win=143") && line.includes("reason=fullscreen-unknown")).length, 1);
            // Re-judged on the next covering reply, still skipped,
            // and the same reason does not log again.
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assert.equal(callCount(rig, 140), 0);
            assert.equal(callCount(rig, 143), 0);
            assert.equal(debugs.filter((line) => line.includes("win=140") && line.includes("reason=fullscreen")).length, 1, "same skip reason logs once per group");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry logs an excluded native root once while its managed non-modal child stays put", async () => {
        const rig = await setupCarry([
            { seq: 201, ws: 0, type: 11 },
            { seq: 202, ws: 0, type: 3, parent: 201 },
            { seq: 203, ws: 2 },
        ]);
        try {
            const debugs = captureDebugs(rig);
            winOf(rig, 201).workspace = rig.manager.workspaces[1] as WorkspaceLike;
            winOf(rig, 202).workspace = rig.manager.workspaces[1] as WorkspaceLike;
            winOf(rig, 202).fire("workspace-changed", winOf(rig, 202) as never);
            const rows = await trigger(rig);
            assert.deepEqual(rows.map((row) => row.win).sort(), ["202", "203"]);
            const controlled = liveRows(rig).filter((row) => row.win !== "201");
            await answer(rig, controlled, { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await trigger(rig);
            await answer(rig, controlled, { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assertOnActive(rig, 203);
            for (const seq of [201, 202]) {
                assert.equal(winOf(rig, seq).workspace, rig.manager.workspaces[1]);
                assert.equal(callCount(rig, seq), 0);
                assert.equal(winOf(rig, seq).onAllWorkspaces, false);
            }
            assert.equal(debugs.filter((line) => line.includes("event=owned-carry-skipped win=201 reason=excluded")).length, 1);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry excluded and unreadable: non-candidates and unreadable rows are skipped", async () => {
        const rig = await setupCarry([
            { seq: 200, ws: 2 },
            { seq: 201, ws: 1, type: 11 },
            { seq: 202, ws: 1 },
        ]);
        try {
            const unreadable = winOf(rig, 202) as unknown as Record<string, unknown>;
            unreadable.get_workspace = (): never => {
                throw new Error("workspace unreadable");
            };
            const debugs = captureDebugs(rig);
            const rows = await trigger(rig);
            const reported = new Set(rows.map((row) => String(row.win)));
            assert.equal(reported.has("200"), true);
            assert.equal(reported.has("201"), false, "tooltip is a proven non-candidate");
            assert.equal(reported.has("202"), true, "unreadable workspace still reports the row, without a native workspace");
            assert.equal(rows.find((row) => String(row.win) === "202")?.homeSeed, null);
            await answer(rig, [visRow("200", rig.out, "ws-a", true, rectOf(winOf(rig, 200)))], { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assertOnActive(rig, 200);
            assert.equal(callCount(rig, 201), 0, "excluded window never moved");
            assert.equal(callCount(rig, 202), 0, "unreadable window never moved");
            assert.equal(debugs.filter((line) => line.includes("event=owned-carry-skipped") && line.includes("win=202") && line.includes("reason=unreadable")).length, 1);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry refusal: the group's one direct call refuses once, logs, and is not retried for the same target", async () => {
        const rig = await setupCarry([
            { seq: 150, ws: 1 },
            { seq: 151, ws: 2, type: 4, parent: 150 },
            { seq: 152, ws: 0 },
        ]);
        try {
            const warns = captureWarns(rig);
            const root = winOf(rig, 150);
            let strikes = 1;
            root.change_workspace = (ws: WorkspaceLike): void => {
                root.workspaceCalls.push(ws);
                rig.order.push("carry:150");
                if (strikes > 0) {
                    strikes -= 1;
                    throw new Error("change_workspace refused");
                }
                // Model the cascade for the successful retry.
                root.workspace = ws;
                root.manager = rig.manager;
                const dialog = winOf(rig, 151);
                dialog.workspace = ws;
                dialog.manager = rig.manager;
            };
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assert.equal(callCount(rig, 150), 1, "exactly one direct call for the group");
            assert.equal(callCount(rig, 151), 0, "dialog never called directly");
            assert.equal(root.workspace, rig.manager.workspaces[1], "refused call moved nothing");
            assert.equal(winOf(rig, 151).workspace, rig.manager.workspaces[2], "dialog untouched");
            assert.equal(warns.filter((line) => line.includes("event=owned-carry-refused") && line.includes("win=150")).length, 1);
            // Same displacement, next covering reply: no retry.
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assert.equal(callCount(rig, 150), 1, "no retry for the same refused target");
            assert.equal(warns.filter((line) => line.includes("event=owned-carry-refused")).length, 1, "refusal logged once");
            // A new active workspace is a new target: retry allowed.
            rig.manager.modelActivate(2);
            rig.display.modelShowPass();
            await flushUntilPending(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assertOnActive(rig, 150, 2);
            assertOnActive(rig, 151, 2);
            assertOnActive(rig, 152, 2);
            assert.equal(callCount(rig, 150), 2, "retry on the new target only");
            assert.equal(callCount(rig, 151), 0, "dialog still rides the cascade");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry conflict: repeated external move-aways stop after the bound and report", async () => {
        const rig = await setupCarry([{ seq: 160, ws: 0 }]);
        try {
            const warns = captureWarns(rig);
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assert.equal(callCount(rig, 160), 0);
            const moveAwayAndGather = async (): Promise<void> => {
                const win = winOf(rig, 160);
                win.workspace = rig.manager.workspaces[1] as WorkspaceLike;
                win.fire("workspace-changed", win as never);
                await flushUntilPending(rig);
                await answer(rig, liveRows(rig), { view: "ws-a" });
                rig.display.modelShowPass();
                await flushMicrotasks();
                await drain(rig);
            };
            await moveAwayAndGather();
            assert.equal(callCount(rig, 160), 1, "first move-away moved back once");
            await moveAwayAndGather();
            assert.equal(callCount(rig, 160), 2, "second move-away moved back once");
            await moveAwayAndGather();
            assert.equal(callCount(rig, 160), 2, "third move-away: stopped, not moved again");
            assert.equal(winOf(rig, 160).workspace, rig.manager.workspaces[1]);
            assert.equal(
                warns.filter((line) => line.includes("event=owned-carry-conflict") && line.includes("win=160")).length,
                1,
                "genuine conflict reported once",
            );
            // Still displaced on the next covering reply: no writes.
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assert.equal(callCount(rig, 160), 2);
            // A native switch to a new active workspace re-arms it.
            rig.manager.modelActivate(2);
            rig.display.modelShowPass();
            await flushUntilPending(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assertOnActive(rig, 160, 2);
            assert.equal(callCount(rig, 160), 3);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry grab deferral: the gather waits out a native grab and converges on grab-op-end", async () => {
        const rig = await setupCarry([
            { seq: 170, ws: 0 },
            { seq: 171, ws: 1 },
        ]);
        try {
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assertOnActive(rig, 171);
            const calls = totalCalls(rig);
            // Move 171 away again, then grab 170 before its gather.
            winOf(rig, 171).workspace = rig.manager.workspaces[1] as WorkspaceLike;
            rig.display.fire("grab-op-begin", rig.display as never, winOf(rig, 170) as never, 257 as never);
            assert.equal(rig.state.grabWindow, winOf(rig, 170) as unknown as WindowLike);
            await flushUntilPending(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(totalCalls(rig), calls, "no gather during the grab (unsafe turn)");
            rig.display.fire("grab-op-end", rig.display as never, winOf(rig, 170) as never, 257 as never);
            assert.equal(rig.state.grabWindow, null);
            await flushUntilPending(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assertOnActive(rig, 171);
            assert.equal(callCount(rig, 171), 2, "gathered once the grab ended");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry overview deferral: the gather waits out the overview and converges when it hides", async () => {
        const rig = await setupCarry([{ seq: 172, ws: 1 }]);
        try {
            overview.visible = true;
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(callCount(rig, 172), 0, "no gather while the overview shows (drag turn)");
            overview.visible = false;
            __fireOverview("hidden");
            await flushUntilPending(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assertOnActive(rig, 172);
            assert.equal(callCount(rig, 172), 1, "gathered when the overview hid");
        } finally {
            overview.visible = false;
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry lost generation: a superseded phase never mutates native workspaces", async () => {
        const rig = await setupCarry([
            { seq: 180, ws: 1 },
            { seq: 181, ws: 0 },
        ]);
        try {
            assert.equal(rig.state.visibility?.hideFamilyContaining(winOf(rig, 180) as unknown as WindowLike), true);
            rig.order.length = 0;
            rig.display.modelShowPass();
            rig.logical.set(181, "ws-b");
            rig.frameTarget.set(180, [10, 10, 300, 300]);
            await trigger(rig);
            await answer(rig, [
                visRow("180", rig.out, "ws-a", true, [10, 10, 300, 300]),
                visRow("181", rig.out, "ws-b", false, null),
            ], { view: "ws-a" });
            await flushMicrotasks();
            assert.deepEqual(rig.order, ["uninhibit:180"], "phase 1 landed, phase 2 pending");
            // The generation is lost before the redraw: the stale
            // phase must drop without any native workspace write.
            assert.ok(rig.state.client !== null);
            rig.state.client.noteNativeInvalid(advanceCounter(rig.state, "invalid"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(callCount(rig, 180), 0, "stale phase never gathers");
            assert.equal(callCount(rig, 181), 0);
            assert.equal(winOf(rig, 180).mappedInhibitCount, 0);
            assert.equal(winOf(rig, 181).mappedInhibitCount, 0, "stale phase never hides either");
            assert.deepEqual(winOf(rig, 180).moveCalls, []);
            // The recapture it owed converges under fresh facts.
            rig.order.length = 0;
            await flushUntilPending(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assertOnActive(rig, 180);
            assert.equal(callCount(rig, 180), 1, "fresh generation gathers");
            assert.equal(winOf(rig, 181).mappedInhibitCount, 1);
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry pruning aftermath: gathered windows stay put when Mutter prunes empty workspaces", async () => {
        const rig = await setupCarry([
            { seq: 195, ws: 1 },
            { seq: 196, ws: 2 },
            { seq: 197, ws: 0 },
        ]);
        try {
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            for (const seq of [195, 196, 197]) {
                assertOnActive(rig, seq);
            }
            const settled = totalCalls(rig);
            // Modelled Mutter dynamic pruning: the now-empty last
            // workspace goes, leaving the active one plus a spare.
            rig.manager.workspaces.splice(2, 1);
            assert.equal(rig.manager.workspaces.length, 2);
            assert.deepEqual(rig.manager.removeCalls, [], "production never prunes workspaces itself");
            const rows = await trigger(rig);
            assert.deepEqual(rows.map((row) => row.homeSeed), [0, 0, 0], "post-prune reports seed from the active workspace");
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assert.equal(totalCalls(rig), settled, "pruning aftermath writes nothing");
            for (const seq of [195, 196, 197]) {
                assertOnActive(rig, seq);
            }
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("carry converged: full rows at live geometry produce zero native moves and no follow-up", async () => {
        const rig = await setupCarry([
            { seq: 220, ws: 0 },
            { seq: 221, ws: 0 },
            { seq: 222, ws: 0, type: 4, parent: 221 },
        ]);
        try {
            rig.logical.set(221, "ws-b");
            rig.logical.set(222, "ws-b");
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assert.equal(winOf(rig, 221).mappedInhibitCount, 1);
            assert.equal(totalCalls(rig), 0);
            const frames = rig.seqs.map((seq) => winOf(rig, seq).moveCalls.length);
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(totalCalls(rig), 0, "zero workspace writes on converged state");
            assert.deepEqual(rig.seqs.map((seq) => winOf(rig, seq).moveCalls.length), frames, "zero frame writes");
            assert.equal(hasPendingCapture(), false, "converged reply owes no follow-up capture");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    for (const locked of [false, true]) {
        for (const situation of ["converged", "pending", "refused", "blocked", "overview", "grab"] as const) {
            it(`carry teardown: ${locked ? "lock" : "disable"} releases once without moving (${situation})`, async () => {
                const rig = await setupCarry([
                    { seq: 191, ws: 0 },
                    { seq: 190, ws: 0 },
                    { seq: 192, ws: 0, type: 4, parent: 190 },
                ]);
                try {
                    const root = winOf(rig, 190);
                    const dialog = winOf(rig, 192);
                    rig.logical.set(190, "ws-b");
                    rig.logical.set(192, "ws-b");
                    await trigger(rig);
                    await answer(rig, liveRows(rig), { view: "ws-a" });
                    rig.display.modelShowPass();
                    await flushMicrotasks();
                    await drain(rig);

                    if (situation !== "converged") {
                        if (situation === "refused") {
                            root.change_workspace = (ws: WorkspaceLike): void => {
                                root.workspaceCalls.push(ws);
                                throw new Error("change_workspace refused");
                            };
                        } else if (situation === "blocked") {
                            dialog.fullscreen = true;
                        } else if (situation === "overview") {
                            overview.visible = true;
                        } else if (situation === "grab") {
                            rig.display.fire("grab-op-begin", rig.display as never, winOf(rig, 191) as never, 257 as never);
                        }
                        rig.manager.modelActivate(1);
                        if (situation === "pending") {
                            assert.ok(rig.display.laters.pendingCount() > 0, "native switch queued a redraw before teardown");
                        } else {
                            const logs = situation === "refused" ? captureWarns(rig) : captureDebugs(rig);
                            rig.display.modelShowPass();
                            await flushUntilPending(rig);
                            await answer(rig, liveRows(rig), { view: "ws-a" });
                            rig.display.modelShowPass();
                            await flushMicrotasks();
                            if (situation === "refused") {
                                assert.equal(callCount(rig, 190), 1, "the native move was refused");
                                assert.ok(logs.some((line) => line.includes("event=owned-carry-refused win=190")));
                            } else if (situation === "blocked") {
                                assert.ok(logs.some((line) => line.includes("event=owned-carry-skipped win=190 reason=fullscreen")));
                            } else {
                                assert.equal(totalCalls(rig), 0, `carry deferred by ${situation}`);
                            }
                        }
                    }

                    for (const win of [root, dialog]) {
                        assert.equal(win.mappedInhibitCount, 1, "the extension hid this window");
                        assert.equal(win.workspace, rig.manager.workspaces[0], "the window did not leave its native home");
                    }
                    const workspaces = rig.seqs.map((seq) => winOf(rig, seq).workspace);
                    const writes = totalCalls(rig);
                    rig.order.length = 0;
                    sessionMode.isLocked = locked;
                    rig.ext.disable();
                    assert.equal(__pendingGlue(), 0, "no pending GLib source");
                    assert.equal(rig.display.laters.pendingCount(), 0, "no pending compositor source");
                    await flushMicrotasks();
                    if (situation !== "converged") {
                        rig.manager.modelActivate(0);
                    }
                    rig.display.modelShowPass();
                    __flushGlue();
                    await flushMicrotasks();
                    assert.deepEqual(rig.order.sort(), ["uninhibit:190", "uninhibit:192"]);
                    assert.equal(totalCalls(rig), writes, "no native writes during or after teardown");
                    assert.deepEqual(rig.seqs.map((seq) => winOf(rig, seq).workspace), workspaces);
                    for (const win of [root, dialog]) {
                        assert.equal(win.mappedInhibitCount, 0);
                        assert.equal(win.hidden, false, "GNOME can show the released window on its native home");
                    }
                    assert.deepEqual(rig.display.inhibitViolations, []);
                } finally {
                    rig.ext.disable();
                    sessionMode.isLocked = false;
                    overview.visible = false;
                    cleanGlobal(rig.scope);
                }
            });
        }
    }

    // Mutter 51.1 regression (reviewer B1/B4): a descendant call
    // moves only its own subtree plus ancestors, never siblings.
    // The root-on-target family below therefore gathers only via
    // one root call whose cascade reaches both subtrees.
    it("carry root call: an on-target root gathers every off-target subtree in one call", async () => {
        const rig = await setupCarry([
            { seq: 310, ws: 0 },
            { seq: 311, ws: 1, type: 4, parent: 310 },
            { seq: 312, ws: 2, type: 4, parent: 311 },
            { seq: 313, ws: 1, type: 4, parent: 310 },
            { seq: 314, ws: 0, type: 4, parent: 313 },
        ]);
        try {
            const warns = captureWarns(rig);
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            for (const seq of [310, 311, 312, 313, 314]) {
                assertOnActive(rig, seq);
            }
            assert.equal(callCount(rig, 310), 1, "root called once even though it already sits on the target");
            for (const seq of [311, 312, 313, 314]) {
                assert.equal(callCount(rig, seq), 0, `window ${seq} rides the root cascade, no direct call`);
            }
            assert.equal(
                warns.filter((line) => line.includes("event=owned-carry-refused") && line.includes("win=310")).length,
                0,
                "whole-family gather lands, no refusal",
            );
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    // Reviewer B2: Mutter's traversal walks C transient pointers,
    // so a relative whose JS getter throws is still affected by
    // the root call. Preflight must recognise the throw and block
    // the actual native group, while an unrelated group gathers.
    it("carry unreadable link: a throwing transient getter blocks its native group, others gather", async () => {
        const rig = await setupCarry([
            { seq: 300, ws: 1 },
            { seq: 301, ws: 2, type: 4, parent: 300 },
            { seq: 302, ws: 1 },
        ]);
        try {
            const broken = winOf(rig, 301) as unknown as Record<string, unknown>;
            broken.get_transient_for = (): never => {
                throw new Error("transient getter unreadable");
            };
            const debugs = captureDebugs(rig);
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assertOnActive(rig, 302);
            assert.equal(callCount(rig, 302), 1, "unrelated healthy group gathers");
            assert.equal(callCount(rig, 300), 0, "root of the unreadable group is never called");
            assert.equal(callCount(rig, 301), 0, "unreadable relative is never called");
            assert.equal(winOf(rig, 300).workspace, rig.manager.workspaces[1], "root untouched");
            assert.equal(winOf(rig, 301).workspace, rig.manager.workspaces[2], "unreadable child untouched by any cascade");
            assert.equal(debugs.filter((line) => line.includes("event=owned-carry-skipped") && line.includes("win=300") && line.includes("reason=unreadable")).length, 1);
            // Re-judged on the next covering reply: still blocked,
            // and the same reason does not log again.
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assert.equal(callCount(rig, 300), 0);
            assert.equal(callCount(rig, 301), 0);
            assert.equal(winOf(rig, 301).workspace, rig.manager.workspaces[2]);
            assert.equal(debugs.filter((line) => line.includes("win=300") && line.includes("reason=unreadable")).length, 1, "same skip reason logs once per group");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    // Exact affected set corollary: override-redirect
    // descendants sit outside Mutter's DEFAULT roster, so the
    // root call cannot touch them and they must not block it -
    // even fullscreen, which would block an affected member.
    it("carry untouched descendant: an override-redirect relative neither moves nor blocks its root", async () => {
        const rig = await setupCarry([
            { seq: 320, ws: 1 },
            { seq: 321, ws: 2, type: 4, parent: 320 },
            { seq: 322, ws: 2, type: 4, parent: 320, fullscreen: true },
        ]);
        try {
            winOf(rig, 322).override_redirect = true;
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assertOnActive(rig, 320);
            assertOnActive(rig, 321);
            assert.equal(callCount(rig, 320), 1, "root gathers its affected family");
            assert.equal(callCount(rig, 321), 0, "affected dialog rides the cascade");
            assert.equal(callCount(rig, 322), 0, "override-redirect relative never called");
            assert.equal(winOf(rig, 322).workspace, rig.manager.workspaces[2], "override-redirect relative untouched");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    // Reviewer B3: the setter reenters synchronously. Retiring
    // the generation inside the first setter must abort the
    // sweep: no later group is called, no record is resurrected
    // or written, and the detailed apply never runs stale.
    it("carry generation retirement inside the setter: later groups and stale apply writes stop", async () => {
        const rig = await setupCarry([
            { seq: 330, ws: 1 },
            { seq: 331, ws: 1 },
        ]);
        try {
            rig.frameTarget.set(330, [10, 10, 300, 300]);
            rig.frameTarget.set(331, [20, 20, 300, 300]);
            const first = winOf(rig, 330);
            const original = first.change_workspace.bind(first);
            first.change_workspace = (ws: WorkspaceLike): void => {
                original(ws);
                clearRetained(rig.state);
            };
            rig.state.carryFamilies.clear();
            rig.order.length = 0;
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            await flushMicrotasks();
            assertOnActive(rig, 330);
            assert.equal(callCount(rig, 330), 1, "first group moved by Mutter before handlers retired authority");
            assert.equal(callCount(rig, 331), 0, "later group untouched after retirement");
            assert.equal(winOf(rig, 331).workspace, rig.manager.workspaces[1]);
            assert.equal(rig.order.includes("frame:330"), false, "no stale frame write for the first group");
            assert.equal(rig.order.includes("frame:331"), false, "no stale frame write for the later group");
            assert.equal(rig.state.carryFamilies.size, 0, "retirement cleared records and the aborted sweep resurrects none");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    // Target replacement inside the setter: the live active
    // workspace identity changes under the first call, so the
    // sweep must abort before writing records or touching the
    // next group. Identity, not index, is the proof.
    it("carry target replacement inside the setter: sweep aborts without record writes", async () => {
        const rig = await setupCarry([
            { seq: 340, ws: 1 },
            { seq: 341, ws: 1 },
        ]);
        try {
            rig.frameTarget.set(340, [10, 10, 300, 300]);
            rig.frameTarget.set(341, [20, 20, 300, 300]);
            const first = winOf(rig, 340);
            const original = first.change_workspace.bind(first);
            first.change_workspace = (ws: WorkspaceLike): void => {
                original(ws);
                rig.manager.activeIndex = 2;
            };
            rig.state.carryFamilies.clear();
            rig.order.length = 0;
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            await flushMicrotasks();
            assert.equal(winOf(rig, 340).workspace, rig.manager.workspaces[0], "first group landed on the phase target before replacement");
            assert.equal(callCount(rig, 340), 1);
            assert.equal(callCount(rig, 341), 0, "later group untouched after target replacement");
            assert.equal(winOf(rig, 341).workspace, rig.manager.workspaces[1]);
            assert.equal(rig.order.includes("frame:340"), false, "no stale apply writes after the aborted shown sweep");
            assert.equal(rig.order.includes("frame:341"), false);
            const record = rig.state.carryFamilies.get(first as unknown as WindowLike);
            assert.ok(record !== undefined, "pre-setter record stands");
            assert.equal(record.settledTarget, null, "no settled write after reentrancy retired the target");
            assert.equal(record.failedTarget, null, "no refusal write after reentrancy retired the target");
            assert.equal(rig.state.carryFamilies.has(winOf(rig, 341) as unknown as WindowLike), false, "later group record never created");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    // Index compaction inside the setter (a trailing workspace
    // pruned by Mutter) changes indices but not the active
    // workspace object: the identity fence still passes and the
    // next group gathers normally.
    it("carry compaction inside the setter: same active identity lets later groups gather", async () => {
        const rig = await setupCarry([
            { seq: 350, ws: 1 },
            { seq: 351, ws: 1 },
        ]);
        try {
            const first = winOf(rig, 350);
            const original = first.change_workspace.bind(first);
            first.change_workspace = (ws: WorkspaceLike): void => {
                original(ws);
                rig.manager.workspaces.splice(2, 1);
            };
            await trigger(rig);
            await answer(rig, liveRows(rig), { view: "ws-a" });
            rig.display.modelShowPass();
            await flushMicrotasks();
            await drain(rig);
            assertOnActive(rig, 350);
            assertOnActive(rig, 351);
            assert.equal(callCount(rig, 350), 1);
            assert.equal(callCount(rig, 351), 1, "later group gathers across the compaction");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });
});

// Wrap one late-added window into a rig's order log (setupCarry
// wraps only the boot roster).
function wrapOrderFor(rig: Rig, win: FakeWindow): void {
    const seq = win.stableSequence;
    const wrap = (method: "inhibit_mapped" | "uninhibit_mapped" | "activate" | "move_resize_frame" | "change_workspace"): void => {
        const original = (win[method] as (...args: never[]) => void).bind(win);
        const label = method === "move_resize_frame" ? "frame"
            : method === "inhibit_mapped" ? "inhibit"
            : method === "uninhibit_mapped" ? "uninhibit"
            : method === "change_workspace" ? "carry"
            : "activate";
        (win as unknown as Record<string, unknown>)[method] = (...args: never[]): void => {
            rig.order.push(`${label}:${seq}`);
            if (method === "change_workspace") {
                const seen = rig.inhibitedAtCarry.get(seq) ?? [];
                seen.push(win.mappedInhibitCount > 0);
                rig.inhibitedAtCarry.set(seq, seen);
            }
            original(...args);
        };
    };
    wrap("inhibit_mapped");
    wrap("uninhibit_mapped");
    wrap("activate");
    wrap("move_resize_frame");
    wrap("change_workspace");
}
