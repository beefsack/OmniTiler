// Shortcut presses capture the native world twice synchronously, and both
// reads are load-bearing. The pre-command observation (resize press
// signature / migration source gate) and the sealing or dispatch capture
// are separate fresh reads: the second observes intervening native state
// the first cannot prove unchanged, and in trace/dev builds the first read
// also consumes the one-shot dev gesture omission while the second must
// include the gesture. These tests count the host reads through the real
// entry (2 `windowList` reads per capture: close-tracker sync plus
// observer) against a one-capture reference press, and prove the second
// read carries a native fact changed silently between the two reads.

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
    awaitDescribeFrom,
    describeEnvelopeAt,
    discover,
    inlineCommandRecords,
    inlineCommandsAt,
    inlineOutcomesAt,
    makeHarness,
    winById,
    type Harness,
} from "./world-producer-harness";

const D = "win-d";
const T = "win-t";

interface ListCounter {
    calls: number;
    fireAt: number;
    fire: (() => void) | null;
}

function countWindowLists(h: Harness): ListCounter {
    const counter: ListCounter = { calls: 0, fireAt: -1, fire: null };
    const workspace = h.workspace as Record<string, unknown>;
    const original = workspace["windowList"] as () => unknown;
    workspace["windowList"] = (): unknown => {
        counter.calls += 1;
        if (counter.calls === counter.fireAt && counter.fire !== null) {
            counter.fireAt = -1;
            const fire = counter.fire;
            counter.fire = null;
            fire();
        }
        return original();
    };
    return counter;
}

function pressShortcut(h: Harness, sequence: string): void {
    const shortcut = h.shortcuts.get(sequence);
    assert.ok(shortcut, `registered shortcut ${sequence}`);
    shortcut();
}

async function flushNext(h: Harness, from: number): Promise<number> {
    const index = await awaitDescribeFrom(h, from);
    await h.flushAt(index);
    await h.settle();
    return index;
}

// Latest dispatched envelope's window row rect for one window.
function lastWindowRect(h: Harness, win: string): Array<number> | undefined {
    for (let index = h.calls.length - 1; index >= 0; index -= 1) {
        const call = h.calls[index];
        if (call?.method !== "DescribeWorld") {
            continue;
        }
        const report = describeEnvelopeAt(h, index)["report"] as Record<string, unknown>;
        const rows = report["windows"] as Array<Record<string, unknown>>;
        const row = rows.find((entry) => entry["win"] === win);
        if (row !== undefined) {
            return row["rect"] as Array<number>;
        }
    }
    return undefined;
}

