// Drag-dispatch expedite (KWin gesture lane): native gesture motion
// that needs a new preview and terminal release/cancel must dispatch
// at 0 ms instead of riding the ordinary 120 ms native-event debounce,
// coalesced to the latest pointer state with at most one capture in
// flight. A release arriving during a flight is owed and dispatches
// the moment the flight completes (no trailing debounce), never lost
// and never reordered behind older motion. The ordinary debounce for
// non-gesture native events is unchanged (see the hover and
// effect-facts suites).
//
// Fail-before status (verified against the pre-change source): the
// motion, release, preemption, in-flight-release, burst, cancel,
// closed-mid-drag and figures legs fail there because the gesture
// lane armed the plain 120 ms debounce; the guard legs (stop
// mid-drag, no-drag, fullscreen motion) already passed there.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { WAIT_HOST_DEADLINE_MS, WORLD_DEBOUNCE_MS, WORLD_TIMEOUT_MS } from "../src/world-entry";
import {
    describeCount, discover, inlineCommandsAt, makeHarness, winById,
    type Harness, type Timer,
} from "./world-producer-harness";

function gestureJson(over: Record<string, unknown>): string {
    return JSON.stringify({
        v: 1, instance: "gesture-1", serial: "1", revision: "1",
        phase: "started", win: "win-a", kind: "move",
        startRect: [0, 0, 200, 200], startCursor: [10, 10], cursor: [20, 20],
        modalMove: 1, changed: 1, superseded: 0, available: 1, ...over,
    });
}

function idleJson(revision: string): string {
    return JSON.stringify({
        v: 1, instance: "gesture-1", serial: "0", revision,
        phase: "idle", win: "", kind: "",
        startRect: null, startCursor: null, cursor: null,
        modalMove: 0, changed: 1, superseded: 0, available: 1,
    });
}

// Delivers native gesture snapshots through the recorded held-waiter
// callbacks, exactly like the effect answering WaitGesture per change.
function makeGestureDriver(h: Harness): {
    deliver: (over: Record<string, unknown>) => void;
    answerAckIdle: () => boolean;
} {
    let revision = 0;
    const used = new Set<(reply: unknown) => void>();
    const take = (method: string) => {
        const call = [...h.gestureCalls].reverse()
            .find((c) => c.method === method && !used.has(c.callback));
        assert.ok(call !== undefined, `expected a pending ${method} call`);
        used.add(call.callback);
        return call;
    };
    return {
        deliver: (over: Record<string, unknown>): void => {
            revision += 1;
            take("WaitGesture").callback(gestureJson({ revision: String(revision), ...over }));
        },
        answerAckIdle: (): boolean => {
            const call = [...h.gestureCalls].reverse()
                .find((c) => c.method === "AckGesture" && !used.has(c.callback));
            if (call === undefined) {
                return false;
            }
            used.add(call.callback);
            revision += 1;
            call.callback(idleJson(String(revision)));
            return true;
        },
    };
}

// Answers one captured DescribeWorld through the real broker without
// pumping any production timer, so timer-delay assertions afterwards
// observe exactly what the reply tail armed.
async function answerCapture(h: Harness, index: number): Promise<void> {
    const call = h.calls[index];
    assert.ok(call !== undefined && call.method === "DescribeWorld" && !h.answered.has(index),
        `capture ${index} expected unanswered DescribeWorld`);
    const reply = await h.bridge.send("DescribeWorld", call.payload);
    h.answered.add(index);
    h.replies.set(index, reply);
    call.callback(reply);
}

function lastDescribeIndex(h: Harness): number {
    for (let i = h.calls.length - 1; i >= 0; i -= 1) {
        if (h.calls[i]?.method === "DescribeWorld") {
            return i;
        }
    }
    assert.fail("expected a DescribeWorld call");
    throw new Error("unreachable");
}

function reportAt(h: Harness, index: number): Record<string, unknown> {
    const parsed: unknown = JSON.parse(h.calls[index]?.payload as string);
    assert.ok(typeof parsed === "object" && parsed !== null && "report" in parsed, "envelope carries a report");
    const report: unknown = parsed.report;
    assert.ok(typeof report === "object" && report !== null, "report is an object");
    return report as Record<string, unknown>;
}

function gestureAt(h: Harness, index: number): Record<string, unknown> {
    const gesture = reportAt(h, index)["nativeGesture"];
    assert.ok(gesture !== null && typeof gesture === "object", "capture carries nativeGesture");
    return gesture as Record<string, unknown>;
}

function pendingDelays(h: Harness): number[] {
    return h.timers.filter((t) => !t.cancelled && !t.fired).map((t) => t.delayMs);
}

// Fires the most recently armed host-deadline timer (the gesture-wake
// retry's persisted cadence; older host timers sit earlier in the
// list) and pumps any 0 ms dispatch it arms.
function fireHostRetryTimer(h: Harness): void {
    let at = -1;
    for (let i = h.timers.length - 1; i >= 0; i -= 1) {
        const timer = h.timers[i] as Timer;
        if (!timer.cancelled && !timer.fired && timer.delayMs === WAIT_HOST_DEADLINE_MS) {
            at = i;
            break;
        }
    }
    assert.ok(at >= 0, "expected an armed host-deadline retry timer");
    h.fireNextTimer(WAIT_HOST_DEADLINE_MS, at);
    h.runTimers(0);
}

// Fires one gesture-wake ladder step. When the previous successful
// send left the 16 ms motion cooldown armed, the step's wake rides
// it (pure motion floor), so the cooldown expiry is fired next to
// complete the step's dispatch.
function fireRetryStep(h: Harness, delayMs: number): void {
    if (delayMs === WAIT_HOST_DEADLINE_MS) {
        fireHostRetryTimer(h);
    } else {
        // Fire the exact step timer most recently armed: the harness
        // otherwise picks the smallest due delay (a pending 16 ms
        // cooldown would win over a 120+ ms step).
        let at = -1;
        for (let i = h.timers.length - 1; i >= 0; i -= 1) {
            const timer = h.timers[i] as Timer;
            if (!timer.cancelled && !timer.fired && timer.delayMs === delayMs) {
                at = i;
                break;
            }
        }
        assert.ok(at >= 0, `expected an armed ${delayMs} ms retry timer`);
        h.fireNextTimer(delayMs, at);
        h.runTimers(0);
    }
    if (pendingDelays(h).includes(16)) {
        h.fireNextTimer(16, 0);
        h.runTimers(0);
    }
}

// Adds individually-valid windows whose long text fields (caption,
// windowRole, resourceClass, desktopFileName - each under the 4096
// byte observe bound) push the frozen envelope past the request cap,
// so sendCapture itself refuses oversize after a successful capture.
// Returns a restore function removing them.
function addOversizeWindows(h: Harness): () => void {
    const template = winById(h, "win-a");
    const longText = "x".repeat(4000);
    const originalLength = h.wins.length;
    h.wins.push(...Array.from({ length: 300 }, (_, i) => ({
        ...template,
        internalId: `win-oversize-${i}`,
        caption: longText,
        windowRole: longText,
        resourceClass: longText,
        desktopFileName: longText,
    })));
    return (): void => {
        h.wins.length = originalLength;
    };
}

// Answers one captured DescribeWorld with a bound busy rejection naming
// the flight's own source/watermark/gen, exactly as the broker refuses
// a capture while it cannot admit work.
function answerBusyBound(h: Harness, index: number): void {
    const call = h.calls[index];
    assert.ok(call !== undefined && call.method === "DescribeWorld" && !h.answered.has(index),
        `busy answer needs a held DescribeWorld at ${index}`);
    const body = JSON.parse(call.payload) as Record<string, unknown>;
    h.answered.add(index);
    call.callback(JSON.stringify({
        v: 4, outcome: "rejected", kind: "busy", message: "busy",
        gen: body["gen"], source: body["source"], nativeInvalid: body["nativeInvalid"],
        clock: "0", gestureAssoc: null, gestureSettledAssoc: null,
    }));
}

// Answers one captured DescribeWorld with a bound queue-full rejection
// naming the flight's own bindings, exactly as the broker refuses a
// capture admitted past its queue bound.
function answerQueueFullBound(h: Harness, index: number): void {
    const call = h.calls[index];
    assert.ok(call !== undefined && call.method === "DescribeWorld" && !h.answered.has(index),
        `queue-full answer needs a held DescribeWorld at ${index}`);
    const body = JSON.parse(call.payload) as Record<string, unknown>;
    h.answered.add(index);
    call.callback(JSON.stringify({
        v: 4, outcome: "rejected", kind: "queue-full", message: "queue-full",
        gen: body["gen"], source: body["source"], nativeInvalid: body["nativeInvalid"],
        clock: "0", gestureAssoc: null, gestureSettledAssoc: null,
    }));
}

function fileFocusRight(h: Harness): void {
    // The producer harness keys shortcuts by sequence; focus-right is
    // registered as Meta+L (Meta+HJKL directional catalog).
    const cb = h.shortcuts.get("Meta+L");
    assert.ok(cb !== undefined, "focus-right shortcut registered");
    cb();
}

async function makeGestureHarness(opts?: {
    devSettingsJson?: string;
    fullscreenWin?: string;
    withWait?: boolean;
}): Promise<Harness> {
    const h = await makeHarness("win-a", ["win-a", "win-b"], {
        withGesture: true,
        ...(opts?.devSettingsJson !== undefined ? { devSettingsJson: opts.devSettingsJson } : {}),
        ...(opts?.withWait === true ? { withWait: true } : {}),
    });
    if (opts?.fullscreenWin !== undefined) {
        winById(h, opts.fullscreenWin).fullScreen = true;
    }
    await discover(h);
    await h.settle();
    assert.ok(h.gestureCalls.some((c) => c.method === "WaitGesture"), "gesture waiter armed after bind");
    return h;
}

