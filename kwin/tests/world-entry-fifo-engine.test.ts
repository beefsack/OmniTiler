// Rapid directional FIFO through the production entry against the real
// production broker (via the test-only `broker_world_eval` example: the true
// `WorldService` route serving discovery, captures with capture-local inline
// commands, external queue/take, and presentation reads in one retained
// process; only D-Bus and signals are stubbed). Proves integrated native
// effects under genuine inline semantics: a free-wire press dispatches one
// fresh capture immediately and executes its `inlineCommands` in order, while
// presses arriving during that flight park and ride the next capture. Tests
// that need the original one-batch rapid pair stage a normal commandless
// observation first, so both presses drain together and publish only the
// latest native state. Each command settles exactly once at its
// capture/position identity in `inlineResults`; a sent command never replays.
// Every reply applies latest-only, so a separate earlier capture actuates
// exactly once and a drained batch never emits intermediate native writes.
// Window-targeting commands carry the explicit execution-time marker
// win:{currentFocus:true} (docs/decisions/commands.md #kde-rapid-input);
// reply placements are read from actual Engine replies before choosing
// directions, never assumed from native rect order. A native-signal
// invalidation still withholds a stale capture's real setters, and a
// timed-out sealed capture recovers by replaying exact bytes on the next
// event, never via an inline retry. Included in `npm test`.

import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { isWorldPresentationReply, parseWorldReply } from "../../ts/world-client/src/index";
import {
    answerEffectFacts,
    appliedMatchesReply,
    awaitDescribeFrom,
    awaitDispatch,
    describeCount,
    describeEnvelopeAt,
    deskById,
    discover,
    flushReads,
    frameOf,
    inlineCommandRecords,
    inlineOutcomes,
    inlineOutcomesAt,
    inlineReadys,
    lastDescribeReply,
    makeHarness,
    replyFrames,
    winById,
    type FakeDesktop,
    type FakeWindow,
    type Harness,
} from "./world-producer-harness";

function press(h: Harness, key: string): void {
    const callback = h.shortcuts.get(key);
    assert.ok(callback, `registered shortcut ${key}`);
    callback();
}

function activate(h: Harness, win: string): void {
    h.activeRef = winById(h, win);
    h.fire("windowActivated", h.activeRef);
}

function reportAt(h: Harness, index: number): Record<string, unknown> {
    return describeEnvelopeAt(h, index)["report"] as Record<string, unknown>;
}

function assertFloats(reply: Record<string, unknown>, expected: Record<string, boolean>): void {
    const rows = reply["windows"] as Array<Record<string, unknown>>;
    for (const [id, floating] of Object.entries(expected)) {
        assert.equal(rows.find((row) => row["win"] === id)?.["floating"], floating, `float state of ${id}`);
    }
}

function floatSubjects(h: Harness): unknown[] {
    return inlineReadys(h).flatMap((settled) => {
        const result = settled.result;
        return result?.["op"] === "toggle-float" ? [result["win"]] : [];
    });
}

// Commands keyed by the broker source that first carried them: an exact
// ambiguous replay repeats the same source bytes and is one sent command,
// never a second execution. Used where a test deliberately replays a
// capture (timeout recovery), so replay duplicates cannot mask a real
// re-send.
function distinctInlineCommands(h: Harness, op: string): Array<{
    readonly index: number;
    readonly position: number;
    readonly command: Record<string, unknown>;
}> {
    const seen = new Set<string>();
    return inlineCommandRecords(h, op).filter(({ index, position }) => {
        const source = describeEnvelopeAt(h, index)["source"];
        const key = `${String(source)}:${position}`;
        if (seen.has(key)) {
            return false;
        }
        seen.add(key);
        return true;
    });
}

// Call indices include discovery; describe counts include only captures.
function describeOrdinal(h: Harness, callIndex: number): number {
    return h.calls.slice(0, callIndex + 1).filter((call) => call.method === "DescribeWorld").length - 1;
}

