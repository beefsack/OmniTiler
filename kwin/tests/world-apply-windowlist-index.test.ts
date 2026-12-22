// Roster-scoped pass-local windowList indexing (Track 2B apply cost):
// production apply paths run over the real createWorldApplyHost (the host
// world-entry spreads into applyWorldReply) against a counting fake
// surface. Ordinary one-off fences keep the original enumerating helper
// (counts below are the pre-index values, pinned as no-change guards);
// only roster reads reuse one enumeration within a pass segment, every
// host native setter invalidates before and after its call, and a roster
// read re-entering during a setter can never populate a reusable
// snapshot. readRosterWitness stays a deliberate fresh cut (and is the
// one read that repopulates the roster index); desktopOccupants stays
// raw. Windows disappearing during a setter must never receive a write
// through the stale observed handle. The roster count regression at the
// real entry boundary (10/30 windows) lives in
// world-apply-actuation.test.ts; this file pins the ordinary-path and
// mutation-guard behaviour. Counts are exact windowList() calls.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { applyWorldReply, type ApplyEnv } from "../src/world-apply";
import { createWorldApplyHost, type WorldApplyHost } from "../src/world-native";
import { WorldAdapterState } from "../src/world-state";
import { parseWorldReply, isCoreWorldReply } from "../../ts/world-client/src/index";
import { DISABLED_PRESENTATION } from "./world-wire-harness";

type Obs = ApplyEnv["observation"];
type Reply = ApplyEnv["reply"];

interface FakeDesktop { id: string; name: string }
interface FakeWin {
    internalId: string;
    managed: boolean;
    deleted: boolean;
    transient: boolean;
    transientFor: unknown;
    modal: boolean;
    output: { name: string };
    desktops: FakeDesktop[];
    onAllDesktops: boolean;
    minimized: boolean;
    hidden: boolean;
    fullScreen: boolean;
    maximizeMode: number;
    frameGeometry: { x: number; y: number; width: number; height: number };
    setMaximize: (maximized: boolean, activated: boolean) => boolean;
}


interface WindowSpec {
    win: string;
    out?: string;
    wsNative?: string;
    maximized?: boolean;
    onFrameWrite?: (win: FakeWin) => void;
    onClear?: (win: FakeWin) => void;
}

interface FakeHost {
    surface: object;
    host: WorldApplyHost;
    liveWins: FakeWin[];
    reads: () => number;
    geometryWrites: string[];
    clearCalls: string[];
    refOf: (win: string) => FakeWin;
    setBreakList: (broken: boolean) => void;
}

function makeFakeHost(specs: WindowSpec[], opts?: { laggedSend?: boolean }): FakeHost {
    const d1: FakeDesktop = { id: "native-1", name: "Desktop 1" };
    const d2: FakeDesktop = { id: "native-2", name: "Desktop 2" };
    const geometryWrites: string[] = [];
    const clearCalls: string[] = [];
    let reads = 0;
    let breakList = false;
    const liveWins: FakeWin[] = specs.map((spec) => {
        let frame = { x: 0, y: 0, width: 200, height: 200 };
        const win: FakeWin = {
            internalId: spec.win,
            managed: true, deleted: false, transient: false, transientFor: null, modal: false,
            output: { name: spec.out ?? "out" },
            desktops: [spec.wsNative === "native-2" ? d2 : d1],
            onAllDesktops: false,
            minimized: false, hidden: false, fullScreen: false,
            maximizeMode: spec.maximized ? 3 : 0,
            frameGeometry: frame,
            setMaximize: () => {
                clearCalls.push(spec.win);
                win.maximizeMode = 0;
                spec.onClear?.(win);
                return true;
            },
        };
        Object.defineProperty(win, "frameGeometry", {
            enumerable: true,
            get: () => frame,
            set: (next: { x: number; y: number; width: number; height: number }) => {
                geometryWrites.push(spec.win);
                frame = next;
                spec.onFrameWrite?.(win);
            },
        });
        return win;
    });
    const currentByOutput: Record<string, FakeDesktop> = { out: d1, "out-2": d2 };
    const surface = {
        windowList: () => {
            reads += 1;
            if (breakList) throw new Error("windowList unavailable");
            return [...liveWins];
        },
        screens: [{ name: "out" }, { name: "out-2" }],
        desktops: [d1, d2],
        activeWindow: null,
        currentDesktopForScreen: (screen: { name: string }) => currentByOutput[screen.name] ?? d1,
        sendClientToScreen: (ref: unknown, out: { name: string }) => {
            const win = ref as FakeWin;
            const name = out.name;
            if (opts?.laggedSend) {
                // Pinned lag echo: desktop lands on the target current
                // while output propagation still names the source.
                win.desktops = [d2];
            } else {
                win.output = { name };
                win.desktops = [d2];
            }
        },
    };
    return {
        surface,
        host: createWorldApplyHost(surface, (value, property) => Reflect.get(value, property)),
        liveWins,
        reads: () => reads,
        geometryWrites,
        clearCalls,
        refOf: (win) => {
            const found = liveWins.find((w) => w.internalId === win);
            assert.ok(found);
            return found;
        },
        setBreakList: (broken) => {
            breakList = broken;
        },
    };
}

