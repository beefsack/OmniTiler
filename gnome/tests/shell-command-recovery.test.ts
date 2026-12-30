// Command-recovery regressions (L4/L5/NF4): definitive refusals retry
// the stamped cut fresh, queue-full drains once inline-free before a
// reproved retry, ambiguous admissions only ever replay exact bytes,
// a failed wait re-arms on one delayed chain, and a same-owner wait
// generation-mismatch dispatches a fresh binder.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WorkspaceLike } from "gi://Meta";
import OmnitilerExtension from "../src/extension";
import { gjsFake } from "./gjs/state";
import { __appearPlanner, __completeNextPlannerCall, __fireCapturePause, __firePrepareForSleep, __vanishPlanner } from "./gjs/Gio";
import { __flushGlue, __pendingGlue } from "./gjs/GLib";
import { __pressWmAction, __resetMain, layoutManager } from "./gjs/main";
import { FakeDisplay, FakeManager, FakeWindow } from "./support/shell-fakes";
import {
    acceptCapture,
    acceptPlannerBind,
    bootParked,
    cleanGlobal,
    completeDisplayConfig,
    flushMicrotasks,
    installFakeGlobal,
    pendingPlannerBody,
    shortcutSettings,
} from "./support/shell-harness";

function pendingRawBody(method: string): string {
    const call = gjsFake.plannerCalls.find((entry) => entry.method === method && !entry.completed);
    assert.ok(call, `pending ${method}`);
    return call.body;
}

function completeBoundRejection(kind: string, method: string): void {
    const body = pendingPlannerBody(method) as Record<string, unknown>;
    const wire = JSON.stringify({
        v: 4,
        outcome: "rejected",
        kind,
        message: kind,
        gen: body["gen"],
        source: body["source"] ?? "",
        nativeInvalid: body["nativeInvalid"] ?? "0",
        clock: "12",
        gestureAssoc: null,
        gestureSettledAssoc: null,
    });
    assert.equal(__completeNextPlannerCall(wire, method), true);
}

function inlineOps(body: Record<string, unknown>): string[] {
    const inline = body["inlineCommands"] as Array<Record<string, unknown>> | undefined;
    return (inline ?? []).map((cmd) => String(cmd["op"]));
}

function sentInlineOps(): string[] {
    return gjsFake.plannerCalls
        .filter((call) => call.method === "DescribeWorld")
        .flatMap((call) => inlineOps(JSON.parse(call.body) as Record<string, unknown>));
}

async function acceptTrailingCommandless(): Promise<void> {
    await flushMicrotasks();
    const pending = gjsFake.plannerCalls.find((call) => call.method === "DescribeWorld" && !call.completed);
    if (pending !== undefined && inlineOps(JSON.parse(pending.body) as Record<string, unknown>).length === 0) {
        await acceptCapture();
        await flushMicrotasks();
    }
}

async function bootEnabled(ext: OmnitilerExtension): Promise<void> {
    await bootParked(ext);
    __fireCapturePause(false);
    __flushGlue();
    await flushMicrotasks();
}

async function pressAndCapture(method = "DescribeWorld"): Promise<Record<string, unknown>> {
    assert.equal(__pressWmAction("focus-left"), true);
    __flushGlue();
    await flushMicrotasks();
    return pendingPlannerBody(method);
}

function failPendingWait(): void {
    assert.equal(__completeNextPlannerCall(new Error("Timeout was reached"), "WaitWorldWake"), true);
}

function waitCalls(): number {
    return gjsFake.plannerCalls.filter((call) => call.method === "WaitWorldWake").length;
}

function describeCalls(): number {
    return gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length;
}

