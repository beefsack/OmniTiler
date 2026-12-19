// Stale capture-outcome regression (strict v4, sole broker): a delayed
// old-generation DescribeWorld reply after a lifetime rotation must no-op.
// It never actuates, never clears or settles the newer flight, and never
// wedges later captures. Local command production rides the capture-local
// inline lane, so the stale payload under test is a bound ready reply with
// positional inlineResults rather than the retired requester lanes. The
// wait lane's generation-mismatch keeps the authentic broker refusal shape
// (`source:""`, `nativeInvalid:"0"`). Offline only: scripted in-memory
// transport, no D-Bus, no KWin.
//
// The external QueueWorldCommand/TakeCommandResult requester namespace is
// unchanged for other senders: stale-generation refusal, the clean restart
// of the per-client command namespace, and non-collection of the new
// namespace's work stay covered by named Rust broker tests
// (tiler-broker/src/world_broker/command_tests.rs
// `stale_queue_and_take_refuse_before_touching_state` and the stale queue/
// take flow in tiler-broker/tests/world_service_flow.rs).
//
// STRICT V4 SYNTHETIC replies (hand-authored inline, never real-core
// output): the handshake/settings bootstrap binds the producer adapter
// lifetime, captures echo source correlation with an independent broker
// obs, and inline outcomes are positional siblings of the capture reply.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { startWorldAdapterEntry, type WorldEntryHandle } from "../src/world-entry";
import { isCoreWorldReply, parseWorldReply } from "../../ts/world-client/src/index";
import { DISABLED_PRESENTATION } from "./world-wire-harness";

interface FakeDesktop {
    id: string;
}

interface Flow {
    handle: WorldEntryHandle;
    calls: Call[];
    timers: unknown[];
    world: { geometryWrites: string[] };
    logs: string[];
}

const desk = (id: string): FakeDesktop => ({ id });

function windowRow(frame: [number, number, number, number]): Record<string, unknown> {
    return {
        win: "win-a", out: "out", ws: "ws1",
        alloc: [...frame], frame: [...frame],
        frame_auth: "controlled", frame_hold: "",
        member_auth: "controlled", member_hold: "",
        frame_op: "",
        floating: false, float_origin: "",
        cmdSeq: null,
        visibility: null, visibility_auth: "untouched", visibility_hold: "",
        state: [],
    };
}

function makeSurface() {
    const ws1 = desk("ws1");
    const ws2 = desk("ws2");
    const wins = [
        {
            internalId: "win-a", normalWindow: true, managed: true, deleted: false, transient: false, transientFor: null, dialog: false, modal: false, wantsInput: true,
            frameGeometry: { x: 0, y: 0, width: 200, height: 200 },
            output: { name: "out" }, desktops: [ws1],
            minimized: false, hidden: false, fullscreen: false, maximized: false, sticky: false,
            keepAbove: false, keepBelow: false, minSize: null, maxSize: null,
        },
    ];
    const screens = [{ name: "out", geometry: { x: 0, y: 0, width: 1920, height: 1080 } }];
    const desktops = [ws1, ws2];
    const world = {
        screens, desktops, wins,
        activeScreen: { name: "out" },
        activeWindow: wins[0] as unknown,
        currentDesktop: ws1,
        geometryWrites: [] as string[],
    };
    for (const w of wins) {
        let frame = w.frameGeometry;
        Object.defineProperty(w, "frameGeometry", {
            configurable: true,
            get: () => frame,
            set: (rect: { x: number; y: number; width: number; height: number }) => {
                frame = rect;
                world.geometryWrites.push(`${w.internalId}@${rect.x},${rect.y},${rect.width},${rect.height}`);
                return true;
            },
        });
    }
    const surface = {
        windowList: () => world.wins,
        screens: world.screens,
        desktops: world.desktops,
        activeScreen: world.activeScreen,
        cursorPos: { x: 2, y: 100 },
        get activeWindow() {
            return world.activeWindow;
        },
        set activeWindow(ref: unknown) {
            world.activeWindow = ref;
        },
        get currentDesktop() {
            return world.currentDesktop;
        },
        set currentDesktop(ref: unknown) {
            world.currentDesktop = ref as FakeDesktop;
        },
        clientArea: () => ({ x: 0, y: 0, width: 800, height: 600 }),
        currentDesktopForScreen: () => world.currentDesktop,
        setCurrentDesktopForScreen: (deskRef: unknown) => {
            world.currentDesktop = deskRef as FakeDesktop;
        },
        sendClientToScreen: () => undefined,
        createDesktop: () => null as unknown as object,
        removeDesktop: () => undefined,
    };
    return { surface, world };
}

