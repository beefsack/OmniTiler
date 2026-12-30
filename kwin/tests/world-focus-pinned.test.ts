// Pinned-window focus consumption (v4): a window KWin reports as
// `onAllDesktops: true` carries an EMPTY desktop list (`desktops: []`);
// there is no native workspace id to read back. That is the realistic
// shape for both pinned kinds - a KDE-pinned tiled window (pin set in
// KDE itself) and an OmniTiler-pinned floating window (pin written as
// `onAllDesktops` by the native-state lane) - so both are modelled here
// with the identical native surface (`onAllDesktops: true`,
// `desktops: []`), differing only in the observed floating flag.
//
// The production host reads native membership and safety from the fake
// surface. Focus can use the shown desktop, but selection arrival must
// still prove each frozen member's actual native home.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { applyWorldReply, type ApplyEnv } from "../src/world-apply";
import { createWorldApplyHost } from "../src/world-native";
import { WorldAdapterState } from "../src/world-state";
import { parseWorldReply, isCoreWorldReply, type WorldFocusFeedback } from "../../ts/world-client/src/index";
import { DISABLED_PRESENTATION } from "./world-wire-harness";

type Obs = ApplyEnv["observation"];

interface FakeWin {
    internalId: string;
    output: { name: string };
    desktops: Array<{ id: string }>;
    onAllDesktops: boolean;
    minimized: boolean;
    hidden: boolean;
    fullScreen: boolean;
    maximizeMode: number;
}

const NATIVE_1 = "native-1";
const NATIVE_2 = "native-2";

// Realistic KWin pin shape: onAllDesktops true always rides desktops [].
function pinnedWin(id: string): FakeWin {
    return {
        internalId: id,
        output: { name: "out" },
        desktops: [],
        onAllDesktops: true,
        minimized: false,
        hidden: false,
        fullScreen: false,
        maximizeMode: 0,
    };
}

function plainWin(id: string, nativeWs: string): FakeWin {
    return {
        internalId: id,
        output: { name: "out" },
        desktops: [{ id: nativeWs }],
        onAllDesktops: false,
        minimized: false,
        hidden: false,
        fullScreen: false,
        maximizeMode: 0,
    };
}

const winRow = (winId: string, ws: string, opts?: { floating?: boolean }): Record<string, unknown> => ({
    win: winId, out: "out", ws,
    alloc: null, frame: null,
    frame_auth: "controlled", frame_hold: "",
    member_auth: "controlled", member_hold: "",
    frame_op: "",
    floating: opts?.floating ?? false, float_origin: "",
    cmdSeq: null,
    visibility: null, visibility_auth: "untouched", visibility_hold: "",
    state: [],
});

const wsBindRow = (ws: string): Record<string, unknown> => ({
    id: ws, out: "out", bind: ws === "ws1" ? NATIVE_1 : NATIVE_2,
    scope: { kind: "output", out: "out" },
    order: 0, mode: "tiled", exist: true, hold: "",
});

function replyText(opts: {
    focusRequest: Record<string, unknown>;
    windows: Record<string, unknown>[];
    workspaces?: Record<string, unknown>[];
}): string {
    return JSON.stringify({
        v: 4, adapter: "test-adapter", gen: "gen-1", req: "req-1",
        obs: "1", rev: "7", ready: true, consumed: false,
        source: "req-1", nativeInvalid: "1", clock: "1",
        gestureSettled: null, gestureAssoc: null, gestureSettledAssoc: null,
        operationSettled: [], nativeCreations: [],
        warpRequest: null,
        intentDesired: [], switchSettled: [], diagnostics: [],
        presentation: DISABLED_PRESENTATION,
        scopes: [{ scope: { kind: "workspace", out: "out", ws: "ws1" }, auth: "controlled", reason: "" }],
        workspaces: opts.workspaces ?? [wsBindRow("ws1"), wsBindRow("ws2")],
        outputs: [],
        windows: opts.windows,
        transfers: [],
        focusRequest: opts.focusRequest,
        dragPreview: null,
    });
}

function afterShownFor(target: string, ws: string): Record<string, unknown> {
    return {
        op: "op-1", obs: "1",
        members: [{ win: target, out: "out", ws }],
        views: [{ out: "out", ws }],
        selected: [{ out: "out", ws }],
        departing: [],
    };
}

interface Spec {
    win: string;
    ref: FakeWin;
    nativeWs: string;
    floating: boolean;
    sticky: boolean;
}

