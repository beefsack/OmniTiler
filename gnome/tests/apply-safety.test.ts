// Offline GNOME apply-safety guards (review 2026-12-22 sec. 5):
// ordinary focus showability, raw afterShown arrival proof with the
// F5 deferred-resize settle, frame-write hidden/membership/arrival
// vetoes, state-write hidden/minimized vetoes, and minimized holds.
// No live Shell; honest fakes via tests/support.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WindowLike, WorkspaceLike } from "gi://Meta";
import { applyWorldReply } from "../src/apply";
import type { WorldReply } from "../../ts/world-client/src/index";
import { FakeManager, FakeWindow, applyHost, observedFact, replyShell } from "./support/shell-fakes";

const RECT = { x: 0, y: 0, w: 100, h: 100 };
const TARGET: [number, number, number, number] = [50, 50, 200, 200];

function tileRow(win: string, extra: Partial<WorldReply["windows"][number]> = {}): WorldReply["windows"][number] {
    return {
        win, out: "o0", ws: "ws-a", alloc: null, frame: TARGET,
        frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
        frame_op: "", floating: false, float_origin: "", cmdSeq: null,
        visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        ...extra,
    };
}

function rig(seq: number) {
    const manager = new FakeManager(1);
    const win = new FakeWindow(seq, "App", { x: RECT.x, y: RECT.y, width: RECT.w, height: RECT.h }, manager.workspaces[0] as WorkspaceLike);
    const windows = new Map<string, WindowLike>([[String(seq), win]]);
    return { win, windows };
}

function showingHost(windows: Map<string, WindowLike>, extra: Partial<Parameters<typeof applyHost>[0]> = {}) {
    return applyHost({ windows, focused: null, scope: [], liveView: { out: "o0", ws: "w0" }, primaryOut: "o0", ...extra });
}

