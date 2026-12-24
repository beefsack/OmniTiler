// Stage 4b-1 owned visibility: the section 5 two-phase apply
// driven through the real extension/capture loop (bootParked,
// intent gate, redraw laters), with throws injected at each
// inhibit/uninhibit/frame/focus step, stale-phase cancellation,
// grab/overview deferral convergence, every section 7 release
// path, minimised-focus refusal and the synchronous
// focus-on-hidden clear. The Shell fake records any inhibit of
// a focused family member (display.inhibitViolations).

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WindowLike, WorkspaceLike } from "gi://Meta";
import type { WorldIntentDesire, WorldIntentStore, WorldReply } from "../../ts/world-client/src/index";
import OmnitilerExtension from "../src/extension";
import { buildLiveIndex, fenceLocalAuthority, requestBind } from "../src/capture-loop";
import type { RuntimeState } from "../src/runtime-state";
import { advanceCounter, armOwnedVisibility, cancelShowSettleWait } from "../src/runtime-state";
import { createGnomeIntentGate } from "../src/world-intent";
import { __flushGlue } from "./gjs/GLib";
import { __completeNextPlannerCall, __firePrepareForSleep } from "./gjs/Gio";
import { __fireOverview, __resetMain, layoutManager, overview, sessionMode } from "./gjs/main";
import { gjsFake } from "./gjs/state";
import { FakeDisplay, FakeManager, FakeWindow } from "./support/shell-fakes";
import {
    acceptCapture,
    bootParked,
    cleanGlobal,
    flushMicrotasks,
    installFakeGlobal,
    pendingPlannerBody,
    shortcutSettings,
} from "./support/shell-harness";

class StubIntentStore implements WorldIntentStore {
    readonly enabled = true;
    desired: WorldIntentDesire[] = [];
    durable = new Map<string, string | null>();
    writeCount = 0;
    private pendingSettle: ((ok: boolean) => void) | null = null;
    private flightSnapshot: Array<readonly [string, string | null]> = [];

    isHydrated = (): boolean => true;
    seed = (): void => undefined;
    recordsForReport = (live: ReadonlySet<string>): Array<{ win: string; data: string }> =>
        [...this.durable.entries()]
            .filter(([win, data]) => live.has(win) && data !== null)
            .map(([win, data]) => ({ win, data: data as string }));
    setDesired = (desires: ReadonlyArray<WorldIntentDesire>): boolean => {
        this.desired = desires.map((d) => ({ win: d.win, data: d.data }));
        return true;
    };
    needsWrite = (): boolean => this.desired.some((d) => this.durable.get(d.win) !== d.data);
    persist = (onSettled?: (ok: boolean) => void): void => {
        this.writeCount += 1;
        this.flightSnapshot = this.desired.map((d) => [d.win, d.data] as const);
        this.pendingSettle = onSettled ?? null;
    };
    settle(ok: boolean): void {
        if (ok) {
            for (const [win, data] of this.flightSnapshot) {
                this.durable.set(win, data);
            }
        }
        const cb = this.pendingSettle;
        this.pendingSettle = null;
        cb?.(ok);
    }
    stop = (): void => undefined;
}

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
    arrP: FakeWindow;
    arrD: FakeWindow;
    depP: FakeWindow;
    depD: FakeWindow;
    state: RuntimeState;
    store: StubIntentStore;
    order: string[];
    out: string;
    ws: string;
}

function hasPendingCapture(): boolean {
    return gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed);
}

async function setup(): Promise<Rig> {
    gjsFake.reset();
    __resetMain();
    layoutManager.monitors = [{}];
    gjsFake.settings = shortcutSettings();
    const manager = new FakeManager(1);
    const ws0 = manager.workspaces[0] as WorkspaceLike;
    const arrP = new FakeWindow(71, "App", { x: 0, y: 0, width: 200, height: 200 }, ws0);
    const arrD = new FakeWindow(72, "App", { x: 210, y: 0, width: 100, height: 100 }, ws0);
    arrD.windowType = 4;
    arrD.transientForWin = arrP as unknown as WindowLike;
    const depP = new FakeWindow(73, "App", { x: 0, y: 300, width: 200, height: 200 }, ws0);
    const depD = new FakeWindow(74, "App", { x: 210, y: 300, width: 100, height: 100 }, ws0);
    depD.windowType = 4;
    depD.transientForWin = depP as unknown as WindowLike;
    const display = new FakeDisplay(manager, [arrP, arrD, depP, depD], depP);
    const scope = installFakeGlobal(display, manager);
    scope.get_pointer = (): [number, number] => [100, 400];
    const ext = new OmnitilerExtension();
    await bootParked(ext);
    const state = (ext as unknown as { _state: RuntimeState })._state;
    // Real boot ran native; switch owned mode on with the stub
    // store behind the real gate wiring (owned-mode.test pattern)
    // and arm the visibility ledger through the production helper.
    const store = new StubIntentStore();
    state.ownedMode = true;
    armOwnedVisibility(state);
    state.intentStore = store;
    state.intentGate = createGnomeIntentGate(state, store);
    assert.equal(state.visibilityArmed, true);
    // Seed: the arriving family starts ledger-hidden.
    assert.equal(state.visibility?.hideFamilyContaining(arrP as unknown as WindowLike), true);
    assert.equal(arrP.mappedInhibitCount, 1);
    assert.equal(arrD.mappedInhibitCount, 1);
    display.modelShowPass();
    // Order recording wraps (after the seed, so the log starts clean).
    const order: string[] = [];
    const wrap = (win: FakeWindow, method: "inhibit_mapped" | "uninhibit_mapped" | "activate" | "move_resize_frame"): void => {
        const original = (win[method] as (...args: never[]) => void).bind(win);
        const label = `${method === "move_resize_frame" ? "frame" : method === "inhibit_mapped" ? "inhibit" : method === "uninhibit_mapped" ? "uninhibit" : "activate"}:${win.stableSequence}`;
        (win as unknown as Record<string, unknown>)[method] = (...args: never[]): void => {
            order.push(label);
            original(...args);
        };
    };
    wrap(arrP, "uninhibit_mapped");
    wrap(arrD, "uninhibit_mapped");
    wrap(depP, "inhibit_mapped");
    wrap(depD, "inhibit_mapped");
    wrap(arrP, "move_resize_frame");
    wrap(arrP, "activate");
    return { ext, scope, display, arrP, arrD, depP, depD, state, store, order, out: "", ws: "" };
}

