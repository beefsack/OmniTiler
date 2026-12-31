// Owned-mode display hotplug pause (section 7, "Display
// removed or returned"): monitors-changed pauses capture
// locally instead of retiring the session. These tests drive
// the real capture loop (bootOwnedParked: real owned enable
// behind the production intent gate, the owned-visibility rig
// pattern) and fire the backend monitor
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
import type { WorldIntentDesire, WorldReply } from "../../ts/world-client/src/index";
import OmnitilerExtension from "../src/extension";
import { retireAuthority, submitInlineCommand } from "../src/capture-loop";
import type { RuntimeState } from "../src/runtime-state";
import { __flushGlue as flushAllGlue, __setTimeoutFailure } from "./gjs/GLib";
import { __completeNextPlannerCall, __firePrepareForSleep } from "./gjs/Gio";
import { __resetMain, layoutManager } from "./gjs/main";
import { gjsFake } from "./gjs/state";
import { FakeDisplay, FakeManager, FakeWindow } from "./support/shell-fakes";
import {
    acceptCapture,
    acceptPlannerBind,
    acceptPlannerSettings,
    answerPendingIntentWrite,
    bootOwnedParked,
    cleanGlobal,
    completeDisplayConfig,
    failDisplayConfig,
    fireMonitorsChanged,
    flushMicrotasks,
    installFakeGlobal,
    intentWriteCount,
    pendingPlannerBody,
    setMonitorConnectorIndex,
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
    manager: FakeManager;
    arrP: FakeWindow;
    arrD: FakeWindow;
    depP: FakeWindow;
    depD: FakeWindow;
    state: RuntimeState;
    ffcBooleans: Record<string, boolean>;
    out: string;
    ws: string;
}

let obsSeq = 9000;

function nextObs(): string {
    obsSeq += 1;
    return String(obsSeq);
}

