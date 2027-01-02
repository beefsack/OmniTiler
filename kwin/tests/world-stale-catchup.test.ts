// Stale-reply liveness through the production world entry (mocked transport,
// mock-time capture lane): a consumed flight rejected for
// freshness/correlation must release exactly its flight token so one
// bounded recovery redispatch resolves it (no wedge, no duplicate intent),
// and later commands apply. State-only tests cannot observe this: the wedge
// is the entry holding the consumed flight record while its callback already
// settled.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { startWorldAdapterEntry } from "../src/world-entry";
import { isCoreWorldReply, parseWorldReply } from "../../ts/world-client/src/index";
import { DISABLED_PRESENTATION } from "./world-wire-harness";

interface FakeDesktop {
    id: string;
}
interface FakeWindow {
    managed: boolean;
    deleted: boolean;
    transient: boolean;
    transientFor: unknown;
    dialog: boolean;
    modal: boolean;
    wantsInput: boolean;
    internalId: string;
    normalWindow: boolean;
    frameGeometry: { x: number; y: number; width: number; height: number };
    output: { name: string };
    desktops: FakeDesktop[];
    minimized: boolean;
    fullScreen: boolean;
    maximizeMode: number;
    onAllDesktops: boolean;
    minSize: null;
    maxSize: null;
}
interface CapturedCall {
    method: string;
    payload: string;
    callback: (reply: unknown) => void;
}
interface FakeSignal {
    readonly handlers: Array<() => void>;
    readonly signal: { connect: (handler: () => void) => void; disconnect: (handler: () => void) => void };
}

const desk = (id: string): FakeDesktop => ({ id });

function fakeSignal(): FakeSignal {
    const handlers: Array<() => void> = [];
    return {
        handlers,
        signal: {
            connect: (handler: () => void): void => {
                handlers.push(handler);
            },
            disconnect: (handler: () => void): void => {
                const index = handlers.indexOf(handler);
                if (index >= 0) {
                    handlers.splice(index, 1);
                }
            },
        },
    };
}

interface Harness {
    world: {
        wins: FakeWindow[];
        activeWindow: FakeWindow | null;
        currentByScreen: Map<string, FakeDesktop>;
        focused: string[];
        geometryWrites: string[];
        membershipWrites: string[];
        viewSwitches: string[];
        created: string[];
        removed: string[];
    };
    calls: CapturedCall[];
    timers: Array<{ delay: number; cb: () => void }>;
    logs: string[];
    signals: Record<string, FakeSignal>;
    handle: ReturnType<typeof startWorldAdapterEntry>;
    runDueTimers: () => void;
}