function scopeFromPending(rig: Rig): void {
    const inFlight = pendingPlannerBody("DescribeWorld");
    const report = inFlight.report as { windows?: Array<{ win?: string; out?: string }> };
    const row = report.windows?.find((entry) => entry.win === "71");
    assert.ok(row?.out !== undefined, "pending report carries the arriving window output");
    rig.out = row.out;
    // The owned report carries outputs, not logical ids; the
    // fake planner's workspace id for its replies is ours to pick.
    rig.ws = "ws-a";
}

async function trigger(rig: Rig): Promise<void> {
    rig.display.fire("notify::focus-window");
    // The wake idle may land while the previous round is still
    // parking (ticketed, not started): keep flushing until the
    // covering capture is actually in flight.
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

// One accepted reply carrying: arriving family shown (71 parent
// of 72), departing family hidden (73 parent of 74), a deferred
// frame for 71, and (optionally) an afterShown focus on 71.
async function answerTwoPhase(
    rig: Rig,
    opts: {
        focus?: boolean;
        intent?: WorldIntentDesire[];
        frame?: [number, number, number, number];
        obs?: string;
        memberFrame?: [number, number, number, number] | null;
    } = {},
): Promise<void> {
    const { out, ws } = rig;
    const obs = opts.obs ?? "7";
    const workspaces: WorldReply["workspaces"] = [
        { id: ws, out, bind: "", scope: { kind: "output", out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
    ];
    await acceptCapture({
        windows: [
            visRow("71", out, ws, true, opts.frame ?? [10, 10, 300, 300]),
            visRow("73", out, ws, false, null),
        ],
        workspaces,
        outputs: [{ out, view: ws, mode: "tiled", hold: "" }],
        obs,
        intentDesired: opts.intent ?? [],
        ...(opts.focus === true
            ? {
                focusRequest: {
                    id: "focus-71", target: "71", rev: obs, cause: "explicit-command" as const, out, ws, cmdSeq: "7",
                    afterShown: {
                        op: "op-71", obs,
                        members: [{ win: "71", out, ws, frame: opts.memberFrame ?? null }],
                        views: [{ out, ws }],
                        selected: [{ out, ws }],
                        departing: [],
                    },
                },
            }
            : {}),
    });
}

// Drive one full two-phase round and land in the hidden-departed state.
async function convergeHidden(rig: Rig): Promise<void> {
    await trigger(rig);
    await answerTwoPhase(rig, { focus: true });
    rig.display.modelShowPass();
    await flushMicrotasks();
    assert.equal(rig.depP.mappedInhibitCount, 1);
    assert.equal(rig.depD.mappedInhibitCount, 1);
    assert.equal(rig.arrP.mappedInhibitCount, 0);
    assert.deepEqual(rig.display.inhibitViolations, []);
}

let drainObsSeq = 900;

// The reply core actually sends after convergence: controlled
// visibility rows for every window at its current ledger
// state, frames at live geometry.
function currentFullRows(rig: Rig): NonNullable<Parameters<typeof acceptCapture>[0]> {
    const entries: Array<[string, FakeWindow]> = [["71", rig.arrP], ["72", rig.arrD], ["73", rig.depP], ["74", rig.depD]];
    return {
        windows: entries.map(([id, win]) => {
            const rect = win.get_frame_rect();
            const suppressed = rig.state.visibility?.isLedgered(win as unknown as WindowLike) === true;
            return visRow(id, rig.out, rig.ws, !suppressed, [rect.x, rect.y, rect.width, rect.height]);
        }),
        workspaces: [
            { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
        ],
        outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
        obs: String(drainObsSeq += 1),
    };
}

// Assert a follow-up capture is actually owed, then answer it
// with full level-triggered rows at current live state.
async function drainFollowup(rig: Rig): Promise<void> {
    __flushGlue();
    await flushMicrotasks();
    assert.ok(hasPendingCapture(), "a follow-up capture is owed");
    await acceptCapture(currentFullRows(rig));
    __flushGlue();
    await flushMicrotasks();
}

// Lenient drain for the one path that owes nothing by design
// (a failed intent write wakes only an already-owed capture).
async function drainIfPending(): Promise<void> {
    __flushGlue();
    await flushMicrotasks();
    if (hasPendingCapture()) {
        await acceptCapture();
        __flushGlue();
        await flushMicrotasks();
    }
}

function plainRow(
    win: string,
    out: string,
    ws: string,
    frame: [number, number, number, number] | null,
): WorldReply["windows"][number] {
    return {
        win, out, ws, alloc: null, frame,
        frame_auth: frame !== null ? "controlled" : "untouched",
        frame_hold: "", member_auth: "controlled", member_hold: "",
        frame_op: "", floating: false, float_origin: "", cmdSeq: null,
        visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
    };
}

// Record unset_input_focus calls in the rig order log.
function wrapUnsetFocus(rig: Rig): void {
    const original = rig.display.unset_input_focus.bind(rig.display);
    rig.display.unset_input_focus = (time: number): void => {
        rig.order.push("unset-focus");
        original(time);
    };
}

function counts(rig: Rig): { arrP: number; arrD: number; depP: number; depD: number } {
    return {
        arrP: rig.arrP.mappedInhibitCount,
        arrD: rig.arrD.mappedInhibitCount,
        depP: rig.depP.mappedInhibitCount,
        depD: rig.depD.mappedInhibitCount,
    };
}

describe("owned two-phase apply ordering", () => {
    it("shows arrivals, writes frames, spends focus, then inhibits departures parent-first", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true });
            // Phase 1 landed synchronously inside the gate: the
            // arriving family is uninhibited deepest-first, but
            // no frame, focus or departing hide has happened yet.
            assert.deepEqual(rig.order, ["uninhibit:72", "uninhibit:71"]);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            assert.deepEqual(rig.arrP.moveCalls, []);
            assert.equal(rig.arrP.activated, false);
            // One redraw: the show pass clears raw-hidden, then
            // the before-redraw later runs phase 2.
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.order, [
                "uninhibit:72", "uninhibit:71",
                "frame:71", "activate:71",
                "inhibit:73", "inhibit:74",
            ]);
            assert.deepEqual(rig.arrP.moveCalls, [[false, 10, 10, 300, 300]]);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            // Focus sat on the departing parent: the hide cleared
            // it before inhibiting (no focused-family violation).
            assert.equal(rig.display.focus, null);
            assert.deepEqual(rig.display.inhibitViolations, []);
            // Phase 2 produced its follow-up capture unbidden.
            await drainFollowup(rig);
            assert.equal(rig.arrP.moveCalls.length, 1, "no duplicate frame write on the follow-up");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("focus landing on a ledger-hidden window clears synchronously in the handler", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            rig.display.focus = rig.depP;
            rig.display.fire("notify::focus-window");
            // No flush, no capture: the clear already happened.
            assert.equal(rig.display.focus, null);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("refuses a minimised focus target without activating or unminimising it", async () => {
        const rig = await setup();
        try {
            rig.arrP.minimized = true;
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.arrP.activated, false, "activate would unminimise: never called");
            assert.equal(rig.arrP.minimized, true);
            const feedback = rig.state.retained.focus.find((row) => row.target === "71");
            assert.deepEqual(feedback?.disposition, { kind: "not-called", reason: "focus-show-blocked" });
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });
});

describe("owned two-phase stale phases", () => {
    it("a native invalidation past the phase-1 watermark cancels the pending second phase", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true });
            assert.deepEqual(rig.order, ["uninhibit:72", "uninhibit:71"], "phase 1 of the first reply landed");
            // A newer invalidation lands before the redraw (the
            // same floor advance a structural event performs):
            // the resumed phase must recheck and drop unwritten.
            assert.ok(rig.state.client !== null);
            rig.state.client.noteNativeInvalid(advanceCounter(rig.state, "invalid"));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.arrP.moveCalls, [], "the stale phase never wrote its deferred frame");
            assert.equal(rig.arrP.activated, false, "the stale phase never spent its focus");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            assert.deepEqual(rig.display.inhibitViolations, []);
            // The dropped phase still recaptured for fresh facts.
            await drainFollowup(rig);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("disable before the redraw cancels the second phase and releases", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true });
            rig.ext.disable();
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.arrP.moveCalls, []);
            assert.equal(rig.arrP.activated, false);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            cleanGlobal(rig.scope);
        }
    });
});