// The client epoch is private; retirement bumps it, so it is
// the fixture's same-session discriminator.
function clientEpoch(rig: Rig): number | undefined {
    return (rig.state.client as unknown as { epoch?: number } | null)?.epoch;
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
// The new-window hold is the documented exception (it inhibits
// only the newcomer, bounded by its deadline), so held windows
// are exempt from the ancestor-closed check; the fake's
// focused-or-ancestor recording still applies to them.
function assertModalInvariant(rig: Rig, step: string): void {
    for (const win of rig.display.windows) {
        if (win.mappedInhibitCount <= 0) {
            continue;
        }
        if (rig.state.visibility?.isHeldNewcomer(win as unknown as WindowLike) === true) {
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
    assert.deepEqual(rig.display.inhibitViolations, [], `${step}: inhibit of the focus or its ancestor`);
}

// Generic rig flush: runs every queued source except the 5 s
// deadlines (visibility release + hotplug gate), whose fake
// interval the coarse glue flush must not elapse spuriously -
// in real time a loop turn is not 5 s. Tests whose subject is
// the deadline expiry flush everything explicitly.
function __flushGlue(): number {
    const queue = gjsFake.glueQueue as unknown as Array<{ id: number; kind: string; interval: number; callback: () => boolean }>;
    const held = queue.filter((entry) => entry.kind === "timeout" && entry.interval >= 5000);
    const due = queue.filter((entry) => !(entry.kind === "timeout" && entry.interval >= 5000));
    (gjsFake.glueQueue as unknown as typeof held).length = 0;
    (gjsFake.glueQueue as unknown as typeof held).push(...held);
    for (const entry of due) {
        entry.callback();
    }
    return due.length;
}

function glueTimeout(interval: number): { id: number } | null {
    const queue = gjsFake.glueQueue as unknown as Array<{ id: number; kind: string; interval: number }>;
    return queue.find((entry) => entry.kind === "timeout" && entry.interval === interval) ?? null;
}

// Fire only the hotplug gate timer, leaving the visibility
// release deadline queued. A full flush runs the visibility
// release first, and that release can re-arm a DisplayConfig
// fetch (pending) before the gate callback reads the held
// config - which would blur the genuine ready-short versus
// pending-at-expiry seam these tests discriminate.
function fireGateTimer(rig: Rig): void {
    const queue = gjsFake.glueQueue as unknown as Array<{ id: number; kind: string; interval: number; callback: () => boolean }>;
    const id = rig.state.hotplugGateTimerId;
    assert.ok(id !== null, "gate timer armed");
    const index = queue.findIndex((entry) => entry.id === id);
    assert.ok(index >= 0, "gate timer queued");
    const entry = queue.splice(index, 1)[0];
    assert.ok(entry !== undefined, "gate timer queued");
    entry.callback();
}

function bindInFlight(): boolean {
    return gjsFake.plannerCalls.some((call) => call.method === "DiscoverWorld" && !call.completed);
}

async function driveUntilBind(rig: Rig): Promise<void> {
    for (let attempt = 0; attempt < 16 && !bindInFlight(); attempt += 1) {
        await flushMicrotasks();
        rig.display.modelShowPass();
        __flushGlue();
        await flushMicrotasks();
        assertModalInvariant(rig, "bind drive flush");
    }
    assert.equal(bindInFlight(), true, "fresh bind flight started");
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
    await bootOwnedParked(ext);
    const state = (ext as unknown as { _state: RuntimeState })._state;
    assert.equal(state.visibilityArmed, true);
    // Seed: the arriving family starts ledger-hidden.
    assert.equal(state.visibility?.hideFamilyContaining(arrP as unknown as WindowLike), true);
    assert.equal(arrP.mappedInhibitCount, 1);
    assert.equal(arrD.mappedInhibitCount, 1);
    display.modelShowPass();
    const rig: Rig = { ext, scope, display, manager, arrP, arrD, depP, depD, state, ffcBooleans, out: "", ws: "" };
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
    await bootOwnedParked(ext);
    // Complete the boot DisplayConfig fetch so boot reports join
    // outputs (and the primary) through the proved roster.
    completeDisplayConfig([["DP-1", "ACME", "MonTwo", "S2"], ["HDMI-1", "ACME", "Mon", "S1"]]);
    await flushMicrotasks();
    const state = (ext as unknown as { _state: RuntimeState })._state;
    assert.equal(state.visibilityArmed, true);
    assert.equal(state.visibility?.hideFamilyContaining(arrP as unknown as WindowLike), true);
    assert.equal(arrP.mappedInhibitCount, 1);
    assert.equal(arrD.mappedInhibitCount, 1);
    display.modelShowPass();
    const rig: Rig = { ext, scope, display, manager, arrP, arrD, depP, depD, state, ffcBooleans, out: "", ws: "" };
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
    opts: { intent?: WorldIntentDesire[]; settle?: boolean; inlineResults?: WorldReply["inlineResults"] } = {},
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
        ...(opts.inlineResults !== undefined ? { inlineResults: opts.inlineResults } : {}),
    });
    await flushMicrotasks();
    assertModalInvariant(rig, "reply applied (pre-settle)");
    if (opts.settle !== false) {
        rig.display.modelShowPass();
        await flushMicrotasks();
        assertModalInvariant(rig, "reply settled");
    }
}

// Recovery drive that accepts a fresh bind if one is offered
// (the pre-fix expiry path) so same-session assertions report
// the handshake itself, not a missing capture.
async function untilPendingOrBind(rig: Rig): Promise<void> {
    for (let attempt = 0; attempt < 16 && !hasPendingCapture(); attempt += 1) {
        await flushMicrotasks();
        rig.display.modelShowPass();
        __flushGlue();
        await flushMicrotasks();
        assertModalInvariant(rig, "recovery-or-bind loop flush");
        const bindPending = gjsFake.plannerCalls.some(
            (call) => call.method === "DiscoverWorld" && !call.completed,
        );
        if (bindPending) {
            await acceptPlannerBind();
        }
    }
    assert.equal(hasPendingCapture(), true, "recovery produced a pending capture");
    scopeFromPending(rig);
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
            assert.equal(rig.state.hotplugPaused, true, "pause stands after the signal");
            await poke(rig);
            await poke(rig);
            assert.equal(captures(), settled, "no capture while the pause stands");
            assert.equal(hasPendingCapture(), false);

            completeFresh();
            await untilPending(rig);
            assert.equal(rig.state.hotplugPaused, true, "pause lifts only on a successful capture");
            await answer(rig, [
                visRow("71", rig.out, rig.ws, true, null),
                visRow("73", rig.out, rig.ws, false, null),
            ]);
            assert.equal(rig.state.hotplugPaused, false, "successful fresh capture lifts the pause");
            assert.equal(handshakes(), shakes, "same session: no fresh handshake on resume");
            await quiesce(rig);
            assert.equal(rig.depP.mappedInhibitCount, 1, "departing family re-hidden by the resume reply");
        } finally {
            await teardown(rig);
        }
    });

    it("accepted pre-ready capture neither lifts the gate nor cancels the deadline; the ready follow-up still runs", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            await answer(rig, [
                visRow("71", rig.out, rig.ws, true, null),
                visRow("73", rig.out, rig.ws, false, null),
            ]);
            await quiesce(rig);

            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(rig.state.hotplugPaused, true, "pause stands after the signal");
            assert.equal(rig.state.visibility?.hasPendingReleaseDeadline(), true, "deadline armed at the pause");

            completeFresh();
            await untilPending(rig);
            // Accepted but pre-ready: the broker proved nothing
            // (world-client/arm), so section 7's "cancelled only
            // by a successful fresh capture" must leave both the
            // visibility deadline and the hotplug gate standing.
            await acceptCapture({ ready: false });
            await flushMicrotasks();
            assert.equal(rig.state.hotplugPaused, true, "pre-ready reply lifted the hotplug gate");
            assert.equal(
                rig.state.visibility?.hasPendingReleaseDeadline(), true,
                "pre-ready reply cancelled the visibility release deadline",
            );

            // The gate blocks on an unproved config, not on the
            // paused flag: with the fresh config held, the next
            // native event's capture runs and lifts both.
            await poke(rig);
            await untilPending(rig);
            await answer(rig, [
                visRow("71", rig.out, rig.ws, true, null),
                visRow("73", rig.out, rig.ws, false, null),
            ]);
            assert.equal(rig.state.hotplugPaused, false, "ready follow-up did not lift the gate");
            assert.equal(
                rig.state.visibility?.hasPendingReleaseDeadline(), false,
                "ready follow-up did not cancel the deadline",
            );
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("final capture round preserves queued shortcut demand for the finally replay", async () => {
        const rig = await setup();
        try {
            await trigger(rig);
            await answer(rig, [
                visRow("71", rig.out, rig.ws, true, null),
                visRow("73", rig.out, rig.ws, false, null),
            ]);
            await quiesce(rig);

            // One command submitted during each round's flight:
            // rounds 1..31 send the previous round's submission,
            // and each ready commit re-arms the pending ticket
            // from the entry queued behind it. On the final
            // round (32nd) that ticket must be preserved for the
            // finally replay, not spent, or the last entry is
            // stranded in the queue with no capture to carry it.
            await trigger(rig);
            for (let round = 0; round < 32; round += 1) {
                await untilPending(rig);
                const body = pendingPlannerBody("DescribeWorld") as Record<string, unknown>;
                const inline = body["inlineCommands"] as Array<Record<string, unknown>> | undefined;
                const count = inline?.length ?? 0;
                assert.equal(
                    submitInlineCommand(rig.state, { op: "select-numbered", out: rig.out, index: 1 }, "tok-final-round"),
                    true,
                    "submission admitted during flight",
                );
                __flushGlue();
                await flushMicrotasks();
                await answer(rig, [], count > 0
                    ? { inlineResults: Array.from({ length: count }, () => ({ outcome: "ready" as const, result: null })) }
                    : {});
            }
            assert.equal(rig.state.commandQueue.length, 1, "one queued command remains after the final round");
            await flushMicrotasks();
            rig.display.modelShowPass();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(
                hasPendingCapture(), true,
                "final round spent the pending ticket: leftover queued command stranded with no replay capture",
            );
            await answer(rig, [], { inlineResults: [{ outcome: "ready", result: null }] });
            assert.equal(rig.state.commandQueue.length, 0, "leftover command drained by the replay");
            await quiesce(rig);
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
            assert.equal(rig.state.hotplugPaused, true, "stale-epoch reply does not lift the pause");
            assert.equal(glueTimeout(5000)?.id, deadline1.id, "deadline still anchored at the first signal");
            assertModalInvariant(rig, "stale reply fenced");

            completeFresh();
            await untilPending(rig);
            await answer(rig, [visRow("71", rig.out, rig.ws, true, null)]);
            assert.equal(rig.state.hotplugPaused, false, "current-epoch capture lifts the pause");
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
            assert.equal(rig.state.hotplugPaused, true);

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
            assert.equal(rig.state.hotplugPaused, false, "recovered config plus capture lifts the pause");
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
            assert.equal(rig.state.hotplugPaused, true, "zero displays prove nothing");
            await poke(rig);
            assert.equal(captures(), settled, "zero-row config never captures");

            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            completeFresh();
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.hotplugPaused, false);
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
            assert.equal(rig.state.hotplugPaused, true);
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
            assert.equal(rig.state.hotplugPaused, true, "distinct-index count mismatch withholds");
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
            assert.equal(rig.state.hotplugPaused, false, "proved roster lifts the pause");
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("deadline releases hidden windows during the pause; a later fresh capture re-hides", async () => {
        const rig = await setup();
        try {
            const shakes = handshakes();
            const epoch = clientEpoch(rig);
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(rig.arrP.mappedInhibitCount, 1, "pause alone hides nothing new");
            assert.ok(glueTimeout(5000) !== null, "deadline armed");
            // Genuine pending seam: the pause fetch never lands.
            assert.equal(rig.state.displayConfig.kind, "pending", "config pending at the bound");

            fireGateTimer(rig);
            await flushMicrotasks();
            assertModalInvariant(rig, "gate expiry pending");
            // Pending at expiry: the gate keeps standing with
            // its timer spent (no re-arm) until a ready result,
            // and no fresh handshake is owed.
            assert.equal(rig.state.hotplugPaused, true, "pending at expiry keeps the gate standing");
            assert.equal(rig.state.hotplugGateTimerId, null, "gate timer spent, never re-armed");
            assert.equal(handshakes(), shakes, "pending expiry owes no fresh handshake");
            assert.equal(clientEpoch(rig), epoch, "pending expiry keeps the same session");

            // The independent visibility bound still releases
            // the hidden family at the original deadline.
            flushAllGlue();
            await flushMicrotasks();
            assert.equal(rig.arrP.mappedInhibitCount, 0, "deadline released the hidden parent");
            assert.equal(rig.arrD.mappedInhibitCount, 0, "deadline released the modal child with its family");
            assertModalInvariant(rig, "deadline release");
            assert.equal(rig.state.hotplugPaused, true, "gate still standing after the release bound");

            const settled = captures();
            await poke(rig);
            assert.equal(captures(), settled, "still flat after the bound: recovery debt stands");

            completeFresh();
            await untilPendingOrBind(rig);
            await answer(rig, [visRow("71", rig.out, rig.ws, false, null)]);
            assert.equal(rig.state.hotplugPaused, false);
            assert.equal(handshakes(), shakes, "fresh result recovers on the same session");
            assert.equal(clientEpoch(rig), epoch, "same session epoch after fresh recovery");
            assert.equal(rig.arrP.mappedInhibitCount, 1, "fresh reply re-hides through the normal apply");
            assert.equal(rig.arrD.mappedInhibitCount, 1, "modal child re-hidden with its parent");
            assertModalInvariant(rig, "re-hide after resume");
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("visibility deadline arm failure releases synchronously without the pre-signal ready config authorizing capture or rebind", async () => {
        const rig = await setup();
        try {
            // Land a fresh, proved DisplayConfig before the signal:
            // a ready config held across the signal must never
            // authorize anything on its own (pauseHotplug discards
            // it back to pending first).
            completeFresh();
            await flushMicrotasks();
            assert.equal(rig.state.displayConfig.kind, "ready", "pre-signal ready config held");
            if (hasPendingCapture()) {
                scopeFromPending(rig);
                await answer(rig, [
                    visRow("71", rig.out, rig.ws, false, null),
                    visRow("73", rig.out, rig.ws, false, null),
                ]);
            }
            await quiesce(rig);
            const settled = captures();
            const shakes = handshakes();
            const epoch = clientEpoch(rig);
            // The seed family may have been shown by the reply
            // above; re-hide it through the owned seam so the
            // arm-failure release has a ledger to drain.
            if (rig.arrP.mappedInhibitCount === 0) {
                assert.equal(rig.state.visibility?.hideFamilyContaining(rig.arrP as unknown as WindowLike), true);
            }
            assert.equal(rig.arrP.mappedInhibitCount, 1, "family ledger-hidden before the signal");

            // Arm-failure seam, exercised through the real
            // callbacks: the visibility release deadline is the
            // first timeout pauseHotplug arms, so failing every
            // timeout makes that arm fail and releaseAll runs
            // synchronously inside it - before the gate timer
            // arms. The first real uninhibit of that release
            // clears the failure (the gate arm that follows must
            // succeed; gate-arm failure itself is covered in
            // native) and fires a genuine structural event
            // through the manager wiring, in the synchronous
            // window where hotplugGateTimerId is still null.
            __setTimeoutFailure(true);
            let seamFired = false;
            for (const win of [rig.arrP, rig.arrD]) {
                const original = win.uninhibit_mapped.bind(win);
                win.uninhibit_mapped = (): void => {
                    original();
                    if (!seamFired) {
                        seamFired = true;
                        __setTimeoutFailure(false);
                        rig.manager.fire("workspaces-reordered");
                    }
                };
            }
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed arm failure");
            await flushMicrotasks();
            assert.equal(seamFired, true, "release ran synchronously inside the failed deadline arm");
            assert.equal(rig.arrP.mappedInhibitCount, 0, "arm-failure releaseAll showed the parent synchronously");
            assert.equal(rig.arrD.mappedInhibitCount, 0, "arm-failure releaseAll showed the modal child with its family");
            // The pre-signal ready config was discarded and the
            // synchronous structural invalidation landed while
            // the gate timer was still unarmed: neither may
            // treat the gate as expired. The pause stands, the
            // gate timer armed right after the release, and no
            // capture or rebind rode the old session.
            assert.equal(rig.state.displayConfig.kind, "pending", "pre-signal ready config discarded at the signal");
            assert.equal(rig.state.hotplugPaused, true, "pause stands after the synchronous release");
            assert.notEqual(rig.state.hotplugGateTimerId, null, "gate timer armed after the release drained");
            assert.equal(captures(), settled, "no capture authorized by the pre-signal config or the synchronous structural event");
            assert.equal(hasPendingCapture(), false);
            assert.equal(handshakes(), shakes, "no rebind authorized by the pre-signal config");
            assert.equal(clientEpoch(rig), epoch, "same session: no retirement during the synchronous release");

            await poke(rig);
            assert.equal(captures(), settled, "still flat while the post-signal config is pending");

            completeFresh();
            await untilPending(rig);
            await answer(rig, [visRow("71", rig.out, rig.ws, false, null)]);
            assert.equal(rig.state.hotplugPaused, false, "post-signal fresh config plus capture lifts the pause");
            assert.equal(handshakes(), shakes, "fresh result recovers on the same session");
            assert.equal(clientEpoch(rig), epoch, "same session epoch after recovery");
            await quiesce(rig);
        } finally {
            __setTimeoutFailure(false);
            await teardown(rig);
        }
    });

    it("ready-but-short config at expiry restarts on a fresh session: no old-session report or writes", async () => {
        const rig = await setup();
        try {
            const shakes = handshakes();
            const epoch0 = clientEpoch(rig);
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            const settled = captures();
            await poke(rig);
            assert.equal(captures(), settled, "no capture while the pause stands");
            // Ready but short: zero rows prove nothing, so the
            // pause stands and capture stays flat. Land it last,
            // immediately before the gate fires below: a focus
            // poke after it would re-arm a pending fetch and
            // blur the ready-short seam.
            completeDisplayConfig([]);
            await flushMicrotasks();
            assertModalInvariant(rig, "short ready displayconfig");
            assert.equal(rig.state.displayConfig.kind, "ready");
            assert.equal(rig.state.hotplugPaused, true, "short ready roster holds the pause");
            assert.equal(rig.arrP.mappedInhibitCount, 1, "hidden family still held before the bound");

            // Genuine ready-short seam: the held config is ready
            // at the instant the gate timer fires (firing only
            // the gate timer, before any visibility release can
            // re-arm a pending fetch).
            assert.equal(rig.state.displayConfig.kind, "ready", "ready-short held at expiry");
            fireGateTimer(rig);
            await flushMicrotasks();
            assertModalInvariant(rig, "short expiry");
            assert.equal(rig.state.hotplugPaused, false, "ready-short expiry clears the gate via the old path");
            assert.equal(rig.state.hotplugGateTimerId, null, "gate timer spent");

            // The old session is retired: a fresh bind flight
            // starts, and no report rides the old session (no
            // capture, no writes) before it accepts.
            await driveUntilBind(rig);
            assert.equal(captures(), settled, "no old-session report before the fresh bind accepts");
            assert.deepEqual(rig.arrP.moveCalls, [], "no writes on the retired session");
            assert.ok((clientEpoch(rig) ?? 0) > (epoch0 ?? 0), "retirement bumped the client epoch");

            // The independent visibility bound still releases
            // the hidden family at the original deadline.
            flushAllGlue();
            await flushMicrotasks();
            assertModalInvariant(rig, "expiry release");
            assert.equal(rig.arrP.mappedInhibitCount, 0, "hidden parent released at the original bound");
            assert.equal(rig.arrD.mappedInhibitCount, 0, "modal child released with its family");
            assert.equal(captures(), settled, "still no report while the fresh bind is unaccepted");

            await acceptPlannerBind();
            const shakes1 = handshakes();
            assert.ok(shakes1 > shakes, "fresh handshake on the restarted session");
            const epoch1 = clientEpoch(rig);

            // The first capture on the fresh session settles the
            // rebind; shortcuts queue behind it, never into it.
            await untilPendingOrBind(rig);
            await answer(rig, []);

            assert.equal(
                submitInlineCommand(rig.state, { op: "select-numbered", out: null, index: 1 }, "tok-after-restart"),
                true,
                "shortcut submission admitted on the fresh session",
            );
            // The token is a local stamp, never on the wire: the
            // capture carries the shortcut as an inline op.
            let tokenCarrying = false;
            for (let round = 0; round < 4 && !tokenCarrying; round += 1) {
                await untilPendingOrBind(rig);
                const body = pendingPlannerBody("DescribeWorld") as Record<string, unknown>;
                const inline = body["inlineCommands"] as Array<Record<string, unknown>> | undefined;
                tokenCarrying = (inline ?? []).some((cmd) => cmd["op"] === "select-numbered");
                if (!tokenCarrying) {
                    await answer(rig, []);
                }
            }
            assert.equal(tokenCarrying, true, "shortcut op reaches a fresh-session capture");
            scopeFromPending(rig);

            // Tiling converges on the fresh session: the explicit
            // frame is written once and the departing family
            // re-hidden, with no further handshake.
            await answer(rig, [
                visRow("71", rig.out, rig.ws, true, [10, 10, 300, 300]),
                visRow("73", rig.out, rig.ws, false, null),
            ], { inlineResults: [{ outcome: "ready", result: null }] });
            assert.equal(rig.state.hotplugPaused, false);
            assert.deepEqual(rig.arrP.moveCalls, [[false, 10, 10, 300, 300]], "explicit frame written by the fresh-session reply");
            assert.equal(rig.arrP.mappedInhibitCount, 0, "arriving family shown by the fresh-session reply");
            assert.equal(rig.depP.mappedInhibitCount, 1, "departing family re-hidden on the fresh session");
            assert.equal(rig.depD.mappedInhibitCount, 1);
            assertModalInvariant(rig, "fresh-session recovery applied");
            await quiesce(rig);
            assert.equal(handshakes(), shakes1, "no further handshake at quiescence");
            assert.equal(clientEpoch(rig), epoch1, "fresh session epoch held at quiescence");
        } finally {
            await teardown(rig);
        }
    });

    it("pending config at expiry keeps the gate standing; a short result beyond expiry restarts fresh", async () => {
        const rig = await setup();
        try {
            const shakes = handshakes();
            const epoch0 = clientEpoch(rig);
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            // Genuine pending seam: the pause fetch never lands.
            assert.equal(rig.state.displayConfig.kind, "pending", "config pending at the bound");

            fireGateTimer(rig);
            await flushMicrotasks();
            assertModalInvariant(rig, "pending expiry");
            assert.equal(rig.state.hotplugPaused, true, "pending at expiry keeps the gate standing");
            assert.equal(rig.state.hotplugGateTimerId, null, "gate timer spent, never re-armed");
            assert.equal(handshakes(), shakes, "pending expiry owes no fresh handshake");
            assert.equal(clientEpoch(rig), epoch0, "pending expiry keeps the same session");

            // The independent visibility bound still releases
            // the hidden family at the original deadline.
            flushAllGlue();
            await flushMicrotasks();
            assertModalInvariant(rig, "pending expiry release");
            assert.equal(rig.arrP.mappedInhibitCount, 0, "hidden parent released at the original bound");
            assert.equal(rig.arrD.mappedInhibitCount, 0, "modal child released with its family");
            assert.equal(rig.state.hotplugPaused, true, "gate still standing after the release bound");

            const settled = captures();
            await poke(rig);
            assert.equal(captures(), settled, "no capture while the gate stands past expiry");

            // A ready-but-short result beyond expiry takes the
            // old restart path: fresh bind flight, no report or
            // writes on the old session meanwhile.
            completeDisplayConfig([]);
            await flushMicrotasks();
            assertModalInvariant(rig, "short result beyond expiry");
            assert.equal(rig.state.displayConfig.kind, "ready");
            await driveUntilBind(rig);
            assert.equal(captures(), settled, "no old-session report before the fresh bind accepts");
            assert.deepEqual(rig.arrP.moveCalls, [], "no writes on the retired session");
            assert.ok((clientEpoch(rig) ?? 0) > (epoch0 ?? 0), "retirement bumped the client epoch");

            await acceptPlannerBind();
            assert.ok(handshakes() > shakes, "fresh handshake on the restarted session");

            await untilPendingOrBind(rig);
            await answer(rig, [
                visRow("71", rig.out, rig.ws, true, [10, 10, 300, 300]),
                visRow("73", rig.out, rig.ws, false, null),
            ]);
            assert.equal(rig.state.hotplugPaused, false);
            assert.deepEqual(rig.arrP.moveCalls, [[false, 10, 10, 300, 300]], "explicit frame written by the fresh-session reply");
            assert.equal(rig.depP.mappedInhibitCount, 1, "departing family re-hidden on the fresh session");
            assert.equal(rig.depD.mappedInhibitCount, 1);
            assertModalInvariant(rig, "fresh-session recovery applied");
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("B4: an intervening proof-retirement rebind keeps the original gate deadline", async () => {
        const rig = await setup();
        try {
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(rig.state.hotplugPaused, true);
            const timer0 = rig.state.hotplugGateTimerId;
            assert.ok(timer0 !== null, "gate timer armed on the first signal");

            // Fresh config lands and the recovery capture is in
            // flight, still unaccepted. A resume-proof retirement
            // (the exact production entry) rebinds mid-recovery:
            // the original absolute gate deadline must survive it.
            completeFresh();
            await untilPending(rig);
            retireAuthority(rig.state, "resume-proof-retired");
            await flushMicrotasks();
            assertModalInvariant(rig, "proof retirement");
            assert.equal(rig.state.hotplugPaused, true, "rebind does not lift the gate");
            assert.equal(rig.state.hotplugGateTimerId, timer0, "intervening rebind keeps the original gate timer");

            // A repeat then re-fetches; a ready-but-short config
            // (zero rows) proves nothing, so only the preserved
            // deadline can expire the gate.
            fireMonitorsChanged();
            await flushMicrotasks();
            completeDisplayConfig([]);
            await flushMicrotasks();
            assert.equal(rig.state.hotplugPaused, true, "ready-short config holds the gate");
            assert.equal(rig.state.hotplugGateTimerId, timer0, "repeat does not re-arm or drop the deadline");

            // Fire only the gate timer: the held config is ready
            // (short) at this instant, so expiry restarts via
            // the old path before any visibility release can
            // re-arm a pending fetch and blur the seam.
            assert.equal(rig.state.displayConfig.kind, "ready", "ready-short held at expiry");
            fireGateTimer(rig);
            await flushMicrotasks();
            assertModalInvariant(rig, "gate expiry after rebind");
            assert.equal(rig.state.hotplugPaused, false, "ready-short expiry clears the gate via the old path");
            flushAllGlue();
            await flushMicrotasks();
            assertModalInvariant(rig, "gate expiry release");

            for (let attempt = 0; attempt < 12 && !hasPendingCapture(); attempt += 1) {
                await flushMicrotasks();
                rig.display.modelShowPass();
                __flushGlue();
                await flushMicrotasks();
                assertModalInvariant(rig, "rebind loop flush");
                const bindPending = gjsFake.plannerCalls.some(
                    (call) => call.method === "DiscoverWorld" && !call.completed,
                );
                if (bindPending) {
                    await acceptPlannerBind();
                }
            }
            assert.equal(hasPendingCapture(), true, "expiry recovery reaches a capture");
            scopeFromPending(rig);
            await answer(rig, []);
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
            assert.equal(rig.state.hotplugPaused, true);
            assertModalInvariant(rig, "in-flight reply fenced");

            completeFresh();
            await untilPending(rig);
            await answer(rig, [visRow("71", rig.out, rig.ws, true, [10, 10, 300, 300])]);
            assert.equal(rig.arrP.mappedInhibitCount, 0, "recovery reply applies normally");
            assert.equal(rig.state.hotplugPaused, false);
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("a gate-held intent apply settling during the pause is dropped, never written", async () => {
        const rig = await setup();
        try {
            const shakes = handshakes();
            await trigger(rig);
            await answer(rig, [visRow("71", rig.out, rig.ws, true, [10, 10, 300, 300])], {
                intent: [{ win: "71", data: "bytes-a" }],
            });
            assert.equal(intentWriteCount(), 1, "intent write in flight, apply held");
            assert.deepEqual(rig.arrP.moveCalls, []);

            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            await answerPendingIntentWrite(true);
            await flushMicrotasks();
            assertModalInvariant(rig, "intent settle");
            __flushGlue();
            await flushMicrotasks();
            assertModalInvariant(rig, "intent settle flush");
            assert.deepEqual(rig.arrP.moveCalls, [], "held apply dropped at the pause fence");
            assert.equal(hasPendingCapture(), false, "no capture driven while paused");
            // The harness settle flush elapsed the gate bound
            // with the pause fetch still pending: the gate keeps
            // standing (timer spent), and the fresh result below
            // recovers on the same session.
            assert.equal(rig.state.hotplugPaused, true, "pending at expiry keeps the gate standing");
            assert.equal(rig.state.hotplugGateTimerId, null, "gate timer spent");

            completeFresh();
            await untilPendingOrBind(rig);
            await answer(rig, []);
            assert.equal(handshakes(), shakes, "fresh result recovers on the same session, no fresh handshake");
            assert.equal(rig.state.hotplugPaused, false);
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
            assert.equal(rig.state.hotplugPaused, false);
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
            rig.display.addWindow(win);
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

    it("sleep during the pause: sleep clears the gate, wake recovers on a fresh config", async () => {
        const rig = await setup();
        try {
            fireMonitorsChanged();
            assertModalInvariant(rig, "monitors-changed");
            await flushMicrotasks();
            assert.equal(rig.state.hotplugPaused, true);

            __firePrepareForSleep(true);
            await flushMicrotasks();
            assertModalInvariant(rig, "sleep start");
            __flushGlue();
            await flushMicrotasks();
            assertModalInvariant(rig, "sleep start flush");
            assert.equal(rig.state.sleeping, true);
            assert.equal(rig.state.hotplugPaused, false, "sleep clears the gate pause");
            assert.equal(rig.state.hotplugGateTimerId, null, "sleep clears the gate timer");
            const settled = captures();
            await poke(rig);
            assert.equal(captures(), settled, "no capture while asleep");
            const fetchesAsleep = configFetches();
            fireMonitorsChanged();
            await flushMicrotasks();
            assert.equal(rig.state.hotplugPaused, false, "monitor signal while asleep raises no gate");
            assert.equal(configFetches(), fetchesAsleep, "monitor signal while asleep starts no fetch");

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
            assert.equal(rig.state.hotplugPaused, true);
            assert.equal(rig.arrP.mappedInhibitCount, 1);

            const notifyLost = (rig.state.client as unknown as { onSessionLost?: (reason: string) => void }).onSessionLost;
            notifyLost?.("planner-vanished");
            await flushMicrotasks();
            assert.equal(rig.state.hotplugPaused, true, "pause lifts only on a successful capture, never at the fence");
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
            assert.equal(rig.state.hotplugPaused, true);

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
            assert.equal(rig.state.hotplugPaused, true, "replayed reply fenced by the pause");
            assert.equal(rig.state.settingsGeneration, gen0, "no ambiguous retirement under the pause");
            assert.equal(rig.state.client?.bound, true, "session still bound after the fenced replay");

            completeFresh();
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.hotplugPaused, false);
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
            assert.equal(rig.state.hotplugPaused, true);

            completeFresh();
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.hotplugPaused, false);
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
            assert.equal(rig.state.hotplugPaused, false, "mirrored rows cover the one logical monitor");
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
            assert.equal(rig.state.hotplugPaused, false, "disabled row ignored by the distinct cover");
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
            assert.equal(rig.state.hotplugPaused, true);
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
            assert.equal(rig.state.hotplugPaused, true);
            assert.equal(glueTimeout(5000)?.id, deadline.id, "pause does not re-arm a pending deadline");

            completeFresh();
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.hotplugPaused, false);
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
            rig.display.addWindow(win);
            rig.display.fire("window-created", rig.display as never, win as never);
            assert.equal(win.mappedInhibitCount, 1, "newcomer held under its hidden parent during the pause");
            assert.ok(glueTimeout(2000) !== null, "2 s hold timer armed during the pause");
            assertModalInvariant(rig, "newcomer during pause");

            __flushGlue();
            await flushMicrotasks();
            assert.equal(win.mappedInhibitCount, 0, "hold released by its own timers during the pause");
            assertModalInvariant(rig, "newcomer timer fired");
            assert.equal(rig.state.hotplugPaused, true, "still paused: timers are not captures");

            completeFresh();
            await untilPending(rig);
            await answer(rig, []);
            assert.equal(rig.state.hotplugPaused, false);
            await quiesce(rig);
        } finally {
            await teardown(rig);
        }
    });

    it("DisplayConfig that never returns in time: gate stands past expiry, then a fresh result recovers same-session", async () => {
        const rig = await setup();
        try {
            const shakes = handshakes();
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
            assert.equal(rig.state.hotplugPaused, true);

            // The absolute gate bound with the config still
            // pending: the gate keeps standing with its timer
            // spent (no retirement, no fresh handshake, no
            // fetch churn), and capture stays flat until a
            // ready result lands.
            assert.equal(rig.state.displayConfig.kind, "pending", "config pending at the bound");
            fireGateTimer(rig);
            await flushMicrotasks();
            assertModalInvariant(rig, "gate expiry");
            assert.equal(rig.state.hotplugPaused, true, "pending at expiry keeps the gate standing");
            assert.equal(rig.state.hotplugGateTimerId, null, "gate timer spent, never re-armed");
            assert.equal(handshakes(), shakes, "pending expiry owes no fresh handshake");
            flushAllGlue();
            await flushMicrotasks();
            assertModalInvariant(rig, "gate expiry release");
            assert.equal(rig.state.hotplugPaused, true, "gate still standing after the release bound");
            assert.equal(captures(), settled, "pending config still fences capture after expiry");

            completeFresh();
            await untilPendingOrBind(rig);
            await answer(rig, []);
            assert.equal(handshakes(), shakes, "fresh result recovers on the same session");
            assert.equal(rig.state.hotplugPaused, false);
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
            assert.equal(rig.state.hotplugPaused, true);
            assert.equal(rig.arrP.mappedInhibitCount, 1);

            assert.equal(__completeNextPlannerCall(new Error("call timed out"), "WaitWorldWake"), true, "pending WaitWorldWake");
            await flushMicrotasks();
            assert.equal(rig.arrP.mappedInhibitCount, 0, "transport failure releases hidden windows");
            assert.equal(rig.arrD.mappedInhibitCount, 0);
            assertModalInvariant(rig, "transport loss release");
            // A transport failure is not a session fence: the
            // pause survives it (and the rebind it queues) until
            // a fresh config plus a successful capture.
            assert.equal(rig.state.hotplugPaused, true, "pause survives a transport failure");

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
            assert.equal(rig.state.hotplugPaused, false);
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
            assert.equal(rig.state.hotplugPaused, true);
            const deadline = glueTimeout(5000);
            assert.ok(deadline !== null, "pause armed the deadline");
            const armedIds = new Set(
                (gjsFake.glueQueue as unknown as Array<{ id: number; kind: string; interval: number }>)
                    .filter((entry) => entry.kind === "timeout" && entry.interval === 5000)
                    .map((entry) => entry.id),
            );
            assert.equal(armedIds.size, 2, "visibility deadline and gate timer both armed");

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

            assert.equal(rig.state.hotplugPaused, true, "mismatch under pause keeps the pause");
            // The mismatch reset's own fence may release (its
            // session-lane reason), but no fence may leave a
            // NEW deadline pending: either the original timer
            // or none at all.
            const after = glueTimeout(5000);
            assert.ok(after === null || armedIds.has(after.id), "mismatch never extends either deadline");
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
            assert.equal(rig.state.hotplugPaused, false);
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
            assert.equal(rig.state.hotplugPaused, true);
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
            assert.equal(rig.state.hotplugPaused, false);
            assert.equal(await quiesce(rig), settled + 1, "exact capture count to quiescence");
        } finally {
            await teardown(rig);
        }
    });
});
