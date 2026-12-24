// Owned-mode display hotplug pause (section 7, "Display
// removed or returned"): monitors-changed pauses capture
// locally instead of retiring the session. These tests drive
// the real capture loop (bootParked native boot, then owned
// mode switched on behind the real intent gate, the
// owned-visibility rig pattern) and fire the backend monitor
// manager's monitors-changed signal. Capture must stay flat
// while the pause stands, resume in the same session on a
// fresh DisplayConfig plus a successful capture, and every
// in-flight lane (reply, phase 2, gate-held apply, queued
// send, newcomer hold) must be fenced by the pause epoch.
// The hidden-modal invariant (a hidden window's ancestors are
// hidden) is checked after every step.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WindowLike, WorkspaceLike } from "gi://Meta";
import type { WorldIntentDesire, WorldIntentStore, WorldReply } from "../../ts/world-client/src/index";
import OmnitilerExtension from "../src/extension";
import { submitInlineCommand } from "../src/capture-loop";
import type { RuntimeState } from "../src/runtime-state";
import { armOwnedVisibility } from "../src/runtime-state";
import { createGnomeIntentGate } from "../src/world-intent";
import { __flushGlue } from "./gjs/GLib";
import { __completeNextPlannerCall, __firePrepareForSleep } from "./gjs/Gio";
import { __resetMain, layoutManager } from "./gjs/main";
import { gjsFake } from "./gjs/state";
import { FakeDisplay, FakeManager, FakeWindow } from "./support/shell-fakes";
import {
    acceptCapture,
    acceptPlannerBind,
    acceptPlannerSettings,
    bootParked,
    cleanGlobal,
    completeDisplayConfig,
    failDisplayConfig,
    fireMonitorsChanged,
    flushMicrotasks,
    installFakeGlobal,
    pendingPlannerBody,
    setMonitorConnectorIndex,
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
    manager: FakeManager;
    arrP: FakeWindow;
    arrD: FakeWindow;
    depP: FakeWindow;
    depD: FakeWindow;
    state: RuntimeState;
    store: StubIntentStore;
    ffcBooleans: Record<string, boolean>;
    out: string;
    ws: string;
}

let obsSeq = 9000;

function nextObs(): string {
    obsSeq += 1;
    return String(obsSeq);
}

function captures(): number {
    return gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length;
}

function handshakes(): number {
    return gjsFake.plannerCalls.filter((call) => call.method === "DiscoverWorld").length;
}

function configFetches(): number {
    return gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length;
}

function hasPendingCapture(): boolean {
    return gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed);
}

// A hidden window's ancestors must all be hidden: an inhibited
// modal under a visible parent is the section 5 crash shape.
function assertModalInvariant(rig: Rig, step: string): void {
    for (const win of rig.display.windows) {
        if (win.mappedInhibitCount <= 0) {
            continue;
        }
        let ancestor: FakeWindow | null = (win.transientForWin as FakeWindow | null) ?? null;
        while (ancestor !== null) {
            assert.ok(
                ancestor.mappedInhibitCount > 0,
                `${step}: hidden window ${win.stableSequence} has visible ancestor ${ancestor.stableSequence}`,
            );
            ancestor = (ancestor.transientForWin as FakeWindow | null) ?? null;
        }
    }
    assert.deepEqual(rig.display.inhibitViolations, [], `${step}: inhibit of a focused family member`);
}

function glueTimeout(interval: number): { id: number } | null {
    const queue = gjsFake.glueQueue as unknown as Array<{ id: number; kind: string; interval: number }>;
    return queue.find((entry) => entry.kind === "timeout" && entry.interval === interval) ?? null;
}

async function setup(): Promise<Rig> {
    gjsFake.reset();
    __resetMain();
    layoutManager.monitors = [{}];
    const ffcBooleans: Record<string, boolean> = { "focus-follows-cursor": false };
    gjsFake.settings = shortcutSettings({}, ffcBooleans);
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
    const rig: Rig = { ext, scope, display, manager, arrP, arrD, depP, depD, state, store, ffcBooleans, out: "", ws: "" };
    assertModalInvariant(rig, "seed");
    return rig;
}

