import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { setImmediate } from "node:timers/promises";

import { WORLD_TIMEOUT_MS } from "../src/world-entry";
import {
    awaitDescribeFrom,
    describeCount,
    describeEnvelopeAt,
    discover,
    inlineCommandRecords,
    lastDescribeReply,
    makeHarness,
    winById,
    type CapturedCall,
    type Harness,
} from "./world-producer-harness";

type Body = Record<string, unknown>;
const D = "win-d";
const T = "win-t";
const EXTERNAL_WIN = "win-external";
const EXTERNAL_CLIENT = "external-panel";

function parse(raw: string): Body {
    return JSON.parse(raw) as Body;
}

function press(h: Harness): void {
    const shortcut = h.shortcuts.get("Meta+G");
    assert.ok(shortcut, "registered toggle-float shortcut");
    shortcut();
}

function activate(h: Harness, id: string): void {
    h.activeRef = winById(h, id);
    h.fire("windowActivated", h.activeRef);
}

function report(capture: Body): Body {
    return capture["report"] as Body;
}

function removeNative(h: Harness, id: string): void {
    const win = winById(h, id);
    h.fire("windowRemoved", win);
    h.wins.splice(h.wins.indexOf(win), 1);
}

function inlineCommands(capture: Body): Body[] | null {
    const raw = capture["inlineCommands"];
    return raw === undefined ? null : raw as Body[];
}

function replyAt(h: Harness, index: number): Body {
    const raw = h.replies.get(index);
    assert.ok(raw !== undefined, `answered capture ${index}`);
    return parse(raw);
}

function inlineResults(h: Harness, index: number): Body[] {
    const reply = replyAt(h, index);
    assert.equal(reply["ready"], true, `ready reply: ${JSON.stringify(reply)}`);
    const rows = reply["inlineResults"];
    assert.ok(Array.isArray(rows), `ready reply carries inlineResults: ${JSON.stringify(reply)}`);
    return rows as Body[];
}

function assertInlineSubjectsFromReply(reply: Body, expected: string[]): void {
    const rows = reply["inlineResults"] as Body[] | undefined;
    assert.ok(Array.isArray(rows), `ready reply carries inlineResults: ${JSON.stringify(reply)}`);
    assert.deepEqual(rows.map((outcome) => [
        (outcome["result"] as Body | null)?.["op"],
        (outcome["result"] as Body | null)?.["win"],
    ]), expected.map((win) => ["toggle-float", win]));
}

function assertInlineSubjects(h: Harness, index: number, expected: string[]): void {
    assertInlineSubjectsFromReply(replyAt(h, index), expected);
}

function assertFloats(reply: Body, expected: Record<string, boolean>): void {
    assert.equal(reply["ready"], true, `incorporated reply: ${JSON.stringify(reply)}`);
    const rows = reply["windows"] as Body[];
    for (const [win, floating] of Object.entries(expected)) {
        assert.equal(rows.find((row) => row["win"] === win)?.["floating"], floating, win);
    }
}

function deliverDescribe(h: Harness, index: number, raw: string): void {
    h.answered.add(index);
    h.replies.set(index, raw);
    h.calls[index]!.callback(raw);
}

function wake(h: Harness, gen: string): void {
    // The eval bridge has one fixed test sender and no Wait endpoint. Only
    // the held Wait completion is synthetic; discovery, captures and the
    // external queue lane all stay real.
    const wait = h.waits[h.waits.length - 1];
    assert.ok(wait, "producer armed its real Wait transport lane");
    const request = parse(wait.payload);
    assert.equal(request["gen"], gen, "the held Wait is correlated to the bound generation");
    const cursor = (BigInt(request["cursor"] as string) + 1n).toString();
    wait.callback(JSON.stringify({ v: 4, outcome: "wake", gen, cursor }));
    assert.equal(parse(h.waits[h.waits.length - 1]!.payload)["cursor"], cursor,
        "the producer accepted the correlated wake and rearmed");
}