describe("owned two-phase intent gate", () => {
    it("an intent write failure hides and shows nothing until a later reply lands it", async () => {
        const rig = await setup();
        try {
            const intent = [{ win: "71", data: "bytes-a" }];
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true, intent });
            await flushMicrotasks();
            assert.equal(rig.store.writeCount, 1, "gate holds the whole apply behind the write");
            assert.deepEqual(rig.order, [], "nothing shown, framed, focused or hidden while held");
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 });
            rig.store.settle(false);
            await flushMicrotasks();
            assert.deepEqual(rig.order, [], "failed write: still nothing applied");
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 });
            await drainIfPending();
            // The next accepted reply retries the covering write;
            // landing it releases phase 1.
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true, intent });
            await flushMicrotasks();
            assert.equal(rig.store.writeCount, 2);
            rig.store.settle(true);
            await flushMicrotasks();
            assert.deepEqual(rig.order, ["uninhibit:72", "uninhibit:71"]);
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            assert.deepEqual(rig.display.inhibitViolations, []);
            await drainFollowup(rig);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });
});

describe("owned two-phase deferral predicate", () => {
    it("defers during a native grab and converges on grab-op-end", async () => {
        const rig = await setup();
        try {
            rig.display.focus = rig.depP;
            rig.display.fire("grab-op-begin", rig.display as never, rig.depP as never, 257 as never);
            assert.equal(rig.state.grabWindow, rig.depP as unknown as WindowLike);
            __flushGlue();
            await flushMicrotasks();
            assert.ok(hasPendingCapture(), "the grab's covering capture is in flight");
            scopeFromPending(rig);
            await answerTwoPhase(rig, { focus: true });
            await flushMicrotasks();
            assert.deepEqual(rig.order, [], "grab held: no shows, frames, focus or hides");
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 });
            rig.display.fire("grab-op-end", rig.display as never, rig.depP as never, 257 as never);
            assert.equal(rig.state.grabWindow, null);
            __flushGlue();
            await flushMicrotasks();
            assert.ok(hasPendingCapture(), "grab-op-end drives the converging capture");
            scopeFromPending(rig);
            await answerTwoPhase(rig, { focus: true });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            assert.deepEqual(rig.display.inhibitViolations, []);
            await drainFollowup(rig);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("defers while the overview is visible and converges on overview-hidden", async () => {
        const rig = await setup();
        try {
            overview.visible = true;
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true });
            await flushMicrotasks();
            assert.deepEqual(rig.order, [], "overview visible: nothing applied");
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 });
            overview.visible = false;
            __fireOverview("hidden");
            await flushMicrotasks();
            assert.ok(hasPendingCapture(), "overview-hidden re-captures directly");
            await answerTwoPhase(rig, { focus: true });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            assert.deepEqual(rig.display.inhibitViolations, []);
            await drainFollowup(rig);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });
});

describe("owned two-phase throw injection", () => {
    const steps: Array<{ name: string; arm: (rig: Rig) => void }> = [
        {
            name: "arriving dialog uninhibit throws",
            arm: (rig) => strike(rig.arrD, "uninhibit_mapped"),
        },
        {
            name: "arriving parent uninhibit throws",
            arm: (rig) => strike(rig.arrP, "uninhibit_mapped"),
        },
        {
            name: "departing parent inhibit throws",
            arm: (rig) => strike(rig.depP, "inhibit_mapped"),
        },
        {
            name: "departing dialog inhibit throws",
            arm: (rig) => strike(rig.depD, "inhibit_mapped"),
        },
        {
            name: "arriving frame write throws",
            arm: (rig) => strike(rig.arrP, "move_resize_frame"),
        },
        {
            name: "focus activate throws",
            arm: (rig) => strike(rig.arrP, "activate"),
        },
    ];

    function strike(
        win: FakeWindow,
        method: "inhibit_mapped" | "uninhibit_mapped" | "activate" | "move_resize_frame",
    ): { disarm: () => void } {
        const current = (win as unknown as Record<string, unknown>)[method] as (...args: never[]) => void;
        let strikes = 1;
        (win as unknown as Record<string, unknown>)[method] = (...args: never[]): void => {
            if (strikes > 0) {
                strikes -= 1;
                throw new Error(`injected ${method} failure`);
            }
            current(...args);
        };
        return { disarm: (): void => { strikes = 0; } };
    }

    for (const step of steps) {
        it(`keeps the modal invariant when ${step.name}, then converges`, async () => {
            const rig = await setup();
            try {
                step.arm(rig);
                await trigger(rig);
                await answerTwoPhase(rig, { focus: true });
                rig.display.modelShowPass();
                await flushMicrotasks();
                const mid = counts(rig);
                assert.deepEqual(rig.display.inhibitViolations, [], "no hidden modal under a visible parent");
                // The crash shape, directionally: a hidden dialog
                // always has its parent hidden too. The converse
                // partials (a shown dialog over a still-hidden
                // parent after a throwing uninhibit) cannot crash
                // and converge on the next capture.
                if (mid.arrD === 1) {
                    assert.equal(mid.arrP, 1, "hidden arriving dialog implies hidden parent");
                }
                if (mid.depD === 1) {
                    assert.equal(mid.depP, 1, "hidden departing dialog implies hidden parent");
                }
                if (mid.arrP === 1) {
                    // The arrival bracket sits on the post-write
                    // frame; a failed arrival show never frames.
                    assert.deepEqual(rig.arrP.moveCalls, [], "no deferred frame after a failed arrival show");
                }
                // The thrown apply still produced its follow-up capture.
                __flushGlue();
                await flushMicrotasks();
                assert.ok(hasPendingCapture(), "recapture after the throw");
                await acceptCapture();
                await flushMicrotasks();
                // Convergence: same targets reissued on a fresh capture.
                await trigger(rig);
                await answerTwoPhase(rig, { focus: true });
                rig.display.modelShowPass();
                await flushMicrotasks();
                assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
                assert.deepEqual(rig.display.inhibitViolations, []);
                await drainFollowup(rig);
            } finally {
                rig.ext.disable();
                cleanGlobal(rig.scope);
            }
        });
    }
});