describe("kwin drag dispatch expedite", () => {
    it("dispatches drag start and motion preview at 0 ms", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);

            driver.deliver({ phase: "started", cursor: [30, 30] });
            assert.ok(pendingDelays(h).includes(0), "started arms a 0 ms dispatch timer");
            h.runTimers(0);
            assert.equal(describeCount(h), base + 1, "started dispatches without the debounce");
            let gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "started");
            assert.deepEqual(gesture["cursor"], [30, 30]);
            await answerCapture(h, lastDescribeIndex(h));

            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2, "motion dispatches without the debounce");
            gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "updated");
            assert.deepEqual(gesture["cursor"], [60, 60]);
            await answerCapture(h, lastDescribeIndex(h));
        } finally {
            await h.stop();
        }
    });

    it("dispatches release at 0 ms", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            driver.deliver({ phase: "released", cursor: [150, 150] });
            assert.ok(pendingDelays(h).includes(0), "release arms a 0 ms dispatch timer");
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2, "release dispatches without the debounce");
            const gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "released");
            assert.deepEqual(gesture["cursor"], [150, 150]);
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(driver.answerAckIdle(), true, "settled terminal acks exactly once");
            await h.settle();
        } finally {
            await h.stop();
        }
    });

    it("release preempts an armed ordinary debounce and leaves no trailing capture", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            // Ordinary native invalidation arms the 120 ms debounce.
            h.fire("windowActivated");
            const ordinary = h.timers.find((t) => t.delayMs === WORLD_DEBOUNCE_MS && !t.cancelled && !t.fired);
            assert.ok(ordinary !== undefined, "ordinary debounce timer armed");
            assert.ok(!pendingDelays(h).includes(0), "ordinary path stays debounced");
            h.runTimers(0);
            assert.equal(describeCount(h), base + 1);

            driver.deliver({ phase: "released", cursor: [150, 150] });
            assert.ok(pendingDelays(h).includes(0), "release preempts the armed debounce at 0 ms");
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2, "release capture dispatched immediately");
            assert.equal(gestureAt(h, lastDescribeIndex(h))["phase"], "released");
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(ordinary.cancelled, true, "preempted ordinary timer is retired, never fires");

            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.ok(describeCount(h) <= base + 3,
                "at most the post-apply dirty follow-up may follow the release capture");
            driver.answerAckIdle();
            await h.settle();
        } finally {
            await h.stop();
        }
    });

    it("release during an in-flight capture dispatches at 0 ms after the reply, carrying the terminal", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            const flightIndex = lastDescribeIndex(h);
            assert.equal(describeCount(h), base + 1);

            // Motion and release land while the started capture flies:
            // still exactly one capture in flight, nothing dispatched.
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            driver.deliver({ phase: "updated", cursor: [90, 90] });
            driver.deliver({ phase: "released", cursor: [120, 120] });
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(describeCount(h), base + 1, "no second capture while one is in flight");

            await answerCapture(h, flightIndex);
            assert.ok(pendingDelays(h).includes(0),
                "owed release wake arms at 0 ms once the flight completes, with no trailing debounce");
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2, "release dispatches right after the in-flight reply");
            // The very next capture carries the terminal itself: the
            // release was never reordered behind the older motion.
            const gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "released");
            assert.deepEqual(gesture["cursor"], [120, 120]);
            await answerCapture(h, lastDescribeIndex(h));

            // The drop apply may dirty one ordinary follow-up capture;
            // the coalesced motion itself must never produce another.
            h.runTimers(WORLD_DEBOUNCE_MS);
            const afterFollowup = describeCount(h);
            assert.ok(afterFollowup <= base + 3, "at most one post-apply follow-up capture");
            if (afterFollowup > base + 2) {
                await answerCapture(h, lastDescribeIndex(h));
            }
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(describeCount(h), afterFollowup, "no extra trailing capture for the coalesced motion");
            driver.answerAckIdle();
            await h.settle();
        } finally {
            await h.stop();
        }
    });

    it("a burst of 60 motion events coalesces to one capture carrying the latest cursor", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            for (let i = 1; i <= 60; i += 1) {
                driver.deliver({
                    phase: i === 1 ? "started" : "updated",
                    cursor: [20 + i, 20],
                });
            }
            const dueSoon = pendingDelays(h).filter((d) => d <= WORLD_DEBOUNCE_MS);
            assert.deepEqual(dueSoon, [0], "the whole burst arms exactly one 0 ms timer");

            h.runTimers(0);
            assert.equal(describeCount(h), base + 1, "burst dispatches exactly one capture");
            assert.deepEqual(gestureAt(h, lastDescribeIndex(h))["cursor"], [80, 20],
                "the one capture carries the latest pointer state");
            await answerCapture(h, lastDescribeIndex(h));

            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(describeCount(h), base + 1, "no trailing capture after the burst capture");
        } finally {
            await h.stop();
        }
    });

    it("dispatches cancel at 0 ms", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            driver.deliver({ phase: "cancelled", cursor: [40, 40] });
            assert.ok(pendingDelays(h).includes(0), "cancel arms a 0 ms dispatch timer");
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2, "cancel dispatches without the debounce");
            assert.equal(gestureAt(h, lastDescribeIndex(h))["phase"], "cancelled");
            await answerCapture(h, lastDescribeIndex(h));
            driver.answerAckIdle();
            await h.settle();
        } finally {
            await h.stop();
        }
    });

    it("window closed mid-drag: the terminal still dispatches at 0 ms after the flight", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            const flightIndex = lastDescribeIndex(h);
            assert.equal(describeCount(h), base + 2);

            // The dragged window closes while its motion capture flies;
            // the effect then reports the drag cancelled.
            const at = h.wins.findIndex((w) => w.internalId === "win-a");
            assert.ok(at >= 0);
            const [closed] = h.wins.splice(at, 1);
            h.activeRef = winById(h, "win-b");
            h.fire("windowRemoved", closed);
            driver.deliver({ phase: "cancelled", cursor: [70, 70] });

            await answerCapture(h, flightIndex);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 3, "terminal capture dispatched at 0 ms after the flight");
            const index = lastDescribeIndex(h);
            assert.equal(gestureAt(h, index)["phase"], "cancelled");
            const windows = reportAt(h, index)["windows"] as Array<Record<string, unknown>>;
            assert.ok(!windows.some((w) => w["win"] === "win-a"), "closed window absent from the terminal capture");
            await answerCapture(h, index);
        } finally {
            await h.stop();
        }
    });

    it("stop mid-drag drops the owed wake (guard: already correct before)", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.handle.stop();
            h.runTimers(0);
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(describeCount(h), base, "no capture after stop");
            // A late waiter reply after stop is inert too.
            driver.deliver({ phase: "updated", cursor: [99, 99] });
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(describeCount(h), base, "late gesture reply after stop dispatches nothing");
        } finally {
            await h.stop();
        }
    });

    it("no drag active: unchanged snapshots and bare cursor motion dispatch nothing (guard)", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "updated", changed: 0, cursor: [10, 10] });
            h.runTimers(0);
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(describeCount(h), base, "changed:0 snapshot dispatches nothing");
            h.fire("cursorPosChanged");
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(describeCount(h), base, "cursor motion without hover enabled dispatches nothing");
        } finally {
            await h.stop();
        }
    });

    it("pointer motion during fullscreen dispatches nothing (guard: hover lane already parks)", async () => {
        const h = await makeHarness("win-b", ["win-a", "win-b"], {
            withGesture: true,
            scopeClass: "OmniTilerTestWindow",
            devSettingsJson: JSON.stringify({ focusFollowsCursor: true }),
        });
        try {
            winById(h, "win-b").fullScreen = true;
            await discover(h);
            await h.settle();
            assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 0,
                "cursor motion subscription parked while the foreground is fullscreen");
            const base = describeCount(h);
            h.fire("cursorPosChanged");
            h.runTimers(0);
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(describeCount(h), base, "fullscreen pointer motion causes no capture");
        } finally {
            await h.stop();
        }
    });
});