describe("world entry rapid directional FIFO against the real Engine", () => {
    it("applies rapid left then right focus with exact native effects in order", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b", "win-c"]);
        try {
            await discover(h);
            // Read actual Engine placements from the settled reply before
            // choosing directions (never assume native rect order).
            let frames = replyFrames(lastDescribeReply(h));
            assert.ok(
                (frames.get("win-b")?.x ?? 0) < (frames.get("win-c")?.x ?? 0) &&
                (frames.get("win-c")?.x ?? 0) < (frames.get("win-a")?.x ?? 0),
                "engine settles positional row B,C,A",
            );
            // Setup: a single press left from win-a lands middle win-c and
            // settles at capture position 0.
            h.handle.requestFocus("left");
            const setupIndex = await h.flush();
            h.runTimers();
            await h.settle();
            assert.deepEqual(h.focused, ["win-c"], "setup press focuses middle win-c");
            assert.deepEqual(
                inlineOutcomesAt(h, setupIndex).map(({ position, outcome, result }) => [position, outcome, result]),
                [[0, "ready", null]],
                "setup settles its own positional inline result",
            );
            frames = replyFrames(lastDescribeReply(h));
            assert.ok(
                (frames.get("win-b")?.x ?? 0) < (frames.get("win-c")?.x ?? 0) &&
                (frames.get("win-c")?.x ?? 0) < (frames.get("win-a")?.x ?? 0),
                "settled reply still places win-c between win-b and win-a",
            );
            // Stage the baseline pair behind a normal outstanding commandless
            // observation: both presses park, so one draining capture owns
            // the whole same-cut batch and the original single-publication
            // outcome (no intermediate native focus) is preserved.
            h.fire("windowActivated");
            const commandless = await awaitDispatch(h);
            assert.equal(describeEnvelopeAt(h, commandless)["inlineCommands"], undefined,
                "the staged predecessor is a normal commandless observation");
            const focusedBefore = [...h.focused];
            h.geometryWrites.length = 0;
            h.handle.requestFocus("left");
            h.handle.requestFocus("right");
            assert.ok(!h.logs.some((l) => l.includes("command-busy")));
            assert.ok(!h.logs.some((l) => l.includes("shortcut-failed")));
            const n0 = describeCount(h);
            assert.equal(n0, describeOrdinal(h, commandless) + 1, "both presses stay parked behind the commandless flight");
            let moves = inlineCommandRecords(h, "focus-directional");
            assert.equal(moves.length, 1, "only setup reached the wire before the predecessor settles");
            await h.flushAt(commandless);
            assert.deepEqual(h.focused, focusedBefore, "the commandless predecessor applies no focus");
            assert.deepEqual(h.geometryWrites, [], "the commandless predecessor writes no geometry");
            const batchIndex = await awaitDescribeFrom(h, commandless + 1);
            assert.equal(describeCount(h), n0 + 1, "one capture drains the whole parked pair");
            moves = inlineCommandRecords(h, "focus-directional");
            assert.equal(moves.length, 3, "setup plus both rapid presses reached the wire");
            assert.deepEqual(
                moves.map(({ index, position }) => [index, position]),
                [[setupIndex, 0], [batchIndex, 0], [batchIndex, 1]],
                "setup owns its capture; both rapid presses share one capture/position pair",
            );
            for (const move of moves) {
                assert.deepEqual(
                    move.command["win"],
                    { currentFocus: true },
                    "press keeps the explicit execution-time marker",
                );
            }
            assert.deepEqual(h.focused, focusedBefore, "no intermediate native focus before the batch lands");
            const batchReply = JSON.parse(h.replies.get(await h.flushAt(batchIndex)) as string) as Record<string, unknown>;
            assert.notEqual(batchReply["outcome"], "rejected", "real Engine drains the batch");
            assert.equal("result" in batchReply, false, "actuator lane never carries terminal results");
            assert.equal("effects" in batchReply, false, "retired effects key omitted on the v4 wire");
            const batchFocus = batchReply["focusRequest"] as Record<string, unknown> | null;
            assert.ok(batchFocus !== null, `final publication carries the collapsed focus grant, got ${JSON.stringify(batchReply["focusRequest"])}`);
            assert.equal(batchFocus["target"], "win-c", "final publication returns focus to the origin");
            assert.equal(batchFocus["cause"], "explicit-command", "collapsed grant is command-owned");
            assert.equal(batchFocus["cmdSeq"], "3", "collapsed grant rides the latest sequence 3");
            assert.equal(batchFocus["afterShown"], null, "directional focus carries no arrival dependencies");
            assert.ok(!h.focused.includes("win-b"), "intermediate neighbor never actuates natively");
            assert.equal((h.activeRef as FakeWindow).internalId, "win-c");
            appliedMatchesReply(h, batchReply);
            assert.deepEqual(
                inlineOutcomesAt(h, batchIndex).map(({ position, outcome, result }) => [position, outcome, result]),
                [[0, "ready", null], [1, "ready", null]],
                "both batch actions settle separate exact positions in one capture",
            );
            assert.deepEqual(
                inlineOutcomes(h).map(({ capture, position, outcome }) => [capture, position, outcome]),
                [[setupIndex, 0, "ready"], [batchIndex, 0, "ready"], [batchIndex, 1, "ready"]],
                "setup then both rapid presses settle FIFO by capture and position",
            );
            // No replay, no coalescing: late duplicate input changes nothing.
            h.fire("windowActivated");
            h.fire("windowActivated");
            await h.settle();
            assert.equal(inlineCommandRecords(h, "focus-directional").length, 3, "no command replay after settlement");
            assert.deepEqual(h.focused, focusedBefore, "no duplicate native focus writes");
        } finally {
            await h.stop();
        }
    });

    it("applies rapid left then right pressed during a native burst in order, with zero debounce wait", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b", "win-c"]);
        try {
            await discover(h);
            let frames = replyFrames(lastDescribeReply(h));
            assert.ok(
                (frames.get("win-b")?.x ?? 0) < (frames.get("win-c")?.x ?? 0) &&
                (frames.get("win-c")?.x ?? 0) < (frames.get("win-a")?.x ?? 0),
                "engine settles positional row B,C,A",
            );
            h.handle.requestFocus("left");
            const setupIndex = await h.flush();
            h.runTimers();
            await h.settle();
            assert.deepEqual(h.focused, ["win-c"], "setup press focuses middle win-c");
            // A native burst stages a normal commandless observation. Both
            // rapid presses park behind it and drain together, restoring the
            // original one-capture/no-intermediate outcome while proving the
            // pair preempts any trailing debounce capture.
            h.fire("windowActivated");
            const commandless = await awaitDispatch(h);
            assert.equal(describeEnvelopeAt(h, commandless)["inlineCommands"], undefined,
                "the burst predecessor is a normal commandless observation");
            const focusedBefore = [...h.focused];
            h.geometryWrites.length = 0;
            h.handle.requestFocus("left");
            h.handle.requestFocus("right");
            assert.ok(!h.logs.some((l) => l.includes("command-busy")));
            assert.ok(!h.logs.some((l) => l.includes("shortcut-failed")));
            const n0 = describeCount(h);
            assert.equal(n0, describeOrdinal(h, commandless) + 1, "both presses stay parked behind the burst observation");
            assert.equal(inlineCommandRecords(h, "focus-directional").length, 1,
                "only setup reached the wire before the burst observation settles");
            await h.flushAt(commandless);
            assert.deepEqual(h.focused, focusedBefore, "the commandless predecessor applies no focus");
            assert.deepEqual(h.geometryWrites, [], "the commandless predecessor writes no geometry");
            const batchIndex = await awaitDescribeFrom(h, commandless + 1);
            assert.equal(describeCount(h), n0 + 1, "the pair drains in one capture, never a commandless trailing capture");
            assert.equal(inlineCommandRecords(h, "focus-directional").length, 3,
                "setup plus both rapid presses reached the wire");
            const batchReply = JSON.parse(h.replies.get(await h.flushAt(batchIndex)) as string) as Record<string, unknown>;
            assert.notEqual(batchReply["outcome"], "rejected", "real Engine drains the debounced batch");
            assert.equal("effects" in batchReply, false, "retired effects key omitted on the v4 wire");
            const batchFocus = batchReply["focusRequest"] as Record<string, unknown> | null;
            assert.ok(batchFocus !== null, `debounced pair carries the collapsed focus grant, got ${JSON.stringify(batchReply["focusRequest"])}`);
            assert.equal(batchFocus["target"], "win-c", "debounced pair returns focus to the origin");
            assert.equal(batchFocus["cause"], "explicit-command", "collapsed grant is command-owned");
            assert.equal(batchFocus["cmdSeq"], "3", "collapsed grant rides the latest sequence 3");
            assert.equal(batchFocus["afterShown"], null, "directional focus carries no arrival dependencies");
            assert.ok(!h.focused.includes("win-b"), "intermediate neighbor never actuates natively");
            assert.equal((h.activeRef as FakeWindow).internalId, "win-c");
            appliedMatchesReply(h, batchReply);
            frames = replyFrames(batchReply);
            assert.ok(
                (frames.get("win-b")?.x ?? 0) < (frames.get("win-c")?.x ?? 0),
                "batch reply keeps the settled placement",
            );
            assert.deepEqual(
                inlineOutcomesAt(h, batchIndex).map(({ position, outcome }) => [position, outcome]),
                [[0, "ready"], [1, "ready"]],
                "both pressed actions settle separate positions in the one batch",
            );
            assert.deepEqual(
                inlineOutcomes(h).map(({ capture, position, outcome }) => [capture, position, outcome]),
                [[setupIndex, 0, "ready"], [batchIndex, 0, "ready"], [batchIndex, 1, "ready"]],
                "setup then both pressed actions settle exactly once FIFO",
            );
            assert.deepEqual(h.focused.filter((f) => f === "win-b"), [], "debounced pair lands neighbor never, origin finally");
        } finally {
            await h.stop();
        }
    });

    it("applies each repeated directional move with its own planned geometry", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"]);
        try {
            await discover(h);
            // Read the actual Engine placement before choosing directions:
            // the Engine settles B left of focused win-a.
            let frames = replyFrames(lastDescribeReply(h));
            assert.ok(
                (frames.get("win-b")?.x ?? 0) < (frames.get("win-a")?.x ?? 0),
                "engine settles B left of focused win-a",
            );
            const nativeBefore = h.wins.map((w) => ({ ...frameOf(w) }));
            // Stage the out-and-back pair behind a normal commandless
            // observation so both moves drain in one capture and the original
            // single-publication/net-zero outcome is preserved.
            h.fire("windowActivated");
            const commandless = await awaitDispatch(h);
            assert.equal(describeEnvelopeAt(h, commandless)["inlineCommands"], undefined,
                "the staged predecessor is a normal commandless observation");
            h.geometryWrites.length = 0;
            h.handle.requestMove("left");
            h.handle.requestMove("right");
            assert.ok(!h.logs.some((l) => l.includes("command-busy")));
            const n0 = describeCount(h);
            assert.equal(n0, describeOrdinal(h, commandless) + 1, "both moves stay parked behind the commandless flight");
            assert.equal(inlineCommandRecords(h, "move-directional").length, 0,
                "neither parked move reached the wire before the predecessor settles");
            await h.flushAt(commandless);
            assert.deepEqual(h.wins.map((w) => ({ ...frameOf(w) })), nativeBefore,
                "the commandless predecessor changes no geometry");
            assert.deepEqual(h.geometryWrites, [], "the commandless predecessor writes no geometry");
            const batchIndex = await awaitDescribeFrom(h, commandless + 1);
            assert.equal(describeCount(h), n0 + 1, "one capture drains the whole move batch");
            const moves = inlineCommandRecords(h, "move-directional");
            assert.equal(moves.length, 2, "both rapid moves reached the wire in one batch");
            assert.deepEqual(moves.map(({ index, position }) => [index, position]),
                [[batchIndex, 0], [batchIndex, 1]],
                "both moves share one capture with ordered positions");
            for (const move of moves) {
                assert.deepEqual(move.command["win"], { currentFocus: true },
                    "rapid move keeps the explicit execution-time marker");
                assert.ok(move.command["direction"] === "left" || move.command["direction"] === "right");
            }
            const batchReply = JSON.parse(h.replies.get(await h.flushAt(batchIndex)) as string) as Record<string, unknown>;
            assert.notEqual(batchReply["outcome"], "rejected", "real Engine drains the move batch");
            assert.equal("result" in batchReply, false, "actuator lane never carries terminal results");
            // Net-zero round trip: the pair swaps out and back, so the final
            // publication matches the pre-batch frames exactly and the
            // native setters match the final publication.
            appliedMatchesReply(h, batchReply);
            assert.deepEqual(
                h.wins.map((w) => ({ ...frameOf(w) })),
                nativeBefore,
                "out-and-back move pair converges net-zero",
            );
            frames = replyFrames(batchReply);
            assert.deepEqual(frames.get("win-a"), {
                x: nativeBefore[0]?.x, y: nativeBefore[0]?.y, w: nativeBefore[0]?.w, h: nativeBefore[0]?.h,
            });
            assert.deepEqual(
                inlineOutcomesAt(h, batchIndex).map(({ position, outcome }) => [position, outcome]),
                [[0, "ready"], [1, "ready"]],
                "both batch moves settle exact separate positions in one capture",
            );
            // Follow-focus on the mover is genuine production behavior for
            // tiled moves (tiler-core world_directional.rs
            // `tiled_move_keeps_focus_on_mover_through_one_effect`): the
            // collapsed batch re-affirms focus on the mover through the
            // retained latest-only focusRequest, never touching the neighbor.
            assert.equal("effects" in batchReply, false, "retired effects key omitted on the v4 wire");
            const moveFocus = batchReply["focusRequest"] as Record<string, unknown> | null;
            assert.ok(moveFocus !== null, `move batch carries the mover follow-focus grant, got ${JSON.stringify(batchReply["focusRequest"])}`);
            assert.equal(moveFocus["target"], "win-a", "move batch re-affirms focus on the mover");
            assert.equal(moveFocus["cause"], "explicit-command", "follow-focus grant is command-owned");
            assert.equal(moveFocus["cmdSeq"], "2", "follow-focus grant rides the latest sequence 2");
            assert.equal(moveFocus["afterShown"], null, "directional follow-focus carries no arrival dependencies");
            assert.deepEqual(h.focused, [], "mover already focused: no redundant native focus write");
            assert.equal((h.activeRef as FakeWindow).internalId, "win-a", "mover stays focused");
            // Late duplicate input replays nothing.
            h.fire("windowActivated");
            await h.settle();
            assert.equal(inlineCommandRecords(h, "move-directional").length, 2, "no command replay after settlement");
            assert.deepEqual(
                h.wins.map((w) => ({ ...frameOf(w) })),
                nativeBefore,
                "settlement keeps the converged frames",
            );
        } finally {
            await h.stop();
        }
    });

    it("resolves a queued move to the settled focus after a mixed focus then move", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"]);
        try {
            await discover(h);
            // Read the actual Engine placement: B settles left of focused
            // win-a, so focus-left lands on win-b and the paired move-right
            // swaps from there. Both file the explicit marker; core
            // resolves subjects at execution with same-batch focus advance
            // (never a press-time rebind).
            const frames = replyFrames(lastDescribeReply(h));
            assert.ok(
                (frames.get("win-b")?.x ?? 0) < (frames.get("win-a")?.x ?? 0),
                "engine settles B left of focused win-a",
            );
            // Stage both presses behind a normal commandless observation so
            // the mixed pair drains in one capture. Core still advances focus
            // then executes the move from the settled subject; native focus
            // lands once, only with the single publication.
            h.fire("windowActivated");
            const commandless = await awaitDispatch(h);
            assert.equal(describeEnvelopeAt(h, commandless)["inlineCommands"], undefined,
                "the staged predecessor is a normal commandless observation");
            h.geometryWrites.length = 0;
            h.handle.requestFocus("left");
            h.handle.requestMove("right");
            assert.ok(!h.logs.some((l) => l.includes("command-busy")));
            assert.ok(!h.logs.some((l) => l.includes("shortcut-failed")));
            const n0 = describeCount(h);
            assert.equal(n0, describeOrdinal(h, commandless) + 1, "both mixed presses stay parked behind the commandless flight");
            assert.equal(inlineCommandRecords(h, "focus-directional").length, 0);
            assert.equal(inlineCommandRecords(h, "move-directional").length, 0);
            await h.flushAt(commandless);
            assert.deepEqual(h.focused, [], "the commandless predecessor applies no focus");
            assert.deepEqual(h.geometryWrites, [], "the commandless predecessor writes no geometry");
            const batchIndex = await awaitDescribeFrom(h, commandless + 1);
            assert.equal(describeCount(h), n0 + 1, "one capture drains the mixed batch");
            const focuses = inlineCommandRecords(h, "focus-directional");
            const moves = inlineCommandRecords(h, "move-directional");
            assert.equal(focuses.length, 1, "focus press reached the wire");
            assert.equal(moves.length, 1, "move press rides the same mixed capture");
            assert.deepEqual(
                [focuses[0]?.index, focuses[0]?.position, moves[0]?.index, moves[0]?.position],
                [batchIndex, 0, batchIndex, 1],
                "focus then move keep their press order inside one capture",
            );
            assert.deepEqual(focuses[0]?.command["win"], { currentFocus: true },
                "focus keeps the explicit execution-time marker");
            assert.deepEqual(moves[0]?.command["win"], { currentFocus: true },
                "queued move keeps the explicit execution-time marker (no press-time rebind)");
            assert.deepEqual(moves[0]?.command["direction"], "right", "queued move keeps its pressed direction");
            assert.deepEqual(h.focused, [], "no intermediate native focus before the batch lands");
            // From stale win-a (right edge) right would be a boundary noop
            // while from settled win-b it swaps: the applied swap proves
            // same-batch resolution to the focus advanced by the batch.
            const batchReply = JSON.parse(h.replies.get(await h.flushAt(batchIndex)) as string) as Record<string, unknown>;
            assert.notEqual(batchReply["outcome"], "rejected", "real Engine drains the mixed batch");
            assert.equal("effects" in batchReply, false, "retired effects key omitted on the v4 wire");
            const mixedFocus = batchReply["focusRequest"] as Record<string, unknown> | null;
            assert.ok(mixedFocus !== null, `batch carries the settled focus grant, got ${JSON.stringify(batchReply["focusRequest"])}`);
            assert.equal(mixedFocus["target"], "win-b", "batch focuses the settled win-b");
            assert.equal(mixedFocus["cause"], "explicit-command", "settled grant is command-owned");
            assert.equal(mixedFocus["cmdSeq"], "2", "settled grant rides the latest sequence 2");
            assert.equal(mixedFocus["afterShown"], null, "directional focus carries no arrival dependencies");
            appliedMatchesReply(h, batchReply);
            assert.deepEqual(h.focused, ["win-b"], "mixed batch lands exactly one native focus on win-b");
            assert.equal((h.activeRef as FakeWindow).internalId, "win-b", "mover stays focused");
            assert.ok(!h.logs.some((l) => l.includes("focus-mismatch")));
            assert.ok(!h.logs.some((l) => l.includes("command-dropped reason=move-")));
            assert.deepEqual(
                inlineOutcomesAt(h, batchIndex).map(({ position, outcome }) => [position, outcome]),
                [[0, "ready"], [1, "ready"]],
                "both mixed actions settle exact separate positions in one capture",
            );
            // No replay after settlement.
            h.fire("windowActivated");
            await h.settle();
            assert.equal(inlineCommandRecords(h, "focus-directional").length, 1, "no focus replay after settlement");
            assert.equal(inlineCommandRecords(h, "move-directional").length, 1, "no move replay after settlement");
        } finally {
            await h.stop();
        }
    });

    it("withholds a stale head's real setters after queued native invalidation, then drains", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b", "win-c"]);
        try {
            await discover(h);
            // Read actual placements: positional row B,C,A; bring middle
            // win-c into focus first so the rapid out-and-back pair starts
            // there.
            let frames = replyFrames(lastDescribeReply(h));
            assert.ok(
                (frames.get("win-b")?.x ?? 0) < (frames.get("win-c")?.x ?? 0) &&
                (frames.get("win-c")?.x ?? 0) < (frames.get("win-a")?.x ?? 0),
                "engine settles positional row B,C,A",
            );
            h.handle.requestFocus("left");
            const setupIndex = await h.flush();
            h.runTimers();
            await h.settle();
            assert.deepEqual(h.focused, ["win-c"], "setup press focuses middle win-c");
            // Stage the out-and-back pair behind a normal commandless
            // observation so both presses share one capture. Native input
            // lands only after that batch is genuinely dispatched, so the
            // superseded batch still settles both positions server-side but
            // applies no intermediate native focus.
            h.fire("windowActivated");
            const commandless = await awaitDispatch(h);
            assert.equal(describeEnvelopeAt(h, commandless)["inlineCommands"], undefined,
                "the staged predecessor is a normal commandless observation");
            const focusedBefore = [...h.focused];
            h.handle.requestFocus("left");
            h.handle.requestFocus("right");
            const n0 = describeCount(h);
            assert.equal(n0, describeOrdinal(h, commandless) + 1, "both presses stay parked behind the commandless flight");
            assert.equal(inlineCommandRecords(h, "focus-directional").length, 1,
                "only setup reached the wire before the predecessor settles");
            await h.flushAt(commandless);
            assert.deepEqual(h.focused, focusedBefore, "the commandless predecessor applies no focus");
            const batchIndex = await awaitDescribeFrom(h, commandless + 1);
            assert.equal(describeCount(h), n0 + 1, "one capture carries the whole batch");
            assert.equal(inlineCommandRecords(h, "focus-directional").length, 3,
                "setup plus both rapid presses share the batch");
            assert.ok(!h.logs.some((l) => l.includes("queue-timeout")), "inline producer never arms queue timeouts");
            h.fire("windowActivated");
            const writesBefore = h.focused.length;
            await h.flushAt(batchIndex);
            // The batch reply still accepts at the transport, but the
            // observation is superseded, so no setters run on it.
            assert.ok(h.logs.some((l) => l.includes("stale reason=superseded-during-flight")));
            assert.equal(h.focused.length, writesBefore, "superseded batch applies no native focus");
            assert.ok(!h.focused.includes("win-b"), "superseded intermediate never actuates");
            assert.deepEqual(
                inlineOutcomesAt(h, batchIndex).map(({ position, outcome }) => [position, outcome]),
                [[0, "ready"], [1, "ready"]],
                "the superseded batch still settles both executed positions server-side",
            );
            assert.deepEqual(
                inlineOutcomes(h).map(({ capture, position, outcome }) => [capture, position, outcome]),
                [[setupIndex, 0, "ready"], [batchIndex, 0, "ready"], [batchIndex, 1, "ready"]],
                "setup and both superseded presses still settle exactly once",
            );
            h.runTimers();
            await h.settle();
            appliedMatchesReply(h, lastDescribeReply(h));
            assert.equal(inlineCommandRecords(h, "focus-directional").length, 3, "superseded batch never replays its commands");
            assert.equal((h.activeRef as FakeWindow).internalId, "win-c", "native focus converges with the final agreement");
        } finally {
            await h.stop();
        }
    });

    it("drains the tail after a timed-out head with on-next-event recovery", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"]);
        try {
            await discover(h);
            // Read the actual Engine placement: B settles left of focused
            // win-a, so the first move-left swaps and the repeat meets the
            // settled boundary.
            const placed = replyFrames(lastDescribeReply(h));
            assert.ok(
                (placed.get("win-b")?.x ?? 0) < (placed.get("win-a")?.x ?? 0),
                "engine settles B left of focused win-a",
            );
            const nativeBefore = h.wins.map((w) => ({ ...frameOf(w) }));
            // Stage the same-cut pair behind a normal commandless observation:
            // both moves share one sealed capture, so timeout/replay owns the
            // whole batch and neither press is split into a later command
            // capture.
            h.fire("windowActivated");
            const commandless = await awaitDispatch(h);
            assert.equal(describeEnvelopeAt(h, commandless)["inlineCommands"], undefined,
                "the staged predecessor is a normal commandless observation");
            press(h, "Meta+Shift+H");
            press(h, "Meta+Shift+H");
            const mark = h.timers.length;
            assert.equal(inlineCommandRecords(h, "move-directional").length, 0,
                "both presses stay parked behind the commandless flight");
            await h.flushAt(commandless);
            const headIndex = await awaitDescribeFrom(h, commandless + 1);
            const headDescribeCount = describeCount(h);
            assert.equal(headDescribeCount, describeOrdinal(h, commandless) + 2,
                "the pair dispatches one sealed capture");
            assert.equal(inlineCommandRecords(h, "move-directional").length, 2,
                "both moves ride the sealed capture at positions 0 and 1");
            assert.ok(!h.logs.some((l) => l.includes("queue-timeout")), "inline producer never arms queue timeouts");
            assert.ok(!h.answered.has(headIndex), "capture still in flight, no synthetic reply");
            for (let round = 0; round < 6; round += 1) {
                if (h.logs.some((l) => l.includes("omnitiler:world:timeout recovery=on-next-event"))) {
                    break;
                }
                h.fireNextTimer(2000, mark);
            }
            assert.ok(h.logs.some((l) => l.includes("omnitiler:world:timeout recovery=on-next-event")), "capture flight expires");
            assert.equal(describeCount(h), headDescribeCount, "timeout does not retry inline");
            // Model a dropped delivery: do not forward the expired attempt.
            // A native signal wakes the producer but cannot replace its cut.
            h.answered.add(headIndex);
            activate(h, "win-a");
            const catchIndex = await awaitDescribeFrom(h, headIndex + 1);
            assert.equal(h.calls[catchIndex]?.payload, h.calls[headIndex]?.payload, "exact source and sealed bytes");
            const catchReply = JSON.parse(h.replies.get(await h.flushAt(catchIndex)) as string) as Record<string, unknown>;
            assert.equal(catchReply["outcome"] ?? "accepted", "accepted", "catchup drains the sealed capture");
            assert.equal("result" in catchReply, false, "actuator lane never carries the terminal result");
            assert.deepEqual(h.wins.map((w) => ({ ...frameOf(w) })), nativeBefore,
                "stale replay does not apply");
            // Both positions settle from the one replayed batch. The head
            // move swaps; the repeat meets the moved boundary. After the swap
            // win-a is at the left edge with no left neighbor, so the planner
            // reports Boundary (directional.rs NoopReason::Boundary), the
            // session refuses PlannerNoop (session/ops/move.rs), and the
            // settlement normalizes the unknown token to `operation-refused`
            // (world_run_v4.rs via CommandRejectKind::parse; world_report.rs).
            assert.deepEqual(
                inlineOutcomesAt(h, catchIndex).map(({ position, outcome, result, kind }) => [position, outcome, result, kind]),
                [[0, "ready", null, null], [1, "failed", null, "operation-refused"]],
                "both sealed positions settle exactly once in the replay",
            );
            // Commands never replay: the exact ambiguous replay repeats the
            // same source bytes. Key by source+position, not call index.
            const identities = distinctInlineCommands(h, "move-directional")
                .map(({ index, position }) => `${String(describeEnvelopeAt(h, index)["source"])}:${position}`);
            assert.equal(identities.length, 2, "two presses, two sent commands");
            assert.deepEqual(
                distinctInlineCommands(h, "move-directional").map(({ position }) => position),
                [0, 1],
                "both presses keep their ordered positions in the sealed batch",
            );
            assert.ok(!h.replies.has(headIndex), "expired capture never evaluated by the broker");
            await h.settle();
            const converged = lastDescribeReply(h);
            appliedMatchesReply(h, converged);
            assert.ok(
                h.wins.some((w, i) => JSON.stringify(frameOf(w)) !== JSON.stringify(nativeBefore[i])),
                "fresh catchup applies the Engine-planned swap",
            );
            // A later observation-only round changes nothing further.
            activate(h, "win-a");
            h.runTimers();
            const framesAfterCatchup = h.wins.map((w) => ({ ...frameOf(w) }));
            await h.settle();
            assert.deepEqual(
                h.wins.map((w) => ({ ...frameOf(w) })),
                framesAfterCatchup,
                "settlement keeps the drained frames",
            );
            assert.equal(distinctInlineCommands(h, "move-directional").length, 2,
                "no command replay after settlement");
            assert.deepEqual(
                inlineOutcomes(h).map(({ capture, position, outcome }) => [capture, position, outcome]),
                [[catchIndex, 0, "ready"], [catchIndex, 1, "failed"]],
                "the replayed batch settles FIFO by position, exactly once",
            );
        } finally {
            await h.stop();
        }
    });

    it("plans direct resize presses and orientation with exact native-shaped geometry", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"]);
        try {
            await discover(h);
            // The Engine settles B left of focused win-a: growing win-a
            // leftwards outwards moves the shared boundary by the core
            // step (12px on press 0, 14px on press 1); growing rightwards
            // would refuse unchanged at the work-area edge.
            const xs = (id: string): number => frameOf(winById(h, id)).x;
            assert.ok(xs("win-b") < xs("win-a"), "engine settles B left of focused win-a");
            const widths = (): Record<string, number> => Object.fromEntries(
                h.wins.map((win) => [win.internalId, frameOf(win).w]),
            );
            // Press 0 through the production callback: the direct v4
            // resize rides the capture-local inline lane and the real Engine plans it.
            let before = widths();
            h.handle.requestResize("left", "outwards");
            h.runTimers();
            assert.equal(inlineCommandRecords(h, "resize").length, 1, "first press files the direct resize");
            const headIndex = await h.flush();
            const headReply = JSON.parse(h.replies.get(headIndex) as string) as Record<string, unknown>;
            assert.notEqual(headReply["outcome"], "rejected", "real Engine decodes the direct resize");
            appliedMatchesReply(h, headReply);
            let after = widths();
            assert.equal(after["win-a"] as number - (before["win-a"] as number), 12, "press 0 grows the subject by the initial step");
            assert.equal((before["win-b"] as number) - (after["win-b"] as number), 12, "press 0 takes exactly the step from the neighbor");
            h.runTimers();
            await h.settle();
            // Press 1 steps further from the settled layout: the press
            // counter survives the round trip, the subject keeps press-time
            // identity, and the Engine plans the steeper step.
            before = widths();
            h.handle.requestResize("left", "outwards");
            h.runTimers();
            assert.equal(inlineCommandRecords(h, "resize").length, 2, "second press files the direct resize again");
            const tailIndex = await h.flush();
            const tailReply = JSON.parse(h.replies.get(tailIndex) as string) as Record<string, unknown>;
            assert.notEqual(tailReply["outcome"], "rejected", "real Engine decodes the repeated resize");
            appliedMatchesReply(h, tailReply);
            after = widths();
            assert.equal(after["win-a"] as number - (before["win-a"] as number), 14, "press 1 grows the subject by the repeat step");
            assert.equal((before["win-b"] as number) - (after["win-b"] as number), 14, "press 1 takes exactly the repeat step from the neighbor");
            h.runTimers();
            await h.settle();
            // Orientation through the production callback: the direct
            // toggle flips the pair to a vertical stack with exact native
            // frames.
            before = widths();
            h.handle.requestToggleOrientation();
            h.runTimers();
            assert.equal(inlineCommandRecords(h, "toggle-orientation").length, 1, "orientation files the direct toggle");
            const orientIndex = await h.flush();
            const orientReply = JSON.parse(h.replies.get(orientIndex) as string) as Record<string, unknown>;
            assert.notEqual(orientReply["outcome"], "rejected", "real Engine decodes the direct toggle");
            appliedMatchesReply(h, orientReply);
            assert.equal(frameOf(winById(h, "win-a")).x, frameOf(winById(h, "win-b")).x, "flipped pair shares the full width");
            assert.notEqual(frameOf(winById(h, "win-a")).y, frameOf(winById(h, "win-b")).y, "flipped pair stacks vertically");
            assert.ok(
                h.wins.some((win) => frameOf(win).w !== (before[win.internalId] as number)),
                "orientation rewrites geometry",
            );
        } finally {
            await h.stop();
        }
    });

    it("presentation overlap through the real broker: unproven capture hides fail-closed, proven overlap paints", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"], { withEffectFacts: true });
        try {
            const gen = await discover(h);
            // The bind seeds presentation reads; the facts waiter is still
            // held unanswered, so every capture so far is unproven.
            assert.ok(h.reads.length >= 1, "bind seeds a presentation read");
            assert.equal(h.effectCalls.length, 1, "one held effect-facts waiter");
            // Rapid presses: the first dispatches immediately and the
            // second parks behind it; both settle their own positional
            // inline results through the real Engine.
            h.handle.requestFocus("left");
            h.handle.requestFocus("right");
            const firstIndex = await awaitDispatch(h);
            await h.flushAt(firstIndex);
            const batchIndex = await awaitDescribeFrom(h, firstIndex + 1);
            const batchReply = JSON.parse(h.replies.get(await h.flushAt(batchIndex)) as string) as Record<string, unknown>;
            assert.notEqual(batchReply["outcome"], "rejected", "real Engine drains the rapid presses");
            assert.deepEqual(
                [...inlineOutcomesAt(h, firstIndex), ...inlineOutcomesAt(h, batchIndex)]
                    .map(({ capture, position, outcome }) => [capture, position, outcome]),
                [[firstIndex, 0, "ready"], [batchIndex, 0, "ready"]],
                "both rapid presses settle FIFO by capture and position",
            );
            // The overlapping publication dirtied the bind read. Serve the
            // pending reads from the retained broker: the cache holds the
            // batch projection with no covering witness.
            const malformedBefore = h.logs.filter((l) => l.includes("presentation-malformed")).length;
            const setsBefore = h.renders.filter((r) => r.method === "SetPresentation").length;
            const hidesBefore = h.renders.filter((r) => r.method === "HidePresentation").length;
            assert.equal(setsBefore, 0, "nothing painted before the unproven read");
            const rawNull = await flushReads(h);
            assert.ok(rawNull.length >= 1, "pending reads served");
            const nullBody = JSON.parse(rawNull[rawNull.length - 1] as string) as Record<string, unknown>;
            assert.equal(nullBody["outcome"], "presentation", "genuine broker serves the presentation lane");
            assert.equal(nullBody["gen"], gen, "reply binds the serving generation");
            assert.equal(nullBody["coveredInstance"], null, "unproven capture serves paired-null coverage");
            assert.equal(nullBody["coveredInvalid"], null);
            const parsedNull = parseWorldReply(rawNull[rawNull.length - 1] as string);
            assert.ok(parsedNull !== null && isWorldPresentationReply(parsedNull), "null-coverage bytes pass the lane parser");
            const continuityAt = h.logs.findIndex((l) => l.includes("presentation-continuity-during-flight"));
            const malformedAt = h.logs.findIndex((l) => l.includes("presentation-malformed"));
            assert.ok(continuityAt >= 0 && malformedAt > continuityAt, "formatter refusal follows dirty-flight continuity");
            const malformed = h.logs.filter((l) => l.includes("presentation-malformed"));
            assert.equal(malformed.length, malformedBefore + 1, "exactly one formatter refusal");
            assert.ok((malformed[malformed.length - 1] as string).includes("recovery=hide"), "refusal hides");
            assert.ok((malformed[malformed.length - 1] as string).includes("reason=missing-coverage"), "refusal names missing coverage");
            assert.equal(h.renders.filter((r) => r.method === "SetPresentation").length, setsBefore, "unproven overlap paints nothing");
            assert.equal(h.renders.filter((r) => r.method === "HidePresentation").length, hidesBefore + 1, "unproven overlap hides display-only");
            // Settle the quiescence follow-up observation capture left
            // unflushed by the batch flush: while any capture flight is
            // open the entry correctly fences new dispatches, so the
            // covering capture below needs the wire free first.
            await h.settle();
            // Proven leg: facts arrive, the covering capture carries the
            // witness, and a second overlapping capture dirties the
            // refetch read. The proven overlap must paint, never hide.
            const callsBefore = h.calls.length;
            answerEffectFacts(h, "5", true);
            // As at bootstrap, deliver settings through the real broker before
            // flushing the report that reads under this settings revision.
            const settings = h.calls.slice(callsBefore).find((c) => c.method === "DiscoverWorld");
            assert.ok(settings !== undefined, "first native Appearance snapshot revises settings");
            const settingsReply = await h.bridge.send("DiscoverWorld", settings.payload);
            const settingsBody = JSON.parse(settingsReply) as Record<string, unknown>;
            assert.equal(settingsBody["status"], "accepted", settingsReply);
            settings.callback(settingsReply);
            const coverIndex = await awaitDescribeFrom(h, callsBefore);
            const coverReply = JSON.parse(h.replies.get(await h.flushAt(coverIndex)) as string) as Record<string, unknown>;
            assert.notEqual(coverReply["outcome"], "rejected", "covering capture accepted");
            assert.equal(h.reads.length, 1, "covering acceptance re-drives one read");
            // The settings wake and debounced facts may already have
            // queued the overlapping report while the covering read is
            // held. Otherwise cause one through the workspace signal.
            const overFrom = coverIndex + 1;
            if (!h.calls.some((c, index) =>
                index >= overFrom && c.method === "DescribeWorld" && !h.answered.has(index))) {
                h.fire("windowActivated");
            }
            const overIndex = await awaitDescribeFrom(h, overFrom);
            assert.notEqual(
                (JSON.parse(h.replies.get(await h.flushAt(overIndex)) as string) as Record<string, unknown>)["outcome"],
                "rejected",
                "overlapping capture accepted",
            );
            const setsBeforeProven = h.renders.filter((r) => r.method === "SetPresentation").length;
            const hidesBeforeProven = h.renders.filter((r) => r.method === "HidePresentation").length;
            const malformedBeforeProven = h.logs.filter((l) => l.includes("presentation-malformed")).length;
            const rawProven = await flushReads(h);
            assert.ok(rawProven.length >= 1, "overlapping read served");
            const provenBody = JSON.parse(rawProven[rawProven.length - 1] as string) as Record<string, unknown>;
            assert.equal(provenBody["coveredInstance"], "effect-1", "covering capture proves its witness");
            assert.equal(provenBody["coveredInvalid"], "5");
            assert.equal(
                h.renders.filter((r) => r.method === "SetPresentation").length,
                setsBeforeProven + 1,
                "proven overlap paints through continuity",
            );
            assert.equal(
                h.logs.filter((l) => l.includes("presentation-malformed")).length,
                malformedBeforeProven,
                "proven overlap never hides",
            );
            assert.equal(
                h.renders.filter((r) => r.method === "HidePresentation").length,
                hidesBeforeProven,
                "proven overlap never hides display",
            );
            // The continuity refetch converges without resending.
            const converged = await flushReads(h);
            assert.equal(converged.length, 1, "one bounded refetch");
            assert.equal(
                h.renders.filter((r) => r.method === "SetPresentation").length,
                setsBeforeProven + 1,
                "converged refetch never resends",
            );
        } finally {
            await h.stop();
        }
    });

    it("seals the immediate float press before a later activation can join its capture", async () => {
        const h = await makeHarness("win-b", ["win-a", "win-b"]);
        try {
            await discover(h);
            const initial = lastDescribeReply(h);
            assertFloats(initial, { "win-a": false, "win-b": false });
            const n0 = describeCount(h);
            // The press dispatches its capture synchronously on the free
            // wire: the cut is frozen before the later native activation.
            activate(h, "win-a");
            press(h, "Meta+G");
            const index = await awaitDispatch(h);
            assert.equal(describeCount(h), n0 + 1, "the press owns its dispatched capture immediately");
            assert.equal(inlineCommandRecords(h, "toggle-float").length, 1);
            const report = reportAt(h, index);
            assert.equal(report["focused"], "win-a");
            assert.deepEqual(report["focusChanges"], {
                after: initial["rev"], events: [{ kind: "foreground", win: "win-a" }],
            });
            // A later activation cannot retarget the sealed capture: it
            // only dirties native work for the catchup.
            activate(h, "win-b");
            h.runTimers();
            assert.equal(describeCount(h), n0 + 1, "no second capture opens while the sealed flight is in flight");
            assert.equal(reportAt(h, index)["focused"], "win-a", "the sealed cut still reports the press-time focus");
            h.geometryWrites.length = 0;
            await h.flushAt(index);
            const drained = lastDescribeReply(h);
            assert.equal(BigInt(drained["rev"] as string), BigInt(initial["rev"] as string) + 1n);
            assertFloats(drained, { "win-a": true, "win-b": false });
            assert.deepEqual(floatSubjects(h), ["win-a"]);
            assert.deepEqual(h.geometryWrites, [], "the old cut settles without native writes");
            await h.settle();
            const settled = lastDescribeReply(h);
            assertFloats(settled, { "win-a": true, "win-b": false });
            assert.deepEqual(floatSubjects(h), ["win-a"], "catchup does not toggle again");
            assert.equal(h.activeRef?.internalId, "win-b");
            assert.deepEqual(h.focused, []);
            appliedMatchesReply(h, settled);
        } finally {
            await h.stop();
        }
    });

    for (const boundary of ["change and return", "selector only", "focus-event overflow"] as const) {
        it(`keeps the earlier float cut intact across ${boundary}`, async () => {
            const selectorOnly = boundary === "selector only";
            const overflow = boundary === "focus-event overflow";
            const h = await makeHarness(selectorOnly ? "win-a" : "win-b", ["win-a", "win-b"],
                selectorOnly ? { desktops: ["ws1", "ws2"] } : undefined);
            try {
                if (selectorOnly) {
                    winById(h, "win-b").desktops = [deskById(h, "ws2")];
                }
                await discover(h);
                const initial = lastDescribeReply(h);
                const foregroundA = { kind: "foreground", win: "win-a" };
                const foregroundB = { kind: "foreground", win: "win-b" };
                if (!selectorOnly) {
                    activate(h, "win-a");
                }
                press(h, "Meta+G");

                let events: unknown;
                if (selectorOnly) {
                    const set = h.workspace["setCurrentDesktopForScreen"] as (desktop: FakeDesktop, out: { name: string }) => void;
                    set(deskById(h, "ws2"), h.activeScreen);
                    set(deskById(h, "ws1"), h.activeScreen);
                    events = ["ws2", "ws1"].map((ws) => ({
                        kind: "view", out: h.activeScreen.name, native: { kind: "native", out: h.activeScreen.name, ws },
                    }));
                } else if (overflow) {
                    for (let i = 0; i < 65; i += 1) {
                        activate(h, i % 2 === 0 ? "win-b" : "win-a");
                    }
                    events = null;
                } else {
                    activate(h, "win-b");
                    activate(h, "win-a");
                    events = [foregroundB, foregroundA];
                }
                const secondSubject = overflow ? "win-b" : "win-a";
                assert.equal(h.activeRef?.internalId, secondSubject);
                press(h, "Meta+G");

                const first = await awaitDispatch(h);
                assert.equal(inlineCommandRecords(h, "toggle-float").length, 1, "boundary splits capture filing");
                const firstReport = reportAt(h, first);
                assert.equal(firstReport["focused"], "win-a");
                assert.deepEqual(firstReport["focusChanges"], {
                    after: initial["rev"], events: selectorOnly ? [] : [foregroundA],
                });
                h.geometryWrites.length = 0;
                await h.flushAt(first);
                const firstReply = lastDescribeReply(h);
                assertFloats(firstReply, { "win-a": true, "win-b": false });
                assert.deepEqual(floatSubjects(h), ["win-a"]);
                assert.deepEqual(h.geometryWrites, [], "even a return to the original subject fences apply");

                const second = await awaitDescribeFrom(h, first + 1);
                const secondReport = reportAt(h, second);
                assert.equal(secondReport["focused"], secondSubject);
                assert.deepEqual(secondReport["focusChanges"], { after: firstReply["rev"], events });
                await h.flushAt(second);
                await h.settle();
                const settled = lastDescribeReply(h);
                assertFloats(settled, { "win-a": overflow, "win-b": overflow });
                assert.deepEqual(floatSubjects(h), ["win-a", secondSubject]);
                appliedMatchesReply(h, settled);
            } finally {
                await h.stop();
            }
        });
    }

    it("refuses only the shortcut torn by a reentrant subject getter", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"]);
        try {
            await discover(h);
            const initial = lastDescribeReply(h);
            const active = Object.getOwnPropertyDescriptor(h.workspace, "activeWindow");
            assert.ok(active?.get);
            let reentered = false;
            Object.defineProperty(h.workspace, "activeWindow", {
                ...active,
                get() {
                    const old = h.activeRef;
                    if (!reentered) {
                        reentered = true;
                        activate(h, "win-b");
                    }
                    return old;
                },
            });
            press(h, "Meta+G");
            Object.defineProperty(h.workspace, "activeWindow", active);
            assert.ok(reentered, "the real registered callback read the torn subject");
            assert.equal(inlineCommandRecords(h, "toggle-float").length, 0);
            press(h, "Meta+G");
            const index = await awaitDispatch(h);
            const report = reportAt(h, index);
            assert.equal(report["focused"], "win-b");
            assert.deepEqual(report["focusChanges"], {
                after: initial["rev"], events: [{ kind: "foreground", win: "win-b" }],
            });
            await h.flushAt(index);
            await h.settle();
            const settled = lastDescribeReply(h);
            assert.equal(inlineCommandRecords(h, "toggle-float").length, 1);
            assert.deepEqual(floatSubjects(h), ["win-b"]);
            assertFloats(settled, { "win-a": false, "win-b": true });
            appliedMatchesReply(h, settled);
        } finally {
            await h.stop();
        }
    });

    it("separates coherent D and T cuts across an unhooked activation", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"]);
        try {
            await discover(h);
            // A fresh entry attaches to the same surface, but activation
            // delivery is unavailable for the whole generation.
            delete h.workspace["windowActivated"];
            const restartAt = h.calls.length;
            h.restart();
            await discover(h, restartAt);
            assert.equal(h.signals["windowActivated"]?.handlers.length, 0);
            h.fire("screensChanged");
            const predecessor = await awaitDispatch(h);
            press(h, "Meta+G");
            activate(h, "win-b"); // No attached handler observes this.
            press(h, "Meta+G");

            await h.flushAt(predecessor);
            const priorReply = lastDescribeReply(h);
            assert.deepEqual(floatSubjects(h), [], "the parked predecessor cannot drain the D or T press");
            const first = await awaitDescribeFrom(h, predecessor + 1);
            assert.equal(inlineCommandRecords(h, "toggle-float").length, 1);
            const firstReport = reportAt(h, first);
            assert.equal(firstReport["focused"], "win-a");
            assert.deepEqual(firstReport["focusChanges"], { after: priorReply["rev"], events: null });
            await h.flushAt(first);
            const firstReply = lastDescribeReply(h);
            assert.deepEqual(floatSubjects(h), ["win-a"]);
            assertFloats(firstReply, { "win-a": true, "win-b": false });

            const second = await awaitDescribeFrom(h, first + 1);
            const secondReport = reportAt(h, second);
            assert.equal(secondReport["focused"], "win-b");
            assert.deepEqual(secondReport["focusChanges"], { after: firstReply["rev"], events: null });
            await h.flushAt(second);
            await h.settle();
            const settled = lastDescribeReply(h);
            assert.deepEqual(floatSubjects(h), ["win-a", "win-b"]);
            assertFloats(settled, { "win-a": true, "win-b": true });
            appliedMatchesReply(h, settled);
        } finally {
            await h.stop();
        }
    });

    for (const [variant, title] of [
        "separates D → float → proved-own T → float before the first drain",
        "uses T after D → proved-own T → float without reviving the older request",
        "keeps the nested T press and original activation when own-scope readback fails",
    ].entries()) {
        const pressBeforeOwn = variant === 0;
        const failProof = variant === 2;
        const subjects = pressBeforeOwn ? ["win-b", "win-c"] : failProof ? ["win-c", "win-a"] : ["win-c"];
        it(title, async () => {
            const h = await makeHarness("win-a", ["win-a", "win-b", "win-c"]);
            try {
                await discover(h);
                const initial = lastDescribeReply(h);
                assertFloats(initial, { "win-b": false, "win-c": false });
                const frames = replyFrames(initial);
                assert.ok(frames.get("win-c")!.x < frames.get("win-a")!.x);
                assert.ok(frames.get("win-b")!.x < frames.get("win-c")!.x);

                press(h, "Meta+H");
                const issuingIndex = await awaitDispatch(h);
                // Inject native signals inside the real focus setter call.
                // The original fake setter and the producer's actual Unit A
                // proof/readback run unchanged. D is external, T is its echo.
                const active = Object.getOwnPropertyDescriptor(h.workspace, "activeWindow");
                assert.ok(active?.set);
                let injected = false;
                Object.defineProperty(h.workspace, "activeWindow", {
                    ...active,
                    set(ref: unknown) {
                        if (!injected && ref === winById(h, "win-c")) {
                            injected = true;
                            activate(h, "win-b");
                            if (pressBeforeOwn) {
                                press(h, "Meta+G");
                            }
                            active.set?.call(h.workspace, ref);
                            h.fire("windowActivated", ref);
                            press(h, "Meta+G");
                            if (failProof) {
                                // The echo was initially a valid own candidate,
                                // but A wins before the wrapper's readback.
                                activate(h, "win-a");
                                press(h, "Meta+G");
                            }
                            return;
                        }
                        active.set?.call(h.workspace, ref);
                    },
                });
                await h.flushAt(issuingIndex);
                const issued = lastDescribeReply(h);
                const request = issued["focusRequest"] as Record<string, unknown>;
                assert.equal(request["target"], "win-c");
                assert.ok(injected, "native inputs actually ran in the issuing setter");
                assert.equal(h.activeRef?.internalId, failProof ? "win-a" : "win-c");
                assert.deepEqual(h.focused, ["win-c"]);

                const first = await awaitDescribeFrom(h, issuingIndex + 1);
                const firstReport = reportAt(h, first);
                assert.equal(firstReport["focused"], subjects[0]);
                const firstEvents = [{ kind: "foreground", win: "win-b" }];
                if (failProof) {
                    firstEvents.push({ kind: "foreground", win: "win-c" });
                }
                assert.deepEqual(firstReport["focusChanges"], { after: issued["rev"], events: firstEvents });
                assert.equal(inlineCommandRecords(h, "toggle-float").length, 1,
                    "the later shortcut cannot file before the first cut incorporates");
                h.geometryWrites.length = 0;
                await h.flushAt(first);
                const firstReply = lastDescribeReply(h);
                assert.equal(BigInt(firstReply["rev"] as string), BigInt(issued["rev"] as string) + 1n);
                assert.equal(firstReply["focusRequest"] ?? null, null);
                assert.deepEqual(floatSubjects(h), subjects.slice(0, 1));
                assertFloats(firstReply, { "win-a": false, "win-b": pressBeforeOwn, "win-c": !pressBeforeOwn });
                if (subjects.length === 2) {
                    assert.deepEqual(h.geometryWrites, [], "later focus transition fences old apply but not ACK");
                    const second = await awaitDescribeFrom(h, first + 1);
                    const secondReport = reportAt(h, second);
                    assert.equal(secondReport["focused"], subjects[1]);
                    assert.deepEqual(secondReport["focusChanges"], {
                        after: firstReply["rev"],
                        events: failProof ? [{ kind: "foreground", win: "win-a" }] : [],
                    });
                    await h.flushAt(second);
                    const secondReply = lastDescribeReply(h);
                    assert.equal(BigInt(secondReply["rev"] as string), BigInt(firstReply["rev"] as string) + 1n);
                    assert.equal(secondReply["focusRequest"] ?? null, null);
                    assertFloats(secondReply, { "win-a": failProof, "win-b": pressBeforeOwn, "win-c": true });
                    assert.deepEqual(floatSubjects(h), subjects);
                }
                await h.settle();
                const settled = lastDescribeReply(h);
                assertFloats(settled, { "win-a": failProof, "win-b": pressBeforeOwn, "win-c": true });
                assert.deepEqual(floatSubjects(h), subjects);
                assert.equal(settled["focusRequest"] ?? null, null);
                assert.deepEqual(h.focused, ["win-c"], "no compensating focus setter");
                assert.equal(h.activeRef?.internalId, failProof ? "win-a" : "win-c");
                appliedMatchesReply(h, settled);
            } finally {
                await h.stop();
            }
        });
    }

    for (const scenario of ["within one cut", "across a flight", "nested in the focus getter"]) {
        const forcedFlight = scenario === "across a flight";
        const nested = scenario === "nested in the focus getter";
        it(`focus-left feeds float ${scenario} before native arrival`, async () => {
            const h = await makeHarness("win-a", ["win-a", "win-b"]);
            try {
                await discover(h);
                const initial = lastDescribeReply(h);
                const frames = replyFrames(initial);
                assert.ok(frames.get("win-b")!.x < frames.get("win-a")!.x);
                // Model a delayed native focus setter. Do not emit an
                // activation or mutate the foreground between the cuts.
                const active = Object.getOwnPropertyDescriptor(h.workspace, "activeWindow");
                assert.ok(active?.set);
                let reentered = false;
                Object.defineProperty(h.workspace, "activeWindow", {
                    ...active,
                    get() {
                        if (nested && !reentered) {
                            reentered = true;
                            press(h, "Meta+G");
                        }
                        return h.activeRef;
                    },
                    set(ref: FakeWindow) {
                        h.focused.push(ref.internalId);
                    },
                });
                press(h, "Meta+H");
                const focusFlight = await awaitDispatch(h);
                assert.equal(h.activeRef?.internalId, "win-a");
                if (nested) {
                    assert.ok(reentered, "the nested shortcut ran in the outer focus callback");
                } else if (forcedFlight) {
                    // Settle the focus capture first: the float press then
                    // owns a fresh immediate capture.
                    await h.flushAt(focusFlight);
                    press(h, "Meta+G");
                } else {
                    // Press while the focus capture flies: the float parks
                    // and releases into the next capture.
                    press(h, "Meta+G");
                }
                let predecessor = initial;
                if (!nested) {
                    if (!forcedFlight) {
                        await h.flushAt(focusFlight);
                    }
                    predecessor = lastDescribeReply(h);
                    assert.equal((predecessor["focusRequest"] as Record<string, unknown>)["target"], "win-b");
                    assertFloats(predecessor, { "win-a": false, "win-b": false });
                    assert.deepEqual(floatSubjects(h), []);
                    assert.equal(h.activeRef?.internalId, "win-a");
                }
                let floatFlight = await awaitDispatch(h);
                if (nested) {
                    assert.equal(floatFlight, focusFlight, "nested float rides the focus capture");
                } else {
                    assert.ok(floatFlight > focusFlight, "parked or fresh float owns its own capture");
                    // A settled focus can release an observation-only
                    // catchup before the parked float dispatches. Drain any
                    // such predecessor, then bind the assertions to the
                    // capture that actually carries the float command.
                    for (let round = 0; round < 3; round += 1) {
                        if (inlineCommandRecords(h, "toggle-float")
                            .some(({ index }) => index === floatFlight)) {
                            break;
                        }
                        await h.flushAt(floatFlight);
                        predecessor = lastDescribeReply(h);
                        h.runTimers();
                        const command = inlineCommandRecords(h, "toggle-float")
                            .find(({ index }) => index > focusFlight);
                        assert.ok(command, "the parked float dispatched after the catchup");
                        floatFlight = command.index;
                    }
                }
                const cut = reportAt(h, floatFlight);
                assert.equal(cut["focused"], "win-a");
                assert.deepEqual(cut["focusChanges"], { after: predecessor["rev"], events: [] });
                await h.flushAt(floatFlight);
                const drained = lastDescribeReply(h);
                assert.equal(BigInt(drained["rev"] as string), BigInt(predecessor["rev"] as string) + 1n);
                const floatCommands = inlineCommandRecords(h, "toggle-float");
                assert.equal(floatCommands.length, 1, "float is captured exactly once");
                const focusCommand = inlineCommandRecords(h, "focus-directional")[0]!;
                const floatCommand = floatCommands[0]!;
                assert.ok(
                    focusCommand.index < floatCommand.index ||
                    (focusCommand.index === floatCommand.index && focusCommand.position < floatCommand.position),
                    "focus causally precedes float in capture and position order",
                );
                assert.deepEqual(
                    inlineOutcomes(h).map(({ capture, position, outcome }) => [capture, position, outcome]),
                    nested
                        ? [[focusFlight, 0, "ready"], [focusFlight, 1, "ready"]]
                        : [[focusFlight, 0, "ready"], [floatFlight, 0, "ready"]],
                    "focus and float settle their positional results in order",
                );
                assert.deepEqual(floatSubjects(h), ["win-b"]);
                assertFloats(drained, { "win-a": false, "win-b": true });
                Object.defineProperty(h.workspace, "activeWindow", active);
                activate(h, "win-b");
                await h.settle();
                const settled = lastDescribeReply(h);
                assertFloats(settled, { "win-a": false, "win-b": true });
                appliedMatchesReply(h, settled);
            } finally {
                await h.stop();
            }
        });
    }

    it("executes two rapid float presses as one ordered inline batch, ending tiled", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"]);
        try {
            await discover(h);
            const initialFrames = replyFrames(lastDescribeReply(h));
            const frameABefore = initialFrames.get("win-a");
            const frameBBefore = initialFrames.get("win-b");
            assert.ok(frameABefore !== undefined && frameBBefore !== undefined);
            // Stage the rapid pair behind a normal commandless observation:
            // both float presses park, drain together, and the original
            // latest-only native outcome (zero intermediate geometry writes)
            // is preserved.
            h.fire("windowActivated");
            const commandless = await awaitDispatch(h);
            assert.equal(describeEnvelopeAt(h, commandless)["inlineCommands"], undefined,
                "the staged predecessor is a normal commandless observation");
            h.geometryWrites.length = 0;
            press(h, "Meta+G");
            press(h, "Meta+G");

            assert.ok(!h.logs.some((l) => l.includes("native-fenced")), "no busy fence on rapid float");
            assert.ok(!h.logs.some((l) => l.includes("command-busy")), "no command-busy refusal");
            assert.ok(!h.logs.some((l) => l.includes("shortcut-failed")), "no shortcut failure");

            const n0 = describeCount(h);
            assert.equal(n0, describeOrdinal(h, commandless) + 1, "both float presses stay parked behind the commandless flight");
            assert.equal(inlineCommandRecords(h, "toggle-float").length, 0,
                "neither rapid float reached the wire before the predecessor settles");
            await h.flushAt(commandless);
            assert.deepEqual(h.geometryWrites, [], "the commandless predecessor writes no geometry");
            const batchIndex = await awaitDescribeFrom(h, commandless + 1);
            assert.equal(describeCount(h), n0 + 1, "one capture drains both parked float presses");
            const payloads = inlineCommandRecords(h, "toggle-float");
            assert.equal(payloads.length, 2, "both rapid float presses reached the wire FIFO");
            assert.deepEqual(payloads.map(({ index, position }) => [index, position]),
                [[batchIndex, 0], [batchIndex, 1]], "both toggles share the disambiguation capture");
            for (const entry of payloads) {
                assert.deepEqual(entry.command["win"], { currentFocus: true },
                    "toggle-float carries explicit execution-time currentFocus marker");
                assert.equal(entry.command["rect"], null, "implicit toggle never carries a press-time frame");
            }
            const batchReply = JSON.parse(h.replies.get(await h.flushAt(batchIndex)) as string) as Record<string, unknown>;
            assert.notEqual(batchReply["outcome"], "rejected", "real Engine drains the float batch");
            appliedMatchesReply(h, batchReply);

            assert.deepEqual(
                inlineOutcomesAt(h, batchIndex).map(({ position, outcome, result }) => [position, outcome, result?.["win"]]),
                [[0, "ready", "win-a"], [1, "ready", "win-a"]],
                "both float presses settle their own positional result in order",
            );
            assert.deepEqual(
                inlineReadys(h).map((settled) => settled.result?.["op"]),
                ["toggle-float", "toggle-float"],
                "each settlement carries the core toggle result",
            );
            assert.deepEqual(floatSubjects(h), ["win-a", "win-a"]);

            // Final publication returns win-a to tiled: the pair is one
            // latest-only state and writes no intermediate float frame.
            const winRows = (batchReply["windows"] as Record<string, unknown>[]) ?? [];
            const rowA = winRows.find((r) => r["win"] === "win-a");
            assert.ok(rowA !== undefined && rowA["floating"] === false, "float then unfloat leaves win-a tiled");
            assert.deepEqual(frameOf(winById(h, "win-a")), frameABefore, "win-a ends at its tiled frame");
            assert.deepEqual(frameOf(winById(h, "win-b")), frameBBefore, "win-b ends at its tiled frame");
            assert.deepEqual(h.geometryWrites, [], "zero intermediate float/reflow geometry writes");
        } finally {
            await h.stop();
        }
    });

    it("queues two rapid float presses behind a commandless flight against execution-time currentFocus", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b", "win-c"]);
        try {
            await discover(h);
            const frames = replyFrames(lastDescribeReply(h));
            assert.ok(
                (frames.get("win-b")?.x ?? 0) < (frames.get("win-c")?.x ?? 0) &&
                (frames.get("win-c")?.x ?? 0) < (frames.get("win-a")?.x ?? 0),
                "engine settles positional row B,C,A",
            );

            // Dispatch a focus-left capture so core focus settles on win-c.
            h.handle.requestFocus("left");
            const focusFlightIndex = await awaitDispatch(h);
            const focusReply = JSON.parse(h.replies.get(await h.flushAt(focusFlightIndex)) as string) as Record<string, unknown>;
            assert.notEqual(focusReply["outcome"], "rejected");
            appliedMatchesReply(h, focusReply);
            assert.deepEqual(h.focused, ["win-c"], "focus flight settles on win-c");

            // Stage a normal commandless observation, then press Meta+G
            // twice while it is in-flight: both floats park and drain as one
            // capture against the settled execution-time focus.
            h.fire("windowActivated");
            const commandless = await awaitDispatch(h);
            assert.equal(describeEnvelopeAt(h, commandless)["inlineCommands"], undefined,
                "the staged predecessor is a normal commandless observation");
            h.geometryWrites.length = 0;
            h.handle.requestFloat();
            h.handle.requestFloat();

            assert.ok(!h.logs.some((l) => l.includes("native-fenced")), "no busy fence while capture in-flight");
            assert.ok(!h.logs.some((l) => l.includes("command-busy")), "no command-busy refusal");
            assert.ok(!h.logs.some((l) => l.includes("shortcut-failed")), "no shortcut failure");

            assert.equal(inlineCommandRecords(h, "toggle-float").length, 0,
                "both float presses stay parked behind the commandless flight");
            await h.flushAt(commandless);
            assert.deepEqual([...h.geometryWrites], [], "the commandless predecessor writes no geometry");
            const beforeBatch = new Map(h.wins.map((win) => [win.internalId, { ...frameOf(win) }]));
            const floatBatchIndex = await awaitDescribeFrom(h, commandless + 1);
            const floatPayloads = inlineCommandRecords(h, "toggle-float");
            assert.equal(floatPayloads.length, 2, "both float presses reached the follow-up batch");
            assert.deepEqual(floatPayloads.map(({ index, position }) => [index, position]),
                [[floatBatchIndex, 0], [floatBatchIndex, 1]], "both toggles share the disambiguation capture");
            for (const entry of floatPayloads) {
                assert.deepEqual(
                    entry.command["win"],
                    { currentFocus: true },
                    "in-flight float press carries explicit currentFocus marker",
                );
                assert.equal(entry.command["rect"], null, "implicit toggle never carries a press-time frame");
            }

            // One follow-up capture drains both parked float commands against execution-time currentFocus (win-c).
            const floatBatchReply = JSON.parse(h.replies.get(await h.flushAt(floatBatchIndex)) as string) as Record<string, unknown>;
            assert.notEqual(floatBatchReply["outcome"], "rejected", "real Engine drains the parked float batch");
            appliedMatchesReply(h, floatBatchReply);

            const outcomes = inlineOutcomes(h);
            assert.equal(outcomes.length, 3, "focus + both float presses settle FIFO");
            assert.deepEqual(
                outcomes.map(({ capture, position, outcome }) => [capture, position, outcome]),
                [[focusFlightIndex, 0, "ready"], [floatBatchIndex, 0, "ready"], [floatBatchIndex, 1, "ready"]],
            );
            assert.deepEqual(
                outcomes.slice(1).map((settled) => settled.result?.["op"]),
                ["toggle-float", "toggle-float"],
            );
            assert.deepEqual(
                outcomes.slice(1).map((settled) => settled.result?.["win"]),
                ["win-c", "win-c"],
                "both float commands resolve to execution-time currentFocus win-c, not press-time win-a",
            );

            const winRows = (floatBatchReply["windows"] as Record<string, unknown>[]) ?? [];
            const rowC = winRows.find((r) => r["win"] === "win-c");
            assert.ok(rowC !== undefined && rowC["floating"] === false, "float then unfloat leaves win-c tiled");
            // Only windows whose final frame differs receive a setter, and
            // each receives it once: no intermediate float-on/reflow frame.
            const written = h.geometryWrites.map((row) => row.slice(0, row.indexOf("@"))).sort();
            const changed = h.wins
                .filter((win) => JSON.stringify(frameOf(win)) !== JSON.stringify(beforeBatch.get(win.internalId)))
                .map((win) => win.internalId)
                .sort();
            assert.deepEqual(written, changed, "the float pair writes only each final changed frame");
        } finally {
            await h.stop();
        }
    });

    it("does not attach press-time frame of a floating moved window to a different execution-time subject", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b", "win-c"]);
        try {
            await discover(h);
            // Float win-a (right) and win-b (left) with distinct native frames.
            press(h, "Meta+G");
            await h.flush();
            h.runTimers();
            await h.settle();
            // Commit D's own moved frame first so the final plan/native
            // oracle does not compare an unrelated floating live drag
            // against D's older retained frame. T's move stays native only.
            winById(h, "win-a").frameGeometry = { x: 1400, y: 77, width: 333, height: 222 };
            for (let i = 0; i < 2; i += 1) {
                press(h, "Meta+G");
                await h.flush();
                await h.settle();
            }

            activate(h, "win-b");
            h.runTimers();
            await h.settle();
            press(h, "Meta+G");
            await h.flush();
            h.runTimers();
            await h.settle();

            activate(h, "win-a");
            h.runTimers();
            await h.settle();
            // Only the resolved subject may donate its still-uncommitted frame.
            winById(h, "win-b").frameGeometry = { x: 200, y: 100, width: 300, height: 200 };
            h.geometryWrites.length = 0;
            h.focused.length = 0;

            // Press focus-left and dispatch its capture (shifts execution-time focus from win-a to win-b).
            press(h, "Meta+H");
            const focusFlightIndex = await awaitDispatch(h);

            // Press float while focus-left is in-flight (press-time active is win-a at [1400, 77, 333, 222]).
            press(h, "Meta+G");
            const focusReply = JSON.parse(h.replies.get(await h.flushAt(focusFlightIndex)) as string) as Record<string, unknown>;
            assert.notEqual(focusReply["outcome"], "rejected");
            assert.deepEqual(h.focused, ["win-b"], "focus shifts from win-a to win-b");

            const floatFlightIndex = await awaitDispatch(h);
            const floatPayloads = inlineCommandRecords(h, "toggle-float");
            assert.equal(floatPayloads.length, 5);
            assert.deepEqual(
                floatPayloads[4]?.command["win"],
                { currentFocus: true },
            );
            assert.equal(
                floatPayloads[4]?.command["rect"],
                null,
                "press-time floating frame of win-a must not attach to execution-time subject win-b",
            );

            const cut = reportAt(h, floatFlightIndex);
            assert.equal(cut["focused"], "win-a");
            const rows = cut["windows"] as Array<Record<string, unknown>>;
            assert.deepEqual(rows.find((row) => row["win"] === "win-a")?.["rect"], [1400, 77, 333, 222]);
            assert.deepEqual(rows.find((row) => row["win"] === "win-b")?.["rect"], [200, 100, 300, 200]);
            const floatReply = JSON.parse(h.replies.get(await h.flushAt(floatFlightIndex)) as string) as Record<string, unknown>;
            assert.notEqual(floatReply["outcome"], "rejected");

            const settledBefore = inlineOutcomes(h);
            assert.equal(settledBefore.length, 6);
            const floatResult = settledBefore[5]?.result as Record<string, unknown>;
            assert.equal(floatResult["op"], "toggle-float");
            assert.equal(floatResult["win"], "win-b");
            assertFloats(floatReply, { "win-a": true, "win-b": false });
            await h.settle();
            press(h, "Meta+G");
            await h.flush();
            await h.settle();
            const settled = lastDescribeReply(h);
            assert.deepEqual(floatSubjects(h), ["win-a", "win-a", "win-a", "win-b", "win-b", "win-b"]);
            assertFloats(settled, { "win-a": true, "win-b": true });
            assert.deepEqual(frameOf(winById(h, "win-b")), { x: 200, y: 100, w: 300, h: 200 });
            assert.deepEqual(frameOf(winById(h, "win-a")), { x: 1400, y: 77, w: 333, h: 222 });
            appliedMatchesReply(h, settled);
        } finally {
            await h.stop();
        }
    });

    it("does not eagerly mutate a press-time floating-maximized window while a focus shift is in-flight", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"], {
            withNativePreimage: true,
            desktops: ["ws1", "ws2"],
            outputs: [
                { name: "out-left", geometry: { x: 0, y: 0, width: 1000, height: 800 }, manufacturer: "Acme", model: "Panel-L", serialNumber: "SN-LEFT-1" },
                { name: "out-right", geometry: { x: 1000, y: 0, width: 1000, height: 800 }, manufacturer: "Acme", model: "Panel-R", serialNumber: "SN-RIGHT-1" },
            ],
            currents: { "out-left": "ws1", "out-right": "ws2" },
            homes: { "win-a": "out-right", "win-b": "out-left" },
        });
        try {
            await discover(h);
            // Float and maximize win-a on out-right; win-b sits on out-left so
            // focus("left") genuinely crosses outputs from floating-maximized win-a.
            h.handle.requestFloat();
            await h.flushAt(await awaitDispatch(h));
            h.runTimers();
            await h.settle();

            h.handle.requestMaximize();
            const maxFlightIndex = await awaitDispatch(h);
            const maxReply = JSON.parse(h.replies.get(await h.flushAt(maxFlightIndex)) as string) as Record<string, unknown>;
            assert.notEqual(maxReply["outcome"], "rejected");
            h.runTimers();
            await h.settle();
            assert.equal(winById(h, "win-a").maximizeMode, 3, "precondition: win-a is floating-maximized before focus shift");
            h.nativeStateWrites.length = 0;
            h.focused.length = 0;

            h.handle.requestFocus("left");
            const focusFlightIndex = await awaitDispatch(h);

            // Press float while focus-left is in-flight: must park for win-b, never clear win-a's maximize!
            h.handle.requestFloat();
            assert.equal(winById(h, "win-a").maximizeMode, 3, "must not eagerly clear maximize on press-time win-a");
            assert.ok(
                !h.nativeStateWrites.some((w) => w.startsWith("win-a@setMaximize:")),
                "no eager native maximize-clear write on press-time win-a",
            );

            const focusReply = JSON.parse(h.replies.get(await h.flushAt(focusFlightIndex)) as string) as Record<string, unknown>;
            assert.notEqual(focusReply["outcome"], "rejected");
            assert.deepEqual(h.focused, ["win-b"]);

            const floatFlightIndex = await awaitDispatch(h);
            const floatReply = JSON.parse(h.replies.get(await h.flushAt(floatFlightIndex)) as string) as Record<string, unknown>;
            assert.notEqual(floatReply["outcome"], "rejected");

            const outcomes = inlineOutcomes(h);
            assert.equal(outcomes.length, 4);
            assert.equal(outcomes[3]?.result?.["win"], "win-b");
            assert.equal(winById(h, "win-a").maximizeMode, 3, "win-a maximize state stays untouched");
            assert.ok(
                !h.nativeStateWrites.some((w) => w.startsWith("win-a@setMaximize:")),
                "win-a receives no native maximize mutation across the flight",
            );
        } finally {
            await h.stop();
        }
    });

    it("queues start-floating double toggle retaining moved placement with zero intermediate tile writes", async () => {
        const h = await makeHarness("win-a", ["win-a", "win-b"]);
        try {
            await discover(h);
            h.handle.requestFloat();
            const startIndex = await h.flush();
            h.runTimers();
            await h.settle();

            // Move floating win-a natively, then clear geometryWrites.
            winById(h, "win-a").frameGeometry = { x: 111, y: 77, width: 333, height: 222 };
            h.geometryWrites.length = 0;

            // Stage the double toggle behind a normal commandless
            // observation so both presses drain as one batch. The unfloat
            // captures the moved floating rect; the repeat re-floats the
            // implicit tiled subject. Only the latest publication applies,
            // so the pair writes no intermediate geometry.
            h.fire("windowActivated");
            const commandless = await awaitDispatch(h);
            assert.equal(describeEnvelopeAt(h, commandless)["inlineCommands"], undefined,
                "the staged predecessor is a normal commandless observation");
            press(h, "Meta+G");
            press(h, "Meta+G");

            const n0 = describeCount(h);
            assert.equal(n0, describeOrdinal(h, commandless) + 1, "both toggles stay parked behind the commandless flight");
            assert.equal(inlineCommandRecords(h, "toggle-float").length, 1,
                "only setup reached the wire before the predecessor settles");
            await h.flushAt(commandless);
            const batchIndex = await awaitDescribeFrom(h, commandless + 1);
            assert.equal(describeCount(h), n0 + 1, "one capture drains the double toggle");
            const payloads = inlineCommandRecords(h, "toggle-float");
            assert.equal(payloads.length, 3, "setup plus both rapid toggles reached the wire");
            assert.deepEqual(
                payloads.slice(1).map(({ index, position, command }) => [index, position, command["rect"]]),
                [[batchIndex, 0, null], [batchIndex, 1, null]],
                "the moved frame belongs in the native cut, not either implicit toggle",
            );
            const cutWindows = reportAt(h, batchIndex)["windows"] as Array<Record<string, unknown>>;
            assert.deepEqual(cutWindows.find((row) => row["win"] === "win-a")?.["rect"],
                [111, 77, 333, 222], "the capture carries the still-floating moved frame");
            const batchReply = JSON.parse(h.replies.get(await h.flushAt(batchIndex)) as string) as Record<string, unknown>;
            assert.notEqual(batchReply["outcome"], "rejected");
            appliedMatchesReply(h, batchReply);

            const outcomes = inlineOutcomes(h);
            assert.equal(outcomes.length, 3);
            assert.deepEqual(floatSubjects(h), ["win-a", "win-a", "win-a"]);
            assert.deepEqual(
                outcomes.map(({ capture, position, outcome }) => [capture, position, outcome]),
                [[startIndex, 0, "ready"], [batchIndex, 0, "ready"], [batchIndex, 1, "ready"]],
            );
            const winRows = (batchReply["windows"] as Record<string, unknown>[]) ?? [];
            const rowA = winRows.find((r) => r["win"] === "win-a");
            assert.ok(rowA !== undefined && rowA["floating"] === true, "double toggle from floating leaves win-a floating");
            assert.deepEqual(rowA["frame"], [111, 77, 333, 222], "retained moved placement survives double toggle");
            assert.deepEqual(h.geometryWrites, [], "the double toggle writes no intermediate geometry");
        } finally {
            await h.stop();
        }
    });
});