describe("owned visibility release paths", () => {
    it("disable releases the ledger and sweeps", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            rig.ext.disable();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("lock (disable while locked) releases the ledger", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            sessionMode.isLocked = true;
            rig.ext.disable();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
        } finally {
            sessionMode.isLocked = false;
            cleanGlobal(rig.scope);
        }
    });

    it("logind PrepareForSleep releases through the real subscription", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            __firePrepareForSleep(true);
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("broker session loss releases through the fence", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const notify = (rig.state.client as unknown as {
                onSessionLost?: (reason: string) => void;
            }).onSessionLost;
            assert.equal(typeof notify, "function");
            notify?.("planner-vanished");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("transport timeout releases the ledger and rebinds", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const notify = (rig.state.client as unknown as {
                onTransportFailure?: (method: string, kind: string) => void;
            }).onTransportFailure;
            assert.equal(typeof notify, "function");
            notify?.("DescribeWorld", "timeout");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("a rebind fence stays hidden, then releases at the 5 s deadline", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            fenceLocalAuthority(rig.state, "rebind");
            assert.equal(rig.depP.mappedInhibitCount, 1, "rebind reasons stay hidden inside the deadline");
            assert.equal(rig.depD.mappedInhibitCount, 1);
            __flushGlue();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("enable arms owned visibility before the sweep drains a leaked count", async () => {
        const rig = await setup();
        try {
            // Simulate a previous enable's leaked count, then the
            // arm-before-sweep pairing every enable now runs.
            rig.arrP.mappedInhibitCount = 1;
            rig.state.visibilityArmed = false;
            armOwnedVisibility(rig.state);
            assert.equal(rig.state.visibilityArmed, true);
            rig.state.visibility?.releaseAllAndSweep("enable");
            assert.equal(rig.arrP.mappedInhibitCount, 0);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });
});

describe("owned release and supersede fences (review B1/B2)", () => {
    it("a transport release between phase 1 and redraw cancels the pending phase 2", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            rig.order.length = 0;
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true });
            // Phase 2 is parked behind the redraw later.
            (rig.state.client as unknown as { onTransportFailure(method: string, kind: string): void }).onTransportFailure("DescribeWorld", "timeout");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "release shows every ledgered family");
            rig.order.length = 0;
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.order, [], "nothing re-hides or re-frames after the release");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            assert.equal(rig.arrP.moveCalls.length, 1, "only the converged frame was ever written");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("a release while the intent gate holds also fences the held apply", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true, intent: [{ win: "71", data: "bytes-a" }] });
            await flushMicrotasks();
            assert.deepEqual(rig.order, [], "held behind the intent write");
            (rig.state.client as unknown as { onTransportFailure(method: string, kind: string): void }).onTransportFailure("DescribeWorld", "timeout");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            rig.order.length = 0;
            rig.store.settle(true);
            await flushMicrotasks();
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.order, [], "the held apply was fenced by the release floor");
            assert.deepEqual(rig.arrP.moveCalls, []);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            await drainIfPending();
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    // Complete the parked wake so the next capture scope parks,
    // superseding whatever phase is pending.
    async function driveNextCapture(rig: Rig): Promise<void> {
        cancelShowSettleWait(rig.state);
        const wait = pendingPlannerBody("WaitWorldWake");
        assert.equal(__completeNextPlannerCall(JSON.stringify({ v: 4, outcome: "wake", gen: wait["gen"], cursor: "9" }), "WaitWorldWake"), true);
        await flushMicrotasks();
        __flushGlue();
        await flushMicrotasks();
        rig.display.fire("notify::focus-window");
        __flushGlue();
        await flushMicrotasks();
        // The wake-started capture re-arms a show-settle wait for
        // the freshly shown family; release it so the capture
        // proceeds to its DescribeWorld call.
        rig.display.modelShowPass();
        await flushMicrotasks();
        scopeFromPending(rig);
    }

    it("a newer rows-less reply cancels the pending phase 2 and writes its frame once, synchronously", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true });
            assert.deepEqual(rig.order, ["uninhibit:72", "uninhibit:71"]);
            rig.order.length = 0;
            await driveNextCapture(rig);
            await acceptCapture({
                windows: [plainRow("71", rig.out, rig.ws, [20, 20, 310, 310])],
                workspaces: [],
                outputs: [],
                obs: "8",
            });
            assert.deepEqual(rig.arrP.moveCalls, [[false, 20, 20, 310, 310]], "newer frame written sync, exactly once");
            rig.order.length = 0;
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.arrP.moveCalls, [[false, 20, 20, 310, 310]], "the cancelled phase 2 never rewrites");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "the cancelled phase 2 never hides");
            assert.deepEqual(rig.order, []);
            await drainFollowup(rig);
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("a newer reply with rows supersedes the pending phase 2; only the newer frame lands", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true });
            rig.order.length = 0;
            await driveNextCapture(rig);
            await answerTwoPhase(rig, {
                focus: true,
                frame: [20, 20, 310, 310],
                obs: "8",
                memberFrame: [20, 20, 310, 310],
            });
            rig.order.length = 0;
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.arrP.moveCalls, [[false, 20, 20, 310, 310]], "old phase cancelled, new frame written once");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            assert.equal(rig.arrP.activated, true);
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("an overview starting between phase 1 and redraw defers phase 2, then converges", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true });
            rig.order.length = 0;
            // Seam: setting visible without firing "showing"
            // isolates the phase-2 predicate (the real signal
            // also advances the floor, fencing via watermark).
            overview.visible = true;
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.order, [], "phase 2 writes nothing under the overview");
            assert.deepEqual(rig.arrP.moveCalls, []);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            overview.visible = false;
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("a grab between phase 1 and redraw defers phase 2 (predicate seam), then converges", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true });
            rig.order.length = 0;
            // Seam: the real grab-op-begin signal raises the
            // invalid floor first (covered at phase 1); setting
            // grabWindow directly isolates the phase-2 predicate.
            rig.state.grabWindow = rig.depP;
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.order, [], "phase 2 writes nothing during a grab");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            rig.state.grabWindow = null;
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            cleanGlobal(rig.scope);
        }
    });
});