function makeObs(specs: Spec[], shown: string): Obs {
    return {
        mode: "per-output-local",
        topology: [{ out: "out", order: [NATIVE_1, NATIVE_2], current: shown, complete: true, rect: { x: 0, y: 0, w: 800, h: 600 }, primary: true }],
        bindings: [],
        domains: [{
            id: "out", ws: shown, bounds: { x: 0, y: 0, w: 800, h: 600 },
            gap: 8, outer: 0, focused: "", readable: true, hold: "",
            complete: true,
            windows: specs.map((s) => ({
                win: s.win, ref: s.ref as object,
                out: "out", ws: s.nativeWs,
                rect: { x: 0, y: 0, w: 100, h: 100 },
                floating: s.floating, fitExcluded: false,
                fullscreen: false,
                maximized: false, sticky: s.sticky,
                fixedAuto: false, fixedSuppress: false, nativeWs: s.sticky ? null : s.nativeWs,
                hints: { minW: null, minH: null, maxW: null, maxH: null },
                minimized: false,
            })),
            closed: [],
        }],
        minimized: [],
        predicate: "both-axes-fixed",
        complete: true,
        gesture: false,
        focusedGlobal: "win-a",
        foregroundKnown: true,
        screens: [], windowFacts: [], floatIntent: [], tileIntent: [], views: [], closed: [], hostOwned: false, equalCount: true, native: [],
        cursor: null, actionForeground: null, actionCached: null, actionOutputs: [],
        focusFollowsCursor: false, cursorWarp: false,
        switchTarget: "focused-output", freshPlacement: "focused-output-last-focused",
        presentation: { foreground: "", minimized: false, maximized: false, fullscreen: false, cloaked: false, hiddenWorkspace: false, shell: false, frame: null, borderEnabled: false, underlayEnabled: false, borderGap: 0, borderWidth: 0, underlayExtension: 0, chordHeld: false, moveWindow: "", paused: false, pagerOrder: [], pagerFrames: [] },
    };
}

function setupState(): WorldAdapterState {
    const state = new WorldAdapterState("test-adapter", "owner-a");
    state.onDiscovery("gen-1", "test-adapter");
    state.invalidate();
    const flight = state.beginCapture("req-1", null);
    assert.ok(flight !== null);
    return state;
}

function acceptParsed(text: string): ApplyEnv["reply"] {
    const parsed = parseWorldReply(text);
    assert.ok(parsed !== null && isCoreWorldReply(parsed));
    if (!isCoreWorldReply(parsed)) {
        throw new Error("unreachable");
    }
    return parsed;
}

interface RunResult {
    effects: number;
    calls: string[];
    foreground: string | null;
    rows: WorldFocusFeedback[];
}

function runFocus(
    specs: Spec[],
    reply: ApplyEnv["reply"],
    state: WorldAdapterState,
    shown = NATIVE_1,
): RunResult {
    const calls: string[] = [];
    const fg: { current: FakeWin | null } = {
        current: (specs.find((s) => s.win === "win-a")?.ref ?? null) as FakeWin | null,
    };
    const wins = specs.map((s) => s.ref);
    const surface: Record<string, unknown> = {
        windowList: () => wins,
        get activeWindow() {
            return fg.current;
        },
        set activeWindow(ref: unknown) {
            fg.current = ref as FakeWin | null;
        },
    };
    const host = createWorldApplyHost(surface, (value, property) => Reflect.get(value as object, property));
    const observation = makeObs(specs, shown);
    const env: ApplyEnv = {
        state,
        observation,
        reply,
        dispatchWatermark: state.currentInvalid,
        takeResult: null,
        log: () => undefined,
        isStillListed: host.isStillListed,
        readActiveWindowId: () => host.readActiveWindowId?.() ?? null,
        readWindowId: (ref) => host.readWindowId?.(ref) ?? null,
        readLiveRect: () => ({ x: 0, y: 0, w: 100, h: 100 }),
        // Production native reads over the realistic fake surface.
        readLiveMembership: (ref) => host.readLiveMembership?.(ref) ?? null,
        readLivePinnedMembership: (ref) => host.readLivePinnedMembership?.(ref) ?? null,
        readLiveSafety: (ref) => host.readLiveSafety?.(ref) ?? null,
        readFocusEvidence: () => fg.current?.internalId ?? null,
        readLiveVisibility: () => ({ minimized: false, hostHidden: false, visible: true }),
        setGeometry: () => { throw new Error("no geometry here"); },
        setMembership: () => { throw new Error("no membership here"); },
        sendToOutput: () => { throw new Error("no send here"); },
        resolveOutput: () => null,
        resolveDesktop: () => null,
        switchView: () => { throw new Error("no view here"); },
        createDesktop: () => null,
        removeDesktop: () => false,
        focusWindow: (ref) => {
            const found = specs.find((s) => (s.ref as object) === ref);
            if (found === undefined) {
                return false;
            }
            calls.push(found.win);
            fg.current = found.ref;
            return true;
        },
        desktopOccupants: () => ({ total: 0, readable: true }),
        desktopVisible: () => false,
        readLiveView: () => shown,
        desktopById: () => null,
        minDesktops: 2,
    };
    const result = applyWorldReply(env);
    return {
        effects: result.effects,
        calls,
        foreground: fg.current?.internalId ?? null,
        rows: state.focusFeedbacksForReport(),
    };
}