interface Call {
    method: string;
    payload: string;
    callback: (reply: unknown) => void;
}

function startFlow() {
    const { surface, world } = makeSurface();
    const calls: Call[] = [];
    const timers: Array<{ delay: number; cb: () => void }> = [];
    const logs: string[] = [];
    const handle = startWorldAdapterEntry({
        options: { perOutputVirtualDesktops: true },
        workspace: surface,
        owner: "owner-a",
        adapter: "test-adapter",
        callDbus: (_s, _p, _i, method, payload, callback) => {
            calls.push({ method, payload, callback });
        },
        scheduleOnce: (delay, cb) => {
            timers.push({ delay, cb });
            return () => undefined;
        },
        log: (message: string) => {
            logs.push(message);
        },
        gestureActive: () => false,
        registerShortcutFn: () => true,
        readWorkspaceModeFn: () => "per-output-local",
    });
    assert.ok(handle !== null);
    return { handle: handle as NonNullable<typeof handle>, calls, timers, world, logs };
}

function lastCall(calls: Call[], method: string): Call {
    const call = [...calls].reverse().find((c) => c.method === method);
    assert.ok(call !== undefined, `expected ${method}`);
    return call as Call;
}

function runTimers(flow: Flow): void {
    for (let i = 0; i < flow.timers.length; i += 1) {
        const t = flow.timers[i] as { delay: number; cb: () => void };
        if (t.delay <= 120) {
            flow.timers.splice(i, 1);
            i -= 1;
            t.cb();
        }
    }
}

function answerHandshake(flow: Flow, gen: string): void {
    const disc = [...flow.calls].reverse().find((c) => {
        if (c.method !== "DiscoverWorld") {
            return false;
        }
        try {
            return (JSON.parse(c.payload) as Record<string, unknown>)["type"] === "handshake";
        } catch {
            return false;
        }
    });
    assert.ok(disc !== undefined, "expected DiscoverWorld/handshake");
    const req = (JSON.parse(disc.payload) as Record<string, unknown>)["req"] as string;
    disc.callback(JSON.stringify({
        type: "handshake-reply", v: 4, adapter: "test-adapter", req,
        ready: false, kind: "", gen,
    }));
}

function answerSettings(flow: Flow, gen: string): void {
    const found = [...flow.calls].reverse().find((c) => {
        if (c.method !== "DiscoverWorld") {
            return false;
        }
        try {
            return (JSON.parse(c.payload) as Record<string, unknown>)["type"] === "settings";
        } catch {
            return false;
        }
    });
    assert.ok(found !== undefined, "expected DiscoverWorld/settings");
    const body = JSON.parse(found.payload) as Record<string, unknown>;
    found.callback(JSON.stringify({
        type: "settings-reply", v: 4, adapter: "test-adapter", gen,
        req: body["req"], rev: body["rev"], status: "accepted", diagnostics: [],
    }));
}

function acceptCapture(
    gen: string,
    envelope: Record<string, unknown>,
    rev: string,
    frame: [number, number, number, number] = [10, 10, 300, 300],
    results: Array<Record<string, unknown> | null> = [],
): string {
    // STRICT V4 SYNTHETIC accept (hand-authored inline, never real-core
    // output): the producer adapter lifetime, the serving generation, the
    // capture source correlation and native watermark. Positional inline
    // outcomes name the exact command batch the envelope carried.
    const commands = inlineCommands(envelope);
    const inlineResults = commands.length === 0 ? undefined : commands.map((_, index) => ({
        outcome: "ready",
        result: results[index] ?? null,
    }));
    const text = JSON.stringify({
        v: 4, adapter: "test-adapter", gen, req: envelope["source"], obs: rev, rev,
        ready: true, consumed: false,
        scopes: [{ scope: { kind: "workspace", out: "out", ws: "ws1" }, auth: "controlled", reason: "" }],
        workspaces: [], outputs: [],
        windows: [windowRow(frame)],
        transfers: [], focusRequest: null, dragPreview: null,
        gestureSettled: null, gestureAssoc: null, gestureSettledAssoc: null, operationSettled: [], nativeCreations: [], warpRequest: null,
        intentDesired: [], switchSettled: [], diagnostics: [],
        presentation: DISABLED_PRESENTATION,
        source: envelope["source"], nativeInvalid: envelope["nativeInvalid"], clock: "7",
        ...(inlineResults === undefined ? {} : { inlineResults }),
    });
    const parsed = parseWorldReply(text);
    assert.ok(parsed !== null && isCoreWorldReply(parsed), "authored accept binds strict v4");
    return text;
}