function makeHarness(): Harness {
    const ws1 = desk("ws1");
    const wins: FakeWindow[] = [
        {
            internalId: "win-a", managed: true, deleted: false, transient: false, transientFor: null, dialog: false, modal: false, wantsInput: true,
            normalWindow: true,
            frameGeometry: { x: 0, y: 0, width: 200, height: 200 },
            output: { name: "out" },
            desktops: [ws1],
            minimized: false,
            fullScreen: false,
            maximizeMode: 0,
            onAllDesktops: false,
            minSize: null,
            maxSize: null,
        },
        {
            internalId: "win-b", managed: true, deleted: false, transient: false, transientFor: null, dialog: false, modal: false, wantsInput: true,
            normalWindow: true,
            frameGeometry: { x: 220, y: 0, width: 200, height: 200 },
            output: { name: "out" },
            desktops: [ws1],
            minimized: false,
            fullScreen: false,
            maximizeMode: 0,
            onAllDesktops: false,
            minSize: null,
            maxSize: null,
        },
    ];
    const world = {
        wins,
        activeWindow: wins[0] ?? null,
        currentByScreen: new Map([["out", ws1]]),
        focused: [] as string[],
        geometryWrites: [] as string[],
        membershipWrites: [] as string[],
        viewSwitches: [] as string[],
        created: [] as string[],
        removed: [] as string[],
    };
    const calls: CapturedCall[] = [];
    const timers: Array<{ delay: number; cb: () => void }> = [];
    const logs: string[] = [];
    const signals: Record<string, FakeSignal> = { windowActivated: fakeSignal() };
    const screens = [{ name: "out", geometry: { x: 0, y: 0, width: 800, height: 600 } }];
    const desktops = [ws1];
    const surface = {
        windowList: () => world.wins,
        screens,
        desktops,
        activeScreen: { name: "out" },
        get activeWindow() {
            return world.activeWindow;
        },
        set activeWindow(ref: unknown) {
            const found = world.wins.find((w) => (w as unknown) === ref);
            if (found) {
                world.focused.push(found.internalId);
            }
        },
        windowActivated: (signals["windowActivated"] as FakeSignal).signal,
        clientArea: () => ({ x: 0, y: 0, width: 800, height: 600 }),
        currentDesktopForScreen: (screen: { name: string }) => world.currentByScreen.get(screen.name) ?? null,
        setCurrentDesktopForScreen: (deskRef: unknown, screen: { name: string }) => {
            const found = desktops.find((d) => (d as unknown) === deskRef);
            if (found) {
                world.currentByScreen.set(screen.name, found);
                world.viewSwitches.push(`${screen.name}->${found.id}`);
            }
        },
        sendClientToScreen: () => undefined,
        createDesktop: (...args: ReadonlyArray<unknown>) => {
            if (args.length !== 2 || typeof args[0] !== "number" || typeof args[1] !== "string") {
                throw new Error("Insufficient arguments");
            }
            world.created.push("native");
        },
        removeDesktop: () => {
            world.removed.push("native");
        },
    };
    for (const w of world.wins) {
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
        let desks = w.desktops;
        Object.defineProperty(w, "desktops", {
            configurable: true,
            get: () => desks,
            set: (refs: FakeDesktop[]) => {
                desks = refs;
                world.membershipWrites.push(`${w.internalId}->${refs.map((d) => d.id).join("+")}`);
                return true;
            },
        });
    }
    const handle = startWorldAdapterEntry({
        options: { perOutputVirtualDesktops: true },
        workspace: surface,
        owner: "owner-a",
        adapter: "test-adapter",
        callDbus: (_service, _path, _iface, method, payload, callback) => {
            calls.push({ method, payload, callback });
        },
        scheduleOnce: (delay, cb) => {
            timers.push({ delay, cb });
            return () => undefined;
        },
        log: (message) => {
            logs.push(message);
        },
        gestureActive: () => false,
        registerShortcutFn: () => true,
        readWorkspaceModeFn: () => "per-output-local",
    });
    assert.ok(handle !== null);
    // Bounded mock-time: fire only debounce timers (<=120ms), never the
    // 2000ms transport timeouts. Snapshot per pass with a cap so an
    // infinite re-arm would fail loudly instead of hanging.
    const runDueTimers = (): void => {
        for (let pass = 0; pass < 10; pass += 1) {
            const due = timers.filter((t) => t.delay <= 120);
            if (due.length === 0) {
                return;
            }
            for (const t of due) {
                const index = timers.indexOf(t);
                if (index >= 0) {
                    timers.splice(index, 1);
                }
            }
            for (const t of due) {
                t.cb();
            }
        }
        throw new Error("timer queue did not settle: infinite re-arm");
    };
    return { world, calls, timers, logs, signals, handle, runDueTimers };
}

function lastDescribe(h: Harness): { payload: Record<string, unknown>; callback: (reply: unknown) => void } {
    const found = [...h.calls].reverse().find((c) => c.method === "DescribeWorld");
    assert.ok(found !== undefined, "expected a DescribeWorld dispatch");
    return { payload: JSON.parse(found.payload) as Record<string, unknown>, callback: found.callback };
}