function makeObs(specs: WindowSpec[], refs: Map<string, FakeWin>): Obs {
    const windows = specs.map((s) => ({
        win: s.win, ref: refs.get(s.win) as object,
        out: s.out ?? "out", ws: s.wsNative ?? "native-1",
        rect: { x: 0, y: 0, w: 200, h: 200 },
        floating: false, fitExcluded: false,
        fullscreen: false, maximized: s.maximized ?? false, sticky: false,
        fixedAuto: false, fixedSuppress: false, nativeWs: null,
        hints: { minW: null, minH: null, maxW: null, maxH: null },
        minimized: false,
    }));
    return {
        mode: "per-output-local",
        topology: [
            { out: "out", order: ["native-1", "native-2"], current: "native-1", complete: true, rect: { x: 0, y: 0, w: 800, h: 600 }, primary: true },
            { out: "out-2", order: ["native-1", "native-2"], current: "native-2", complete: true, rect: { x: 800, y: 0, w: 800, h: 600 }, primary: false },
        ],
        bindings: [],
        domains: [{
            id: "out", ws: "native-1", bounds: { x: 0, y: 0, w: 800, h: 600 },
            gap: 8, outer: 0, focused: "", readable: true, hold: "",
            complete: true, windows, closed: [],
        }],
        minimized: [], predicate: "both-axes-fixed", complete: true,
        gesture: false, focusedGlobal: "", foregroundKnown: false,
        screens: [], windowFacts: [], floatIntent: [], tileIntent: [], views: [], closed: [], hostOwned: false, equalCount: true, native: [],
        cursor: null, actionForeground: null, actionCached: null, actionOutputs: [],
        focusFollowsCursor: false, cursorWarp: false,
        switchTarget: "focused-output", freshPlacement: "focused-output-last-focused",
        presentation: { foreground: "", minimized: false, maximized: false, fullscreen: false, cloaked: false, hiddenWorkspace: false, shell: false, frame: null, borderEnabled: false, underlayEnabled: false, borderGap: 0, borderWidth: 0, underlayExtension: 0, chordHeld: false, moveWindow: "", paused: false, pagerOrder: [], pagerFrames: [] },
    };
}

const CLEAR_STATE = [{ property: "maximized", value: false, auth: "controlled", reason: "", cmdSeq: null, automaticClear: true }];

function winRow(win: string, opts?: {
    out?: string; ws?: string; frame?: [number, number, number, number] | null;
    state?: unknown[];
}): Record<string, unknown> {
    return {
        win, out: opts?.out ?? "out", ws: opts?.ws ?? "ws1",
        alloc: null, frame: opts?.frame ?? null,
        frame_auth: "controlled", frame_hold: "",
        member_auth: "controlled", member_hold: "",
        frame_op: "", floating: false, float_origin: "", cmdSeq: null,
        visibility: null, visibility_auth: "untouched", visibility_hold: "",
        state: opts?.state ?? [],
    };
}

function wsRow(id: string, out: string, bind: string, order: number): Record<string, unknown> {
    return { id, out, bind, scope: { kind: "output", out }, order, mode: "tiled", exist: true, hold: "" };
}

function makeReply(windows: Record<string, unknown>[], transfers: Record<string, unknown>[] = []): Reply {
    const text = JSON.stringify({
        v: 4, adapter: "test-adapter", gen: "gen-1", req: "req-1",
        obs: "1", rev: "7", ready: true, consumed: false,
        source: "req-1", nativeInvalid: "1", clock: "1",
        gestureSettled: null, gestureAssoc: null, gestureSettledAssoc: null,
        operationSettled: [], nativeCreations: [], warpRequest: null,
        intentDesired: [], switchSettled: [], diagnostics: [],
        presentation: DISABLED_PRESENTATION,
        scopes: [{ scope: { kind: "workspace", out: "out", ws: "ws1" }, auth: "controlled", reason: "" }],
        workspaces: [
            wsRow("ws1", "out", "native-1", 0), wsRow("ws2", "out", "native-2", 1),
            wsRow("ws1", "out-2", "native-1", 0), wsRow("ws2", "out-2", "native-2", 1),
        ],
        outputs: [], windows, transfers, focusRequest: null, dragPreview: null,
    });
    const parsed = parseWorldReply(text);
    assert.ok(parsed !== null && isCoreWorldReply(parsed));
    if (!isCoreWorldReply(parsed)) throw new Error("unreachable");
    return parsed;
}