it("an unspent owned selection holds all departures, including the focused window on another output", () => {
    const { win: picked, windows } = rig(310);
    const localDeparture = new FakeWindow(311, "App", picked.rect, picked.workspace!);
    const otherDeparture = new FakeWindow(312, "App", picked.rect, picked.workspace!);
    windows.set("311", localDeparture);
    windows.set("312", otherDeparture);
    picked.hidden = true;
    const hidden: WindowLike[] = [];
    let foreground: WindowLike | null = otherDeparture;
    const host = {
        ...showingHost(windows, {
            ownedMode: true,
            hideDepartingFamily: (win) => {
                if (win === foreground) {
                    foreground = null;
                }
                hidden.push(win);
                return true;
            },
        }),
        focusedWinId: () => foreground === null ? null : String(foreground.get_stable_sequence()),
        ownedFocusAfterFrames: true,
    };
    const departure = {
        frame: null, frame_auth: "untouched" as const,
        visibility: { shown: false, rev: "1", fallback: false },
        visibility_auth: "controlled" as const,
    };
    const reply = replyShell([
        tileRow("310", { frame: null, frame_auth: "untouched" }),
        tileRow("311", { ...departure, ws: "ws-old" }),
        tileRow("312", { ...departure, out: "o1", ws: "ws-other" }),
    ], {
        workspaces: [
            { id: "ws-a", out: "o0", bind: "", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
        ],
        outputs: [{ out: "o0", view: "ws-a", mode: "tiled", hold: "" }],
        focusRequest: {
            id: "fx-owned", target: "310", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1",
            afterShown: {
                op: "op-owned", obs: "1",
                members: [{ win: "310", out: "o0", ws: "ws-a", frame: null }],
                views: [{ out: "o0", ws: "ws-a" }],
                selected: [{ out: "o0", ws: "ws-a" }],
                departing: [{ out: "o0", ws: "ws-old" }],
            },
        },
    });
    applyWorldReply(host, reply, new Map([["310", observedFact("310", RECT)]]), false);
    assert.equal(foreground?.get_stable_sequence(), 312, "hiding another output's departure would clear global focus");
    assert.deepEqual(hidden, []);
    assert.equal(picked.activated, false);
});

describe("guard 1: ordinary focus showability", () => {
    const ordinary = (seq: number): WorldReply => replyShell([tileRow(String(seq), { frame: null, frame_auth: "untouched" })], {
        focusRequest: { id: "fx-ord", target: String(seq), rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1", afterShown: null },
    });

    it("spends when shown, unminimized and raw not hidden", () => {
        const { win, windows } = rig(101);
        const outcome = applyWorldReply(showingHost(windows), ordinary(101), new Map([["101", observedFact("101", RECT)]]), false);
        assert.equal(win.activated, true);
        assert.equal(outcome.focusFeedback?.disposition.kind, "called");
    });

    it("blocks raw-hidden, minimized, unreadable-minimized and non-showing targets", () => {
        const cases: Array<{ seq: number; mutate: (win: FakeWindow) => void; hostExtra?: Partial<Parameters<typeof applyHost>[0]> }> = [
            { seq: 102, mutate: (win) => { win.is_hidden = (): boolean => true; } },
            { seq: 103, mutate: (win) => { win.minimized = true; } },
            { seq: 104, mutate: (win) => { Object.assign(win, { minimized: null }); } },
            { seq: 105, mutate: () => undefined, hostExtra: { liveView: { out: "o0", ws: "w1" } } },
            { seq: 106, mutate: (win) => { win.is_hidden = (): boolean => "yes" as unknown as boolean; } },
            { seq: 107, mutate: (win) => { Object.defineProperty(win, "minimized", { get: () => { throw new Error("unreadable"); } }); } },
        ];
        for (const { seq, mutate, hostExtra } of cases) {
            const { win, windows } = rig(seq);
            mutate(win);
            const outcome = applyWorldReply(showingHost(windows, hostExtra), ordinary(seq), new Map([[String(seq), observedFact(String(seq), RECT)]]), false);
            assert.equal(win.activated, false, `seq ${seq} must not activate`);
            assert.deepEqual(outcome.focusFeedback?.disposition, { kind: "not-called", reason: "focus-show-blocked" }, `seq ${seq}`);
        }
    });
});

describe("guard 3: frame writes require shown, homed and arrived", () => {
    it("writes for a shown homed window with no pending transfer", () => {
        const { win, windows } = rig(110);
        const outcome = applyWorldReply(showingHost(windows), replyShell([tileRow("110")]), new Map([["110", observedFact("110", RECT)]]), false);
        assert.equal(win.moveCalls.length, 1);
        assert.equal(outcome.frames.length, 1);
    });

    it("vetoes silently on observed-raw hidden, live-raw hidden and unreadable hidden", () => {
        const cases: Array<{ seq: number; mutate?: (win: FakeWindow) => void; observedHidden?: boolean }> = [
            { seq: 111, observedHidden: true },
            { seq: 112, mutate: (win) => { win.is_hidden = (): boolean => true; } },
            { seq: 113, mutate: (win) => { win.is_hidden = (): boolean => "yes" as unknown as boolean; } },
        ];
        for (const { seq, mutate, observedHidden } of cases) {
            const { win, windows } = rig(seq);
            mutate?.(win);
            const observed = { ...observedFact(String(seq), RECT), hidden: observedHidden ?? false };
            const outcome = applyWorldReply(showingHost(windows), replyShell([tileRow(String(seq))]), new Map([[String(seq), observed]]), false);
            assert.equal(win.moveCalls.length, 0, `seq ${seq} must not call move_resize_frame`);
            assert.equal(outcome.frames.length, 0, `seq ${seq} must not fabricate a frame row`);
        }
    });

    it("vetoes when fresh membership is not the exact observed home", () => {
        for (const [seq, live] of [[114, { out: "o0", ws: "w1" }], [115, null]] as const) {
            const { win, windows } = rig(seq);
            const host = showingHost(windows, { liveMembership: () => live });
            const outcome = applyWorldReply(host, replyShell([tileRow(String(seq))]), new Map([[String(seq), observedFact(String(seq), RECT)]]), false);
            assert.equal(win.moveCalls.length, 0, `seq ${seq} must not move`);
            assert.equal(outcome.frames.length, 0, `seq ${seq} must not fabricate a frame row`);
        }
    });

    it("vetoes a pending window transfer, and writes once the transfer target is the observed home", () => {
        const pending = rig(116);
        const pendingReply = replyShell([tileRow("116")], {
            transfers: [{ op: "op-p", kind: "window", win: "116", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const pendingOutcome = applyWorldReply(showingHost(pending.windows), pendingReply, new Map([["116", observedFact("116", RECT)]]), false);
        assert.equal(pending.win.moveCalls.length, 0);
        assert.equal(pendingOutcome.frames.length, 0);

        const landed = rig(117);
        const landedReply = replyShell([tileRow("117")], {
            transfers: [{ op: "op-l", kind: "window", win: "117", out: "o0", ws: "ws-a", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const landedOutcome = applyWorldReply(showingHost(landed.windows), landedReply, new Map([["117", observedFact("117", RECT)]]), false);
        assert.equal(landed.win.moveCalls.length, 1);
        assert.equal(landedOutcome.frames.length, 1);
    });

    it("vetoes when the transfer target workspace is unbound", () => {
        const { win, windows } = rig(118);
        const reply = replyShell([tileRow("118")], {
            workspaces: [
                { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-u", out: "o0", bind: "", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            transfers: [{ op: "op-u", kind: "window", win: "118", out: "o0", ws: "ws-u", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(showingHost(windows), reply, new Map([["118", observedFact("118", RECT)]]), false);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });
});

describe("guard 4: state writes require fresh unminimized and raw not hidden", () => {
    const stateReply = (seq: number): WorldReply => replyShell([tileRow(String(seq), {
        frame: null, frame_auth: "untouched",
        state: [{ property: "maximized", value: true, auth: "controlled", reason: "", cmdSeq: "9" }],
    })]);

    it("spends when shown and unminimized", () => {
        const { win, windows } = rig(120);
        const outcome = applyWorldReply(showingHost(windows), stateReply(120), new Map([["120", observedFact("120", RECT)]]), false);
        assert.equal(outcome.states.length, 1);
        assert.equal(win.is_maximized(), true);
    });

    it("holds silently when raw-hidden, minimized or unreadable-minimized", () => {
        const cases: Array<{ seq: number; mutate: (win: FakeWindow) => void }> = [
            { seq: 121, mutate: (win) => { win.is_hidden = (): boolean => true; } },
            { seq: 122, mutate: (win) => { win.minimized = true; } },
            { seq: 123, mutate: (win) => { Object.assign(win, { minimized: null }); } },
        ];
        for (const { seq, mutate } of cases) {
            const { win, windows } = rig(seq);
            mutate(win);
            const outcome = applyWorldReply(showingHost(windows), stateReply(seq), new Map([[String(seq), observedFact(String(seq), RECT)]]), false);
            assert.equal(outcome.states.length, 0, `seq ${seq} must not fabricate a receipt`);
            assert.equal(win.is_maximized(), false, `seq ${seq} must not call the setter`);
        }
    });
});

describe("guard 5: minimized hold rows never write frames", () => {
    it("holds a minimized frame row with no call and no attempt", () => {
        const { win, windows } = rig(130);
        win.minimized = true;
        const reply = replyShell([tileRow("130", { frame_auth: "hold", frame_hold: "minimized" })]);
        const observed = { ...observedFact("130", RECT), minimized: true };
        const outcome = applyWorldReply(showingHost(windows), reply, new Map([["130", observed]]), false);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });
});

describe("guard 2 / F5: afterShown raw proof and deferred-resize settle", () => {
    const afterShownReply = (seq: number, row: WorldReply["windows"][number], memberFrame: [number, number, number, number] | null): WorldReply =>
        replyShell([row], {
            focusRequest: {
                id: "fx-arr", target: String(seq), rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1",
                afterShown: {
                    op: "op-arr", obs: "1",
                    members: [{ win: String(seq), out: "o0", ws: "ws-a", frame: memberFrame }],
                    views: [{ out: "o0", ws: "ws-a" }],
                    selected: [{ out: "o0", ws: "ws-a" }],
                    departing: [],
                },
            },
        });

    it("defers resize until shown, then waits for the new frame before focusing", () => {
        const { win, windows } = rig(140);
        const host = showingHost(windows);
        const reply = afterShownReply(140, tileRow("140"), TARGET);
        const before = new Map([["140", observedFact("140", RECT)]]);
        let hidden = true;
        win.is_hidden = () => hidden;
        const inactiveHost = showingHost(windows, { liveView: { out: "o0", ws: "w1" } });
        const inactive = applyWorldReply(inactiveHost, reply, before, false);
        assert.equal(inactive.focusFeedback, null);
        assert.equal(inactive.frames.length, 0);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(win.activated, false);

        hidden = false;
        const first = applyWorldReply(host, { ...reply, obs: "2", rev: "2" }, before, false);
        assert.equal(first.focusFeedback, null);
        assert.equal(win.activated, false);
        assert.equal(win.moveCalls.length, 1);
        assert.equal(first.frames.length, 1);

        const second = applyWorldReply(
            host,
            { ...reply, obs: "3", rev: "3" },
            new Map([["140", observedFact("140", { x: TARGET[0], y: TARGET[1], w: TARGET[2], h: TARGET[3] })]]),
            false,
        );
        assert.equal(win.activated, true);
        assert.equal(win.moveCalls.length, 1);
        assert.equal(second.frames.length, 0);
        const feedback = second.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "called");
        assert.equal(feedback.arrival.length, 1);
        assert.deepEqual(feedback.arrival[0]?.frame, TARGET);
        assert.deepEqual(feedback.arrival[0]?.home, { out: "o0", ws: "w0" });
        for (const sample of [feedback.arrival[0]?.before, feedback.arrival[0]?.after]) {
            assert.equal(sample?.hostHidden, false);
            assert.equal(sample?.visible, true);
            assert.equal(sample?.minimized, false);
        }
    });

    it("defers on a raw-hidden member even when the observed fact is not hidden", () => {
        const { win, windows } = rig(141);
        win.is_hidden = (): boolean => true;
        const reply = afterShownReply(141, tileRow("141", { frame: null, frame_auth: "untouched" }), [RECT.x, RECT.y, RECT.w, RECT.h]);
        const outcome = applyWorldReply(showingHost(windows), reply, new Map([["141", observedFact("141", RECT)]]), false);
        assert.equal(outcome.focusFeedback, null);
        assert.equal(win.activated, false);
    });

    it("settles a fullscreen resident on a readable frame with no fullscreen or frame writes", () => {
        const { win, windows } = rig(142);
        win.fullscreen = true;
        const reply = afterShownReply(142, tileRow("142", { frame: null, frame_auth: "untouched" }), null);
        const outcome = applyWorldReply(showingHost(windows), reply, new Map([["142", observedFact("142", RECT, true)]]), false);
        assert.equal(win.activated, true);
        assert.equal(win.fullscreen, true);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
        assert.equal(outcome.states.length, 0);
        const feedback = outcome.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "called");
        assert.equal(feedback.arrival.length, 1);
        assert.deepEqual(feedback.arrival[0]?.frame, [RECT.x, RECT.y, RECT.w, RECT.h]);
        for (const sample of [feedback.arrival[0]?.before, feedback.arrival[0]?.after]) {
            assert.equal(sample?.hostHidden, false);
            assert.equal(sample?.visible, true);
        }
    });
});