// Two-monitor variant of the rig for the primary-change case:
// DP-1 at index 0, HDMI-1 at index 1, primary switchable.
async function setupPrimary(): Promise<Rig & { primary: { value: number } }> {
    gjsFake.reset();
    __resetMain();
    layoutManager.monitors = [{}, {}];
    const ffcBooleans: Record<string, boolean> = { "focus-follows-cursor": false };
    gjsFake.settings = shortcutSettings({}, ffcBooleans);
    const manager = new FakeManager(1);
    const ws0 = manager.workspaces[0] as InstanceType<typeof FakeManager>["workspaces"][number];
    ws0.workAreas.set(0, { x: 0, y: 0, width: 1280, height: 984 });
    ws0.workAreas.set(1, { x: 1280, y: 0, width: 1920, height: 1040 });
    const arrP = new FakeWindow(71, "App", { x: 0, y: 0, width: 200, height: 200 }, ws0);
    const arrD = new FakeWindow(72, "App", { x: 210, y: 0, width: 100, height: 100 }, ws0);
    arrD.windowType = 4;
    arrD.transientForWin = arrP as unknown as WindowLike;
    const depP = new FakeWindow(73, "App", { x: 1300, y: 0, width: 200, height: 200 }, ws0);
    const depD = new FakeWindow(74, "App", { x: 1510, y: 0, width: 100, height: 100 }, ws0);
    depD.windowType = 4;
    depD.transientForWin = depP as unknown as WindowLike;
    depP.monitor = 1;
    depD.monitor = 1;
    const display = new FakeDisplay(manager, [arrP, arrD, depP, depD], depP);
    display.monitorGeometries = [
        { x: 0, y: 0, width: 1280, height: 1024 },
        { x: 1280, y: 0, width: 1920, height: 1080 },
    ];
    const primary = { value: 0 };
    display.get_primary_monitor = (): number => primary.value;
    const scope = installFakeGlobal(display, manager);
    scope.get_pointer = (): [number, number] => [100, 400];
    setMonitorConnectorIndex("DP-1", 0);
    setMonitorConnectorIndex("HDMI-1", 1);
    const ext = new OmnitilerExtension();
    await bootParked(ext);
    // Complete the boot DisplayConfig fetch so boot reports join
    // outputs (and the primary) through the proved roster.
    completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]]);
    await flushMicrotasks();
    const state = (ext as unknown as { _state: RuntimeState })._state;
    const store = new StubIntentStore();
    state.ownedMode = true;
    armOwnedVisibility(state);
    state.intentStore = store;
    state.intentGate = createGnomeIntentGate(state, store);
    assert.equal(state.visibilityArmed, true);
    assert.equal(state.visibility?.hideFamilyContaining(arrP as unknown as WindowLike), true);
    assert.equal(arrP.mappedInhibitCount, 1);
    assert.equal(arrD.mappedInhibitCount, 1);
    display.modelShowPass();
    const rig: Rig = { ext, scope, display, manager, arrP, arrD, depP, depD, state, store, ffcBooleans, out: "", ws: "" };
    assertModalInvariant(rig, "seed");
    return { ...rig, primary };
}

function scopeFromPending(rig: Rig): void {
    const inFlight = pendingPlannerBody("DescribeWorld");
    const report = inFlight.report as { windows?: Array<{ win?: string; out?: string }> };
    const row = report.windows?.find((entry) => entry.win === "71");
    assert.ok(row?.out !== undefined, "pending report carries the arriving window output");
    rig.out = row.out as string;
    rig.ws = "ws-a";
}

async function poke(rig: Rig): Promise<void> {
    // Genuine native events while paused (or not): each one must
    // reach noteInvalid and stop at the pause fence. The
    // hidden-modal invariant is asserted after every step.
    rig.display.fire("notify::focus-window");
    await flushMicrotasks();
    assertModalInvariant(rig, "poke focus event");
    rig.display.modelShowPass();
    __flushGlue();
    await flushMicrotasks();
    assertModalInvariant(rig, "poke flush");
}

async function trigger(rig: Rig): Promise<void> {
    for (let attempt = 0; attempt < 12 && !hasPendingCapture(); attempt += 1) {
        rig.display.fire("notify::focus-window");
        await flushMicrotasks();
        assertModalInvariant(rig, "trigger focus event");
        __flushGlue();
        await flushMicrotasks();
        assertModalInvariant(rig, "trigger flush");
    }
    assert.equal(hasPendingCapture(), true, "trigger produced a pending capture");
    scopeFromPending(rig);
}

async function untilPending(rig: Rig): Promise<void> {
    for (let attempt = 0; attempt < 12 && !hasPendingCapture(); attempt += 1) {
        await flushMicrotasks();
        if (!hasPendingCapture()) {
            // A show-settle wait armed by focus motion releases
            // on the show pass, not on glue.
            rig.display.modelShowPass();
            __flushGlue();
            await flushMicrotasks();
            assertModalInvariant(rig, "untilPending flush");
        }
    }
    assert.equal(hasPendingCapture(), true, "recovery produced a pending capture");
    scopeFromPending(rig);
}