function setupEnv(fake: FakeHost, specs: WindowSpec[], reply: Reply): ApplyEnv {
    const state = new WorldAdapterState("test-adapter", "owner-a");
    state.onDiscovery("gen-1", "test-adapter");
    state.invalidate();
    assert.ok(state.beginCapture("req-1", null) !== null);
    assert.deepEqual(state.acceptReply(reply, "req-1", state.currentInvalid), { applied: true, reason: "accepted" });
    const refs = new Map(specs.map((s) => [s.win, fake.refOf(s.win)]));
    return {
        state,
        observation: makeObs(specs, refs),
        reply,
        dispatchWatermark: state.currentInvalid,
        takeResult: null,
        log: () => undefined,
        ...fake.host,
    };
}

describe("pass-local windowList index in production apply", () => {
    it("keeps original fence enumerations on the ordinary clear path", () => {
        const specs: WindowSpec[] = [
            { win: "win-a", maximized: true },
            { win: "win-b", maximized: true },
        ];
        const fake = makeFakeHost(specs);
        const reply = makeReply([
            winRow("win-a", { state: CLEAR_STATE }),
            winRow("win-b", { state: CLEAR_STATE }),
        ]);
        const result = applyWorldReply(setupEnv(fake, specs, reply));
        assert.equal(result.clears, 2);
        assert.deepEqual(fake.clearCalls, ["win-a", "win-b"]);
        // Ordinary fences are deliberately not indexed: entry + final
        // fence per window, the original counts.
        assert.equal(fake.reads(), 4, `windowList reads=${fake.reads()}`);
    });

    it("never writes a window that disappears during a sibling clear setter", () => {
        let fake: FakeHost;
        const specs: WindowSpec[] = [
            {
                win: "win-a", maximized: true,
                onClear: () => {
                    const i = fake.liveWins.findIndex((w) => w.internalId === "win-b");
                    assert.ok(i >= 0);
                    fake.liveWins.splice(i, 1);
                },
            },
            { win: "win-b", maximized: true },
        ];
        fake = makeFakeHost(specs);
        const reply = makeReply([
            winRow("win-a", { state: CLEAR_STATE }),
            winRow("win-b", { state: CLEAR_STATE }),
        ]);
        const result = applyWorldReply(setupEnv(fake, specs, reply));
        assert.equal(result.clears, 1);
        assert.deepEqual(fake.clearCalls, ["win-a"], "win-b must not be cleared through its stale handle");
        assert.equal(result.stoppedMidApply, true);
        // win-a entry+final (2) plus win-b's fresh entry fence naming it
        // gone (1): the original counts, with the same stop.
        assert.equal(fake.reads(), 3, `windowList reads=${fake.reads()}`);
    });

    it("re-reads after the frame setter before writing the next window", () => {
        let fake: FakeHost;
        const specs: WindowSpec[] = [
            {
                win: "win-a",
                onFrameWrite: () => {
                    const i = fake.liveWins.findIndex((w) => w.internalId === "win-b");
                    assert.ok(i >= 0);
                    fake.liveWins.splice(i, 1);
                },
            },
            { win: "win-b" },
        ];
        fake = makeFakeHost(specs);
        const reply = makeReply([
            winRow("win-a", { frame: [10, 0, 200, 200] }),
            winRow("win-b", { frame: [20, 0, 200, 200] }),
        ]);
        const result = applyWorldReply(setupEnv(fake, specs, reply));
        assert.equal(result.geometryWrites, 1);
        assert.deepEqual(fake.geometryWrites, ["win-a"], "win-b frame must not be written after it disappeared");
        assert.equal(result.stoppedMidApply, true);
        // One fresh enumeration per fence, as before: a cache surviving
        // the setter would read 1 and write win-b.
        assert.equal(fake.reads(), 2, `windowList reads=${fake.reads()}`);
    });

    it("keeps original fence enumerations on a cross-output transfer", () => {
        const specs: WindowSpec[] = [{ win: "win-a" }];
        const fake = makeFakeHost(specs, { laggedSend: true });
        const reply = makeReply(
            [winRow("win-a", { out: "out-2", ws: "ws2" })],
            [{ op: "op-1", kind: "window", win: "win-a", out: "out-2", ws: "ws2", follow: false, held: false, cmdSeq: null, parent: null, detachedDestination: null }],
        );
        const result = applyWorldReply(setupEnv(fake, specs, reply));
        assert.equal(result.membershipWrites, 1);
        // Lagged output proof holds for the next capture, as before.
        assert.equal(result.held, 1);
        // Ordinary fences are not indexed: pre-setter fence plus the
        // between-steps, echo listing, and echo between-steps fences.
        assert.equal(fake.reads(), 4, `windowList reads=${fake.reads()}`);
    });

    it("never populates a reusable roster snapshot from reads inside a setter", () => {
        // Mutation-depth guard: a roster read re-entering during a native
        // setter (synchronous signal/back-reaction) enumerates fresh and
        // stores nothing, so neither a later re-entrant read in the same
        // setter nor any post-setter read can reuse its snapshot. The
        // count distinguishes the guard: without it the two re-entrant
        // resolves plus the home read would share one enumeration and
        // the post-setter resolve would return the removed window.
        const fake = makeFakeHost([{ win: "win-a" }, { win: "win-b" }]);
        const { host } = fake;
        const refA = fake.refOf("win-a");
        const refB = fake.refOf("win-b");
        const reentrant: Array<object | null> = [];
        let stored = refA.desktops;
        Object.defineProperty(refA, "desktops", {
            enumerable: true,
            get: () => stored,
            set: (next: FakeWin["desktops"]) => {
                stored = next;
                // Synchronous native mutation during the setter, then
                // re-entrant roster probes in the same setter stack.
                fake.liveWins.splice(fake.liveWins.indexOf(refB), 1);
                reentrant.push(host.resolveRosterWindow("win-b"));
                reentrant.push(host.resolveRosterWindow("win-b"));
                reentrant.push(host.readRosterHome(refB));
            },
        });
        const wsRef = host.resolveDesktop("native-2");
        assert.ok(wsRef !== null);
        host.beginWindowListPass?.();
        try {
            assert.equal(host.resolveRosterWindow("win-b"), refB);
            assert.equal(host.setMembership(refA, "native-2", wsRef), true);
            assert.deepEqual(reentrant, [null, null, null], "re-entrant reads see the live list, unfaked by the pre-setter snapshot");
            assert.equal(host.resolveRosterWindow("win-b"), null, "post-setter resolve must not reuse a setter-era snapshot");
            assert.equal(host.isStillListed(refB), false);
        } finally {
            host.endWindowListPass?.();
        }
        assert.equal(host.resolveRosterWindow("win-b"), null);
        // Pre-setter build (1) + three fresh re-entrant enumerations (3)
        // + post-setter resolve (1) + ordinary fence (1) + outside-pass
        // resolve (1).
        assert.equal(fake.reads(), 7, `windowList reads=${fake.reads()}`);
    });

    it("clears the roster index on a failed witness and repopulates on the next success", () => {
        // A witness cut that fails (unreadable enumeration) must not
        // leave the older snapshot serving roster reads: the next
        // resolve re-enumerates against the live list. A later
        // successful witness repopulates the index from its own cut.
        const fake = makeFakeHost([{ win: "win-a" }, { win: "win-b" }]);
        const { host } = fake;
        const refB = fake.refOf("win-b");
        host.beginWindowListPass?.();
        try {
            assert.equal(host.resolveRosterWindow("win-b"), refB);
            fake.liveWins.splice(fake.liveWins.indexOf(refB), 1);
            fake.setBreakList(true);
            assert.equal(host.readRosterWitness(), null);
            fake.setBreakList(false);
            assert.equal(host.resolveRosterWindow("win-b"), null, "failed witness must not leave the stale snapshot serving");
            assert.equal(host.resolveRosterWindow("win-b"), null);
            fake.liveWins.push(refB);
            assert.ok(host.readRosterWitness() !== null);
            assert.equal(host.resolveRosterWindow("win-b"), refB, "successful witness repopulates the index");
        } finally {
            host.endWindowListPass?.();
        }
        // Build (1) + failed witness (1) + fresh resolve (1) + successful
        // witness (1); intervening resolves reuse, never re-enumerate.
        assert.equal(fake.reads(), 4, `windowList reads=${fake.reads()}`);
    });
});