function describeCount(h: Harness): number {
    return h.calls.filter((c) => c.method === "DescribeWorld").length;
}

function answerHandshake(h: Harness, gen = "gen-1"): void {
    const found = [...h.calls].reverse().find((c) => {
        if (c.method !== "DiscoverWorld") {
            return false;
        }
        try {
            return (JSON.parse(c.payload) as Record<string, unknown>)["type"] === "handshake";
        } catch {
            return false;
        }
    });
    assert.ok(found !== undefined, "expected DiscoverWorld/handshake");
    const req = (JSON.parse((found as CapturedCall).payload) as Record<string, unknown>)["req"] as string;
    (found as CapturedCall).callback(JSON.stringify({
        type: "handshake-reply", v: 4, adapter: "test-adapter", req,
        ready: false, kind: "", gen,
    }));
}

function answerSettings(h: Harness, gen = "gen-1"): void {
    const found = [...h.calls].reverse().find((c) => {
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
    const body = JSON.parse((found as CapturedCall).payload) as Record<string, unknown>;
    (found as CapturedCall).callback(JSON.stringify({
        type: "settings-reply", v: 4, adapter: "test-adapter", gen,
        req: body["req"], rev: body["rev"], status: "accepted", diagnostics: [],
    }));
}

function discover(h: Harness, gen = "gen-1"): void {
    // Genuine v4 connection bootstrap: the handshake reply echoes the
    // producer adapter lifetime and mints the serving generation; the
    // revisioned settings snapshot must read accepted before the first
    // report flies.
    answerHandshake(h, gen);
    answerSettings(h, gen);
    h.runDueTimers();
    const auto = lastDescribe(h);
    // Exact v4 capture envelope (world-report.ts buildCaptureEnvelope,
    // sent at world-entry.ts dispatch): v/adapter/gen/source/sourceSeq/
    // nativeInvalid/report, with no inline batch on an idle observation.
    assert.deepEqual([...Object.keys(auto.payload)].sort(), ["adapter","gen","nativeInvalid","report","source","sourceSeq","v"].sort());
    assert.equal(auto.payload["inlineCommands"], undefined, "the idle capture carries no inline batch");
    assert.ok(!("command" in (auto.payload["report"] as Record<string, unknown>)), "inner reports never carry a command");
    auto.callback(acceptedReply(gen, auto.payload, "1"));
}

// Parsed outer inline batch of one producer capture: the exact commands the
// entry dispatched in that capture (empty when the field is absent).
function inlineBatch(dispatched: Record<string, unknown>): Array<Record<string, unknown>> {
    const inline = dispatched["inlineCommands"];
    if (inline === undefined) {
        return [];
    }
    assert.ok(Array.isArray(inline), "inlineCommands is an array");
    return inline as Array<Record<string, unknown>>;
}

// Positional inline settlement: a capture carrying N commands is answered
// with exactly N closed ready rows; commandless captures omit the sibling.
function inlineSettlements(dispatched: Record<string, unknown>): Array<Record<string, unknown>> | undefined {
    const commands = inlineBatch(dispatched);
    return commands.length === 0
        ? undefined
        : commands.map(() => ({ outcome: "ready", result: null }));
}

function acceptedReply(gen: string, dispatched: Record<string, unknown>, rev: string, extra: Record<string, unknown> = {}): string {
    // STRICT V4 SYNTHETIC accept (hand-authored inline, never real-core
    // output): the producer adapter lifetime, the serving generation, the
    // capture source correlation and native watermark. This scripted
    // harness advances broker obs together with rev; command captures
    // settle their exact inline batch positionally on this same reply.
    const inlineResults = inlineSettlements(dispatched);
    const text = JSON.stringify({
        v: 4, adapter: "test-adapter", gen, req: dispatched["source"], obs: rev, rev,
        ready: true, consumed: false,
        source: dispatched["source"],
        nativeInvalid: dispatched["nativeInvalid"],
        clock: "0",
        gestureSettled: null, gestureAssoc: null, gestureSettledAssoc: null,
        focusRequest: null,
        operationSettled: [], nativeCreations: [],
        warpRequest: null,
        intentDesired: [], switchSettled: [], diagnostics: [],
        presentation: DISABLED_PRESENTATION,
        scopes: [{ scope: { kind: "workspace", out: "out", ws: "ws1" }, auth: "controlled", reason: "" }],
        workspaces: [{ id: "ws1", out: "out", bind: "ws1", scope: { kind: "output", out: "out" }, order: 0, mode: "tiled", exist: true, hold: "" }],
        outputs: [{ out: "out", view: "ws1", mode: "tiled", hold: "" }],
        windows: [], transfers: [], dragPreview: null,
        ...extra,
        ...(inlineResults === undefined ? {} : { inlineResults }),
    });
    const parsed = parseWorldReply(text);
    assert.ok(parsed !== null && isCoreWorldReply(parsed), "authored accept binds strict v4");
    return text;
}

// A stale reply carrying desired rows that WOULD actuate if applied: a
// differing controlled frame, a view transfer, and a focus effect.
function staleReply(gen: string, dispatched: Record<string, unknown>, rev: string, overrides: Record<string, unknown> = {}): string {
    // Genuine v4 18-key window row plus the retained write tokens; the
    // effect names its automatic cause with a null seq. Scripted broker
    // obs advances with rev here. The exact dispatched batch still settles
    // positionally: without it the bound reply would prove nothing.
    const inlineResults = inlineSettlements(dispatched);
    const text = JSON.stringify({
        v: 4, adapter: "test-adapter", gen, req: dispatched["source"], obs: rev, rev,
        ready: true, consumed: false,
        source: dispatched["source"],
        nativeInvalid: dispatched["nativeInvalid"],
        clock: "0",
        gestureSettled: null, gestureAssoc: null, gestureSettledAssoc: null,
        operationSettled: [], nativeCreations: [],
        warpRequest: null,
        intentDesired: [], switchSettled: [], diagnostics: [],
        presentation: DISABLED_PRESENTATION,
        scopes: [],
        workspaces: [{ id: "wl-1", out: "out", bind: "ws1", scope: { kind: "output", out: "out" }, order: 0, mode: "tiled", exist: true, hold: "" }],
        outputs: [],
        dragPreview: null,
        windows: [{
            win: "win-a", out: "out", ws: "wl-1",
            alloc: [9, 9, 300, 300], frame: [9, 9, 300, 300],
            frame_auth: "controlled", frame_hold: "",
            member_auth: "controlled", member_hold: "",
            frame_op: "",
            floating: false, float_origin: "",
            cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "",
            state: [],
        }],
        transfers: [{ op: "op-9", kind: "view", win: "", out: "out", ws: "wl-1", follow: false, held: false, cmdSeq: null, parent: null, detachedDestination: null }],
        focusRequest: { kind: "window", id: "focus-9", target: "win-a", rev, cause: "automatic-admission", out: "out", ws: "wl-1", cmdSeq: null, afterShown: null },
        ...overrides,
        ...(inlineResults === undefined ? {} : { inlineResults }),
    });
    const parsed = parseWorldReply(text);
    assert.ok(parsed !== null && isCoreWorldReply(parsed), "authored stale binds strict v4");
    return text;
}

function settersFired(h: Harness): string[] {
    return [
        ...h.world.geometryWrites.map((w) => `geometry:${w}`),
        ...h.world.membershipWrites.map((w) => `membership:${w}`),
        ...h.world.viewSwitches.map((w) => `view:${w}`),
        ...h.world.focused.map((w) => `focus:${w}`),
        ...h.world.created.map((w) => `create:${w}`),
        ...h.world.removed.map((w) => `remove:${w}`),
    ];
}

function fireNativeEvent(h: Harness): void {
    for (const handler of [...(h.signals["windowActivated"] as FakeSignal).handlers]) {
        handler();
    }
}

describe("world stale-reply catchup liveness", () => {
    it("stale-obs drops setters, redispatches once observation-only, then acks and accepts later commands", () => {
        const h = makeHarness();
        discover(h);
        // Explicit command flight: the stale drop must not replay it.
        h.handle?.requestWorkspaceRelative(1);
        h.runDueTimers();
        const flight = lastDescribe(h);
        assert.deepEqual(
            inlineBatch(flight.payload).map((command) => command["op"]),
            ["select-relative"],
            "the command rides one capture-local inline batch",
        );
        // Native event advances the watermark past the flight watermark.
        fireNativeEvent(h);
        // Superseded reply: exact req/adapter/gen, newer rev, with
        // desired rows that would actuate if applied. Accepted (rev advances)
        // but setters skip via superseded-during-flight, then catchup.
        flight.callback(staleReply("gen-1", flight.payload, "9"));
        assert.ok(h.logs.some((l) => l.includes("stale reason=superseded-during-flight") && l.includes("recovery=catchup")));
        assert.deepEqual(settersFired(h), [], "superseded reply performs zero native setters");
        // Exactly one observation-only catchup redispatch, no replay.
        const before = describeCount(h);
        h.runDueTimers();
        assert.equal(describeCount(h), before + 1, "one catchup dispatch, no wedge");
        const catchup = lastDescribe(h);
        assert.equal(catchup.payload["inlineCommands"], undefined, "catchup is observation-only: the dropped command never replays");
        // Accepted ack: rev must advance past the superseded 9.
        catchup.callback(acceptedReply("gen-1", catchup.payload, "10"));
        assert.ok(h.logs.some((l) => l.includes("omnitiler:world:applied rev=10")));
        // A later explicit command dispatches and applies normally.
        h.handle?.requestWorkspaceRelative(1);
        h.runDueTimers();
        const later = lastDescribe(h);
        assert.deepEqual(
            inlineBatch(later.payload).map((command) => command["op"]),
            ["select-relative"],
            "the later command rides its own capture-local inline batch",
        );
        later.callback(acceptedReply("gen-1", later.payload, "11"));
        assert.ok(h.logs.some((l) => l.includes("omnitiler:world:applied rev=11")));
    });

    it("wrong-req replies apply nothing and ack nothing and exact-replay the bound capture once", () => {
        const h = makeHarness();
        discover(h);
        h.handle?.requestWorkspaceRelative(1);
        h.runDueTimers();
        const flight = lastDescribe(h);
        // Delayed arbitrary reply on the consumed callback: same gen,
        // high rev, but the wrong req/source. Must not ack rev 9 and must
        // not infer any outcome for the bound command batch.
        flight.callback(JSON.stringify({ ...(JSON.parse(staleReply("gen-1", flight.payload, "9")) as Record<string, unknown>), req: "req-999", source: "req-999" }));
        assert.ok(h.logs.some((l) => l.includes("inline-exact-replay")), "bound mismatch replays the exact capture");
        assert.deepEqual(settersFired(h), [], "wrong-req reply performs zero native setters");
        const before = describeCount(h);
        h.runDueTimers();
        assert.equal(describeCount(h), before + 1, "wrong-req consumes its flight yet exact-replays once: no wedge");
        const replay = lastDescribe(h);
        assert.deepEqual(replay.payload, flight.payload, "the exact same capture envelope is replayed");
        assert.deepEqual(
            inlineBatch(replay.payload).map((command) => command["op"]),
            ["select-relative"],
            "the replayed command is never a second intent",
        );
        // The high rev was never acked: a lower rev still applies.
        replay.callback(acceptedReply("gen-1", replay.payload, "2"));
        assert.ok(h.logs.some((l) => l.includes("omnitiler:world:applied rev=2")), "unacked wrong rev does not poison ordering");
    });

    it("wrong-adapter observation replies apply nothing and ack nothing but still redispatch observation-only", () => {
        const h = makeHarness();
        discover(h);
        fireNativeEvent(h);
        h.runDueTimers();
        const flight = lastDescribe(h);
        flight.callback(staleReply("gen-1", flight.payload, "9", { adapter: "other-adapter" }));
        assert.ok(h.logs.some((l) => l.includes("stale reason=adapter-mismatch")));
        assert.deepEqual(settersFired(h), [], "foreign-adapter reply performs zero native setters");
        const before = describeCount(h);
        h.runDueTimers();
        assert.equal(describeCount(h), before + 1, "foreign reply consumes its flight yet redispatches: no wedge");
        const catchup = lastDescribe(h);
        assert.equal(catchup.payload["inlineCommands"], undefined, "the commandless observation carries no inline batch");
        catchup.callback(acceptedReply("gen-1", catchup.payload, "2"));
        assert.ok(h.logs.some((l) => l.includes("omnitiler:world:applied rev=2")));
    });

    it("duplicate-rev replies release the flight without a spurious re-report", () => {
        const h = makeHarness();
        discover(h);
        fireNativeEvent(h);
        h.runDueTimers();
        const flight = lastDescribe(h);
        // Same req/adapter, but rev equal to the last accepted: stale.
        // The observation already reached the core, so no re-report is
        // owed — but the consumed flight must release.
        flight.callback(staleReply("gen-1", flight.payload, "1"));
        assert.ok(h.logs.some((l) => l.includes("stale reason=stale-rev")));
        assert.deepEqual(settersFired(h), [], "duplicate-rev reply performs zero native setters");
        const clean = describeCount(h);
        h.runDueTimers();
        assert.equal(describeCount(h), clean, "matched-obs duplicate schedules no spurious re-report");
        // The next native event dispatches normally: no wedge.
        fireNativeEvent(h);
        h.runDueTimers();
        assert.equal(describeCount(h), clean + 1, "stale-rev releases the consumed flight");
        assert.equal(lastDescribe(h).payload["inlineCommands"], undefined, "the fresh observation carries no inline batch");
    });

    it("pins the Meta+Y toggle (entry path) to the short toggle-workspace-tiling form", () => {
        const h = makeHarness();
        discover(h);
        const snapshotBefore = h.handle?.getWorkspaceTilingSnapshot();
        h.handle?.requestWorkspaceTilingToggle();
        h.runDueTimers();
        const filed = inlineBatch(lastDescribe(h).payload);
        // Short form: neither out nor ws rides the wire; the core resolves
        // its active display's shown workspace at execution time.
        assert.deepEqual(filed, [{ op: "toggle-workspace-tiling" }]);
        assert.ok(!("out" in filed[0]!) && !("ws" in filed[0]!), "no adapter-preselected target legs");
        // The tray/menu snapshot read stays explicit and untouched by the
        // toggle request itself (it changes only on an accepted reply).
        assert.deepEqual(h.handle?.getWorkspaceTilingSnapshot(), snapshotBefore);
    });

    it("entry toggle files the short form with no focused window", () => {
        const h = makeHarness();
        discover(h);
        h.world.activeWindow = null;
        h.handle?.requestWorkspaceTilingToggle();
        h.runDueTimers();
        assert.deepEqual(inlineBatch(lastDescribe(h).payload), [{ op: "toggle-workspace-tiling" }]);
    });

    it("entry toggle files the short form with an unmanaged foreign focus", () => {
        const h = makeHarness();
        discover(h);
        h.world.activeWindow = {
            ...h.world.wins[0]!,
            internalId: "win-foreign",
        } as unknown as (typeof h.world.wins)[number];
        h.handle?.requestWorkspaceTilingToggle();
        h.runDueTimers();
        assert.deepEqual(inlineBatch(lastDescribe(h).payload), [{ op: "toggle-workspace-tiling" }]);
    });
});