describe("shortcut press double capture", () => {
    it("captures twice for a registered resize press and keeps press ordering", async () => {
        const h = await makeHarness(D, [D, T]);
        try {
            await discover(h);
            await h.settle();
            const lists = countWindowLists(h);

            // Registered resize press: signature read plus seal capture.
            let from = h.calls.length;
            lists.calls = 0;
            pressShortcut(h, "Meta+Alt+H");
            const resizeLists = lists.calls;
            const sealed = await awaitDescribeFrom(h, from);
            const commands = inlineCommandsAt(h, sealed);
            assert.equal(commands.length, 1, "one inline command rides the resize capture");
            assert.equal(commands[0]?.["op"], "resize");
            assert.equal(commands[0]?.["direction"], "left");
            assert.equal(commands[0]?.["mode"], "outwards");
            assert.equal(commands[0]?.["press"], 0, "first press carries press index 0");
            await h.flushAt(sealed);
            await h.settle();
            const outcomes = inlineOutcomesAt(h, sealed);
            assert.equal(outcomes.length, 1, "the resize capture settles one inline position");
            assert.equal(outcomes[0]?.outcome, "ready", "the resize command is accepted");

            // One-capture reference: toggle-sticky reads no pre-command
            // observation, so its press captures exactly once (seal only).
            from = h.calls.length;
            lists.calls = 0;
            pressShortcut(h, "Meta+Shift+G");
            const stickyLists = lists.calls;
            await flushNext(h, from);

            assert.equal(
                resizeLists, stickyLists * 2,
                `resize press windowList reads (${resizeLists}) must be twice the one-capture reference (${stickyLists})`,
            );

            // Repeat press: signature unchanged, so the press index steps
            // to 1; the double capture and ordering both hold.
            from = h.calls.length;
            lists.calls = 0;
            pressShortcut(h, "Meta+Alt+H");
            const repeatLists = lists.calls;
            const repeated = await awaitDescribeFrom(h, from);
            const repeatedCommands = inlineCommandsAt(h, repeated);
            assert.equal(repeatedCommands.length, 1);
            assert.equal(repeatedCommands[0]?.["press"], 1, "repeat press carries press index 1");
            await h.flushAt(repeated);
            await h.settle();
            assert.equal(repeatLists, stickyLists * 2,
                `repeat resize press windowList reads (${repeatLists}) must be twice the one-capture reference (${stickyLists})`);
        } finally {
            await h.stop();
        }
    });

    it("captures twice for a direct migration command", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"], {
            outputs: [
                { name: "out-a", geometry: { x: 0, y: 0, width: 1920, height: 1080 } },
                { name: "out-b", geometry: { x: 1920, y: 0, width: 1920, height: 1080 } },
            ],
            homes: { "win-a": "out-a", "win-b": "out-b" },
        });
        try {
            await discover(h);
            await h.settle();
            const lists = countWindowLists(h);

            // One-capture reference: workspace select reads no
            // pre-command observation and captures once at dispatch.
            let from = h.calls.length;
            lists.calls = 0;
            h.handle.requestWorkspaceSelect(1);
            const selectLists = lists.calls;
            await flushNext(h, from);

            // Migration gate observation plus dispatch capture: two reads.
            from = h.calls.length;
            lists.calls = 0;
            h.handle.requestWorkspaceMigrate("right");
            const migrateLists = lists.calls;
            const captureIndex = await awaitDescribeFrom(h, from);
            const commands = inlineCommandsAt(h, captureIndex);
            assert.equal(commands.length, 1, "one inline command rides the migration capture");
            assert.equal(commands[0]?.["op"], "migrate-directional");
            assert.equal(commands[0]?.["direction"], "right");
            assert.ok(
                describeEnvelopeAt(h, captureIndex)["inlineCommands"] !== undefined,
                "the migration capture carries its inline batch",
            );
            await h.flushAt(captureIndex);
            await h.settle();
            const outcomes = inlineOutcomesAt(h, captureIndex);
            assert.equal(outcomes.length, 1, "the migration capture settles one inline position");
            assert.equal(outcomes[0]?.outcome, "ready", "the migration command is accepted");
            assert.equal(outcomes[0]?.result?.["op"], "migrate-workspace");

            assert.equal(
                migrateLists, selectLists * 2,
                `migration windowList reads (${migrateLists}) must be twice the one-capture reference (${selectLists})`,
            );
        } finally {
            await h.stop();
        }
    });

    it("second capture carries a native fact changed silently between the reads", async () => {
        const h = await makeHarness(D, [D, T]);
        try {
            await discover(h);
            await h.settle();
            const lists = countWindowLists(h);
            const baselineRect = lastWindowRect(h, D);
            assert.ok(baselineRect !== undefined, "settled capture carries the focused window row");

            // On the third roster read of the resize press (the seal
            // capture's close-tracker sync, after the signature capture
            // completed), silently widen the focused window: no signal
            // fires, so no watermark, guard, focus, settings, effect, or
            // reply fence moves. Only a fresh second read can observe it.
            const win = winById(h, D);
            lists.fireAt = 3;
            lists.fire = (): void => {
                win.frameGeometry = { ...win.frameGeometry, width: win.frameGeometry.width + 37 };
                win.clientGeometry = { ...win.clientGeometry, width: win.clientGeometry.width + 37 };
            };
            const from = h.calls.length;
            lists.calls = 0;
            pressShortcut(h, "Meta+Alt+H");
            const resizeLists = lists.calls;
            assert.equal(lists.fireAt, -1, "the silent change fired between the reads");
            const sealed = await awaitDescribeFrom(h, from);
            const commands = inlineCommandsAt(h, sealed);
            assert.equal(commands.length, 1, "the resize still rides its capture");
            assert.equal(commands[0]?.["op"], "resize");
            const sealedRow = (describeEnvelopeAt(h, sealed)["report"] as Record<string, unknown>)["windows"] as Array<Record<string, unknown>>;
            const rect = sealedRow.find((row) => row["win"] === D)?.["rect"] as Array<number>;
            assert.equal(
                rect[2], (baselineRect[2] as number) + 37,
                "the sealing capture reports the widened frame, not the signature capture's frame",
            );
            await h.flushAt(sealed);
            await h.settle();
            assert.equal(inlineCommandRecords(h, "resize").length, 1,
                "exactly one resize command reached the wire");

            // One-capture reference (sticky seal only), measured after so
            // the widened subject cannot affect the count comparison.
            lists.calls = 0;
            pressShortcut(h, "Meta+Shift+G");
            const stickyLists = lists.calls;
            await flushNext(h, sealed + 1);

            assert.equal(
                resizeLists, stickyLists * 2,
                `resize press windowList reads (${resizeLists}) must be twice the one-capture reference (${stickyLists})`,
            );
        } finally {
            await h.stop();
        }
    });
});
