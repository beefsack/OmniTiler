// Stage 4b-1 owned visibility: the section 5 two-phase apply
// driven through the real extension/capture loop (bootOwnedParked,
// intent gate, redraw laters), with throws injected at each
// inhibit/uninhibit/frame/focus step, stale-phase cancellation,
// grab/overview deferral convergence, every section 7 release
// path, minimised-focus refusal and the synchronous
// focus-on-hidden clear. The Shell fake records any inhibit of
// the focused window or its modal ancestor
// (display.inhibitViolations); the newcomer hold is exempt.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WindowLike, WorkspaceLike } from "gi://Meta";
import type { WorldIntentDesire, WorldReply } from "../../ts/world-client/src/index";
import OmnitilerExtension from "../src/extension";
import { buildLiveIndex, fenceLocalAuthority, pauseOwnedHotplug, requestBind, structuralInvalid } from "../src/capture-loop";
import { createOmnitilerLogger } from "../src/log";
import { finishOwnedFocusApply, noteOwnedFocusLateReadiness } from "../src/owned-focus-deadline";
import type { RuntimeState } from "../src/runtime-state";
import { OWNED_DEV_ENV_KEY, advanceCounter, armOwnedVisibility, cancelShowSettleWait, clearRetained, ownedIntentReady } from "../src/runtime-state";
import GLibFake, { __flushGlue, __setMonotonicMs } from "./gjs/GLib";
import { __appearPlanner, __completeNextPlannerCall, __firePrepareForSleep, __vanishPlanner } from "./gjs/Gio";
import { __fireOverview, __fireSessionUpdated, __resetMain, __setSessionLocked, layoutManager, overview, sessionMode } from "./gjs/main";
import { gjsFake } from "./gjs/state";
import { FakeDisplay, FakeManager, FakeWindow } from "./support/shell-fakes";
import {
    acceptBaselineSettings,
    acceptCapture,
    answerPendingIntentWrite,
    bootOwnedParked,
    bootParked,
    cleanGlobal,
    completeIntentSeed,
    completePendingHandshake,
    intentWriteCount,
    flushMicrotasks,
    installFakeGlobal,
    pendingPlannerBody,
    shortcutSettings,
    waitForPendingPlannerBody,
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
    arrP: FakeWindow;
    arrD: FakeWindow;
    depP: FakeWindow;
    depD: FakeWindow;
    state: RuntimeState;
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
    await bootOwnedParked(ext);
    const state = (ext as unknown as { _state: RuntimeState })._state;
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
    return { ext, scope, display, arrP, arrD, depP, depD, state, order, out: "", ws: "" };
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
                focusRequest: { kind: "window" as const, id: "focus-71", target: "71", rev: obs, cause: "explicit-command" as const, out, ws, cmdSeq: "7",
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

// Fake D-Bus request deadline: the pending call's Gio callback
// delivers a timeout error through the real transport classify
// path (never a direct client-callback invocation).
function failPendingPlannerCall(method: string): void {
    assert.equal(__completeNextPlannerCall(new Error("call timed out"), method), true, `pending ${method}`);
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
            assert.equal(intentWriteCount(), 1, "gate holds the whole apply behind the write");
            assert.deepEqual(rig.order, [], "nothing shown, framed, focused or hidden while held");
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 });
            await answerPendingIntentWrite(false);
            await flushMicrotasks();
            assert.deepEqual(rig.order, [], "failed write: still nothing applied");
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 });
            await drainIfPending();
            // The next accepted reply retries the covering write;
            // landing it releases phase 1.
            await trigger(rig);
            await answerTwoPhase(rig, { focus: true, intent });
            await flushMicrotasks();
            assert.equal(intentWriteCount(), 2);
            await answerPendingIntentWrite(true);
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
                __flushGlue();
                await flushMicrotasks();
                if (mid.arrP === 1) {
                    assert.equal(hasPendingCapture(), false, "a failed show leaves departures visible and does not spin");
                    assert.equal(mid.depP, 0);
                } else {
                    assert.ok(hasPendingCapture(), "recapture after apply made progress");
                    await acceptCapture();
                    await flushMicrotasks();
                }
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
            failPendingPlannerCall("WaitWorldWake");
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            assert.equal(pendingPlannerBody("DiscoverWorld").type, "handshake", "transport failure queued a rebind handshake");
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
            failPendingPlannerCall("WaitWorldWake");
            await flushMicrotasks();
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
            failPendingPlannerCall("WaitWorldWake");
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            rig.order.length = 0;
            await answerPendingIntentWrite(true);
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
                focusRequest: { kind: "window" as const, id: "focus-71", target: "71", rev: "7", cause: "explicit-command", out: rig.out, ws: rig.ws, cmdSeq: "7",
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
            (rig.state.visibility as unknown as { ledger: Map<unknown, number | null> }).ledger.set(rig.depP, null);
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
                focusRequest: { kind: "window" as const, id: "focus-71", target: "71", rev: "7", cause: "explicit-command", out: rig.out, ws: rig.ws, cmdSeq: "7",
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
                focusRequest: { kind: "window" as const, id: "focus-71", target: "71", rev: "8", cause: "explicit-command", out: rig.out, ws: rig.ws, cmdSeq: "8",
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
                focusRequest: { kind: "window" as const, id: "focus-71", target: "71", rev: "8", cause: "explicit-command", out: rig.out, ws: rig.ws, cmdSeq: "8",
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

    it("a departure-only hide lands in the same turn, without waiting for a redraw", async () => {
        const rig = await setup();
        try {
            // No arriving family is ledger-hidden, so nothing
            // needs the redraw split: the departing hide must
            // ride this same synchronous apply.
            await unseedArriving(rig);
            const base = describeCompletions();
            const targets = { "71": true, "72": true, "73": false, "74": false };
            await trigger(rig);
            const reply = fullRowsReply(rig, targets);
            const obs = reply.obs ?? "0";
            await acceptCapture({
                ...reply,
                windows: [visRow("71", rig.out, rig.ws, true, [10, 10, 300, 300]), ...(reply.windows ?? []).slice(1)],
                focusRequest: { kind: "window" as const, id: "focus-71", target: "71", rev: obs, cause: "explicit-command", out: rig.out, ws: rig.ws, cmdSeq: "7",
                    afterShown: {
                        op: "op-71", obs,
                        members: [{ win: "71", out: rig.out, ws: rig.ws, frame: [10, 10, 300, 300] }],
                        views: [{ out: rig.out, ws: rig.ws }],
                        selected: [{ out: rig.out, ws: rig.ws }],
                        departing: [],
                    },
                },
            });
            // No redraw has run (no modelShowPass): frame, focus
            // and the parent-first departing hide already landed.
            assert.deepEqual(rig.order, ["frame:71", "activate:71", "inhibit:73", "inhibit:74"]);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            assert.deepEqual(rig.display.inhibitViolations, []);
            // The landed departure notifies exactly one follow-up
            // capture; answering it converged goes quiet.
            __flushGlue();
            await flushMicrotasks();
            scopeFromPending(rig);
            await acceptCapture(fullRowsReply(rig, targets));
            await flushMicrotasks();
            assert.equal(describeCompletions() - base, 2, "switch capture plus the departure follow-up");
            await assertQuiescent(rig, "departure-only same-turn reply");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("a foreign-inhibited departure does not jam an unrelated frame or focus during a grab", async () => {
        const rig = await setup();
        try {
            await unseedArriving(rig);
            // A foreign authority holds the departing modal: the
            // family hide legitimately refuses and rolls back the
            // parent, leaving the departure unhidden.
            rig.depD.mappedInhibitCount = 1;
            const targets = { "71": true, "72": true, "73": false, "74": false };
            await trigger(rig);
            await acceptCapture({
                windows: [
                    visRow("71", rig.out, rig.ws, true, [0, 0, 200, 200]),
                    visRow("73", rig.out, rig.ws, false, null),
                ],
                workspaces: [
                    { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
                obs: "960",
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(rig.order, [], "family compute refuses on the foreign-inhibited modal before inhibiting anything");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 1 });
            assert.equal(rig.state.visibility?.isLedgered(rig.depP as unknown as WindowLike), false);
            // The refusal alone invents no retry.
            await assertQuiescent(rig, "refused departure-only reply");

            // A grab starts, focus back on the departing parent,
            // and the next replies carry unrelated frame, focus
            // and presentation updates plus the same departure.
            rig.display.focus = rig.depP;
            rig.display.fire("grab-op-begin", rig.display as never, rig.depP as never, 257 as never);
            assert.equal(rig.state.grabWindow, rig.depP as unknown as WindowLike);
            __flushGlue();
            await flushMicrotasks();
            assert.ok(hasPendingCapture(), "the grab's covering capture is in flight");
            scopeFromPending(rig);
            rig.order.length = 0;
            const grabReply = fullRowsReply(rig, targets);
            await acceptCapture({
                ...grabReply,
                windows: [visRow("71", rig.out, rig.ws, true, [30, 30, 320, 320]), ...(grabReply.windows ?? []).slice(1)],
                presentation: {
                    foreground: "71",
                    border: { visible: false, reason: "no-target", subject: null, outsets: null, width: null, radius: null, witness: null },
                    underlay: { status: "hidden", reason: "idle", baseRev: null },
                    rev: "961",
                    suspendedOutput: null,
                    pager: [],
                },
            });
            // Still no redraw and the grab is still active: the
            // unrelated frame already applied, presentation was
            // accepted, visibility stayed deferred, and focus was
            // not cleared merely because the hide is deferred.
            assert.deepEqual(rig.arrP.moveCalls, [[false, 30, 30, 320, 320]], "unrelated frame applied during the grab");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 1 }, "departure still deferred under the grab");
            assert.equal(rig.state.visibility?.isLedgered(rig.depP as unknown as WindowLike), false);
            assert.equal(rig.display.focus, rig.depP, "focus kept while the hide is deferred");
            assert.equal(rig.state.ownedPhase2Cancel, null, "no redraw phase scheduled");
            const presented = (rig.state.presentation as unknown as { lastPresentation?: { rev?: string } | null } | null)?.lastPresentation;
            assert.equal(presented?.rev, "961", "presentation accepted during the grab");
            assert.deepEqual(rig.display.inhibitViolations, []);

            // The follow-up capture spends an unrelated focus
            // request during the same grab.
            __flushGlue();
            await flushMicrotasks();
            assert.ok(hasPendingCapture(), "the frame progress follow-up is pending");
            scopeFromPending(rig);
            const focusObs = "962";
            await acceptCapture({
                windows: [
                    visRow("71", rig.out, rig.ws, true, [30, 30, 320, 320]),
                    visRow("73", rig.out, rig.ws, false, null),
                ],
                workspaces: [
                    { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
                obs: focusObs,
                focusRequest: { kind: "window" as const, id: "focus-71", target: "71", rev: focusObs, cause: "explicit-command", out: rig.out, ws: rig.ws, cmdSeq: "7",
                    afterShown: {
                        op: "op-71", obs: focusObs,
                        members: [{ win: "71", out: rig.out, ws: rig.ws, frame: [30, 30, 320, 320] }],
                        views: [{ out: rig.out, ws: rig.ws }],
                        selected: [{ out: rig.out, ws: rig.ws }],
                        departing: [],
                    },
                },
            });
            assert.equal(rig.arrP.activated, true, "unrelated focus spent during the grab");
            assert.equal(rig.state.retained.focus.find((row) => row.target === "71")?.disposition.kind, "called");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 1 }, "departure still deferred after the focus");

            // The grab ends and the foreign authority releases
            // the modal: the next reply lands the deferred hide
            // in the same turn, then converges quiet.
            rig.display.fire("grab-op-end", rig.display as never, rig.depP as never, 257 as never);
            assert.equal(rig.state.grabWindow, null);
            rig.depD.mappedInhibitCount = 0;
            rig.order.length = 0;
            __flushGlue();
            await flushMicrotasks();
            assert.ok(hasPendingCapture(), "a post-grab capture is pending");
            scopeFromPending(rig);
            await acceptCapture({
                windows: [
                    visRow("71", rig.out, rig.ws, true, [30, 30, 320, 320]),
                    visRow("73", rig.out, rig.ws, false, null),
                ],
                workspaces: [
                    { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
                obs: "963",
            });
            assert.deepEqual(rig.order, ["inhibit:73", "inhibit:74"], "deferred hide lands after the grab");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            assert.equal(rig.display.focus, null, "the landed hide cleared family focus");
            assert.deepEqual(rig.display.inhibitViolations, []);
            for (let round = 0; round < 4; round += 1) {
                __flushGlue();
                await flushMicrotasks();
                if (!hasPendingCapture()) {
                    break;
                }
                scopeFromPending(rig);
                await acceptCapture(fullRowsReply(rig, targets));
                await flushMicrotasks();
            }
            await assertQuiescent(rig, "departure lands after the grab");
            assert.equal(rig.arrP.moveCalls.length, 1, "no duplicate frame write");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("a departure-only reply still defers whole under the overview", async () => {
        const rig = await setup();
        try {
            await unseedArriving(rig);
            overview.visible = true;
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
                obs: "970",
            });
            await flushMicrotasks();
            assert.deepEqual(rig.order, [], "overview visible: nothing applied");
            assert.deepEqual(rig.arrP.moveCalls, []);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            assert.equal(rig.state.ownedPhase2Cancel, null, "no redraw phase scheduled");
            overview.visible = false;
            __fireOverview("hidden");
            await flushMicrotasks();
            assert.ok(hasPendingCapture(), "overview-hidden re-captures directly");
            scopeFromPending(rig);
            rig.order.length = 0;
            await acceptCapture({
                windows: [
                    visRow("71", rig.out, rig.ws, true, [10, 10, 300, 300]),
                    visRow("73", rig.out, rig.ws, false, null),
                ],
                workspaces: [
                    { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
                obs: "971",
            });
            // No redraw: frame and departing hide land same-turn.
            assert.deepEqual(rig.order, ["frame:71", "inhibit:73", "inhibit:74"]);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            assert.deepEqual(rig.display.inhibitViolations, []);
            __flushGlue();
            await flushMicrotasks();
            if (hasPendingCapture()) {
                scopeFromPending(rig);
                const targets = { "71": true, "72": true, "73": false, "74": false };
                await acceptCapture(fullRowsReply(rig, targets));
                await flushMicrotasks();
            }
            await assertQuiescent(rig, "departure-only after overview hides");
        } finally {
            rig.ext.disable();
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
                focusRequest: { kind: "window" as const, id: "focus-71", target: "71", rev: obs, cause: "explicit-command", out: rig.out, ws: rig.ws, cmdSeq: "7",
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

    it("a departure-only apply whose only change is a state write wakes exactly once", async () => {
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
            assert.equal(rig.arrP.is_maximized(), true, "state write landed in the same-turn apply");
            await assertFollowupPending(rig, "state-write departure-only apply");
            await acceptCapture(withState);
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(describeCompletions() - base, 2, "switch capture plus the state-write follow-up");
            await assertQuiescent(rig, "state already at target");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("a departure-only apply whose only change is a called focus wakes exactly once", async () => {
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
                focusRequest: { kind: "window" as const, id: "focus-71", target: "71", rev: obs, cause: "explicit-command" as const, out: rig.out, ws: rig.ws, cmdSeq: "7",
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
            assert.equal(rig.arrP.activated, true, "focus spend called in the same-turn apply");
            await assertFollowupPending(rig, "focus-call departure-only apply");
            await acceptCapture(fullRowsReply(rig, targets));
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(describeCompletions() - base, 2, "switch capture plus the focus-call follow-up");
            await assertQuiescent(rig, "refused-hide follow-up");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("an apply throwing with no ledger or frame change recaptures", async () => {
        const rig = await setup();
        try {
            await unseedArriving(rig);
            rig.depP.is_mapped_inhibited = (): boolean => {
                throw new Error("unreadable");
            };
            const base = describeCompletions();
            const targets = { "71": true, "72": true, "73": false, "74": false };
            await trigger(rig);
            // Seam: the hide-refused debug in the owned phased
            // block throws out of the apply (no hide, no frame
            // write lands first: all frames already at target).
            // A departure-only reply applies in the same turn now,
            // so the seam arms before the reply and filters to
            // that one debug line.
            const originalDebug = rig.state.log.debug.bind(rig.state.log);
            rig.state.log.debug = (message: string): void => {
                if (message.includes("owned-departing-hide-refused")) {
                    throw new Error("log boom");
                }
                originalDebug(message);
            };
            await acceptCapture(fullRowsReply(rig, targets));
            rig.display.modelShowPass();
            await flushMicrotasks();
            rig.state.log.debug = originalDebug;
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "throw landed nothing");
            await assertFollowupPending(rig, "thrown apply");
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
                focusRequest: { kind: "window" as const, id: "focus-71", target: "71", rev: obs, cause: "explicit-command" as const, out: rig.out, ws: rig.ws, cmdSeq: "7",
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
            assert.notEqual(rig.state.intentRetry, null, "owned enable arms the production retry");
            const savedStore = rig.state.intentStore;
            assert.ok(savedStore !== null, "production store stands after the real boot");
            const savedClient = rig.state.client;
            assert.ok(savedClient !== null, "bound client stands after the real boot");
            // Undo the installed store/gate: owned traffic fails
            // closed until the armed retry lands on requestBind.
            // With no client the production closure cannot
            // construct and the bind event sends nothing.
            const callsBefore = gjsFake.plannerCalls.length;
            rig.state.intentStore = null;
            rig.state.intentGate = null;
            rig.state.client = null;
            requestBind(rig.state);
            assert.equal(rig.state.intentStore, null, "retry without a client stays fail-closed");
            assert.equal(gjsFake.plannerCalls.length, callsBefore, "fail-closed bind sends no planner traffic");
            // Restore the client and run the same production
            // closure requestBind invokes on the bind event
            // (directly here, so no fresh bind flight starts):
            // it constructs a fresh real store and gate.
            rig.state.client = savedClient;
            assert.equal(rig.state.intentRetry?.(), true);
            assert.notEqual(rig.state.intentStore, null, "retry rebuilt the intent store");
            assert.notEqual(rig.state.intentStore, savedStore, "retry constructs a fresh production store");
            assert.ok(rig.state.intentGate !== null);
            assert.equal(ownedIntentReady(rig.state), true);
            savedStore.stop();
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
            gjsFake.env.set(OWNED_DEV_ENV_KEY, "1");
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

describe("owned new-window hold (section 5)", () => {
    let obsSeq = 5000;

    function spawn(
        rig: Rig,
        id: number,
        opts: { type?: number; parent?: FakeWindow; beforeFire?: (win: FakeWindow) => void } = {},
    ): FakeWindow {
        const win = new FakeWindow(
            id, "App", { x: 400, y: 0, width: 150, height: 150 },
            rig.display.manager.workspaces[0] as WorkspaceLike,
        );
        win.windowType = opts.type ?? 0;
        if (opts.parent !== undefined) {
            win.transientForWin = opts.parent as unknown as WindowLike;
        }
        opts.beforeFire?.(win);
        rig.display.addWindow(win);
        rig.display.fire("window-created", rig.display as never, win as never);
        return win;
    }

    function fireMapped(win: FakeWindow): void {
        win.fire("notify::mapped", win as never);
    }

    // Make the next inhibit_mapped on this window throw once.
    function refuseNextInhibit(win: FakeWindow): void {
        const original = win.inhibit_mapped.bind(win);
        let strikes = 1;
        win.inhibit_mapped = (): void => {
            if (strikes > 0) {
                strikes -= 1;
                throw new Error("inhibit refused");
            }
            original();
        };
    }

    function held(rig: Rig, win: FakeWindow): boolean {
        return rig.state.visibility?.isHeldNewcomer(win as unknown as WindowLike) === true;
    }

    // Reverse switch: departing (73) shown, arriving (71) hidden.
    async function answerReverse(rig: Rig): Promise<void> {
        const { out, ws } = rig;
        const obs = String(obsSeq += 1);
        await acceptCapture({
            windows: [
                visRow("71", out, ws, false, null),
                visRow("73", out, ws, true, [0, 300, 200, 200]),
            ],
            workspaces: [
                { id: ws, out, bind: "", scope: { kind: "output", out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            outputs: [{ out, view: ws, mode: "tiled", hold: "" }],
            obs,
            intentDesired: [],
        });
        rig.display.modelShowPass();
        await flushMicrotasks();
    }

    // Answer the window-created flight with an empty reply so a
    // later trigger owns a fresh flight (a reply landing on the
    // creation flight would be stale against the trigger ticket).
    async function drainCreation(rig: Rig): Promise<void> {
        for (let round = 0; round < 8; round += 1) {
            __flushGlue();
            await flushMicrotasks();
            if (!hasPendingCapture()) {
                return;
            }
            await acceptCapture();
            rig.display.modelShowPass();
            await flushMicrotasks();
        }
        assert.equal(hasPendingCapture(), false, "creation flight drained to quiescence");
    }

    async function settleFull(rig: Rig, extraId: string, extraWin: FakeWindow): Promise<void> {
        for (let round = 0; round < 6 && hasPendingCapture(); round += 1) {
            const rows = currentFullRows(rig);
            assert.ok(rows.windows !== undefined, "full rows carry windows");
            const rect = extraWin.get_frame_rect();
            const suppressed = rig.state.visibility?.isLedgered(extraWin as unknown as WindowLike) === true;
            rows.windows.push(visRow(extraId, rig.out, rig.ws, !suppressed, [rect.x, rect.y, rect.width, rect.height]));
            await acceptCapture(rows);
            rig.display.modelShowPass();
            await flushMicrotasks();
        }
        __flushGlue();
        await flushMicrotasks();
        assert.equal(hasPendingCapture(), false, "settled to quiescence");
    }

    it("existing windows at enable are not held", async () => {
        const rig = await setup();
        try {
            assert.equal(held(rig, rig.arrP), false);
            assert.equal(held(rig, rig.depP), false);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("the fake crash invariant records inhibiting a focused spawn, and exempts its hold", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            // Put focus on the shown arriving parent. The hold
            // inhibits only the newcomer dialog (the documented
            // exception), so no crash shape is recorded.
            rig.display.focus = rig.arrP;
            const dlg = spawn(rig, 98, { type: 4, parent: rig.arrP });
            assert.equal(dlg.mappedInhibitCount, 1, "hold inhibits the newcomer only");
            assert.equal(rig.display.focus, rig.arrP);
            assert.deepEqual(rig.display.inhibitViolations, [], "hold of a descendant under the focused parent records nothing");
            // The recording is live for this bound spawn: aiming
            // an inhibit at the focused window itself records.
            rig.display.focus = dlg;
            dlg.inhibit_mapped();
            assert.equal(rig.display.inhibitViolations.length, 1, "inhibiting the focused window records a violation");
            dlg.uninhibit_mapped();
            rig.display.inhibitViolations.length = 0;
            rig.display.focus = rig.arrP;
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("fresh window releases at mapped with no reply, then the ordinary lane frames it", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const win = spawn(rig, 75);
            const callsBefore = gjsFake.plannerCalls.length;
            assert.equal(win.mappedInhibitCount, 1, "inhibited synchronously at window-created");
            assert.equal(held(rig, win), true);
            assert.deepEqual(rig.display.inhibitViolations, []);
            fireMapped(win);
            assert.equal(win.mappedInhibitCount, 1, "mapped release is deferred out of the mapped dispatch");
            rig.display.modelShowPass();
            assert.equal(win.mappedInhibitCount, 0, "the redraw release landed it without any capture reply");
            assert.equal(held(rig, win), false);
            assert.equal(win.activated, false, "release never activates");
            assert.equal(gjsFake.plannerCalls.length, callsBefore, "no planner round was needed for the release");
            assert.deepEqual(win.moveCalls, [], "no frame before the ordinary lane");
            await drainCreation(rig);
            await trigger(rig);
            const { out, ws } = rig;
            const obs = String(obsSeq += 1);
            await acceptCapture({
                windows: [
                    visRow("71", out, ws, true, [10, 10, 300, 300]),
                    visRow("73", out, ws, false, null),
                    visRow("75", out, ws, true, [11, 12, 150, 150]),
                ],
                workspaces: [
                    { id: ws, out, bind: "", scope: { kind: "output", out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: [{ out, view: ws, mode: "tiled", hold: "" }],
                obs,
                intentDesired: [],
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(win.moveCalls, [[false, 11, 12, 150, 150]], "framed by the ordinary lane after release");
            await settleFull(rig, "75", win);
            const settledCalls = gjsFake.plannerCalls.length;
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, settledCalls, "exact quiescence: no further captures");
            assert.equal(win.mappedInhibitCount, 0, "the cancelled 2 s timer never fired");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("dialog under a shown parent releases at mapped and focus stays on the parent", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            rig.display.focus = null; // focus arrives after creation, below
            const dlg = spawn(rig, 76, { type: 4, parent: rig.arrP });
            assert.equal(dlg.mappedInhibitCount, 1);
            assert.equal(rig.arrP.mappedInhibitCount, 0, "parent untouched by the hold");
            assert.deepEqual(rig.display.inhibitViolations, []);
            rig.display.focus = rig.arrP;
            fireMapped(dlg);
            assert.equal(dlg.mappedInhibitCount, 1, "shown-parent release deferred out of the mapped dispatch");
            rig.display.modelShowPass();
            assert.equal(dlg.mappedInhibitCount, 0, "shown-parent exception released at the redraw");
            assert.equal(rig.display.focus, rig.arrP, "focus stays with the shown parent");
            assert.equal(dlg.activated, false);
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("dialog of a hidden parent stays hidden, joins the family, and shows on the switch", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const dlg = spawn(rig, 77, { type: 4, parent: rig.depP });
            assert.equal(dlg.mappedInhibitCount, 1);
            assert.deepEqual(rig.display.inhibitViolations, []);
            fireMapped(dlg);
            assert.equal(dlg.mappedInhibitCount, 1, "hidden family keeps the newcomer hidden at mapped");
            assert.equal(held(rig, dlg), true);
            // Focus-on-hidden clear rides the real focus lane.
            rig.display.focus = dlg;
            rig.display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(rig.display.focus, null, "focus on the held dialog is cleared");
            await drainCreation(rig);
            await trigger(rig);
            await answerReverse(rig);
            assert.equal(rig.depP.mappedInhibitCount, 0);
            assert.equal(rig.depD.mappedInhibitCount, 0);
            assert.equal(dlg.mappedInhibitCount, 0, "shown with its family on the next switch");
            assert.equal(held(rig, dlg), false);
            assert.equal(rig.arrP.mappedInhibitCount, 1);
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("deadline releases a window whose mapped never fires", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const win = spawn(rig, 78);
            assert.equal(win.mappedInhibitCount, 1);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(win.mappedInhibitCount, 0, "released at the 2 s deadline");
            assert.equal(held(rig, win), false);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("deadline keeps a newcomer of a known hidden parent hidden with its family", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const dlg = spawn(rig, 79, { type: 4, parent: rig.depP });
            assert.equal(dlg.mappedInhibitCount, 1);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(dlg.mappedInhibitCount, 1, "known hidden parent: stays hidden past the deadline");
            assert.equal(held(rig, dlg), false, "the hold entry itself expired into the family");
            assert.equal(rig.depP.mappedInhibitCount, 1);
            await drainCreation(rig);
            await trigger(rig);
            await answerReverse(rig);
            assert.equal(dlg.mappedInhibitCount, 0, "released with the family on the switch");
            assert.equal(rig.depP.mappedInhibitCount, 0);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("mapped before a pending phase 2: released newcomer is picked up when phase 2 recomputes", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const dlg = spawn(rig, 80, { type: 4, parent: rig.arrP });
            fireMapped(dlg);
            assert.equal(dlg.mappedInhibitCount, 1, "shown parent (arriving family): release deferred past mapped");
            await drainCreation(rig);
            await trigger(rig);
            await answerTwoPhase(rig, {});
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(dlg.mappedInhibitCount, 0, "arriving family stays shown");
            await trigger(rig);
            await answerReverse(rig);
            assert.equal(dlg.mappedInhibitCount, 1, "picked up into the family when it hides");
            assert.equal(rig.arrP.mappedInhibitCount, 1);
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("mapped during a pending phase 2, released before it lands, is hidden by the recompute", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            // Land in the reverse state first (departing family
            // shown) so the mid-switch dialog's parent is shown
            // but about to be hidden by the pending phase 2.
            await trigger(rig);
            await answerReverse(rig);
            await drainFollowup(rig);
            assert.equal(rig.depP.mappedInhibitCount, 0);
            assert.equal(rig.arrP.mappedInhibitCount, 1);
            await trigger(rig);
            await answerTwoPhase(rig, {});
            // Phase 1 landed; phase 2 (the redraw-later hide) is
            // still pending. The dialog opens mid-switch.
            assert.equal(rig.depP.mappedInhibitCount, 0, "departing family not hidden yet");
            const dlg = spawn(rig, 81, { type: 4, parent: rig.depP });
            assert.equal(dlg.mappedInhibitCount, 1, "held at creation");
            fireMapped(dlg);
            assert.equal(dlg.mappedInhibitCount, 1, "parent not yet ledger-hidden: release deferred past mapped");
            rig.display.modelShowPass();
            await flushMicrotasks();
            // The newcomer's structural ticket cancelled that
            // pending phase 2 (stale-phase fence); the next
            // apply recomputes families and picks it up.
            assert.equal(rig.depP.mappedInhibitCount, 0, "pending phase 2 cancelled by the structural ticket");
            assert.equal(dlg.mappedInhibitCount, 0);
            await drainCreation(rig);
            await trigger(rig);
            await answerTwoPhase(rig, {});
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.depP.mappedInhibitCount, 1);
            assert.equal(dlg.mappedInhibitCount, 1, "the recomputing apply hid the newcomer with its family");
            assert.equal(rig.arrD.mappedInhibitCount, 0);
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("mapped after a phase 2 that hid its family leaves the newcomer hidden", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            // Land in the reverse state first so the departing
            // family starts shown: its later hide can only come
            // from phase 2 actually running.
            await trigger(rig);
            await answerReverse(rig);
            await drainFollowup(rig);
            assert.equal(rig.depP.mappedInhibitCount, 0);
            assert.equal(rig.arrP.mappedInhibitCount, 1);
            const dlg = spawn(rig, 82, { type: 4, parent: rig.depP });
            assert.equal(dlg.mappedInhibitCount, 1, "held at creation");
            assert.equal(held(rig, dlg), true);
            // Draining the creation flight flushes the glue: the
            // 2 s deadline fires while the parent is shown and
            // releases the newcomer (entry gone, family ledger
            // now governs it on the next apply).
            await drainCreation(rig);
            assert.equal(dlg.mappedInhibitCount, 0, "deadline released it under the shown parent");
            assert.equal(held(rig, dlg), false);
            await trigger(rig);
            await answerTwoPhase(rig, {});
            assert.equal(rig.depP.mappedInhibitCount, 0, "phase 1 alone has not hidden the departing family");
            rig.display.modelShowPass();
            await flushMicrotasks();
            // Phase 2 actually ran: depP's hide is observable
            // here, and its recomputed family includes the
            // newcomer.
            assert.equal(rig.depP.mappedInhibitCount, 1, "phase 2 hid the departing parent");
            assert.equal(rig.depD.mappedInhibitCount, 1);
            assert.equal(dlg.mappedInhibitCount, 1, "phase 2 hid the newcomer with its family");
            fireMapped(dlg);
            assert.equal(dlg.mappedInhibitCount, 1, "mapped after phase 2 cannot release a family-hidden window");
            assert.equal(rig.depP.mappedInhibitCount, 1);
            await trigger(rig);
            await answerReverse(rig);
            assert.equal(dlg.mappedInhibitCount, 0, "shown with the family on the reverse switch");
            assert.equal(rig.depP.mappedInhibitCount, 0);
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("refused newcomer in a hidden family reveals nothing until its deadline", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const dlg = spawn(rig, 83, {
                type: 4,
                parent: rig.depP,
                beforeFire: (win): void => { refuseNextInhibit(win); },
            });
            assert.equal(dlg.mappedInhibitCount, 0, "the inhibit was refused");
            assert.equal(held(rig, dlg), true, "a refusal entry bounds the newcomer");
            assert.equal(rig.depP.mappedInhibitCount, 1);
            fireMapped(dlg);
            assert.equal(rig.depP.mappedInhibitCount, 1, "mapped revealed no hidden relatives");
            assert.equal(held(rig, dlg), true);
            rig.display.fire("window-entered-monitor", rig.display as never, 0 as never, dlg as never);
            assert.equal(rig.depP.mappedInhibitCount, 1, "entered-monitor rejudge revealed nothing");
            assert.equal(held(rig, dlg), true);
            await drainCreation(rig); // its flush fires the 2 s deadline
            assert.equal(rig.depP.mappedInhibitCount, 0, "the deadline at latest shows the whole family");
            assert.equal(rig.depD.mappedInhibitCount, 0);
            assert.equal(held(rig, dlg), false);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("a section 7 release drops a refusal entry entirely, signals disconnected (F3)", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const dlg = spawn(rig, 97, {
                type: 4,
                parent: rig.depP,
                beforeFire: (win): void => { refuseNextInhibit(win); },
            });
            assert.equal(dlg.mappedInhibitCount, 0, "the inhibit was refused");
            assert.equal(held(rig, dlg), true);
            __firePrepareForSleep(true);
            await flushMicrotasks();
            assert.equal(held(rig, dlg), false, "release dropped the refusal entry, not just its timer");
            assert.equal(rig.depP.mappedInhibitCount, 0, "the family released through the same path");
            assert.equal(rig.depD.mappedInhibitCount, 0);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(rig.depP.mappedInhibitCount, 0, "no held timer survived to resurrect anything");
            assert.equal(dlg.mappedInhibitCount, 0);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("destroyed while held leaves no timer firing on the corpse", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const win = spawn(rig, 84);
            assert.equal(win.mappedInhibitCount, 1);
            assert.equal(held(rig, win), true);
            win.fire("unmanaging");
            win.fire("unmanaged");
            assert.equal(held(rig, win), false);
            win.destroyed = true;
            __flushGlue(); // a live timer would read/uninhibit the corpse
            await flushMicrotasks();
            assert.equal(win.mappedInhibitCount, 1, "corpses are never uninhibited");
            assert.equal(rig.state.visibility?.isLedgered(win as unknown as WindowLike), false);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("several windows created at once each settle on their own mapped", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const a = spawn(rig, 85);
            const b = spawn(rig, 86);
            const c = spawn(rig, 87, { type: 4, parent: rig.depP });
            assert.deepEqual([a.mappedInhibitCount, b.mappedInhibitCount, c.mappedInhibitCount], [1, 1, 1]);
            assert.deepEqual(rig.display.inhibitViolations, []);
            fireMapped(a);
            assert.equal(a.mappedInhibitCount, 1, "release deferred past mapped");
            rig.display.modelShowPass();
            assert.equal(a.mappedInhibitCount, 0);
            assert.equal(b.mappedInhibitCount, 1, "siblings unaffected");
            assert.equal(c.mappedInhibitCount, 1);
            fireMapped(c);
            assert.equal(c.mappedInhibitCount, 1, "hidden-family sibling stays hidden");
            assert.equal(held(rig, c), true);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(b.mappedInhibitCount, 0, "deadline released the never-mapped sibling");
            assert.equal(c.mappedInhibitCount, 1, "hidden-parent sibling stays with its family");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("creation during a grab IS held (no grab exception); creation during the overview still holds", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const grabbed = spawn(rig, 88, {
                beforeFire: (win): void => {
                    rig.state.grabWindow = win as unknown as WindowLike;
                },
            });
            assert.equal(grabbed.mappedInhibitCount, 1, "section 5 has no grab exception: held like any newcomer");
            assert.equal(held(rig, grabbed), true);
            fireMapped(grabbed);
            assert.equal(grabbed.mappedInhibitCount, 1, "release deferred past mapped even under the grab");
            rig.display.modelShowPass();
            assert.equal(grabbed.mappedInhibitCount, 0, "released at the redraw under the grab");
            rig.state.grabWindow = null;
            overview.visible = true;
            __fireOverview("shown");
            const win = spawn(rig, 89);
            assert.equal(win.mappedInhibitCount, 1, "overview defers captures, not the synchronous hold");
            fireMapped(win);
            assert.equal(win.mappedInhibitCount, 1, "release deferred past mapped");
            rig.display.modelShowPass();
            assert.equal(win.mappedInhibitCount, 0);
            overview.visible = false;
            __fireOverview("hidden");
            await flushMicrotasks();
        } finally {
            rig.state.grabWindow = null;
            overview.visible = false;
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("disable releases a held newcomer and its timer never fires after", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const win = spawn(rig, 90);
            assert.equal(win.mappedInhibitCount, 1);
            rig.ext.disable();
            assert.equal(win.mappedInhibitCount, 0, "disable released the hold");
            assert.equal(held(rig, win), false);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(win.mappedInhibitCount, 0, "nothing fired after disposal");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("sleep, broker loss and transport failure each release a held newcomer", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const a = spawn(rig, 91);
            assert.equal(a.mappedInhibitCount, 1);
            __firePrepareForSleep(true);
            await flushMicrotasks();
            assert.equal(a.mappedInhibitCount, 0, "sleep released the hold");
            assert.equal(held(rig, a), false);
            __flushGlue();
            assert.equal(a.mappedInhibitCount, 0, "timer cancelled on sleep");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
        const rig2 = await setup();
        try {
            await convergeHidden(rig2);
            const b = spawn(rig2, 92);
            assert.equal(b.mappedInhibitCount, 1);
            const notifyLost = (rig2.state.client as unknown as { onSessionLost?: (reason: string) => void }).onSessionLost;
            notifyLost?.("planner-vanished");
            assert.equal(b.mappedInhibitCount, 0, "broker loss released the hold");
            __flushGlue();
            assert.equal(b.mappedInhibitCount, 0);
        } finally {
            rig2.ext.disable();
            cleanGlobal(rig2.scope);
        }
        const rig3 = await setup();
        try {
            await convergeHidden(rig3);
            const c = spawn(rig3, 93);
            assert.equal(c.mappedInhibitCount, 1);
            failPendingPlannerCall("WaitWorldWake");
            await flushMicrotasks();
            assert.equal(c.mappedInhibitCount, 0, "transport failure released the hold");
            __flushGlue();
            assert.equal(c.mappedInhibitCount, 0);
        } finally {
            rig3.ext.disable();
            cleanGlobal(rig3.scope);
        }
    });

    it("held timer keeps running through a rebind fence and releases; pre-existing windows are not held", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const win = spawn(rig, 94);
            assert.equal(win.mappedInhibitCount, 1);
            fenceLocalAuthority(rig.state, "rebind");
            assert.equal(held(rig, rig.depP), false, "pre-existing windows are never held newcomers");
            assert.equal(held(rig, win), true, "arming the 5 s deadline leaves the 2 s held timer pending (B1)");
            assert.equal(win.mappedInhibitCount, 1, "still hidden before any timer runs");
            assert.equal(rig.depP.mappedInhibitCount, 1);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(win.mappedInhibitCount, 0, "released by its own 2 s timer through the fence");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            assert.equal(held(rig, win), false);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("rebind success before 2 s leaves the held timer pending; it releases while the ledger stays (B1)", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const win = spawn(rig, 96);
            assert.equal(win.mappedInhibitCount, 1);
            fenceLocalAuthority(rig.state, "rebind");
            assert.equal(held(rig, win), true);
            rig.state.visibility?.cancelReleaseDeadline(); // fresh-capture success point
            assert.equal(held(rig, win), true, "rebind success never cancels or re-arms the held timer");
            assert.equal(win.mappedInhibitCount, 1);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(win.mappedInhibitCount, 0, "the pending 2 s timer released it");
            assert.equal(held(rig, win), false);
            assert.equal(rig.depP.mappedInhibitCount, 1, "the cancelled 5 s deadline released nothing else");
            assert.equal(rig.depD.mappedInhibitCount, 1);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("disposal cancels the held timer; nothing fires afterwards", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const win = spawn(rig, 95);
            assert.equal(win.mappedInhibitCount, 1);
            rig.state.visibility?.dispose();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(win.mappedInhibitCount, 1, "disposed: the deadline never fires");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("native mode holds nothing at window-created", async () => {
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
            const created = new FakeWindow(97, "App", { x: 200, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
            display.addWindow(created);
            display.fire("window-created", display as never, created as never);
            assert.equal(created.mappedInhibitCount, 0, "native mode never inhibits a newcomer");
            const state = (ext as unknown as { _state: RuntimeState })._state;
            assert.equal(state.ownedMode, false);
            assert.equal(state.visibility?.isHeldNewcomer(created as unknown as WindowLike), false);
            assert.equal(state.visibility?.isLedgered(created as unknown as WindowLike), false);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    // F1: a held standalone newcomer must not be released by
    // mapped or the deadline once a landed hide covers it.
    async function answerShowNewcomer(rig: Rig, extraId: string): Promise<void> {
        const { out, ws } = rig;
        const obs = String(obsSeq += 1);
        await acceptCapture({
            windows: [
                visRow("71", out, ws, true, [10, 10, 300, 300]),
                visRow("73", out, ws, false, null),
                visRow(extraId, out, ws, true, [401, 1, 150, 150]),
            ],
            workspaces: [
                { id: ws, out, bind: "", scope: { kind: "output", out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            outputs: [{ out, view: ws, mode: "tiled", hold: "" }],
            obs,
            intentDesired: [],
        });
        rig.display.modelShowPass();
        await flushMicrotasks();
    }

    function splitRows(rig: Rig, extraId: string): Parameters<typeof acceptCapture>[0] {
        const { out, ws } = rig;
        return {
            windows: [
                visRow("71", out, ws, true, [10, 10, 300, 300]),
                visRow("73", out, ws, false, null),
                visRow(extraId, out, ws, false, null),
            ],
            workspaces: [
                { id: ws, out, bind: "", scope: { kind: "output", out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            outputs: [{ out, view: ws, mode: "tiled", hold: "" }],
            obs: String(obsSeq += 1),
            intentDesired: [],
        };
    }

    // Production landing: in-flight reply, spawn, stale first
    // answer, ticketed second round, then phase 2 lands the
    // hide. Held-only mode skips the reverse split, so the
    // newcomer takeover is the reply's only visibility work.
    // No glue flush before the landing, so the timer cannot
    // fire first.
    async function landHeldStandaloneHide(rig: Rig, id: number, heldOnly = false): Promise<FakeWindow> {
        await convergeHidden(rig);
        if (!heldOnly) {
            await trigger(rig);
            await answerReverse(rig);
            await drainFollowup(rig);
        }
        await trigger(rig);
        const win = spawn(rig, id);
        assert.equal(win.mappedInhibitCount, 1, "held at window-created");
        assert.equal(held(rig, win), true);
        await acceptCapture(splitRows(rig, String(id)));
        for (let attempt = 0; attempt < 12 && !hasPendingCapture(); attempt += 1) {
            await flushMicrotasks();
        }
        assert.ok(hasPendingCapture(), "ticketed second capture in flight");
        await acceptCapture(splitRows(rig, String(id)));
        assert.equal(rig.arrP.mappedInhibitCount, 0, "arriving family shown");
        if (!heldOnly) {
            assert.equal(rig.depP.mappedInhibitCount, 0, "phase 2 has not hidden the departing family yet");
            assert.equal(held(rig, win), true, "still held when phase 2 runs");
        }
        rig.display.modelShowPass();
        await flushMicrotasks();
        assert.equal(rig.depP.mappedInhibitCount, 1, "departing family hidden");
        assert.equal(win.mappedInhibitCount, 1, "phase 2 landed the hide on the newcomer");
        assert.equal(rig.state.visibility?.isLedgered(win as unknown as WindowLike), true);
        return win;
    }

    it("F1 mapped after a landed family hide keeps a held standalone newcomer hidden, then returns on show", async () => {
        const rig = await setup();
        try {
            const win = await landHeldStandaloneHide(rig, 99);
            fireMapped(win);
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(win.mappedInhibitCount, 1, "mapped after the landed hide does not release it");
            assert.equal(rig.state.visibility?.isLedgered(win as unknown as WindowLike), true, "the newcomer stands in the family ledger");
            await drainCreation(rig);
            await trigger(rig);
            await answerShowNewcomer(rig, "99");
            assert.equal(win.mappedInhibitCount, 0, "shown with its family on the return");
            assert.equal(rig.state.visibility?.isLedgered(win as unknown as WindowLike), false);
            assert.equal(held(rig, win), false);
            assert.deepEqual(win.moveCalls, [[false, 401, 1, 150, 150]], "framed on its own workspace after the return");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("F1 deadline after a landed family hide keeps a held standalone newcomer hidden, then returns on show", async () => {
        const rig = await setup();
        try {
            const win = await landHeldStandaloneHide(rig, 100);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(win.mappedInhibitCount, 1, "deadline after the landed hide does not release it");
            assert.equal(held(rig, win), false, "the hold expired into the family ledger");
            assert.equal(rig.state.visibility?.isLedgered(win as unknown as WindowLike), true, "still ledger-hidden with its family");
            await drainCreation(rig);
            await trigger(rig);
            await answerShowNewcomer(rig, "100");
            assert.equal(win.mappedInhibitCount, 0, "shown with its family on the return");
            assert.equal(rig.state.visibility?.isLedgered(win as unknown as WindowLike), false);
            assert.deepEqual(win.moveCalls, [[false, 401, 1, 150, 150]], "framed on its own workspace after the return");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("F1 held-only hidden reply lands the takeover, then mapped and deadline keep it hidden", async () => {
        const rig = await setup();
        try {
            const win = await landHeldStandaloneHide(rig, 103, true);
            fireMapped(win);
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(win.mappedInhibitCount, 1, "mapped after the held-only landing does not release it");
            __flushGlue();
            await flushMicrotasks();
            assert.equal(win.mappedInhibitCount, 1, "deadline after the held-only landing does not release it");
            assert.equal(rig.state.visibility?.isLedgered(win as unknown as WindowLike), true, "still ledger-hidden");
            await drainCreation(rig);
            await trigger(rig);
            await answerShowNewcomer(rig, "103");
            assert.equal(win.mappedInhibitCount, 0, "shown on the return");
            assert.equal(rig.state.visibility?.isLedgered(win as unknown as WindowLike), false);
            assert.deepEqual(win.moveCalls, [[false, 401, 1, 150, 150]], "framed on its own workspace after the return");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("F1 a rolled-back family hide leaves the held newcomer to its deadline", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const win = spawn(rig, 101);
            assert.equal(win.mappedInhibitCount, 1, "held at creation");
            const child = spawn(rig, 102, {
                type: 4,
                parent: win,
                beforeFire: (childWin): void => { refuseNextInhibit(childWin); },
            });
            assert.equal(child.mappedInhibitCount, 0, "the child's hold inhibit was refused");
            assert.equal(held(rig, child), true, "a refusal entry bounds the child");
            child.inhibit_mapped = (): void => { throw new Error("inhibit refused"); };
            // Injected-only branch: hide fails on the child and rolls back.
            assert.equal(
                rig.state.visibility?.hideFamilyContaining(win as unknown as WindowLike),
                false,
                "family hide refused on the child and rolled back",
            );
            assert.equal(held(rig, win), true, "rollback kept the held entry and its bound");
            assert.equal(win.mappedInhibitCount, 1, "the hold count itself was not rolled back");
            __flushGlue();
            await flushMicrotasks();
            assert.equal(win.mappedInhibitCount, 0, "the deadline released the newcomer after the rolled-back hide");
            assert.equal(held(rig, win), false);
            assert.equal(child.mappedInhibitCount, 0);
            assert.equal(rig.depP.mappedInhibitCount, 1, "unrelated hidden family untouched");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });
});

// F4: intent-lane RPC failures must take the same transport
// failure path as every other call (release hidden windows,
// rebind) instead of settling only inside the store/gate while
// retained hides stay down behind a hung broker. Failures are
// delivered as fake D-Bus request timeouts on the real owned
// enable (bootOwnedParked rig), never as direct client callbacks.
describe("intent-lane transport failure (F4)", () => {
    it("F4 WriteFloatIntent timeout releases retained hides and rebinds under a new generation", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            await trigger(rig);
            await answerTwoPhase(rig, { intent: [{ win: "71", data: "bytes-a" }] });
            await waitForPendingPlannerBody("WriteFloatIntent");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "departing family retained hidden behind the gate");
            const framesBefore = rig.arrP.moveCalls.length;
            failPendingPlannerCall("WriteFloatIntent");
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "intent timeout released every hidden window");
            assert.equal(pendingPlannerBody("DiscoverWorld").type, "handshake", "intent timeout queued a rebind handshake");
            // The held gen-1 apply never lands after the release.
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.arrP.moveCalls.length, framesBefore, "no frame written by the fenced held apply");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            // The rebind retires gen-1: fresh handshake, intent
            // re-seed, and a capture under gen-2 only.
            await completePendingHandshake("gen-2");
            await acceptBaselineSettings();
            await completeIntentSeed();
            assert.equal(rig.state.client?.generation, "gen-2");
            await waitForPendingPlannerBody("DescribeWorld");
            await acceptCapture(currentFullRows(rig));
            __flushGlue();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("F4 ReadFloatIntent timeout during a rebind releases retained hides and requeues the bind", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            fenceLocalAuthority(rig.state, "rebind");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "rebind fence keeps hides inside the deadline");
            requestBind(rig.state);
            await completePendingHandshake("gen-2");
            await acceptBaselineSettings();
            await waitForPendingPlannerBody("ReadFloatIntent");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "seed round pending with hides retained");
            failPendingPlannerCall("ReadFloatIntent");
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "read timeout released retained hides");
            assert.equal(pendingPlannerBody("DiscoverWorld").type, "handshake", "read timeout queued a fresh bind");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("F4 stale WriteFloatIntent failure under new authority releases and rebinds nothing", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            await trigger(rig);
            await answerTwoPhase(rig, { intent: [{ win: "71", data: "bytes-a" }] });
            await waitForPendingPlannerBody("WriteFloatIntent");
            // Owner vanish resets gen-1 (the in-flight intent call
            // is cancelled) and releases through the fence; the
            // replacement owner binds gen-2, re-seeds, and hides
            // the departing family again under new authority.
            __vanishPlanner();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            __appearPlanner(":1.43");
            await flushMicrotasks();
            await completePendingHandshake("gen-2");
            await acceptBaselineSettings();
            await completeIntentSeed();
            await waitForPendingPlannerBody("DescribeWorld");
            scopeFromPending(rig);
            await answerTwoPhase(rig, { focus: true });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "new generation hides again");
            assert.equal(rig.state.client?.generation, "gen-2");
            // The stale gen-1 write now fails: cancelled and
            // superseded-epoch settlements never notify, so new
            // authority (hides, generation, binder) is untouched.
            failPendingPlannerCall("WriteFloatIntent");
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            assert.equal(rig.state.client?.generation, "gen-2");
            assert.equal(
                gjsFake.plannerCalls.some((call) => call.method === "DiscoverWorld" && !call.completed),
                false,
                "no rebind queued by the stale failure",
            );
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("F4 WriteFloatIntent failure landing after disposal queues nothing", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            await trigger(rig);
            await answerTwoPhase(rig, { intent: [{ win: "71", data: "bytes-a" }] });
            await waitForPendingPlannerBody("WriteFloatIntent");
            rig.ext.disable();
            const callsBefore = gjsFake.plannerCalls.length;
            failPendingPlannerCall("WriteFloatIntent");
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsBefore, "disposed client sent nothing new");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });
});

// A ledger-hidden window that loses managed status - it leaves
// the capture snapshot as a proven non-candidate
// (notify::window-type, observe's candidate boundary), so core
// never homes it and never publishes a controlled row for it
// again - must still be released. The release rides the reply
// turn that applies its covering capture, never the signal turn
// that reported the type change, and it releases the whole
// ledger-connected modal family exactly once: a hidden dialog
// under a shown ancestor is the section 5 crash shape. An
// unreadable window (incomplete snapshot) is not excluded and
// stays hidden.
describe("owned hidden window becoming excluded", () => {
    const TOOLTIP = 11;
    let obsSeq = 7000;

    function recordUninhibits(rig: Rig): string[] {
        const seen: string[] = [];
        for (const win of [rig.depP, rig.depD]) {
            const original = win.uninhibit_mapped.bind(win);
            win.uninhibit_mapped = (): void => {
                seen.push(`uninhibit:${win.stableSequence}`);
                original();
            };
        }
        return seen;
    }

    function arrRows(rig: Rig): WorldReply["windows"] {
        return [
            visRow("71", rig.out, rig.ws, true, [0, 0, 200, 200]),
            visRow("72", rig.out, rig.ws, true, [210, 0, 100, 100]),
        ];
    }

    // Await the capture the structural signal itself started.
    // (trigger() would advance the invalid floor past its send
    // and stale the reply before it could apply.)
    async function awaitSignalCapture(rig: Rig): Promise<void> {
        for (let attempt = 0; attempt < 12 && !hasPendingCapture(); attempt += 1) {
            await flushMicrotasks();
            __flushGlue();
            rig.display.modelShowPass();
            await flushMicrotasks();
        }
        assert.ok(hasPendingCapture(), "the structural signal started a capture");
        scopeFromPending(rig);
    }

    function wsRows(rig: Rig): Pick<WorldReply, "workspaces" | "outputs"> {
        return {
            workspaces: [
                { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
        };
    }

    it("excluded modal root releases the whole hidden family exactly once, outside the signal turn", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const seen = recordUninhibits(rig);
            // The root becomes a proven non-candidate: observe
            // excludes it from every later snapshot, so core
            // publishes no controlled row for the family (its
            // dialog's root owner is unmanaged).
            rig.depP.windowType = TOOLTIP;
            rig.depP.fire("notify::window-type");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "no show inside the signal turn");
            await awaitSignalCapture(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "no show before the covering reply lands");
            await acceptCapture({ windows: arrRows(rig), ...wsRows(rig), obs: String(obsSeq += 1) });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "excluded root releases its whole ledger family");
            assert.deepEqual(seen, ["uninhibit:74", "uninhibit:73"], "deepest-first, each exactly once");
            // The adapter-only release carries no reply row, so
            // it owes a follow-up capture through the coalesced
            // wake: core must observe the suppression ownership
            // change (the dialog now rides unsuppressed).
            __flushGlue();
            await flushMicrotasks();
            assert.ok(hasPendingCapture(), "adapter-only release owes a follow-up capture");
            await acceptCapture({ windows: arrRows(rig), ...wsRows(rig), obs: String(obsSeq += 1) });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "release is stable, never re-inhibited or re-released");
            assert.deepEqual(seen, ["uninhibit:74", "uninhibit:73"]);
            await drainIfPending();
            assert.deepEqual(seen, ["uninhibit:74", "uninhibit:73"]);
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("excluded release waits under the overview fence and converges on overview-hidden", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            overview.visible = true;
            rig.depP.windowType = TOOLTIP;
            rig.depP.fire("notify::window-type");
            await awaitSignalCapture(rig);
            await acceptCapture({ windows: arrRows(rig), ...wsRows(rig), obs: String(obsSeq += 1) });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "exclusion release deferred under the overview fence");
            overview.visible = false;
            __fireOverview("hidden");
            await awaitSignalCapture(rig);
            await acceptCapture({ windows: arrRows(rig), ...wsRows(rig), obs: String(obsSeq += 1) });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "release lands once the fence clears");
            await drainIfPending();
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            overview.visible = false;
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("excluded modal dialog is released exactly once; its still-managed root stays core-controlled", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            const seen = recordUninhibits(rig);
            rig.depD.windowType = TOOLTIP;
            rig.depD.fire("notify::window-type");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "no show inside the signal turn");
            await awaitSignalCapture(rig);
            // Core still manages the root off-view and repeats
            // its level-triggered hide; the excluded dialog has
            // no row.
            await acceptCapture({
                windows: [...arrRows(rig), visRow("73", rig.out, rig.ws, false, null)],
                ...wsRows(rig),
                obs: String(obsSeq += 1),
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.depD.mappedInhibitCount, 0, "excluded dialog released");
            assert.equal(rig.state.visibility?.isLedgered(rig.depD as unknown as WindowLike), false, "excluded dialog leaves the ledger");
            assert.equal(seen.filter((label) => label === "uninhibit:74").length, 1, "dialog released exactly once");
            // The dialog's live type is proven non-modal, so
            // connectedTargets excludes the parent link and the
            // leaf releases alone: the still-managed parent is
            // never released (no release/reacquire cycle) and
            // keeps its core-controlled hide untouched.
            assert.equal(rig.depP.mappedInhibitCount, 1, "still-managed root keeps its hide");
            assert.equal(rig.state.visibility?.isLedgered(rig.depP as unknown as WindowLike), true, "root stays ledger-owned by core's row");
            assert.equal(seen.filter((label) => label === "uninhibit:73").length, 0, "parent never released");
            await drainIfPending();
            assert.equal(rig.depD.mappedInhibitCount, 0, "excluded dialog stays released");
            assert.equal(seen.filter((label) => label === "uninhibit:74").length, 1, "no second release");
            assert.equal(seen.filter((label) => label === "uninhibit:73").length, 0, "parent still never released");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("scoped-out hidden root releases its whole hidden family exactly once, outside the signal turn", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            // The real-enable scope is baked at build time; the
            // rig flips the same state field the binder sets, so
            // observe and apply read the scoped lane from here.
            rig.state.scope = ["App"];
            const seen = recordUninhibits(rig);
            // Wm-class leaves the baked scope: observe proves
            // the root out of scope and excludes it from every
            // later snapshot; core never homes the family again.
            rig.depP.appId = "Other";
            rig.depP.fire("notify::wm-class");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "no show inside the signal turn");
            await awaitSignalCapture(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "no show before the covering reply lands");
            await acceptCapture({ windows: arrRows(rig), ...wsRows(rig), obs: String(obsSeq += 1) });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "scoped-out root releases its whole ledger family");
            assert.deepEqual(seen, ["uninhibit:74", "uninhibit:73"], "deepest-first, each exactly once");
            await drainIfPending();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "release is stable, never re-inhibited or re-released");
            assert.deepEqual(seen, ["uninhibit:74", "uninhibit:73"]);
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.state.scope = [];
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("an unreadable hidden window is not excluded: incomplete snapshots keep it hidden", async () => {
        const rig = await setup();
        try {
            await convergeHidden(rig);
            // Actor gone without an unmanaged signal: liveness
            // fails, the snapshot goes incomplete, and proven
            // exclusion never lands - the hide must stand.
            rig.depD.destroyed = true;
            await trigger(rig);
            await acceptCapture({
                windows: [...arrRows(rig), visRow("73", rig.out, rig.ws, false, null)],
                ...wsRows(rig),
                obs: String(obsSeq += 1),
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "unreadable keeps the known family hidden");
            await drainIfPending();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });
});

// Section 6 activation: notify::user-time on a ledger-hidden
// window submits focus{win} on the NEXT main-loop turn, never
// in the signal turn. Mutter 51.1 ordering modelled by the
// helpers below: meta_window_activate_full refuses a stale
// nonzero timestamp (before display last_user_time) before
// raising user-time, replaces 0 via the roundtrip monotonic
// clock, raises user-time (notify::user-time) synchronously,
// and only then unminimises the window and its transient
// parents before trying focus (which the still-inhibited
// window refuses). X11 _NET_ACTIVE_WINDOW with 0 is replaced
// with display time first, then the same roundtrip rule.
describe("owned hidden-window activation (section 6)", () => {
    const HIDE_P = 5000;
    const HIDE_D = 5200;
    let actObs = 6000;

    function before32(a: number, b: number): boolean {
        const diff = (a - b) >>> 0;
        return diff !== 0 && diff >= 0x80000000;
    }

    // Seed the user-times the hidden families carry at hide
    // time; the ledger snapshot is taken from these when the
    // converged switch inhibits depP/depD.
    function seedTimes(rig: Rig, now: number, hideP: number = HIDE_P, hideD: number = HIDE_D): void {
        __setMonotonicMs(now);
        rig.depP.userTime = hideP;
        rig.depP.userTimeSet = true;
        rig.depD.userTime = hideD;
        rig.depD.userTimeSet = true;
        rig.display.lastUserTime = hideP;
    }

    // meta_window_set_user_time: updates (and notifies) only
    // when the value is not before the window's previous one.
    function mutterSetUserTime(rig: Rig, win: FakeWindow, ts: number): boolean {
        const value = ts >>> 0;
        // A 0 previous is unset: nothing is before it.
        if (win.userTimeSet && (win.userTime >>> 0) !== 0 && before32(value, win.userTime >>> 0)) {
            return false;
        }
        win.userTime = value;
        win.userTimeSet = true;
        if ((rig.display.lastUserTime >>> 0) === 0 || before32(rig.display.lastUserTime >>> 0, value)) {
            rig.display.lastUserTime = value;
        }
        win.fire("notify::user-time");
        return true;
    }

    // meta_window_activate_full with the section 6 ordering.
    function mutterActivate(rig: Rig, win: FakeWindow, ts: number, now: number): "raised" | "stale" {
        __setMonotonicMs(now);
        const t = ts >>> 0;
        if (t !== 0 && before32(t, rig.display.lastUserTime >>> 0)) {
            win.demandsAttention = true;
            return "stale";
        }
        const effective = t === 0 ? (now >>> 0) : t;
        mutterSetUserTime(rig, win, effective);
        let current: FakeWindow | null = win;
        while (current !== null) {
            current.minimized = false;
            current = current.transientForWin as FakeWindow | null;
        }
        return "raised";
    }

    // Run only idle glue (deferred submissions, capture wakes),
    // never the 1 s fallback timers: those are fired on purpose.
    function flushIdleOnly(): number {
        const due = gjsFake.glueQueue.filter((entry) => entry.kind === "idle");
        gjsFake.glueQueue = gjsFake.glueQueue.filter((entry) => entry.kind !== "idle");
        for (const entry of due) {
            entry.callback();
        }
        return due.length;
    }

    function activationTimeouts(): number {
        return gjsFake.glueQueue.filter((entry) => entry.kind === "timeout" && entry.interval === 1000).length;
    }

    function fireActivationTimeouts(): void {
        const due = gjsFake.glueQueue.filter((entry) => entry.kind === "timeout" && entry.interval === 1000);
        gjsFake.glueQueue = gjsFake.glueQueue.filter((entry) => !(entry.kind === "timeout" && entry.interval === 1000));
        for (const entry of due) {
            entry.callback();
        }
    }

    async function settleCaptures(rig: Rig): Promise<void> {
        for (let attempt = 0; attempt < 4; attempt += 1) {
            flushIdleOnly();
            await flushMicrotasks();
            if (!hasPendingCapture()) {
                return;
            }
            scopeFromPending(rig);
            await acceptCapture(currentFullRows(rig));
        }
        flushIdleOnly();
        await flushMicrotasks();
    }

    async function convergeSettled(rig: Rig): Promise<void> {
        await convergeHidden(rig);
        await settleCaptures(rig);
    }

    async function awaitPendingCapture(rig: Rig): Promise<Record<string, unknown>> {
        for (let attempt = 0; attempt < 12 && !hasPendingCapture(); attempt += 1) {
            flushIdleOnly();
            await flushMicrotasks();
        }
        assert.ok(hasPendingCapture(), "a capture is pending after the deferred turn");
        scopeFromPending(rig);
        return pendingPlannerBody("DescribeWorld");
    }

    function inlineCommandsOf(body: Record<string, unknown>): Array<Record<string, unknown>> {
        const inline = body["inlineCommands"];
        return Array.isArray(inline) ? inline as Array<Record<string, unknown>> : [];
    }

    function assertNoFocusSubmitted(rig: Rig): void {
        assert.equal(rig.state.commandQueue.length, 0, "no focus command queued");
        if (hasPendingCapture()) {
            const inline = inlineCommandsOf(pendingPlannerBody("DescribeWorld"));
            assert.equal(inline.some((cmd) => cmd["op"] === "focus"), false, "no focus command in the pending capture");
        }
    }

    function actWsRows(rig: Rig): Pick<WorldReply, "workspaces" | "outputs"> {
        return {
            workspaces: [
                { id: rig.ws, out: rig.out, bind: "", scope: { kind: "output", out: rig.out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            outputs: [{ out: rig.out, view: rig.ws, mode: "tiled", hold: "" }],
        };
    }

    // A prompt core refusal: the snapshot still hides the
    // departing family and the focus command is rejected.
    async function answerRefusal(rig: Rig): Promise<void> {
        const obs = String(actObs += 1);
        await acceptCapture({
            windows: [
                visRow("71", rig.out, rig.ws, true, [0, 0, 200, 200]),
                visRow("73", rig.out, rig.ws, false, null),
            ],
            ...actWsRows(rig),
            obs,
            inlineResults: [{ outcome: "ready", result: { op: "rejected", kind: "operation-refused" } }],
        });
        rig.display.modelShowPass();
        await flushMicrotasks();
    }

    // A committed reply with no positional result for the pick.
    async function answerNoResults(rig: Rig): Promise<void> {
        const obs = String(actObs += 1);
        await acceptCapture({
            windows: [
                visRow("71", rig.out, rig.ws, true, [0, 0, 200, 200]),
                visRow("73", rig.out, rig.ws, false, null),
            ],
            ...actWsRows(rig),
            obs,
        });
        rig.display.modelShowPass();
        await flushMicrotasks();
    }

    // A committed reply showing the dep family, no inline results.
    async function answerShownNoResults(rig: Rig): Promise<void> {
        const obs = String(actObs += 1);
        await acceptCapture({
            windows: [
                visRow("71", rig.out, rig.ws, false, null),
                visRow("73", rig.out, rig.ws, true, [0, 300, 200, 200]),
            ],
            ...actWsRows(rig),
            obs,
        });
        rig.display.modelShowPass();
        await flushMicrotasks();
    }

    // A committed reply showing the dep family whose only
    // positional result is not-run: the inline fence commits
    // it, but noteAnswers treats not-run as no answer.
    async function answerShownNotRun(rig: Rig): Promise<void> {
        const obs = String(actObs += 1);
        await acceptCapture({
            windows: [
                visRow("71", rig.out, rig.ws, false, null),
                visRow("73", rig.out, rig.ws, true, [0, 300, 200, 200]),
            ],
            ...actWsRows(rig),
            obs,
            inlineResults: [{ outcome: "not-run" }],
        });
        rig.display.modelShowPass();
        await flushMicrotasks();
    }

    // Core accepts focus{73}: dep family enters shown, arr exits.
    async function answerSwitch(rig: Rig, retained?: NonNullable<WorldReply["focusRequest"]>, includeDialog = false, sourceEmpty = false, includeInline = false): Promise<NonNullable<WorldReply["focusRequest"]>> {
        const obs = String(actObs += 1);
        const focusRequest = retained ?? {
            kind: "window" as const, id: "focus-73", target: "73", rev: obs, cause: "explicit-command" as const, out: rig.out, ws: rig.ws, cmdSeq: obs,
            afterShown: {
                op: "op-73", obs,
                members: [{ win: "73", out: rig.out, ws: rig.ws, frame: null },
                    ...(includeDialog ? [{ win: "74", out: rig.out, ws: rig.ws, frame: null }] : [])],
                views: [{ out: rig.out, ws: rig.ws }],
                selected: [{ out: rig.out, ws: rig.ws }],
                departing: [],
            },
        };
        await acceptCapture({
            windows: [
                ...(sourceEmpty ? [] : [visRow("71", rig.out, rig.ws, false, null)]),
                visRow("73", rig.out, rig.ws, true, [0, 300, 200, 200]),
            ],
            ...actWsRows(rig),
            obs,
            ...(retained === undefined || includeInline ? { inlineResults: [{ outcome: "ready", result: null }] } : {}),
            focusRequest,
        });
        rig.display.modelShowPass();
        await flushMicrotasks();
        return focusRequest;
    }

    it("fresh pick submits focus next turn and switches, even over a focused fullscreen window", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            rig.arrP.fullscreen = true;
            rig.display.focus = rig.arrP;
            let depActivated = false;
            const originalActivate = rig.depP.activate.bind(rig.depP);
            rig.depP.activate = (time: number): void => { depActivated = true; originalActivate(time); };
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            assert.equal(rig.state.commandQueue.length, 0, "nothing submitted inside the user-time signal turn");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "no show inside the signal turn");
            const body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }], "focus rides the next capture");
            assert.equal(activationTimeouts(), 1, "the 1 s no-answer fallback is armed");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "submission alone shows nothing");
            await answerSwitch(rig);
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 }, "core switch shows the picked family and hides the old one");
            assert.equal(depActivated, true);
            assert.equal(activationTimeouts(), 0, "the answered activation cancels its fallback");
            await settleCaptures(rig);
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 });
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("keeps the focused departing family visible until a picked family is ready", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            rig.display.focus = rig.arrP;
            const showing = rig.depP.showing_on_its_workspace.bind(rig.depP);
            const logs: string[] = [];
            rig.state.log = createOmnitilerLogger({ debugLogging: () => true, emit: line => logs.push(line) });
            rig.depP.activate = () => {
                rig.display.focus = rig.depP;
                rig.display.fire("notify::focus-window");
            };
            let ready = false;
            rig.depP.showing_on_its_workspace = () => ready && showing();
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            await awaitPendingCapture(rig);
            const request = await answerSwitch(rig);
            assert.equal(rig.display.focus?.stableSequence, 71, "an unready pick must not clear departing focus");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
            await awaitPendingCapture(rig);
            await answerSwitch(rig, request);
            rig.display.focus = rig.arrD;
            rig.display.fire("notify::focus-window");
            await awaitPendingCapture(rig);
            await answerSwitch(rig, request);
            assert.equal(rig.display.focus?.stableSequence, 72, "the departure stays clickable while the pick waits");
            ready = true;
            __setMonotonicMs(20100);
            rig.display.modelShowPass();
            rig.depP.fire("shown");
            await awaitPendingCapture(rig);
            await answerSwitch(rig, request);
            assert.equal(rig.display.focus?.stableSequence, 73);
            assert.deepEqual(logs.filter(line => line.includes("event=owned-focus-readiness-complete")),
                ['[omnitiler] debug: event=owned-focus-readiness-complete request_id=focus-73 output="o0" app="App" elapsed_ms=100']);
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 });
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    for (const newerSwitch of [false, true]) {
        it(newerSwitch ? "drops a delayed pick when a newer switch wins" : "completes visibility when core retires a delayed focus request", async () => {
            const rig = await setup();
            try {
                seedTimes(rig, 20000);
                await convergeSettled(rig);
                rig.display.focus = rig.arrP;
                rig.depP.showing_on_its_workspace = () => false;
                assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
                await awaitPendingCapture(rig);
                await answerSwitch(rig);
                assert.equal(rig.display.focus?.stableSequence, 71);
                const source = rig.state.ownedFocusDeadline.wait?.source;
                assert.ok(source);
                await awaitPendingCapture(rig);
                await acceptCapture({
                    ...actWsRows(rig),
                    obs: String(actObs += 1),
                    windows: [
                        visRow("71", rig.out, rig.ws, newerSwitch, null),
                        visRow("73", rig.out, rig.ws, !newerSwitch, null),
                    ],
                });
                rig.display.modelShowPass();
                assert.equal(rig.depP.activated, false);
                assert.equal(gjsFake.glueQueue.some(entry => entry.id === source), false);
                assert.deepEqual(counts(rig), newerSwitch
                    ? { arrP: 0, arrD: 0, depP: 1, depD: 1 }
                    : { arrP: 1, arrD: 1, depP: 0, depD: 0 });
                assert.deepEqual(rig.display.inhibitViolations, []);
            } finally {
                rig.ext.disable();
                cleanGlobal(rig.scope);
            }
        });
    }

    for (const timerFirst of [false, true]) {
        it(`focuses a window ready at 498 ms with ${timerFirst ? "timer" : "apply"} first`, async () => {
            const rig = await setup();
            try {
                seedTimes(rig, 20000);
                await convergeSettled(rig);
                const showing = rig.depP.showing_on_its_workspace.bind(rig.depP);
                rig.depP.showing_on_its_workspace = () => false;
                assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
                await awaitPendingCapture(rig);
                const request = await answerSwitch(rig);
                __setMonotonicMs(20498);
                rig.depP.showing_on_its_workspace = showing;
                rig.display.modelShowPass();
                __setMonotonicMs(20500);
                if (timerFirst) __flushGlue();
                await awaitPendingCapture(rig);
                __setMonotonicMs(timerFirst ? 20520 : 20505);
                await answerSwitch(rig, request);
                assert.equal(rig.depP.activated, true);
                assert.equal(rig.state.ownedFocusDeadline.expiryCount, 0);
            } finally {
                rig.ext.disable();
                cleanGlobal(rig.scope);
            }
        });
    }

    for (const resolution of ["superseded", "closed", "minimised", "delayed-final", "blocked-at-limit"] as const) {
        it(`settles the deadline safely when ${resolution}`, async () => {
            const rig = await setup();
            try {
                seedTimes(rig, 20000);
                await convergeSettled(rig);
                const showing = rig.depP.showing_on_its_workspace.bind(rig.depP);
                rig.depP.showing_on_its_workspace = () => false;
                assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
                await awaitPendingCapture(rig);
                const request = await answerSwitch(rig);
                const logs: string[] = [];
                rig.state.log = createOmnitilerLogger({ debugLogging: () => false, emit: line => logs.push(line) });
                if (resolution === "delayed-final") {
                    rig.depP.showing_on_its_workspace = showing;
                    rig.display.modelShowPass();
                } else if (resolution === "minimised") {
                    rig.depP.minimized = true;
                }
                __setMonotonicMs(20500);
                __flushGlue();
                await awaitPendingCapture(rig);
                if (resolution === "closed") {
                    rig.depP.destroyed = true;
                } else if (resolution === "blocked-at-limit") {
                    __setMonotonicMs(20505);
                    rig.depP.showing_on_its_workspace = showing;
                    rig.display.modelShowPass();
                }
                if (resolution === "superseded") {
                    await acceptCapture({ ...actWsRows(rig), obs: String(actObs += 1) });
                } else {
                    if (resolution !== "blocked-at-limit") __setMonotonicMs(20601);
                    await answerSwitch(rig, request);
                }
                assert.equal(rig.depP.activated, false);
                const expiries = logs.filter(line => line.includes("event=owned-focus-readiness-expired"));
                const spent = resolution === "delayed-final" || resolution === "blocked-at-limit" ? 1 : 0;
                assert.equal(rig.state.ownedFocusDeadline.expiryCount, spent);
                assert.equal(expiries.length, spent);
                if (resolution === "delayed-final") {
                    assert.match(expiries[0]!, /elapsed_ms=500 limit_ms=500 unready_members=0 reasons=arrival-unproven/);
                } else if (resolution === "blocked-at-limit") {
                    assert.match(expiries[0]!, /elapsed_ms=500 limit_ms=500 unready_members=1 reasons=hidden:1/);
                    await awaitPendingCapture(rig);
                    await answerSwitch(rig, request);
                    assert.equal(rig.state.ownedFocusDeadline.expiryCount, 1);
                }
                assert.equal(rig.state.ownedFocusDeadline.late.size, 0);
            } finally {
                rig.ext.disable();
                cleanGlobal(rig.scope);
            }
        });
    }

    it("logs an already-focused expired wait without counting it as a failed pick", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            const logs: string[] = [];
            rig.state.log = createOmnitilerLogger({ debugLogging: () => false, emit: line => logs.push(line) });
            rig.depP.showing_on_its_workspace = () => false;
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            await awaitPendingCapture(rig);
            const request = await answerSwitch(rig);
            __setMonotonicMs(20500);
            __flushGlue();
            await awaitPendingCapture(rig);
            // The target took focus itself before the expired spend.
            rig.display.focus = rig.depP;
            await answerSwitch(rig, request);
            assert.equal(rig.depP.activated, false, "no second focus write for an already-focused target");
            assert.deepEqual(rig.state.retained.focus.map(row => row.disposition),
                [{ kind: "not-called", reason: "focus-no-reason" }], "core feedback is unchanged");
            assert.equal(rig.state.ownedFocusDeadline.expiryCount, 0, "not a failed pick");
            assert.equal(logs.some(line => line.includes("event=owned-focus-readiness-expired ")), false);
            const [diagnostic] = logs.filter(line => line.includes("event=owned-focus-readiness-expired-already-focused"));
            assert.match(diagnostic!, /elapsed_ms=500 limit_ms=500 unready_members=1 reasons=hidden:1/);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    // A client-constrained target (live height pinned at 180 while the
    // frozen desired frame is 200 high) picked while unfocused: the
    // Alt+Tab flavour raises it through Mutter first, the switch flavour
    // arrives straight from a core workspace switch. Both must still
    // land the pick once the clamped frame is the best achievable proof.
    async function constrainedPickLands(viaAltTab: boolean): Promise<void> {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            const logs: string[] = [];
            rig.state.log = createOmnitilerLogger({ debugLogging: () => false, emit: line => logs.push(line) });
            const originalMove = rig.depP.move_resize_frame.bind(rig.depP);
            rig.depP.move_resize_frame = (userOp, x, y, w, h) => originalMove(userOp, x, y, w, Math.min(h, 180));
            rig.depP.rect = { ...rig.depP.rect, height: 180 };
            if (viaAltTab) {
                assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
                await awaitPendingCapture(rig);
            } else {
                await trigger(rig);
            }
            const obs = String(actObs + 1);
            const request: NonNullable<WorldReply["focusRequest"]> = {
                kind: "window", id: "focus-73", target: "73", rev: obs, cause: "explicit-command", out: rig.out, ws: rig.ws, cmdSeq: obs,
                afterShown: {
                    op: "op-73", obs,
                    members: [{ win: "73", out: rig.out, ws: rig.ws, frame: [0, 300, 200, 200] }],
                    views: [{ out: rig.out, ws: rig.ws }],
                    selected: [{ out: rig.out, ws: rig.ws }],
                    departing: [],
                },
            };
            await answerSwitch(rig, request, false, false, viaAltTab);
            assert.equal(rig.depP.activated, true, "the constrained pick still lands");
            assert.deepEqual(rig.state.retained.focus.map(row => row.disposition),
                [{ kind: "called", setter: "accepted" }], "core feedback is a landed pick");
            assert.deepEqual(rig.state.retained.focus[0]?.arrival?.map(bracket => bracket.frame),
                [[0, 300, 200, 180]], "arrival rides the clamped live frame on the wire");
            assert.equal(logs.some(line => line.includes("event=owned-focus-readiness-expired ")), false);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    }

    it("lands an unfocused Alt+Tab pick whose client constrains its frame", async () => {
        await constrainedPickLands(true);
    });

    it("lands an unfocused workspace-switch pick whose client constrains its frame", async () => {
        await constrainedPickLands(false);
    });

    it("reschedules an early deadline source for only the remaining time", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            rig.depP.showing_on_its_workspace = () => false;
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            await awaitPendingCapture(rig);
            await answerSwitch(rig);
            __setMonotonicMs(20499);
            __flushGlue();
            const wake = gjsFake.glueQueue.find(entry => entry.id === rig.state.ownedFocusDeadline.wait?.source);
            assert.equal(wake?.interval, 1);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("delivers one terminal focus receipt even without visibility progress", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            rig.depP.uninhibit_mapped = () => { throw new Error("release refused"); };
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            await awaitPendingCapture(rig);
            const request = await answerSwitch(rig, undefined, false, true);
            __setMonotonicMs(20500);
            __flushGlue();
            await awaitPendingCapture(rig);
            await answerSwitch(rig, request, false, true);
            assert.deepEqual(rig.state.retained.focus.map(row => row.disposition), [{ kind: "not-called", reason: "focus-show-blocked" }]);
            await awaitPendingCapture(rig);
            await answerSwitch(rig, request, false, true);
            flushIdleOnly();
            await flushMicrotasks();
            assert.equal(rig.state.retained.focus.length, 0);
            assert.equal(hasPendingCapture(), false);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("evicts old readiness observations by capacity and age", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            const logs: string[] = [];
            rig.state.log = createOmnitilerLogger({ debugLogging: () => false, emit: line => logs.push(line) });
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            rig.depP.showing_on_its_workspace = () => false;
            await awaitPendingCapture(rig);
            const request = await answerSwitch(rig);
            // Drive the deadline directly rather than issuing 17 capture and apply cycles.
            const expire = (index: number): void => {
                const now = 21000 + index * 500;
                __setMonotonicMs(now);
                const pick = { ...request, id: `late-${index}` };
                finishOwnedFocusApply(rig.state, pick, undefined, () => {});
                __setMonotonicMs(now + 500);
                __flushGlue();
                finishOwnedFocusApply(rig.state, pick, "not-called", () => {}, true);
            };
            for (let index = 0; index < 17; index += 1) expire(index);
            assert.deepEqual([...rig.state.ownedFocusDeadline.late.keys()],
                Array.from({ length: 16 }, (_, index) => `late-${index + 1}`));
            __setMonotonicMs(60000);
            rig.depP.showing_on_its_workspace = () => true;
            rig.display.modelShowPass();
            noteOwnedFocusLateReadiness(rig.state);
            assert.equal(rig.state.ownedFocusDeadline.late.size, 0);
            assert.equal(logs.some(line => line.includes("event=owned-focus-readiness-late")), false);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("lets one final apply decide a persistent arrival-unproven wait", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            const logs: string[] = [];
            rig.state.log = createOmnitilerLogger({ debugLogging: () => true, emit: line => logs.push(line) });
            const showing = rig.depP.showing_on_its_workspace.bind(rig.depP);
            rig.depP.showing_on_its_workspace = () => false;
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            await awaitPendingCapture(rig);
            const first = await answerSwitch(rig);
            const request = { ...first, afterShown: {
                ...first.afterShown!, selected: [...first.afterShown!.selected, { out: rig.out, ws: "unproved-workspace" }],
            } };
            rig.depP.showing_on_its_workspace = showing;
            rig.display.modelShowPass();
            __setMonotonicMs(20500);
            __flushGlue();
            assert.equal(logs.some(line => line.includes("event=owned-focus-readiness-expired")), false);
            await awaitPendingCapture(rig);
            __setMonotonicMs(20520);
            await answerSwitch(rig, request);
            assert.equal(rig.depP.activated, false);
            assert.equal(logs.some(line => line.includes("event=owned-focus-readiness-expired")), false);
            await awaitPendingCapture(rig);
            await answerSwitch(rig, request);
            assert.deepEqual(rig.state.retained.focus.map(row => row.disposition), [{ kind: "not-called", reason: "focus-show-blocked" }]);
            assert.equal(logs.filter(line => line.includes("unready_members=0 reasons=arrival-unproven")).length, 1);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("does not log a completed wait when the target is refused", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            const logs: string[] = [];
            rig.state.log = createOmnitilerLogger({ debugLogging: () => true, emit: line => logs.push(line) });
            rig.depP.showing_on_its_workspace = () => false;
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            await awaitPendingCapture(rig);
            const request = await answerSwitch(rig);
            rig.depP.minimized = true;
            await awaitPendingCapture(rig);
            await answerSwitch(rig, request);
            assert.deepEqual(rig.state.retained.focus.map(row => row.disposition), [{ kind: "not-called", reason: "focus-show-blocked" }]);
            assert.equal(logs.some(line => line.includes("event=owned-focus-readiness-complete")), false);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    for (const blocker of ["output-unproven", "frame-unproven"] as const) {
        it(`records ${blocker} without exposing a path-like app identity`, async () => {
            const rig = await setup();
            try {
                seedTimes(rig, 20000);
                await convergeSettled(rig);
                const logs: string[] = [];
                rig.state.log = createOmnitilerLogger({ debugLogging: () => false, emit: line => logs.push(line) });
                assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
                await awaitPendingCapture(rig);
                const request = await answerSwitch(rig);
                const [original] = request.afterShown!.members;
                const member = blocker === "output-unproven"
                    ? { ...original!, out: "mismatched-output" }
                    : { ...original! };
                if (blocker === "frame-unproven") {
                    rig.depP.get_frame_rect = (): never => { throw new Error("unreadable frame"); };
                }
                rig.depP.appId = "/private/bin/fixture";
                // Drive diagnostics directly; the fake planner needn't publish synthetic member mismatches.
                const pick = { ...request, id: "diagnostic", afterShown: { ...request.afterShown!, members: [member] } };
                finishOwnedFocusApply(rig.state, pick, undefined, () => {});
                __setMonotonicMs(20500);
                __flushGlue();
                finishOwnedFocusApply(rig.state, pick, "not-called", () => {}, true);
                const [expiry] = logs.filter(line => line.includes("event=owned-focus-readiness-expired"));
                assert.match(expiry!, new RegExp(`app=null .*unready_members=1 reasons=${blocker}:1`));
                assert.equal(logs.some(line => line.includes("/private/")), false);
            } finally {
                rig.ext.disable();
                cleanGlobal(rig.scope);
            }
        });
    }

    for (const blocker of ["hidden", "inhibited", "minimised"] as const) {
        it(`expires once without focusing a family blocked by ${blocker}`, async () => {
            const rig = await setup();
            try {
                const logs: string[] = [];
                rig.state.log = createOmnitilerLogger({ debugLogging: () => false, emit: line => logs.push(line) });
                seedTimes(rig, 20000);
                await convergeSettled(rig);
                rig.display.focus = rig.arrP;
                const showing = rig.depP.showing_on_its_workspace.bind(rig.depP);
                const uninhibit = rig.depP.uninhibit_mapped.bind(rig.depP);
                if (blocker === "inhibited") {
                    rig.depP.uninhibit_mapped = () => { throw new Error("release refused"); };
                } else {
                    rig.depP.showing_on_its_workspace = () => false;
                }
                assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
                await awaitPendingCapture(rig);
                const request = await answerSwitch(rig, undefined, blocker === "minimised");
                __setMonotonicMs(20499);
                structuralInvalid(rig.state);
                await awaitPendingCapture(rig);
                await answerSwitch(rig, request);
                assert.equal(rig.display.focus?.stableSequence, 71);
                assert.equal(logs.filter(line => line.includes("event=owned-focus-readiness-expired")).length, 0);
                if (blocker === "minimised") {
                    rig.depD.minimized = true;
                    rig.depP.showing_on_its_workspace = showing;
                    rig.display.modelShowPass();
                }
                __setMonotonicMs(20500);
                __flushGlue();
                assert.equal(rig.state.ownedFocusDeadline.expiryCount, 0);
                await awaitPendingCapture(rig);
                await answerSwitch(rig, request);
                assert.equal(rig.display.focus, null);
                assert.equal(rig.arrP.mappedInhibitCount, 1, "departing visibility completed");
                assert.equal(rig.depP.activated, false);
                assert.deepEqual(rig.state.retained.focus.map(row => row.disposition), [{ kind: "not-called", reason: "focus-show-blocked" }]);
                await awaitPendingCapture(rig);
                await answerSwitch(rig, request);
                rig.depP.showing_on_its_workspace = showing;
                rig.depP.uninhibit_mapped = uninhibit;
                if (blocker === "inhibited") {
                    assert.equal(rig.state.visibility!.showFamilyContaining(rig.depP), true);
                }
                rig.depD.minimized = false;
                __setMonotonicMs(20600);
                rig.display.modelShowPass();
                const structural = rig.state.structuralCounter;
                rig.depP.fire("shown");
                assert.equal(rig.state.structuralCounter, structural, "late-only readiness does not invalidate");
                structuralInvalid(rig.state);
                await awaitPendingCapture(rig);
                await answerSwitch(rig, request);
                assert.equal(rig.depP.activated, false, "late readiness never focuses the spent request");
                const expiry = logs.filter(line => line.includes("event=owned-focus-readiness-expired"));
                assert.equal(expiry.length, 1);
                assert.match(expiry[0]!, new RegExp(`elapsed_ms=500 limit_ms=500 unready_members=1 reasons=${blocker}:1 session_count=1`));
                assert.equal(logs.filter(line => line.includes("event=owned-focus-readiness-late")).length, 1);
                assert.equal(logs.filter(line => line.includes("event=owned-focus-readiness-complete")).length, 0);
                await settleCaptures(rig);
                const fresh = { ...request, id: "fresh-focus-73", rev: String(actObs + 1), afterShown: null };
                structuralInvalid(rig.state);
                await awaitPendingCapture(rig);
                await answerSwitch(rig, fresh);
                assert.equal(rig.depP.activated, true, "a fresh request for the same window can activate");
                assert.equal(logs.filter(line => line.includes("event=owned-focus-readiness-late")).length, 1);
            } finally {
                rig.ext.disable();
                cleanGlobal(rig.scope);
            }
        });
    }

    for (const cancel of ["new id", "clearRetained", "hotplug", "sleep", "disable"] as const) {
        it(`cancels the readiness deadline on ${cancel}`, async () => {
            const rig = await setup();
            try {
                seedTimes(rig, 20000);
                await convergeSettled(rig);
                rig.depP.showing_on_its_workspace = () => false;
                assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
                await awaitPendingCapture(rig);
                const request = await answerSwitch(rig);
                const source = rig.state.ownedFocusDeadline.wait?.source;
                assert.ok(source);
                if (cancel === "new id") {
                    await awaitPendingCapture(rig);
                    await answerSwitch(rig, { ...request, id: "new-focus-73" });
                    assert.equal(rig.state.ownedFocusDeadline.wait?.id, "new-focus-73");
                }
                if (cancel === "clearRetained") {
                    const remove = GLibFake.source_remove;
                    GLibFake.source_remove = id => {
                        remove(id);
                        if (id === source) throw new Error("deadline source removal threw");
                    };
                    try {
                        clearRetained(rig.state);
                    } finally {
                        GLibFake.source_remove = remove;
                    }
                }
                if (cancel === "hotplug") pauseOwnedHotplug(rig.state);
                if (cancel === "sleep") __firePrepareForSleep(true);
                if (cancel === "disable") rig.ext.disable();
                assert.equal(gjsFake.glueQueue.some(entry => entry.id === source), false);
                if (cancel !== "new id") assert.equal(rig.state.ownedFocusDeadline.wait, null);
            } finally {
                rig.ext.disable();
                cleanGlobal(rig.scope);
            }
        });
    }

    it("a rebind-deadline release forgets the members of a waiting pick", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            rig.depP.showing_on_its_workspace = () => false;
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            await awaitPendingCapture(rig);
            await answerSwitch(rig);
            assert.equal(rig.state.ownedFocusDeadline.wait?.members[0]?.win, "73");
            // Exercise the deadline release itself, without the preceding
            // authority fence (which clears the wait independently).
            rig.state.visibility!.armReleaseDeadline();
            assert.equal(rig.state.visibility!.hasPendingReleaseDeadline(), true);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(rig.state.visibility!.hasPendingReleaseDeadline(), false);
            assert.equal(rig.state.ownedFocusDeadline.wait, null);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("does not actuate a delayed pick after disable", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            rig.display.focus = rig.arrP;
            const showing = rig.depP.showing_on_its_workspace.bind(rig.depP);
            rig.depP.showing_on_its_workspace = () => false;
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            await awaitPendingCapture(rig);
            await answerSwitch(rig);
            assert.equal(rig.display.focus?.stableSequence, 71);
            rig.ext.disable();
            rig.depP.showing_on_its_workspace = showing;
            rig.display.modelShowPass();
            rig.depP.fire("shown");
            await flushMicrotasks();
            assert.equal(rig.depP.activated, false);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 });
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("slow valid and untimestamped picks accept: no age limit, zero is normalised by Mutter", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            // Slow: seconds-old relative to the clock, but newer
            // than the hide-time value and not future.
            assert.equal(mutterActivate(rig, rig.depP, HIDE_P + 1000, 900000), "raised");
            let body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }], "slow valid pick submits");
            await answerRefusal(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            await settleCaptures(rig);
            // Untimestamped: Mutter replaces 0 with the monotonic
            // roundtrip value before raising user-time.
            assert.equal(mutterActivate(rig, rig.depP, 0, 910000), "raised");
            assert.equal(rig.depP.userTime, 910000, "the raised value is the normalised clock, not raw zero");
            body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }], "untimestamped pick submits");
            await answerRefusal(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            await settleCaptures(rig);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("stale Mutter-refused pick and demands-attention submit nothing; a fresh pick then submits", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            // Older than the display last_user_time: Mutter
            // refuses before raising user-time and marks the
            // window demanding attention instead.
            assert.equal(mutterActivate(rig, rig.depP, HIDE_P - 1000, 20000), "stale");
            assert.equal(rig.depP.demandsAttention, true);
            flushIdleOnly();
            await flushMicrotasks();
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "attention alone never switches");
            // Paired positive on the same rig: the handler path
            // itself is live, the stale pick was refused upstream.
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            const body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }]);
            await answerRefusal(rig);
            await settleCaptures(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("hide-time-or-older and future values are rejected by the guard; a fresh value then submits", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            // Exactly the hide-time value: set_user_time accepts
            // the equal write and notifies, so this isolates the
            // newer-than-hide guard (not Mutter refusal).
            rig.depP.userTime = HIDE_P;
            rig.depP.fire("notify::user-time");
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            // Older than the hide-time value, forced past
            // set_user_time's own monotonicity to isolate the guard.
            rig.depP.userTime = HIDE_P - 1;
            rig.depP.fire("notify::user-time");
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            // Future by the compositor clock: Mutter does not
            // check this either; the guard must.
            assert.equal(mutterActivate(rig, rig.depP, 31000, 30000), "raised");
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
            // Paired positive: a fresh, newer, non-future value submits.
            assert.equal(mutterActivate(rig, rig.depP, 31500, 32000), "raised");
            const body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }]);
            await answerRefusal(rig);
            await settleCaptures(rig);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("wrap-around: a value just after a near-2^32 hide time accepts", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 0x1000, 0xfffffff0, 0xfffffff5);
            await convergeSettled(rig);
            assert.equal(mutterActivate(rig, rig.depP, 0x800, 0x1000), "raised");
            const body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }], "wrap-safe newer and not-future");
            await answerRefusal(rig);
            await settleCaptures(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("minimised pick: Mutter unminimises after raising user-time, the deferred capture sees it unminimised", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            rig.depP.minimized = true;
            let depActivated = false;
            const originalActivate = rig.depP.activate.bind(rig.depP);
            rig.depP.activate = (time: number): void => { depActivated = true; originalActivate(time); };
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            assert.equal(rig.depP.minimized, false, "Mutter unminimised inside its own turn, after the raise");
            assert.equal(rig.state.commandQueue.length, 0, "still nothing submitted in the signal turn");
            const body = await awaitPendingCapture(rig);
            const report = body["report"] as { windows?: Array<Record<string, unknown>> };
            const row = report.windows?.find((entry) => entry["win"] === "73");
            assert.equal(row?.["minimized"], false, "the covering capture reports the window unminimised");
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }]);
            await answerSwitch(rig);
            assert.equal(depActivated, true, "focus spend lands on the now-unminimised window");
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 });
            await settleCaptures(rig);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("window destroyed before the deferred turn cancels the pick", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            rig.depP.fire("unmanaged");
            flushIdleOnly();
            await flushMicrotasks();
            flushIdleOnly();
            await flushMicrotasks();
            assert.equal(rig.state.commandQueue.length, 0, "the deferred pick died with the window");
            assert.equal(rig.state.visibility?.isLedgered(rig.depP as unknown as WindowLike), false);
            await settleCaptures(rig);
            assertNoFocusSubmitted(rig);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("generation lost before the deferred turn cancels the pick", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            const pendingBefore = gjsFake.glueQueue.length;
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            assert.ok(gjsFake.glueQueue.length > pendingBefore, "an activation was pending when the generation was lost");
            fenceLocalAuthority(rig.state, "session-lost");
            flushIdleOnly();
            await flushMicrotasks();
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "the fence released the ledger; nothing re-hides or submits");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("disable before the deferred turn cancels the pick and releases", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            rig.ext.disable();
            __flushGlue();
            await flushMicrotasks();
            const pendingFocus = gjsFake.plannerCalls.some((call) =>
                call.method === "DescribeWorld" && !call.completed);
            assert.equal(pendingFocus, false, "no deferred submission ever reached a capture");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "disable released the ledger");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("lock cancels the pending pick (signal and deferred-turn check); unlock then submits", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            __setSessionLocked(true);
            __fireSessionUpdated();
            __setSessionLocked(false);
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "lock released nothing by itself; the pick is simply gone");
            // A pick raised while locked is also refused at the
            // deferred turn, even without a session-change signal.
            __setSessionLocked(true);
            assert.equal(mutterActivate(rig, rig.depP, 19500, 20000), "raised");
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            __setSessionLocked(false);
            // Paired positive after unlock.
            assert.equal(mutterActivate(rig, rig.depP, 19800, 20000), "raised");
            const body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }]);
            await answerRefusal(rig);
            await settleCaptures(rig);
        } finally {
            __setSessionLocked(false);
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("rapid superseded picks: only the last queued pick submits", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            assert.equal(mutterActivate(rig, rig.depD, 19100, 20000), "raised");
            flushIdleOnly();
            await flushMicrotasks();
            assert.deepEqual(
                rig.state.commandQueue.map((entry) => entry.command),
                [{ op: "focus", win: "74" }],
                "the superseded dialog pick replaces the parent pick before submission",
            );
            const body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "74" }], "last queued pick wins on the wire");
            await answerRefusal(rig);
            await settleCaptures(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 });
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("external focus landing on a hidden window still clears synchronously while picks are pending", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            rig.display.focus = rig.depD;
            rig.display.fire("notify::focus-window");
            assert.equal(rig.display.focus, null, "focus-window clear fires in the signal turn (section 5)");
            await settleCaptures(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "the clear alone shows and submits nothing");
            assertNoFocusSubmitted(rig);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("one-second no-answer fallback releases the whole family deepest-first in the timer turn", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            const seen: string[] = [];
            for (const win of [rig.depP, rig.depD]) {
                const original = win.uninhibit_mapped.bind(win);
                win.uninhibit_mapped = (): void => {
                    seen.push(`uninhibit:${win.stableSequence}`);
                    original();
                };
            }
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            const body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }]);
            assert.equal(activationTimeouts(), 1, "fallback armed at submission");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "still hidden while unanswered");
            // The capture is never answered; the timer turn is a
            // safe turn for show (never a Mutter signal turn).
            fireActivationTimeouts();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "no answer within 1 s releases the family where it is");
            assert.deepEqual(seen, ["uninhibit:74", "uninhibit:73"], "whole family, deepest first, exactly once");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("timely refusal cancels the fallback and leaves the family hidden", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            const body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }]);
            assert.equal(activationTimeouts(), 1, "fallback armed at submission");
            await answerRefusal(rig);
            assert.equal(activationTimeouts(), 0, "the prompt refusal answered the activation");
            fireActivationTimeouts();
            __flushGlue();
            await flushMicrotasks();
            await settleCaptures(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "prompt refusal stays hidden");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("zero hide baseline at >2^31 ms uptime: any real timestamp beats it, a future one still cannot", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 0, 0, 0);
            await convergeSettled(rig);
            const now = 0x80001000;
            assert.equal(mutterActivate(rig, rig.depP, 0, now), "raised");
            const body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }], "untimestamped pick at high uptime submits");
            await answerRefusal(rig);
            assert.equal(mutterActivate(rig, rig.depP, (now + 0x1000) >>> 0, now), "raised");
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            await settleCaptures(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "future pick rejected, family stays hidden");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("a startup hold's user-time is not an activation pick", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            const newcomer = new FakeWindow(
                75, "App", { x: 400, y: 0, width: 150, height: 150 },
                rig.display.manager.workspaces[0] as WorkspaceLike,
            );
            newcomer.userTime = 5000;
            newcomer.userTimeSet = true;
            rig.display.addWindow(newcomer);
            rig.display.fire("window-created", rig.display as never, newcomer as never);
            assert.equal(rig.state.visibility?.isHeldNewcomer(newcomer as unknown as WindowLike), true, "newcomer held");
            newcomer.userTime = 19000;
            newcomer.fire("notify::user-time");
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            assert.equal(activationTimeouts(), 0, "held newcomer arms no fallback");
            newcomer.fire("notify::mapped", newcomer as never);
            rig.display.modelShowPass();
            await flushMicrotasks();
            flushIdleOnly();
            await flushMicrotasks();
            assert.equal(newcomer.mappedInhibitCount, 0, "startup hold released on mapped");
            assertNoFocusSubmitted(rig);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("held newcomer converted by a family hide refreshes its baseline: its startup user-time is not a pick", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            const newcomer = new FakeWindow(
                75, "App", { x: 400, y: 0, width: 150, height: 150 },
                rig.display.manager.workspaces[0] as WorkspaceLike,
            );
            // Created before Mutter sets its startup user-time:
            // the hold snapshots the unset 0 baseline.
            rig.display.addWindow(newcomer);
            rig.display.fire("window-created", rig.display as never, newcomer as never);
            assert.equal(rig.state.visibility?.isHeldNewcomer(newcomer as unknown as WindowLike), true, "newcomer held");
            assert.equal(rig.state.visibility?.hideUserTimeOf(newcomer as unknown as WindowLike), 0, "hold baseline is the unset startup value");
            // Mutter sets the startup user-time while held; the
            // hold swallows it as a pick.
            assert.equal(mutterSetUserTime(rig, newcomer, 19000), true);
            newcomer.fire("notify::user-time");
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            // A landed family hide converts the hold into a
            // ledger hide: the baseline must refresh to the
            // startup value, or an equal rewrite reads newer.
            assert.equal(rig.state.visibility?.hideFamilyContaining(newcomer as unknown as WindowLike), true, "family hide lands on the held newcomer");
            assert.equal(rig.state.visibility?.isHeldNewcomer(newcomer as unknown as WindowLike), false, "conversion drops the hold");
            assert.equal(rig.state.visibility?.isLedgered(newcomer as unknown as WindowLike), true, "converted newcomer is ledger-hidden");
            // meta_window_set_user_time with the equal value
            // still fires notify::user-time in Mutter.
            assert.equal(mutterSetUserTime(rig, newcomer, 19000), true);
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            assert.equal(activationTimeouts(), 0, "startup user-time arms no fallback after conversion");
            // Paired positive: a genuinely newer value is a pick.
            assert.equal(mutterSetUserTime(rig, newcomer, 19500), true);
            flushIdleOnly();
            await flushMicrotasks();
            assert.deepEqual(
                rig.state.commandQueue.map((entry) => entry.command),
                [{ op: "focus", win: "75" }],
                "newer user-time after conversion still attempts focus",
            );
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("held dialog kept hidden at its deadline refreshes its baseline: its startup user-time is not a pick", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            const dialog = new FakeWindow(
                76, "App", { x: 400, y: 0, width: 150, height: 150 },
                rig.display.manager.workspaces[0] as WorkspaceLike,
            );
            dialog.windowType = 4;
            dialog.transientForWin = rig.depP as unknown as WindowLike;
            rig.display.addWindow(dialog);
            rig.display.fire("window-created", rig.display as never, dialog as never);
            assert.equal(rig.state.visibility?.isHeldNewcomer(dialog as unknown as WindowLike), true, "dialog held");
            assert.equal(rig.state.visibility?.hideUserTimeOf(dialog as unknown as WindowLike), 0, "hold baseline is the unset startup value");
            assert.equal(mutterSetUserTime(rig, dialog, 19000), true);
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            // The 2 s deadline fires under its hidden parent
            // (depP stands ledger-hidden after converge): the
            // dialog stays ledger-hidden and the baseline must
            // refresh to the startup value.
            __flushGlue();
            await flushMicrotasks();
            assert.equal(rig.state.visibility?.isHeldNewcomer(dialog as unknown as WindowLike), false, "deadline drops the hold");
            assert.equal(rig.state.visibility?.isLedgered(dialog as unknown as WindowLike), true, "dialog stays ledger-hidden under its parent");
            assert.equal(dialog.mappedInhibitCount, 1, "deadline did not release the dialog");
            assert.equal(mutterSetUserTime(rig, dialog, 19000), true);
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            assert.equal(activationTimeouts(), 0, "startup user-time arms no fallback after the deadline");
            // Paired positive: a genuinely newer value is a pick.
            assert.equal(mutterSetUserTime(rig, dialog, 19500), true);
            flushIdleOnly();
            await flushMicrotasks();
            assert.deepEqual(
                rig.state.commandQueue.map((entry) => entry.command),
                [{ op: "focus", win: "76" }],
                "newer user-time after the deadline still attempts focus",
            );
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("held dialog left ledger-hidden by a failed deadline release refreshes its baseline: its startup user-time is not a pick", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            const dialog = new FakeWindow(
                79, "App", { x: 400, y: 0, width: 150, height: 150 },
                rig.display.manager.workspaces[0] as WorkspaceLike,
            );
            dialog.windowType = 4;
            dialog.transientForWin = rig.arrP as unknown as WindowLike;
            rig.display.addWindow(dialog);
            rig.display.fire("window-created", rig.display as never, dialog as never);
            assert.equal(rig.state.visibility?.isHeldNewcomer(dialog as unknown as WindowLike), true, "dialog held");
            assert.equal(mutterSetUserTime(rig, dialog, 19000), true);
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            // The deadline releases into the shown family, but
            // the dialog's uninhibit throws once: it stays
            // ledger-hidden, a hold conversion by failed release.
            const realUninhibit = dialog.uninhibit_mapped.bind(dialog);
            let strikes = 1;
            dialog.uninhibit_mapped = (): void => {
                if (strikes > 0) {
                    strikes -= 1;
                    throw new Error("uninhibit refused");
                }
                realUninhibit();
            };
            __flushGlue();
            await flushMicrotasks();
            assert.equal(rig.state.visibility?.isHeldNewcomer(dialog as unknown as WindowLike), false, "deadline drops the hold");
            assert.equal(rig.state.visibility?.isLedgered(dialog as unknown as WindowLike), true, "failed release leaves the dialog ledger-hidden");
            assert.equal(dialog.mappedInhibitCount, 1, "dialog was never released");
            assert.equal(mutterSetUserTime(rig, dialog, 19000), true);
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            assert.equal(activationTimeouts(), 0, "startup user-time arms no fallback after failed deadline release");
            assert.equal(mutterSetUserTime(rig, dialog, 19500), true);
            flushIdleOnly();
            await flushMicrotasks();
            assert.deepEqual(
                rig.state.commandQueue.map((entry) => entry.command),
                [{ op: "focus", win: "79" }],
                "newer user-time after failed deadline release still attempts focus",
            );
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("held dialog hidden by the deferred mapped fire refreshes its baseline: its startup user-time is not a pick", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            const dialog = new FakeWindow(
                77, "App", { x: 400, y: 0, width: 150, height: 150 },
                rig.display.manager.workspaces[0] as WorkspaceLike,
            );
            dialog.windowType = 4;
            dialog.transientForWin = rig.depP as unknown as WindowLike;
            // The parent link reads unreadable at mapped time
            // (family unknown, so the release defers), then
            // recovers before the deferred fire.
            let linkBroken = true;
            const realTransient = dialog.get_transient_for.bind(dialog);
            dialog.get_transient_for = (): WindowLike | null => {
                if (linkBroken) {
                    throw new Error("parent link unreadable");
                }
                return realTransient();
            };
            rig.display.addWindow(dialog);
            rig.display.fire("window-created", rig.display as never, dialog as never);
            assert.equal(rig.state.visibility?.isHeldNewcomer(dialog as unknown as WindowLike), true, "dialog held");
            assert.equal(mutterSetUserTime(rig, dialog, 19000), true);
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            dialog.fire("notify::mapped", dialog as never);
            assert.equal(rig.state.visibility?.isHeldNewcomer(dialog as unknown as WindowLike), true, "mapped release deferred while the family is unknown");
            // The link recovers under the still ledger-hidden
            // depP before the redraw fire: the fire keeps the
            // dialog ledger-hidden, converting the hold.
            linkBroken = false;
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(rig.state.visibility?.isHeldNewcomer(dialog as unknown as WindowLike), false, "deferred fire drops the hold");
            assert.equal(rig.state.visibility?.isLedgered(dialog as unknown as WindowLike), true, "dialog stays ledger-hidden under its parent");
            assert.equal(dialog.mappedInhibitCount, 1, "deferred fire did not release the dialog");
            assert.equal(mutterSetUserTime(rig, dialog, 19000), true);
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            assert.equal(activationTimeouts(), 0, "startup user-time arms no fallback after mapped-fire conversion");
            assert.equal(mutterSetUserTime(rig, dialog, 19500), true);
            flushIdleOnly();
            await flushMicrotasks();
            assert.deepEqual(
                rig.state.commandQueue.map((entry) => entry.command),
                [{ op: "focus", win: "77" }],
                "newer user-time after mapped-fire conversion still attempts focus",
            );
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("held dialog converted on the no-scheduler mapped path refreshes its baseline when the release fails", async () => {
        const rig = await setup();
        const realIdleAdd = GLibFake.idle_add;
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            const dialog = new FakeWindow(
                78, "App", { x: 400, y: 0, width: 150, height: 150 },
                rig.display.manager.workspaces[0] as WorkspaceLike,
            );
            dialog.windowType = 4;
            dialog.transientForWin = rig.depP as unknown as WindowLike;
            let linkBroken = false;
            const realTransient = dialog.get_transient_for.bind(dialog);
            dialog.get_transient_for = (): WindowLike | null => {
                if (linkBroken) {
                    throw new Error("parent link unreadable");
                }
                return realTransient();
            };
            rig.display.addWindow(dialog);
            rig.display.fire("window-created", rig.display as never, dialog as never);
            assert.equal(rig.state.visibility?.isHeldNewcomer(dialog as unknown as WindowLike), true, "dialog held");
            assert.equal(mutterSetUserTime(rig, dialog, 19000), true);
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            // Break the parent link only now (the creation
            // capture has built with it intact).
            linkBroken = true;
            // No scheduler this turn: the laters chain throws
            // and idle_add fails (healing the parent link as it
            // does), so mapped releases immediately. The
            // dialog's uninhibit then throws once, leaving it
            // ledger-hidden: a hold conversion by failed release.
            Object.defineProperty(rig.display, "get_compositor", {
                value: (): never => { throw new Error("laters chain gone"); },
                configurable: true,
            });
            GLibFake.idle_add = (): number => {
                linkBroken = false;
                throw new Error("idle_add unavailable");
            };
            const realUninhibit = dialog.uninhibit_mapped.bind(dialog);
            let strikes = 1;
            dialog.uninhibit_mapped = (): void => {
                if (strikes > 0) {
                    strikes -= 1;
                    throw new Error("uninhibit refused");
                }
                realUninhibit();
            };
            dialog.fire("notify::mapped", dialog as never);
            GLibFake.idle_add = realIdleAdd;
            assert.equal(rig.state.visibility?.isHeldNewcomer(dialog as unknown as WindowLike), false, "immediate mapped release drops the hold");
            assert.equal(rig.state.visibility?.isLedgered(dialog as unknown as WindowLike), true, "failed release leaves the dialog ledger-hidden");
            assert.equal(dialog.mappedInhibitCount, 1, "dialog was never released");
            assert.equal(mutterSetUserTime(rig, dialog, 19000), true);
            flushIdleOnly();
            await flushMicrotasks();
            assert.equal(rig.state.visibility?.hideUserTimeOf(dialog as unknown as WindowLike), 19000, "immediate-path conversion refreshed the baseline");
            assertNoFocusSubmitted(rig);
            assert.equal(activationTimeouts(), 0, "startup user-time arms no fallback after immediate-path conversion");
            assert.equal(mutterSetUserTime(rig, dialog, 19500), true);
            flushIdleOnly();
            await flushMicrotasks();
            assert.deepEqual(
                rig.state.commandQueue.map((entry) => entry.command),
                [{ op: "focus", win: "78" }],
                "newer user-time after immediate-path conversion still attempts focus",
            );
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            GLibFake.idle_add = realIdleAdd;
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("a committed reply with no positional result is no answer: the fallback stays armed", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            const body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }]);
            assert.equal(activationTimeouts(), 1, "fallback armed at submission");
            await answerNoResults(rig);
            assert.equal(activationTimeouts(), 1, "missing result keeps the fallback armed");
            fireActivationTimeouts();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "unanswered pick releases in the timer turn");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("a stale-at-receive committed reply still answers the pick but applies nothing", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            const body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }]);
            assert.equal(activationTimeouts(), 1, "fallback armed at submission");
            rig.state.client?.noteNativeInvalid(advanceCounter(rig.state, "invalid"));
            await answerRefusal(rig);
            assert.equal(activationTimeouts(), 0, "the committed stale reply proved the prompt answer");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "stale reply applied nothing");
            await settleCaptures(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "family stays hidden");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("missing answer, normal show, then re-hide: the stale fallback must not reopen the new episode", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            const body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }]);
            assert.equal(activationTimeouts(), 1, "fallback armed at submission");
            // Normal show on this reply carrying only a
            // not-run positional result for the pick: the
            // inline fence commits the reply, but noteAnswers
            // treats not-run as no answer and cannot cancel
            // the fallback, so only the ledger drop on show
            // can. (A reply with no inline lane at all would
            // fail the fence for this sent command, and a
            // ready result would cancel via noteAnswers.)
            await answerShownNotRun(rig);
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 }, "family shown normally");
            assert.equal(activationTimeouts(), 0, "ledger drop cancelled the stale fallback");
            rig.display.fire("notify::focus-window");
            await awaitPendingCapture(rig);
            await answerNoResults(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "family re-hidden: new episode");
            fireActivationTimeouts();
            __flushGlue();
            await flushMicrotasks();
            await settleCaptures(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "stale fallback must not reopen the new hide episode");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("show before the deferred turn cancels the deferred submit, even across a re-hide", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            // A capture already in flight before the pick: its
            // reply can show the family while the pick is still
            // deferred in the idle queue.
            rig.display.fire("notify::focus-window");
            const flight = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(flight), [], "in-flight capture carries no pick");
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            assert.equal(rig.state.commandQueue.length, 0, "pick still deferred, not submitted");
            await answerShownNoResults(rig);
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 }, "family shown normally");
            // Re-hide on the same generation, then turn the loop.
            rig.display.fire("notify::focus-window");
            const rehide = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(rehide), [], "cancelled deferred pick never submits");
            await answerNoResults(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "family re-hidden: new episode");
            flushIdleOnly();
            await flushMicrotasks();
            assertNoFocusSubmitted(rig);
            assert.equal(activationTimeouts(), 0, "no fallback armed for the cancelled pick");
            await settleCaptures(rig);
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "new hide episode untouched");
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("saturation-only local refusal arms the same 1 s no-answer release", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            for (let index = 0; index < 128; index += 1) {
                rig.state.commandQueue.push({
                    command: { op: "focus", win: "71" },
                    stamp: null,
                    implicit: false,
                    token: "fill",
                });
            }
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            flushIdleOnly();
            await flushMicrotasks();
            assert.equal(rig.state.commandQueue.length, 128, "pick refused at the cap, never queued");
            assert.equal(activationTimeouts(), 1, "saturation-only refusal arms the fallback");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "still hidden while unanswered");
            fireActivationTimeouts();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "no answer within 1 s releases the family");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.state.commandQueue.length = 0;
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("second hidden pick does not cancel the first pick's unanswered fallback", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            const seen: string[] = [];
            for (const win of [rig.depP, rig.depD]) {
                const original = win.uninhibit_mapped.bind(win);
                win.uninhibit_mapped = (): void => {
                    seen.push(`uninhibit:${win.stableSequence}`);
                    original();
                };
            }
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            let body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }], "first flight carries only the first pick");
            assert.equal(activationTimeouts(), 1, "first pick fallback armed");
            const firstToken = rig.state.commandQueue[0]?.token;
            assert.match(firstToken ?? "", /^hidden-activation:73:/, "first queued command is the 73 pick");
            // Second pick of another hidden window before the
            // first flight is answered: submitting it must not
            // cancel the first window's fallback.
            assert.equal(mutterActivate(rig, rig.depD, 19100, 20000), "raised");
            flushIdleOnly();
            await flushMicrotasks();
            assert.equal(activationTimeouts(), 2, "both unanswered fallbacks stay armed");
            assert.deepEqual(
                rig.state.commandQueue.map((entry) => [entry.command, entry.token]),
                [
                    [{ op: "focus", win: "73" }, firstToken],
                    [{ op: "focus", win: "74" }, rig.state.commandQueue[1]?.token],
                ],
                "both picks queued in order, first pick still ahead",
            );
            const secondToken = rig.state.commandQueue[1]?.token;
            assert.match(secondToken ?? "", /^hidden-activation:74:/, "second queued command is the 74 pick");
            // First flight commits with a positional not-run for
            // its sole command (73): no answer, fallback stays.
            const obs = String(actObs += 1);
            await acceptCapture({
                windows: [
                    visRow("71", rig.out, rig.ws, true, [0, 0, 200, 200]),
                    visRow("73", rig.out, rig.ws, false, null),
                ],
                ...actWsRows(rig),
                obs,
                inlineResults: [{ outcome: "not-run" }],
            });
            rig.display.modelShowPass();
            await flushMicrotasks();
            assert.equal(activationTimeouts(), 2, "not-run answers neither pick");
            // The committed first flight retired the 73 command;
            // the follow-up flight carries only the second pick.
            assert.deepEqual(
                rig.state.commandQueue.map((entry) => entry.token),
                [secondToken],
                "only the second pick remains queued",
            );
            body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "74" }], "second flight carries only the second pick");
            // Prompt refusal answers only the second pick (its
            // sole positional result); the first fallback survives.
            await answerRefusal(rig);
            assert.equal(activationTimeouts(), 1, "refusal cancels only the second pick's fallback");
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 1, depD: 1 }, "still hidden while the first pick is unanswered");
            fireActivationTimeouts();
            assert.deepEqual(counts(rig), { arrP: 0, arrD: 0, depP: 0, depD: 0 }, "first pick fallback still releases its family");
            assert.deepEqual(seen, ["uninhibit:74", "uninhibit:73"], "surviving fallback releases the family exactly once, deepest first");
            assert.equal(activationTimeouts(), 0, "no fallback left armed");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("same-family picks: a normal show cancels every per-window fallback via ledger drop", async () => {
        const rig = await setup();
        try {
            seedTimes(rig, 20000);
            await convergeSettled(rig);
            assert.equal(mutterActivate(rig, rig.depP, 19000, 20000), "raised");
            let body = await awaitPendingCapture(rig);
            assert.deepEqual(inlineCommandsOf(body), [{ op: "focus", win: "73" }]);
            assert.equal(mutterActivate(rig, rig.depD, 19100, 20000), "raised");
            flushIdleOnly();
            await flushMicrotasks();
            assert.equal(activationTimeouts(), 2, "parent and dialog fallbacks both armed");
            await answerNoResults(rig);
            assert.equal(activationTimeouts(), 2, "missing result keeps both fallbacks armed");
            assert.ok(
                rig.state.commandQueue.some((entry) => entry.command.op === "focus" && entry.command.win === "74"),
                "second pick is queued on the follow-up flight",
            );
            // Normal show carrying only a not-run result for the
            // in-flight pick: noteAnswers cannot cancel either, so
            // only the per-window ledger drops can.
            await answerShownNotRun(rig);
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 }, "family shown normally");
            assert.equal(activationTimeouts(), 0, "ledger drops cancelled both fallbacks");
            fireActivationTimeouts();
            __flushGlue();
            await flushMicrotasks();
            await settleCaptures(rig);
            assert.deepEqual(counts(rig), { arrP: 1, arrD: 1, depP: 0, depD: 0 }, "cancelled fallbacks changed nothing after the show");
            assert.deepEqual(rig.display.inhibitViolations, []);
        } finally {
            rig.ext.disable();
            cleanGlobal(rig.scope);
        }
    });

    it("native mode never subscribes notify::user-time", async () => {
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
            assert.equal(state.activation, null, "no activation lane in native mode");
            assert.equal((win.handlers.get("notify::user-time") ?? []).length, 0, "no user-time handler connected");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });
});
