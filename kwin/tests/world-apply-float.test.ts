// Explicit retained float placement through the production apply path:
// STRICT V4 SYNTHETIC reply (hand-authored inline for mechanical apply
// only and validated below through the real parseWorldReply; scenario
// tokens mirror the retired v3 reply-float.json fixture without converting
// it, and these bytes are not real-core output): the window row carries the stable
// core property token `frame_op`, while this file constructs the apply
// unit directly (transport command outcomes are covered by the entry
// tests): the apply writes the exact native frame once per operation, spends
// before the setter so duplicates never re-place, settles applied only on
// read-back proof, and never lets unrelated later replies steal the native
// float frame. A lost result reply still recovers through the retained row
// token on the next unrelated snapshot.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { applyWorldReply } from "../src/world-apply";
import { WorldAdapterState } from "../src/world-state";
import { parseWorldReply, isWorldRejection, isCoreWorldReply, type WorldReply } from "../../ts/world-client/src/index";
import type { WorldObservation } from "../src/world-observe";
// Stable core property operation identity for the retained float token
// (the explicit frame_op the core would publish for this placement).
const OP = "op-1";
// Centered 60% float placement in the outer-inset work area (800x600 inset
// by outer 4 gives 792x592 at (4,4); 60% is 475x355 centered at
// (162,122)): respects the screen-edge gap like tiled frames.
const TARGET = { x: 162, y: 122, w: 475, h: 355 };

