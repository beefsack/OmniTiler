// Deferred-commit readback fence (apply-adapter gate, direct env):
// an accepted layout size write whose immediate readback still shows
// the pre-write size is pre-commit on KDE (a Wayland resize only
// schedules the configure; the frame changes on the client commit),
// so the adapter reports no readback until a retry at least 500 ms
// (broker clock) later finds the size still unchanged. These legs
// pin that gate directly through applyWorldReply: first attempt null,
// grace window by the reply clock (499 ms null, 500 ms real), unclocked
// and backwards-clock retries, synchronous settles and move-only
// writes reporting the real readback, refusal reporting real, the
// float-placement lane staying unfenced, and retirement of the held
// entry on dimension change, target change, and held-row replies.
// The end-to-end false-learn payoff lives in
// world-apply-deferred-commit.test.ts (real Engine).

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { applyWorldReply } from "../src/world-apply";
import { WorldAdapterState } from "../src/world-state";
import { parseWorldReply, isWorldRejection, type WorldReply } from "../../ts/world-client/src/index";
import type { WorldObservation } from "../src/world-observe";

type Rect4 = [number, number, number, number];
type LiveRect = { x: number; y: number; w: number; h: number };

interface FakeWorld {
    frames: Map<string, LiveRect>;
    pending: Map<string, LiveRect>;
}

type SetterMode = "deferred" | "sync" | "refuse" | "throw";

interface Ctx {
    state: WorldAdapterState;
    world: FakeWorld;
    mode: SetterMode;
    n: number;
}

function makeObservation(world: FakeWorld): WorldObservation {
    const rect = world.frames.get("win-a") ?? { x: 0, y: 0, w: 800, h: 600 };
    return {
        mode: "per-output-local",
        topology: [{ out: "out", order: ["ws"], current: "ws", complete: true, rect: { x: 0, y: 0, w: 800, h: 600 }, primary: true }],
        bindings: [],
        domains: [{
            id: "out", ws: "ws",
            bounds: { x: 0, y: 0, w: 800, h: 600 },
            gap: 8, outer: 4, focused: "win-a", readable: true, hold: "",
            windows: [{
                win: "win-a", ref: { id: "win-a" }, out: "out", ws: "ws",
                rect: { ...rect },
                floating: false, fitExcluded: false, fullscreen: false,
                maximized: false, sticky: false, fixedAuto: false, fixedSuppress: false, nativeWs: null,
                hints: { minW: null, minH: null, maxW: null, maxH: null },
                minimized: false,
            }],
            closed: [], complete: true,
        }],
        minimized: [],
        predicate: "both-axes-fixed",
        complete: true,
        gesture: false,
        focusedGlobal: "",
        foregroundKnown: false,
        screens: [], windowFacts: [], floatIntent: [], tileIntent: [], views: [], closed: [], hostOwned: false, equalCount: true, native: [],
        cursor: null, actionForeground: null, actionCached: null, actionOutputs: [],
        focusFollowsCursor: false, cursorWarp: false,
        switchTarget: "focused-output", freshPlacement: "focused-output-last-focused",
        presentation: { foreground: "", minimized: false, maximized: false, fullscreen: false, cloaked: false, hiddenWorkspace: false, shell: false, frame: null, borderEnabled: false, underlayEnabled: false, borderGap: 0, borderWidth: 0, underlayExtension: 0, chordHeld: false, moveWindow: "", paused: false, pagerOrder: [], pagerFrames: [] },
    };
}

function makeEnv(state: WorldAdapterState, world: FakeWorld, mode: SetterMode) {
    return {
        state,
        log: () => undefined,
        isStillListed: () => true,
        readLiveRect: (ref: object) => {
            const frame = world.frames.get((ref as { id: string }).id);
            return frame === undefined ? null : { ...frame };
        },
        readLiveMembership: () => ({ out: "out", ws: "ws" }),
        readLiveSafety: () => ({ minimized: false, fullscreen: false, maximized: false, sticky: false }),
        setGeometry: (ref: object, rect: LiveRect) => {
            const id = (ref as { id: string }).id;
            if (mode === "throw") {
                throw new Error("native setter threw");
            }
            if (mode === "refuse") {
                return false;
            }
            if (mode === "sync") {
                world.frames.set(id, { ...rect });
                return true;
            }
            world.pending.set(id, { ...rect });
            return true;
        },
        setMembership: () => true,
        sendToOutput: () => true,
        resolveOutput: (out: string) => ({ name: out }),
        resolveDesktop: (ws: string) => ({ id: ws }),
        switchView: () => true,
        createDesktop: () => null,
        removeDesktop: () => false,
        focusWindow: () => true,
        desktopOccupants: () => ({ total: 0, readable: true }),
        desktopVisible: () => false,
        readLiveView: () => null,
        desktopById: (nativeId: string) => ({ id: nativeId }),
        minDesktops: 2,
    };
}

interface ReplyOpts {
    req: string;
    rev: string;
    obs: string;
    nativeInvalid: string;
    clock: string;
    frame: Rect4 | null;
    floating?: boolean | undefined;
    frameOp?: string | undefined;
}