function assertTargetReceived(run: RunResult, target: string): void {
    assert.deepEqual(run.calls, [target], "native focus setter reached the pinned target exactly once");
    assert.equal(run.foreground, target, "target holds the foreground after the setter");
    assert.equal(run.effects, 1);
    assert.equal(run.rows.length, 1);
    assert.deepEqual(run.rows[0]?.disposition, { kind: "called", setter: "accepted" });
    assert.equal(run.rows[0]?.pre, "win-a");
    assert.equal(run.rows[0]?.post, target);
    assert.equal(run.rows[0]?.foregroundProven, true);
}

describe("pinned (onAllDesktops true, desktops []) focus consumption", () => {
    it("directional explicit-command reaches a KDE-pinned tiled target", () => {
        const target = pinnedWin("win-pinned");
        const other = plainWin("win-a", NATIVE_1);
        const specs: Spec[] = [
            { win: "win-a", ref: other, nativeWs: NATIVE_1, floating: false, sticky: false },
            // Sticky-empty homing: observed home is the output current.
            { win: "win-pinned", ref: target, nativeWs: NATIVE_1, floating: false, sticky: true },
        ];
        const state = setupState();
        const reply = acceptParsed(replyText({
            windows: [winRow("win-a", "ws1"), winRow("win-pinned", "ws1")],
            focusRequest: {
                kind: "window", id: "focus-dir", target: "win-pinned", rev: "7",
                cause: "explicit-command", out: "out", ws: "ws1", cmdSeq: "5",
                afterShown: null,
            },
        }));
        assert.deepEqual(state.acceptReply(reply, "req-1", state.currentInvalid), { applied: true, reason: "accepted" });
        assertTargetReceived(runFocus(specs, reply, state), "win-pinned");
        const staleView = setupState();
        assert.deepEqual(staleView.acceptReply(reply, "req-1", staleView.currentInvalid), { applied: true, reason: "accepted" });
        assert.deepEqual(runFocus(specs, reply, staleView, NATIVE_2).calls, [], "a stale requested desktop does not activate a pinned target");
    });

    it("directional explicit-command reaches an OmniTiler-pinned floating target", () => {
        const target = pinnedWin("win-float");
        const other = plainWin("win-a", NATIVE_1);
        const specs: Spec[] = [
            { win: "win-a", ref: other, nativeWs: NATIVE_1, floating: true, sticky: false },
            { win: "win-float", ref: target, nativeWs: NATIVE_1, floating: true, sticky: true },
        ];
        const state = setupState();
        const reply = acceptParsed(replyText({
            windows: [winRow("win-a", "ws1", { floating: true }), winRow("win-float", "ws1", { floating: true })],
            focusRequest: {
                kind: "window", id: "focus-float", target: "win-float", rev: "7",
                cause: "explicit-command", out: "out", ws: "ws1", cmdSeq: "5",
                afterShown: null,
            },
        }));
        assert.deepEqual(state.acceptReply(reply, "req-1", state.currentInvalid), { applied: true, reason: "accepted" });
        assertTargetReceived(runFocus(specs, reply, state), "win-float");
    });

    for (const [kind, floating] of [["KDE-pinned tile", false], ["OmniTiler-pinned float", true]] as const) {
        it(`does not substitute focus homing for frozen selection arrival: ${kind}`, () => {
            const target = pinnedWin("win-pinned-2");
            const other = plainWin("win-a", NATIVE_1);
            const specs: Spec[] = [
                { win: "win-a", ref: other, nativeWs: NATIVE_1, floating: false, sticky: false },
                { win: "win-pinned-2", ref: target, nativeWs: NATIVE_2, floating, sticky: true },
            ];
            const state = setupState();
            const reply = acceptParsed(replyText({
                windows: [winRow("win-a", "ws1"), winRow("win-pinned-2", "ws2", { floating })],
                focusRequest: {
                    kind: "window", id: "focus-sel", target: "win-pinned-2", rev: "7",
                    cause: "explicit-command", out: "out", ws: "ws2", cmdSeq: "9",
                    afterShown: afterShownFor("win-pinned-2", "ws2"),
                },
            }));
            assert.deepEqual(state.acceptReply(reply, "req-1", state.currentInvalid), { applied: true, reason: "accepted" });
            const result = runFocus(specs, reply, state, NATIVE_2);
            assert.deepEqual(result.calls, []);
            assert.deepEqual(result.rows, [], "unproven arrival leaves the focus request unspent");
        });
    }
});
