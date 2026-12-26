// Spent-guard lifetimes (F-11): the per-generation op guards in
// WorldAdapterState retire only on proven operation/window ends, and
// never while the operation is still published or its evidence is
// still outstanding. Each case pins one direction: cleaned when the
// end is proven, retained while still in use (late/duplicate/reordered
// lanes, a window absent from one capture, outstanding receipts).
// Offline only: in-memory state plus sparse reply lanes (the prune
// reads only the lane fields). Included in `npm test`.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { WorldAdapterState } from "../src/world-state";
import { createWorldCloseTracker } from "../src/world-close-tracker";
import {
    FocusChangesTracker,
    type WorldReply,
} from "../../ts/world-client/src/index";

function replyLane(over: Record<string, unknown>): WorldReply {
    return {
        transfers: [],
        windows: [],
        nativeCreations: [],
        focusRequest: null,
        operationSettled: [],
        ...over,
    } as unknown as WorldReply;
}

function freshState(): WorldAdapterState {
    const state = new WorldAdapterState("adapter-a", "owner-a");
    assert.equal(state.onDiscovery("gen-1", "adapter-a", "disc-1", "disc-1"), true);
    return state;
}

describe("spent-op guard lifetimes", () => {
    it("retires dispatched ops absent from every lane, keeps published ones", () => {
        const state = freshState();
        state.markDispatched("op-gone");
        state.markDispatched("op-live");
        state.pruneSpentForReply(replyLane({
            transfers: [{ op: "op-live", parent: null }],
        }), []);
        assert.equal(state.isDispatched("op-gone"), false, "unpublished op retires");
        assert.equal(state.isDispatched("op-live"), true, "published transfer op stays fenced");
    });

    it("never drops a fence the reply still names in any lane", () => {
        const state = freshState();
        for (const op of ["op-parent", "op-frame", "op-create", "op-focus", "op-roster"]) {
            state.markDispatched(op);
        }
        state.pruneSpentForReply(replyLane({
            transfers: [{ op: "op-child", parent: "op-parent" }],
            windows: [{ win: "win-a", frame_op: "op-frame" }],
            nativeCreations: [{ op: "op-create" }],
            focusRequest: { afterShown: { op: "op-focus" } },
            rosterPlan: {
                op: "op-roster-plan",
                members: [{ step: "op-roster", deps: [] }],
                views: [],
                removals: [],
                slots: [],
            },
        }), []);
        for (const op of ["op-parent", "op-frame", "op-create", "op-focus", "op-roster"]) {
            assert.equal(state.isDispatched(op), true, `${op} still named by a lane`);
        }
    });

    it("keeps fences with outstanding evidence or a proven applied target", () => {
        const state = freshState();
        state.markDispatched("op-member");
        assert.equal(state.recordMemberAttempt({
            op: "op-member", win: "win-a", out: "out-1", ws: "w1",
            disposition: { kind: "called", setter: "accepted" }, pre: null, post: null, attemptMs: "7",
        }), true);
        state.markDispatched("op-applied");
        state.noteAppliedWindowTarget("win-a", "op-applied", "out-1", "w1");
        // Empty lanes: a partially absent window/operation must not
        // become re-dispatchable while evidence or proof is local.
        state.pruneSpentForReply(replyLane({}), []);
        assert.equal(state.isDispatched("op-member"), true, "outstanding member attempt retains the fence");
        assert.equal(state.isDispatched("op-applied"), true, "proven applied target retains the fence");
        // Once the window's lifetime ends, the applied fence retires and
        // the next prune drops the op fence with it.
        state.pruneSpentForReply(replyLane({}), ["win-a"]);
        assert.equal(state.appliedWindowTarget.has("win-a"), false, "closed window target retires");
        assert.equal(state.isDispatched("op-applied"), false, "op fence retires with its window");
        assert.equal(state.isDispatched("op-member"), true, "attempt evidence still outstanding");
    });

    it("keeps an unproven standalone view fence until the view applies", () => {
        const state = freshState();
        // Static standalone view op dispatched but refused, its attempt
        // already acknowledged (no viewAttempts row remains): the core
        // omits it from transfers while static, so lane absence plus the
        // acked attempt must not drop the fence - a primary-display
        // change republishing it would otherwise re-actuate it.
        state.markDispatched("op-view", true);
        state.pruneSpentForReply(replyLane({}), []);
        assert.equal(state.isDispatched("op-view"), true, "unproven view op stays fenced");
        // Proven application moves retention to the applied target; once
        // a later view supersedes that output, the old fence retires.
        state.noteAppliedViewTarget("out-1", "op-view", "w1");
        state.noteAppliedViewTarget("out-1", "op-view-next", "w2");
        state.pruneSpentForReply(replyLane({}), []);
        assert.equal(state.isDispatched("op-view"), false, "applied-then-superseded view fence retires");
        // Generation rotation clears a still-unproven view fence.
        state.markDispatched("op-view-2", true);
        assert.equal(state.onDiscovery("gen-2", "adapter-a", "disc-2", "disc-2"), true);
        assert.equal(state.isDispatched("op-view-2"), false, "generation rotation clears unproven view fence");
    });

    it("retires creation spends only after the receipt binds and the desire ends", () => {
        const state = freshState();
        assert.equal(state.markCreationSpent("op-native-1"), true);
        assert.equal(state.markCreationSpent("op-native-1"), false);
        assert.equal(state.recordCreationAttempt({
            op: "op-native-1", ws: "ws-1", out: "out-1", setter: "accepted",
            before: [], after: ["native-1"], created: "native-1", attemptMs: "7",
        }), true);
        // Desire suppressed while the receipt is pending: still spent.
        state.pruneSpentForReply(replyLane({}), []);
        assert.equal(state.creationSpent.has("op-native-1"), true, "outstanding receipt retains the spend");
        // The core binds the workspace: the attempt retires, and with
        // the desire gone the spend ends.
        state.incorporateCreationBindings(replyLane({
            workspaces: [{ out: "out-1", id: "ws-1", bind: "native-1" }],
        }));
        assert.equal(state.creationAttemptsForReport().length, 0, "bound receipt retired");
        state.pruneSpentForReply(replyLane({}), []);
        assert.equal(state.creationSpent.has("op-native-1"), false, "bound creation spend retires");
        // A deferred (pending) receipt retains the spend the same way.
        assert.equal(state.markCreationSpent("op-native-2"), true);
        assert.equal(state.deferCreationReceipt({
            op: "op-native-2", ws: "ws-2", out: "out-1", setter: "accepted",
            before: ["native-1"], attemptMs: "7",
        }), true);
        state.pruneSpentForReply(replyLane({}), []);
        assert.equal(state.creationSpent.has("op-native-2"), true, "deferred receipt retains the spend");
    });

    it("retires float spends on core settlement or window end, never on lane absence alone", () => {
        const state = freshState();
        assert.equal(state.markFloatSpent("op-float-1", "win-a"), true);
        assert.equal(state.markFloatSpent("op-float-2", "win-b"), true);
        // The token is temporarily withheld while the core holds the
        // float outstanding: absence alone retires nothing.
        state.pruneSpentForReply(replyLane({}), []);
        assert.equal(state.floatSpent.has("op-float-1"), true, "absence alone keeps the float spend");
        // Core terminal settlement for op-float-1 ends its spend even
        // while the window lives.
        state.pruneSpentForReply(replyLane({
            operationSettled: [{ win: "win-a", kind: "float", op: "op-float-1", outcome: "float-frame-proven", cause: "" }],
        }), []);
        assert.equal(state.floatSpent.has("op-float-1"), false, "settled float spend retires");
        assert.equal(state.floatSpent.has("op-float-2"), true, "unsettled float spend stays");
        // Proven window end retires the mapped spend; a live window
        // named in the same call keeps its spend.
        state.pruneSpentForDeadWindows(new Set(["win-b"]));
        assert.equal(state.floatSpent.has("op-float-2"), true, "live window keeps its spend");
        state.pruneSpentForDeadWindows(new Set());
        assert.equal(state.floatSpent.has("op-float-2"), false, "dead window spend retires");
    });

    it("retires applied window targets only on proven window end", () => {
        const state = freshState();
        state.noteAppliedWindowTarget("win-a", "op-1", "out-1", "w1");
        state.noteAppliedWindowTarget("win-b", "op-2", "out-1", "w1");
        // A window merely absent from one reply is not ended.
        state.pruneSpentForReply(replyLane({}), []);
        assert.equal(state.appliedWindowTarget.has("win-a"), true, "absent-from-reply alone keeps the target");
        state.pruneSpentForDeadWindows(new Set(["win-a"]));
        assert.equal(state.appliedWindowTarget.has("win-a"), true, "live window keeps its target");
        assert.equal(state.appliedWindowTarget.has("win-b"), false, "proven-gone window target retires");
    });
});

