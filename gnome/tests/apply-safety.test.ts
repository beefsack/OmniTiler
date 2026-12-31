// Offline GNOME apply-safety guards (review 2026-12-22 sec. 5):
// ordinary focus showability, raw afterShown arrival proof with the
// F5 deferred-resize settle, frame-write hidden/membership/arrival
// vetoes, state-write hidden/minimized vetoes, and minimized holds.
// No live Shell; honest fakes via tests/support.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WindowLike, WorkspaceLike } from "gi://Meta";
import { applyWorldReply } from "../src/apply";
import { compatUnsetInputFocus } from "../src/compat";
import type { WorldReply } from "../../ts/world-client/src/index";
import { FakeManager, FakeWindow, FakeWorkspace, applyHost, observedFact, replyShell } from "./support/shell-fakes";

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
        focusRequest: { kind: "window", id: "fx-owned", target: "310", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1",
            afterShown: {
                op: "op-owned", obs: "1",
                members: [{ win: "310", out: "o0", ws: "ws-a" }],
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

type MoveFollowDirection = { seq: number; targetOut: string; targetWs: string; sourceOut: string; sourceWs: string; otherOut: string; otherWs: string };

function moveFollowHidesUnprovenDepartures(dir: MoveFollowDirection, early = true): void {
    // The mover is already the live foreground on its shown destination
    // row, but its frozen member names the wrong output while the
    // live membership proves the target output, so the focus stays
    // unspent (no feedback). Departures must still hide
    // this turn: focus sits on no departing window, so rule 5's
    // cleared-focus precondition already holds.
    {
        const { win: mover, windows } = rig(dir.seq);
        const sourceDeparture = new FakeWindow(dir.seq + 1, "App", mover.rect, mover.workspace!);
        const otherDeparture = new FakeWindow(dir.seq + 2, "App", mover.rect, mover.workspace!);
        windows.set(String(dir.seq + 1), sourceDeparture);
        windows.set(String(dir.seq + 2), otherDeparture);
        const hidden: [WindowLike, boolean | undefined][] = [];
        let foreground: WindowLike | null = early ? mover : null;
        const host = {
            ...showingHost(windows, {
                ownedMode: true,
                liveMembership: (win) => win === mover
                    ? { out: dir.targetOut, ws: "0" }
                    : { out: dir.sourceOut, ws: "0" },
                hideDepartingFamily: (win, earlyHide) => {
                    if (win === foreground) {
                        foreground = null;
                    }
                    hidden.push([win, earlyHide]);
                    return true;
                },
            }),
            focusedWinId: () => foreground === null ? null : String(foreground.get_stable_sequence()),
            ownedFocusAfterFrames: true,
            ...(early ? {} : { ownedFocusDeadline: "spent" as const }),
        };
        const departure = {
            frame: null, frame_auth: "untouched" as const,
            visibility: { shown: false, rev: "1", fallback: false },
            visibility_auth: "controlled" as const,
        };
        const reply = replyShell([
            tileRow(String(dir.seq), {
                out: dir.targetOut, ws: dir.targetWs, frame: null, frame_auth: "untouched",
                visibility: { shown: true, rev: "1", fallback: false },
                visibility_auth: "controlled" as const,
            }),
            tileRow(String(dir.seq + 1), { ...departure, out: dir.sourceOut, ws: dir.sourceWs }),
            tileRow(String(dir.seq + 2), { ...departure, out: dir.otherOut, ws: dir.otherWs }),
        ], {
            workspaces: [
                { id: dir.targetWs, out: dir.targetOut, bind: "", scope: { kind: "output", out: dir.targetOut }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            outputs: [
                { out: "o0", view: dir.targetOut === "o0" ? dir.targetWs : dir.sourceWs, mode: "tiled", hold: "" },
                { out: "o1", view: dir.targetOut === "o1" ? dir.targetWs : dir.sourceWs, mode: "tiled", hold: "" },
            ],
            focusRequest: {
                kind: "window", id: `fx-follow-${dir.seq}`, target: String(dir.seq), rev: "1", cause: "explicit-command",
                out: dir.targetOut, ws: dir.targetWs, cmdSeq: "1",
                afterShown: {
                    op: `op-follow-${dir.seq}`, obs: "1",
                    members: [{ win: String(dir.seq), out: "o-wrong", ws: dir.targetWs }],
                    views: [{ out: dir.targetOut, ws: dir.targetWs }],
                    selected: [{ out: dir.targetOut, ws: dir.targetWs }],
                    departing: [{ out: dir.sourceOut, ws: dir.sourceWs }],
                },
            },
        });
        const outcome = applyWorldReply(host, reply, new Map([[String(dir.seq), observedFact(String(dir.seq), RECT)]]), false);
        if (early) {
            assert.equal(outcome.focusFeedback, null, `seq ${dir.seq}: unproven readiness stays unspent`);
            assert.equal(foreground, mover, `seq ${dir.seq}: hiding departures keeps the mover focused`);
        }
        assert.deepEqual(hidden, [[sourceDeparture, early], [otherDeparture, early]], `seq ${dir.seq}: departures hide this turn with the expected early-hide flag`);
    }
}

it("move-follow onto the second output: a live focused shown target does not hold departures", () => {
    moveFollowHidesUnprovenDepartures(
        { seq: 320, targetOut: "o1", targetWs: "ws-b", sourceOut: "o0", sourceWs: "ws-old", otherOut: "o1", otherWs: "ws-other" });
});

it("move-follow onto the first output: a live focused shown target does not hold departures", () => {
    moveFollowHidesUnprovenDepartures(
        { seq: 330, targetOut: "o0", targetWs: "ws-a", sourceOut: "o1", sourceWs: "ws-old", otherOut: "o0", otherWs: "ws-other" });
});

it("normal departure hiding after the focus deadline does not use the early-hide flag", () => {
    moveFollowHidesUnprovenDepartures(
        { seq: 340, targetOut: "o0", targetWs: "ws-b", sourceOut: "o0", sourceWs: "ws-old", otherOut: "o1", otherWs: "ws-other" }, false);
});

describe("guard 1: ordinary focus showability", () => {
    const ordinary = (seq: number): WorldReply => replyShell([tileRow(String(seq), { frame: null, frame_auth: "untouched" })], {
        focusRequest: { kind: "window", id: "fx-ord", target: String(seq), rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1", afterShown: null },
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
    const afterShownReply = (seq: number, row: WorldReply["windows"][number]): WorldReply =>
        replyShell([row], {
            focusRequest: { kind: "window", id: "fx-arr", target: String(seq), rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1",
                afterShown: {
                    op: "op-arr", obs: "1",
                    members: [{ win: String(seq), out: "o0", ws: "ws-a" }],
                    views: [{ out: "o0", ws: "ws-a" }],
                    selected: [{ out: "o0", ws: "ws-a" }],
                    departing: [],
                },
            },
        });

    it("defers resize until shown, then focuses once the wrong-output arrival clears", () => {
        const { win, windows } = rig(140);
        const host = showingHost(windows);
        const reply = afterShownReply(140, tileRow("140"));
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
        // Independent refusal: the frozen member names the wrong
        // output this turn, so readiness defers while the frame write
        // still lands (the live frame need not equal the target).
        reply.focusRequest!.afterShown!.members[0]!.out = "o-wrong";
        const first = applyWorldReply(host, { ...reply, obs: "2", rev: "2" }, before, false);
        assert.equal(first.focusFeedback, null);
        assert.equal(win.activated, false);
        assert.equal(win.moveCalls.length, 1);
        assert.equal(first.frames.length, 1);

        reply.focusRequest!.afterShown!.members[0]!.out = "o0";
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
        const reply = afterShownReply(141, tileRow("141", { frame: null, frame_auth: "untouched" }));
        const outcome = applyWorldReply(showingHost(windows), reply, new Map([["141", observedFact("141", RECT)]]), false);
        assert.equal(outcome.focusFeedback, null);
        assert.equal(win.activated, false);
    });

    it("settles a fullscreen resident on a readable frame with no fullscreen or frame writes", () => {
        const { win, windows } = rig(142);
        win.fullscreen = true;
        const reply = afterShownReply(142, tileRow("142", { frame: null, frame_auth: "untouched" }));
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

describe("clear focus requests (kind clear)", () => {
    function clearReply(extra: Partial<WorldReply> = {}): WorldReply {
        return replyShell([tileRow("55", { frame: null, frame_auth: "untouched" })], {
            focusRequest: { kind: "clear", id: "clear-1", rev: "1", cause: "positive-close", out: "o0", ws: "ws-a", cmdSeq: null, afterShown: null },
            ...extra,
        });
    }

    function clearHost(windows: Map<string, WindowLike>, opts: Partial<Parameters<typeof applyHost>[0]> = {}) {
        const unsetCalls = { value: 0 };
        const host = applyHost({
            windows, focused: "55", scope: [],
            liveView: { out: "o0", ws: "w0" }, primaryOut: "o0",
            unsetCalls,
            ...opts,
        });
        return { host, unsetCalls };
    }

    const observed = () => new Map([["55", observedFact("55", RECT)]]);

    it("spends on the cut fallback and reports proved windowless feedback", () => {
        const { windows } = rig(55);
        const { host, unsetCalls } = clearHost(windows);
        const outcome = applyWorldReply(host, clearReply(), observed(), false, "55");
        assert.equal(unsetCalls.value, 1);
        const feedback = outcome.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "called");
        assert.equal(feedback.target, null);
        assert.equal(feedback.pre, "55");
        assert.equal(feedback.post, null);
        assert.equal(feedback.foregroundProven, true);
    });

    it("never re-spends the same (id, rev) after missing feedback", () => {
        const { windows } = rig(55);
        const { host, unsetCalls } = clearHost(windows);
        applyWorldReply(host, clearReply(), observed(), false, "55");
        const again = applyWorldReply(host, clearReply(), observed(), false, "55");
        assert.equal(unsetCalls.value, 1, "retained re-emission does not unset again");
        assert.equal(again.focusFeedback, null);
    });

    it("vetoes on a locked session without spending", () => {
        const { windows } = rig(55);
        const { host, unsetCalls } = clearHost(windows, { locked: true });
        const outcome = applyWorldReply(host, clearReply(), observed(), false, "55");
        assert.equal(unsetCalls.value, 0);
        const feedback = outcome.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "not-called");
        assert.equal(feedback.disposition.reason, "focus-scope-held");
        assert.equal(feedback.target, null);
    });

    it("defers on unproved foreground unspent, then spends on a readable reapply", () => {
        const { windows } = rig(55);
        const opts: Parameters<typeof applyHost>[0] = {
            windows, focused: "55", focusedUnknown: true, scope: [],
            liveView: { out: "o0", ws: "w0" }, primaryOut: "o0",
        };
        const unsetCalls = { value: 0 };
        opts.unsetCalls = unsetCalls;
        const host = applyHost(opts);
        const deferred = applyWorldReply(host, clearReply(), observed(), false, "55");
        assert.equal(unsetCalls.value, 0, "unknown foreground never unsets");
        assert.equal(deferred.focusFeedback, null, "unknown foreground defers unspent with no feedback");
        opts.focusedUnknown = false;
        const spent = applyWorldReply(host, clearReply(), observed(), false, "55");
        assert.equal(unsetCalls.value, 1, "readable foreground equal to the cut spends the retained clear");
        const feedback = spent.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "called");
        assert.equal(feedback.pre, "55");
        assert.equal(feedback.post, null);
        assert.equal(feedback.foregroundProven, true);
    });

    it("unknown then readable unequal foreground refuses superseded without spending", () => {
        const { windows } = rig(55);
        const opts: Parameters<typeof applyHost>[0] = {
            windows, focused: "66", focusedUnknown: true, scope: [],
            liveView: { out: "o0", ws: "w0" }, primaryOut: "o0",
        };
        const unsetCalls = { value: 0 };
        opts.unsetCalls = unsetCalls;
        const host = applyHost(opts);
        const deferred = applyWorldReply(host, clearReply(), observed(), false, "55");
        assert.equal(unsetCalls.value, 0);
        assert.equal(deferred.focusFeedback, null, "unknown foreground defers unspent");
        opts.focusedUnknown = false;
        const outcome = applyWorldReply(host, clearReply(), observed(), false, "55");
        assert.equal(unsetCalls.value, 0, "a newer foreground is never cleared over");
        const feedback = outcome.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "not-called");
        assert.equal(feedback.disposition.reason, "focus-superseded");
        assert.equal(feedback.pre, "66");
        assert.equal(feedback.target, null);
    });

    it("unknown foreground defers, then a lock in between refuses scope-held without spending", () => {
        const { windows } = rig(55);
        const opts: Parameters<typeof applyHost>[0] = {
            windows, focused: "55", focusedUnknown: true, scope: [],
            liveView: { out: "o0", ws: "w0" }, primaryOut: "o0",
        };
        const unsetCalls = { value: 0 };
        opts.unsetCalls = unsetCalls;
        const host = applyHost(opts);
        const deferred = applyWorldReply(host, clearReply(), observed(), false, "55");
        assert.equal(deferred.focusFeedback, null, "unknown foreground defers unspent");
        opts.focusedUnknown = false;
        opts.locked = true;
        const outcome = applyWorldReply(host, clearReply(), observed(), false, "55");
        assert.equal(unsetCalls.value, 0, "locked session never unsets");
        const feedback = outcome.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "not-called");
        assert.equal(feedback.disposition.reason, "focus-scope-held");
        assert.equal(feedback.target, null);
    });

    it("reports a silent no-op setter as refused and never re-spends the same (id, rev)", () => {
        const { windows } = rig(55);
        const base = clearHost(windows);
        let calls = 0;
        const host = {
            ...base.host,
            unsetInputFocus: (): boolean => { calls += 1; return false; },
        };
        const outcome = applyWorldReply(host, clearReply(), observed(), false, "55");
        assert.equal(calls, 1);
        const feedback = outcome.focusFeedback;
        assert.ok(feedback !== null, "clear feedback is produced");
        assert.deepEqual(feedback.disposition, { kind: "called", setter: "refused" });
        if (!("reason" in feedback)) {
            assert.fail(`expected a called feedback row: ${JSON.stringify(feedback)}`);
        }
        assert.equal(feedback.reason, "native-refused");
        assert.equal(feedback.pre, "55");
        assert.equal(feedback.post, "55", "the actual window is still focused after the no-op");
        assert.equal(feedback.foregroundProven, false);
        const again = applyWorldReply(host, clearReply(), observed(), false, "55");
        assert.equal(calls, 1, "retained re-emission does not unset again");
        assert.equal(again.focusFeedback, null);
    });

    it("reports a throwing setter as threw without clearing focus", () => {
        const { windows } = rig(55);
        const { host, unsetCalls } = clearHost(windows, { unsetThrows: true });
        const outcome = applyWorldReply(host, clearReply(), observed(), false, "55");
        assert.equal(unsetCalls.value, 1);
        const feedback = outcome.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "called");
        assert.deepEqual(feedback.disposition, { kind: "called", setter: "threw" });
        assert.equal(feedback.pre, "55");
        assert.equal(feedback.post, "55");
        assert.equal(feedback.foregroundProven, false);
    });

    it("vetoes when live focus moved after the cut (newer independent focus wins)", () => {
        const { windows } = rig(55);
        const { host, unsetCalls } = clearHost(windows, { focused: "66" });
        const outcome = applyWorldReply(host, clearReply(), observed(), false, "55");
        assert.equal(unsetCalls.value, 0);
        const feedback = outcome.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "not-called");
        assert.equal(feedback.disposition.reason, "focus-superseded");
        assert.equal(feedback.pre, "66");
    });

    it("settles proved-none as the equality no-call with post null", () => {
        const { windows } = rig(55);
        const { host, unsetCalls } = clearHost(windows, { focused: null });
        const outcome = applyWorldReply(host, clearReply(), observed(), false, "");
        assert.equal(unsetCalls.value, 0);
        const feedback = outcome.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "not-called");
        assert.equal(feedback.disposition.reason, "focus-no-reason");
        assert.equal(feedback.post, null);
        assert.equal(feedback.foregroundProven, true);
    });

    it("same-window ABA stands down on the broken capture epoch", () => {
        const { windows } = rig(55);
        const { host, unsetCalls } = clearHost(windows);
        // Live focus reads back as the cut's own window, but a
        // transition landed in between (A -> B -> A): the epoch
        // fence refuses superseded without spending.
        const outcome = applyWorldReply(host, clearReply(), observed(), false, "55", false);
        assert.equal(unsetCalls.value, 0);
        const feedback = outcome.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "not-called");
        assert.equal(feedback.disposition.reason, "focus-superseded");
        assert.equal(feedback.pre, "55");
        assert.equal(feedback.target, null);
    });

    it("waits for the correlated shown view before spending", () => {
        const { windows } = rig(55);
        const opts: Parameters<typeof applyHost>[0] = {
            windows, focused: "55", scope: [],
            liveView: { out: "o0", ws: "w1" }, primaryOut: "o0",
        };
        const unsetCalls = { value: 0 };
        opts.unsetCalls = unsetCalls;
        const host = applyHost(opts);
        const reply = clearReply({
            transfers: [{ op: "op-v", kind: "view", win: "", out: "o0", ws: "ws-a", follow: false, held: false, cmdSeq: "1", parent: null }],
            focusRequest: { kind: "clear", id: "clear-1", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1", afterShown: null },
        });
        const deferred = applyWorldReply(host, reply, observed(), false, "55");
        assert.equal(unsetCalls.value, 0, "pending view defers the clear unspent");
        assert.equal(deferred.focusFeedback, null);
        opts.liveView = { out: "o0", ws: "w0" };
        const spent = applyWorldReply(host, reply, observed(), false, "55");
        assert.equal(unsetCalls.value, 1, "shown view releases the clear spend");
        assert.ok(spent.focusFeedback !== null && spent.focusFeedback.disposition.kind === "called");
    });

    // Same-turn bracketed retry (426a7092 parity): the correlated
    // view is not showing when the pre-view spend runs, so the
    // clear defers unspent; the activation then lands Mutter's
    // default (MRU) fallback focus inline inside the activate
    // call. The retry may spend over exactly that transition.
    function bracketRig(mutate?: (rig: { opts: Parameters<typeof applyHost>[0]; ws0: FakeWorkspace; win66: FakeWindow }) => void) {
        const manager = new FakeManager(2);
        const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const frameRect = { x: RECT.x, y: RECT.y, width: RECT.w, height: RECT.h };
        const win55 = new FakeWindow(55, "App", frameRect, ws1);
        const win66 = new FakeWindow(66, "App", frameRect, ws0);
        const windows = new Map<string, WindowLike>([["55", win55], ["66", win66]]);
        const opts: Parameters<typeof applyHost>[0] = {
            windows, focused: "55", scope: [],
            liveView: { out: "o0", ws: "w1" }, primaryOut: "o0", primaryOnly: false,
            workspaceObjects: { w0: ws0 },
        };
        const unsetCalls = { value: 0 };
        opts.unsetCalls = unsetCalls;
        // Mutter inline default focus: activating the empty shown
        // destination focuses sticky/fallback 66 inside the call,
        // and the destination reads back showing.
        ws0.activate = (): void => {
            opts.focused = "66";
            opts.liveView = { out: "o0", ws: "w0" };
        };
        const rig = { opts, ws0, win55, win66, windows, unsetCalls };
        mutate?.(rig);
        const host = applyHost(opts);
        const reply = clearReply({
            windows: [
                tileRow("55", { frame: null, frame_auth: "untouched" }),
                tileRow("66", { frame: null, frame_auth: "untouched" }),
            ],
            transfers: [{ op: "op-v", kind: "view", win: "", out: "o0", ws: "ws-a", follow: false, held: false, cmdSeq: "1", parent: null }],
            focusRequest: { kind: "clear", id: "clear-1", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1", afterShown: null },
        });
        const observedBoth = new Map([["55", observedFact("55", RECT)], ["66", observedFact("66", RECT)]]);
        return { ...rig, host, reply, observedBoth };
    }

    it("spends in the same turn over the bracketed own fallback focus", () => {
        const rig = bracketRig();
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observedBoth, false, "55");
        assert.equal(rig.unsetCalls.value, 1, "bracketed fallback is cleared in the same turn");
        const feedback = outcome.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "called");
        assert.equal(feedback.pre, "66");
        assert.equal(feedback.post, null);
        assert.equal(feedback.foregroundProven, true);
        assert.equal(rig.win66.activated, false, "fallback window is never activated");
        assert.deepEqual(rig.win66.moveCalls, []);
    });

    it("spends over a bracketed fullscreen fallback without altering that window", () => {
        const rig = bracketRig(({ win66 }) => { win66.fullscreen = true; });
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observedBoth, false, "55");
        assert.equal(rig.unsetCalls.value, 1, "explicit empty selection clears even a fullscreen fallback");
        assert.ok(outcome.focusFeedback !== null && outcome.focusFeedback.disposition.kind === "called");
        assert.equal(rig.win66.fullscreen, true, "fullscreen state is untouched");
        assert.equal(rig.win66.activated, false);
        assert.deepEqual(rig.win66.moveCalls, []);
    });

    it("spends when the cut foreground already is fullscreen elsewhere", () => {
        const { windows } = rig(55);
        const win66 = new FakeWindow(66, "App", { x: RECT.x, y: RECT.y, width: RECT.w, height: RECT.h }, (windows.get("55") as FakeWindow).workspace);
        win66.fullscreen = true;
        windows.set("66", win66);
        const { host, unsetCalls } = clearHost(windows, { focused: "66" });
        const outcome = applyWorldReply(host, clearReply(), observed(), false, "66");
        assert.equal(unsetCalls.value, 1);
        assert.ok(outcome.focusFeedback !== null && outcome.focusFeedback.disposition.kind === "called");
        assert.equal(outcome.focusFeedback.pre, "66");
        assert.equal(win66.fullscreen, true, "fullscreen state is untouched");
        assert.equal(win66.activated, false);
    });

    it("refuses when live focus before the bracket is a newer external choice", () => {
        const rig = bracketRig(({ opts }) => { opts.focused = "77"; });
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observedBoth, false, "55");
        assert.equal(rig.unsetCalls.value, 0, "external pre-bracket focus is preserved");
        const feedback = outcome.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "not-called");
        assert.equal(feedback.disposition.reason, "focus-superseded");
        assert.equal(feedback.pre, "66");
    });

    it("refuses when focus moves again after the bracket (post-bracket ABA)", () => {
        const rig = bracketRig();
        const baseReadLiveView = rig.host.readLiveView;
        const host = {
            ...rig.host,
            readLiveView: (): { out: string; ws: string } | null => {
                const view = baseReadLiveView();
                if (view !== null && view.ws === "w0") {
                    // The destination read-back lands, then a newer
                    // user focus arrives before the retry re-read.
                    rig.opts.focused = "77";
                }
                return view;
            },
        };
        const outcome = applyWorldReply(host, rig.reply, rig.observedBoth, false, "55");
        assert.equal(rig.unsetCalls.value, 0, "post-bracket user focus is preserved");
        const feedback = outcome.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "not-called");
        assert.equal(feedback.disposition.reason, "focus-superseded");
        assert.equal(feedback.pre, "77");
    });

    it("refuses on a broken epoch even when the bracket transition is own", () => {
        const rig = bracketRig();
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observedBoth, false, "55", false);
        assert.equal(rig.unsetCalls.value, 0, "ABA before this apply is preserved");
        assert.ok(outcome.focusFeedback !== null && outcome.focusFeedback.disposition.kind === "not-called");
        assert.equal(outcome.focusFeedback.disposition.reason, "focus-superseded");
    });

    it("refuses when the bracket post read is uncertain", () => {
        const rig = bracketRig();
        let provedCalls = 0;
        const host = {
            ...rig.host,
            provedForeground: (): string | null | undefined => {
                provedCalls += 1;
                // Call 1 is the bracket-from read, call 2 the
                // bracket-to read: leave the post read unproved.
                return provedCalls === 2 ? undefined : rig.opts.focused;
            },
        };
        const outcome = applyWorldReply(host, rig.reply, rig.observedBoth, false, "55");
        assert.equal(rig.unsetCalls.value, 0, "uncertain bracket never spends over a moved foreground");
        assert.ok(outcome.focusFeedback !== null && outcome.focusFeedback.disposition.kind === "not-called");
        assert.equal(outcome.focusFeedback.disposition.reason, "focus-superseded");
    });

    it("keeps the lock veto on the same-turn bracketed retry", () => {
        const rig = bracketRig(({ opts }) => { opts.locked = true; });
        const outcome = applyWorldReply(rig.host, rig.reply, rig.observedBoth, false, "55");
        assert.equal(rig.unsetCalls.value, 0);
        assert.ok(outcome.focusFeedback !== null && outcome.focusFeedback.disposition.kind === "not-called");
        assert.equal(outcome.focusFeedback.disposition.reason, "focus-scope-held");
    });

    it("already-shown empty pager destination refuses a newer external focus", () => {
        const { windows } = rig(55);
        const { host, unsetCalls } = clearHost(windows, { focused: "66" });
        const outcome = applyWorldReply(host, clearReply(), observed(), false, "55");
        assert.equal(unsetCalls.value, 0);
        assert.ok(outcome.focusFeedback !== null && outcome.focusFeedback.disposition.kind === "not-called");
        assert.equal(outcome.focusFeedback.disposition.reason, "focus-superseded");
        assert.equal(outcome.focusFeedback.pre, "66");
    });

    it("sole close spends on the recorded foreign fallback foreground", () => {
        const { windows } = rig(55);
        const { host, unsetCalls } = clearHost(windows, { focused: "66" });
        const outcome = applyWorldReply(host, clearReply(), observed(), false, "66");
        assert.equal(unsetCalls.value, 1);
        assert.ok(outcome.focusFeedback !== null && outcome.focusFeedback.disposition.kind === "called");
        assert.equal(outcome.focusFeedback.pre, "66");
        assert.equal(outcome.focusFeedback.post, null);
    });

    // The three empty-selection shapes the removed local tail used
    // to cover silently now arrive as explicit core clear requests
    // (world_close_focus empty-selection mint, explicit-command, no
    // afterShown); each must spend through spendClearFocusRequest.

    it("already-shown empty pager spends the explicit clear with no view write", () => {
        const { windows } = rig(55);
        const { host, unsetCalls } = clearHost(windows, { liveView: { out: "o0", ws: "w1" } });
        const reply = clearReply({
            outputs: [{ out: "o0", view: "ws-b", mode: "tiled", hold: "" }],
            focusRequest: { kind: "clear", id: "clear-1", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-b", cmdSeq: "7", afterShown: null },
        });
        const outcome = applyWorldReply(host, reply, observed(), false, "55");
        assert.equal(outcome.views.length, 0, "already-shown destination needs no activation");
        assert.equal(unsetCalls.value, 1, "already-shown empty pager clears via the explicit request");
        assert.ok(outcome.focusFeedback !== null && outcome.focusFeedback.disposition.kind === "called");
        assert.equal(outcome.focusFeedback.pre, "55");
        assert.equal(outcome.focusFeedback.post, null);
        assert.equal(outcome.focusFeedback.foregroundProven, true);
    });

    it("static-secondary empty pager without a binding spends the explicit clear", () => {
        const { windows } = rig(55);
        const { host, unsetCalls } = clearHost(windows, { primaryOnly: true });
        const reply = clearReply({
            workspaces: [
                { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-empty", out: "o1", bind: "", scope: { kind: "output", out: "o1" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            outputs: [
                { out: "o0", view: "ws-a", mode: "tiled", hold: "" },
                { out: "o1", view: "ws-empty", mode: "tiled", hold: "" },
            ],
            focusRequest: { kind: "clear", id: "clear-1", rev: "1", cause: "explicit-command", out: "o1", ws: "ws-empty", cmdSeq: "7", afterShown: null },
        });
        const outcome = applyWorldReply(host, reply, observed(), false, "55");
        assert.equal(unsetCalls.value, 1, "unbound static secondary clears via the explicit request");
        assert.ok(outcome.focusFeedback !== null && outcome.focusFeedback.disposition.kind === "called");
        assert.equal(outcome.focusFeedback.pre, "55");
        assert.equal(outcome.focusFeedback.post, null);
    });

    it("native own activation spends the explicit clear over a cross-display fallback", () => {
        const rigCross = bracketRig(({ opts, win66 }) => {
            // The fallback Mutter picks inline lives on another
            // output's workspace, not the activated one.
            win66.workspace = new FakeWorkspace(7);
            opts.liveMembership = (win: WindowLike): { out: string; ws: string } | null =>
                win === win66 ? { out: "o1", ws: "w7" } : { out: "o0", ws: "w1" };
        });
        const outcome = applyWorldReply(rigCross.host, rigCross.reply, rigCross.observedBoth, false, "55");
        assert.equal(rigCross.unsetCalls.value, 1, "bracketed cross-display fallback is cleared in the same turn");
        const feedback = outcome.focusFeedback;
        assert.ok(feedback !== null && feedback.disposition.kind === "called");
        assert.equal(feedback.pre, "66");
        assert.equal(feedback.post, null);
        assert.equal(feedback.foregroundProven, true);
        assert.equal(rigCross.win66.activated, false, "fallback window is never activated");
    });
});