describe("owned step 4 stale focus and core evidence items", () => {
    function heldDepRow(rig: Rig): WorldReply["windows"][number] {
        return { ...visRow("73", rig.out, rig.ws, false, null), visibility_auth: "untouched" };
    }

    it("empty target: focus on a held-auth row is kept (step 4 stays narrow)", async () => {
        const rig = await setup();
        try {
            rig.display.focus = rig.depP;
            wrapUnsetFocus(rig);
            await trigger(rig);
            await acceptCapture({
                windows: [visRow("71", rig.out, rig.ws, true, null), heldDepRow(rig)],
                workspaces: [
                    { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
                obs: "7",
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.display.focus, rig.depP, "held-auth focused window keeps focus");
            assert.deepEqual(rig.order, ["uninhibit:72", "uninhibit:71"], "no step-4 unset for a held row");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "the held-auth row was never hidden by us");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("refused target: held-row focus is kept after the refusal", async () => {
        const rig = await setup();
        try {
            rig.arrP.minimized = true;
            rig.display.focus = rig.depP;
            wrapUnsetFocus(rig);
            await trigger(rig);
            await acceptCapture({
                windows: [visRow("71", rig.out, rig.ws, true, [10, 10, 300, 300]), heldDepRow(rig)],
                workspaces: [
                    { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
                obs: "7",
                focusRequest: {
                    id: "focus-71", target: "71", rev: "7", cause: "explicit-command", out: rig.out, ws: rig.ws, cmdSeq: "7",
                    afterShown: {
                        op: "op-71", obs: "7",
                        members: [{ win: "71", out: rig.out, ws: rig.ws, frame: null }],
                        views: [{ out: rig.out, ws: rig.ws }],
                        selected: [{ out: rig.out, ws: rig.ws }],
                        departing: [],
                    },
                },
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.arrP.activated, false, "minimised target refused in owned mode");
            assert.equal(rig.display.focus, rig.depP, "held-row focus survives the refusal");
            assert.ok(!rig.order.includes("unset-focus"), "no step-4 unset for a held row");
            assert.equal(rig.depP.mappedInhibitCount, 0);
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("empty target: sticky focused window keeps focus", async () => {
        const rig = await setup();
        try {
            rig.depP.onAllWorkspaces = true;
            rig.display.focus = rig.depP;
            wrapUnsetFocus(rig);
            await trigger(rig);
            await acceptCapture({
                windows: [visRow("71", rig.out, rig.ws, true, null), plainRow("73", rig.out, rig.ws, null)],
                workspaces: [
                    { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
                obs: "7",
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.display.focus, rig.depP, "sticky focused window keeps focus");
            assert.ok(!rig.order.includes("unset-focus"), "no step-4 unset for a sticky window");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("empty target: ledger-hidden focused window unsets by live proof", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            wrapUnsetFocus(rig);
            await trigger(rig);
            // Set focus after trigger's own focus-window fire
            // (whose handler clears focus-on-hidden itself);
            // only the phase-2 step-4 proof can unset now.
            rig.display.focus = rig.depP;
            rig.order.length = 0;
            await acceptCapture({
                windows: [visRow("71", rig.out, rig.ws, true, null)],
                workspaces: [
                    { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
                obs: "8",
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.display.focus, null, "focus on our hidden window was unset by ledger proof");
            assert.deepEqual(rig.order, ["unset-focus"]);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "already hidden, not re-hidden");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("empty target: actively-hidden focused window unsets before the hide", async () => {
        const rig = await setup();
        try {
            rig.display.focus = rig.depP;
            wrapUnsetFocus(rig);
            await trigger(rig);
            await acceptCapture({
                windows: [visRow("71", rig.out, rig.ws, true, null), visRow("73", rig.out, rig.ws, false, null)],
                workspaces: [
                    { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
                obs: "7",
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.display.focus, null);
            assert.ok(rig.order.indexOf("unset-focus") >= 0 && rig.order.indexOf("unset-focus") < rig.order.indexOf("inhibit:73"), "unset precedes the departing hide");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("focus on an already-hidden fullscreen window is cleared by step 4 proof", async () => {
        const rig = await setup();
        try {
            rig.depP.fullscreen = true;
            wrapUnsetFocus(rig);
            await trigger(rig);
            // Seam: ledger membership by hand (a fullscreen
            // hide may refuse through the family path; the
            // proof arm reads the ledger directly). Focus is
            // set after trigger's own focus-window fire.
            (rig.state.visibility as unknown as { ledger: Set<unknown> }).ledger.add(rig.depP);
            rig.depP.mappedInhibitCount = 1;
            rig.display.focus = rig.depP;
            rig.order.length = 0;
            await acceptCapture({
                windows: [visRow("71", rig.out, rig.ws, true, null)],
                workspaces: [
                    { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
                obs: "8",
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.display.focus, null, "fullscreen focus on a hidden window is cleared");
            assert.deepEqual(rig.order, ["uninhibit:72", "uninhibit:71", "unset-focus"]);
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("a same-output send-with-follow transfer writes its frame at the live home; the focus spend lands", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            await acceptCapture({
                windows: [
                    visRow("71", rig.out, rig.ws, true, [10, 10, 300, 300]),
                    visRow("73", rig.out, rig.ws, false, null),
                ],
                workspaces: [
                    { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
                transfers: [
                    { op: "op-t1", kind: "window", win: "71", out: rig.out, ws: rig.ws, follow: true, held: false, cmdSeq: null, parent: null },
                ],
                obs: "7",
                focusRequest: {
                    id: "focus-71", target: "71", rev: "7", cause: "explicit-command", out: rig.out, ws: rig.ws, cmdSeq: "7",
                    afterShown: {
                        op: "op-71", obs: "7",
                        members: [{ win: "71", out: rig.out, ws: rig.ws, frame: [10, 10, 300, 300] }],
                        views: [{ out: rig.out, ws: rig.ws }],
                        selected: [{ out: rig.out, ws: rig.ws }],
                        departing: [],
                    },
                },
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.arrP.moveCalls, [[false, 10, 10, 300, 300]], "transfer does not veto the owned same-output frame");
            assert.equal(rig.arrP.activated, true, "the afterShown focus spends against the written frame");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("the owned spend covers follow focus with no native view activation pending", async () => {
        const rig = await setup();
        try {
            // Arriving family already shown by us; the follow
            // focus spends on the sync path directly. (No claim
            // here about flight retirement: core does not retire
            // send flights without a member receipt in owned
            // mode - see the stage-4 row leftovers.)
            rig.state.visibility!.showFamilyContaining(rig.arrP);
            rig.display.modelShowPass();
            await flushMicrotasks();
            rig.order.length = 0;
            await trigger(rig);
            await acceptCapture({
                windows: [plainRow("71", rig.out, rig.ws, null)],
                workspaces: [
                    { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
                obs: "8",
                focusRequest: {
                    id: "focus-71", target: "71", rev: "8", cause: "explicit-command", out: rig.out, ws: rig.ws, cmdSeq: "8",
                    afterShown: {
                        op: "op-71", obs: "8",
                        members: [{ win: "71", out: rig.out, ws: rig.ws, frame: null }],
                        views: [{ out: rig.out, ws: rig.ws }],
                        selected: [{ out: rig.out, ws: rig.ws }],
                        departing: [],
                    },
                },
            });
            await flushMicrotasks();
            assert.equal(rig.arrP.activated, true);
            const row = rig.state.retained?.focus.find((r) => r.target === "71");
            assert.equal(row?.disposition.kind, "called");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("a minimised ordinary focus target is refused in owned mode", async () => {
        const rig = await setup();
        try {
            rig.arrP.minimized = true;
            await trigger(rig);
            await acceptCapture({
                windows: [plainRow("71", rig.out, rig.ws, null)],
                workspaces: [
                    { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
                obs: "8",
                focusRequest: {
                    id: "focus-71", target: "71", rev: "8", cause: "explicit-command", out: rig.out, ws: rig.ws, cmdSeq: "8",
                    afterShown: null,
                },
            });
            await flushMicrotasks();
            assert.equal(rig.arrP.activated, false);
            const row = rig.state.retained?.focus.find((r) => r.target === "71");
            assert.equal(row?.disposition.kind, "not-called");
            assert.equal(row?.disposition.reason, "focus-show-blocked");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("a modal dialog landing focus on a hidden family member is cleared", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            rig.display.focus = rig.depD;
            rig.display.fire("notify::focus-window");
            assert.equal(rig.display.focus, null, "focus-on-hidden cleared synchronously");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    for (const variant of ["throw", "stick"] as const) {
        it(`clear-focus ${variant === "throw" ? "throwing" : "sticking"} refuses the hide, then a retry converges`, async () => {
            const rig = await setup();
            try {
                const original = rig.display.unset_input_focus.bind(rig.display);
                if (variant === "throw") {
                    rig.display.unset_input_focus = (): void => {
                        throw new Error("unset refused");
                    };
                } else {
                    rig.display.unset_input_focus = (): void => undefined;
                }
                await trigger(rig);
                await answerTwoPhase(rig, { focus: true });
                rig.display.modelShowPass();
                await flushMicrotasks();
                assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "hide refused while focus cannot clear");
                assert.equal(rig.display.focus, rig.depP, "focus still on the departing parent");
                assert.deepEqual(rig.display.inhibitViolations, []);
                rig.display.unset_input_focus = original;
                await trigger(rig);
                await answerTwoPhase(rig, { focus: true });
                rig.display.modelShowPass();
                await flushMicrotasks();
                assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
                assert.equal(rig.display.focus, null);
                assert.deepEqual(rig.display.inhibitViolations, []);
            } finally {
                cleanGlobal(rig.scope);
            }
        });
    }
});

describe("owned quiescence with full level-triggered rows", () => {
    let obsSeq = 500;
    function liveFrame(win: FakeWindow): [number, number, number, number] {
        const rect = win.get_frame_rect();
        return [rect.x, rect.y, rect.width, rect.height];
    }
    // A reply as core sends it with levelTriggeredVisibility:
    // a controlled visibility row for EVERY window on EVERY
    // publication, frames at current live geometry.
    function fullRowsReply(rig: Rig, shown: Record<string, boolean>): NonNullable<Parameters<typeof acceptCapture>[0]> {
        const entries: Array<[string, FakeWindow]> = [["71", rig.arrP], ["72", rig.arrD], ["73", rig.depP], ["74", rig.depD]];
        return {
            windows: entries.map(([id, win]) => visRow(id, rig.out, rig.ws, shown[id] === true, liveFrame(win))),
            workspaces: [
                { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
            obs: String(obsSeq += 1),
        };
    }
    function describeCompletions(): number {
        return gjsFake.plannerCalls.filter((c) => c.method === "DescribeWorld" && c.completed).length;
    }
    async function assertQuiescent(rig: Rig, label: string): Promise<void> {
        __flushGlue();
        await flushMicrotasks();
        assert.equal(rig.state.capturePending, false, `${label}: no capture ticket`);
        assert.equal(rig.state.captureWakeId, null, `${label}: no scheduled capture wake`);
        assert.equal(rig.state.ownedPhase2Cancel, null, `${label}: no pending phase 2`);
        assert.equal(hasPendingCapture(), false, `${label}: no capture in flight`);
    }

    it("(a) full level-triggered rows after convergence reach quiescence with exact capture counts", async () => {
        const rig = await setup();
        try {
            const base = describeCompletions();
            const targets = { "71": true, "72": true, "73": false, "74": false };
            // Real switch: arriving ledger-hidden, departing shown.
            await trigger(rig);
            await acceptCapture(fullRowsReply(rig, targets));
            rig.order.length = 0;
            rig.display.modelShowPass();
            await flushMicrotasks();
            // Phase 2 hid the departing family and woke one
            // follow-up capture; answer it with the same full
            // rows (converged) and require it to go quiet.
            __flushGlue();
            await flushMicrotasks();
            scopeFromPending(rig);
            await acceptCapture(fullRowsReply(rig, targets));
            await flushMicrotasks();
            assert.equal(describeCompletions() - base, 2, "exactly the switch capture plus one follow-up");
            await assertQuiescent(rig, "converged full-row reply");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("(b) a persistently refused hide does not spin: one progress follow-up, then quiet", async () => {
        const rig = await setup();
        try {
            // Departing parent unreadable: every hide attempt
            // refuses before inhibiting anything.
            rig.depP.is_mapped_inhibited = (): boolean => {
                throw new Error("unreadable");
            };
            const base = describeCompletions();
            const targets = { "71": true, "72": true, "73": false, "74": false };
            await trigger(rig);
            await acceptCapture(fullRowsReply(rig, targets));
            rig.display.modelShowPass();
            await flushMicrotasks();
            // Phase 1 showed the arriving family (progress), so
            // exactly one follow-up capture runs; its refused
            // phase 2 changes nothing and must not wake again.
            __flushGlue();
            await flushMicrotasks();
            scopeFromPending(rig);
            await acceptCapture(fullRowsReply(rig, targets));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(describeCompletions() - base, 2, "switch capture plus the single progress follow-up");
            await assertQuiescent(rig, "refused-hide reply");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "departing family never hid");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("(c) a real switch with full rows runs both phases, spends focus, then goes quiet", async () => {
        const rig = await setup();
        try {
            const base = describeCompletions();
            const targets = { "71": true, "72": true, "73": false, "74": false };
            await trigger(rig);
            const reply = fullRowsReply(rig, targets);
            const obs = reply.obs ?? "0";
            await acceptCapture({
                ...reply,
                windows: [visRow("71", rig.out, rig.ws, true, [10, 10, 300, 300]), ...(reply.windows ?? []).slice(1)],
                focusRequest: {
                    id: "focus-71", target: "71", rev: obs, cause: "explicit-command", out: rig.out, ws: rig.ws, cmdSeq: "7",
                    afterShown: {
                        op: "op-71", obs,
                        members: [{ win: "71", out: rig.out, ws: rig.ws, frame: [10, 10, 300, 300] }],
                        views: [{ out: rig.out, ws: rig.ws }],
                        selected: [{ out: rig.out, ws: rig.ws }],
                        departing: [],
                    },
                },
            });
            assert.deepEqual(rig.order, ["uninhibit:72", "uninhibit:71"], "phase 1 shows only");
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.order.slice(2), ["frame:71", "activate:71", "inhibit:73", "inhibit:74"], "phase 2 writes frame, spends focus, then hides parent-first");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            __flushGlue();
            await flushMicrotasks();
            scopeFromPending(rig);
            await acceptCapture(fullRowsReply(rig, targets));
            await flushMicrotasks();
            assert.equal(describeCompletions() - base, 2, "exactly the switch capture plus one follow-up");
            await assertQuiescent(rig, "post-switch full-row reply");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    // Unseed the arriving family so phase 1 releases nothing:
    // the split then comes from the departing side alone.
    async function unseedArriving(rig: Rig): Promise<void> {
        rig.state.visibility!.showFamilyContaining(rig.arrP);
        rig.display.modelShowPass();
        await flushMicrotasks();
        rig.order.length = 0;
    }

    async function assertFollowupPending(rig: Rig, label: string): Promise<void> {
        __flushGlue();
        await flushMicrotasks();
        assert.ok(hasPendingCapture(), `${label}: follow-up capture is pending`);
        scopeFromPending(rig);
    }

    it("phase 2 whose only change is a state write wakes exactly once", async () => {
        const rig = await setup();
        try {
            await unseedArriving(rig);
            rig.depP.is_mapped_inhibited = (): boolean => {
                throw new Error("unreadable");
            };
            const base = describeCompletions();
            const targets = { "71": true, "72": true, "73": false, "74": false };
            await trigger(rig);
            const reply = fullRowsReply(rig, targets);
            const withState = {
                ...reply,
                windows: (reply.windows ?? []).map((row, index) => index === 0
                    ? { ...row, state: [{ property: "maximized" as const, value: true, auth: "controlled" as const, reason: "" as const, cmdSeq: null }] }
                    : row),
            };
            await acceptCapture(withState);
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.arrP.is_maximized(), true, "state write landed in phase 2");
            await assertFollowupPending(rig, "state-write phase 2");
            await acceptCapture(withState);
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(describeCompletions() - base, 2, "switch capture plus the state-write follow-up");
            await assertQuiescent(rig, "state already at target");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("phase 2 whose only change is a called focus wakes exactly once", async () => {
        const rig = await setup();
        try {
            await unseedArriving(rig);
            rig.depP.is_mapped_inhibited = (): boolean => {
                throw new Error("unreadable");
            };
            const base = describeCompletions();
            const targets = { "71": true, "72": true, "73": false, "74": false };
            await trigger(rig);
            const reply = fullRowsReply(rig, targets);
            const obs = reply.obs ?? "0";
            const withFocus = {
                ...reply,
                focusRequest: {
                    id: "focus-71", target: "71", rev: obs, cause: "explicit-command" as const, out: rig.out, ws: rig.ws, cmdSeq: "7",
                    afterShown: {
                        op: "op-71", obs,
                        members: [{ win: "71", out: rig.out, ws: rig.ws, frame: null }],
                        views: [{ out: rig.out, ws: rig.ws }],
                        selected: [{ out: rig.out, ws: rig.ws }],
                        departing: [],
                    },
                },
            };
            await acceptCapture(withFocus);
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.arrP.activated, true, "focus spend called in phase 2");
            await assertFollowupPending(rig, "focus-call phase 2");
            await acceptCapture(fullRowsReply(rig, targets));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(describeCompletions() - base, 2, "switch capture plus the focus-call follow-up");
            await assertQuiescent(rig, "refused-hide follow-up");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("an apply throwing in phase 2 with no ledger or frame change recaptures", async () => {
        const rig = await setup();
        try {
            await unseedArriving(rig);
            rig.depP.is_mapped_inhibited = (): boolean => {
                throw new Error("unreadable");
            };
            const base = describeCompletions();
            const targets = { "71": true, "72": true, "73": false, "74": false };
            await trigger(rig);
            await acceptCapture(fullRowsReply(rig, targets));
            // Seam: the hide-refused debug in the owned phased
            // block throws out of the apply (no hide, no frame
            // write lands first: all frames already at target).
            const originalDebug = rig.state.log.debug.bind(rig.state.log);
            rig.state.log.debug = (): void => {
                throw new Error("log boom");
            };
            rig.display.modelShowPass();
            await flushMicrotasks();
            rig.state.log.debug = originalDebug;
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "throw landed nothing");
            await assertFollowupPending(rig, "thrown phase 2");
            assert.equal(describeCompletions() - base, 1, "only the switch capture completed; the follow-up is owed");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("refused focus plus refused hide stays quiet after the progress follow-up", async () => {
        const rig = await setup();
        try {
            rig.arrP.minimized = true;
            rig.depP.is_mapped_inhibited = (): boolean => {
                throw new Error("unreadable");
            };
            const base = describeCompletions();
            const targets = { "71": true, "72": true, "73": false, "74": false };
            await trigger(rig);
            const reply = fullRowsReply(rig, targets);
            const obs = reply.obs ?? "0";
            const withFocus = {
                ...reply,
                focusRequest: {
                    id: "focus-71", target: "71", rev: obs, cause: "explicit-command" as const, out: rig.out, ws: rig.ws, cmdSeq: "7",
                    afterShown: {
                        op: "op-71", obs,
                        members: [{ win: "71", out: rig.out, ws: rig.ws, frame: null }],
                        views: [{ out: rig.out, ws: rig.ws }],
                        selected: [{ out: rig.out, ws: rig.ws }],
                        departing: [],
                    },
                },
            };
            await acceptCapture(withFocus);
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.arrP.activated, false, "minimised focus refused");
            await assertFollowupPending(rig, "phase-1 progress follow-up");
            await acceptCapture(withFocus);
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(describeCompletions() - base, 2, "switch capture plus the single progress follow-up");
            await assertQuiescent(rig, "refused focus and hide");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("an always-refused show reaches quiescence with exact capture count", async () => {
        const rig = await setup();
        try {
            rig.arrP.uninhibit_mapped = (): void => {
                throw new Error("show refused");
            };
            rig.arrD.uninhibit_mapped = (): void => {
                throw new Error("show refused");
            };
            const base = describeCompletions();
            const targets = { "71": true, "72": true, "73": true, "74": true };
            await trigger(rig);
            await acceptCapture(fullRowsReply(rig, targets));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(describeCompletions() - base, 1, "only the switch capture; refused show never wakes");
            await assertQuiescent(rig, "refused show");
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 }, "arriving family stays ledgered");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            cleanGlobal(rig.scope);
        }
    });
});

describe("native release hook fence (B)", () => {
    it("a native fence leaves the invalid counter and client floor exactly as before", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const ws0 = manager.workspaces[0] as WorkspaceLike;
        const win = new FakeWindow(91, "App", { x: 0, y: 0, width: 100, height: 100 }, ws0);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            const state = (ext as unknown as { _state: RuntimeState })._state;
            assert.notEqual(state.ownedMode, true);
            assert.equal(state.visibilityArmed, false);
            const invalidBefore = state.invalidCounter;
            const floorBefore = state.client?.nativeInvalidFloor ?? null;
            fenceLocalAuthority(state);
            assert.equal(state.invalidCounter, invalidBefore, "native fence does not advance the invalid counter");
            assert.equal(state.client?.nativeInvalidFloor ?? null, floorBefore, "native fence does not advance the client floor");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });
});

describe("owned intent construction retry", () => {
    it("requestBind retries a fail-closed intent construction on the bind event", async () => {
        const rig = await setup();
        try {
            // Production (bootParked) armed no retry: the closure
            // is installed only by the owned completeEnable branch,
            // which has no enable-path seam until the mode switch
            // exists - the hand-installed closure below stands in.
            assert.equal(rig.state.intentRetry, null, "native enable never arms a retry");
            // Undo the installed store/gate: owned traffic fails
            // closed until the armed retry lands on requestBind.
            rig.state.intentStore = null;
            rig.state.intentGate = null;
            rig.state.client = null;
            let calls = 0;
            rig.state.intentRetry = (): boolean => {
                calls += 1;
                rig.state.intentStore = rig.store;
                rig.state.intentGate = createGnomeIntentGate(rig.state, rig.store);
                return true;
            };
            requestBind(rig.state);
            assert.equal(calls, 1);
            assert.equal(rig.state.intentStore, rig.store);
            assert.ok(rig.state.intentGate !== null);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });
});

describe("owned enable failure releases", () => {
    it("a throw after arming tears down through the release path", () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.wayland = true;
        gjsFake.waylandPresent = true;
        gjsFake.settings = shortcutSettings({}, { "top-bar-pager": true, "replace-activities-button": true });
        gjsFake.pagerSurfacePresent = true;
        const manager = new FakeManager(1);
        const win = new FakeWindow(91, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        try {
            const ext = new OmnitilerExtension();
            const realSettings = gjsFake.settings as {
                connect(signal: string, callback: (...args: never[]) => void): number;
                disconnect(id: number): void;
            };
            const originalConnect = realSettings.connect.bind(realSettings);
            let faultArmed = false;
            let hiddenDuringEnable = false;
            realSettings.connect = (signal: string, callback: (...args: never[]) => void): number => {
                const id = originalConnect(signal, callback);
                if (!faultArmed && signal.startsWith("changed::") && signal !== "changed::debug-logging") {
                    faultArmed = true;
                    const state = (ext as unknown as { _state: RuntimeState | null })._state;
                    assert.ok(state !== null, "state exists at signal wiring");
                    state.ownedMode = true;
                    armOwnedVisibility(state);
                    state.scope = [];
                    buildLiveIndex(state);
                    hiddenDuringEnable = state.visibility?.hideFamilyContaining(win as unknown as WindowLike) === true;
                    const realInfo = state.log.info.bind(state.log);
                    state.log.info = (message: string): void => {
                        if (message.startsWith("event=enabled")) {
                            throw new Error("post-attach enable failed");
                        }
                        realInfo(message);
                    };
                }
                return id;
            };
            assert.throws(() => ext.enable(), /post-attach enable failed/);
            assert.equal(hiddenDuringEnable, true, "the window was ledger-hidden before the throw");
            assert.equal(win.mappedInhibitCount, 0, "enable-throw teardown released the ledger");
            assert.equal((ext as unknown as { _state: unknown })._state, null);
            ext.disable();
        } finally {
            cleanGlobal(scope);
        }
    });
});