async function answer(
    rig: Rig,
    rows: WorldReply["windows"],
    opts: { intent?: WorldIntentDesire[]; settle?: boolean } = {},
): Promise<void> {
    const { out, ws } = rig;
    await acceptCapture({
        windows: rows,
        workspaces: [
            { id: ws, out, bind: "", scope: { kind: "output", out }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
        ],
        outputs: [{ out, view: ws, mode: "tiled", hold: "" }],
        obs: nextObs(),
        intentDesired: opts.intent ?? [],
    });
    await flushMicrotasks();
    assertModalInvariant(rig, "reply applied (pre-settle)");
    if (opts.settle !== false) {
        rig.display.modelShowPass();
        await flushMicrotasks();
        assertModalInvariant(rig, "reply settled");
    }
}

async function quiesce(rig: Rig): Promise<number> {
    for (let round = 0; round < 16; round += 1) {
        await flushMicrotasks();
        rig.display.modelShowPass();
        __flushGlue();
        await flushMicrotasks();
        assertModalInvariant(rig, "quiesce round flush");
        if (!hasPendingCapture()) {
            break;
        }
        scopeFromPending(rig);
        await answer(rig, []);
    }
    assert.equal(hasPendingCapture(), false, "settled to quiescence");
    const settled = captures();
    __flushGlue();
    await flushMicrotasks();
    assert.equal(captures(), settled, "exact quiescence: no further captures");
    assertModalInvariant(rig, "quiescence");
    return settled;
}

function completeFresh(): void {
    setMonitorConnectorIndex("HDMI-1", 0);
    completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"]]);
}

async function teardown(rig: Rig): Promise<void> {
    rig.ext.disable();
    cleanGlobal(rig.scope);
}

describe("owned hotplug pause (section 7)", () => {
    it("pause blocks capture until a fresh DisplayConfig lands, then resumes in the same session", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            await answer(rig, [
                visRow("71", rig.out, rig.ws, true, null),
                visRow("73", rig.out, rig.ws, false, null),
            ]);
            const settled = await quiesce(rig);
            const shakes = handshakes();

            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(rig.state.ownedHotplugPaused, true, "pause stands after the signal");
            await poke(rig);
            await poke(rig);
            assert.equal(captures(), settled, "no capture while the pause stands");
            assert.equal(hasPendingCapture(), false);

            completeFresh();
            await untilPending(rig);
            assert.equal(rig.state.ownedHotplugPaused, true, "pause lifts only on a successful capture");
            await answer(rig, [
                visRow("71", rig.out, rig.ws, true, null),
                visRow("73", rig.out, rig.ws, false, null),
            ]);
            assert.equal(rig.state.ownedHotplugPaused, false, "successful fresh capture lifts the pause");
            assert.equal(handshakes(), shakes, "same session: no fresh handshake on resume");
            await quiesce(rig);
            assert.equal(rig.depP.mappedInhibitCount, 1, "departing family re-hidden by the resume reply");
        } finally {
            await teardown(rig);
        }
    });

    it("repeated signal re-fetches and re-fences without re-arming the deadline", async () => {
        const rig = await setup();
        try {
            const fetches0 = configFetches();
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(configFetches(), fetches0 + 1, "first signal fetches a fresh DisplayConfig");
            const deadline1 = glueTimeout(5000);
            assert.ok(deadline1 !== null, "5 s release deadline armed on the first pause");

            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(configFetches(), fetches0 + 2, "repeat signal re-fetches");
            const deadline2 = glueTimeout(5000);
            assert.ok(deadline2 !== null);
            assert.equal(deadline2.id, deadline1.id, "repeat signal does not re-arm the deadline");

            // Post-pause capture in flight, then a further repeat:
            // its reply rides the pre-repeat epoch and must not
            // apply, cancel the deadline, or lift the pause.
            completeFresh();
            await flushMicrotasks();
            assert.equal(hasPendingCapture(), true, "post-pause capture in flight");
            scopeFromPending(rig);
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            await answer(rig, [visRow("71", rig.out, rig.ws, true, [10, 10, 300, 300])]);
            assert.deepEqual(rig.arrP.moveCalls, [], "stale-epoch reply never applied");
            assert.equal(rig.arrP.mappedInhibitCount, 1, "stale-epoch reply did not show the family");
            assert.equal(rig.state.ownedHotplugPaused, true, "stale-epoch reply does not lift the pause");
            assert.equal(glueTimeout(5000)?.id, deadline1.id, "deadline still anchored at the first signal");
            assertModalInvariant(rig, "stale reply fenced");

            completeFresh();
            await untilPending(rig);
            await answer(rig, [visRow("71", rig.out, rig.ws, true, null)]);
            assert.equal(rig.state.ownedHotplugPaused, false, "current-epoch capture lifts the pause");
            assert.equal(rig.arrP.mappedInhibitCount, 0, "current-epoch reply applies");
            assert.equal(glueTimeout(5000), null, "successful capture cancels the deadline");
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("failing DisplayConfig stays paused; a structural event re-arms exactly one fetch", async () => {
        const rig = await setup();
        try {
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            const settled = captures();
            failDisplayConfig();
            await flushMicrotasks();
            assertModalInvariant(rig, "displayconfig failed");
            assert.equal(rig.state.displayConfig.kind, "unavailable");
            assert.equal(rig.state.ownedHotplugPaused, true);

            const fetches = configFetches();
            rig.manager.fire("workspaces-reordered");
            await flushMicrotasks();
            assertModalInvariant(rig, "structural event");
            assert.equal(configFetches(), fetches + 1, "structural event re-arms one bounded fetch");
            assert.equal(captures(), settled, "unavailable config keeps capture paused");
            rig.manager.fire("workspaces-reordered");
            await flushMicrotasks();
            assertModalInvariant(rig, "structural event");
            assert.equal(configFetches(), fetches + 1, "no second fetch while one is active");

            completeFresh();
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false, "recovered config plus capture lifts the pause");
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("zero-row DisplayConfig stays blocked until a proved roster lands", async () => {
        const rig = await setup();
        try {
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            const settled = captures();
            completeDisplayConfig([]);
            await flushMicrotasks();
            assertModalInvariant(rig, "zero-row displayconfig");
            assert.equal(rig.state.displayConfig.kind, "ready");
            assert.equal(rig.state.ownedHotplugPaused, true, "zero displays prove nothing");
            await poke(rig);
            assert.equal(captures(), settled, "zero-row config never captures");

            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            completeFresh();
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false);
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("unproved rosters stay blocked; a mapped roster resumes (index shift)", async () => {
        const rig = await setup();
        try {
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            const settled = captures();
            // HDMI-1 has no live index yet: no proved monitor.
            setMonitorConnectorIndex("HDMI-1", -1);
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"]]);
            await flushMicrotasks();
            assert.equal(rig.state.ownedHotplugPaused, true);
            await poke(rig);
            assert.equal(captures(), settled, "index-less roster never captures");

            // Two distinct indexes against one proved monitor is
            // a count mismatch, also unproved.
            setMonitorConnectorIndex("DP-1", 0);
            setMonitorConnectorIndex("HDMI-1", 1);
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]]);
            await flushMicrotasks();
            assert.equal(rig.state.ownedHotplugPaused, true, "distinct-index count mismatch withholds");
            await poke(rig);
            assert.equal(captures(), settled, "mismatched roster never captures");

            // The index shift lands: HDMI-1 renumbers to the one
            // proved monitor and the roster proves fresh.
            setMonitorConnectorIndex("HDMI-1", 0);
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            completeDisplayConfig([["HDMI-1", "ACME", "Mon", "S1"]]);
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false, "proved roster lifts the pause");
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("deadline releases hidden windows during the pause; a later fresh capture re-hides", async () => {
        const rig = await setup();
        try {
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(rig.arrP.mappedInhibitCount, 1, "pause alone hides nothing new");
            assert.ok(glueTimeout(5000) !== null, "deadline armed");

            __flushGlue();
            await flushMicrotasks();
            assert.equal(rig.arrP.mappedInhibitCount, 0, "deadline released the hidden parent");
            assert.equal(rig.arrD.mappedInhibitCount, 0, "deadline released the modal child with its family");
            assertModalInvariant(rig, "deadline release");
            assert.equal(rig.state.ownedHotplugPaused, true, "release does not lift the pause");

            const settled = captures();
            await poke(rig);
            assert.equal(captures(), settled, "still paused after the deadline fired");

            completeFresh();
            await untilPending(rig);
            await answer(rig, [visRow("71", rig.out, rig.ws, false, null)]);
            assert.equal(rig.state.ownedHotplugPaused, false);
            assert.equal(rig.arrP.mappedInhibitCount, 1, "fresh reply re-hides through the normal apply");
            assert.equal(rig.arrD.mappedInhibitCount, 1, "modal child re-hidden with its parent");
            assertModalInvariant(rig, "re-hide after resume");
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("a reply in flight at the signal is fenced: no apply, no lift", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            await answer(rig, [visRow("71", rig.out, rig.ws, true, [10, 10, 300, 300])]);
            assert.deepEqual(rig.arrP.moveCalls, [], "in-flight reply never framed the window");
            assert.equal(rig.arrP.mappedInhibitCount, 1, "in-flight reply never showed the family");
            assert.equal(rig.state.ownedHotplugPaused, true);
            assertModalInvariant(rig, "in-flight reply fenced");

            completeFresh();
            await untilPending(rig);
            await answer(rig, [visRow("71", rig.out, rig.ws, true, [10, 10, 300, 300])]);
            assert.equal(rig.arrP.mappedInhibitCount, 0, "recovery reply applies normally");
            assert.equal(rig.state.ownedHotplugPaused, false);
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("a gate-held intent apply settling during the pause is dropped, never written", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            await answer(rig, [visRow("71", rig.out, rig.ws, true, [10, 10, 300, 300])], {
                intent: [{ win: "71", data: "bytes-a" }],
            });
            assert.equal(rig.store.writeCount, 1, "intent write in flight, apply held");
            assert.deepEqual(rig.arrP.moveCalls, []);

            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            rig.store.settle(true);
            await flushMicrotasks();
            assertModalInvariant(rig, "intent settle");
            __flushGlue();
            await flushMicrotasks();
            assertModalInvariant(rig, "intent settle flush");
            assert.deepEqual(rig.arrP.moveCalls, [], "held apply dropped at the pause fence");
            assert.equal(hasPendingCapture(), false, "no capture driven while paused");

            completeFresh();
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false);
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("queued send is dropped at the signal and submission is refused while paused", async () => {
        const rig = await setup();
        try {
            assert.equal(
                submitInlineCommand(rig.state, { op: "select-numbered", out: null, index: 1 }, "tok-before"),
                true,
            );
            assert.equal(rig.state.commandQueue.length, 1);
            assertModalInvariant(rig, "send queued");
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(rig.state.commandQueue.length, 0, "queued send dropped at the pause");
            assert.equal(
                submitInlineCommand(rig.state, { op: "select-numbered", out: null, index: 1 }, "tok-during"),
                false,
                "submission refused while paused",
            );
            assertModalInvariant(rig, "send refused");

            completeFresh();
            await untilPending(rig);
            const body = pendingPlannerBody("DescribeWorld") as Record<string, unknown>;
            assert.equal(JSON.stringify(body).includes("tok-before"), false, "dropped send never reaches the wire");
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false);
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("a phase 2 pending at the signal never hides the departing family", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            await answer(rig, [
                visRow("71", rig.out, rig.ws, true, [10, 10, 300, 300]),
                visRow("73", rig.out, rig.ws, false, null),
            ], { settle: false });
            // Phase 1 ran (arriving family shown); phase 2 (the
            // departing hides) is still pending its redraw.
            assert.equal(rig.arrP.mappedInhibitCount, 0, "phase 1 showed the arriving family");
            assert.equal(rig.depP.mappedInhibitCount, 0, "phase 2 has not hidden the departing family yet");

            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assertModalInvariant(rig, "phase 2 cancelled flush");
            assert.equal(rig.depP.mappedInhibitCount, 0, "cancelled phase 2 never hides");
            assert.equal(rig.depD.mappedInhibitCount, 0);
            assertModalInvariant(rig, "phase 2 cancelled");

            completeFresh();
            await untilPending(rig);
            await answer(rig, [
                visRow("71", rig.out, rig.ws, true, null),
                visRow("73", rig.out, rig.ws, false, null),
            ]);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(rig.depP.mappedInhibitCount, 1, "fresh reply hides the departing family");
            assert.equal(rig.depD.mappedInhibitCount, 1);
            assertModalInvariant(rig, "phase 2 after resume");
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("held newcomer 2 s timer is not restarted by the pause", async () => {
        const rig = await setup();
        try {
            const win = new FakeWindow(
                75, "App", { x: 400, y: 0, width: 150, height: 150 },
                rig.manager.workspaces[0] as WorkspaceLike,
            );
            win.transientForWin = rig.arrP as unknown as WindowLike;
            rig.display.windows.push(win);
            rig.display.fire("window-created", rig.display as never, win as never);
            assert.equal(win.mappedInhibitCount, 1, "newcomer held under its hidden parent");
            assert.equal(rig.state.visibility?.isHeldNewcomer(win as unknown as WindowLike), true);
            assertModalInvariant(rig, "newcomer held");
            const hold1 = glueTimeout(2000);
            assert.ok(hold1 !== null, "2 s hold timer armed");

            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            const hold2 = glueTimeout(2000);
            assert.ok(hold2 !== null);
            assert.equal(hold2.id, hold1.id, "pause never restarts the newcomer timer");
            assert.equal(win.mappedInhibitCount, 1, "newcomer still held through the pause");
            assertModalInvariant(rig, "newcomer during pause");

            completeFresh();
            await untilPending(rig);
            await answer(rig, [
                visRow("71", rig.out, rig.ws, true, null),
                visRow("75", rig.out, rig.ws, true, null),
            ]);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(win.mappedInhibitCount, 0, "newcomer released by the fresh reply");
            assertModalInvariant(rig, "newcomer released");
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("sleep during the pause: pause survives the fence, wake recovers on a fresh config", async () => {
        const rig = await setup();
        try {
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(rig.state.ownedHotplugPaused, true);

            __firePrepareForSleep(true);
            await flushMicrotasks();
            assertModalInvariant(rig, "sleep start");
            __flushGlue();
            await flushMicrotasks();
            assertModalInvariant(rig, "sleep start flush");
            assert.equal(rig.state.sleeping, true);
            assert.equal(rig.state.ownedHotplugPaused, true, "pause survives the sleep fence until a successful capture");
            const settled = captures();
            await poke(rig);
            assert.equal(captures(), settled, "no capture while asleep");

            const fetches = configFetches();
            __firePrepareForSleep(false);
            await flushMicrotasks();
            assertModalInvariant(rig, "wake");
            assert.equal(configFetches(), fetches + 1, "wake begins a fresh recovery fetch");
            completeFresh();
            // The wake retire owed a fresh handshake: drive the
            // bind flight the recovery re-arms, then capture.
            for (let attempt = 0; attempt < 12 && !hasPendingCapture(); attempt += 1) {
                await flushMicrotasks();
                rig.display.modelShowPass();
                __flushGlue();
                await flushMicrotasks();
                assertModalInvariant(rig, "recovery bind loop flush");
                const bindPending = gjsFake.plannerCalls.some(
                    (call) => call.method === "DiscoverWorld" && !call.completed,
                );
                if (bindPending) {
                    await acceptPlannerBind();
                }
            }
            assert.equal(hasPendingCapture(), true, "wake recovery reaches a capture");
            scopeFromPending(rig);
            await answer(rig, []);
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("broker loss during the pause releases through the session fence", async () => {
        const rig = await setup();
        try {
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(rig.state.ownedHotplugPaused, true);
            assert.equal(rig.arrP.mappedInhibitCount, 1);

            const notifyLost = (rig.state.client as unknown as { onSessionLost?: (reason: string) => void }).onSessionLost;
            notifyLost?.("planner-vanished");
            await flushMicrotasks();
            assert.equal(rig.state.ownedHotplugPaused, true, "pause lifts only on a successful capture, never at the fence");
            assert.equal(rig.arrP.mappedInhibitCount, 0, "broker loss releases hidden windows at once");
            assert.equal(rig.arrD.mappedInhibitCount, 0);
            assertModalInvariant(rig, "broker loss release");

            const settled = captures();
            completeFresh();
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(captures(), settled, "unbound session captures nothing after the loss");
        } finally {
            await teardown(rig);
        }
    });

    it("disable during the pause leaves no planner traffic behind", async () => {
        const rig = await setup();
        try {
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(rig.state.ownedHotplugPaused, true);

            rig.ext.disable();
            assertModalInvariant(rig, "disable");
            assert.equal(rig.state.disposed, true);
            const settled = gjsFake.plannerCalls.length;
            completeFresh();
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, settled, "no planner traffic after disable");
        } finally {
            cleanGlobal(rig.scope);
        }
    });

    it("a pause during the exact-byte replay fences the ambiguous retirement", async () => {
        const rig = await setup();
        try {
            assert.equal(
                submitInlineCommand(rig.state, { op: "select-numbered", out: null, index: 1 }, "tok-replay"),
                true,
            );
            assertModalInvariant(rig, "send queued for replay");
            await trigger(rig);
            const gen0 = rig.state.settingsGeneration;
            // Not-ready reply with a send outstanding: the loop
            // takes its one exact-byte replay.
            await acceptCapture({ ready: false });
            await flushMicrotasks();
            await untilPending(rig);

            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            await acceptCapture({ ready: false });
            await flushMicrotasks();
            assert.equal(rig.state.ownedHotplugPaused, true, "replayed reply fenced by the pause");
            assert.equal(rig.state.settingsGeneration, gen0, "no ambiguous retirement under the pause");
            assert.equal(rig.state.client?.bound, true, "session still bound after the fenced replay");

            completeFresh();
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false);
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("a settings flight in progress at the signal never sends under the pause", async () => {
        const rig = await setup();
        try {
            // Diverge focus-follows-cursor without its handler:
            // the next capture publishes it mid-round.
            await quiesce(rig);
            rig.state.extensionSettings?.set_boolean("focus-follows-cursor", true);
            assertModalInvariant(rig, "settings change");
            const settingsPending = (): boolean =>
                gjsFake.plannerCalls.some((call) => call.method === "DiscoverWorld" && !call.completed);
            for (let attempt = 0; attempt < 16 && !settingsPending(); attempt += 1) {
                rig.display.fire("notify::focus-window");
                await flushMicrotasks();
                rig.display.modelShowPass();
                __flushGlue();
                await flushMicrotasks();
                assertModalInvariant(rig, "settings staging flush");
                if (hasPendingCapture() && !settingsPending()) {
                    scopeFromPending(rig);
                    await answer(rig, []);
                }
            }
            assert.equal(settingsPending(), true, "settings flight in progress");
            const settled = captures();

            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            await acceptPlannerSettings(true);
            await flushMicrotasks();
            rig.display.modelShowPass();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(captures(), settled, "fenced settings flight sends no capture");
            assert.equal(hasPendingCapture(), false);
            assert.equal(rig.state.ownedHotplugPaused, true);

            completeFresh();
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false);
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("mirrored display: two physical rows on one logical monitor prove fresh", async () => {
        const rig = await setup();
        try {
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            setMonitorConnectorIndex("DP-1", 0);
            setMonitorConnectorIndex("HDMI-1", 0);
            completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]]);
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false, "mirrored rows cover the one logical monitor");
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("disabled monitor: an index-less row never blocks a proved roster", async () => {
        const rig = await setup();
        try {
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            setMonitorConnectorIndex("HDMI-1", 0);
            setMonitorConnectorIndex("DP-1", -1);
            // DP-1 stays index-less (disabled): its row carries no
            // live index and must not withhold freshness.
            completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]]);
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false, "disabled row ignored by the distinct cover");
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("zero displays: no proved monitor means the pause never lifts", async () => {
        const rig = await setup();
        try {
            rig.display.monitorGeometries = [];
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            const settled = captures();
            completeDisplayConfig([]);
            await flushMicrotasks();
            assertModalInvariant(rig, "zero displays displayconfig");
            await poke(rig);
            assert.equal(captures(), settled, "zero displays capture nothing");
            assert.equal(rig.state.ownedHotplugPaused, true);
        } finally {
            await teardown(rig);
        }
    });

    it("a deadline already pending is never extended by the pause", async () => {
        const rig = await setup();
        try {
            rig.state.visibility?.armReleaseDeadline();
            const deadline = glueTimeout(5000);
            assert.ok(deadline !== null, "earlier fence armed the deadline");
            assertModalInvariant(rig, "deadline pre-armed");

            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(rig.state.ownedHotplugPaused, true);
            assert.equal(glueTimeout(5000)?.id, deadline.id, "pause does not re-arm a pending deadline");

            completeFresh();
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false);
            assert.equal(glueTimeout(5000), null, "successful capture cancels the original deadline");
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("newcomer arriving during the pause is held and its 2 s timer still fires", async () => {
        const rig = await setup();
        try {
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();

            const win = new FakeWindow(
                76, "App", { x: 400, y: 300, width: 150, height: 150 },
                rig.manager.workspaces[0] as WorkspaceLike,
            );
            win.transientForWin = rig.arrP as unknown as WindowLike;
            rig.display.windows.push(win);
            rig.display.fire("window-created", rig.display as never, win as never);
            assert.equal(win.mappedInhibitCount, 1, "newcomer held under its hidden parent during the pause");
            assert.ok(glueTimeout(2000) !== null, "2 s hold timer armed during the pause");
            assertModalInvariant(rig, "newcomer during pause");

            __flushGlue();
            await flushMicrotasks();
            assert.equal(win.mappedInhibitCount, 0, "hold released by its own timers during the pause");
            assertModalInvariant(rig, "newcomer timer fired");
            assert.equal(rig.state.ownedHotplugPaused, true, "still paused: timers are not captures");

            completeFresh();
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false);
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("DisplayConfig that never returns: capture stays flat indefinitely", async () => {
        const rig = await setup();
        try {
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            const settled = captures();
            await poke(rig);
            await poke(rig);
            __flushGlue();
            await flushMicrotasks();
            assertModalInvariant(rig, "never-returns flush");
            assert.equal(captures(), settled, "no capture while the config never lands");
            assert.equal(rig.state.ownedHotplugPaused, true);

            completeFresh();
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false);
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("transport-failure broker loss during the pause releases through the fence", async () => {
        const rig = await setup();
        try {
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(rig.state.ownedHotplugPaused, true);
            assert.equal(rig.arrP.mappedInhibitCount, 1);

            const notifyFail = (rig.state.client as unknown as { onTransportFailure?: (method: string, kind: string) => void }).onTransportFailure;
            notifyFail?.("DescribeWorld", "timeout");
            await flushMicrotasks();
            assert.equal(rig.arrP.mappedInhibitCount, 0, "transport failure releases hidden windows");
            assert.equal(rig.arrD.mappedInhibitCount, 0);
            assertModalInvariant(rig, "transport loss release");
            // A transport failure is not a session fence: the
            // pause survives it (and the rebind it queues) until
            // a fresh config plus a successful capture.
            assert.equal(rig.state.ownedHotplugPaused, true, "pause survives a transport failure");

            completeFresh();
            for (let attempt = 0; attempt < 12 && !hasPendingCapture(); attempt += 1) {
                await flushMicrotasks();
                rig.display.modelShowPass();
                __flushGlue();
                await flushMicrotasks();
                assertModalInvariant(rig, "recovery bind loop flush");
                const bindPending = gjsFake.plannerCalls.some(
                    (call) => call.method === "DiscoverWorld" && !call.completed,
                );
                if (bindPending) {
                    await acceptPlannerBind();
                }
            }
            assert.equal(hasPendingCapture(), true, "recovery reaches a capture");
            scopeFromPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false);
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("a settings mismatch landing during the pause neither rebinds nor extends the deadline", async () => {
        const rig = await setup();
        try {
            await quiesce(rig);
            rig.state.extensionSettings?.set_boolean("focus-follows-cursor", true);
            assertModalInvariant(rig, "settings change");
            const settingsPending = (): boolean =>
                gjsFake.plannerCalls.some((call) => call.method === "DiscoverWorld" && !call.completed);
            for (let attempt = 0; attempt < 16 && !settingsPending(); attempt += 1) {
                rig.display.fire("notify::focus-window");
                await flushMicrotasks();
                rig.display.modelShowPass();
                __flushGlue();
                await flushMicrotasks();
                assertModalInvariant(rig, "settings staging flush");
                if (hasPendingCapture() && !settingsPending()) {
                    scopeFromPending(rig);
                    await answer(rig, []);
                }
            }
            assert.equal(settingsPending(), true, "settings flight in progress");

            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(rig.state.ownedHotplugPaused, true);
            const deadline = glueTimeout(5000);
            assert.ok(deadline !== null, "pause armed the deadline");

            // The in-flight settings publication answers with a
            // causal generation mismatch (the setup-error
            // envelope): normally this requestBinds a fresh
            // handshake, whose fence would clear the pause and
            // re-arm the deadline. Under the pause it must do
            // neither.
            const flight = pendingPlannerBody("DiscoverWorld") as { gen?: string };
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                v: 4, outcome: "rejected", kind: "generation-mismatch",
                message: "stale generation", gen: flight.gen ?? "",
            }), "DiscoverWorld"), true);
            await flushMicrotasks();
            rig.display.modelShowPass();
            __flushGlue();
            await flushMicrotasks();
            assertModalInvariant(rig, "mismatch settled");

            assert.equal(rig.state.ownedHotplugPaused, true, "mismatch under pause keeps the pause");
            // The mismatch reset's own fence may release (its
            // session-lane reason), but no fence may leave a
            // NEW deadline pending: either the original timer
            // or none at all.
            const after = glueTimeout(5000);
            assert.ok(after === null || after.id === deadline.id, "mismatch never extends the deadline");
            assert.equal(
                gjsFake.plannerCalls.some((call) => call.method === "DiscoverWorld" && !call.completed),
                false,
                "no rebind flight started under the pause",
            );

            // Recovery: fresh config, the owed rebind, capture.
            completeFresh();
            for (let attempt = 0; attempt < 12 && !hasPendingCapture(); attempt += 1) {
                await flushMicrotasks();
                rig.display.modelShowPass();
                __flushGlue();
                await flushMicrotasks();
                assertModalInvariant(rig, "recovery bind loop flush");
                const bindPending = gjsFake.plannerCalls.some(
                    (call) => call.method === "DiscoverWorld" && !call.completed,
                );
                if (bindPending) {
                    await acceptPlannerBind();
                }
            }
            assert.equal(hasPendingCapture(), true, "recovery reaches a capture");
            scopeFromPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false);
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("primary display change: pause, fresh config, one capture on the new primary", async () => {
        const rig = await setupPrimary();
        try {
            await trigger(rig);
            const before = pendingPlannerBody("DescribeWorld").report as { primary?: string };
            assert.equal(before.primary, "o-DP-1", "boot report names DP-1 primary");
            await answer(rig, []);
            const settled = await quiesce(rig);

            rig.primary.value = 1;
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(rig.state.ownedHotplugPaused, true);
            await poke(rig);
            assert.equal(captures(), settled, "no capture while the primary change is unproved");

            completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]]);
            await flushMicrotasks();
            assertModalInvariant(rig, "fresh displayconfig");
            await untilPending(rig);
            assert.equal(captures(), settled + 1, "exactly one recovery capture");
            const after = pendingPlannerBody("DescribeWorld").report as { primary?: string };
            assert.equal(after.primary, "o-HDMI-1", "recovery report names the new primary");
            await answer(rig, []);
            assert.equal(rig.state.ownedHotplugPaused, false);
            assert.equal(await quiesce(rig), settled + 1, "exact capture count to quiescence");
        } finally {
            await teardown(rig);
        }
    });
});