describe("shell command recovery", () => {
    it("fresh-retries a definitive busy refusal with the stamped cut, preserving the tail and excluding late arrivals", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            const first = await pressAndCapture();
            assert.deepEqual(inlineOps(first), ["focus-directional"]);
            const firstSource = first["source"];
            // A press queued behind the in-flight cut must never merge
            // into its definitive retry.
            assert.equal(__pressWmAction("move-right"), true);
            completeBoundRejection("busy", "DescribeWorld");
            await flushMicrotasks();
            const retry = pendingPlannerBody("DescribeWorld");
            assert.deepEqual(inlineOps(retry), ["focus-directional"], "retry carries only the stamped cut");
            assert.notEqual(retry["source"], firstSource, "fresh retry mints a new source");
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
            const tail = pendingPlannerBody("DescribeWorld");
            assert.deepEqual(inlineOps(tail), ["move-directional"], "the preserved tail follows alone");
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("retries the same press exactly once after a busy refusal under ordinary motion", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(83, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            const first = await pressAndCapture();
            assert.deepEqual(inlineOps(first), ["focus-directional"]);
            // Ordinary geometry motion lands during the refused
            // flight: it supersedes the frozen watermark, but it is
            // not a focus break, so the cut must retry in a fresh
            // round instead of dropping as watermark-superseded.
            win.fire("position-changed");
            completeBoundRejection("busy", "DescribeWorld");
            await flushMicrotasks();
            const retry = pendingPlannerBody("DescribeWorld");
            assert.deepEqual(inlineOps(retry), ["focus-directional"], "motion-superseded facts retry the same stamped press");
            assert.notEqual(retry["source"], first["source"], "the retry is a fresh round, not a frozen resend");
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
            await acceptTrailingCommandless();
            assert.deepEqual(
                sentInlineOps().filter((op) => op === "focus-directional"),
                ["focus-directional", "focus-directional"],
                "one refused send plus one accepted send: the press ran exactly once",
            );
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("refuses the busy-refused cut alone when real focus changed during the flight", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(84, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const other = new FakeWindow(85, "Other", { x: 220, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win, other], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            await pressAndCapture();
            // A real foreground transition breaks the stamp epoch
            // synchronously; presses after it stamp the new window.
            display.focus = other;
            display.fire("notify::focus-window");
            assert.equal(__pressWmAction("move-right"), true);
            completeBoundRejection("busy", "DescribeWorld");
            await flushMicrotasks();
            // The stale cut is never retried onto the new foreground;
            // the independently stamped tail proceeds alone.
            assert.deepEqual(inlineOps(pendingPlannerBody("DescribeWorld")), ["move-directional"], "stale cut drops alone; the new-foreground tail proceeds");
            assert.deepEqual(
                sentInlineOps().filter((op) => op === "focus-directional"),
                ["focus-directional"],
                "the refused cut was sent once and never retried",
            );
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
            await acceptTrailingCommandless();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("drops only the motion-busy cut after bounded tries and lets the tail succeed", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(86, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            await pressAndCapture();
            assert.equal(__pressWmAction("move-right"), true);
            for (let attempt = 0; attempt < 3; attempt += 1) {
                win.fire("position-changed");
                completeBoundRejection("busy", "DescribeWorld");
                await flushMicrotasks();
                if (attempt < 2) {
                    assert.deepEqual(inlineOps(pendingPlannerBody("DescribeWorld")), ["focus-directional"]);
                }
            }
            assert.deepEqual(inlineOps(pendingPlannerBody("DescribeWorld")), ["move-directional"], "exhaustion drops only the refused cut");
            assert.equal(
                sentInlineOps().filter((op) => op === "focus-directional").length,
                3,
                "initial send plus two bounded retries, all under motion",
            );
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
            await acceptTrailingCommandless();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("drops only the never-admitted cut after bounded definitive retries exhaust", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(72, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            await pressAndCapture();
            assert.equal(__pressWmAction("move-right"), true);
            completeBoundRejection("busy", "DescribeWorld");
            await flushMicrotasks();
            assert.deepEqual(inlineOps(pendingPlannerBody("DescribeWorld")), ["focus-directional"]);
            completeBoundRejection("busy", "DescribeWorld");
            await flushMicrotasks();
            assert.deepEqual(inlineOps(pendingPlannerBody("DescribeWorld")), ["focus-directional"]);
            completeBoundRejection("busy", "DescribeWorld");
            await flushMicrotasks();
            // The refused cut dropped alone; the tail continues in-run.
            assert.deepEqual(inlineOps(pendingPlannerBody("DescribeWorld")), ["move-directional"]);
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("stands down after a commandless busy refusal instead of spinning", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(87, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            await acceptTrailingCommandless();
            win.fire("position-changed");
            await flushMicrotasks();
            assert.deepEqual(inlineOps(pendingPlannerBody("DescribeWorld")), []);
            const before = describeCalls();
            completeBoundRejection("busy", "DescribeWorld");
            await flushMicrotasks();
            assert.equal(describeCalls(), before, "a refused commandless capture waits for the next native event");
            win.fire("position-changed");
            await flushMicrotasks();
            assert.equal(describeCalls(), before + 1, "the next native event captures again");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("drains inline-free once after queue-full, then reproves and retries the held cut", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(73, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            await pressAndCapture();
            completeBoundRejection("queue-full", "DescribeWorld");
            await flushMicrotasks();
            const drain = pendingPlannerBody("DescribeWorld");
            assert.equal(drain["inlineCommands"], undefined, "the drain carries no inline commands");
            await acceptCapture();
            const retry = pendingPlannerBody("DescribeWorld");
            assert.deepEqual(inlineOps(retry), ["focus-directional"], "the held cut retries after the drain");
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("drops the held cut alone when queue-full repeats after its one drain", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(74, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            await pressAndCapture();
            assert.equal(__pressWmAction("move-right"), true);
            completeBoundRejection("queue-full", "DescribeWorld");
            await flushMicrotasks();
            assert.equal(pendingPlannerBody("DescribeWorld")["inlineCommands"], undefined);
            await acceptCapture();
            // The drain committed through the normal path and the
            // next round rebuilt fresh facts, but the retry is
            // limited to the EXACT drained cut: the tail press
            // coalesced behind it never rides the reproved send.
            assert.deepEqual(inlineOps(pendingPlannerBody("DescribeWorld")), ["focus-directional"], "the reproved retry carries only the exact drained cut");
            completeBoundRejection("queue-full", "DescribeWorld");
            await flushMicrotasks();
            // Second queue-full for the drained cut: only that cut
            // drops; the marker clears and the tail resumes
            // independently in a fresh round.
            assert.deepEqual(inlineOps(pendingPlannerBody("DescribeWorld")), ["move-directional"], "second queue-full drops just the drained cut; the tail resumes alone");
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("drops the drained cut alone when its one post-drain attempt is busy-refused", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(87, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            await pressAndCapture();
            assert.equal(__pressWmAction("move-right"), true);
            completeBoundRejection("queue-full", "DescribeWorld");
            await flushMicrotasks();
            assert.equal(pendingPlannerBody("DescribeWorld")["inlineCommands"], undefined, "the owed drain is inline-free");
            await acceptCapture();
            assert.deepEqual(inlineOps(pendingPlannerBody("DescribeWorld")), ["focus-directional"], "the single post-drain attempt sends the exact cut");
            completeBoundRejection("busy", "DescribeWorld");
            await flushMicrotasks();
            // Exactly one post-drain attempt: a transient refusal
            // on it drops the cut alone instead of earning the
            // definitive-retry budget, and the tail proceeds.
            assert.deepEqual(inlineOps(pendingPlannerBody("DescribeWorld")), ["move-directional"], "post-drain busy drops only the drained cut");
            assert.deepEqual(
                sentInlineOps().filter((op) => op === "focus-directional"),
                ["focus-directional", "focus-directional"],
                "initial queue-full send plus the one post-drain attempt, never a third",
            );
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
            await acceptTrailingCommandless();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("rebinds on a generation mismatch during the queue-full drain without refiling the cut", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(88, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            await pressAndCapture();
            completeBoundRejection("queue-full", "DescribeWorld");
            await flushMicrotasks();
            assert.equal(pendingPlannerBody("DescribeWorld")["inlineCommands"], undefined, "the owed drain is inline-free");
            completeBoundRejection("generation-mismatch", "DescribeWorld");
            await flushMicrotasks();
            // The verified mismatch already reset and fenced the
            // client: the drain job rebinds like any non-proof
            // capture instead of standing down eventless, and the
            // held cut is never refiled under the new generation.
            const hs = pendingPlannerBody("DiscoverWorld");
            assert.equal(hs["type"], "handshake", "drain mismatch rebinds by fresh handshake");
            await acceptPlannerBind();
            const rebound = pendingPlannerBody("DescribeWorld");
            assert.equal(rebound["inlineCommands"], undefined, "no cut rides the rebind");
            assert.deepEqual(
                sentInlineOps().filter((op) => op === "focus-directional"),
                ["focus-directional"],
                "the held cut was sent once, on the dead generation only",
            );
            await acceptCapture();
            pendingPlannerBody("WaitWorldWake");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("drops the held cut alone when its queue-full drain reply arrives stale", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(82, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            await pressAndCapture();
            // A tail press queues behind the held cut.
            assert.equal(__pressWmAction("move-right"), true);
            completeBoundRejection("queue-full", "DescribeWorld");
            await flushMicrotasks();
            const drain = pendingPlannerBody("DescribeWorld");
            assert.equal(drain["inlineCommands"], undefined, "the drain flight is inline-free");
            // A native invalidation lands during the drain flight:
            // the client's floor advances past the drain watermark,
            // so its reply arrives stale and proves nothing.
            display.fire("workareas-changed");
            await acceptCapture();
            await flushMicrotasks();
            // The superseded drain drops the old held cut alone: no
            // reproved retry of focus-directional may send, and the
            // tail proceeds independently.
            assert.deepEqual(inlineOps(pendingPlannerBody("DescribeWorld")), ["move-directional"], "stale drain drops the held cut; the tail proceeds");
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("excludes a press arriving during the queue-full drain from the reproved exact cut", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(80, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            await pressAndCapture();
            completeBoundRejection("queue-full", "DescribeWorld");
            await flushMicrotasks();
            assert.equal(pendingPlannerBody("DescribeWorld")["inlineCommands"], undefined, "the drain flight is inline-free");
            // The arrival lands while the drain is in flight: it
            // queues behind the held cut and must not ride its
            // reproved retry.
            assert.equal(__pressWmAction("move-right"), true);
            await acceptCapture();
            assert.deepEqual(inlineOps(pendingPlannerBody("DescribeWorld")), ["focus-directional"], "the reproved retry excludes the drain-time arrival");
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
            assert.deepEqual(inlineOps(pendingPlannerBody("DescribeWorld")), ["move-directional"], "the drain-time arrival resumes independently after the cut retires ready");
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("dispatches a fresh binder on a commandless capture generation mismatch", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(81, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            // Drive one commandless DescribeWorld via a wake: the
            // queue is empty, so the flight carries no presses.
            const wait = pendingPlannerBody("WaitWorldWake");
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                v: 4, outcome: "wake", gen: wait["gen"], cursor: "9",
            }), "WaitWorldWake"), true);
            await flushMicrotasks();
            const capture = pendingPlannerBody("DescribeWorld");
            assert.equal(capture["inlineCommands"], undefined, "the mismatch flight is commandless");
            completeBoundRejection("generation-mismatch", "DescribeWorld");
            await flushMicrotasks();
            // The verified mismatch reset the client without any
            // owner change: the commandless lane must still dispatch
            // the explicit fresh binder instead of stranding unbound.
            const hs = pendingPlannerBody("DiscoverWorld");
            assert.equal(hs["type"], "handshake", "commandless mismatch rebinds by fresh handshake");
            await acceptPlannerBind();
            const rebound = pendingPlannerBody("DescribeWorld");
            assert.equal(rebound["inlineCommands"], undefined, "nothing from the dead generation rides the rebind");
            await acceptCapture();
            pendingPlannerBody("WaitWorldWake");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("fresh-retries a correlated pre-ready all-not-run reply under a new source", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(75, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            const first = await pressAndCapture();
            await acceptCapture({
                ready: false,
                inlineResults: [{ outcome: "not-run" }],
            });
            const retry = pendingPlannerBody("DescribeWorld");
            assert.deepEqual(inlineOps(retry), ["focus-directional"]);
            assert.notEqual(retry["source"], first["source"]);
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("replays exact bytes on ambiguous timeout and resets without fresh retries when the replay is also lost", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(76, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            await pressAndCapture();
            const sent = pendingRawBody("DescribeWorld");
            assert.equal(__completeNextPlannerCall(new Error("Timeout was reached"), "DescribeWorld"), true);
            await flushMicrotasks();
            assert.equal(pendingRawBody("DescribeWorld"), sent, "timeout recovery replays the exact bytes");
            assert.equal(__completeNextPlannerCall(new Error("Timeout was reached"), "DescribeWorld"), true);
            await flushMicrotasks();
            // Exhausted ambiguity resets/rebinds: no fresh DescribeWorld
            // under the dead generation, and a handshake is pending.
            assert.equal(gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed), false);
            pendingPlannerBody("DiscoverWorld");
            await acceptPlannerBind();
            const commandless = pendingPlannerBody("DescribeWorld");
            assert.equal(commandless["inlineCommands"], undefined, "the ambiguous cut never executes on the new generation");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("never fresh-retries a refusal received on the exact replay flight", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(77, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            await pressAndCapture();
            const sent = pendingRawBody("DescribeWorld");
            assert.equal(__completeNextPlannerCall(new Error("Timeout was reached"), "DescribeWorld"), true);
            await flushMicrotasks();
            assert.equal(pendingRawBody("DescribeWorld"), sent);
            completeBoundRejection("busy", "DescribeWorld");
            await flushMicrotasks();
            // A replay-flight refusal is ambiguous: reset, never a fresh
            // retry of the cut under a new source.
            assert.equal(gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed), false);
            pendingPlannerBody("DiscoverWorld");
            await acceptPlannerBind();
            const commandless = pendingPlannerBody("DescribeWorld");
            assert.equal(commandless["inlineCommands"], undefined);
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("re-arms a failed wait on one delayed chain and a later wake captures on the idle shell", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(78, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            const waitsBefore = waitCalls();
            const describesBefore = describeCalls();
            failPendingWait();
            await flushMicrotasks();
            assert.equal(waitCalls(), waitsBefore, "no immediate re-park after a failed wait");
            assert.equal(__pendingGlue(), 1, "exactly one delayed rearm is armed");
            __flushGlue();
            await flushMicrotasks();
            assert.equal(waitCalls(), waitsBefore + 1, "the delayed chain re-parks once");
            pendingPlannerBody("WaitWorldWake");
            // A CLI wake on the otherwise idle shell captures.
            const wait = pendingPlannerBody("WaitWorldWake");
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                v: 4, outcome: "wake", gen: wait["gen"], cursor: "7",
            }), "WaitWorldWake"), true);
            await flushMicrotasks();
            assert.equal(describeCalls(), describesBefore + 1, "the wake drives a capture");
            await acceptCapture();
            pendingPlannerBody("WaitWorldWake");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("cancels the delayed wait rearm on sleep, disposal, and generation replacement", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const display = new FakeDisplay(manager, [], null);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            await acceptPlannerBind();
            await acceptCapture();

            // Sleep cancels the armed rearm before it can fire.
            failPendingWait();
            await flushMicrotasks();
            assert.equal(__pendingGlue(), 1);
            __firePrepareForSleep(true);
            assert.equal(__pendingGlue(), 0, "sleep cancels the delayed rearm");
            __flushGlue();
            await flushMicrotasks();
            assert.equal(waitCalls(), 1, "nothing re-parks while sleeping");
            __firePrepareForSleep(false);
            completeDisplayConfig();
            await flushMicrotasks();
            // Native sleep retains the binding (no retire at
            // either edge): no DiscoverWorld on wake, the wake
            // capture rides the retained generation and the
            // wait chain re-parks from it.
            await acceptCapture();
            pendingPlannerBody("WaitWorldWake");

            // Disposal cancels the armed rearm.
            const waitsBeforeDispose = waitCalls();
            failPendingWait();
            await flushMicrotasks();
            assert.equal(__pendingGlue(), 1);
            ext.disable();
            assert.equal(__pendingGlue(), 0, "disposal cancels the delayed rearm");
            __flushGlue();
            await flushMicrotasks();
            assert.equal(waitCalls(), waitsBeforeDispose, "nothing re-parks after disposal");

            // A fresh enable: generation replacement cancels it too.
            gjsFake.settings = shortcutSettings();
            const ext2 = new OmnitilerExtension();
            try {
                __appearPlanner(":1.42");
                ext2.enable();
                // Disposal fired a fire-and-forget lifecycle reset
                // hint on the planner wire; complete it so the
                // queued handshake is the next DiscoverWorld.
                await flushMicrotasks();
                const hint = gjsFake.plannerCalls.find((call) => call.method === "DiscoverWorld" && !call.completed);
                if (hint !== undefined && (JSON.parse(hint.body) as Record<string, unknown>)["type"] === "reset") {
                    assert.equal(__completeNextPlannerCall(JSON.stringify({ v: 4, outcome: "ok" }), "DiscoverWorld"), true);
                    await flushMicrotasks();
                }
                await acceptPlannerBind();
                await acceptCapture();
                failPendingWait();
                await flushMicrotasks();
                assert.equal(__pendingGlue(), 1);
                const waitsBeforeReplacement = waitCalls();
                // Planner replacement retires the generation (session
                // lost fence): the armed rearm must not survive it.
                __vanishPlanner();
                assert.equal(__pendingGlue(), 0, "generation replacement cancels the delayed rearm");
                __flushGlue();
                await flushMicrotasks();
                assert.equal(waitCalls(), waitsBeforeReplacement, "the stale chain never fires into the new generation");
                __appearPlanner(":1.42");
                await flushMicrotasks();
                pendingPlannerBody("DiscoverWorld");
            } finally {
                ext2.disable();
            }
        } finally {
            cleanGlobal(scope);
        }
    });

    it("dispatches a fresh same-owner binder on a wait generation mismatch and rebinds", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(79, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootEnabled(ext);
            completeBoundRejection("generation-mismatch", "WaitWorldWake");
            await flushMicrotasks();
            // No owner change happened: the mismatch alone dispatched
            // the explicit fresh binder.
            const hs = pendingPlannerBody("DiscoverWorld");
            assert.equal(hs["type"], "handshake", "same-owner mismatch rebinds by fresh handshake");
            await acceptPlannerBind();
            const capture = pendingPlannerBody("DescribeWorld");
            assert.equal(capture["inlineCommands"], undefined, "nothing from the dead generation rides the rebind");
            await acceptCapture();
            pendingPlannerBody("WaitWorldWake");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });
});