async function until(h: Harness, predicate: () => boolean, message: string): Promise<void> {
    // Pump only due fake producer timers and bound the actual pipe wait by
    // wall time, not by the speed of the test runner's event loop.
    const deadline = performance.now() + 5_000;
    while (performance.now() < deadline) {
        if (predicate()) {
            return;
        }
        h.runTimers();
        await setImmediate();
    }
    assert.ok(predicate(), `${message}\n${h.logs.slice(-12).join("\n")}`);
}

function outstandingDescribe(h: Harness, from: number): number[] {
    return h.calls.flatMap((call, index) =>
        index >= from && call.method === "DescribeWorld" && !h.answered.has(index) ? [index] : []);
}

async function driveUntilFloating(h: Harness, from: number, win: string): Promise<void> {
    let cursor = from;
    for (let round = 0; round < 8; round += 1) {
        const index = await awaitDescribeFrom(h, cursor);
        await h.flushAt(index);
        const rows = (replyAt(h, index)["windows"] as Body[] | undefined) ?? [];
        if (rows.find((row) => row["win"] === win)?.["floating"] === true) {
            return;
        }
        cursor = index + 1;
        h.runTimers();
        await setImmediate();
    }
    assert.fail(`the entry never applied the later press to ${win}`);
}

async function fileExternal(
    h: Harness, gen: string, clientCmd: number, command: Body,
): Promise<Body> {
    return parse(await h.bridge.send("QueueWorldCommand", JSON.stringify({
        v: 4, gen, client: EXTERNAL_CLIENT, clientCmd: String(clientCmd), command,
    })));
}

async function take(h: Harness, gen: string, client: unknown, clientCmd: unknown): Promise<Body> {
    return parse(await h.bridge.send("TakeCommandResult", JSON.stringify({ v: 4, gen, client, clientCmd })));
}

// The eval seam has one fixed sender and no D-Bus auth. It still routes
// unknown methods through the production WorldService.error_body, so this
// is the genuine unbound bind_response shape (empty source, zero watermark)
// produced by the broker itself; only the kind is substituted for the
// authorization path the seam cannot reach.
async function realUnboundBody(h: Harness): Promise<Body> {
    const body = parse(await h.bridge.send("WaitWorldWake", "{}"));
    assert.equal(body["v"], 4);
    assert.equal(body["outcome"], "rejected");
    assert.equal(body["source"], "");
    assert.equal(body["nativeInvalid"], "0");
    assert.equal(typeof body["gen"], "string");
    assert.equal(typeof body["clock"], "string");
    return body;
}

// Manual subset of the harness discovery pump: bind the real handshake but
// leave the production settings reply unanswered. A registered press filed
// here is parked by the settings gate; the next real settings acceptance
// dispatches it as the first capture observation.
async function beginDiscoveryHandshake(h: Harness): Promise<{ gen: string; settingsIndex: number }> {
    const hsIndex = h.calls.findIndex((call) => call.method === "DiscoverWorld");
    assert.ok(hsIndex >= 0, "entry discovers on start");
    const hsPayload = (h.calls[hsIndex] as CapturedCall).payload;
    const hsReplyText = await h.bridge.send("DiscoverWorld", hsPayload);
    const hsReply = parse(hsReplyText);
    assert.equal(hsReply["type"], "handshake-reply", "engine answers the handshake");
    assert.equal(hsReply["ready"], false, "accepted handshake carries ready:false");
    const gen = hsReply["gen"] as string;
    assert.notEqual(gen, "", "handshake mints the serving generation");
    (h.calls[hsIndex] as CapturedCall).callback(hsReplyText);

    const settingsIndex = h.calls.findIndex((call, at) =>
        at > hsIndex && call.method === "DiscoverWorld");
    assert.ok(settingsIndex >= 0, "revisioned settings follow the handshake");
    const settingsBody = parse((h.calls[settingsIndex] as CapturedCall).payload);
    assert.equal(settingsBody["type"], "settings");
    assert.equal(settingsBody["gen"], gen);
    assert.equal(settingsBody["rev"], "1", "first settings snapshot carries rev 1");
    return { gen, settingsIndex };
}

