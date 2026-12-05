import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { setImmediate } from "node:timers/promises";

import { WORLD_TIMEOUT_MS } from "../src/world-entry";
import {
    awaitDescribeFrom,
    describeEnvelopeAt,
    discover,
    inlineCommandRecords,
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

function inlineCommands(capture: Body): Body[] | null {
    const raw = capture["inlineCommands"];
    return raw === undefined ? null : raw as Body[];
}

function queueCalls(h: Harness): CapturedCall[] {
    return h.calls.filter((call) => call.method === "QueueWorldCommand");
}

function takeCalls(h: Harness): CapturedCall[] {
    return h.calls.filter((call) => call.method === "TakeCommandResult");
}

function replyAt(h: Harness, index: number): Body {
    const raw = h.replies.get(index);
    assert.ok(raw !== undefined, `answered capture ${index}`);
    return parse(raw);
}

function deliverDescribe(h: Harness, index: number, raw: string): void {
    h.answered.add(index);
    h.replies.set(index, raw);
    (h.calls[index] as CapturedCall).callback(raw);
}

// Deliver one broker-shaped, capture-bound rejection without consulting the
// live broker. Used only where the real broker cannot produce the refusal
// deterministically (a queue-full whose external FIFO must stay empty); the
// payload carries the exact envelope binding the production handler verifies.
function deliverBoundRejection(h: Harness, index: number, kind: string, message: string): void {
    const capture = describeEnvelopeAt(h, index);
    deliverDescribe(h, index, JSON.stringify({
        v: 4, outcome: "rejected", kind, message,
        gen: capture["gen"], source: capture["source"],
        nativeInvalid: capture["nativeInvalid"], clock: "1",
        gestureAssoc: null, gestureSettledAssoc: null,
    }));
}

// Deliver one recorded capture to the real broker and hand the real reply
// back to the adapter without pumping production timers. Callers use this
// when the assertion is about what the adapter does (or does not) dispatch
// after the reply; flushAt would pump and hide an unwanted resend.
async function deliverRequestedCapture(
    h: Harness,
    index: number,
    payloadOverride?: string,
): Promise<{ raw: string; reply: Body }> {
    const payload = payloadOverride ?? (h.calls[index] as CapturedCall).payload;
    const raw = await h.bridge.send("DescribeWorld", payload);
    deliverDescribe(h, index, raw);
    return { raw, reply: parse(raw) };
}

async function pumpTimers(h: Harness, rounds: number): Promise<void> {
    for (let round = 0; round < rounds; round += 1) {
        h.runTimers();
        await setImmediate();
    }
}

function unhandledDescribes(h: Harness, from: number): number[] {
    return h.calls.flatMap((call, index) =>
        index >= from && call.method === "DescribeWorld" && !h.answered.has(index) ? [index] : []);
}

function fireWindowSignal(
    h: Harness,
    win: string,
    signal: "frameGeometryChanged" | "outputChanged" | "desktopsChanged" | "hiddenChanged",
): void {
    const ref = winById(h, win);
    const handlers = ref.__signals[signal].handlers;
    assert.ok(handlers.length > 0, `${signal} subscribed on ${win}`);
    for (const handler of [...handlers]) {
        handler();
    }
}

function floating(reply: Body, win: string): boolean | null {
    const rows = reply["windows"] as Body[] | undefined;
    const value = rows?.find((row) => row["win"] === win)?.["floating"];
    return typeof value === "boolean" ? value : null;
}

function assertInlineReady(reply: Body, expected: ReadonlyArray<readonly [string, string]>): void {
    assert.equal(reply["ready"], true, `incorporated inline reply: ${JSON.stringify(reply)}`);
    const rows = reply["inlineResults"] as Body[] | undefined;
    assert.ok(Array.isArray(rows), `inline reply carries positional results: ${JSON.stringify(reply)}`);
    assert.equal(rows.length, expected.length, "one inline result per input command");
    rows.forEach((row, index) => {
        assert.equal(row["outcome"], "ready", `inline result ${index}`);
        const result = row["result"] as Body | null;
        const pair = expected[index];
        assert.ok(pair !== undefined, `expected subject ${index}`);
        assert.deepEqual([result?.["op"], result?.["win"]], [pair[0], pair[1]],
            `inline result ${index} subject`);
    });
}

async function until(h: Harness, predicate: () => boolean, message: string): Promise<void> {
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

async function queueExternalFocus(h: Harness, gen: string, win: string, count: number): Promise<void> {
    for (let cmd = 1; cmd <= count; cmd += 1) {
        const reply = parse(await h.bridge.send("QueueWorldCommand", JSON.stringify({
            v: 4, gen, client: EXTERNAL_CLIENT, clientCmd: String(cmd),
            command: { op: "focus", win },
        })));
        assert.equal(reply["outcome"], "queued", `external focus ${cmd} filed: ${JSON.stringify(reply)}`);
    }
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
    assert.equal(body["kind"], "unknown-value");
    assert.equal(body["source"], "");
    assert.equal(body["nativeInvalid"], "0");
    assert.equal(body["gestureAssoc"], null);
    assert.equal(body["gestureSettledAssoc"], null);
    assert.equal(typeof body["gen"], "string");
    assert.equal(typeof body["clock"], "string");
    assert.equal(typeof body["message"], "string");
    return body;
}

// Manual subset of the harness discovery pump: bind the real handshake but
// leave the production settings reply unanswered. A registered press filed
// here is parked by the settings gate; the next real settings acceptance
// dispatches it as the first capture observation, before any commandless
// capture can be accepted.
async function beginDiscoveryHandshake(h: Harness): Promise<{ gen: string; settingsIndex: number }> {
    const hsIndex = h.calls.findIndex((call) => call.method === "DiscoverWorld");
    assert.ok(hsIndex >= 0, "entry discovers on start");
    const hsPayload = (h.calls[hsIndex] as CapturedCall).payload;
    const hsBody = parse(hsPayload);
    assert.equal(hsBody["type"], "handshake", "first discovery is the handshake");
    assert.equal(hsBody["adapter"], "test-adapter", "handshake carries the producer adapter");
    const hsReplyText = await h.bridge.send("DiscoverWorld", hsPayload);
    const hsReply = parse(hsReplyText);
    assert.equal(hsReply["type"], "handshake-reply", "engine answers the handshake");
    assert.equal(hsReply["ready"], false, "accepted handshake carries ready:false");
    assert.equal(hsReply["kind"], "", "accepted handshake carries an empty kind");
    assert.equal(hsReply["adapter"], "test-adapter", "handshake retains the producer adapter");
    assert.equal(hsReply["req"], hsBody["req"], "handshake echoes the request correlation");
    assert.equal(typeof hsReply["gen"], "string");
    const gen = hsReply["gen"] as string;
    assert.notEqual(gen, "", "handshake mints the serving generation");
    (h.calls[hsIndex] as CapturedCall).callback(hsReplyText);

    const settingsIndex = h.calls.findIndex((call, at) =>
        at > hsIndex && call.method === "DiscoverWorld");
    assert.ok(settingsIndex >= 0, "revisioned settings follow the handshake");
    const settingsBody = parse((h.calls[settingsIndex] as CapturedCall).payload);
    assert.equal(settingsBody["type"], "settings");
    assert.equal(settingsBody["adapter"], "test-adapter");
    assert.equal(settingsBody["gen"], gen);
    assert.equal(settingsBody["rev"], "1", "first settings snapshot carries rev 1");
    return { gen, settingsIndex };
}

async function acceptDiscoverySettings(h: Harness, index: number, gen: string): Promise<void> {
    const payload = (h.calls[index] as CapturedCall).payload;
    const body = parse(payload);
    assert.equal(body["type"], "settings");
    const replyText = await h.bridge.send("DiscoverWorld", payload);
    const reply = parse(replyText);
    assert.equal(reply["type"], "settings-reply", "engine answers settings");
    assert.equal(reply["status"], "accepted", `settings accepted, got ${replyText.slice(0, 300)}`);
    assert.equal(reply["adapter"], "test-adapter");
    assert.equal(reply["gen"], gen);
    assert.equal(reply["req"], body["req"]);
    assert.equal(reply["rev"], body["rev"]);
    h.replies.set(index, replyText);
    (h.calls[index] as CapturedCall).callback(replyText);
}

async function driveUntilFloating(h: Harness, from: number, win: string): Promise<void> {
    let cursor = from;
    for (let round = 0; round < 8; round += 1) {
        const index = await awaitDescribeFrom(h, cursor);
        await h.flushAt(index);
        if (floating(replyAt(h, index), win) === true) {
            return;
        }
        cursor = index + 1;
        h.runTimers();
        await setImmediate();
    }
    assert.fail(`the entry never applied the later press to ${win}`);
}

describe("inline sealed shortcut delivery through the real broker", () => {
    it("carries a sealed shortcut in one inline capture with no queue or take round trip", async () => {
        const h = await makeHarness(D, [D, T]);
        try {
            await discover(h);
            const from = h.calls.length;
            press(h);
            assert.equal(queueCalls(h).length, 0, "an inline press must not file QueueWorldCommand");

            const index = await awaitDescribeFrom(h, from);
            const capture = describeEnvelopeAt(h, index);
            const commands = inlineCommands(capture);
            assert.ok(commands !== null && commands.length === 1, "one sealed command rides the capture");
            assert.equal(commands[0]?.["op"], "toggle-float");
            assert.equal(commands[0]?.["rect"], null);
            assert.deepEqual(commands[0]?.["win"], { currentFocus: true });

            await h.flushAt(index);
            const reply = replyAt(h, index);
            assert.equal(floating(reply, D), true);
            assertInlineReady(reply, [["toggle-float", D]]);
            assert.equal(takeCalls(h).length, 0, "inline work has no take lane");
            assert.equal(queueCalls(h).length, 0, "no external queue entry is minted");
        } finally {
            await h.stop();
        }
    });

    it("replays a lost ready capture byte-for-byte and never re-executes the inline toggle", async () => {
        const h = await makeHarness(D, [D, T]);
        try {
            await discover(h);
            const from = h.calls.length;
            const priorTimers = new Set(h.timers);
            press(h);
            assert.equal(queueCalls(h).length, 0, "an inline press must not file QueueWorldCommand");
            const first = await awaitDescribeFrom(h, from);
            const payload = (h.calls[first] as CapturedCall).payload;
            const capture = describeEnvelopeAt(h, first);
            assert.equal(inlineCommands(capture)?.length, 1);
            const watchdog = h.timers.find((timer) =>
                !priorTimers.has(timer) && !timer.cancelled && !timer.fired &&
                timer.delayMs === WORLD_TIMEOUT_MS);
            assert.ok(watchdog, "capture ACK watchdog");

            // The broker really incorporates the inline toggle. Its ready
            // result is never delivered to the adapter: only the callback
            // is lost, exactly like a dropped D-Bus reply.
            const firstRaw = await h.bridge.send("DescribeWorld", payload);
            const firstReply = parse(firstRaw);
            assert.equal(floating(firstReply, D), true, "the broker executed before the callback loss");
            assertInlineReady(firstReply, [["toggle-float", D]]);
            assert.equal(h.replies.has(first), false, "the ready result never reached the adapter");

            watchdog.fired = true;
            watchdog.callback();
            const replay = await awaitDescribeFrom(h, first + 1);
            assert.equal((h.calls[replay] as CapturedCall).payload, payload,
                "ambiguous delivery replays the identical envelope");
            await h.flushAt(replay);
            assert.equal(h.replies.get(replay), firstRaw,
                "the broker's remembered bytes settle the replay without re-execution");
            const recovered = replyAt(h, replay);
            assert.equal(recovered["rev"], firstReply["rev"], "exact replay publishes no new revision");
            assert.equal(floating(recovered, D), true, "the toggle is not executed a second time");
            assertInlineReady(recovered, [["toggle-float", D]]);
            assert.equal(takeCalls(h).length, 0, "inline recovery never claims a take result");
            assert.equal(queueCalls(h).length, 0, "inline recovery never files the queue lane");
        } finally {
            await h.stop();
        }
    });

    it("rebinds a real pre-ready not-run inline reply with the frozen report and array intact", async () => {
        const h = await makeHarness(D, [D, T]);
        try {
            // The stock discover(h) settles the initial ready world. Bind
            // the real handshake manually and leave settings unanswered so
            // the first accepted report is still ahead of us.
            const opened = await beginDiscoveryHandshake(h);
            // One unreadable native fact makes the adapter's own capture
            // pre-ready; the broker then returns the genuine bootstrap
            // verdict (ready:false, every inline entry not-run). Reflect.set
            // writes the deliberately invalid native value without casting
            // the fake window to an unchecked shape.
            Reflect.set(winById(h, T), "wantsInput", "unreadable");
            const from = h.calls.length;
            press(h);
            assert.equal(queueCalls(h).length, 0, "an inline press must not file QueueWorldCommand");
            assert.deepEqual(h.calls.slice(from).filter((call) => call.method === "DescribeWorld"), [],
                "the sealed press waits behind the real settings gate");
            // The real settings acceptance synchronously dispatches the
            // parked seal; no commandless ready capture precedes it.
            await acceptDiscoverySettings(h, opened.settingsIndex, opened.gen);
            const first = await awaitDescribeFrom(h, from);
            const frozen = describeEnvelopeAt(h, first);
            const commands = inlineCommands(frozen);
            assert.ok(commands !== null && commands.length === 1, "the sealed command rides the pre-ready capture");
            assert.equal((frozen["report"] as Body)["complete"], false,
                "the producer report is genuinely pre-ready");

            await h.flushAt(first);
            const bootstrap = replyAt(h, first);
            assert.equal(bootstrap["ready"], false, "the broker accepted a bootstrap, not a ready run");
            const rows = bootstrap["inlineResults"] as Body[] | undefined;
            assert.ok(Array.isArray(rows) && rows.length === 1, "one not-run row per inline entry");
            assert.deepEqual(Object.keys(rows[0] as Body), ["outcome"]);
            assert.equal(rows[0]?.["outcome"], "not-run");

            // not-run is definitive: nothing was retained or executed, so
            // the same frozen report and exact array must ride a fresh
            // source. Slicing the envelope or rebuilding the report would
            // lose the press-time cut.
            const retry = await awaitDescribeFrom(h, first + 1);
            const fresh = describeEnvelopeAt(h, retry);
            assert.notEqual(fresh["source"], frozen["source"], "a definitive retry mints a fresh source");
            assert.ok(BigInt(fresh["sourceSeq"] as string) > BigInt(frozen["sourceSeq"] as string));
            assert.equal(fresh["nativeInvalid"], frozen["nativeInvalid"]);
            assert.deepEqual(fresh["report"], frozen["report"],
                "the exact frozen report is structurally retained");
            assert.deepEqual(inlineCommands(fresh), commands,
                "the exact inline array is structurally retained");
            // JSON.parse alone would silently discard a duplicate outer
            // inlineCommands key. The real broker must admit these bytes.
            await h.flushAt(retry);
            const rebound = replyAt(h, retry);
            assert.equal(rebound["ready"], false, `rebound request was admitted: ${JSON.stringify(rebound)}`);
            assert.deepEqual(rebound["inlineResults"], [{ outcome: "not-run" }]);
            assert.equal(queueCalls(h).length, 0, "the rebind stays on the inline lane");
            assert.equal(takeCalls(h).length, 0, "not-run never becomes a take result");
        } finally {
            await h.stop();
        }
    });

    it("holds a pre-ready inline-free queue-full drain until real readiness, then proves the seal and executes once", async () => {
        // Fixture boundary: only the one forwarded inline-free drain
        // envelope has its screen fact marked unusable (the exact bootstrap
        // shape a producer emits for a held screen). Every subject-bearing
        // report row, the held seal's complete frozen press-time report, and
        // the entire broker response stay genuine. The queue-full refusal
        // below is what keeps the first capture from advancing readiness.
        const h = await makeHarness(D, [D, T, EXTERNAL_WIN]);
        try {
            const opened = await beginDiscoveryHandshake(h);

            // External FIFO really fills before readiness: the queue lane
            // admits commands, but no capture has made the broker ready.
            // Their focus target is the already-focused press window so the
            // drain's own state change is subject-neutral to the held seal.
            await queueExternalFocus(h, opened.gen, D, 128);
            const fullProbe = parse(await h.bridge.send("QueueWorldCommand", JSON.stringify({
                v: 4, gen: opened.gen, client: EXTERNAL_CLIENT, clientCmd: "129",
                command: { op: "focus", win: D },
            })));
            assert.equal(fullProbe["outcome"], "rejected");
            assert.equal(fullProbe["kind"], "queue-full", "the broker queue is genuinely full");
            const pendingBefore = parse(await h.bridge.send("TakeCommandResult", JSON.stringify({
                v: 4, gen: opened.gen, client: EXTERNAL_CLIENT, clientCmd: "1",
            })));
            assert.equal(pendingBefore["outcome"], "pending");

            const from = h.calls.length;
            press(h);
            assert.equal(queueCalls(h).length, 0, "an inline press must not file QueueWorldCommand");
            assert.deepEqual(h.calls.slice(from).filter((call) => call.method === "DescribeWorld"), [],
                "the sealed press waits behind the real settings gate");
            await acceptDiscoverySettings(h, opened.settingsIndex, opened.gen);

            // The real broker refuses the whole capture before any inline
            // admission or FIFO drain.
            const refused = await awaitDescribeFrom(h, from);
            const frozenCapture = describeEnvelopeAt(h, refused);
            assert.equal(frozenCapture["gen"], opened.gen);
            assert.equal((frozenCapture["report"] as Body)["complete"], true,
                "the frozen press-time observation is complete, so its subject is provable");
            assert.equal(inlineCommands(frozenCapture)?.length, 1, "the refused capture carries the sealed command");
            assert.equal(unhandledDescribes(h, refused + 1).length, 0, "no drain precedes the refusal reply");
            await h.flushAt(refused);
            const refusal = replyAt(h, refused);
            assert.equal(refusal["outcome"], "rejected");
            assert.equal(refusal["kind"], "queue-full");
            const pendingAfterRefusal = parse(await h.bridge.send("TakeCommandResult", JSON.stringify({
                v: 4, gen: opened.gen, client: EXTERNAL_CLIENT, clientCmd: "1",
            })));
            assert.equal(pendingAfterRefusal["outcome"], "pending", "the refusal drained no FIFO entry");

            // The one inline-free capacity drain observes a genuine
            // pre-ready bootstrap (real broker reply, ready:false).
            const preDrainIndex = await awaitDescribeFrom(h, refused + 1);
            const preDrainCapture = describeEnvelopeAt(h, preDrainIndex);
            assert.equal(preDrainCapture["gen"], opened.gen);
            assert.equal(inlineCommands(preDrainCapture), null, "the capacity drain is inline-free");
            const preDrainPayload = (h.calls[preDrainIndex] as CapturedCall).payload;
            const forwarded = parse(preDrainPayload);
            const forwardedReport = forwarded["report"] as Body;
            const forwardedScreens = forwardedReport["screens"] as Body[];
            assert.ok(Array.isArray(forwardedScreens) && forwardedScreens.length === 1,
                "the forwarded drain carries one real screen fact");
            forwardedScreens[0] = {
                ...(forwardedScreens[0] as Body), complete: false, full: null, work: null,
            };
            const injectedPayload = JSON.stringify(forwarded);
            assert.deepEqual(
                { ...forwardedReport, screens: null },
                { ...(preDrainCapture["report"] as Body), screens: null },
                "only readiness-bearing screen facts change; the native subject rows are untouched",
            );
            const { reply: preDrain } = await deliverRequestedCapture(h, preDrainIndex, injectedPayload);
            assert.equal(preDrain["gen"], opened.gen);
            assert.equal(preDrain["source"], preDrainCapture["source"]);
            assert.equal(preDrain["ready"], false, "the real broker answered a valid bootstrap");
            assert.equal(preDrain["inlineResults"], undefined, "an inline-free bootstrap carries no rows");

            // A pre-ready bootstrap is definitive for an inline-free drain:
            // nothing was parked or executed, so retrying the exact cached
            // bytes or resetting the generation is wrong. The hold and the
            // bounded replay budget stay untouched until a real readiness
            // change wakes a fresh drain.
            await pumpTimers(h, 8);
            assert.deepEqual(unhandledDescribes(h, preDrainIndex + 1), [],
                "no cached pre-ready drain bytes are resent before readiness changes");
            assert.deepEqual(h.calls.slice(preDrainIndex + 1).flatMap((call, offset) =>
                call.method === "DiscoverWorld" && parse(call.payload)["type"] === "handshake"
                    ? [preDrainIndex + 1 + offset] : []), [],
            "a pre-ready drain never resets the serving generation");
            assert.equal(h.logs.some((line) => line.includes("omnitiler:world:inline-exact-replay")), false,
                "no exact-replay attempt is spent on a valid bootstrap");
            assert.equal(h.logs.some((line) => line.includes("omnitiler:world:seal-irrecoverable")), false,
                "the held seal is not failed closed while readiness is unchanged");
            const pendingAfterPreDrain = parse(await h.bridge.send("TakeCommandResult", JSON.stringify({
                v: 4, gen: opened.gen, client: EXTERNAL_CLIENT, clientCmd: "1",
            })));
            assert.equal(pendingAfterPreDrain["outcome"], "pending",
                "a pre-ready bootstrap does not drain the external FIFO");

            // Real readiness recovers: a tracked window emits a
            // subject-neutral frame event, waking the held drain with a
            // native-invalidation watermark advance. No activation or
            // selector change is involved.
            const t = winById(h, T);
            t.frameGeometry = { ...t.frameGeometry, x: t.frameGeometry.x + 10 };
            fireWindowSignal(h, T, "frameGeometryChanged");

            const freshDrain = await awaitDescribeFrom(h, preDrainIndex + 1);
            const freshCapture = describeEnvelopeAt(h, freshDrain);
            const freshPayload = (h.calls[freshDrain] as CapturedCall).payload;
            assert.notEqual(freshPayload, preDrainPayload,
                "readiness recovery dispatches a fresh, not cached, drain");
            assert.notEqual(freshPayload, injectedPayload,
                "the readiness retry is not the injected pre-ready envelope");
            assert.notEqual(freshCapture["source"], preDrainCapture["source"]);
            assert.ok(BigInt(freshCapture["sourceSeq"] as string) >
                BigInt(preDrainCapture["sourceSeq"] as string));
            assert.ok(BigInt(freshCapture["nativeInvalid"] as string) >
                BigInt(preDrainCapture["nativeInvalid"] as string),
            "the wake is a native-invalidation advance, not an activation or selector change");
            assert.equal(freshCapture["gen"], opened.gen, "the drain stays in the same generation");
            assert.equal((freshCapture["report"] as Body)["complete"], true);
            assert.equal(inlineCommands(freshCapture), null, "the fresh capacity drain is inline-free");
            await h.flushAt(freshDrain);
            const drained = replyAt(h, freshDrain);
            assert.equal(drained["ready"], true, `readiness drain accepted: ${JSON.stringify(drained)}`);
            assert.equal(drained["gen"], opened.gen);
            assert.equal(drained["inlineResults"], undefined, "an inline-free drain carries no rows");
            assert.equal((drained["focusRequest"] as Body | null)?.["target"], D,
                "the real broker drained the intact external FIFO");
            assert.equal(h.logs.some((line) => line.includes("omnitiler:world:inline-drain-applied")), true,
                "the drain apply armed the held press-cut proof");

            // The held seal is reproved just before its own fresh send and
            // rides the exact frozen press-time report and inline array.
            const held = await awaitDescribeFrom(h, freshDrain + 1);
            const heldCapture = describeEnvelopeAt(h, held);
            assert.equal(heldCapture["gen"], opened.gen);
            assert.notEqual(heldCapture["source"], freshCapture["source"]);
            assert.equal(heldCapture["nativeInvalid"], freshCapture["nativeInvalid"],
                "post-drain continuity reproves a monotonic broker binding without relabeling the frozen report");
            // The frozen report rides unchanged; only focus-change continuity
            // may advance to the accepted drain revision (`after`), which is
            // the transport's normal incorporated-row cut, not a rebuild.
            assert.deepEqual(
                { ...(heldCapture["report"] as Body), focusChanges: null },
                { ...(frozenCapture["report"] as Body), focusChanges: null },
                "the exact frozen press-time report is retained across readiness recovery",
            );
            assert.deepEqual(inlineCommands(heldCapture), inlineCommands(frozenCapture),
                "the exact sealed array is retained across readiness recovery");
            assert.equal(h.logs.some((line) => line.includes("omnitiler:world:inline-retry-proven")), true,
                "the held seal was reproved before the fresh send");
            await h.flushAt(held);
            const heldReply = replyAt(h, held);
            assert.equal(heldReply["ready"], true,
                `held reply: ${JSON.stringify(heldReply)}`);
            assert.equal(floating(heldReply, D), true,
                `held toggle result: ${JSON.stringify(heldReply)}`);
            assertInlineReady(heldReply, [["toggle-float", D]]);

            // Execution happened exactly once: the refused attempt was
            // never admitted, and only the held fresh send produced a
            // toggle result.
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:command op=toggle-float")).length, 1,
                "the single press was accepted locally and executed once");
            const toggleCaptures = h.calls.flatMap((call, index) =>
                call.method === "DescribeWorld" && inlineCommands(parse(call.payload)) !== null ? [index] : []);
            assert.deepEqual(toggleCaptures, [refused, held], "distinct refused and held capture indexes");
            assert.equal(takeCalls(h).length, 0, "the whole recovery stays inline-only");
            assert.equal(queueCalls(h).length, 0, "the adapter never filed a queue command");

            // The external FIFO survived the pre-ready refusal/bootstrap and
            // was settled once by the ready drain in the same generation.
            for (const clientCmd of ["1", "64", "128"]) {
                const taken = parse(await h.bridge.send("TakeCommandResult", JSON.stringify({
                    v: 4, gen: opened.gen, client: EXTERNAL_CLIENT, clientCmd,
                })));
                assert.notEqual(taken["outcome"], "pending", `external command ${clientCmd} drained`);
                assert.notEqual(taken["outcome"], "rejected", `external command ${clientCmd} stayed in generation`);
            }
            assert.deepEqual(h.calls.slice(refused + 1).flatMap((call, offset) =>
                call.method === "DiscoverWorld" && parse(call.payload)["type"] === "handshake"
                    ? [refused + 1 + offset] : []), [],
            "no readiness recovery, proof, or retry rotated the generation");
        } finally {
            await h.stop();
        }
    });

    it("reproves a sealed press held behind an ordinary pre-ready observation catchup before its fresh send", async () => {
        // Ordinary observation-only catchup, not a capacity drain: the
        // native surface is genuinely pre-ready when the first ordinary
        // observation dispatches, the real broker answers its bootstrap,
        // and a pressed shortcut is already held behind that flight. A
        // native frame change during the flight advances the local
        // watermark; the recovery catchup is then accepted ready and
        // advances the broker's watermark floor. The held press must be
        // reproved against that fresh watermark before its own send.
        const h = await makeHarness(D, [D, T]);
        try {
            const opened = await beginDiscoveryHandshake(h);
            // Pre-ready native fact: the active output reports no usable
            // geometry for the first observation. Only this screen fact is
            // unusable; every window/topology fact stays genuine.
            const screens = h.workspace["screens"] as Array<Record<string, unknown>>;
            const screen = screens[0];
            assert.ok(screen !== undefined, "the fake surface names its active screen");
            const usableGeometry = screen["geometry"];
            screen["geometry"] = { x: 0, y: 0, width: 0, height: 0 };
            await acceptDiscoverySettings(h, opened.settingsIndex, opened.gen);

            const observation = await awaitDescribeFrom(h, opened.settingsIndex + 1);
            const observationCapture = describeEnvelopeAt(h, observation);
            assert.equal(observationCapture["gen"], opened.gen);
            assert.equal(inlineCommands(observationCapture), null,
                "the ordinary initial observation flight is commandless");
            const observationScreens = (observationCapture["report"] as Body)["screens"] as Body[];
            assert.equal(observationScreens[0]?.["complete"], false,
                "the producer report carries a genuinely unusable screen fact");
            const observationWatermark = String(observationCapture["nativeInvalid"]);

            // Restore usable native geometry before the press: the held
            // press freezes its own complete cut from live native facts
            // while the pre-ready observation flight is still in flight.
            screen["geometry"] = usableGeometry;
            const fromPress = h.calls.length;
            press(h);
            assert.equal(queueCalls(h).length, 0, "an inline press must not file QueueWorldCommand");
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:command op=toggle-float")).length, 1,
                "the press was accepted into one sealed cut, not refused");
            assert.deepEqual(h.calls.slice(fromPress).filter((call) => call.method === "DescribeWorld"), [],
                "the sealed press waits behind the pre-ready observation flight");

            // A native frame change during that flight advances the local
            // watermark after the seal froze its press-time watermark. The
            // frame signal is subject-neutral (no guard bump, no focus
            // change), so only the watermark moves.
            const t = winById(h, T);
            t.frameGeometry = { ...t.frameGeometry, x: t.frameGeometry.x + 17 };
            fireWindowSignal(h, T, "frameGeometryChanged");

            // The real broker accepts the pre-ready observation as a
            // bootstrap: no revision, no positional rows, no readiness.
            const { reply: bootstrap } = await deliverRequestedCapture(h, observation);
            assert.equal(bootstrap["gen"], opened.gen);
            assert.equal(bootstrap["source"], observationCapture["source"]);
            assert.equal(bootstrap["ready"], false, `the real broker answered a bootstrap: ${JSON.stringify(bootstrap)}`);
            assert.equal(bootstrap["rev"], "0", "a pre-ready bootstrap advances no revision");
            assert.equal(bootstrap["inlineResults"], undefined, "a commandless bootstrap carries no rows");

            // The catchup is dispatched commandless at the advanced
            // watermark. Its report is usable now, so the real broker
            // accepts readiness and the reply advances the publication.
            const catchup = await awaitDescribeFrom(h, observation + 1);
            const catchupCapture = describeEnvelopeAt(h, catchup);
            assert.equal(catchupCapture["gen"], opened.gen, "the catchup stays in the serving generation");
            assert.equal(inlineCommands(catchupCapture), null,
                "observation-only catchup withholds every held inline entry");
            const catchupScreens = (catchupCapture["report"] as Body)["screens"] as Body[];
            assert.equal(catchupScreens[0]?.["complete"], true,
                "readiness recovered before the catchup observation");
            const catchupWatermark = String(catchupCapture["nativeInvalid"]);
            assert.ok(BigInt(catchupWatermark) > BigInt(observationWatermark),
                "the catchup dials the native watermark advanced during the bootstrap flight");
            assert.notEqual(catchupCapture["source"], observationCapture["source"]);
            const { reply: catchupReply } = await deliverRequestedCapture(h, catchup);
            assert.equal(catchupReply["ready"], true,
                `the real broker accepted the readiness catchup: ${JSON.stringify(catchupReply)}`);
            assert.equal(catchupReply["gen"], opened.gen);
            assert.equal(catchupReply["source"], catchupCapture["source"]);
            assert.equal(catchupReply["inlineResults"], undefined, "commandless catchup carries no positional rows");
            assert.ok(BigInt(String(catchupReply["rev"])) > BigInt(String(bootstrap["rev"])),
                "the real acceptance advances the publication revision");
            assert.ok(BigInt(String(catchupReply["obs"])) > BigInt(String(bootstrap["obs"])),
                "the real acceptance advances the observation watermark");

            // The held seal is sent after that acceptance. The real broker
            // judges its watermark against the floor the catchup advanced.
            const held = await awaitDescribeFrom(h, catchup + 1);
            const heldCapture = describeEnvelopeAt(h, held);
            assert.equal(heldCapture["gen"], opened.gen, "held recovery never rotates the generation");
            const heldCommands = inlineCommands(heldCapture);
            assert.ok(heldCommands !== null && heldCommands.length === 1,
                "the held press rides its own fresh send exactly once");
            assert.equal(heldCommands[0]?.["op"], "toggle-float");
            assert.equal(heldCommands[0]?.["rect"], null);
            assert.deepEqual(heldCommands[0]?.["win"], { currentFocus: true });

            const writesBeforeHeldReply = h.geometryWrites.length;
            await h.flushAt(held);
            const heldReply = replyAt(h, held);
            assert.notEqual(heldReply["outcome"], "rejected",
                `the held seal must not be refused: ${JSON.stringify(heldReply)}\n${h.logs.slice(-16).join("\n")}`);
            assert.equal(heldReply["ready"], true, `held seal accepted: ${JSON.stringify(heldReply)}`);
            assert.equal(heldReply["gen"], opened.gen);
            assert.equal(floating(heldReply, D), true, `held toggle result: ${JSON.stringify(heldReply)}`);
            assertInlineReady(heldReply, [["toggle-float", D]]);
            assert.equal(h.geometryWrites.length, writesBeforeHeldReply,
                "the rebound press-time snapshot does not authorize native frame writes");

            // Reproof before the fresh send: the sent binding names the
            // watermark the catchup acceptance advanced, and the proof
            // trace precedes this capture's own dispatch.
            const heldWatermark = String(heldCapture["nativeInvalid"]);
            assert.equal(heldWatermark, catchupWatermark,
                "the held seal is reproved to the fresh broker watermark the catchup advanced");
            assert.ok(BigInt(heldWatermark) > BigInt(observationWatermark),
                "the stale press-time watermark is never reused after the catchup");
            const provenAt = h.logs.findIndex((line) => line.includes("omnitiler:world:inline-retry-proven seal="));
            assert.ok(provenAt >= 0, `the held seal is reproved before its fresh send\n${h.logs.slice(-16).join("\n")}`);
            const heldDispatchAt = h.logs.findIndex((line) =>
                line.includes("omnitiler:world:dispatch") && line.includes(String(heldCapture["source"])));
            assert.ok(heldDispatchAt >= 0 && provenAt < heldDispatchAt,
                "the reproof precedes the held capture's own dispatch");
            const frozenReport = heldCapture["report"] as Body;
            assert.equal(frozenReport["complete"], true, "the retained press cut was usable when frozen");

            // The fresh observation converges on the toggle's state without
            // replaying the command or applying the historical snapshot.
            const fresh = await awaitDescribeFrom(h, held + 1);
            assert.equal(inlineCommands(describeEnvelopeAt(h, fresh)), null);
            await h.flushAt(fresh);
            const freshReply = replyAt(h, fresh);
            assert.equal(freshReply["ready"], true);
            assert.equal(freshReply["gen"], opened.gen);
            assert.equal(freshReply["inlineResults"], undefined);
            assert.equal(floating(freshReply, D), true, "the float persists in the next publication");
            await h.settle();

            // Exactly once: one command position and real outcome, no
            // queue/take lane, and no resend through convergence.
            assert.deepEqual(inlineCommandRecords(h, "toggle-float").map(({ index, position }) => [index, position]),
                [[held, 0]], "the sealed toggle crossed the wire once at position 0");
            assert.equal(inlineCommandRecords(h).length, 1, "no other inline command ever crossed the wire");
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:command op=toggle-float")).length, 1,
                "the adapter accepted one local press");
            assert.equal(takeCalls(h).length, 0, "the recovery stays inline-only");
            assert.equal(queueCalls(h).length, 0, "the adapter never filed a queue command");

            // Same generation, and no hidden refusal, retry, or reset on
            // the held recovery path.
            assert.deepEqual(h.calls.slice(opened.settingsIndex + 1).flatMap((call, offset) =>
                call.method === "DiscoverWorld" && parse(call.payload)["type"] === "handshake"
                    ? [opened.settingsIndex + 1 + offset] : []), [],
            "the ordinary catchup and seal recovery never rotate the generation");
            for (const marker of [
                "omnitiler:world:command-refused", "omnitiler:world:command-busy",
                "omnitiler:world:inline-dropped", "omnitiler:world:inline-batch-failed",
                "omnitiler:world:inline-queue-full", "omnitiler:world:inline-drain-applied",
                "omnitiler:world:inline-retry-unproven", "omnitiler:world:inline-exact-replay",
                "omnitiler:world:inline-definitive-retry", "omnitiler:world:seal-irrecoverable",
                "omnitiler:world:rejected kind=", "omnitiler:world:generation-mismatch",
            ]) {
                assert.equal(h.logs.some((line) => line.includes(marker)), false,
                    `no hidden ${marker}: ${h.logs.filter((line) => line.includes(marker)).slice(-4).join("\n")}`);
            }
        } finally {
            await h.stop();
        }
    });

    it("drops the refused cut alone when the drain is superseded and executes the later seal once", async () => {
        const h = await makeHarness(D, [D, T, EXTERNAL_WIN]);
        try {
            const gen = await discover(h);
            const from = h.calls.length;
            // A state-changing external FIFO: the drain focuses a different
            // window. Activating T while that drain is outstanding supersedes
            // its apply. The refused cut was never admitted, so it drops
            // alone; the later seal reproves and executes in the same
            // generation.
            await queueExternalFocus(h, gen, EXTERNAL_WIN, 128);
            press(h);
            assert.equal(queueCalls(h).length, 0, "an inline press must not file QueueWorldCommand");
            const refused = await awaitDescribeFrom(h, from);
            const frozen = describeEnvelopeAt(h, refused);
            assert.equal(inlineCommands(frozen)?.length, 1, "the refused capture carries the sealed command");
            await h.flushAt(refused);
            const refusal = replyAt(h, refused);
            assert.equal(refusal["outcome"], "rejected");
            assert.equal(refusal["kind"], "queue-full");
            const pendingTake = parse(await h.bridge.send("TakeCommandResult", JSON.stringify({
                v: 4, gen, client: EXTERNAL_CLIENT, clientCmd: "1",
            })));
            assert.equal(pendingTake["outcome"], "pending",
                "the whole-capture refusal drained nothing");

            const drain = await awaitDescribeFrom(h, refused + 1);
            const drainCapture = describeEnvelopeAt(h, drain);
            assert.equal(inlineCommands(drainCapture), null, "the capacity drain is inline-free");

            // A later sealed press is accepted and retains its own proof,
            // but it must not reach the wire while the drain is outstanding.
            activate(h, T);
            press(h);
            h.runTimers();
            await setImmediate();
            assert.deepEqual(h.calls.flatMap((call, index) =>
                index >= drain + 1 && call.method === "DescribeWorld" && !h.answered.has(index) ? [index] : []),
            [], "a later seal waits for the drain apply");
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:command op=toggle-float")).length, 2,
                "both presses were accepted while the drain was owed");

            await h.flushAt(drain);
            const drainReply = replyAt(h, drain);
            assert.equal(drainReply["ready"], true, `drained reply: ${JSON.stringify(drainReply)}`);
            const drainFocus = drainReply["focusRequest"] as Body | null;
            assert.equal(drainFocus?.["target"], EXTERNAL_WIN,
                "the real core drained the external FIFO focus request");
            assert.equal(h.focused.includes(EXTERNAL_WIN), false,
                "the activation superseded the drain, so no native focus actuation may run");
            const staleTrace = "omnitiler:world:stale reason=superseded-during-flight recovery=catchup";
            const drainTrace = "omnitiler:world:inline-drain-unapplied reason=superseded-during-flight recovery=seal-drop";
            const dropTrace = "omnitiler:world:inline-dropped reason=drain-unapplied-superseded-during-flight seal=win-d";
            await until(h, () => h.logs.some((line) => line.includes(dropTrace)),
                "the superseded drain drops the refused cut alone");
            const staleAt = h.logs.findIndex((line) => line.includes(staleTrace));
            const drainAt = h.logs.findIndex((line) => line.includes(drainTrace));
            const dropAt = h.logs.findIndex((line) => line.includes(dropTrace));
            assert.ok(staleAt >= 0 && drainAt > staleAt && dropAt > drainAt,
                `superseded drain trace order: ${h.logs.slice(-12).join("\n")}`);
            assert.equal(h.logs.some((line) => line.includes("omnitiler:world:seal-irrecoverable")), false,
                "the refused un-admitted cut never rotates the generation");
            assert.equal(floating(drainReply, D), false, "the refused toggle never ran");
            assert.equal(floating(drainReply, T), false, "the later toggle had not run under the drain");
            assert.deepEqual(h.calls.flatMap((call, index) =>
                index > drain && call.method === "DiscoverWorld" &&
                parse(call.payload)["type"] === "handshake" ? [index] : []),
            [], "the drop keeps the serving generation");

            // The later seal owes a fresh proof after the drop; the real
            // broker then executes its toggle exactly once in this same
            // generation.
            const tail = await awaitDescribeFrom(h, drain + 1);
            const tailCapture = describeEnvelopeAt(h, tail);
            assert.equal(tailCapture["gen"], gen, "the later seal stays in the serving generation");
            assert.equal(inlineCommands(tailCapture)?.length, 1, "only the later seal rides the fresh capture");
            assert.equal(inlineCommands(tailCapture)?.[0]?.["op"], "toggle-float", "the later seal is the one command");
            assert.ok(h.logs.some((line) => line.includes("inline-retry-proven seal=")),
                "the later seal reproves its cut before the fresh send");
            await h.flushAt(tail);
            const tailReply = replyAt(h, tail);
            assert.equal(tailReply["ready"], true, `later seal reply: ${JSON.stringify(tailReply)}`);
            assert.equal(floating(tailReply, T), true, "the later toggle executed once after its own proof");
            assert.equal(floating(tailReply, D), false, "the refused toggle never ran");
            assertInlineReady(tailReply, [["toggle-float", T]]);
            assert.deepEqual(inlineCommandRecords(h, "toggle-float").map(({ index, position }) =>
                [index, position]), [[refused, 0], [tail, 0]],
            "one accepted tail wire position after the refused cut");
            const sameGenTake = parse(await h.bridge.send("TakeCommandResult", JSON.stringify({
                v: 4, gen, client: EXTERNAL_CLIENT, clientCmd: "1",
            })));
            assert.notEqual(sameGenTake["outcome"], "pending",
                "the drained external FIFO result remains available in the same generation");
            assert.notEqual(sameGenTake["outcome"], "rejected",
                "the external FIFO result stays in the serving generation");

            // The accepted drain leaves one commandless catchup in flight.
            // Settle it before the genuinely fresh coherent press.
            const catchup = await awaitDescribeFrom(h, tail + 1);
            assert.equal(inlineCommands(describeEnvelopeAt(h, catchup)), null,
                "the accepted drain catchup is commandless");
            await h.flushAt(catchup);

            // A genuinely fresh coherent press after the tail toggles the
            // next float state in the still-serving generation.
            const freshFrom = h.calls.length;
            press(h);
            const fresh = await awaitDescribeFrom(h, freshFrom);
            const freshCapture = describeEnvelopeAt(h, fresh);
            assert.equal(freshCapture["gen"], gen, "the fresh press stays in the serving generation");
            assert.equal(inlineCommands(freshCapture)?.length, 1, "the fresh press rides alone");
            await h.flushAt(fresh);
            const freshReply = replyAt(h, fresh);
            assert.equal(floating(freshReply, T), false, "the fresh press toggles the next float state");
            assert.equal(floating(freshReply, D), false, "the refused toggle still never ran");
            assertInlineReady(freshReply, [["toggle-float", T]]);
            assert.equal(takeCalls(h).length, 0, "the whole capacity path stays inline-only");
            assert.equal(queueCalls(h).length, 0, "the whole capacity path stays off the queue lane");
        } finally {
            await h.stop();
        }
    });

    it("drains once for distinct coherent held seals, reproving each just before its own send", async () => {
        const h = await makeHarness(D, [D, T, EXTERNAL_WIN]);
        try {
            const gen = await discover(h);
            // The external FIFO is real, but its focus target is the
            // already-focused press window so the drain apply is
            // subject-neutral to both held seals.
            await queueExternalFocus(h, gen, D, 128);
            const from = h.calls.length;
            press(h);
            // The first seal is already `started` on its in-flight capture,
            // so this same-subject callback forms a second distinct seal
            // instead of extending the first.
            const refused = await awaitDescribeFrom(h, from);
            press(h);
            assert.deepEqual(unhandledDescribes(h, refused + 1), [],
                "the second seal waits behind the in-flight first capture");

            await h.flushAt(refused);
            const refusal = replyAt(h, refused);
            assert.equal(refusal["outcome"], "rejected");
            assert.equal(refusal["kind"], "queue-full");

            const drain = await awaitDescribeFrom(h, refused + 1);
            const drainCapture = describeEnvelopeAt(h, drain);
            assert.equal(drainCapture["gen"], gen);
            assert.equal(inlineCommands(drainCapture), null, "the capacity drain is inline-free");
            await h.flushAt(drain);
            const drainReply = replyAt(h, drain);
            assert.equal(drainReply["ready"], true, `multi-seal drain accepted: ${JSON.stringify(drainReply)}`);
            assert.equal((drainReply["focusRequest"] as Body | null)?.["target"], D,
                "the drain ran the intact external FIFO in the same generation");

            // Both held seals received their first post-drain subject proof;
            // neither is retried until its own fresh send is reproved.
            const appliedAt = h.logs.flatMap((line, index) =>
                line.includes("omnitiler:world:inline-drain-applied") ? [index] : []);
            assert.equal(appliedAt.length, 2, `one first proof per distinct held seal\n${h.logs.slice(-40).join("\n")}`);
            assert.equal(h.logs.some((line) => line.includes("omnitiler:world:inline-drain-unproven")), false);
            assert.equal(h.logs.some((line) => line.includes("omnitiler:world:seal-irrecoverable")), false,
                "the coherent held seals never reset the generation");

            const heldOne = await awaitDescribeFrom(h, drain + 1);
            const heldOneCapture = describeEnvelopeAt(h, heldOne);
            assert.equal(heldOneCapture["gen"], gen);
            assert.equal(inlineCommands(heldOneCapture)?.length, 1, "the first held seal rides alone");
            await h.flushAt(heldOne);
            const heldOneReply = replyAt(h, heldOne);
            assert.equal(heldOneReply["ready"], true);
            assert.equal(floating(heldOneReply, D), true, "the first held seal executed in press order");
            assertInlineReady(heldOneReply, [["toggle-float", D]]);

            const heldTwo = await awaitDescribeFrom(h, heldOne + 1);
            const heldTwoCapture = describeEnvelopeAt(h, heldTwo);
            assert.equal(heldTwoCapture["gen"], gen);
            assert.equal(inlineCommands(heldTwoCapture)?.length, 1, "the second held seal rides alone");
            await h.flushAt(heldTwo);
            const heldTwoReply = replyAt(h, heldTwo);
            assert.equal(heldTwoReply["ready"], true);
            assert.equal(floating(heldTwoReply, D), false, "the second held seal executed once after the first");
            assertInlineReady(heldTwoReply, [["toggle-float", D]]);

            // Distinct wire cuts, exact order, one live outcome each.
            assert.ok(refused < heldOne && heldOne < heldTwo, "distinct ordered capture indexes");
            assert.deepEqual(inlineCommandRecords(h, "toggle-float").map(({ index, position }) =>
                [index, position]), [[refused, 0], [heldOne, 0], [heldTwo, 0]]);
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:command op=toggle-float")).length, 2,
                "two press seals, no duplicate execution");
            const provenAt = h.logs.flatMap((line, index) =>
                line.includes("omnitiler:world:inline-retry-proven") ? [index] : []);
            assert.equal(provenAt.length, 2, "each held seal is reproved before its own send");
            assert.ok(appliedAt[1]! < provenAt[0]!, "both first proofs precede the first retry proof");
            const dispatchAt = (index: number): number => {
                const source = String(describeEnvelopeAt(h, index)["source"]);
                return h.logs.findIndex((line) =>
                    line.includes(`omnitiler:world:dispatch src=${source} `));
            };
            assert.ok(provenAt[0]! < dispatchAt(heldOne), "the first proof is just before its own send");
            assert.ok(dispatchAt(heldOne) < provenAt[1]! && provenAt[1]! < dispatchAt(heldTwo),
                "the second proof follows the first outcome and precedes its own send");

            // The external FIFO drained once, still under the same
            // generation, and no queue/take lane was used for the seals.
            for (const clientCmd of ["1", "128"]) {
                const taken = parse(await h.bridge.send("TakeCommandResult", JSON.stringify({
                    v: 4, gen, client: EXTERNAL_CLIENT, clientCmd,
                })));
                assert.notEqual(taken["outcome"], "pending", `external command ${clientCmd} drained`);
                assert.notEqual(taken["outcome"], "rejected", `external command ${clientCmd} stayed in generation`);
            }
            assert.deepEqual(h.calls.slice(drain + 1).flatMap((call, offset) =>
                call.method === "DiscoverWorld" && parse(call.payload)["type"] === "handshake"
                    ? [drain + 1 + offset] : []), [],
            "ordered held recovery never rotates the generation");
            assert.equal(takeCalls(h).length, 0, "the held seals stay inline-only");
            assert.equal(queueCalls(h).length, 0, "the held seals never file the queue lane");
        } finally {
            await h.stop();
        }
    });

    for (const kind of ["unauthorized", "namespace-unavailable"] as const) {
        it(`releases an observation-only flight after an unbound ${kind} refusal without resetting`, async () => {
            const h = await makeHarness(D, [D, T]);
            try {
                const gen = await discover(h);
                const template = await realUnboundBody(h);
                const from = h.calls.length;
                activate(h, T);
                const observation = await awaitDescribeFrom(h, from);
                const envelope = describeEnvelopeAt(h, observation);
                assert.equal(envelope["gen"], gen);
                assert.equal(inlineCommands(envelope), null);
                deliverDescribe(h, observation, JSON.stringify({ ...template, gen, kind, message: kind }));

                const freshFrom = h.calls.length;
                press(h);
                await driveUntilFloating(h, freshFrom, T);
                assert.equal(h.calls.slice(observation + 1).some((call) =>
                    call.method === "DiscoverWorld" && parse(call.payload)["type"] === "handshake"), false,
                "a commandless refusal does not reset the serving generation");
                const sent = h.calls.slice(freshFrom).find((call) =>
                    call.method === "DescribeWorld" && inlineCommands(parse(call.payload)) !== null);
                assert.ok(sent, "the next press acquired the released flight");
                assert.equal(parse(sent.payload)["gen"], gen);
                assert.equal(queueCalls(h).length, 0);
                assert.equal(takeCalls(h).length, 0);
            } finally {
                await h.stop();
            }
        });

        it(`releases the inline flight after an unbound ${kind} refusal`, async () => {
            const h = await makeHarness(D, [D, T]);
            try {
                const gen = await discover(h);
                // The evaluator cannot run D-Bus auth; namespace-unavailable
                // was observed from the real planner service with no KWin
                // owner (the review's "owner-unresolved" framing). The
                // unauthorized kind is synthetic but rides the same real
                // unbound error_body shape.
                const template = await realUnboundBody(h);
                const from = h.calls.length;
                press(h);
                assert.equal(queueCalls(h).length, 0, "an inline press must not file QueueWorldCommand");
                const first = await awaitDescribeFrom(h, from);
                assert.equal(inlineCommands(describeEnvelopeAt(h, first))?.length, 1);

                const injected = JSON.stringify({ ...template, gen, kind, message: kind });
                deliverDescribe(h, first, injected);
                assert.equal(replyAt(h, first)["source"], "", "the refusal is unbound");

                // A fresh unbound auth refusal is definitive: the planner
                // rejected it before dispatch, so it drops the sealed cut
                // without replay or rediscovery.
                assert.ok(h.logs.some((line) =>
                    line.includes("inline-batch-failed reason=unbound-auth-rejection recovery=seal-drop")),
                "the fresh unbound refusal drops the sealed cut alone");
                assert.equal(h.calls.slice(first + 1).some((call) =>
                    call.method === "DescribeWorld" || call.method === "DiscoverWorld"), false,
                "the definitive refusal neither replays nor rediscoveries");

                // A new press after the unbound rejection is the liveness
                // probe: a leaked inFlight would fence every later capture.
                const freshFrom = h.calls.length;
                activate(h, T);
                press(h);
                await driveUntilFloating(h, freshFrom, T);
                assert.equal(takeCalls(h).length, 0, "unbound recovery stays inline-only");
                assert.equal(queueCalls(h).length, 0, "unbound recovery never files the queue lane");
            } finally {
                await h.stop();
            }
        });
    }

    it("marks a seal parked below a later accepted sealed capture before its fresh send", async () => {
        // The first sealed press starts on its queue-full refusal. A single
        // inline-free drain applies and arms that first seal only. A second
        // seal is then registered before the first seal's retry; a
        // subject-neutral frame event arrives reentrantly after the second
        // seal freezes, so the first retry rides a newer fence. The first
        // sealed acceptance is the only ready acceptance between the second
        // freeze and its fresh send, and must arm its proof.
        const h = await makeHarness(D, [D, T]);
        try {
            const gen = await discover(h);
            // The external FIFO target is the already-focused press window,
            // so the drain remains subject-neutral to both seals.
            await queueExternalFocus(h, gen, D, 128);

            const fromFirst = h.calls.length;
            press(h);
            assert.equal(queueCalls(h).length, 0, "an inline press must not file QueueWorldCommand");
            const refused = await awaitDescribeFrom(h, fromFirst);
            const refusedCapture = describeEnvelopeAt(h, refused);
            assert.equal(refusedCapture["gen"], gen);
            assert.equal(inlineCommands(refusedCapture)?.length, 1, "the refused capture carries the first seal");
            const { reply: refusal } = await deliverRequestedCapture(h, refused);
            assert.equal(refusal["outcome"], "rejected", "the real broker refuses a full-queue capture");
            assert.equal(refusal["kind"], "queue-full");
            const refusedWatermark = String(refusedCapture["nativeInvalid"]);

            // One inline-free drain applies at the press-time fence. It
            // arms the first seal, the only seal that exists so far.
            const drain = await awaitDescribeFrom(h, refused + 1);
            const drainCapture = describeEnvelopeAt(h, drain);
            assert.equal(drainCapture["gen"], gen);
            assert.equal(inlineCommands(drainCapture), null, "the capacity drain is inline-free");
            const { reply: drainReply } = await deliverRequestedCapture(h, drain);
            assert.equal(drainReply["ready"], true,
                `the real broker accepted the drain: ${JSON.stringify(drainReply)}`);
            assert.equal((drainReply["focusRequest"] as Body | null)?.["target"], D,
                "the real broker drained the intact external FIFO");
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:inline-drain-applied seal=")).length, 1,
                "the drain armed the first seal only");
            assert.deepEqual(unhandledDescribes(h, drain + 1), [],
                "the drain apply leaves the first seal retry pending");

            // Register the second seal before the first retry dispatch. The
            // real KWin frame event is delivered from the production command
            // log, exactly where a reentrant signal can arrive during
            // shortcut handling: after the second seal froze, before the
            // outermost press dispatches.
            const t = winById(h, T);
            const pushLog = h.logs.push;
            let reentered = false;
            h.logs.push = (...items: string[]): number => {
                const count = pushLog.apply(h.logs, items);
                if (!reentered && items.some((line) =>
                    line.includes("omnitiler:world:command op=toggle-float") && line.endsWith("depth=2"))) {
                    reentered = true;
                    t.frameGeometry = { ...t.frameGeometry, x: t.frameGeometry.x + 43 };
                    fireWindowSignal(h, T, "frameGeometryChanged");
                }
                return count;
            };
            // Named escape hatch for the test-local log hook teardown; the
            // harness exposes the real production log array by reference.
            const mutableLogs = h.logs as unknown as { push?: (...items: string[]) => number };
            try {
                press(h);
            } finally {
                delete mutableLogs.push;
            }
            assert.equal(reentered, true, "the second press queued before the first retry dispatched");
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:command op=toggle-float")).length, 2,
                "two sealed presses were accepted locally");

            const firstRetry = await awaitDescribeFrom(h, drain + 1);
            const firstRetryCapture = describeEnvelopeAt(h, firstRetry);
            assert.equal(firstRetryCapture["gen"], gen);
            const firstRetryWatermark = String(firstRetryCapture["nativeInvalid"]);
            assert.ok(BigInt(firstRetryWatermark) > BigInt(refusedWatermark),
                "the first seal retry rides the reentrant frame event");
            assert.equal(inlineCommands(firstRetryCapture)?.length, 1, "the first seal retries alone");
            assert.deepEqual(unhandledDescribes(h, firstRetry + 1), [],
                "the second seal waits behind the first retry");

            const writesBeforeFirstReply = h.geometryWrites.length;
            await h.flushAt(firstRetry);
            const firstRetryReply = replyAt(h, firstRetry);
            assert.equal(firstRetryReply["ready"], true,
                `the first seal retry was accepted: ${JSON.stringify(firstRetryReply)}\n${h.logs.slice(-16).join("\n")}`);
            assert.equal(floating(firstRetryReply, D), true, "the first seal executed once");
            assert.equal(h.geometryWrites.length, writesBeforeFirstReply,
                "the retry does not apply the frozen press-time snapshot");

            // The first sealed acceptance advanced the broker floor above
            // the second seal's frozen watermark. No other ready acceptance
            // runs between that reply and the second seal's fresh send, so
            // only the accepted sealed flight can arm its proof.
            const heldSecond = await awaitDescribeFrom(h, firstRetry + 1);
            const heldSecondCapture = describeEnvelopeAt(h, heldSecond);
            assert.equal(heldSecondCapture["gen"], gen);
            const heldSecondWatermark = String(heldSecondCapture["nativeInvalid"]);
            assert.ok(BigInt(heldSecondWatermark) >= BigInt(firstRetryWatermark),
                "the second seal is sent at the sealed acceptance's floor, never below it");
            assert.equal(inlineCommands(heldSecondCapture)?.length, 1, "the second seal rides alone");
            const secondDispatchAt = h.logs.findIndex((line) =>
                line.includes("omnitiler:world:dispatch") && line.includes(String(heldSecondCapture["source"])));
            assert.ok(secondDispatchAt >= 0, "the second seal's dispatch is traced");
            let secondProvenAt = -1;
            for (let at = secondDispatchAt - 1; at >= 0; at -= 1) {
                if ((h.logs[at] as string).includes("omnitiler:world:inline-retry-proven seal=")) {
                    secondProvenAt = at;
                    break;
                }
            }
            assert.ok(secondProvenAt >= 0, `the second seal is reproved before its fresh send\n${h.logs.slice(-16).join("\n")}`);

            await h.flushAt(heldSecond);
            const heldSecondReply = replyAt(h, heldSecond);
            assert.equal(heldSecondReply["ready"], true,
                `second held seal accepted: ${JSON.stringify(heldSecondReply)}\n${h.logs.slice(-16).join("\n")}`);
            assert.equal(floating(heldSecondReply, D), false, "the second seal executed once");
            assertInlineReady(heldSecondReply, [["toggle-float", D]]);
            assert.equal(takeCalls(h).length, 0, "the whole sealing path stays inline-only");
            assert.equal(queueCalls(h).length, 0, "the adapter never filed a queue command");

            assert.deepEqual(inlineCommandRecords(h, "toggle-float").map(({ index, position }) => [index, position]),
                [[refused, 0], [firstRetry, 0], [heldSecond, 0]],
                "the refused first seal, its retry, and the second seal cross once in order");
            assert.deepEqual(h.calls.slice(refused + 1).flatMap((call, offset) =>
                call.method === "DiscoverWorld" && parse(call.payload)["type"] === "handshake"
                    ? [refused + 1 + offset] : []), [],
            "the sealed advance never rotates the generation");
            for (const marker of [
                "omnitiler:world:command-refused", "omnitiler:world:command-busy",
                "omnitiler:world:inline-dropped", "omnitiler:world:inline-batch-failed",
                "omnitiler:world:inline-drain-unapplied", "omnitiler:world:inline-retry-unproven",
                "omnitiler:world:inline-exact-replay", "omnitiler:world:inline-definitive-retry",
                "omnitiler:world:seal-irrecoverable", "omnitiler:world:rejected kind=",
                "omnitiler:world:generation-mismatch",
            ]) {
                assert.equal(h.logs.some((line) => line.includes(marker)), false,
                    `no hidden ${marker}: ${h.logs.filter((line) => line.includes(marker)).slice(-4).join("\n")}`);
            }
        } finally {
            await h.stop();
        }
    });

    it("marks a seal parked across the settings gate when the first capture acceptance advances the floor", async () => {
        // The broker accepts no report before settings. An unsealed intent
        // is filed first, then a sealed press waits behind the same gate.
        // Settings acceptance dispatches the unsealed head as the first
        // capture; its ready acceptance advances the floor above the seal's
        // pre-settings watermark. The held seal must reprove before sending.
        const h = await makeHarness(D, [D, T]);
        try {
            const opened = await beginDiscoveryHandshake(h);
            h.handle.requestFloat();
            press(h);
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:command op=toggle-float")).length, 2,
                "the unsealed intent and the sealed press were accepted locally");
            assert.deepEqual(h.calls.slice(opened.settingsIndex + 1).filter((call) => call.method === "DescribeWorld"), [],
                "both entries wait behind the real settings gate");

            const t = winById(h, T);
            t.frameGeometry = { ...t.frameGeometry, x: t.frameGeometry.x + 31 };
            fireWindowSignal(h, T, "frameGeometryChanged");

            await acceptDiscoverySettings(h, opened.settingsIndex, opened.gen);
            const first = await awaitDescribeFrom(h, opened.settingsIndex + 1);
            const firstCapture = describeEnvelopeAt(h, first);
            assert.equal(firstCapture["gen"], opened.gen, "the first capture stays in the serving generation");
            assert.equal(inlineCommands(firstCapture)?.length, 1,
                "the unsealed intent leads the first post-settings capture");
            const firstWatermark = String(firstCapture["nativeInvalid"]);
            await h.flushAt(first);
            const firstReply = replyAt(h, first);
            assert.equal(firstReply["ready"], true,
                `the first unsealed capture was accepted: ${JSON.stringify(firstReply)}`);
            assert.equal(floating(firstReply, D), true, "the unsealed intent executed once");

            // The seal froze before settings acceptance at the pre-gate
            // watermark. The first capture acceptance advanced the broker
            // floor beyond it, so the frozen binding is stale on the wire.
            const held = await awaitDescribeFrom(h, first + 1);
            const heldCapture = describeEnvelopeAt(h, held);
            assert.equal(heldCapture["gen"], opened.gen);
            assert.equal(inlineCommands(heldCapture)?.length, 1, "the held seal rides its own capture");
            const heldWatermark = String(heldCapture["nativeInvalid"]);
            assert.ok(BigInt(heldWatermark) >= BigInt(firstWatermark),
                "the held seal is sent at the accepted floor, never below it");

            const heldDispatchAt = h.logs.findIndex((line) =>
                line.includes("omnitiler:world:dispatch") && line.includes(String(heldCapture["source"])));
            assert.ok(heldDispatchAt >= 0, "the held seal's dispatch is traced");
            let heldProvenAt = -1;
            for (let at = heldDispatchAt - 1; at >= 0; at -= 1) {
                if ((h.logs[at] as string).includes("omnitiler:world:inline-retry-proven seal=")) {
                    heldProvenAt = at;
                    break;
                }
            }
            assert.ok(heldProvenAt >= 0, `the held seal is reproved before its fresh send\n${h.logs.slice(-16).join("\n")}`);

            const writesBeforeHeldReply = h.geometryWrites.length;
            await h.flushAt(held);
            const heldReply = replyAt(h, held);
            assert.equal(heldReply["ready"], true,
                `the held seal was accepted: ${JSON.stringify(heldReply)}\n${h.logs.slice(-16).join("\n")}`);
            assert.equal(floating(heldReply, D), false, "the held toggle executed exactly once");
            assertInlineReady(heldReply, [["toggle-float", D]]);
            assert.equal(h.geometryWrites.length, writesBeforeHeldReply,
                "the accepted floor rebinding authorizes no native frame write");
            assert.equal(takeCalls(h).length, 0, "the settings-gate recovery stays inline-only");
            assert.equal(queueCalls(h).length, 0, "the adapter never filed a queue command");

            assert.deepEqual(inlineCommandRecords(h, "toggle-float").map(({ index, position }) => [index, position]),
                [[first, 0], [held, 0]],
                "the unsealed head and the held seal cross the wire once in order");
            assert.deepEqual(h.calls.slice(opened.settingsIndex + 1).flatMap((call, offset) =>
                call.method === "DiscoverWorld" && parse(call.payload)["type"] === "handshake"
                    ? [opened.settingsIndex + 1 + offset] : []), [],
            "the settings-gate recovery never rotates the generation");
            for (const marker of [
                "omnitiler:world:command-refused", "omnitiler:world:command-busy",
                "omnitiler:world:inline-dropped", "omnitiler:world:inline-batch-failed",
                "omnitiler:world:inline-queue-full", "omnitiler:world:inline-drain-applied",
                "omnitiler:world:inline-drain-unapplied", "omnitiler:world:inline-retry-unproven",
                "omnitiler:world:inline-exact-replay", "omnitiler:world:inline-definitive-retry",
                "omnitiler:world:seal-irrecoverable", "omnitiler:world:rejected kind=",
                "omnitiler:world:generation-mismatch",
            ]) {
                assert.equal(h.logs.some((line) => line.includes(marker)), false,
                    `no hidden ${marker}: ${h.logs.filter((line) => line.includes(marker)).slice(-4).join("\n")}`);
            }
        } finally {
            await h.stop();
        }
    });

    it("marks a seal parked across a superseded unsealed queue-full drain before its fresh send", async () => {
        // The refused capture is unsealed, so its capacity drain has no seal
        // to reset when a later frame change supersedes the accepted drain
        // apply. The drain acceptance still advanced the broker floor above
        // the seal pressed while the drain was held pre-ready; the unsealed
        // intent retries and takes the definitive second refusal, so only
        // the drain reply can arm the seal's reproof before its fresh send.
        const h = await makeHarness(D, [D, T]);
        try {
            const opened = await beginDiscoveryHandshake(h);
            const screens = h.workspace["screens"] as Array<Record<string, unknown>>;
            const screen = screens[0];
            assert.ok(screen !== undefined, "the fake surface names its active screen");
            const usableGeometry = screen["geometry"];
            await queueExternalFocus(h, opened.gen, D, 128);

            // An unsealed head filed before settings is refused as a whole
            // capture on the full broker queue, so the broker never becomes
            // ready before the capacity drain below.
            h.handle.requestFloat();
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:command op=toggle-float")).length, 1,
                "the unsealed intent was accepted locally");
            assert.deepEqual(h.calls.slice(opened.settingsIndex + 1).filter((call) => call.method === "DescribeWorld"), [],
                "the refused capture waits behind the settings gate");
            const fromRefusal = h.calls.length;
            await acceptDiscoverySettings(h, opened.settingsIndex, opened.gen);
            const refused = await awaitDescribeFrom(h, fromRefusal);
            const refusedCapture = describeEnvelopeAt(h, refused);
            assert.equal(refusedCapture["gen"], opened.gen);
            assert.equal(inlineCommands(refusedCapture)?.length, 1, "the refused capture carries the unsealed intent");
            const { reply: refusal } = await deliverRequestedCapture(h, refused);
            assert.equal(refusal["outcome"], "rejected", "the real broker refuses a full-queue capture");
            assert.equal(refusal["kind"], "queue-full");
            const refusalWatermark = String(refusedCapture["nativeInvalid"]);

            // Make the inline-free drain genuinely pre-ready. It parks on a
            // real bootstrap, which keeps its exact watermark blocked until
            // a native invalidation wakes it.
            screen["geometry"] = { x: 0, y: 0, width: 0, height: 0 };
            const preDrain = await awaitDescribeFrom(h, refused + 1);
            const preDrainCapture = describeEnvelopeAt(h, preDrain);
            assert.equal(inlineCommands(preDrainCapture), null, "the capacity drain is inline-free");
            const { reply: preDrainReply } = await deliverRequestedCapture(h, preDrain);
            assert.equal(preDrainReply["ready"], false,
                `the real broker answered a bootstrap: ${JSON.stringify(preDrainReply)}`);
            assert.equal(h.logs.some((line) => line.includes("omnitiler:world:inline-drain-pre-ready")), true,
                "the drain is held pre-ready");

            // Restore usable readiness before pressing. The press freezes a
            // complete cut at the blocked drain's watermark; its dispatch
            // stays gated because readiness has not advanced yet.
            screen["geometry"] = usableGeometry;
            const fromPress = h.calls.length;
            press(h);
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:command op=toggle-float")).length, 2,
                "the press formed a held seal while the drain was blocked");
            assert.deepEqual(h.calls.slice(fromPress).filter((call) => call.method === "DescribeWorld"), [],
                "the seal cannot dispatch before readiness changes");

            // Native readiness advances and wakes the held drain at a higher
            // fence. It is dispatched inline-free, then superseded by a
            // second subject-neutral frame change while its flight is open.
            const t = winById(h, T);
            t.frameGeometry = { ...t.frameGeometry, x: t.frameGeometry.x + 37 };
            fireWindowSignal(h, T, "frameGeometryChanged");
            const drain = await awaitDescribeFrom(h, preDrain + 1);
            const drainCapture = describeEnvelopeAt(h, drain);
            assert.equal(drainCapture["gen"], opened.gen);
            assert.equal(inlineCommands(drainCapture), null, "the readiness drain is inline-free");
            const drainWatermark = String(drainCapture["nativeInvalid"]);
            assert.ok(BigInt(drainWatermark) > BigInt(refusalWatermark),
                "the readiness drain rides the native invalidation");
            assert.ok(BigInt(drainWatermark) > BigInt(String(preDrainCapture["nativeInvalid"])),
                "the drain watermark advanced past the blocked bootstrap");

            t.frameGeometry = { ...t.frameGeometry, x: t.frameGeometry.x + 41 };
            fireWindowSignal(h, T, "frameGeometryChanged");
            const { reply: drainReply } = await deliverRequestedCapture(h, drain);
            assert.equal(drainReply["ready"], true,
                `the real broker accepted the readiness drain: ${JSON.stringify(drainReply)}`);
            assert.equal((drainReply["focusRequest"] as Body | null)?.["target"], D,
                "the real broker drained the intact external FIFO");
            assert.equal(h.logs.some((line) => line.includes(
                "omnitiler:world:inline-drain-unapplied reason=superseded-during-flight recovery=fresh-capture")),
            true, "the accepted drain was superseded and its unsealed intent resumed fresh");
            assert.equal(h.logs.some((line) => line.includes(
                "omnitiler:world:stale reason=superseded-during-flight recovery=catchup")),
            true, "the superseded drain reports its stale apply");
            assert.equal(h.logs.some((line) => line.includes("omnitiler:world:seal-irrecoverable")), false,
                "an unsealed drain supersession never resets the generation");

            // The retained unsealed intent retries fresh above the drain
            // watermark. A real second queue-full is definitive, but a real
            // refill would leave the broker FIFO full; releasing it would
            // need another accepted capture, which would itself arm the held
            // seal and mask the drain reply's mark. Inject the broker's own
            // queue-full verdict for this exact capture binding instead: the
            // queue stays empty, so the seal's fresh send below is judged by
            // a real broker acceptance with no intervening ready acceptance.
            const retry = await awaitDescribeFrom(h, drain + 1);
            const retryCapture = describeEnvelopeAt(h, retry);
            assert.equal(retryCapture["gen"], opened.gen);
            assert.equal(inlineCommands(retryCapture)?.length, 1, "the unsealed intent retried");
            const retryWatermark = String(retryCapture["nativeInvalid"]);
            assert.ok(BigInt(retryWatermark) > BigInt(refusalWatermark),
                "the retry rides the drain acceptance's higher floor");
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:inline-accepted")).length, 0,
                "no ready acceptance intervenes after the drain");
            assert.equal(refusal["outcome"], "rejected");
            assert.equal(refusal["kind"], "queue-full");
            deliverDescribe(h, retry, JSON.stringify({
                ...refusal,
                source: String(retryCapture["source"]),
                nativeInvalid: retryWatermark,
                gen: opened.gen,
            }));
            const retryReply = replyAt(h, retry);
            assert.equal(retryReply["outcome"], "rejected");
            assert.equal(retryReply["kind"], "queue-full");
            assert.equal(h.logs.some((line) => line.includes(
                "omnitiler:world:inline-dropped reason=queue-full-second")), true,
                "the second queue-full drops the unsealed tail");

            // The seal was pressed while the drain was blocked at the
            // pre-drain watermark. The accepted drain advanced the broker
            // floor above it; no later ready capture did, so the drain
            // reply alone must have armed its proof.
            const held = await awaitDescribeFrom(h, retry + 1);
            const heldCapture = describeEnvelopeAt(h, held);
            assert.equal(heldCapture["gen"], opened.gen);
            assert.equal(inlineCommands(heldCapture)?.length, 1, "the held seal rides its own capture");
            const heldWatermark = String(heldCapture["nativeInvalid"]);
            assert.ok(BigInt(heldWatermark) >= BigInt(retryWatermark),
                "the held seal is sent at the drain acceptance's floor, never below it");
            const heldDispatchAt = h.logs.findIndex((line) =>
                line.includes("omnitiler:world:dispatch") && line.includes(String(heldCapture["source"])));
            assert.ok(heldDispatchAt >= 0, "the held seal's dispatch is traced");
            let heldProvenAt = -1;
            for (let at = heldDispatchAt - 1; at >= 0; at -= 1) {
                if ((h.logs[at] as string).includes("omnitiler:world:inline-retry-proven seal=")) {
                    heldProvenAt = at;
                    break;
                }
            }
            assert.ok(heldProvenAt >= 0, `the held seal is reproved before its fresh send\n${h.logs.slice(-16).join("\n")}`);

            await h.flushAt(held);
            const heldReply = replyAt(h, held);
            assert.equal(heldReply["ready"], true,
                `the held seal was accepted: ${JSON.stringify(heldReply)}\n${h.logs.slice(-16).join("\n")}`);
            assert.equal(floating(heldReply, D), true, "the held toggle executed exactly once");
            assertInlineReady(heldReply, [["toggle-float", D]]);
            assert.equal(takeCalls(h).length, 0, "the whole recovery stays inline-only");
            assert.equal(queueCalls(h).length, 0, "the adapter never filed a queue command");

            assert.deepEqual(inlineCommandRecords(h, "toggle-float").map(({ index, position }) => [index, position]),
                [[refused, 0], [retry, 0], [held, 0]],
                "the refused intent, its definitive second refusal, and the seal are recorded once in order");
            assert.deepEqual(h.calls.slice(fromRefusal).flatMap((call, offset) =>
                call.method === "DiscoverWorld" && parse(call.payload)["type"] === "handshake"
                    ? [fromRefusal + offset] : []), [],
            "the superseded drain never rotates the generation");
            for (const marker of [
                "omnitiler:world:command-refused", "omnitiler:world:command-busy",
                "omnitiler:world:inline-batch-failed",
                "omnitiler:world:inline-drain-applied", "omnitiler:world:inline-retry-unproven",
                "omnitiler:world:inline-exact-replay", "omnitiler:world:inline-definitive-retry",
                "omnitiler:world:seal-irrecoverable", "omnitiler:world:rejected kind=",
                "omnitiler:world:generation-mismatch",
            ]) {
                assert.equal(h.logs.some((line) => line.includes(marker)), false,
                    `no hidden ${marker}: ${h.logs.filter((line) => line.includes(marker)).slice(-4).join("\n")}`);
            }
        } finally {
            await h.stop();
        }
    });

    it("reproves a held seal after a pre-ready all-not-run batch exhausts above its fence", async () => {
        // An unsealed head and a sealed press wait behind real settings at
        // one fence. A benign frame invalidation moves the local fence above
        // the seal's press-time cut, then a transient unusable screen makes
        // the first capture a genuine pre-ready bootstrap: the broker accepts
        // it and raises its native watermark floor while every inline entry
        // stays not-run. Two bounded definitive retries exhaust the unsealed
        // batch. Those pre-ready acceptances are the only broker acceptances
        // before the held seal's fresh send; no ready reply and no seal-drop
        // helper arms its proof.
        const h = await makeHarness(D, [D, T]);
        try {
            const opened = await beginDiscoveryHandshake(h);
            h.handle.requestFloat();
            press(h);
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:command op=toggle-float")).length, 2,
                "the unsealed intent and the sealed press were accepted locally");
            assert.deepEqual(h.calls.slice(opened.settingsIndex + 1).filter((call) => call.method === "DescribeWorld"), [],
                "both entries wait behind the real settings gate");

            // A subject-neutral native invalidation moves the fence above
            // both press-time cuts.
            const t = winById(h, T);
            t.frameGeometry = { ...t.frameGeometry, x: t.frameGeometry.x + 19 };
            fireWindowSignal(h, T, "frameGeometryChanged");

            // One transiently unusable screen makes the first post-settings
            // capture a genuine pre-ready report.
            const screens = h.workspace["screens"] as Array<Record<string, unknown>>;
            const screen = screens[0];
            assert.ok(screen !== undefined, "the fake surface names its active screen");
            const usableGeometry = screen["geometry"];
            screen["geometry"] = { x: 0, y: 0, width: 0, height: 0 };

            await acceptDiscoverySettings(h, opened.settingsIndex, opened.gen);
            const first = await awaitDescribeFrom(h, opened.settingsIndex + 1);
            const firstCapture = describeEnvelopeAt(h, first);
            assert.equal(firstCapture["gen"], opened.gen);
            assert.equal(inlineCommands(firstCapture)?.length, 1, "the unsealed intent leads the first capture");
            const firstScreens = (firstCapture["report"] as Body)["screens"] as Body[];
            assert.equal(firstScreens[0]?.["complete"], false,
                "the producer screen fact is genuinely pre-ready");
            const acceptedFloor = String(firstCapture["nativeInvalid"]);

            // Every bootstrap reply is a real ready:false all-not-run
            // acceptance at the same raised floor.
            const { reply: firstBootstrap } = await deliverRequestedCapture(h, first);
            assert.equal(firstBootstrap["ready"], false, "the broker accepted a bootstrap");
            assert.deepEqual(firstBootstrap["inlineResults"], [{ outcome: "not-run" }]);

            const retries: number[] = [];
            let previous = first;
            for (let attempt = 1; attempt <= 2; attempt += 1) {
                const retry = await awaitDescribeFrom(h, previous + 1);
                const capture = describeEnvelopeAt(h, retry);
                assert.notEqual(capture["source"], describeEnvelopeAt(h, previous)["source"],
                    `pre-ready retry ${attempt} mints a fresh source`);
                assert.equal(String(capture["nativeInvalid"]), acceptedFloor,
                    "a definitive retry reuses the accepted binding");
                assert.deepEqual(capture["report"], firstCapture["report"],
                    "the frozen pre-ready report is retained");
                assert.deepEqual(inlineCommands(capture), inlineCommands(firstCapture),
                    "the frozen array is retained");
                const { reply } = await deliverRequestedCapture(h, retry);
                assert.equal(reply["ready"], false);
                assert.deepEqual(reply["inlineResults"], [{ outcome: "not-run" }]);
                retries.push(retry);
                previous = retry;
            }
            assert.equal(
                h.logs.filter((line) => line.includes("omnitiler:world:inline-definitive-retry attempt=")).length, 2,
                "both definitive retries ran");
            assert.equal(h.logs.some((line) => line.includes(
                "omnitiler:world:inline-dropped reason=definitive-retry-exhausted count=1")), true,
            "the unsealed head drops after its bounded retries");

            // Readiness recovers before the held seal's proof; no broker
            // capture is sent between the exhausted tail and the seal.
            screen["geometry"] = usableGeometry;
            const held = await awaitDescribeFrom(h, previous + 1);
            const heldCapture = describeEnvelopeAt(h, held);
            assert.equal(heldCapture["gen"], opened.gen);
            assert.equal(String(heldCapture["nativeInvalid"]), acceptedFloor,
                "the held seal is sent at the accepted bootstrap floor");
            assert.equal(inlineCommands(heldCapture)?.length, 1, "the held seal rides its own capture");
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:inline-accepted")).length, 0,
                "no ready acceptance intervenes before the seal");
            assert.equal(h.logs.some((line) =>
                line.includes("omnitiler:world:inline-dropped") && line.includes("seal=")), false,
            "no seal-drop helper arms the proof");
            const provenAt = h.logs.findIndex((line) => line.includes("omnitiler:world:inline-retry-proven seal="));
            const dispatchAt = h.logs.findIndex((line) =>
                line.includes("omnitiler:world:dispatch") && line.includes(String(heldCapture["source"])));
            assert.ok(provenAt >= 0 && dispatchAt >= 0 && provenAt < dispatchAt,
                `the held seal is reproved before its fresh send\n${h.logs.slice(-16).join("\n")}`);

            await h.flushAt(held);
            const heldReply = replyAt(h, held);
            assert.notEqual(heldReply["outcome"], "rejected",
                `the held seal must not be refused: ${JSON.stringify(heldReply)}`);
            assert.equal(heldReply["ready"], true, `held reply: ${JSON.stringify(heldReply)}`);
            assert.equal(heldReply["gen"], opened.gen);
            assert.equal(floating(heldReply, D), true, "the held toggle executed once");
            assertInlineReady(heldReply, [["toggle-float", D]]);
            assert.equal(h.logs.some((line) => line.includes("rejected kind=stale-watermark")), false,
                "the accepted floor never refuses the held seal as stale");
            assert.equal(h.logs.some((line) => line.includes("omnitiler:world:seal-irrecoverable")), false);
            assert.equal(takeCalls(h).length, 0, "the whole recovery stays inline-only");
            assert.equal(queueCalls(h).length, 0, "the adapter never filed a queue command");
            assert.deepEqual(inlineCommandRecords(h, "toggle-float").map(({ index, position }) => [index, position]),
                [[first, 0], [retries[0] as number, 0], [retries[1] as number, 0], [held, 0]],
                "the unsealed head and retries stay not-run; the held seal executes once");
            assert.deepEqual(h.calls.slice(opened.settingsIndex + 1).flatMap((call, offset) =>
                call.method === "DiscoverWorld" && parse(call.payload)["type"] === "handshake"
                    ? [opened.settingsIndex + 1 + offset] : []), [],
            "the pre-ready recovery never rotates the generation");
        } finally {
            await h.stop();
        }
    });

    it("reproves a held seal after a genuine pre-ready inline-free drain reply above its fence", async () => {
        // Queue-full refusals are injected while the external FIFO stays
        // empty: the one genuine inline-free capacity drain below is a real
        // broker pre-ready bootstrap, so its acceptance alone advances the
        // real floor above the held seal's frozen cut. Drain refusals and the
        // unsealed tail's second queue-full then clear the adapter's drain
        // state without any ready acceptance or seal-drop helper.
        const h = await makeHarness(D, [D, T]);
        try {
            const opened = await beginDiscoveryHandshake(h);
            h.handle.requestFloat();
            press(h);
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:command op=toggle-float")).length, 2,
                "the unsealed intent and the sealed press were accepted locally");
            assert.deepEqual(h.calls.slice(opened.settingsIndex + 1).filter((call) => call.method === "DescribeWorld"), [],
                "both entries wait behind the real settings gate");

            await acceptDiscoverySettings(h, opened.settingsIndex, opened.gen);
            const refused = await awaitDescribeFrom(h, opened.settingsIndex + 1);
            const refusedCapture = describeEnvelopeAt(h, refused);
            assert.equal(inlineCommands(refusedCapture)?.length, 1, "the unsealed intent leads the first capture");
            const frozenFence = String(refusedCapture["nativeInvalid"]);
            deliverBoundRejection(h, refused, "queue-full", "command queue is full");
            assert.equal(h.logs.some((line) => line.includes("omnitiler:world:inline-queue-full drain=owed")), true,
                "the refusal owes one inline-free capacity drain");

            // A subject-neutral native invalidation moves the fence above the
            // held seal's press-time cut; one transient unusable screen makes
            // the capacity drain genuinely pre-ready.
            const t = winById(h, T);
            t.frameGeometry = { ...t.frameGeometry, x: t.frameGeometry.x + 23 };
            fireWindowSignal(h, T, "frameGeometryChanged");
            const screens = h.workspace["screens"] as Array<Record<string, unknown>>;
            const screen = screens[0];
            assert.ok(screen !== undefined, "the fake surface names its active screen");
            const usableGeometry = screen["geometry"];
            screen["geometry"] = { x: 0, y: 0, width: 0, height: 0 };

            const preDrain = await awaitDescribeFrom(h, refused + 1);
            const preDrainCapture = describeEnvelopeAt(h, preDrain);
            assert.equal(inlineCommands(preDrainCapture), null, "the capacity drain is inline-free");
            const preDrainScreens = (preDrainCapture["report"] as Body)["screens"] as Body[];
            assert.equal(preDrainScreens[0]?.["complete"], false,
                "the capacity drain screen fact is genuinely pre-ready");
            const drainFence = String(preDrainCapture["nativeInvalid"]);
            assert.ok(BigInt(drainFence) > BigInt(frozenFence),
                "the drain rides a fence above the held seal's frozen cut");
            const { reply: preDrainReply } = await deliverRequestedCapture(h, preDrain);
            assert.equal(preDrainReply["ready"], false,
                `the real broker answered a bootstrap: ${JSON.stringify(preDrainReply)}`);
            assert.equal(preDrainReply["inlineResults"], undefined);
            assert.equal(h.logs.some((line) => line.includes("omnitiler:world:inline-drain-pre-ready")), true,
                "the drain is held pre-ready");

            // A fresh drain at the next fence is refused queue-full three
            // times. These injected refusals resolve the unsealed drain
            // without a ready apply; only the bootstrap above was accepted.
            t.frameGeometry = { ...t.frameGeometry, x: t.frameGeometry.x + 29 };
            fireWindowSignal(h, T, "frameGeometryChanged");
            let previous = preDrain;
            for (let attempt = 1; attempt <= 3; attempt += 1) {
                const drain = await awaitDescribeFrom(h, previous + 1);
                assert.equal(inlineCommands(describeEnvelopeAt(h, drain)), null, "a drain retry is inline-free");
                deliverBoundRejection(h, drain, "queue-full", "command queue is full");
                previous = drain;
            }
            assert.equal(h.logs.some((line) => line.includes(
                "omnitiler:world:inline-drain-unapplied reason=drain-queue-full recovery=fresh-capture")), true,
            "the unsealed drain clears after its bounded refusals");

            const retry = await awaitDescribeFrom(h, previous + 1);
            const retryCapture = describeEnvelopeAt(h, retry);
            assert.equal(inlineCommands(retryCapture)?.length, 1, "the unsealed intent retries fresh");
            deliverBoundRejection(h, retry, "queue-full", "command queue is full");
            assert.equal(h.logs.some((line) => line.includes(
                "omnitiler:world:inline-dropped reason=queue-full-second")), true,
            "the second queue-full drops the unsealed tail alone");

            // Readiness recovers before the held seal's proof. No ready
            // acceptance and no seal-drop helper runs between the bootstrap
            // drain reply and this send.
            screen["geometry"] = usableGeometry;
            const held = await awaitDescribeFrom(h, retry + 1);
            const heldCapture = describeEnvelopeAt(h, held);
            assert.equal(heldCapture["gen"], opened.gen);
            assert.ok(BigInt(String(heldCapture["nativeInvalid"])) >= BigInt(drainFence),
                "the held seal is sent at or above the accepted drain floor");
            assert.equal(inlineCommands(heldCapture)?.length, 1, "the held seal rides its own capture");
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:inline-accepted")).length, 0,
                "no ready acceptance intervenes before the seal");
            assert.equal(h.logs.some((line) =>
                line.includes("omnitiler:world:inline-dropped") && line.includes("seal=")), false,
            "no seal-drop helper arms the proof");
            const provenAt = h.logs.findIndex((line) => line.includes("omnitiler:world:inline-retry-proven seal="));
            const dispatchAt = h.logs.findIndex((line) =>
                line.includes("omnitiler:world:dispatch") && line.includes(String(heldCapture["source"])));
            assert.ok(provenAt >= 0 && dispatchAt >= 0 && provenAt < dispatchAt,
                `the held seal is reproved before its fresh send\n${h.logs.slice(-16).join("\n")}`);

            await h.flushAt(held);
            const heldReply = replyAt(h, held);
            assert.notEqual(heldReply["outcome"], "rejected",
                `the held seal must not be refused: ${JSON.stringify(heldReply)}`);
            assert.equal(heldReply["ready"], true, `held reply: ${JSON.stringify(heldReply)}`);
            assert.equal(floating(heldReply, D), true, "the held toggle executed once");
            assertInlineReady(heldReply, [["toggle-float", D]]);
            assert.equal(h.logs.some((line) => line.includes("rejected kind=stale-watermark")), false);
            assert.equal(h.logs.some((line) => line.includes("omnitiler:world:seal-irrecoverable")), false);
            assert.equal(takeCalls(h).length, 0, "the whole recovery stays inline-only");
            assert.equal(queueCalls(h).length, 0, "the adapter never filed a queue command");
            assert.deepEqual(inlineCommandRecords(h, "toggle-float").map(({ index, position }) => [index, position]),
                [[refused, 0], [retry, 0], [held, 0]],
                "the refused intent, its definitive second refusal, and the seal are recorded once in order");
            assert.deepEqual(h.calls.slice(refused + 1).flatMap((call, offset) =>
                call.method === "DiscoverWorld" && parse(call.payload)["type"] === "handshake"
                    ? [refused + 1 + offset] : []), [],
            "the drain recovery never rotates the generation");
        } finally {
            await h.stop();
        }
    });

    it("marks a seal parked below a bound admitted stale-rev reply before its fresh send", async () => {
        // The real broker never repeats a revision, so the first seal's retry
        // reply is delivered as the broker's own valid ready body with the
        // previously accepted rev restored (the higher native watermark is
        // retained). The exact ready outcomes still prove admission, so the
        // adapter retires that batch without rerun. The second seal froze
        // below the retry's fence; no other acceptance and no drop helper
        // runs before its fresh send.
        const h = await makeHarness(D, [D, T]);
        try {
            const gen = await discover(h);
            await queueExternalFocus(h, gen, D, 128);

            const fromFirst = h.calls.length;
            press(h);
            const refused = await awaitDescribeFrom(h, fromFirst);
            const refusedCapture = describeEnvelopeAt(h, refused);
            assert.equal(inlineCommands(refusedCapture)?.length, 1, "the refused capture carries the first seal");
            const { reply: refusal } = await deliverRequestedCapture(h, refused);
            assert.equal(refusal["outcome"], "rejected");
            assert.equal(refusal["kind"], "queue-full");

            const drain = await awaitDescribeFrom(h, refused + 1);
            assert.equal(inlineCommands(describeEnvelopeAt(h, drain)), null, "the capacity drain is inline-free");
            const { reply: drainReply } = await deliverRequestedCapture(h, drain);
            assert.equal(drainReply["ready"], true, `drain accepted: ${JSON.stringify(drainReply)}`);
            const lastAcceptedRev = String(drainReply["rev"]);

            // The second press freezes before a reentrant frame invalidation;
            // the first seal's retry then dispatches at the newer fence.
            const t = winById(h, T);
            const pushLog = h.logs.push;
            let reentered = false;
            h.logs.push = (...items: string[]): number => {
                const count = pushLog.apply(h.logs, items);
                if (!reentered && items.some((line) =>
                    line.includes("omnitiler:world:command op=toggle-float") && line.endsWith("depth=2"))) {
                    reentered = true;
                    t.frameGeometry = { ...t.frameGeometry, x: t.frameGeometry.x + 43 };
                    fireWindowSignal(h, T, "frameGeometryChanged");
                }
                return count;
            };
            const mutableLogs = h.logs as unknown as { push?: (...items: string[]) => number };
            try {
                press(h);
            } finally {
                delete mutableLogs.push;
            }
            assert.equal(reentered, true, "the second press queued before the first retry dispatched");

            const firstRetry = await awaitDescribeFrom(h, drain + 1);
            const firstRetryCapture = describeEnvelopeAt(h, firstRetry);
            assert.equal(inlineCommands(firstRetryCapture)?.length, 1, "the first seal retries");
            const firstRetryWatermark = String(firstRetryCapture["nativeInvalid"]);

            // The real broker admits the retry; the delivered reply repeats
            // the previously accepted rev at the same exact binding.
            const realRaw = await h.bridge.send("DescribeWorld", (h.calls[firstRetry] as CapturedCall).payload);
            const realReply = parse(realRaw);
            assert.equal(realReply["ready"], true, "the real broker admitted the retry");
            assert.ok(BigInt(String(realReply["rev"])) > BigInt(lastAcceptedRev),
                "the broker's own reply advances the publication");
            deliverDescribe(h, firstRetry, JSON.stringify({ ...realReply, rev: lastAcceptedRev }));
            assert.equal(h.logs.some((line) => line.includes(
                "omnitiler:world:inline-admitted-stale reason=stale-rev count=1")), true,
            "the exact outcomes prove admission despite the repeated rev");

            // No later acceptance runs before the second seal's proof/send.
            assert.equal(h.logs.filter((line) => line.includes("omnitiler:world:inline-accepted")).length, 0,
                "the repeated rev never reaches the ready apply path");
            const held = await awaitDescribeFrom(h, firstRetry + 1);
            const heldCapture = describeEnvelopeAt(h, held);
            assert.equal(heldCapture["gen"], gen);
            assert.ok(BigInt(String(heldCapture["nativeInvalid"])) >= BigInt(firstRetryWatermark),
                "the second seal is sent at the admitted reply's floor");
            assert.equal(inlineCommands(heldCapture)?.length, 1, "the second seal rides alone");
            assert.equal(h.logs.some((line) =>
                line.includes("omnitiler:world:inline-dropped") && line.includes("seal=")), false,
            "no seal-drop helper arms the proof");
            const provenAt = h.logs.findIndex((line) => line.includes("omnitiler:world:inline-retry-proven seal="));
            const dispatchAt = h.logs.findIndex((line) =>
                line.includes("omnitiler:world:dispatch") && line.includes(String(heldCapture["source"])));
            assert.ok(provenAt >= 0 && dispatchAt >= 0 && provenAt < dispatchAt,
                `the second seal is reproved before its fresh send\n${h.logs.slice(-16).join("\n")}`);

            await h.flushAt(held);
            const heldReply = replyAt(h, held);
            assert.notEqual(heldReply["outcome"], "rejected",
                `the second seal must not be refused: ${JSON.stringify(heldReply)}`);
            assert.equal(heldReply["ready"], true, `held reply: ${JSON.stringify(heldReply)}`);
            assert.equal(floating(heldReply, D), false, "the second seal executed once");
            assertInlineReady(heldReply, [["toggle-float", D]]);
            assert.equal(h.logs.some((line) => line.includes("rejected kind=stale-watermark")), false);
            assert.equal(h.logs.some((line) => line.includes("omnitiler:world:seal-irrecoverable")), false);
            assert.equal(takeCalls(h).length, 0, "the whole recovery stays inline-only");
            assert.equal(queueCalls(h).length, 0, "the adapter never filed a queue command");
            assert.deepEqual(inlineCommandRecords(h, "toggle-float").map(({ index, position }) => [index, position]),
                [[refused, 0], [firstRetry, 0], [held, 0]],
                "the refused first seal, its admitted retry, and the second seal cross once in order");
            assert.deepEqual(h.calls.slice(refused + 1).flatMap((call, offset) =>
                call.method === "DiscoverWorld" && parse(call.payload)["type"] === "handshake"
                    ? [refused + 1 + offset] : []), [],
            "the admitted stale reply never rotates the generation");
        } finally {
            await h.stop();
        }
    });
});