// Offline figures: the same scripted drag (60 motion events over 1 s,
// then release) under a virtual clock. Fast scenario answers every
// capture the tick it dispatches; the slow scenario holds the first
// capture in flight across all motions and the release, answering it
// at t=1400 ms. Figures print via console.log for the before/after
// comparison; assertions pin the expedited behaviour.
describe("kwin drag dispatch figures (scripted 60-motion drag)", () => {
    interface VirtualClock {
        fireDue: (now: number) => void;
        sync: (now: number) => void;
        // Virtual due time of the timer whose fire dispatched the capture
        // recorded at this calls index (NaN when unattributed).
        dispatchDueOf: (callIndex: number) => number;
    }

    function makeVirtualClock(h: Harness): VirtualClock {
        const due = new Map<Timer, number>();
        const dispatchDue = new Map<number, number>();
        const sync = (now: number): void => {
            for (const t of h.timers) {
                if (!due.has(t)) {
                    due.set(t, now + t.delayMs);
                }
            }
        };
        const fireDue = (now: number): void => {
            sync(now);
            for (;;) {
                let best: Timer | undefined;
                let bestDue = Number.POSITIVE_INFINITY;
                for (const t of h.timers) {
                    if (t.cancelled || t.fired) {
                        continue;
                    }
                    const d = due.get(t) ?? now;
                    if (d <= now && d < bestDue) {
                        best = t;
                        bestDue = d;
                    }
                }
                if (best === undefined) {
                    return;
                }
                best.fired = true;
                h.timers.splice(h.timers.indexOf(best), 1);
                due.delete(best);
                const beforeCalls = h.calls.length;
                best.callback();
                for (let at = beforeCalls; at < h.calls.length; at += 1) {
                    if (h.calls[at]?.method === "DescribeWorld" && !dispatchDue.has(at)) {
                        dispatchDue.set(at, bestDue);
                    }
                }
                sync(now);
            }
        };
        return { fireDue, sync, dispatchDueOf: (callIndex: number): number => dispatchDue.get(callIndex) ?? Number.NaN };
    }

    async function answerUnanswered(h: Harness): Promise<void> {
        for (;;) {
            const index = h.calls.findIndex(
                (c, at) => c.method === "DescribeWorld" && !h.answered.has(at),
            );
            if (index < 0) {
                return;
            }
            await answerCapture(h, index);
        }
    }

    interface ScriptedDragFigures {
        captures: number;
        motionCaptures: number;
        maxMotionLatencyMs: number;
        releaseDelayMs: number;
        postReplyReleaseDelayMs: number;
    }

    async function pumpAt(h: Harness, clock: VirtualClock, now: number, answer: boolean): Promise<void> {
        for (let round = 0; round < 24; round += 1) {
            clock.fireDue(now);
            if (!answer) {
                return;
            }
            const before = describeCount(h);
            await answerUnanswered(h);
            clock.fireDue(now);
            if (describeCount(h) === before) {
                return;
            }
        }
        assert.fail("virtual pump did not converge at one instant");
    }

    async function runScriptedDrag(h: Harness, slow: boolean, motions = 60): Promise<ScriptedDragFigures> {
        const driver = makeGestureDriver(h);
        const clock = makeVirtualClock(h);
        const base = describeCount(h);
        const baseCallIndex = h.calls.length;
        const spacingMs = motions === 60 ? 1000 / 59 : 1;
        const motionAt = (i: number): number => i * spacingMs;
        const releaseAtMs = motions === 60 ? 1010 : motions + 10;
        const replyAtMs = 1400;

        // Fire everything due at or before this motion's instant first
        // (a queued dispatch freezes the previous motion, exactly like
        // the host), then deliver the motion itself.
        for (let i = 0; i < motions; i += 1) {
            await pumpAt(h, clock, motionAt(i), !slow);
            driver.deliver({
                phase: i === 0 ? "started" : "updated",
                cursor: [20 + i * 2, 100],
            });
            clock.sync(motionAt(i));
            // The host fires the 0 ms dispatch at this same instant;
            // pumping here keeps the motion cooldown's due time (armed
            // at that send) honest against the next motion's instant.
            await pumpAt(h, clock, motionAt(i), !slow);
        }
        await pumpAt(h, clock, releaseAtMs, !slow);
        driver.deliver({ phase: "released", cursor: [200, 100] });
        clock.sync(releaseAtMs);
        if (slow) {
            await pumpAt(h, clock, releaseAtMs, false);
            await pumpAt(h, clock, replyAtMs, false);
            const firstFlight = h.calls.findIndex(
                (c, at) => at >= baseCallIndex && c.method === "DescribeWorld" && !h.answered.has(at),
            );
            assert.ok(firstFlight >= 0, "slow scenario holds the first capture in flight");
            await answerCapture(h, firstFlight);
            await pumpAt(h, clock, replyAtMs, true);
        } else {
            await pumpAt(h, clock, releaseAtMs, true);
        }

        // Advance to quiescence: everything still armed is due by 3000.
        for (let step = 0; step < 40; step += 1) {
            const before = describeCount(h);
            await pumpAt(h, clock, 3000, true);
            if (describeCount(h) === before) {
                break;
            }
        }

        // Per-motion preview latency: from a motion's instant until the
        // first capture dispatched at/after it carrying that motion or
        // a later one. Release latency likewise from the release.
        const captures: Array<{ due: number; carried: number; released: boolean }> = [];
        let releaseDueMs = -1;
        for (let at = baseCallIndex; at < h.calls.length; at += 1) {
            if (h.calls[at]?.method !== "DescribeWorld") {
                continue;
            }
            const due = clock.dispatchDueOf(at);
            assert.ok(Number.isFinite(due), `capture ${at} dispatch attributed to a timer due time`);
            const gesture = gestureAt(h, at);
            if (gesture["phase"] === "released") {
                // First terminal capture only: later captures still
                // carry the released snapshot until acked and are
                // post-apply follow-ups, not the release dispatch.
                if (releaseDueMs < 0) {
                    releaseDueMs = due;
                }
                // The terminal capture also covers every motion the
                // debounce coalesced past the last motion capture.
                captures.push({ due, carried: motions, released: true });
                continue;
            }
            const cursor: unknown = gesture["cursor"];
            if (Array.isArray(cursor) && typeof cursor[0] === "number") {
                // Cursor x = 20 + motion*2 by script construction.
                const carried = Math.round((cursor[0] - 20) / 2);
                if (carried >= 0 && carried < motions) {
                    captures.push({ due, carried, released: false });
                }
            }
        }
        assert.ok(releaseDueMs >= 0, "scripted drag produced a released capture");
        captures.sort((a, b) => a.due - b.due);
        let maxMotionLatencyMs = 0;
        for (let i = 0; i < motions; i += 1) {
            const covering = captures.find((c) => c.carried >= i);
            assert.ok(covering !== undefined, `motion ${i} eventually covered by a dispatched capture`);
            maxMotionLatencyMs = Math.max(maxMotionLatencyMs, covering.due - motionAt(i));
        }
        return {
            captures: describeCount(h) - base,
            motionCaptures: captures.filter((c) => !c.released).length,
            maxMotionLatencyMs,
            releaseDelayMs: releaseDueMs - releaseAtMs,
            postReplyReleaseDelayMs: slow ? releaseDueMs - replyAtMs : 0,
        };
    }

    it("prints before/after scheduling-delay and capture-count figures", { timeout: 180000 }, async (t) => {
        // Both scenarios run (and print) before any assertion, so a
        // pre-change tree reports the full before figures too.
        const fastHarness = await makeGestureHarness();
        let fast: ScriptedDragFigures;
        try {
            fast = await runScriptedDrag(fastHarness, false);
        } finally {
            await fastHarness.stop();
        }
        t.diagnostic(`drag-figures fast: captures=${fast.captures} maxMotionLatencyMs=${fast.maxMotionLatencyMs} releaseDelayMs=${fast.releaseDelayMs}`);

        const slowHarness = await makeGestureHarness();
        let slow: ScriptedDragFigures;
        try {
            slow = await runScriptedDrag(slowHarness, true);
        } finally {
            await slowHarness.stop();
        }
        t.diagnostic(`drag-figures slow: captures=${slow.captures} maxMotionLatencyMs=${slow.maxMotionLatencyMs} releaseDelayMs=${slow.releaseDelayMs} postReplyReleaseDelayMs=${slow.postReplyReleaseDelayMs}`);

        assert.equal(fast.maxMotionLatencyMs, 0, "every motion preview dispatches in its own tick");
        assert.equal(fast.releaseDelayMs, 0, "release dispatches in its own tick with no flight outstanding");
        assert.ok(fast.captures >= 60 && fast.captures <= 66,
            `fast scenario capture count bounded near one per motion: ${fast.captures}`);
        assert.equal(slow.postReplyReleaseDelayMs, 0,
            "release dispatches the tick its in-flight reply lands, no trailing debounce");
        assert.ok(slow.captures <= 6,
            `slow scenario coalesces the whole burst behind one flight: ${slow.captures}`);
    });

    it("1000 Hz motion stream respects the 16 ms floor and still lands the final position", { timeout: 180000 }, async (t) => {
        const h = await makeGestureHarness();
        let figures: ScriptedDragFigures;
        try {
            figures = await runScriptedDrag(h, false, 1000);
        } finally {
            await h.stop();
        }
        t.diagnostic(`drag-figures 1000hz: captures=${figures.captures} motionCaptures=${figures.motionCaptures} maxMotionLatencyMs=${figures.maxMotionLatencyMs} releaseDelayMs=${figures.releaseDelayMs}`);
        // 1000 motions at 1 ms spacing over 1 s: at a 16 ms floor the
        // motion captures land every 16 ms (~63), each motion is covered
        // within the floor, and the release still dispatches at 0 ms.
        // (RunScriptedDrag asserts every motion, including the final
        // position, is eventually carried by a dispatched capture.)
        assert.ok(figures.motionCaptures <= 66,
            `motion captures bounded near 1000/16: ${figures.motionCaptures}`);
        assert.ok(figures.maxMotionLatencyMs <= 17,
            `every motion covered within the floor plus one 1 ms step: ${figures.maxMotionLatencyMs}`);
        assert.equal(figures.releaseDelayMs, 0, "release dispatches in its own tick after the burst");
    });
});