async function acceptDiscoverySettings(h: Harness, index: number, gen: string): Promise<void> {
    const payload = (h.calls[index] as CapturedCall).payload;
    const replyText = await h.bridge.send("DiscoverWorld", payload);
    const reply = parse(replyText);
    assert.equal(reply["type"], "settings-reply", "engine answers settings");
    assert.equal(reply["status"], "accepted", `settings accepted, got ${replyText.slice(0, 300)}`);
    assert.equal(reply["gen"], gen);
    h.replies.set(index, replyText);
    (h.calls[index] as CapturedCall).callback(replyText);
}

describe("sealed shortcut delivery through the real broker", () => {
    it("refuses an oversized cut before dispatch without losing the next coherent press", async () => {
        const h = await makeHarness(D, [D, T]);
        try {
            await discover(h);
            const from = h.calls.length;
            const original = h.wins.length;
            const model = winById(h, T);
            // The host roster still fits the native 10,000-row lane. Its
            // factual report, however, cannot fit the 4 MiB wire envelope.
            for (let i = original; i < 10_000; i += 1) {
                h.wins.push({ ...model, internalId: `saturation-${i}-${"x".repeat(96)}` });
            }
            press(h);
            assert.equal(outstandingDescribe(h, from).length, 0,
                "an invalid-sized cut must not dispatch an inline request");
            assert.ok(h.logs.some((row) => row.includes("reason=unproven-shortcut-cut")));
            h.wins.length = original;

            press(h);
            const next = await awaitDescribeFrom(h, from);
            assert.equal(inlineCommands(describeEnvelopeAt(h, next))?.length, 1);
            await h.flushAt(next);
            assertInlineSubjects(h, next, [D]);
            assertFloats(lastDescribeReply(h), { [D]: true, [T]: false });
        } finally {
            await h.stop();
        }
    });

    it("retries a definitive busy refusal with a fresh source, identical report and inline array", async () => {
        const h = await makeHarness(D, [D, T]);
        try {
            const gen = await discover(h);
            const predecessor = lastDescribeReply(h);
            const from = h.calls.length;
            press(h);
            const first = await awaitDescribeFrom(h, from);
            const original = describeEnvelopeAt(h, first);
            const originalInline = inlineCommands(original);
            assert.equal(originalInline?.length, 1);
            deliverDescribe(h, first, JSON.stringify({
                v: 4, outcome: "rejected", kind: "busy", message: "transient transport refusal",
                gen, source: original["source"], nativeInvalid: original["nativeInvalid"],
                clock: "0", gestureAssoc: null, gestureSettledAssoc: null,
            }));

            h.runTimers();
            const retry = await awaitDescribeFrom(h, first + 1);
            const fresh = describeEnvelopeAt(h, retry);
            assert.notEqual(fresh["source"], original["source"]);
            assert.ok(BigInt(fresh["sourceSeq"] as string) > BigInt(original["sourceSeq"] as string));
            assert.equal(fresh["nativeInvalid"], original["nativeInvalid"]);
            assert.deepEqual(fresh["report"], original["report"], "only the capture envelope identity changes");
            assert.deepEqual(inlineCommands(fresh), originalInline, "the exact inline array is rebuilt, never sliced");
            assert.equal(outstandingDescribe(h, first + 1).length, 1, "retry does not mint another batch");

            await h.flushAt(retry);
            assertInlineSubjects(h, retry, [D]);
            const accepted = lastDescribeReply(h);
            assert.equal(accepted["rev"], (BigInt(predecessor["rev"] as string) + 1n).toString());
            assertFloats(accepted, { [D]: true, [T]: false });
            assert.equal(h.calls.some((call) => call.method === "QueueWorldCommand" ||
                call.method === "TakeCommandResult"), false, "no queue or take lane is used");
        } finally {
            await h.stop();
        }
    });

    it("replays a lost callback byte-for-byte while the next seal waits, then rebases", async () => {
        const x = "win-removed-first";
        const y = "win-removed-second";
        const h = await makeHarness(D, [D, T, x, y], { withWait: true });
        try {
            const gen = await discover(h);
            const baseline = describeCount(h);
            const from = h.calls.length;
            const priorTimers = new Set(h.timers);
            removeNative(h, x);
            press(h);
            const first = await awaitDescribeFrom(h, from);
            const payload = h.calls[first]!.payload;
            assert.deepEqual(report(describeEnvelopeAt(h, first))["closed"], [x]);
            const watchdog = h.timers.find((timer) =>
                !priorTimers.has(timer) && !timer.cancelled && !timer.fired && timer.delayMs === WORLD_TIMEOUT_MS);
            assert.ok(watchdog, "capture watchdog");

            // The broker really incorporates D's inline toggle. Its ready
            // bytes are deliberately never delivered to the adapter, exactly
            // like a dropped D-Bus reply.
            const deliveredRaw = await h.bridge.send("DescribeWorld", payload);
            const delivered = parse(deliveredRaw);
            assert.equal(delivered["ready"], true, "the broker incorporated the lost capture");
            assertInlineSubjectsFromReply(delivered, [D]);
            assert.equal(h.replies.has(first), false, "the ready result never reached the adapter");

            // T's sealed press and a native removal are registered while D's
            // incorporated revision is still unacknowledged. The later seal
            // waits behind the ambiguous cut; no competing capture may fly.
            activate(h, T);
            removeNative(h, y);
            press(h);
            assert.ok(h.waits.length > 0, "the producer keeps a real Wait lane armed across the loss");
            // A synthetic correlated wake during the lost ready callback may
            // set follow-up dirt but must never overtake the ambiguous cut
            // with a competing Describe.
            wake(h, gen);
            h.runTimers();
            assert.equal(describeCount(h), baseline + 1, "the unacknowledged capture is still the only flight");
            assert.equal(outstandingDescribe(h, first + 1).length, 0, "T's segment stays parked");

            // Timeout marks only the callback ambiguous, never a re-execution:
            // the exact same envelope replays the broker's remembered bytes.
            watchdog.fired = true;
            watchdog.callback();
            const replay = await awaitDescribeFrom(h, first + 1);
            assert.equal(h.calls[replay]!.payload, payload, "the replay is byte-identical");
            assert.equal(outstandingDescribe(h, replay + 1).length, 0, "T still waits for the replay's ready ACK");
            await h.flushAt(replay);
            assert.equal(h.replies.get(replay), deliveredRaw,
                "the broker's remembered bytes settle the replay without re-execution");
            const recovered = lastDescribeReply(h);
            assert.equal(recovered["rev"], delivered["rev"], "exact replay publishes no new revision");
            assertFloats(recovered, { [D]: true, [T]: false });
            assertInlineSubjects(h, replay, [D]);

            // Only now may T's seal leave the queue, rebased on D's recovered
            // revision; the close token acknowledged by the replay is spent.
            const second = await awaitDescribeFrom(h, replay + 1);
            const tReport = report(describeEnvelopeAt(h, second));
            assert.equal(tReport["focused"], T);
            assert.equal((tReport["focusChanges"] as Body)["after"], recovered["rev"],
                "the next seal rebases on the revision recovered by the replay");
            assert.deepEqual(tReport["closed"], [y], "retire only the close token acknowledged by the replay");
            await h.flushAt(second);
            assertInlineSubjects(h, second, [T]);
            assertFloats(lastDescribeReply(h), { [D]: true, [T]: true });
            assert.equal(h.calls.some((call) => call.method === "QueueWorldCommand"), false,
                "the sealed delivery never files the external queue lane");
        } finally {
            await h.stop();
        }
    });

    it("replays a lost commandless predecessor before dispatching a sealed press", async () => {
        const h = await makeHarness(D, [D, T]);
        try {
            await discover(h);
            const from = h.calls.length;
            const priorTimers = new Set(h.timers);
            activate(h, T);
            const observe = await awaitDescribeFrom(h, from);
            const observePayload = h.calls[observe]!.payload;
            const observeEnvelope = describeEnvelopeAt(h, observe);
            assert.equal(inlineCommands(observeEnvelope), null, "the predecessor is commandless");
            const observeEvents = (report(observeEnvelope)["focusChanges"] as Body)["events"];
            assert.ok(Array.isArray(observeEvents) && observeEvents.length === 1,
                "the predecessor carries the unacknowledged activation row");
            const watchdog = h.timers.find((timer) =>
                !priorTimers.has(timer) && !timer.cancelled && !timer.fired && timer.delayMs === WORLD_TIMEOUT_MS);
            assert.ok(watchdog, "commandless capture watchdog");

            press(h);
            watchdog.fired = true;
            watchdog.callback();
            h.runTimers();
            const replay = await awaitDescribeFrom(h, observe + 1);
            assert.equal(h.calls[replay]!.payload, observePayload,
                "the lost commandless predecessor is replayed byte-for-byte");
            await h.flushAt(replay);
            const recovered = lastDescribeReply(h);
            assertFloats(recovered, { [D]: false, [T]: false });

            h.runTimers();
            const sealed = await awaitDescribeFrom(h, replay + 1);
            const sealedReport = report(describeEnvelopeAt(h, sealed));
            assert.equal(sealedReport["focused"], T);
            assert.equal((sealedReport["focusChanges"] as Body)["after"], recovered["rev"],
                "the seal waits for the predecessor revision, then rebases on it");
            assert.deepEqual((sealedReport["focusChanges"] as Body)["events"], [],
                "the acknowledged predecessor row is subtracted, not reoffered");
            assert.equal(inlineCommands(describeEnvelopeAt(h, sealed))?.length, 1);
            await h.flushAt(sealed);
            assertInlineSubjects(h, sealed, [T]);
            assertFloats(lastDescribeReply(h), { [D]: false, [T]: true });
        } finally {
            await h.stop();
        }
    });

    it("does not wedge a sealed press behind a bounded definitive commandless refusal", async () => {
        const h = await makeHarness(D, [D, T]);
        try {
            const gen = await discover(h);
            const from = h.calls.length;
            activate(h, T);
            const observe = await awaitDescribeFrom(h, from);
            press(h);
            const observeEnvelope = describeEnvelopeAt(h, observe);
            deliverDescribe(h, observe, JSON.stringify({
                v: 4, outcome: "rejected", kind: "busy", message: "bounded refusal",
                gen, source: observeEnvelope["source"], nativeInvalid: observeEnvelope["nativeInvalid"],
                clock: "0", gestureAssoc: null, gestureSettledAssoc: null,
            }));

            h.runTimers();
            const retry = await awaitDescribeFrom(h, observe + 1);
            const retried = describeEnvelopeAt(h, retry);
            assert.equal(inlineCommands(retried) ?? null, null,
                "a definitive busy refusal retries the commandless cut itself");
            assert.notEqual(retried["source"], observeEnvelope["source"]);
            assert.ok(BigInt(retried["sourceSeq"] as string) > BigInt(observeEnvelope["sourceSeq"] as string));
            assert.equal(retried["nativeInvalid"], observeEnvelope["nativeInvalid"]);
            assert.deepEqual(retried["report"], observeEnvelope["report"],
                "the bounded retry keeps the exact frozen facts");
            await h.flushAt(retry);
            h.runTimers();
            const sealed = await awaitDescribeFrom(h, retry + 1);
            assert.equal(inlineCommands(describeEnvelopeAt(h, sealed))?.length, 1,
                "the parked sealed press dispatches after the commandless retry settles");
            await h.flushAt(sealed);
            assertInlineSubjects(h, sealed, [T]);
            assertFloats(lastDescribeReply(h), { [D]: false, [T]: true });
        } finally {
            await h.stop();
        }
    });

    it("drains a full external FIFO inline-free, proves the cut, and resumes the same frozen segment", async () => {
        const h = await makeHarness(D, [D, T, EXTERNAL_WIN]);
        try {
            const gen = await discover(h);
            const predecessor = lastDescribeReply(h)["rev"] as string;
            const from = h.calls.length;
            // 128 explicit external commands: 127 float toggles make the
            // drain state-changing (EXTERNAL_WIN ends floating), plus one
            // resize. Neither focus nor topology changes, so the sealed
            // press cut remains provable across the drain.
            for (let cmd = 1; cmd <= 127; cmd += 1) {
                assert.equal((await fileExternal(h, gen, cmd, {
                    op: "toggle-float", win: EXTERNAL_WIN, rect: null,
                }))["outcome"], "queued", `external queue ${cmd}`);
            }
            assert.equal((await fileExternal(h, gen, 128, {
                op: "resize", win: D, direction: "left", mode: "outwards", press: 0,
            }))["outcome"], "queued", "external queue 128");

            press(h);
            const refused = await awaitDescribeFrom(h, from);
            const frozen = describeEnvelopeAt(h, refused);
            assert.equal(inlineCommands(frozen)?.length, 1, "the shortcut rides the refused capture");
            await h.flushAt(refused);
            const refusal = replyAt(h, refused);
            assert.equal(refusal["outcome"], "rejected");
            assert.equal(refusal["kind"], "queue-full");
            assert.equal((await take(h, gen, EXTERNAL_CLIENT, "1"))["outcome"], "pending",
                "the whole-capture refusal drained nothing");

            // Exactly one inline-free observation drains the parked FIFO.
            const drain = await awaitDescribeFrom(h, refused + 1);
            assert.equal(inlineCommands(describeEnvelopeAt(h, drain)) ?? null, null,
                "the capacity drain carries no inline work");
            await h.flushAt(drain);
            const drainReply = replyAt(h, drain);
            assert.equal(drainReply["ready"], true, `drained reply: ${JSON.stringify(drainReply)}`);
            const external = await take(h, gen, EXTERNAL_CLIENT, "1");
            assert.equal(external["outcome"], "ready", "the drain executed the parked FIFO");
            assert.equal((external["result"] as Body)["win"], EXTERNAL_WIN);
            assert.deepEqual(
                (drainReply["windows"] as Body[]).find((row) => row["win"] === EXTERNAL_WIN)?.["floating"],
                true,
                "the drained FIFO ends EXTERNAL_WIN floating: the proof crosses real state change",
            );
            assert.equal((await take(h, gen, EXTERNAL_CLIENT, "128"))["outcome"], "ready",
                "the whole 128-entry FIFO drained exactly once");

            // The held segment resumes under a fresh source with the same
            // frozen facts and inline array; only the ACKed predecessor
            // revision is rebased.
            const resume = await awaitDescribeFrom(h, drain + 1);
            const resumed = describeEnvelopeAt(h, resume);
            assert.notEqual(resumed["source"], frozen["source"]);
            const resumedReport = report(resumed);
            const frozenReport = report(frozen);
            assert.deepEqual(resumedReport["windows"], frozenReport["windows"], "the frozen native cut is unchanged");
            assert.deepEqual(resumedReport["native"], frozenReport["native"]);
            assert.deepEqual(resumedReport["closed"], frozenReport["closed"]);
            const resumedFocus = resumedReport["focusChanges"] as Body;
            const frozenFocus = frozenReport["focusChanges"] as Body;
            assert.equal(resumedFocus["after"], drainReply["rev"],
                "the resumed seal rebases on the drain ACK rather than reoffering predecessor evidence");
            assert.deepEqual(resumedFocus["events"], frozenFocus["events"]);
            assert.deepEqual({
                ...resumedReport,
                focusChanges: { ...resumedFocus, after: frozenFocus["after"] },
            }, frozenReport, "only the acknowledged predecessor revision moves");
            assert.deepEqual(inlineCommands(resumed), inlineCommands(frozen));
            await h.flushAt(resume);
            assertInlineSubjects(h, resume, [D]);
            assert.equal(inlineResults(h, resume).length, 1, "the resumed batch settles exactly once");
            assertFloats(lastDescribeReply(h), { [D]: true, [T]: false });
            assert.equal(predecessor, frozenFocus["after"], "the frozen cut still names the pre-drain revision");
        } finally {
            await h.stop();
        }
    });

    it("resets the generation when a real source collision makes the filed cut irrecoverable", async () => {
        const h = await makeHarness(D, [D, T, EXTERNAL_WIN]);
        try {
            const gen = await discover(h);
            const from = h.calls.length;
            press(h);
            const drain = await awaitDescribeFrom(h, from);
            const cut = describeEnvelopeAt(h, drain);
            assert.equal(report(cut)["focused"], D);
            assert.equal((await fileExternal(h, gen, 1, {
                op: "toggle-float", win: EXTERNAL_WIN, rect: null,
            }))["outcome"], "queued");
            activate(h, T);
            press(h);
            h.runTimers();
            assert.equal(inlineCommandRecords(h, "toggle-float").length, 1,
                "the later local segment is not filed behind the ambiguous cut");
            assert.equal(outstandingDescribe(h, drain + 1).length, 0,
                "the local press stays parked until the head resolves");
            assert.equal(h.calls.some((call) => call.method === "QueueWorldCommand" ||
                call.method === "TakeCommandResult"), false,
                "the local segment never uses the external queue/take lane");

            // Claim the source with a strict-codec rejection, never executing
            // native evidence or draining. Then send untouched producer bytes.
            const poisoned = { ...cut, report: { ...report(cut), unexpectedSealedField: true } };
            const reject = parse(await h.bridge.send("DescribeWorld", JSON.stringify(poisoned)));
            assert.equal(reject["outcome"], "rejected");
            assert.equal(reject["kind"], "unknown-field", "the malformed report claims the source first");
            const raw = await h.bridge.send("DescribeWorld", h.calls[drain]!.payload);
            assert.equal(parse(raw)["kind"], "source-reused");
            deliverDescribe(h, drain, raw);
            assert.ok(h.logs.some((row) => row.includes("sealed-source-reused recovery=seal-reset")),
                "an already sent irrecoverable sealed cut resets, never drops narrowly");

            const handshake = (): number => h.calls.findIndex((call, index) =>
                index > drain && call.method === "DiscoverWorld" && parse(call.payload)["type"] === "handshake");
            await until(h, () => handshake() >= 0, "irrecoverable delivery triggers a new handshake");
            const replacement = await discover(h, handshake());
            assert.notEqual(replacement, gen, "the collision mints a distinct new generation");
            assert.ok(h.logs.some((row) => row.includes("inline-dropped reason=generation-mismatch")),
                "the dead generation's pending local segment drops instead of reminting");
            assert.equal((await take(h, gen, EXTERNAL_CLIENT, "1"))["kind"], "generation-mismatch",
                "the old generation disposes the external FIFO entry");
            assert.equal((await take(h, replacement, EXTERNAL_CLIENT, "1"))["kind"], "unknown-command",
                "the new generation never reinterprets the old external command");
            assert.equal(inlineCommandRecords(h, "toggle-float").length, 1,
                "the held local press was not reminted across the reset");
            assert.equal(h.calls.some((call) => call.method === "QueueWorldCommand" ||
                call.method === "TakeCommandResult"), false,
                "the reset never reintroduces a local queue or take lane");
            assertFloats(lastDescribeReply(h), { [D]: false, [T]: false, [EXTERNAL_WIN]: false });

            // A fresh press after rediscovery is born in the new generation
            // and settles exactly once.
            press(h);
            const postReset = await awaitDescribeFrom(h, handshake());
            assert.equal(describeEnvelopeAt(h, postReset)["gen"], replacement);
            assert.equal(inlineCommandRecords(h, "toggle-float").length, 2,
                "only the fresh press mints a replacement command");
            await h.flushAt(postReset);
            assertInlineSubjects(h, postReset, [T]);
            assertFloats(lastDescribeReply(h), { [D]: false, [T]: true, [EXTERNAL_WIN]: false });
        } finally {
            await h.stop();
        }
    });

    it("rebinds a real pre-ready not-run inline reply with the frozen report and array intact", async () => {
        const h = await makeHarness(D, [D, T]);
        try {
            const opened = await beginDiscoveryHandshake(h);
            // One unreadable native fact makes the adapter's own capture
            // pre-ready; the broker then returns the genuine bootstrap
            // verdict (ready:false, every inline entry not-run). Reflect.set
            // writes the deliberately invalid native value without casting
            // the fake window to an unchecked shape.
            Reflect.set(winById(h, T), "wantsInput", "unreadable");
            const from = h.calls.length;
            press(h);
            assert.deepEqual(h.calls.slice(from).filter((call) => call.method === "DescribeWorld"), [],
                "the sealed press waits behind the real settings gate");
            await acceptDiscoverySettings(h, opened.settingsIndex, opened.gen);
            const first = await awaitDescribeFrom(h, from);
            const frozen = describeEnvelopeAt(h, first);
            const commands = inlineCommands(frozen);
            assert.ok(commands !== null && commands.length === 1, "the sealed command rides the pre-ready capture");
            assert.equal(report(frozen)["complete"], false, "the producer report is genuinely pre-ready");

            await h.flushAt(first);
            const bootstrap = replyAt(h, first);
            assert.equal(bootstrap["ready"], false, "the broker accepted a bootstrap, not a ready run");
            const rows = bootstrap["inlineResults"] as Body[] | undefined;
            assert.ok(Array.isArray(rows) && rows.length === 1, "one not-run row per inline entry");
            assert.deepEqual(Object.keys(rows[0] as Body), ["outcome"]);
            assert.equal(rows[0]?.["outcome"], "not-run");

            // not-run is definitive: nothing was retained or executed, so
            // the same frozen report and exact array ride a fresh source.
            const retry = await awaitDescribeFrom(h, first + 1);
            const fresh = describeEnvelopeAt(h, retry);
            assert.notEqual(fresh["source"], frozen["source"], "a definitive retry mints a fresh source");
            assert.ok(BigInt(fresh["sourceSeq"] as string) > BigInt(frozen["sourceSeq"] as string));
            assert.equal(fresh["nativeInvalid"], frozen["nativeInvalid"]);
            assert.deepEqual(fresh["report"], frozen["report"],
                "the exact frozen report is structurally retained");
            assert.deepEqual(inlineCommands(fresh), commands,
                "the exact inline array is structurally retained");
            await h.flushAt(retry);
            const rebound = replyAt(h, retry);
            assert.equal(rebound["ready"], false, `rebound request was admitted: ${JSON.stringify(rebound)}`);
            assert.deepEqual(rebound["inlineResults"], [{ outcome: "not-run" }]);
            assert.equal(h.calls.some((call) => call.method === "QueueWorldCommand" ||
                call.method === "TakeCommandResult"), false, "the rebind stays on the inline lane");
        } finally {
            await h.stop();
        }
    });

    for (const kind of ["unauthorized", "namespace-unavailable"] as const) {
        it(`releases the inline flight after an unbound ${kind} refusal`, async () => {
            const h = await makeHarness(D, [D, T]);
            try {
                const gen = await discover(h);
                const template = await realUnboundBody(h);
                const from = h.calls.length;
                press(h);
                const first = await awaitDescribeFrom(h, from);
                assert.equal(inlineCommands(describeEnvelopeAt(h, first))?.length, 1);
                deliverDescribe(h, first, JSON.stringify({ ...template, gen, kind, message: kind }));
                assert.equal(replyAt(h, first)["source"], "", "the refusal is unbound");

                // The binding-mismatched sealed refusal may recover by exact
                // replay or by a generation rediscovery. Both are permitted;
                // both must release the flight.
                let recovery: { kind: "capture"; index: number } | { kind: "discovery" };
                for (let round = 0; ; round += 1) {
                    assert.ok(round < 200, "the unbound refusal left no recovery");
                    const discovery = h.calls.findIndex((call, at) =>
                        at >= first + 1 && call.method === "DiscoverWorld" && !h.answered.has(at));
                    if (discovery >= 0) {
                        recovery = { kind: "discovery" };
                        break;
                    }
                    const capture = h.calls.findIndex((call, at) =>
                        at >= first + 1 && call.method === "DescribeWorld" && !h.answered.has(at));
                    if (capture >= 0) {
                        recovery = { kind: "capture", index: capture };
                        break;
                    }
                    h.runTimers();
                    await setImmediate();
                }
                if (recovery.kind === "discovery") {
                    await discover(h, first + 1);
                } else {
                    await h.flushAt(recovery.index);
                }

                // A new press after the unbound rejection is the liveness
                // probe: a leaked inFlight would fence every later capture.
                const freshFrom = h.calls.length;
                activate(h, T);
                press(h);
                await driveUntilFloating(h, freshFrom, T);
                assert.equal(h.calls.some((call) => call.method === "QueueWorldCommand"), false,
                    "unbound recovery never files the external queue lane");
            } finally {
                await h.stop();
            }
        });
    }
});