describe("compatUnsetInputFocus read-back", () => {
    type FakeDisplayLike = Parameters<typeof compatUnsetInputFocus>[0];
    const winA = { id: "a" } as unknown as WindowLike;
    const winB = { id: "b" } as unknown as WindowLike;

    function displayWith(read: () => unknown, unset: () => void): FakeDisplayLike {
        return {
            get_focus_window: read,
            unset_input_focus: unset,
        } as unknown as FakeDisplayLike;
    }

    it("returns false when the same window still reads focused after the call (silent no-op)", () => {
        let calls = 0;
        const display = displayWith(() => winA, () => { calls += 1; });
        assert.equal(compatUnsetInputFocus(display, 1), false);
        assert.equal(calls, 1);
    });

    it("returns true when focus clears, changes, or was already null", () => {
        let focus: unknown = winA;
        assert.equal(compatUnsetInputFocus(displayWith(() => focus, () => { focus = null; }), 1), true);
        focus = winA;
        assert.equal(compatUnsetInputFocus(displayWith(() => focus, () => { focus = winB; }), 1), true);
        focus = null;
        assert.equal(compatUnsetInputFocus(displayWith(() => focus, () => { focus = null; }), 1), true);
    });

    it("keeps true when either focus read is throwing or the reader is absent", () => {
        const throwing = (): never => { throw new Error("unreadable"); };
        assert.equal(compatUnsetInputFocus(displayWith(throwing, () => undefined), 1), true);
        let reads = 0;
        const afterThrows = (): unknown => {
            reads += 1;
            if (reads === 1) {
                return winA;
            }
            throw new Error("unreadable");
        };
        assert.equal(compatUnsetInputFocus(displayWith(afterThrows, () => undefined), 1), true);
        const noReader = { unset_input_focus: () => undefined } as unknown as FakeDisplayLike;
        assert.equal(compatUnsetInputFocus(noReader, 1), true);
    });

    it("propagates a throwing setter and refuses when the setter is absent", () => {
        const display = displayWith(() => winA, () => { throw new Error("unset failed"); });
        assert.throws(() => compatUnsetInputFocus(display, 1), /unset failed/);
        const noSetter = { get_focus_window: () => winA } as unknown as FakeDisplayLike;
        assert.equal(compatUnsetInputFocus(noSetter, 1), false);
    });
});