// Independent-review regressions: the owed gesture wake must survive
// every failed-flight tail. A release is never stranded behind a
// dropped batch or a busy refusal, and an unspent wake never leaks
// into the ordinary native-event lane.
describe("kwin drag dispatch expedite review regressions", () => {
    it("D1: release during a command flight re-drives at 0 ms when busy retries exhaust and the batch drops", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            fileFocusRight(h);
            h.runTimers(WORLD_DEBOUNCE_MS);
            const first = lastDescribeIndex(h);
            assert.equal(describeCount(h), base + 1, "command flight dispatched");
            assert.ok(inlineCommandsAt(h, first).length > 0, "command flight carries the inline batch");

            // The whole drag lands while the command flight owns the wire.
            driver.deliver({ phase: "started", cursor: [30, 30] });
            driver.deliver({ phase: "released", cursor: [150, 150] });
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(describeCount(h), base + 1, "no parallel capture while the command flight flies");

            // Bound busy: definitive retry #1, retry #2, then exhaustion
            // drops the batch with the queue empty.
            answerBusyBound(h, first);
            h.runTimers(0);
            const second = lastDescribeIndex(h);
            assert.ok(second > first, "first definitive retry re-sends the batch");
            answerBusyBound(h, second);
            h.runTimers(0);
            const third = lastDescribeIndex(h);
            assert.ok(third > second, "second definitive retry re-sends the batch");
            answerBusyBound(h, third);

            assert.ok(pendingDelays(h).includes(0),
                "owed release re-drives at 0 ms when the batch drops, with no unrelated event");
            h.runTimers(0);
            assert.equal(describeCount(h), base + 4, "release capture dispatched right after the drop");
            const gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "released");
            assert.deepEqual(gesture["cursor"], [150, 150]);
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(driver.answerAckIdle(), true, "terminal acks after the re-driven capture");
        } finally {
            await h.stop();
        }
    });

    it("D2: commandless release capture answered bound busy retries the identical envelope on the bounded cadence", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            driver.deliver({ phase: "released", cursor: [150, 150] });
            h.runTimers(0);
            const terminalIndex = lastDescribeIndex(h);
            assert.equal(describeCount(h), base + 2, "release capture dispatched commandless");
            const terminalPayload = h.calls[terminalIndex]?.payload;

            answerBusyBound(h, terminalIndex);
            // Fire due timers one at a time until the identical envelope
            // redelivers. A fresh capture dispatched by an unrelated
            // expedited lane meanwhile is answered busy as well: its
            // report was never admitted, and the oldest owned envelope
            // keeps governing exact-response recovery. Stopping at the
            // redelivery keeps its send timeout from settling it early.
            let redelivered = false;
            for (let step = 0; step < 16 && !redelivered; step += 1) {
                if (h.calls.some((c, at) => at > terminalIndex && c.method === "DescribeWorld" && c.payload === terminalPayload)) {
                    redelivered = true;
                    break;
                }
                const fresh = h.calls.findIndex((c, at) => at > terminalIndex && c.method === "DescribeWorld" && !h.answered.has(at));
                if (fresh >= 0) {
                    answerBusyBound(h, fresh);
                    continue;
                }
                if (!pendingDelays(h).some((d) => d <= WORLD_TIMEOUT_MS)) {
                    break;
                }
                h.fireNextTimer(WORLD_TIMEOUT_MS, 0);
                h.runTimers(0);
            }
            assert.ok(redelivered, "identical envelope redelivered without an unrelated event");
            assert.equal(h.calls[lastDescribeIndex(h)]?.payload, terminalPayload,
                "retry reuses the byte-identical terminal envelope");
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(driver.answerAckIdle(), true, "recovered terminal acks exactly once");
        } finally {
            await h.stop();
        }
    });

    it("D4: a null capture spends nothing and never expedites the next ordinary event", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            // The native inventory goes unreadable: the gesture wake
            // dispatches but capture() returns null.
            const originalWindowList = h.workspace["windowList"];
            h.workspace["windowList"] = (): never => {
                throw new Error("inventory gone");
            };
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            assert.equal(describeCount(h), base + 1, "null capture dispatches nothing");
            h.workspace["windowList"] = originalWindowList;

            h.fire("windowActivated");
            const delays = pendingDelays(h);
            assert.ok(delays.includes(WORLD_DEBOUNCE_MS) && !delays.includes(0),
                "ordinary event after a null capture stays on the 120 ms debounce");
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(describeCount(h), base + 2, "ordinary dispatch lands after the debounce");
            assert.deepEqual(gestureAt(h, lastDescribeIndex(h))["cursor"], [60, 60],
                "the unfrozen motion still rides that capture");
            await answerCapture(h, lastDescribeIndex(h));
        } finally {
            await h.stop();
        }
    });

    // D3 guard (the failure itself is construction-proven: no
    // production-plausible black-box leg discriminates it, because the
    // gesture waiter is disarmed while a terminal is pending and every
    // fresh capture freezes the latest snapshot anyway). The fix clears
    // the owed wake only when sendCapture actually transmits, so a
    // failed send after the freeze keeps the wake owed; this leg pins
    // the observable contract around that failure: the release stays
    // deliverable by the next capture and is never expedited on the
    // ordinary lane.
    it("D3 guard: oversize send failure after the freeze keeps the release deliverable on the ordinary lane", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            // Force the release freeze's send to fail oversize: the
            // frozen envelope exceeds the request bound, so no flight
            // starts and no capture reaches the broker.
            const screens = h.workspace["screens"] as Array<Record<string, unknown>>;
            const screen = screens[0] as Record<string, unknown>;
            const originalName = screen["name"];
            screen["name"] = "x".repeat(5_000_000);
            driver.deliver({ phase: "released", cursor: [150, 150] });
            h.runTimers(0);
            assert.equal(describeCount(h), base + 1, "oversize send fails without dispatching a capture");
            screen["name"] = originalName;

            h.fire("windowActivated");
            const delays = pendingDelays(h);
            assert.ok(delays.includes(WORLD_DEBOUNCE_MS) && !delays.includes(0),
                "ordinary event after the failed send stays on the 120 ms debounce");
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(describeCount(h), base + 2, "release rides the next ordinary capture");
            const gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "released");
            assert.deepEqual(gesture["cursor"], [150, 150]);
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(driver.answerAckIdle(), true, "terminal acks after the ordinary capture");
        } finally {
            await h.stop();
        }
    });

    // A broker WaitWorldWake follow-up owed at the same flight end as a
    // gesture release must not demote the shared capture to the ordinary
    // debounce: one fresh capture at 0 ms serves both lanes.
    it("release owed alongside a WaitWorldWake follow-up dispatches one shared capture at 0 ms", async () => {
        const h = await makeGestureHarness({ withWait: true });
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            const flightIndex = lastDescribeIndex(h);
            assert.equal(describeCount(h), base + 1, "started capture in flight");

            // While the started capture flies: the broker wake parks an
            // owed follow-up capture and the native release owes a
            // gesture wake. Neither dispatches in parallel.
            const waitCall = h.waits[h.waits.length - 1];
            assert.ok(waitCall !== undefined, "precondition: WaitWorldWake waiter armed");
            const waitBody = JSON.parse(waitCall.payload) as Record<string, unknown>;
            const waitsBefore = h.waits.length;
            waitCall.callback(JSON.stringify({
                v: 4, outcome: "wake", gen: waitBody["gen"],
                cursor: String(Number(waitBody["cursor"] ?? "0") + 1),
            }));
            assert.equal(h.waits.length, waitsBefore + 1,
                "wake reply accepted and waiter re-armed");
            driver.deliver({ phase: "released", cursor: [150, 150] });
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(describeCount(h), base + 1, "no parallel capture while the flight owns the wire");

            await answerCapture(h, flightIndex);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2,
                "one shared follow-up capture at 0 ms serves the release and the wake");
            assert.equal(gestureAt(h, lastDescribeIndex(h))["phase"], "released");
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(driver.answerAckIdle(), true, "terminal acks exactly once");
            await h.settle();
            assert.ok(describeCount(h) <= base + 3,
                "at most the post-apply dirty follow-up may follow; no duplicate capture for the second owed lane");
        } finally {
            await h.stop();
        }
    });

    // Motion floor: pure-motion captures start at least 16 ms apart.
    // A drag that stops moving inside the cooldown still gets its
    // final preview at expiry, carrying the latest cursor.
    it("motion floor coalesces inside the cooldown and never drops the final position", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            // First motion after the start dispatches at 0 ms and arms
            // the 16 ms cooldown at its send.
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            assert.ok(pendingDelays(h).includes(0), "first motion stays at 0 ms");
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2);
            await answerCapture(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(16), "motion send arms the 16 ms cooldown");

            // Further pure motion coalesces: no 0 ms arm, no capture.
            driver.deliver({ phase: "updated", cursor: [70, 70] });
            driver.deliver({ phase: "updated", cursor: [80, 80] });
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2, "pure motion inside the cooldown does not dispatch");

            // At expiry one capture carries the latest cursor.
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 3, "cooldown expiry dispatches the coalesced motion");
            const gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "updated");
            assert.deepEqual(gesture["cursor"], [80, 80], "final position carried, never dropped");
            await answerCapture(h, lastDescribeIndex(h));
        } finally {
            await h.stop();
        }
    });

    it("release inside the motion cooldown preempts at 0 ms and leaves no trailing motion capture", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(16), "cooldown armed after the motion send");

            driver.deliver({ phase: "updated", cursor: [70, 70] });
            driver.deliver({ phase: "released", cursor: [150, 150] });
            assert.ok(pendingDelays(h).includes(0), "release preempts the cooldown at 0 ms");
            assert.ok(!pendingDelays(h).includes(16), "cooldown timer retired by the release");
            h.runTimers(0);
            assert.equal(describeCount(h), base + 3, "release capture dispatched immediately");
            const gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "released");
            assert.deepEqual(gesture["cursor"], [150, 150],
                "release is never sent before the older coalesced motion settles behind it");
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(driver.answerAckIdle(), true, "terminal acks exactly once");
            const settled = describeCount(h);
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.ok(describeCount(h) <= settled + 1,
                "at most the post-apply dirty follow-up; no trailing motion capture");
        } finally {
            await h.stop();
        }
    });

    it("cancel inside the motion cooldown preempts at 0 ms and leaves no trailing motion capture", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            driver.deliver({ phase: "updated", cursor: [70, 70] });
            driver.deliver({ phase: "cancelled", cursor: [151, 151] });
            assert.ok(pendingDelays(h).includes(0), "cancel preempts the cooldown at 0 ms");
            h.runTimers(0);
            assert.equal(describeCount(h), base + 3, "cancel capture dispatched immediately");
            const gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "cancelled");
            assert.deepEqual(gesture["cursor"], [151, 151]);
            await answerCapture(h, lastDescribeIndex(h));
            driver.answerAckIdle();
            const settled = describeCount(h);
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.ok(describeCount(h) <= settled + 1,
                "at most the post-apply dirty follow-up; no trailing motion capture");
        } finally {
            await h.stop();
        }
    });

    it("motion owed at flight end respects the floor instead of dispatching at the reply", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            // First motion dispatches at 0 ms and its send arms the
            // cooldown; newer motion lands during its flight.
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            const flightIndex = lastDescribeIndex(h);
            assert.equal(describeCount(h), base + 2);
            driver.deliver({ phase: "updated", cursor: [70, 70] });
            driver.deliver({ phase: "updated", cursor: [80, 80] });

            await answerCapture(h, flightIndex);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2,
                "flight-end wakeFollowup defers pure motion to the cooldown");
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 3, "cooldown expiry dispatches the latest motion");
            assert.deepEqual(gestureAt(h, lastDescribeIndex(h))["cursor"], [80, 80]);
            await answerCapture(h, lastDescribeIndex(h));
        } finally {
            await h.stop();
        }
    });

    it("stop clears the motion cooldown timer", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(16), "cooldown armed after the motion send");
            driver.deliver({ phase: "updated", cursor: [70, 70] });

            h.handle.stop();
            assert.ok(!pendingDelays(h).includes(16), "stop retires the cooldown timer");
            const settled = describeCount(h);
            h.runTimers(16);
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(describeCount(h), settled, "no motion capture after stop");
        } finally {
            await h.stop();
        }
    });

    it("generation rotation clears the motion cooldown timer", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(16), "cooldown armed after the motion send");
            driver.deliver({ phase: "updated", cursor: [70, 70] });

            // An ordinary capture flies and is answered with a bound
            // generation mismatch: the entry rediscovers under a fresh
            // generation, which must retire the cooldown.
            h.fire("windowActivated");
            h.runTimers(WORLD_DEBOUNCE_MS);
            const flightIndex = lastDescribeIndex(h);
            const flightBody = JSON.parse(h.calls[flightIndex]?.payload as string) as Record<string, unknown>;
            h.answered.add(flightIndex);
            h.calls[flightIndex]?.callback(JSON.stringify({
                v: 4, outcome: "rejected", kind: "generation-mismatch", message: "stale",
                gen: flightBody["gen"], source: flightBody["source"],
                nativeInvalid: flightBody["nativeInvalid"], clock: "0",
                gestureAssoc: null, gestureSettledAssoc: null,
            }));
            await h.settle();
            assert.ok(!pendingDelays(h).includes(16), "rotation retires the cooldown timer");
            const settled = describeCount(h);
            h.runTimers(16);
            h.runTimers(0);
            assert.equal(describeCount(h), settled, "no stale motion capture after rotation");
            // Nothing after the mismatch carries the stale motion.
            for (let at = flightIndex + 1; at < h.calls.length; at += 1) {
                if (h.calls[at]?.method !== "DescribeWorld") {
                    continue;
                }
                const report = reportAt(h, at);
                const gesture = report["nativeGesture"] as Record<string, unknown> | null;
                if (gesture !== null && gesture["phase"] === "updated") {
                    assert.notDeepEqual(gesture["cursor"], [70, 70],
                        "stale coalesced motion never crosses the rotation");
                }
            }
            assert.ok(describeCount(h) >= base + 2, "pre-rotation captures dispatched as expected");
        } finally {
            await h.stop();
        }
    });
});