function generationMismatch(gen: string): string {
    return JSON.stringify({
        v: 4, outcome: "rejected", kind: "generation-mismatch",
        message: "generation mismatch", gen, source: "", nativeInvalid: "0", clock: "1",
        gestureAssoc: null, gestureSettledAssoc: null,
    });
}

function discoverFlow(flow: Flow, gen: string): void {
    // Genuine v4 connection bootstrap: the handshake reply echoes the
    // producer adapter lifetime and mints the serving generation; the
    // revisioned settings snapshot must read accepted before the first
    // report flies. The caller settles the auto capture.
    answerHandshake(flow, gen);
    answerSettings(flow, gen);
    runTimers(flow);
}

function inlineCommands(envelope: Record<string, unknown>): Array<Record<string, unknown>> {
    const inline = envelope["inlineCommands"];
    if (inline === undefined) {
        return [];
    }
    assert.ok(Array.isArray(inline), "inlineCommands is an array");
    return inline.map((entry) => {
        assert.ok(entry !== null && typeof entry === "object" && !Array.isArray(entry), "inline command is an object");
        return entry as Record<string, unknown>;
    });
}

function settleAutoCapture(flow: Flow, gen: string, rev: string): Call {
    const auto = lastCall(flow.calls, "DescribeWorld");
    const body = JSON.parse(auto.payload) as Record<string, unknown>;
    assert.equal(body["gen"], gen, "bootstrap capture binds the serving generation");
    assert.deepEqual(inlineCommands(body), [], "bootstrap observation is commandless");
    auto.callback(acceptCapture(gen, body, rev));
    return auto;
}

function rotateViaWait(flow: Flow, gen: string): void {
    // The independent bound wait is the lifetime-rotation witness: its
    // generation-mismatch frees the parked batch, clears the transport
    // binding, and re-enters discovery. The refusal carries the authentic
    // broker shape (empty source, nativeInvalid "0").
    const wait = lastCall(flow.calls, "WaitWorldWake");
    wait.callback(generationMismatch(gen));
    discoverFlow(flow, gen);
    settleAutoCapture(flow, gen, "1");
}