describe("focus provisional lifetimes", () => {
    it("retires forgotten provisional rows at incorporate", () => {
        const tracker = new FocusChangesTracker();
        // Recorded provisional, never proved or left unproved by a
        // wrapper (the forgotten-serial leak): incorporation of a cut
        // covering its serial is the end.
        tracker.record({ kind: "foreground", win: "win-a" }, true);
        const cut = tracker.freeze({ foregroundKnown: true, focusedGlobal: "win-a", topology: [] }, 0);
        tracker.incorporate(cut, "1");
        const provisional = Reflect.get(tracker, "provisional") as Map<number, unknown>;
        assert.equal(provisional.size, 0, "incorporated provisional row retires");
    });

    it("keeps a provisional row across an earlier incorporate so prove still works", () => {
        const tracker = new FocusChangesTracker();
        tracker.record({ kind: "foreground", win: "win-a" }, true);
        const first = tracker.freeze({ foregroundKnown: true, focusedGlobal: "win-a", topology: [] }, 0);
        tracker.incorporate(first, "1");
        // A later provisional echo, recorded after that incorporation.
        const serial = tracker.record({ kind: "foreground", win: "win-b" }, true);
        const marked = tracker.mark();
        // Incorporating the older cut again must not retire the newer
        // provisional row: its setter wrapper may still prove it.
        tracker.incorporate(first, "1");
        tracker.prove(serial);
        const cut = tracker.freeze({ foregroundKnown: true, focusedGlobal: "win-b", topology: [] }, marked);
        assert.deepEqual(cut.interval.events, [], "proved echo stays out of the next cut");
    });
});

describe("close tracker dedup", () => {
    it("keeps closed ids unique and order-stable across syncs", () => {
        const tracker = createWorldCloseTracker();
        const surface = (ids: string[]) => ({ windowList: () => ids.map((id) => ({ internalId: id })) });
        tracker.syncLive(surface(["win-a"]));
        tracker.noteRemovedEvent();
        tracker.syncLive(surface([]));
        tracker.noteRemovedEvent();
        tracker.syncLive(surface(["win-b"]));
        tracker.noteRemovedEvent();
        tracker.syncLive(surface([]));
        assert.deepEqual(tracker.snapshotClosed(), ["win-a", "win-b"]);
    });
});