// Wake-gap regressions: an owed gesture wake must keep a live owner
// after a busy refusal, a local send failure just past the motion
// cooldown, and a queue-full drain whose own encode fails. In each
// leg the pointer then stops, so no later native event re-drives the
// wake; only the retry owner may dispatch the owed capture.
describe("kwin drag dispatch wake-gap regressions", () => {
    it("W1: busy-refused motion capture re-drives the final position after the cooldown, with no new native event", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            const flightIndex = lastDescribeIndex(h);
            assert.equal(describeCount(h), base + 2, "motion capture dispatched");

            // The busy reply lands after the 16 ms motion cooldown has
            // already expired (reply latency past the floor), and the
            // pointer then stops: no newer snapshot re-owes the wake.
            h.fireNextTimer(16, 0);
            answerBusyBound(h, flightIndex);

            // The owed wake must not expedite an ordinary native event.
            h.fire("windowActivated");
            const delays = pendingDelays(h);
            assert.ok(delays.includes(WORLD_DEBOUNCE_MS) && !delays.includes(0),
                "ordinary event after the busy refusal stays on the 120 ms debounce");

            h.runTimers(16);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 3,
                "busy-refused final motion re-drives without any new native gesture event");
            const gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "updated");
            assert.deepEqual(gesture["cursor"], [60, 60], "final position carried by the re-drive");
            await answerCapture(h, lastDescribeIndex(h));
        } finally {
            await h.stop();
        }
    });

    it("W2: send failure just after the motion cooldown re-drives the coalesced motion, with no new native event", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(16), "cooldown armed after the motion send");

            // Final motion coalesces inside the cooldown; at expiry its
            // dispatch timer fires and the local send fails oversize.
            driver.deliver({ phase: "updated", cursor: [80, 80] });
            const screens = h.workspace["screens"] as Array<Record<string, unknown>>;
            const screen = screens[0] as Record<string, unknown>;
            const originalName = screen["name"];
            screen["name"] = "x".repeat(5_000_000);
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2, "oversize send fails without dispatching a capture");
            screen["name"] = originalName;

            // The pointer has stopped. Only a retry owner may dispatch.
            h.runTimers(16);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 3,
                "failed motion send re-drives without any new native gesture event");
            const gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "updated");
            assert.deepEqual(gesture["cursor"], [80, 80], "coalesced final position carried by the re-drive");
            await answerCapture(h, lastDescribeIndex(h));
        } finally {
            await h.stop();
        }
    });

    it("W3: queue-full drain that fails to encode re-drives the release, with no new native event", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            fileFocusRight(h);
            h.runTimers(WORLD_DEBOUNCE_MS);
            const commandIndex = lastDescribeIndex(h);
            assert.equal(describeCount(h), base + 1, "command flight dispatched");
            assert.ok(inlineCommandsAt(h, commandIndex).length > 0, "command flight carries the inline batch");

            // The whole drag lands while the command flight owns the wire.
            driver.deliver({ phase: "started", cursor: [30, 30] });
            driver.deliver({ phase: "released", cursor: [150, 150] });

            // Bound queue-full refusal owes an inline-free drain, whose
            // own send then fails oversize (encode failure).
            answerQueueFullBound(h, commandIndex);
            assert.ok(pendingDelays(h).includes(0), "queue-full drain timer armed");
            const screens = h.workspace["screens"] as Array<Record<string, unknown>>;
            const screen = screens[0] as Record<string, unknown>;
            const originalName = screen["name"];
            screen["name"] = "x".repeat(5_000_000);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 1, "drain encode failure dispatches no capture");
            screen["name"] = originalName;

            // No later native change: only a retry owner may dispatch.
            h.runTimers(16);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2,
                "encode-failed drain re-drives the release without any new native change");
            const gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "released");
            assert.deepEqual(gesture["cursor"], [150, 150]);
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(driver.answerAckIdle(), true, "terminal acks after the re-driven drain capture");
            await h.settle();
        } finally {
            await h.stop();
        }
    });

    // Persistent busy broker: the motion retry ladder is 16, 16, 120,
    // 250, 500, 1000 ms, then 1 retry per host deadline (25 s) until
    // transmitted. Over the simulated 77,030 ms below that is exactly
    // 1 initial + 9 ladder retries = 10 motion captures.
    it("W1 persistent: permanently busy broker stays within the ladder retry bound", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2, "initial motion capture dispatched");
            let virtualMs = 0;
            // Reply lands past the cooldown: ladder retry 1 arms at 16 ms.
            h.fireNextTimer(16, 0);
            virtualMs += 16;
            answerBusyBound(h, lastDescribeIndex(h));
            h.fireNextTimer(16, 0);
            virtualMs += 16;
            h.runTimers(0);
            assert.equal(describeCount(h), base + 3, "ladder retry 1 dispatched at 16 ms");
            // Busy again inside the fresh cooldown: ladder retry 2 rides it.
            answerBusyBound(h, lastDescribeIndex(h));
            h.fireNextTimer(16, 0);
            virtualMs += 16;
            h.runTimers(0);
            assert.equal(describeCount(h), base + 4, "ladder retry 2 dispatched at the floor pace");
            // Busy again: ladder step 3 arms at 120 ms alongside the
            // floor cooldown (never cancelled); its expiry defers to
            // the armed retry for this same snapshot.
            answerBusyBound(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(120), "120 ms ladder step armed");
            assert.ok(pendingDelays(h).includes(16), "the 16 ms floor is never cancelled along the ladder");
            h.fireNextTimer(16, 0);
            virtualMs += 16;
            h.runTimers(0);
            assert.equal(describeCount(h), base + 4, "cooldown expiry does not preempt the armed ladder retry");

            h.fireNextTimer(120, 0);
            virtualMs += 120;
            h.runTimers(0);
            assert.equal(describeCount(h), base + 5, "ladder retry 3 dispatched at 120 ms");
            answerBusyBound(h, lastDescribeIndex(h));
            fireRetryStep(h, 250);
            virtualMs += 250 + 16;
            assert.equal(describeCount(h), base + 6, "ladder retry 4 dispatched at 250 ms");
            answerBusyBound(h, lastDescribeIndex(h));
            fireRetryStep(h, 500);
            virtualMs += 500 + 16;
            assert.equal(describeCount(h), base + 7, "ladder retry 5 dispatched at 500 ms");
            answerBusyBound(h, lastDescribeIndex(h));
            fireRetryStep(h, 1_000);
            virtualMs += 1_000 + 16;
            assert.equal(describeCount(h), base + 8, "ladder retry 6 dispatched at 1,000 ms");
            answerBusyBound(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(WAIT_HOST_DEADLINE_MS), "host-deadline step armed past the ladder");
            fireRetryStep(h, WAIT_HOST_DEADLINE_MS);
            virtualMs += WAIT_HOST_DEADLINE_MS + 16;
            assert.equal(describeCount(h), base + 9, "host retry 1 dispatched after one host deadline");
            answerBusyBound(h, lastDescribeIndex(h));
            fireRetryStep(h, WAIT_HOST_DEADLINE_MS);
            virtualMs += WAIT_HOST_DEADLINE_MS + 16;
            assert.equal(describeCount(h), base + 10, "host retry 2 dispatched after the second host deadline");
            answerBusyBound(h, lastDescribeIndex(h));
            fireRetryStep(h, WAIT_HOST_DEADLINE_MS);
            virtualMs += WAIT_HOST_DEADLINE_MS + 16;
            assert.equal(describeCount(h), base + 11, "host retry 3 dispatched after the third host deadline");

            // 77,030 ms simulated: exactly 1 initial + 9 retries.
            assert.ok(virtualMs >= 60_000, `virtual elapsed ${virtualMs} ms simulated`);
            assert.equal(describeCount(h) - base, 11,
                "motion attempts exactly 1 initial + 6 ladder + 3 host retries over 77,030 ms");

            // The owner persists: once the broker accepts, the final
            // position still lands with no new native event.
            await answerCapture(h, lastDescribeIndex(h));
            assert.deepEqual(gestureAt(h, lastDescribeIndex(h))["cursor"], [60, 60]);
        } finally {
            await h.stop();
        }
    });

    // Persistent encode failure on the fresh lane: same bound counted
    // in failed dispatch attempts (observe-invalid logs), with zero
    // captures reaching the broker while the failure persists.
    it("W2 persistent: permanently failing send stays within the ladder retry bound", async () => {
        const h = await makeGestureHarness();
        const screens = h.workspace["screens"] as Array<Record<string, unknown>>;
        const screen = screens[0] as Record<string, unknown>;
        const originalName = screen["name"];
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            driver.deliver({ phase: "updated", cursor: [80, 80] });
            const failures = (): number =>
                h.logs.filter((line) => line.includes("observe-invalid")).length;
            const logBase = failures();
            screen["name"] = "x".repeat(5_000_000);
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(failures() - logBase, 1, "initial failed send");
            // Ladder retries 1-9 at 16, 16, 120, 250, 500, 1000 ms,
            // then host-deadline steps: exactly one failed attempt per
            // step over 76,902 ms simulated.
            const ladder: readonly number[] = [16, 16, 120, 250, 500, 1_000,
                WAIT_HOST_DEADLINE_MS, WAIT_HOST_DEADLINE_MS, WAIT_HOST_DEADLINE_MS];
            let virtualMs = 16;
            ladder.forEach((delayMs, index) => {
                if (delayMs === WAIT_HOST_DEADLINE_MS) {
                    fireHostRetryTimer(h);
                } else {
                    h.fireNextTimer(delayMs, 0);
                    h.runTimers(0);
                }
                virtualMs += delayMs;
                assert.equal(failures() - logBase, index + 2, `ladder retry ${index + 1} fired at ${delayMs} ms`);
            });
            assert.ok(virtualMs >= 60_000, `virtual elapsed ${virtualMs} ms simulated`);
            assert.equal(failures() - logBase, 10,
                "1 initial + 9 ladder/host attempts over 76,902 ms simulated");
            assert.equal(describeCount(h), base + 2, "no capture reaches the broker while the send keeps failing");

            // The owner persists at the host cadence once the failure clears.
            screen["name"] = originalName;
            fireHostRetryTimer(h);
            assert.equal(describeCount(h), base + 3, "host retry dispatches once the send works again");
            assert.deepEqual(gestureAt(h, lastDescribeIndex(h))["cursor"], [80, 80]);
            await answerCapture(h, lastDescribeIndex(h));
        } finally {
            screen["name"] = originalName;
            await h.stop();
        }
    });

    // Persistent encode failure on the queue-full drain lane: same
    // bound, counted in failed drain attempts, and the held release
    // still lands when the failure clears.
    it("W3 persistent: permanently failing drain encode stays within the ladder retry bound", async () => {
        const h = await makeGestureHarness();
        const screens = h.workspace["screens"] as Array<Record<string, unknown>>;
        const screen = screens[0] as Record<string, unknown>;
        const originalName = screen["name"];
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            fileFocusRight(h);
            h.runTimers(WORLD_DEBOUNCE_MS);
            const commandIndex = lastDescribeIndex(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            driver.deliver({ phase: "released", cursor: [150, 150] });
            const failures = (): number =>
                h.logs.filter((line) => line.includes("observe-invalid")).length;
            const logBase = failures();
            answerQueueFullBound(h, commandIndex);
            screen["name"] = "x".repeat(5_000_000);
            h.runTimers(0);
            assert.equal(failures() - logBase, 1, "initial drain encode failure");
            const ladder: readonly number[] = [16, 16, 120, 250, 500, 1_000,
                WAIT_HOST_DEADLINE_MS, WAIT_HOST_DEADLINE_MS, WAIT_HOST_DEADLINE_MS];
            let virtualMs = 0;
            ladder.forEach((delayMs, index) => {
                if (delayMs === WAIT_HOST_DEADLINE_MS) {
                    fireHostRetryTimer(h);
                } else {
                    h.fireNextTimer(delayMs, 0);
                    h.runTimers(0);
                }
                virtualMs += delayMs;
                assert.equal(failures() - logBase, index + 2, `ladder retry ${index + 1} fired at ${delayMs} ms`);
            });
            assert.ok(virtualMs >= 60_000, `virtual elapsed ${virtualMs} ms simulated`);
            assert.equal(failures() - logBase, 10,
                "1 initial + 9 ladder/host attempts over 76,902 ms simulated");
            assert.equal(describeCount(h), base + 1, "no drain capture reaches the broker while the encode keeps failing");

            screen["name"] = originalName;
            fireHostRetryTimer(h);
            assert.equal(describeCount(h), base + 2, "host retry dispatches the held release once the encode works again");
            assert.equal(gestureAt(h, lastDescribeIndex(h))["phase"], "released");
            assert.deepEqual(gestureAt(h, lastDescribeIndex(h))["cursor"], [150, 150]);
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(driver.answerAckIdle(), true, "terminal acks after the recovered drain capture");
            await h.settle();
        } finally {
            screen["name"] = originalName;
            await h.stop();
        }
    });

    it("stop clears an armed gesture-wake retry timer", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            h.fireNextTimer(16, 0);
            answerBusyBound(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(16), "retry timer armed after the busy refusal");

            h.handle.stop();
            assert.ok(!pendingDelays(h).includes(16), "stop retires the retry timer");
            h.runTimers(16);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2, "no retry capture after stop");
        } finally {
            await h.stop();
        }
    });

    it("generation rotation clears the retry and never transmits the stale motion", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            h.fireNextTimer(16, 0);
            answerBusyBound(h, lastDescribeIndex(h));
            h.runTimers(16);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 3, "retry capture dispatched");
            const flightIndex = lastDescribeIndex(h);

            // The retry flight is answered with a bound generation
            // mismatch: rediscovery under a fresh generation must
            // retire the retry lane with the dead generation.
            const flightBody = JSON.parse(h.calls[flightIndex]?.payload as string) as Record<string, unknown>;
            h.answered.add(flightIndex);
            h.calls[flightIndex]?.callback(JSON.stringify({
                v: 4, outcome: "rejected", kind: "generation-mismatch", message: "stale",
                gen: flightBody["gen"], source: flightBody["source"],
                nativeInvalid: flightBody["nativeInvalid"], clock: "0",
                gestureAssoc: null, gestureSettledAssoc: null,
            }));
            await h.settle();
            assert.ok(!pendingDelays(h).includes(16), "rotation retires the retry timer");
            const settled = describeCount(h);
            h.runTimers(16);
            h.runTimers(0);
            assert.equal(describeCount(h), settled, "no stale retry capture after rotation");
            for (let at = flightIndex + 1; at < h.calls.length; at += 1) {
                if (h.calls[at]?.method !== "DescribeWorld") {
                    continue;
                }
                const gesture = reportAt(h, at)["nativeGesture"] as Record<string, unknown> | null;
                if (gesture !== null && gesture["phase"] === "updated") {
                    assert.notDeepEqual(gesture["cursor"], [60, 60],
                        "stale refused motion never crosses the rotation");
                }
            }
        } finally {
            await h.stop();
        }
    });

    it("release supersedes an armed motion retry: no stale motion capture follows", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            h.fireNextTimer(16, 0);
            answerBusyBound(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(16), "motion retry armed");

            driver.deliver({ phase: "released", cursor: [150, 150] });
            assert.ok(pendingDelays(h).includes(0), "release preempts at 0 ms");
            h.runTimers(0);
            assert.equal(describeCount(h), base + 3, "release capture dispatched, not the stale motion retry");
            assert.equal(gestureAt(h, lastDescribeIndex(h))["phase"], "released");
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(driver.answerAckIdle(), true, "terminal acks exactly once");
            await h.settle();
            const settled = describeCount(h);
            h.runTimers(16);
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(describeCount(h), settled, "retired motion retry never fires a stale capture");
        } finally {
            await h.stop();
        }
    });

    // Fullscreen no longer drops the owed wake at once: the finite
    // ladder (16, 16, 120, 250, 500, 1000 ms) still runs, then the
    // wake drops with no 25 s step and never resurrects.
    it("live fullscreen runs the finite ladder then drops the owed wake and stays silent", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            h.fireNextTimer(16, 0);
            answerBusyBound(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(16), "retry timer armed");

            winById(h, "win-b").fullScreen = true;
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 3, "ladder retry 1 dispatched while fullscreen");
            answerBusyBound(h, lastDescribeIndex(h));
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 4, "ladder retry 2 dispatched while fullscreen");
            answerBusyBound(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(120), "120 ms ladder step armed while fullscreen");
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 4, "cooldown expiry defers to the armed ladder retry");
            h.fireNextTimer(120, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 5, "ladder retry 3 dispatched at 120 ms while fullscreen");
            answerBusyBound(h, lastDescribeIndex(h));
            fireRetryStep(h, 250);
            assert.equal(describeCount(h), base + 6, "ladder retry 4 dispatched at 250 ms while fullscreen");
            answerBusyBound(h, lastDescribeIndex(h));
            fireRetryStep(h, 500);
            assert.equal(describeCount(h), base + 7, "ladder retry 5 dispatched at 500 ms while fullscreen");
            answerBusyBound(h, lastDescribeIndex(h));
            fireRetryStep(h, 1_000);
            assert.equal(describeCount(h), base + 8, "ladder retry 6 dispatched at 1,000 ms while fullscreen");
            answerBusyBound(h, lastDescribeIndex(h));
            for (const delayMs of [120, 250, 500, 1_000] as const) {
                assert.ok(!pendingDelays(h).includes(delayMs), `no ${delayMs} ms retry owner remains after the ladder ends`);
            }

            h.runTimers(1_000);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 8, "no 25 s step fires while fullscreen: the lane stays silent");
            winById(h, "win-b").fullScreen = false;
            h.runTimers(16);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 8, "dropped retry does not resurrect when fullscreen clears");
        } finally {
            await h.stop();
        }
    });

    // Review PB: a new snapshot identity must reprogram an armed
    // retry cadence. A release whose first dispatch fails locally
    // after motion retries already escalated along the ladder must
    // re-drive at the ladder's first 16 ms step, not inherit the
    // armed 120 ms timer.
    it("PB: release re-drive restarts the ladder inherited from motion retries", async () => {
        const h = await makeGestureHarness();
        const screens = h.workspace["screens"] as Array<Record<string, unknown>>;
        const screen = screens[0] as Record<string, unknown>;
        const originalName = screen["name"];
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            h.fireNextTimer(16, 0);
            answerBusyBound(h, lastDescribeIndex(h));
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            answerBusyBound(h, lastDescribeIndex(h));
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            answerBusyBound(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(120),
                "motion retries escalated to the 120 ms ladder step");

            // The release's own 0 ms dispatch fails locally once
            // (transient unreadable inventory), then the fault clears.
            screen["name"] = "x".repeat(5_000_000);
            driver.deliver({ phase: "released", cursor: [150, 150] });
            h.runTimers(0);
            assert.equal(describeCount(h), base + 4, "failed release dispatch reaches no capture");
            screen["name"] = originalName;

            h.runTimers(16);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 5,
                "release re-drives at the ladder restart under its own identity, not the inherited 120 ms timer");
            assert.equal(gestureAt(h, lastDescribeIndex(h))["phase"], "released");
            assert.deepEqual(gestureAt(h, lastDescribeIndex(h))["cursor"], [150, 150]);
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(driver.answerAckIdle(), true, "terminal acks after the reprogrammed re-drive");
        } finally {
            screen["name"] = originalName;
            await h.stop();
        }
    });

    // Review PA: along and past the ladder the motion cooldown must
    // keep flooring pure motion. A newer updated snapshot arriving
    // after ladder exhaustion (host step armed) dispatches at
    // cooldown expiry, never at 0 ms.
    it("PA: newer pure motion still respects the 16 ms floor after ladder exhaustion", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            h.fireNextTimer(16, 0);
            answerBusyBound(h, lastDescribeIndex(h));
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            answerBusyBound(h, lastDescribeIndex(h));
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            answerBusyBound(h, lastDescribeIndex(h));
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 4, "cooldown expiry defers to the armed 120 ms ladder step");
            h.fireNextTimer(120, 0);
            h.runTimers(0);
            answerBusyBound(h, lastDescribeIndex(h));
            fireRetryStep(h, 250);
            answerBusyBound(h, lastDescribeIndex(h));
            fireRetryStep(h, 500);
            answerBusyBound(h, lastDescribeIndex(h));
            fireRetryStep(h, 1_000);
            answerBusyBound(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(WAIT_HOST_DEADLINE_MS),
                "motion retries escalated past the ladder to the host step");

            driver.deliver({ phase: "updated", cursor: [70, 70] });
            assert.ok(!pendingDelays(h).includes(0),
                "newer pure motion does not dispatch at 0 ms under the floor");
            h.runTimers(0);
            assert.equal(describeCount(h), base + 8, "no capture before the floor expires");

            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 9, "newer motion dispatches at cooldown expiry");
            assert.deepEqual(gestureAt(h, lastDescribeIndex(h))["cursor"], [70, 70]);
            await answerCapture(h, lastDescribeIndex(h));
        } finally {
            await h.stop();
        }
    });

    // Review PD: motion frozen into a capture carrying an inline
    // batch is spent at send. When bound busy definitive retries
    // exhaust and drop the batch (commands never re-sent), the owed
    // gesture wake re-owes with a paced owner so the final preview
    // still re-drives commandless with the pointer stopped.
    it("PD: batch-carried motion re-drives commandless after definitive busy retries exhaust", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            // Filing dispatches synchronously, so deliver the motion
            // first: the batch capture freezes [60, 60]. requestFocus
            // files the unsealed lane (a sealed press never spends the
            // wake at send and would mask the strand).
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.handle.requestFocus("right");
            h.runTimers(0);
            const firstIndex = lastDescribeIndex(h);
            assert.equal(describeCount(h), base + 2, "batch motion capture dispatched");
            assert.ok(inlineCommandsAt(h, firstIndex).length > 0, "capture carries the inline batch");
            assert.deepEqual(gestureAt(h, firstIndex)["cursor"], [60, 60], "capture froze the motion");

            answerBusyBound(h, firstIndex);
            h.runTimers(0);
            const secondIndex = lastDescribeIndex(h);
            assert.ok(secondIndex > firstIndex, "first definitive retry re-sends the batch");
            answerBusyBound(h, secondIndex);
            h.runTimers(0);
            const thirdIndex = lastDescribeIndex(h);
            assert.ok(thirdIndex > secondIndex, "second definitive retry re-sends the batch");
            answerBusyBound(h, thirdIndex);

            // Batch dropped; pointer stopped. Only the re-owed wake's
            // paced owner may dispatch the final preview.
            h.runTimers(16);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 5,
                "exhausted batch motion re-drives without any new native event");
            const gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "updated");
            assert.deepEqual(gesture["cursor"], [60, 60]);
            assert.equal(inlineCommandsAt(h, lastDescribeIndex(h)).length, 0,
                "dropped commands are never re-sent by the re-drive");
            await answerCapture(h, lastDescribeIndex(h));
        } finally {
            await h.stop();
        }
    });

    it("PD persistent: busy after batch exhaustion stays within the ladder bound and never re-sends the dropped batch", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.handle.requestFocus("right");
            h.runTimers(0);
            const firstIndex = lastDescribeIndex(h);
            assert.ok(inlineCommandsAt(h, firstIndex).length > 0, "capture carries the inline batch");
            answerBusyBound(h, firstIndex);
            h.runTimers(0);
            answerBusyBound(h, lastDescribeIndex(h));
            h.runTimers(0);
            answerBusyBound(h, lastDescribeIndex(h));
            assert.equal(describeCount(h), base + 4, "1 started + 3 definitive batch attempts, batch dropped");

            // Post-drop commandless re-drives under persistent busy:
            // fast retry 1 rides the still-armed first cooldown.
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 5, "first post-drop re-drive dispatched");
            assert.equal(inlineCommandsAt(h, lastDescribeIndex(h)).length, 0, "dropped batch not re-sent");
            answerBusyBound(h, lastDescribeIndex(h));
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 6, "fast retry 2 dispatched at the floor pace");
            assert.equal(inlineCommandsAt(h, lastDescribeIndex(h)).length, 0, "dropped batch not re-sent");
            // Busy again: the 120 ms ladder step arms while the floor
            // cooldown stays; its expiry defers to the armed step.
            answerBusyBound(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(120), "120 ms ladder step armed");
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 6,
                "cooldown expiry defers to the armed ladder retry for the same snapshot");
            h.fireNextTimer(120, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 7,
                "1 started + 3 batch attempts + 3 post-drop attempts (2 floor-paced + 1 at 120 ms) over 168 ms simulated");
            assert.equal(inlineCommandsAt(h, lastDescribeIndex(h)).length, 0, "dropped batch not re-sent");
            assert.deepEqual(gestureAt(h, lastDescribeIndex(h))["cursor"], [60, 60]);
            await answerCapture(h, lastDescribeIndex(h));
        } finally {
            await h.stop();
        }
    });

    // Item 2: a terminal frozen into a command-batch capture is
    // spent at send with flight.gesture non-null, so the gesture
    // re-owe (gesture-only condition) and the terminal same-envelope
    // lane (clientCmd batch flights skip it) both miss it when
    // definitive busy retries exhaust. The ladder redrive must still
    // deliver the terminal exactly once, commandless.
    it("PD-terminal: batch-carried release re-drives commandless after definitive busy retries exhaust", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            driver.deliver({ phase: "released", cursor: [150, 150] });
            h.handle.requestFocus("right");
            h.runTimers(0);
            const firstIndex = lastDescribeIndex(h);
            assert.equal(describeCount(h), base + 2, "batch terminal capture dispatched");
            assert.ok(inlineCommandsAt(h, firstIndex).length > 0, "capture carries the inline batch");
            assert.equal(gestureAt(h, firstIndex)["phase"], "released", "capture froze the release");

            answerBusyBound(h, firstIndex);
            h.runTimers(0);
            answerBusyBound(h, lastDescribeIndex(h));
            h.runTimers(0);
            answerBusyBound(h, lastDescribeIndex(h));
            assert.equal(describeCount(h), base + 4, "1 started + 3 definitive batch attempts, batch dropped");

            h.runTimers(16);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 5,
                "exhausted batch release re-drives without any new native event");
            const gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "released");
            assert.deepEqual(gesture["cursor"], [150, 150]);
            assert.equal(inlineCommandsAt(h, lastDescribeIndex(h)).length, 0,
                "dropped commands are never re-sent by the re-drive");
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(driver.answerAckIdle(), true, "terminal acks exactly once after the re-drive");
            await h.settle();
            const settled = describeCount(h);
            h.runTimers(1000);
            h.runTimers(0);
            assert.equal(describeCount(h), settled, "release is never applied twice");
        } finally {
            await h.stop();
        }
    });

    it("PD-terminal: batch-carried cancel re-drives commandless after definitive busy retries exhaust", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            driver.deliver({ phase: "cancelled", cursor: [150, 150] });
            h.handle.requestFocus("right");
            h.runTimers(0);
            const firstIndex = lastDescribeIndex(h);
            assert.equal(describeCount(h), base + 2, "batch terminal capture dispatched");
            assert.ok(inlineCommandsAt(h, firstIndex).length > 0, "capture carries the inline batch");
            assert.equal(gestureAt(h, firstIndex)["phase"], "cancelled", "capture froze the cancel");

            answerBusyBound(h, firstIndex);
            h.runTimers(0);
            answerBusyBound(h, lastDescribeIndex(h));
            h.runTimers(0);
            answerBusyBound(h, lastDescribeIndex(h));
            assert.equal(describeCount(h), base + 4, "1 started + 3 definitive batch attempts, batch dropped");

            h.runTimers(16);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 5,
                "exhausted batch cancel re-drives without any new native event");
            const gesture = gestureAt(h, lastDescribeIndex(h));
            assert.equal(gesture["phase"], "cancelled");
            assert.deepEqual(gesture["cursor"], [150, 150]);
            assert.equal(inlineCommandsAt(h, lastDescribeIndex(h)).length, 0,
                "dropped commands are never re-sent by the re-drive");
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(driver.answerAckIdle(), true, "terminal acks exactly once after the re-drive");
            await h.settle();
            const settled = describeCount(h);
            h.runTimers(1000);
            h.runTimers(0);
            assert.equal(describeCount(h), settled, "cancel is never applied twice");
        } finally {
            await h.stop();
        }
    });

    // Real sendCapture-false on the fresh lane: the capture freezes
    // validly but the envelope exceeds the request cap, so the send
    // itself refuses. The settle retry bound is the delay ladder
    // (16, 16, 120, 250, ...), counted in oversize refusals.
    it("W2 real send: oversize fresh envelope re-drives the coalesced motion within the retry bound", async () => {
        const h = await makeGestureHarness();
        let restoreWindows: (() => void) | null = null;
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            driver.deliver({ phase: "updated", cursor: [80, 80] });
            const oversizeAttempts = (): number =>
                h.logs.filter((line) => line.includes("request-oversize")).length;
            const logBase = oversizeAttempts();
            restoreWindows = addOversizeWindows(h);
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2, "oversize send refuses without dispatching a capture");
            assert.equal(oversizeAttempts() - logBase, 1, "initial sendCapture oversize refusal");
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(oversizeAttempts() - logBase, 2, "ladder retry 1 at the floor pace");
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(oversizeAttempts() - logBase, 3, "ladder retry 2 at the floor pace");
            assert.ok(pendingDelays(h).includes(120), "120 ms ladder step armed");
            h.fireNextTimer(120, 0);
            h.runTimers(0);
            assert.equal(oversizeAttempts() - logBase, 4,
                "1 initial + ladder retries at 16, 16, 120 ms over 152 ms simulated");
            assert.equal(describeCount(h), base + 2, "no capture reaches the broker while the envelope stays oversize");

            restoreWindows();
            restoreWindows = null;
            h.fireNextTimer(250, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 3, "250 ms ladder retry dispatches once the envelope fits again");
            assert.deepEqual(gestureAt(h, lastDescribeIndex(h))["cursor"], [80, 80]);
            await answerCapture(h, lastDescribeIndex(h));
        } finally {
            restoreWindows?.();
            await h.stop();
        }
    });

    // Real sendCapture-false on the drain lane: the queue-full drain
    // capture freezes validly but refuses oversize, parking the drain
    // behind its watermark. The retry must unblock and re-drain, under
    // the same attempt bound, never stranding the held release.
    it("W3 real send: oversize drain envelope unblocks and re-drives the release within the retry bound", async () => {
        const h = await makeGestureHarness();
        let restoreWindows: (() => void) | null = null;
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            fileFocusRight(h);
            h.runTimers(WORLD_DEBOUNCE_MS);
            const commandIndex = lastDescribeIndex(h);
            assert.equal(describeCount(h), base + 1, "command flight dispatched");
            driver.deliver({ phase: "started", cursor: [30, 30] });
            driver.deliver({ phase: "released", cursor: [150, 150] });
            const oversizeAttempts = (): number =>
                h.logs.filter((line) => line.includes("request-oversize")).length;
            const logBase = oversizeAttempts();
            answerQueueFullBound(h, commandIndex);
            restoreWindows = addOversizeWindows(h);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 1, "oversize drain send refuses without dispatching a capture");
            assert.equal(oversizeAttempts() - logBase, 1, "initial drain sendCapture oversize refusal");
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(oversizeAttempts() - logBase, 2, "ladder retry 1 unblocks and re-drains at the floor pace");
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(oversizeAttempts() - logBase, 3, "ladder retry 2 unblocks and re-drains at the floor pace");
            assert.ok(pendingDelays(h).includes(120), "120 ms ladder step armed");
            h.fireNextTimer(120, 0);
            h.runTimers(0);
            assert.equal(oversizeAttempts() - logBase, 4,
                "1 initial + ladder retries at 16, 16, 120 ms over 152 ms simulated");
            assert.equal(describeCount(h), base + 1, "no drain capture reaches the broker while the envelope stays oversize");

            restoreWindows();
            restoreWindows = null;
            h.fireNextTimer(250, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2, "250 ms ladder retry dispatches the held release once the envelope fits again");
            assert.equal(gestureAt(h, lastDescribeIndex(h))["phase"], "released");
            assert.deepEqual(gestureAt(h, lastDescribeIndex(h))["cursor"], [150, 150]);
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(driver.answerAckIdle(), true, "terminal acks after the recovered drain capture");
            await h.settle();
        } finally {
            restoreWindows?.();
            await h.stop();
        }
    });

    // Broker clearing after ~100 ms: the ladder's 120 ms step (152 ms
    // cumulative) delivers the final motion position and a release
    // promptly, long before any host-deadline step.
    it("ladder: broker clearing after ~100 ms delivers the final motion position promptly", async () => {
        const h = await makeGestureHarness();
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));
            driver.deliver({ phase: "updated", cursor: [60, 60] });
            h.runTimers(0);
            h.fireNextTimer(16, 0);
            answerBusyBound(h, lastDescribeIndex(h));
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            answerBusyBound(h, lastDescribeIndex(h));
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            answerBusyBound(h, lastDescribeIndex(h));
            assert.ok(pendingDelays(h).includes(120), "120 ms ladder step armed");
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 4, "cooldown expiry defers to the 120 ms step");
            h.fireNextTimer(120, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 5,
                "120 ms step dispatches the final position once the broker accepts");
            assert.deepEqual(gestureAt(h, lastDescribeIndex(h))["cursor"], [60, 60]);
            await answerCapture(h, lastDescribeIndex(h));
        } finally {
            await h.stop();
        }
    });

    it("ladder: broker clearing after ~100 ms delivers the release promptly", async () => {
        const h = await makeGestureHarness();
        const screens = h.workspace["screens"] as Array<Record<string, unknown>>;
        const screen = screens[0] as Record<string, unknown>;
        const originalName = screen["name"];
        try {
            const driver = makeGestureDriver(h);
            const base = describeCount(h);
            driver.deliver({ phase: "started", cursor: [30, 30] });
            h.runTimers(0);
            await answerCapture(h, lastDescribeIndex(h));

            screen["name"] = "x".repeat(5_000_000);
            driver.deliver({ phase: "released", cursor: [150, 150] });
            h.runTimers(0);
            assert.equal(describeCount(h), base + 1, "failed release dispatch reaches no capture");
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            h.fireNextTimer(16, 0);
            h.runTimers(0);
            assert.ok(pendingDelays(h).includes(120), "120 ms ladder step armed");
            screen["name"] = originalName;
            h.fireNextTimer(120, 0);
            h.runTimers(0);
            assert.equal(describeCount(h), base + 2,
                "120 ms step dispatches the release once the broker accepts");
            assert.equal(gestureAt(h, lastDescribeIndex(h))["phase"], "released");
            assert.deepEqual(gestureAt(h, lastDescribeIndex(h))["cursor"], [150, 150]);
            await answerCapture(h, lastDescribeIndex(h));
            assert.equal(driver.answerAckIdle(), true, "terminal acks after the prompt ladder delivery");
        } finally {
            screen["name"] = originalName;
            await h.stop();
        }
    });
});