function loadReply(): WorldReply {
    // Hand-authored strict v4 bytes for the retained-float scenario (single
    // output "out", tiled win-b plus floating win-a under the explicit
    // frame_op token). Validated through the real parser, never a v3
    // conversion: scenario tokens (win ids, frame rect, op) mirror the
    // retired reply-float.json fixture.
    const parsed = parseWorldReply(JSON.stringify({
        v: 4, adapter: "broker-1", gen: "gen-1", req: "req-2",
        obs: "1", rev: "1", ready: true, consumed: false,
        source: "req-2", nativeInvalid: "1", clock: "0", gestureAssoc: null, gestureSettledAssoc: null,
        scopes: [
            { scope: { kind: "workspace", out: "out", ws: "ws-1" }, auth: "controlled", reason: "" },
            { scope: { kind: "workspace", out: "out", ws: "ws-2" }, auth: "controlled", reason: "" },
        ],
        workspaces: [
            { id: "ws-1", out: "out", bind: "ws", scope: { kind: "output", out: "out" }, order: 0, mode: "tiled", exist: true, hold: "" },
            { id: "ws-2", out: "out", bind: "", scope: { kind: "output", out: "out" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: true },
        ],
        outputs: [{ out: "out", view: "ws-1", mode: "tiled", hold: "" }],
        windows: [
            {
                win: "win-a", out: "out", ws: "ws-1", alloc: null, frame: [162, 122, 475, 355],
                frame_auth: "untouched", frame_hold: "", member_auth: "untouched", member_hold: "",
                frame_op: "op-1", floating: true, float_origin: "", cmdSeq: null,
                visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
            },
            {
                win: "win-b", out: "out", ws: "ws-1", alloc: [4, 4, 792, 592], frame: [4, 4, 792, 592],
                frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
                frame_op: "", floating: false, float_origin: "", cmdSeq: null,
                visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
            },
        ],
        transfers: [], focusRequest: null, dragPreview: null,
        gestureSettled: null, operationSettled: [], nativeCreations: [], warpRequest: null,
        presentation: {
            foreground: "win-a", rev: "1",
            border: { visible: false, reason: "disabled", subject: null, outsets: null, width: null, radius: null, witness: null },
            underlay: { status: "hidden", reason: "disabled", baseRev: null },
            pager: [{
                out: "out",
                workspaces: [
                    { id: "ws-1", ordinal: 1, label: "1", current: true, occupied: true, containsFocused: true, windows: [{ win: "win-a", frame: [162, 122, 475, 355] }] },
                    { id: "ws-2", ordinal: 2, label: "2", current: false, occupied: false, containsFocused: false, trailing: true, windows: [] },
                ],
            }],
        },
        intentDesired: [], switchSettled: [], diagnostics: [],
    }));
    assert.ok(parsed !== null && !isWorldRejection(parsed));
    const reply = parsed as WorldReply;
    // v4 core replies carry dragPreview (null here); this apply-only leg
    // supplies no transport command outcome. Float placement here uses the
    // retained frame_op token.
    assert.equal(reply.dragPreview, null);
    assert.equal(reply.windows.find((w) => w.win === "win-a")?.frame_op, OP);
    return reply;
}

interface FakeWorld {
    frames: Map<string, { x: number; y: number; w: number; h: number }>;
    sets: string[];
    gesture: boolean;
    stickyA?: boolean;
}

function makeObservation(world: FakeWorld): WorldObservation {
    const win = (id: string) => {
        const rect = world.frames.get(id) ?? { x: 0, y: 0, w: 100, h: 100 };
        return {
            win: id, ref: { id }, out: "out", ws: "ws",
            rect: { ...rect },
            floating: false, fitExcluded: false, fullscreen: false,
            maximized: false, sticky: id === "win-a" && world.stickyA === true, fixedAuto: false, fixedSuppress: false, nativeWs: null,
            hints: { minW: null, minH: null, maxW: null, maxH: null },
            minimized: false,
        };
    };
    return {
        mode: "per-output-local",
        topology: [{ out: "out", order: ["ws"], current: "ws", complete: true, rect: { x: 0, y: 0, w: 800, h: 600 }, primary: true }],
        bindings: [],
        domains: [{
            id: "out", ws: "ws",
            bounds: { x: 0, y: 0, w: 800, h: 600 },
            gap: 8, outer: 4, focused: "win-a", readable: true, hold: "",
            windows: [win("win-a"), win("win-b")], closed: [], complete: true,
        }],
        minimized: [],
        predicate: "both-axes-fixed",
        complete: true,
        gesture: world.gesture,
        focusedGlobal: "",
        foregroundKnown: false,
        screens: [], windowFacts: [], floatIntent: [], tileIntent: [], views: [], closed: [], hostOwned: false, equalCount: true, native: [],
        cursor: null, actionForeground: null, actionCached: null, actionOutputs: [],
        focusFollowsCursor: false, cursorWarp: false,
        switchTarget: "focused-output", freshPlacement: "focused-output-last-focused",
        presentation: { foreground: "", minimized: false, maximized: false, fullscreen: false, cloaked: false, hiddenWorkspace: false, shell: false, frame: null, borderEnabled: false, underlayEnabled: false, borderGap: 0, borderWidth: 0, underlayExtension: 0, chordHeld: false, moveWindow: "", paused: false, pagerOrder: [], pagerFrames: [] },
    };
}

interface EnvOpts {
    throwOnSet?: boolean;
    refuseSet?: boolean;
    setFilter?: (id: string) => boolean;
}

function makeEnv(state: WorldAdapterState, world: FakeWorld, opts: EnvOpts = {}) {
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
        setGeometry: (ref: object, rect: { x: number; y: number; w: number; h: number }) => {
            const id = (ref as { id: string }).id;
            if (opts.throwOnSet) {
                throw new Error("native setter threw");
            }
            if (opts.refuseSet) {
                return false;
            }
            if (opts.setFilter !== undefined && !opts.setFilter(id)) {
                return true;
            }
            world.sets.push(`${id}@${rect.x},${rect.y},${rect.w},${rect.h}`);
            world.frames.set(id, { ...rect });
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

function freshState(reply: WorldReply): WorldAdapterState {
    // Bind the actual synthetic receipt: producer adapter, serving
    // generation, source correlation, and the capture watermark, mirroring
    // the typed v4 apply harness. Never mutates the reply.obs lane.
    const state = new WorldAdapterState(reply.adapter, "owner-a");
    assert.equal(state.onDiscovery(reply.gen, reply.adapter, "disc-1", "disc-1"), true);
    const flight = state.beginCapture(reply.source, null);
    assert.ok(flight !== null);
    assert.deepEqual(state.acceptReply(reply, reply.source, flight.watermark), { applied: true, reason: "accepted" });
    return state;
}

// Local dispatch-record oracle (verdict transport deleted): a dispatched
// operation records once and never re-dispatches this generation; the raw
// attempt rows plus fresh facts are the settlement evidence the core owns.
function heldAmbiguous(state: WorldAdapterState, op: string): boolean {
    return state.isDispatched(op);
}

// Accept a genuinely newer correlated capture on the SAME state (never a
// freshState: spent dispatches and retained tokens survive): fresh native
// fence, exact new source correlation, an independent later obs "2" (never
// derived from the local fence), rev "3", and the bound receipt's
// nativeInvalid watermark plus a monotonic clock, all strict-validated
// through the real parser before acceptReply, exactly like the typed v4
// binding harness (world-v4-binding-apply.test.ts re-captures under
// "src-b"). Returns the actually parsed shape, never unchecked edits.
function acceptLater(state: WorldAdapterState, reply: WorldReply, source: string): WorldReply {
    state.invalidate();
    const flight = state.beginCapture(source, null);
    assert.ok(flight !== null);
    // The wire projection strips ONLY the parser-inserted defaults the real
    // parser fills on read (workspace `trailing: false`, pager
    // `trailing: false`, `suspendedOutput: null`): the wire omits them and
    // present-but-false/null refuses.
    const { suspendedOutput, ...presentationRest } = reply.presentation;
    const wire = {
        ...reply,
        v: 4,
        req: source,
        source,
        rev: "3",
        obs: "2",
        nativeInvalid: flight.watermark,
        clock: "1",
        workspaces: reply.workspaces.map((w) => {
            if (w.trailing) return { ...w };
            const { id, out, bind, scope, order, mode, exist, hold } = w;
            return { id, out, bind, scope, order, mode, exist, hold };
        }),
        presentation: {
            ...presentationRest,
            ...(suspendedOutput === null ? {} : { suspendedOutput }),
            pager: reply.presentation.pager.map((p) => ({
                ...p,
                workspaces: p.workspaces.map((w) => {
                    if (w.trailing) return { ...w };
                    const { id, ordinal, label, current, occupied, containsFocused, windows } = w;
                    return { id, ordinal, label, current, occupied, containsFocused, windows };
                }),
            })),
        },
    };
    const parsed = parseWorldReply(JSON.stringify(wire));
    assert.ok(parsed !== null && isCoreWorldReply(parsed), "later capture stays strict v4");
    if (!isCoreWorldReply(parsed)) {
        throw new Error("later capture must parse as a core reply");
    }
    assert.deepEqual(state.acceptReply(parsed, source, flight.watermark), { applied: true, reason: "accepted" });
    assert.equal(state.lastAcceptedRev, "3");
    return parsed;
}

describe("world float placement", () => {
    it("places the exact core rect once under the explicit token, never re-places", () => {
        const reply = loadReply();
        const world: FakeWorld = {
            // win-b already converges so only the float placement writes.
            frames: new Map([
                ["win-a", { x: 10, y: 10, w: 100, h: 100 }],
                ["win-b", { x: 404, y: 0, w: 396, h: 600 }],
            ]),
            sets: [],
            gesture: false,
        };
        // The tiled win-b row converges exactly, so only the float placement writes.
        reply.windows.find((w) => w.win === "win-b")!.frame = [0, 0, 800, 600];
        reply.windows.find((w) => w.win === "win-b")!.alloc = [0, 0, 800, 600];
        world.frames.set("win-b", { x: 0, y: 0, w: 800, h: 600 });
        const state = freshState(reply);
        // beginCapture clears dirty at flight start; the dispatch below
        // must re-dirty for its follow-up.
        state.dirty = false;
        const first = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply,
        });
        assert.deepEqual(world.sets.filter((c) => c.startsWith("win-a@")), ["win-a@162,122,475,355"]);
        assert.ok(first.geometryWrites >= 1);
        assert.deepEqual(world.frames.get("win-a"), TARGET);
        assert.equal(heldAmbiguous(state, OP), true, "dispatch recorded once; the raw attempt rides, core owns settlement");
        assert.deepEqual(state.framesForReport().filter((a) => a.purpose.kind === "float-placement" && a.purpose.op === OP).length, 1, "one raw frame attempt recorded");
        assert.equal(state.dirty, true, "dispatch schedules a follow-up capture");
        // A duplicate reply (same operation) never double-places.
        const second = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply,
        });
        assert.equal(second.geometryWrites, 0);
        assert.deepEqual(world.sets.filter((c) => c.startsWith("win-a@")), ["win-a@162,122,475,355"]);
    });

    it("recovers a lost result reply through the retained row token on the next snapshot", () => {
        const reply = loadReply();
        const world: FakeWorld = {
            frames: new Map([
                ["win-a", { x: 10, y: 10, w: 100, h: 100 }],
                ["win-b", { x: 0, y: 0, w: 800, h: 600 }],
            ]),
            sets: [],
            gesture: false,
        };
        reply.windows.find((w) => w.win === "win-b")!.frame = [0, 0, 800, 600];
        reply.windows.find((w) => w.win === "win-b")!.alloc = [0, 0, 800, 600];
        const state = freshState(reply);
        // The first reply (with the one-shot result) is dropped before any
        // adapter setter: nothing applies and nothing is spent.
        assert.equal(state.floatSpent.size, 0);
        // The next unrelated snapshot carries no result but retains the
        // same explicit operation token with the same target. It arrives as
        // a genuinely accepted correlated capture at rev "3" on the same
        // state; the dropped first reply spent nothing, so this apply does
        // the work.
        assert.equal(state.isDispatched(OP), false, "dropped first reply dispatched nothing");
        const later = acceptLater(state, reply, "req-3");
        const applied = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply: later,
        });
        assert.ok(applied.geometryWrites >= 1);
        assert.deepEqual(world.sets.filter((c) => c.startsWith("win-a@")), ["win-a@162,122,475,355"]);
        assert.deepEqual(world.frames.get("win-a"), TARGET);
        assert.equal(heldAmbiguous(state, OP), true, "dispatch recorded once; the raw attempt rides, core owns settlement");
    });

    it("spends nothing on a stale final gate, then places once on a fresh capture", () => {
        const reply = loadReply();
        const world: FakeWorld = {
            frames: new Map([
                ["win-a", { x: 10, y: 10, w: 100, h: 100 }],
                ["win-b", { x: 0, y: 0, w: 800, h: 600 }],
            ]),
            sets: [],
            gesture: false,
        };
        reply.windows.find((w) => w.win === "win-b")!.frame = [0, 0, 800, 600];
        reply.windows.find((w) => w.win === "win-b")!.alloc = [0, 0, 800, 600];
        const state = freshState(reply);
        // Live homing drifted since the observation was captured: the
        // lane-level freshness still passes, but the final pre-setter
        // gate fails closed before anything is spent.
        let calls = 0;
        const staleEnv = {
            ...makeEnv(state, world),
            readLiveMembership: () => ({ out: "out", ws: "drifted" }),
            setGeometry: (ref: object, rect: { x: number; y: number; w: number; h: number }) => {
                calls += 1;
                return makeEnv(state, world).setGeometry(ref, rect);
            },
        };
        const stale = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...staleEnv,
            observation: makeObservation(world),
            reply,
        });
        assert.equal(calls, 0, "stale final gate runs no native setter");
        assert.ok(!state.floatSpent.has(OP), "stale veto spends no one-shot token");
        assert.deepEqual(state.framesForReport().filter((a) => a.purpose.kind === "float-placement" && a.purpose.op === OP), [], "stale veto records no attempt");
        assert.equal(stale.stoppedMidApply, true, "stale homing stops the apply");
        // A fresh capture (homing converged) retries the still-undispatched
        // desire exactly once.
        const fresh = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply,
        });
        assert.ok(fresh.geometryWrites >= 1, "fresh capture places");
        assert.deepEqual(world.sets.filter((c) => c.startsWith("win-a@")), ["win-a@162,122,475,355"]);
        assert.equal(heldAmbiguous(state, OP), true, "dispatch recorded once after the fresh gate");
    });

    it("lets unrelated later replies keep the retained frame without stealing", () => {
        const reply = loadReply();
        const world: FakeWorld = {
            frames: new Map([
                ["win-a", { x: 10, y: 10, w: 100, h: 100 }],
                ["win-b", { x: 0, y: 0, w: 800, h: 600 }],
            ]),
            sets: [],
            gesture: false,
        };
        reply.windows.find((w) => w.win === "win-b")!.frame = [0, 0, 800, 600];
        reply.windows.find((w) => w.win === "win-b")!.alloc = [0, 0, 800, 600];
        const state = freshState(reply);
        applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null, ...makeEnv(state, world), observation: makeObservation(world), reply });
        assert.deepEqual(world.frames.get("win-a"), TARGET);
        // An unrelated later reply without the token and without a result:
        // the native frame stands untouched. The tokenless later wire is
        // genuinely accepted on the same state at rev "3"; the spent
        // dispatch survives the re-accept, so the zero writes below prove
        // token absence.
        const tokenless: WorldReply = {
            ...reply,
            windows: reply.windows.map((w) =>
                w.win === "win-a" ? { ...w, frame_op: "" } : w,
            ),
        };
        const later = acceptLater(state, tokenless, "req-3");
        assert.equal(state.isDispatched(OP), true, "re-accept preserves the spent float dispatch");
        const again = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply: later,
        });
        assert.equal(again.geometryWrites, 0);
        assert.deepEqual(world.sets.filter((c) => c.startsWith("win-a@")), ["win-a@162,122,475,355"]);
        assert.deepEqual(world.frames.get("win-a"), TARGET);
    });

    it("never writes ordinary float geometry without an explicit token", () => {
        const reply = loadReply();
        const world: FakeWorld = {
            frames: new Map([
                ["win-a", { x: 10, y: 10, w: 100, h: 100 }],
                ["win-b", { x: 0, y: 0, w: 800, h: 600 }],
            ]),
            sets: [],
            gesture: false,
        };
        reply.windows.find((w) => w.win === "win-b")!.frame = [0, 0, 800, 600];
        reply.windows.find((w) => w.win === "win-b")!.alloc = [0, 0, 800, 600];
        // Strip the token but keep a differing retained frame: no write.
        const tokenless: WorldReply = {
            ...reply,
            dragPreview: null,
            windows: reply.windows.map((w) =>
                w.win === "win-a" ? { ...w, frame_op: "" } : w,
            ),
        };
        const state = freshState(tokenless);
        const out = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply: tokenless,
        });
        assert.equal(out.geometryWrites, 0);
        assert.deepEqual(world.sets.filter((c) => c.startsWith("win-a@")), []);
        assert.deepEqual(world.frames.get("win-a"), { x: 10, y: 10, w: 100, h: 100 });
    });

    it("a stale reply applies nothing", () => {
        const reply = loadReply();
        const world: FakeWorld = {
            frames: new Map([
                ["win-a", { x: 10, y: 10, w: 100, h: 100 }],
                ["win-b", { x: 0, y: 0, w: 800, h: 600 }],
            ]),
            sets: [],
            gesture: false,
        };
        reply.windows.find((w) => w.win === "win-b")!.frame = [0, 0, 800, 600];
        reply.windows.find((w) => w.win === "win-b")!.alloc = [0, 0, 800, 600];
        const state = freshState(reply);
        const mark = state.currentInvalid;
        state.invalidate();
        const stale: WorldReply = { ...reply };
        const out = applyWorldReply({ dispatchWatermark: mark, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply: stale,
        });
        assert.equal(out.geometryWrites, 0);
        assert.deepEqual(world.sets, []);
        assert.equal(heldAmbiguous(state, OP), false, "stale reply dispatches nothing");
    });

    it("a throw after the setter holds ambiguous without repeating", () => {
        const reply = loadReply();
        const world: FakeWorld = {
            frames: new Map([
                ["win-a", { x: 10, y: 10, w: 100, h: 100 }],
                ["win-b", { x: 0, y: 0, w: 800, h: 600 }],
            ]),
            sets: [],
            gesture: false,
        };
        reply.windows.find((w) => w.win === "win-b")!.frame = [0, 0, 800, 600];
        reply.windows.find((w) => w.win === "win-b")!.alloc = [0, 0, 800, 600];
        const state = freshState(reply);
        let calls = 0;
        const env = {
            ...makeEnv(state, world, { throwOnSet: true }),
            observation: makeObservation(world),
            reply,
        };
        const throwing = {
            ...env,
            dispatchWatermark: state.currentInvalid,
            takeResult: null,
            setGeometry: (ref: object, rect: { x: number; y: number; w: number; h: number }) => {
                calls += 1;
                void rect;
                void ref;
                throw new Error("native setter threw");
            },
        };
        const out = applyWorldReply(throwing);
        assert.ok(out.held >= 1);
        assert.equal(calls, 1);
        assert.equal(heldAmbiguous(state, OP), true, "dispatch record stays; the raw creation-style attempt rides");
        // The ambiguous operation never repeats without fresh proof.
        const again = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply,
        });
        assert.equal(calls, 1);
        assert.equal(again.geometryWrites, 0);
    });

    it("an already-ambiguous operation holds without a setter", () => {
        const reply = loadReply();
        const world: FakeWorld = {
            frames: new Map([
                ["win-a", { x: 10, y: 10, w: 100, h: 100 }],
                ["win-b", { x: 0, y: 0, w: 800, h: 600 }],
            ]),
            sets: [],
            gesture: false,
        };
        reply.windows.find((w) => w.win === "win-b")!.frame = [0, 0, 800, 600];
        reply.windows.find((w) => w.win === "win-b")!.alloc = [0, 0, 800, 600];
        const state = freshState(reply);
        state.markDispatched(OP);
        let calls = 0;
        const env = makeEnv(state, world);
        const out = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...env,
            setGeometry: (ref: object, rect: { x: number; y: number; w: number; h: number }) => {
                calls += 1;
                return env.setGeometry(ref, rect);
            },
            observation: makeObservation(world),
            reply,
        });
        assert.equal(calls, 0);
        assert.ok(out.held >= 1);
    });

    it("a post-apply manual move supersedes instead of fighting", () => {
        const reply = loadReply();
        const world: FakeWorld = {
            frames: new Map([
                ["win-a", { x: 10, y: 10, w: 100, h: 100 }],
                ["win-b", { x: 0, y: 0, w: 800, h: 600 }],
            ]),
            sets: [],
            gesture: false,
        };
        reply.windows.find((w) => w.win === "win-b")!.frame = [0, 0, 800, 600];
        reply.windows.find((w) => w.win === "win-b")!.alloc = [0, 0, 800, 600];
        const state = freshState(reply);
        applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null, ...makeEnv(state, world), observation: makeObservation(world), reply });
        assert.equal(heldAmbiguous(state, OP), true, "dispatch record stays; no second native write");
        // The user moves the float elsewhere; the retained token still rides
        // a later reply (the core has not settled yet).
        world.frames.set("win-a", { x: 300, y: 300, w: 200, h: 150 });
        const later = acceptLater(state, reply, "req-3");
        assert.equal(state.isDispatched(OP), true, "re-accept preserves the spent float dispatch");
        const moved = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply: later,
        });
        assert.equal(moved.geometryWrites, 0);
        assert.deepEqual(world.sets.filter((c) => c.startsWith("win-a@")), ["win-a@162,122,475,355"]);
        assert.deepEqual(world.frames.get("win-a"), { x: 300, y: 300, w: 200, h: 150 });
        assert.equal(heldAmbiguous(state, OP), true, "external move holds without re-actuation; core settles from the attempt");
    });

    it("an explicit refusal records the refused row without repeating", () => {
        const reply = loadReply();
        const world: FakeWorld = {
            frames: new Map([
                ["win-a", { x: 10, y: 10, w: 100, h: 100 }],
                ["win-b", { x: 0, y: 0, w: 800, h: 600 }],
            ]),
            sets: [],
            gesture: false,
        };
        reply.windows.find((w) => w.win === "win-b")!.frame = [0, 0, 800, 600];
        reply.windows.find((w) => w.win === "win-b")!.alloc = [0, 0, 800, 600];
        const state = freshState(reply);
        let calls = 0;
        const env = makeEnv(state, world, { refuseSet: true });
        const out = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...env,
            setGeometry: (ref: object, rect: { x: number; y: number; w: number; h: number }) => {
                calls += 1;
                return env.setGeometry(ref, rect);
            },
            observation: makeObservation(world),
            reply,
        });
        assert.equal(calls, 1);
        assert.equal(state.lastClock, "0", "default lastClock is the zero sentinel");
        assert.equal(heldAmbiguous(state, OP), true, "dispatch record stays; the refused row rides, core owns refusal");
        assert.deepEqual(
            state.framesForReport().filter((a) => a.purpose.kind === "float-placement" && a.purpose.op === OP),
            [{ win: "win-a", target: [162, 122, 475, 355], disposition: { kind: "called", setter: "refused" }, readback: [10, 10, 100, 100], dpiBefore: null, dpiAfter: null, attemptId: "1", attemptMs: null, purpose: { kind: "float-placement", op: OP, pre: [10, 10, 100, 100] } }],
            "refused disposition plus unchanged prewrite rides the next report",
        );
        const again = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply,
        });
        assert.equal(calls, 1);
        assert.equal(again.geometryWrites, 0);
        void out;
    });

    it("suspends placement behind the gesture barrier without spending", () => {
        const reply = loadReply();
        const world: FakeWorld = {
            frames: new Map([["win-a", { x: 10, y: 10, w: 100, h: 100 }]]),
            sets: [] as string[],
            gesture: true,
        };
        const state = freshState(reply);
        // beginCapture clears dirty at flight start; the apply below starts
        // from a clean capture.
        state.dirty = false;
        const held = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply,
        });
        assert.ok(held.held >= 1);
        assert.equal(world.sets.length, 0);
        assert.ok(!state.floatSpent.has(OP), "gesture hold stays unspent so the target retries");
        assert.equal(state.dirty, false, "pure hold with no dispatch schedules no follow-up capture");
        assert.deepEqual(state.framesForReport(), [], "pure hold records no attempt");
        // After the barrier lifts the same retained token still places.
        world.gesture = false;
        const placed = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply,
        });
        assert.deepEqual(world.sets.filter((c) => c.startsWith("win-a@")), ["win-a@162,122,475,355"]);
        assert.equal(heldAmbiguous(state, OP), true, "dispatch recorded once after the barrier lifts; core owns settlement");
        void placed;
    });

    it("places the sticky-on retained placement when the sticky fact lands first, exactly once", () => {
        // E10 retry leg: the sticky state write landed in an earlier pass
        // whose geometry placement was held before dispatch, so the first
        // observation carrying the placement already reads sticky=true.
        // Core keeps the one-shot frame_op published until a frame attempt
        // settles it (and withdraws it on a provable external move), so
        // the placement must still land exactly once here.
        const reply = loadReply();
        const world: FakeWorld = {
            frames: new Map([
                ["win-a", { x: 10, y: 10, w: 100, h: 100 }],
                ["win-b", { x: 0, y: 0, w: 800, h: 600 }],
            ]),
            sets: [],
            gesture: false,
            stickyA: true,
        };
        reply.windows.find((w) => w.win === "win-b")!.frame = [0, 0, 800, 600];
        reply.windows.find((w) => w.win === "win-b")!.alloc = [0, 0, 800, 600];
        const state = freshState(reply);
        const applied = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply,
        });
        assert.ok(applied.geometryWrites >= 1, "sticky-observed placement writes");
        assert.deepEqual(world.sets.filter((c) => c.startsWith("win-a@")), ["win-a@162,122,475,355"]);
        assert.deepEqual(world.frames.get("win-a"), TARGET);
        assert.equal(heldAmbiguous(state, OP), true, "dispatch recorded once on the retry");
        // A later manual move of the sticky window is never overwritten:
        // the spent dispatch record blocks any re-place on duplicates.
        world.frames.set("win-a", { x: 50, y: 60, w: 300, h: 200 });
        const again = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply,
        });
        assert.equal(again.geometryWrites, 0);
        assert.deepEqual(world.sets.filter((c) => c.startsWith("win-a@")), ["win-a@162,122,475,355"]);
        assert.deepEqual(world.frames.get("win-a"), { x: 50, y: 60, w: 300, h: 200 }, "manual sticky frame stands");
        // A manual move between the retry capture and the apply is held
        // by the manual-change race gate: nothing writes, nothing spends.
        const raceWorld: FakeWorld = {
            frames: new Map([
                ["win-a", { x: 10, y: 10, w: 100, h: 100 }],
                ["win-b", { x: 0, y: 0, w: 800, h: 600 }],
            ]),
            sets: [],
            gesture: false,
            stickyA: true,
        };
        reply.windows.find((w) => w.win === "win-b")!.frame = [0, 0, 800, 600];
        reply.windows.find((w) => w.win === "win-b")!.alloc = [0, 0, 800, 600];
        const raceState = freshState(reply);
        const raceObs = makeObservation(raceWorld);
        raceWorld.frames.set("win-a", { x: 70, y: 80, w: 320, h: 210 });
        const raced = applyWorldReply({ dispatchWatermark: raceState.currentInvalid, takeResult: null,
            ...makeEnv(raceState, raceWorld),
            observation: raceObs,
            reply,
        });
        assert.equal(raced.geometryWrites, 0, "manual move after capture holds the placement");
        assert.deepEqual(raceWorld.sets, [], "race hold runs no native setter");
        assert.equal(raceState.isDispatched(OP), false, "race hold spends no dispatch");
        assert.deepEqual(raceWorld.frames.get("win-a"), { x: 70, y: 80, w: 320, h: 210 }, "manual frame stands");
    });

    it("retires the float spend on core settlement without re-placing", () => {
        const reply = loadReply();
        const world: FakeWorld = {
            frames: new Map([
                ["win-a", { x: 10, y: 10, w: 100, h: 100 }],
                ["win-b", { x: 0, y: 0, w: 800, h: 600 }],
            ]),
            sets: [],
            gesture: false,
        };
        reply.windows.find((w) => w.win === "win-b")!.frame = [0, 0, 800, 600];
        reply.windows.find((w) => w.win === "win-b")!.alloc = [0, 0, 800, 600];
        const state = freshState(reply);
        applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply,
        });
        assert.deepEqual(world.sets.filter((c) => c.startsWith("win-a@")), ["win-a@162,122,475,355"]);
        assert.equal(state.floatSpent.has(OP), true, "placement spends the token");
        // A later accepted reply carries the core terminal settlement
        // for the same op while still publishing the token lane: the
        // spend retires, the dispatch fence stays, nothing re-places.
        const settled: WorldReply = {
            ...reply,
            operationSettled: [{ win: "win-a", kind: "float", op: OP, outcome: "float-frame-proven", cause: "" }],
        };
        const later = acceptLater(state, settled, "req-3");
        const again = applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null,
            ...makeEnv(state, world),
            observation: makeObservation(world),
            reply: later,
        });
        assert.equal(again.geometryWrites, 0, "settled op never re-places");
        assert.deepEqual(world.sets.filter((c) => c.startsWith("win-a@")), ["win-a@162,122,475,355"]);
        assert.equal(state.floatSpent.has(OP), false, "core settlement retires the float spend");
        assert.equal(state.isDispatched(OP), true, "published token lane keeps the dispatch fence");
    });

    it("a never-converging tiled row never suppresses the explicit float target", () => {
        const reply = loadReply();
        const world: FakeWorld = {
            frames: new Map([
                ["win-a", { x: 10, y: 10, w: 100, h: 100 }],
                ["win-b", { x: 1, y: 1, w: 10, h: 10 }],
            ]),
            sets: [],
            gesture: false,
        };
        // win-b never converges (its setter is filtered out), so every
        // Controlled mismatch writes with no local budget; the core owns
        // stop/resume through later desires. The explicit float target
        // for win-a still places exactly once.
        const state = freshState(reply);
        const env = makeEnv(state, world, { setFilter: (id) => id === "win-a" });
        for (let i = 0; i < 5; i += 1) {
            applyWorldReply({ dispatchWatermark: state.currentInvalid, takeResult: null, ...env, observation: makeObservation(world), reply });
        }
        assert.deepEqual(world.sets.filter((c) => c.startsWith("win-a@")), ["win-a@162,122,475,355"]);
        assert.equal(state.framesForReport().filter((a) => a.win === "win-b").length, 1, "latest-wins keeps one row per window");
        assert.equal(heldAmbiguous(state, OP), true, "explicit float dispatch recorded once; tiled retries never touch it");
    });
});