describe("stale capture outcomes after a lifetime rotation", () => {
    it("a delayed old-generation capture never actuates, clears the newer flight, or wedges the stream", () => {
        const flow = startFlow();
        discoverFlow(flow, "gen-1");
        settleAutoCapture(flow, "gen-1", "1");
        // The first command rides one capture-local inline batch; its bound
        // reply is held past the rotation.
        flow.handle.requestWorkspaceMove(0, false);
        runTimers(flow);
        const flight1 = lastCall(flow.calls, "DescribeWorld");
        const flight1body = JSON.parse(flight1.payload) as Record<string, unknown>;
        assert.equal(flight1body["gen"], "gen-1");
        const first = inlineCommands(flight1body);
        assert.equal(first.length, 1, "the held command rides its capture inline");
        assert.equal(first[0]?.["op"], "send-numbered");
        // A newer world generation supersedes it; the rotated world settles
        // a distinct frame so any stale apply becomes a visible write.
        rotateViaWait(flow, "gen-2");
        const writes = flow.world.geometryWrites.length;
        assert.ok(writes > 0, "rotated world actuated its own frame");
        // A newer flight exists and must survive the delayed old reply.
        flow.handle.requestWorkspaceMove(0, false);
        runTimers(flow);
        const flight2 = lastCall(flow.calls, "DescribeWorld");
        const flight2body = JSON.parse(flight2.payload) as Record<string, unknown>;
        assert.equal(flight2body["gen"], "gen-2", "newer flight binds the new generation");
        const second = inlineCommands(flight2body);
        assert.equal(second.length, 1, "newer command rides its own capture inline");
        assert.notEqual(flight2body["source"], flight1body["source"], "newer flight carries a fresh source");
        const describes = flow.calls.filter((c) => c.method === "DescribeWorld").length;
        const applied = flow.logs.filter((l) => l.startsWith("omnitiler:world:applied")).length;
        // The delayed gen-1 success arrives after the reset. Its exact
        // positional outcomes prove the old batch was admitted, but the
        // binding is gone: it never actuates, never clears the newer
        // flight, and never wedges the stream.
        flight1.callback(acceptCapture("gen-1", flight1body, "2", [10, 10, 300, 300], [null]));
        assert.equal(flow.world.geometryWrites.length, writes, "stale capture applies nothing");
        assert.equal(
            flow.calls.filter((c) => c.method === "DescribeWorld").length,
            describes,
            "stale capture dispatches nothing",
        );
        assert.equal(
            flow.logs.filter((l) => l.startsWith("omnitiler:world:applied")).length,
            applied,
            "stale capture runs no post-accept apply",
        );
        // The newer flight still settles: the stale callback did not clear
        // its binding.
        flight2.callback(acceptCapture("gen-2", flight2body, "2"));
        assert.ok(flow.logs.some((l) => l.includes("omnitiler:world:applied rev=2")), "newer flight settles");
        // The stream continues: the next command dispatches and settles.
        flow.handle.requestWorkspaceMove(0, false);
        runTimers(flow);
        const later = lastCall(flow.calls, "DescribeWorld");
        const laterBody = JSON.parse(later.payload) as Record<string, unknown>;
        assert.equal(laterBody["gen"], "gen-2");
        assert.equal(inlineCommands(laterBody)[0]?.["op"], "send-numbered");
        assert.deepEqual(flow.logs.flatMap((line) => {
            const match = /^omnitiler:world:trace ev=cmd op=send-numbered clientCmd=(\d+) /.exec(line);
            return match === null ? [] : [match[1]];
        }), ["1", "1", "2"], "local attribution restarts on rotation and then advances despite the stale reply");
        assert.equal(flow.calls.some((call) =>
            call.method === "QueueWorldCommand" || call.method === "TakeCommandResult"), false,
        "generation recovery never routes local commands through the external lanes");
        later.callback(acceptCapture("gen-2", laterBody, "3"));
        assert.ok(flow.logs.some((l) => l.includes("omnitiler:world:applied rev=3")), "stream never wedges");
        flow.handle.stop();
    });

    it("a delayed old-generation ready callback after rotation applies nothing and a later capture settles", () => {
        const flow = startFlow();
        discoverFlow(flow, "gen-1");
        settleAutoCapture(flow, "gen-1", "1");
        // One command flight is held while the lifetime rotates to gen-2 and
        // the rotated world settles a distinct frame.
        flow.handle.requestWorkspaceMove(0, false);
        runTimers(flow);
        const held = lastCall(flow.calls, "DescribeWorld");
        const heldBody = JSON.parse(held.payload) as Record<string, unknown>;
        assert.equal(heldBody["gen"], "gen-1");
        assert.equal(inlineCommands(heldBody).length, 1, "the held command rides its capture inline");
        rotateViaWait(flow, "gen-2");
        const writes = flow.world.geometryWrites.length;
        assert.ok(writes > 0, "rotated world actuated its own frame");
        const describes = flow.calls.filter((c) => c.method === "DescribeWorld").length;
        const applied = flow.logs.filter((l) => l.startsWith("omnitiler:world:applied")).length;
        // The old ready callback arrives with positional outcomes after the
        // reset: no actuation, no dispatch, no apply, no wedge.
        held.callback(acceptCapture("gen-1", heldBody, "2", [10, 10, 300, 300], [null]));
        assert.equal(flow.world.geometryWrites.length, writes, "stale ready callback applies nothing");
        assert.equal(
            flow.calls.filter((c) => c.method === "DescribeWorld").length,
            describes,
            "stale ready callback dispatches nothing",
        );
        assert.equal(
            flow.logs.filter((l) => l.startsWith("omnitiler:world:applied")).length,
            applied,
            "stale ready callback runs no post-accept apply",
        );
        // A later command dispatches under the new generation and settles.
        flow.handle.requestWorkspaceMove(0, false);
        runTimers(flow);
        const later = lastCall(flow.calls, "DescribeWorld");
        const laterBody = JSON.parse(later.payload) as Record<string, unknown>;
        assert.equal(laterBody["gen"], "gen-2");
        assert.equal(inlineCommands(laterBody).length, 1, "later command rides its capture inline");
        later.callback(acceptCapture("gen-2", laterBody, "2"));
        assert.ok(flow.logs.some((l) => l.includes("omnitiler:world:applied rev=2")), "later capture settles");
        flow.handle.stop();
    });
});