function makeReply(opts: ReplyOpts): WorldReply {
    const frame = opts.frame;
    const parsed = parseWorldReply(JSON.stringify({
        v: 4, adapter: "broker-1", gen: "gen-1", req: opts.req,
        obs: opts.obs, rev: opts.rev, ready: true, consumed: false,
        source: opts.req, nativeInvalid: opts.nativeInvalid, clock: opts.clock, gestureAssoc: null, gestureSettledAssoc: null,
        scopes: [
            { scope: { kind: "workspace", out: "out", ws: "ws-1" }, auth: "controlled", reason: "" },
            { scope: { kind: "workspace", out: "out", ws: "ws-2" }, auth: "controlled", reason: "" },
        ],
        workspaces: [
            { id: "ws-1", out: "out", bind: "ws", scope: { kind: "output", out: "out" }, order: 0, mode: "tiled", exist: true, hold: "" },
            { id: "ws-2", out: "out", bind: "", scope: { kind: "output", out: "out" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: true },
        ],
        outputs: [{ out: "out", view: "ws-1", mode: "tiled", hold: "" }],
        windows: [{
            win: "win-a", out: "out", ws: "ws-1",
            alloc: frame, frame,
            frame_auth: opts.floating === true ? "untouched" : "controlled", frame_hold: "", member_auth: "untouched", member_hold: "",
            frame_op: opts.frameOp ?? "", floating: opts.floating ?? false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        }],
        transfers: [], focusRequest: null, dragPreview: null,
        gestureSettled: null, operationSettled: [], nativeCreations: [], warpRequest: null,
        presentation: {
            foreground: "win-a", rev: opts.rev,
            border: { visible: false, reason: "disabled", subject: null, outsets: null, width: null, radius: null, witness: null },
            underlay: { status: "hidden", reason: "disabled", baseRev: null },
            pager: [{
                out: "out",
                workspaces: [
                    { id: "ws-1", ordinal: 1, label: "1", current: true, occupied: true, containsFocused: true, windows: [{ win: "win-a", frame: frame ?? [0, 0, 800, 600] }] },
                    { id: "ws-2", ordinal: 2, label: "2", current: false, occupied: false, containsFocused: false, trailing: true, windows: [] },
                ],
            }],
        },
        intentDesired: [], switchSettled: [], diagnostics: [],
    }));
    assert.ok(parsed !== null && !isWorldRejection(parsed), `hand-authored reply parses: ${opts.req}`);
    return parsed as WorldReply;
}

function freshCtx(mode: SetterMode): Ctx {
    const state = new WorldAdapterState("broker-1", "owner-a");
    assert.equal(state.onDiscovery("gen-1", "broker-1", "disc-1", "disc-1"), true);
    return {
        state,
        world: { frames: new Map([["win-a", { x: 0, y: 0, w: 800, h: 600 }]]), pending: new Map() },
        mode,
        n: 0,
    };
}

function applyNext(ctx: Ctx, clock: string, frame: Rect4 | null, extra?: { floating?: boolean; frameOp?: string }): void {
    ctx.n += 1;
    const req = `req-${ctx.n}`;
    ctx.state.invalidate();
    const flight = ctx.state.beginCapture(req, null);
    assert.ok(flight !== null);
    const reply = makeReply({
        req,
        rev: `${ctx.n}`,
        obs: `${ctx.n}`,
        nativeInvalid: flight.watermark,
        clock,
        frame,
        floating: extra?.floating,
        frameOp: extra?.frameOp,
    });
    assert.deepEqual(
        ctx.state.acceptReply(reply, reply.source, flight.watermark),
        { applied: true, reason: "accepted" },
        `reply ${req} accepts`,
    );
    applyWorldReply({
        dispatchWatermark: ctx.state.currentInvalid,
        takeResult: null,
        ...makeEnv(ctx.state, ctx.world, ctx.mode),
        observation: makeObservation(ctx.world),
        reply,
    });
}

function attempt(ctx: Ctx) {
    const found = ctx.state.frameAttempts.get("win-a");
    assert.ok(found !== undefined, "a layout attempt was recorded");
    return found;
}

function held(ctx: Ctx) {
    return ctx.state.pendingWaylandResizes.get("win-a");
}

const SHRUNK: Rect4 = [8, 8, 788, 584];

describe("deferred-commit readback fence gate", () => {
    it("reports no readback on the first deferred shrink and holds the entry", () => {
        const ctx = freshCtx("deferred");
        applyNext(ctx, "1000", SHRUNK);
        assert.equal(attempt(ctx).readback, null, "first pre-commit readback is not reported as proof");
        assert.deepEqual(attempt(ctx).purpose, { kind: "layout" });
        const entry = held(ctx);
        assert.ok(entry !== undefined, "fence entry retained");
        assert.equal(entry.targetW, 788);
        assert.equal(entry.preW, 800);
        assert.equal(entry.firstAttemptMs, "1000");
        assert.equal(entry.wakeSpent, false, "fresh entry has its one self-driven wake unspent");
    });

    it("keeps reporting null inside the grace window and the real size at 500 ms", () => {
        const ctx = freshCtx("deferred");
        applyNext(ctx, "1000", SHRUNK);
        applyNext(ctx, "1499", SHRUNK);
        assert.equal(attempt(ctx).readback, null, "499 ms retry is still pre-commit evidence");
        applyNext(ctx, "1500", SHRUNK);
        assert.deepEqual(attempt(ctx).readback, [0, 0, 800, 600], "500 ms retry reports the unchanged size for real refusals");
    });

    it("does not hold past the first attempt without a clock", () => {
        const ctx = freshCtx("deferred");
        applyNext(ctx, "0", SHRUNK);
        assert.equal(attempt(ctx).readback, null);
        assert.equal(attempt(ctx).attemptMs, null, "unreported clock stays null on the attempt");
        assert.equal(held(ctx)?.firstAttemptMs, "0");
        applyNext(ctx, "0", SHRUNK);
        assert.deepEqual(attempt(ctx).readback, [0, 0, 800, 600], "clockless retry is reported for real");
    });

    it("does not treat a backwards clock as elapsed", () => {
        const ctx = freshCtx("deferred");
        applyNext(ctx, "1000", SHRUNK);
        applyNext(ctx, "900", SHRUNK);
        assert.equal(attempt(ctx).readback, null, "backwards clock is inside the grace window");
        applyNext(ctx, "1600", SHRUNK);
        assert.deepEqual(attempt(ctx).readback, [0, 0, 800, 600]);
    });

    it("reports a synchronous settle at the target immediately and holds nothing", () => {
        const ctx = freshCtx("sync");
        applyNext(ctx, "1000", SHRUNK);
        assert.deepEqual(attempt(ctx).readback, [8, 8, 788, 584]);
        assert.equal(held(ctx), undefined);
    });

    it("reports a move-only write (same size) for real", () => {
        const ctx = freshCtx("deferred");
        applyNext(ctx, "1000", [100, 0, 800, 600]);
        assert.deepEqual(attempt(ctx).readback, [0, 0, 800, 600]);
        assert.equal(held(ctx), undefined, "no size change, nothing to fence");
    });

    it("reports a refused setter for real (synchronous refusal is proof)", () => {
        const ctx = freshCtx("refuse");
        applyNext(ctx, "1000", SHRUNK);
        assert.equal(attempt(ctx).disposition.setter, "refused");
        assert.deepEqual(attempt(ctx).readback, [0, 0, 800, 600]);
        assert.equal(held(ctx), undefined);
    });

    it("retires and restarts the entry when the live size changes between attempts", () => {
        const ctx = freshCtx("deferred");
        applyNext(ctx, "1000", SHRUNK);
        assert.equal(held(ctx)?.preW, 800);
        // The client commits at a different size before any retry.
        ctx.world.frames.set("win-a", { x: 0, y: 0, w: 700, h: 600 });
        applyNext(ctx, "1100", SHRUNK);
        assert.equal(attempt(ctx).readback, null, "restarted entry fences again");
        assert.equal(held(ctx)?.preW, 700);
        assert.equal(held(ctx)?.firstAttemptMs, "1100");
    });

    it("retires the entry once the client commits at the target", () => {
        const ctx = freshCtx("deferred");
        applyNext(ctx, "1000", SHRUNK);
        assert.ok(held(ctx) !== undefined);
        ctx.world.frames.set("win-a", { x: 8, y: 8, w: 788, h: 584 });
        applyNext(ctx, "1100", SHRUNK);
        assert.equal(held(ctx), undefined, "committed at target spends the fence entry");
    });

    it("retires the entry when the reply target size changes", () => {
        const ctx = freshCtx("deferred");
        applyNext(ctx, "1000", SHRUNK);
        applyNext(ctx, "1100", [8, 8, 500, 584]);
        assert.equal(attempt(ctx).readback, null, "new target starts a fresh fence");
        assert.equal(held(ctx)?.targetW, 500);
        assert.equal(held(ctx)?.firstAttemptMs, "1100");
    });

    it("retires the entry on a held reply with no layout row", () => {
        const ctx = freshCtx("deferred");
        applyNext(ctx, "1000", SHRUNK);
        assert.ok(held(ctx) !== undefined);
        applyNext(ctx, "1100", null);
        assert.equal(held(ctx), undefined, "no layout row at the held size retires the entry");
    });

    it("leaves float-placement readbacks unfenced", () => {
        const ctx = freshCtx("deferred");
        applyNext(ctx, "1000", [162, 122, 475, 355], { floating: true, frameOp: "op-1" });
        const found = attempt(ctx);
        assert.equal(found.purpose.kind, "float-placement");
        assert.deepEqual(found.readback, [0, 0, 800, 600], "float lane reports the real pre-commit frame");
        assert.equal(held(ctx), undefined, "float writes never arm the fence");
    });
});
