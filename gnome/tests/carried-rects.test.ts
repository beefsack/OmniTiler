// F6: zero / out-of-range native window rects on GNOME producer
// lanes that ride the broker strict decode (frame-attempt readback
// and float-placement prewrite, arrival-bracket frame, gesture
// start). The inventory window rect is deliberately not covered
// here: the protocol decoder holds that row narrowly (conformance
// zero-frame capture), so the extant window must keep riding, never
// be omitted by the producer. The broker end-to-end readback case
// lives in conformance.test.ts on its existing broker fixture.
// No live Shell, no broker in this file.
import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WindowLike, WorkspaceLike } from "gi://Meta";
import type {
    WorldFocusFeedback,
    WorldReply,
} from "../../ts/world-client/src/index";
import { applyWorldReply } from "../src/apply";
import { GnomeInputTracker } from "../src/input";
import {
    FakeManager,
    FakeWindow,
    applyHost,
    observedFact,
    replyShell,
} from "./support/shell-fakes";

const ZERO_BOX = { x: 0, y: 0, width: 0, height: 0 };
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

function rig(seq: number, rect: { x: number; y: number; width: number; height: number }) {
    const manager = new FakeManager(1);
    const win = new FakeWindow(seq, "App", rect, manager.workspaces[0] as WorkspaceLike);
    const windows = new Map<string, WindowLike>([[String(seq), win]]);
    return { win, windows };
}

// Patch the live frame read: every read reports `box` (the window
// died, unmapped, or reports transient geometry after the setter).
function patchFrame(win: FakeWindow, box: { x: number; y: number; width: number; height: number }): () => void {
    const orig = win.get_frame_rect.bind(win);
    win.get_frame_rect = (): typeof box => box;
    return (): void => {
        win.get_frame_rect = orig;
    };
}

describe("F6 carried rects: GNOME producer lanes", () => {
    it("nulls an uncarried frame readback instead of riding it", () => {
        const { win, windows } = rig(602, { x: 0, y: 0, width: 100, height: 100 });
        const observed = new Map([["602", observedFact("602", { x: 0, y: 0, w: 100, h: 100 })]]);
        const restore = patchFrame(win, ZERO_BOX);
        let readback: unknown;
        try {
            const outcome = applyWorldReply(
                applyHost({ windows, focused: null, scope: [] }),
                replyShell([tileRow("602")]),
                observed,
                false,
            );
            assert.equal(win.moveCalls.length, 1);
            assert.equal(outcome.frames.length, 1);
            readback = outcome.frames[0]?.readback;
        } finally {
            restore();
        }
        assert.equal(readback, null, "zero readback must ride null (unreadable), not [0,0,0,0]");
    });

    it("nulls an out-of-range frame readback instead of riding it", () => {
        const { win, windows } = rig(603, { x: 40000, y: 0, width: 10, height: 10 });
        const observed = new Map([["603", observedFact("603", { x: 40000, y: 0, w: 10, h: 10 })]]);
        const restore = patchFrame(win, { x: 40000, y: 0, width: 10, height: 10 });
        let readback: unknown;
        try {
            const outcome = applyWorldReply(
                applyHost({ windows, focused: null, scope: [] }),
                replyShell([tileRow("603")]),
                observed,
                false,
            );
            assert.equal(outcome.frames.length, 1);
            readback = outcome.frames[0]?.readback;
        } finally {
            restore();
        }
        assert.equal(readback, null, "out-of-range readback must ride null, not an uncarried tuple");
    });

    it("nulls an uncarried float-placement prewrite and readback", () => {
        const { win, windows } = rig(604, ZERO_BOX);
        const observed = new Map([["604", observedFact("604", { x: 0, y: 0, w: 0, h: 0 })]]);
        const restore = patchFrame(win, ZERO_BOX);
        let purpose: unknown;
        let readback: unknown;
        try {
            const outcome = applyWorldReply(
                applyHost({ windows, focused: null, scope: [] }),
                replyShell([tileRow("604", {
                    frame_auth: "untouched", frame_op: "op-f6", floating: true,
                })]),
                observed,
                false,
            );
            assert.equal(outcome.frames.length, 1);
            purpose = outcome.frames[0]?.purpose;
            readback = outcome.frames[0]?.readback;
        } finally {
            restore();
        }
        assert.deepEqual(purpose, { kind: "float-placement", op: "op-f6", pre: null },
            "unproven prewrite rides null, keeping the placement identity");
        assert.equal(readback, null);
    });

    it("defers arrival proof on an uncarried bracket frame instead of riding it", () => {
        const rect = { x: 0, y: 0, w: 100, h: 100 };
        const { win, windows } = rig(605, { x: rect.x, y: rect.y, width: rect.w, height: rect.h });
        win.fullscreen = true;
        const reply = replyShell([tileRow("605", { frame: null, frame_auth: "untouched", floating: true })], {
            focusRequest: { kind: "window", id: "fx-f6", target: "605", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1",
                afterShown: {
                    op: "op-f6-arr", obs: "1",
                    members: [{ win: "605", out: "o0", ws: "ws-a", frame: null }],
                    views: [{ out: "o0", ws: "ws-a" }],
                    selected: [{ out: "o0", ws: "ws-a" }],
                    departing: [],
                },
            },
        });
        const host = applyHost({
            windows, focused: null, scope: [], liveView: { out: "o0", ws: "w0" }, primaryOut: "o0",
        });
        const restore = patchFrame(win, ZERO_BOX);
        let feedback: WorldFocusFeedback | null;
        try {
            feedback = applyWorldReply(host, reply, new Map([["605", observedFact("605", rect, true)]]), false).focusFeedback;
        } finally {
            restore();
        }
        assert.equal(feedback, null,
            "a null frozen frame proves only on a carried live frame; zero must defer, never ride");
    });

    it("offers no gesture ingress row for an uncarried grab-start frame", () => {
        const makeTracker = (frame: { x: number; y: number; width: number; height: number }) => {
            const win = { get_frame_rect: (): typeof frame => frame };
            const tracker = new GnomeInputTracker({
                resolveWindow: (nativeWindow: unknown): string | null => (nativeWindow === win ? "605" : null),
                samplePointer: (): readonly [number, number] | null => [10, 20],
                pickActorAt: (): null => null,
                scheduleCursorCheck: () => (): void => undefined,
                onWake: (): void => undefined,
                onTrackingWanted: (): void => undefined,
            });
            return { win, tracker };
        };
        const zero = makeTracker(ZERO_BOX);
        assert.equal(zero.tracker.grabBegin(zero.win, 1), true, "grab still tracked locally");
        assert.equal(zero.tracker.pendingIngress(), null, "zero start frame offers no ingress row");

        const sane = makeTracker({ x: 10, y: 10, width: 400, height: 300 });
        assert.equal(sane.tracker.grabBegin(sane.win, 1), true);
        assert.deepEqual(sane.tracker.pendingIngress()?.row.start, [10, 10, 400, 300]);
    });
});
