// Offline behaviour of the structural GNOME input tracker against
// fakes mirroring the real GJS callback shapes: ClutterEvent
// methods (type/get_key_symbol/get_button/get_flags), Meta.Window
// get_frame_rect() objects, actor parent chains ending at a
// MetaWindowActor answering get_meta_window(), a synchronous host
// filter install driven by onFilterWanted, and a counting stage
// pick port. Event-type/keysum literals are the values from
// clutter-enums.h / clutter-keysyms.h (48 and 51 identical).
import { describe, it } from "node:test";
import assert from "node:assert/strict";

import {
    CLUTTER_EVENT_FLAG_SYNTHETIC,
    CLUTTER_EVENT_PROPAGATE,
    CLUTTER_EVENT_TYPE_BUTTON_PRESS,
    CLUTTER_EVENT_TYPE_BUTTON_RELEASE,
    CLUTTER_EVENT_TYPE_KEY_PRESS,
    CLUTTER_EVENT_TYPE_MOTION,
    CLUTTER_EVENT_TYPE_TOUCH_CANCEL,
    CLUTTER_EVENT_TYPE_TOUCH_END,
    CLUTTER_KEY_ESCAPE,
    CLUTTER_KEY_KP_ENTER,
    CLUTTER_KEY_RETURN,
    MAX_PENDING_INGRESS,
    GnomeInputTracker,
    decodeGrabOp,
    type NativeActorLike,
    type NativeClutterEventLike,
    type PendingGestureIngress
} from "../src/input";

const KEY_RELEASE = 2;
const KEY_X = 0x78;

class FakeWindow {
    frame: { x: number; y: number; width: number; height: number } | null;

    constructor(frame: { x: number; y: number; width: number; height: number } | null) {
        this.frame = frame;
    }

    get_frame_rect(): { x: number; y: number; width: number; height: number } | null {
        return this.frame;
    }
}

class FakeActor implements NativeActorLike {
    constructor(
        private readonly parent: NativeActorLike | null,
        private readonly metaWindow: unknown = null
    ) {}

    get_parent(): NativeActorLike | null {
        return this.parent;
    }

    get_meta_window(): unknown {
        return this.metaWindow;
    }
}

function windowActorChain(win: unknown): NativeActorLike {
    // subsurface -> surface -> window actor -> stage
    const windowActor = new FakeActor(null, win);
    const surface = new FakeActor(windowActor);
    return new FakeActor(surface);
}

function makeEvent(
    type: number,
    options: {
        readonly keySymbol?: number;
        readonly button?: number;
        readonly flags?: number;
    } = {}
): NativeClutterEventLike {
    return {
        type(): number {
            return type;
        },
        get_key_symbol(): number {
            return options.keySymbol ?? 0;
        },
        get_button(): number {
            return options.button ?? 0;
        },
        get_flags(): number {
            return options.flags ?? 0;
        }
    };
}

interface HarnessOptions {
    readonly isReleaseButton?: (button: number) => boolean;
}

interface Harness {
    readonly tracker: GnomeInputTracker;
    readonly tokens: Map<unknown, string>;
    readonly wantedLog: boolean[];
    readonly pendingLog: PendingGestureIngress[];
    wakes: number;
    pickCalls: number;
    pickActor: NativeActorLike | null;
    pointer: readonly [number, number] | null;
    pointerThrows: boolean;
}

function makeHarness(options: HarnessOptions = {}): Harness {
    const tokens = new Map<unknown, string>();
    const wantedLog: boolean[] = [];
    const pendingLog: PendingGestureIngress[] = [];
    const state = {
        wakes: 0,
        pickCalls: 0,
        pickActor: null as NativeActorLike | null,
        pointer: [10, 20] as readonly [number, number] | null,
        pointerThrows: false
    };
    // Assigned before any callback can fire: callbacks only run
    // from tracker entry points the test drives afterwards.
    let tracker!: GnomeInputTracker;
    tracker = new GnomeInputTracker({
        resolveWindow(nativeWindow: unknown): string | null {
            return tokens.get(nativeWindow) ?? null;
        },
        samplePointer(): readonly [number, number] | null {
            if (state.pointerThrows) {
                throw new Error("pointer unreadable");
            }
            return state.pointer;
        },
        pickActorAt(): NativeActorLike | null {
            state.pickCalls += 1;
            return state.pickActor;
        },
        ...(options.isReleaseButton === undefined ? {} : { isReleaseButton: options.isReleaseButton }),
        onWake(): void {
            state.wakes += 1;
            const pending = tracker.pendingIngress();
            if (pending !== null) {
                pendingLog.push(pending);
            }
        },
        onFilterWanted(wanted: boolean): void {
            wantedLog.push(wanted);
        }
    });
    return {
        tracker,
        tokens,
        wantedLog,
        pendingLog,
        get wakes(): number {
            return state.wakes;
        },
        set wakes(value: number) {
            state.wakes = value;
        },
        get pickCalls(): number {
            return state.pickCalls;
        },
        set pickCalls(value: number) {
            state.pickCalls = value;
        },
        get pickActor(): NativeActorLike | null {
            return state.pickActor;
        },
        set pickActor(value: NativeActorLike | null) {
            state.pickActor = value;
        },
        get pointer(): readonly [number, number] | null {
            return state.pointer;
        },
        set pointer(value: readonly [number, number] | null) {
            state.pointer = value;
        },
        get pointerThrows(): boolean {
            return state.pointerThrows;
        },
        set pointerThrows(value: boolean) {
            state.pointerThrows = value;
        }
    };
}

function addWindow(harness: Harness, token: string, frame: FakeWindow["frame"]): FakeWindow {
    const win = new FakeWindow(frame);
    harness.tokens.set(win, token);
    return win;
}

function ack(harness: Harness): PendingGestureIngress {
    const pending = harness.tracker.pendingIngress();
    assert.ok(pending !== null);
    assert.equal(harness.tracker.acknowledgePending(pending), true);
    assert.equal(harness.tracker.pendingIngress(), null);
    return pending;
}

function send(harness: Harness, event: NativeClutterEventLike): void {
    assert.equal(harness.tracker.filterEvent(event, null), CLUTTER_EVENT_PROPAGATE);
}

function releaseEvent(button = 1): NativeClutterEventLike {
    return makeEvent(CLUTTER_EVENT_TYPE_BUTTON_RELEASE, { button });
}

function beginBound(harness: Harness, grabOp = 1): FakeWindow {
    const win = addWindow(harness, "win-a", { x: 100, y: 50, width: 400, height: 300 });
    assert.equal(harness.tracker.grabBegin(win, grabOp), true);
    return win;
}

describe("Clutter constants match the header values", () => {
    it("pins event types, flags, keysyms and propagate", () => {
        assert.equal(CLUTTER_EVENT_TYPE_KEY_PRESS, 1);
        assert.equal(CLUTTER_EVENT_TYPE_MOTION, 3);
        assert.equal(CLUTTER_EVENT_TYPE_BUTTON_PRESS, 6);
        assert.equal(CLUTTER_EVENT_TYPE_BUTTON_RELEASE, 7);
        assert.equal(CLUTTER_EVENT_TYPE_TOUCH_END, 11);
        assert.equal(CLUTTER_EVENT_TYPE_TOUCH_CANCEL, 12);
        assert.equal(CLUTTER_EVENT_FLAG_SYNTHETIC, 1);
        assert.equal(CLUTTER_KEY_ESCAPE, 0xff1b);
        assert.equal(CLUTTER_KEY_RETURN, 0xff0d);
        assert.equal(CLUTTER_KEY_KP_ENTER, 0xff8d);
        assert.equal(CLUTTER_EVENT_PROPAGATE, 0);
    });
});

describe("decodeGrabOp", () => {
    it("classifies move, resize, keyboard and unknown ops", () => {
        assert.deepEqual(decodeGrabOp(1), { kind: "move", keyboard: false, modal: false });
        assert.deepEqual(decodeGrabOp(1025), { kind: "move", keyboard: false, modal: false });
        assert.deepEqual(decodeGrabOp(257), { kind: "move", keyboard: true, modal: true });
        assert.deepEqual(decodeGrabOp(24577), { kind: "resize", keyboard: false, modal: false });
        assert.deepEqual(decodeGrabOp(769), { kind: "resize", keyboard: true, modal: false });
        assert.deepEqual(decodeGrabOp(24833), { kind: "resize", keyboard: true, modal: false });
        assert.equal(decodeGrabOp(0), null);
        assert.equal(decodeGrabOp(256), null);
        assert.equal(decodeGrabOp(1.5), null);
    });
});

describe("window drag lifecycle", () => {
    it("emits an immutable started snapshot, coalesces updates, releases only on a classified current end event, sticks until ack", () => {
        const harness = makeHarness();
        const win = beginBound(harness);
        harness.pointer = [150, 80];
        // (begin sampled the harness default pointer; re-begin not needed:
        // started was sampled at begin below in the dedicated snapshot test)

        const started = harness.tracker.pendingIngress();
        assert.ok(started !== null);
        assert.equal(started.seq, 1);
        assert.equal(started.row.phase, "started");
        assert.equal(started.row.win, "win-a");
        assert.equal(started.row.kind, "move");
        assert.equal(started.row.id, "1");
        assert.equal(started.row.esc, false);
        assert.equal(started.row.modal, false);
        assert.deepEqual(started.row.start, [100, 50, 400, 300]);
        assert.equal(Object.isFrozen(started.row), true);
        assert.equal(Object.isFrozen(started.row.start), true);

        // Mutating the native frame object afterwards cannot rewrite history.
        const frame = win.frame;
        assert.ok(frame !== null);
        frame.x = 999;
        assert.deepEqual(harness.tracker.pendingIngress()?.row.start, [100, 50, 400, 300]);

        harness.pointer = [220, 140];
        harness.tracker.noteWindowMoved(win);
        const updated = harness.tracker.pendingIngress();
        assert.ok(updated !== null);
        assert.notEqual(updated, started);
        assert.equal(updated.seq, 2);
        assert.equal(updated.row.phase, "updated");
        assert.deepEqual(updated.row.cursor, [220, 140]);
        assert.deepEqual(updated.row.start, [100, 50, 400, 300]);

        harness.pointer = [260, 180];
        harness.tracker.noteWindowMoved(win);
        assert.equal(harness.tracker.pendingIngress()?.seq, 3);

        harness.pointer = [300, 200];
        assert.equal(harness.tracker.grabEnd(win, releaseEvent()), true);
        const terminal = harness.tracker.pendingIngress();
        assert.ok(terminal !== null);
        assert.equal(terminal.seq, 4);
        assert.equal(terminal.row.phase, "released");
        assert.equal(terminal.row.esc, false);
        assert.deepEqual(terminal.row.cursor, [300, 200]);
        assert.deepEqual(terminal.row.start, [100, 50, 400, 300]);
        assert.deepEqual(
            harness.pendingLog.map((entry) => entry.seq),
            [1, 2, 3, 4]
        );

        // Sticky: identical handle until the exact ack.
        assert.equal(harness.tracker.pendingIngress(), terminal);
        assert.equal(harness.tracker.acknowledgePending(started), false);
        assert.equal(harness.tracker.acknowledgePending(null), false);
        assert.equal(harness.tracker.pendingIngress(), terminal);
        assert.equal(harness.tracker.acknowledgePending(terminal), true);
        assert.equal(harness.tracker.pendingIngress(), null);
        assert.equal(harness.tracker.isGrabActive(), false);
        // FFC off throughout: no filter was ever wanted, in or out of the grab.
        assert.deepEqual(harness.wantedLog, []);
    });

    it("startCursor is the pointer sampled synchronously at grab begin", () => {
        const harness = makeHarness();
        harness.pointer = [150, 80];
        beginBound(harness);
        const started = harness.tracker.pendingIngress();
        assert.deepEqual(started?.row.cursor, [150, 80]);
        assert.deepEqual(started?.row.startCursor, [150, 80]);
    });

    it("acknowledged started then updates still carry the start snapshot", () => {
        const harness = makeHarness();
        const win = beginBound(harness, 24577);
        const started = ack(harness);
        assert.equal(started.row.kind, "resize");

        harness.pointer = [50, 60];
        harness.tracker.noteWindowMoved(win);
        const updated = harness.tracker.pendingIngress();
        assert.ok(updated !== null);
        assert.equal(updated.row.phase, "updated");
        assert.equal(updated.row.kind, "resize");
        assert.deepEqual(updated.row.start, [100, 50, 400, 300]);
        ack(harness);

        harness.pointer = [70, 80];
        assert.equal(harness.tracker.grabEnd(win, releaseEvent()), true);
        const terminal = harness.tracker.pendingIngress();
        assert.equal(terminal?.row.phase, "released");
        assert.deepEqual(terminal?.row.cursor, [70, 80]);
    });

    it("grab-op-end with an absent or other current event cancels (window-closed/abort routes gain no plan)", () => {
        const harness = makeHarness();
        const win = beginBound(harness);
        harness.tracker.grabEnd(win, null);
        const terminal = harness.tracker.pendingIngress();
        assert.equal(terminal?.row.phase, "cancelled");
        assert.equal(terminal?.row.esc, false);

        const harnessB = makeHarness();
        const winB = beginBound(harnessB);
        harnessB.tracker.grabEnd(winB, makeEvent(CLUTTER_EVENT_TYPE_MOTION));
        assert.equal(harnessB.tracker.pendingIngress()?.row.phase, "cancelled");
    });

    it("a non-release-button release does not witness; the host predicate can admit the resize button", () => {
        const harness = makeHarness();
        const win = beginBound(harness, 24577);
        harness.tracker.grabEnd(win, releaseEvent(3));
        assert.equal(harness.tracker.pendingIngress()?.row.phase, "cancelled");

        const withPredicate = makeHarness({ isReleaseButton: (button) => button === 1 || button === 3 });
        const winB = beginBound(withPredicate, 24577);
        withPredicate.tracker.grabEnd(winB, releaseEvent(3));
        assert.equal(withPredicate.tracker.pendingIngress()?.row.phase, "released");
    });

    it("an extra button press commits a pointer grab (Mutter end_grab_op route)", () => {
        const harness = makeHarness();
        const win = beginBound(harness);
        harness.tracker.grabEnd(win, makeEvent(CLUTTER_EVENT_TYPE_BUTTON_PRESS, { button: 2 }));
        assert.equal(harness.tracker.pendingIngress()?.row.phase, "released");
    });

    it("filter events during a grab retain no evidence: a mid-grab release still cancels without a current end event", () => {
        const harness = makeHarness();
        const win = beginBound(harness);
        send(harness, releaseEvent());
        harness.tracker.grabEnd(win, null);
        assert.equal(harness.tracker.pendingIngress()?.row.phase, "cancelled");
    });

    it("touch end witnesses a pointer release; touch cancel overrides", () => {
        const harness = makeHarness();
        const win = beginBound(harness);
        harness.tracker.grabEnd(win, makeEvent(CLUTTER_EVENT_TYPE_TOUCH_END));
        assert.equal(harness.tracker.pendingIngress()?.row.phase, "released");

        const harnessB = makeHarness();
        const winB = beginBound(harnessB);
        harnessB.tracker.grabEnd(winB, makeEvent(CLUTTER_EVENT_TYPE_TOUCH_CANCEL));
        const terminal = harnessB.tracker.pendingIngress();
        assert.equal(terminal?.row.phase, "cancelled");
        assert.equal(terminal?.row.esc, false);
    });

    it("Escape as the current event at grab-end cancels with esc=true", () => {
        const harness = makeHarness();
        const win = beginBound(harness);
        harness.pointer = [500, 500];
        harness.tracker.grabEnd(win, makeEvent(CLUTTER_EVENT_TYPE_KEY_PRESS, { keySymbol: CLUTTER_KEY_ESCAPE }));
        const terminal = harness.tracker.pendingIngress();
        assert.equal(terminal?.row.phase, "cancelled");
        assert.equal(terminal?.row.esc, true);
        assert.deepEqual(terminal?.row.cursor, [500, 500]);
    });

    it("earlier filter events do not dilute an Escape current event at grab-end", () => {
        const harness = makeHarness();
        const win = beginBound(harness);
        send(harness, makeEvent(CLUTTER_EVENT_TYPE_MOTION));
        send(harness, releaseEvent());
        harness.tracker.grabEnd(win, makeEvent(CLUTTER_EVENT_TYPE_KEY_PRESS, { keySymbol: CLUTTER_KEY_ESCAPE }));
        const terminal = harness.tracker.pendingIngress();
        assert.equal(terminal?.row.phase, "cancelled");
        assert.equal(terminal?.row.esc, true);
    });

    it("a key release as the current event is unproved and cancels", () => {
        const harness = makeHarness();
        const win = beginBound(harness);
        harness.tracker.grabEnd(win, makeEvent(KEY_RELEASE, { keySymbol: CLUTTER_KEY_ESCAPE }));
        const terminal = harness.tracker.pendingIngress();
        assert.equal(terminal?.row.phase, "cancelled");
        assert.equal(terminal?.row.esc, false);
    });

    it("keyboard move completes on Return (handled=false in Mutter processor)", () => {
        const harness = makeHarness();
        harness.pointer = [42, 24];
        const win = beginBound(harness, 257);
        const started = harness.tracker.pendingIngress();
        assert.equal(started?.row.modal, true);
        assert.equal(started?.row.kind, "move");
        harness.tracker.grabEnd(win, makeEvent(CLUTTER_EVENT_TYPE_KEY_PRESS, { keySymbol: CLUTTER_KEY_RETURN }));
        const terminal = harness.tracker.pendingIngress();
        assert.equal(terminal?.row.phase, "released");
        assert.equal(terminal?.row.modal, true);
    });

    it("keyboard resize completes on KP_Enter", () => {
        const harness = makeHarness();
        const win = beginBound(harness, 769);
        harness.tracker.grabEnd(win, makeEvent(CLUTTER_EVENT_TYPE_KEY_PRESS, { keySymbol: CLUTTER_KEY_KP_ENTER }));
        const terminal = harness.tracker.pendingIngress();
        assert.equal(terminal?.row.phase, "released");
        assert.equal(terminal?.row.kind, "resize");
        assert.equal(terminal?.row.modal, false);
    });

    it("unwitnessed keyboard endings cancel: pointer release route and arbitrary-key commit", () => {
        const harness = makeHarness();
        const win = beginBound(harness, 257);
        harness.tracker.grabEnd(win, releaseEvent());
        assert.equal(harness.tracker.pendingIngress()?.row.phase, "cancelled");

        const harnessB = makeHarness();
        const winB = beginBound(harnessB, 769);
        harnessB.tracker.grabEnd(winB, makeEvent(CLUTTER_EVENT_TYPE_KEY_PRESS, { keySymbol: KEY_X }));
        assert.equal(harnessB.tracker.pendingIngress()?.row.phase, "cancelled");
    });

    it("FFC filter disarms for the whole grab and re-arms after, with no drag filter", () => {
        const harness = makeHarness();
        const win = addWindow(harness, "win-a", { x: 100, y: 50, width: 400, height: 300 });
        harness.tracker.setFocusFollowsCursor(true);
        assert.deepEqual(harness.wantedLog, [true]);
        assert.equal(harness.tracker.grabBegin(win, 1), true);
        assert.deepEqual(harness.wantedLog, [true, false]);
        const wakesAtBegin = harness.wakes;
        harness.tracker.filterEvent(makeEvent(CLUTTER_EVENT_TYPE_MOTION), windowActorChain(win));
        assert.equal(harness.wakes, wakesAtBegin);
        harness.tracker.grabEnd(win, releaseEvent());
        assert.deepEqual(harness.wantedLog, [true, false, true]);
        assert.equal(harness.tracker.pendingIngress()?.row.phase, "released");
    });

    it("missing current-event accessors never throw and never invent proof", () => {
        const harness = makeHarness();
        const win = beginBound(harness);
        // Intentionally incomplete double: key-symbol accessor absent
        // must read as unreadable, never as Escape (nor as completion).
        const bareKey = { type: () => CLUTTER_EVENT_TYPE_KEY_PRESS } as unknown as NativeClutterEventLike;
        harness.tracker.grabEnd(win, bareKey);
        assert.equal(harness.tracker.pendingIngress()?.row.phase, "cancelled");

        const harnessB = makeHarness();
        const winB = beginBound(harnessB);
        // Intentionally incomplete double: no get_button, so the
        // release cannot be attributed to a release button.
        const bareRelease = { type: () => CLUTTER_EVENT_TYPE_BUTTON_RELEASE } as unknown as NativeClutterEventLike;
        harnessB.tracker.grabEnd(winB, bareRelease);
        assert.equal(harnessB.tracker.pendingIngress()?.row.phase, "cancelled");
    });

    it("an unreadable frame tracks suppression but emits no ingress rows", () => {
        const harness = makeHarness();
        const win = addWindow(harness, "win-a", null);
        assert.equal(harness.tracker.grabBegin(win, 1), true);
        assert.equal(harness.tracker.isGrabActive(), true);
        assert.equal(harness.tracker.pendingIngress(), null);
        harness.tracker.noteWindowMoved(win);
        assert.equal(harness.tracker.grabEnd(win, null), false);
        assert.equal(harness.tracker.pendingIngress(), null);
        assert.equal(harness.tracker.isGrabActive(), false);
    });

    it("an unbound window grab produces no rows and suppresses FFC plus capture facts", () => {
        const harness = makeHarness();
        const foreign = new FakeWindow({ x: 0, y: 0, width: 100, height: 100 });
        const bound = addWindow(harness, "win-a", { x: 0, y: 0, width: 100, height: 100 });
        harness.tracker.setFocusFollowsCursor(true);
        assert.equal(harness.tracker.grabBegin(foreign, 1), true);
        assert.equal(harness.tracker.pendingIngress(), null);

        harness.tracker.filterEvent(makeEvent(CLUTTER_EVENT_TYPE_MOTION), windowActorChain(bound));
        assert.equal(harness.wakes, 0);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "" });
        assert.equal(harness.pickCalls, 0);

        assert.equal(harness.tracker.grabEnd(foreign, null), false);
        assert.equal(harness.tracker.pendingIngress(), null);
    });

    it("a throwing pointer sampler yields a null terminal cursor, still released under proof", () => {
        const harness = makeHarness();
        const win = beginBound(harness);
        harness.pointerThrows = true;
        harness.tracker.grabEnd(win, releaseEvent());
        const terminal = harness.tracker.pendingIngress();
        assert.equal(terminal?.row.phase, "released");
        assert.equal(terminal?.row.cursor, null);
    });

    it("position changes for a different window are ignored", () => {
        const harness = makeHarness();
        beginBound(harness);
        const other = addWindow(harness, "win-b", { x: 0, y: 0, width: 200, height: 200 });
        const startedSeq = harness.tracker.pendingIngress()?.seq;
        harness.tracker.noteWindowMoved(other);
        assert.equal(harness.tracker.pendingIngress()?.seq, startedSeq);
        assert.equal(harness.tracker.pendingIngress()?.row.phase, "started");
    });

    it("gesture ids stay monotonic across reset (core replay watermark)", () => {
        const harness = makeHarness();
        const win = beginBound(harness);
        assert.equal(harness.tracker.pendingIngress()?.row.id, "1");
        harness.tracker.grabEnd(win, null);
        ack(harness);
        harness.tracker.reset();
        harness.tracker.grabBegin(win, 1);
        assert.equal(harness.tracker.pendingIngress()?.row.id, "2");
    });

    it("reset discards a queued terminal instead of replaying it in the next generation", () => {
        const harness = makeHarness();
        const win = beginBound(harness);
        harness.tracker.grabEnd(win, releaseEvent());
        assert.equal(harness.tracker.pendingIngress()?.row.phase, "released");
        harness.tracker.reset();
        assert.equal(harness.tracker.pendingIngress(), null);
        assert.equal(harness.tracker.isGrabActive(), false);
        assert.equal(harness.tracker.pendingOverflow, false);
    });

    it("reset retains an in-flight native grab as barrier only: no rows, no stale terminal", () => {
        const harness = makeHarness();
        const win = beginBound(harness);
        assert.equal(harness.tracker.pendingIngress()?.row.phase, "started");
        harness.tracker.reset();
        // Barrier held, inbox empty: captures ride gesture:true
        // with no ingress row for the stale grab.
        assert.equal(harness.tracker.isGrabActive(), true);
        assert.equal(harness.tracker.pendingIngress(), null);
        // A fresh grab cannot begin over the native grab still held.
        assert.equal(harness.tracker.grabBegin(win, 1), false);
        // Movement evidence produces no updated row.
        harness.tracker.noteWindowMoved(win);
        assert.equal(harness.tracker.pendingIngress(), null);
        // Ending the stale grab produces no released drop intent;
        // it only clears the barrier.
        assert.equal(harness.tracker.grabEnd(win, releaseEvent()), false);
        assert.equal(harness.tracker.isGrabActive(), false);
        assert.equal(harness.tracker.pendingIngress(), null);
        // The next genuine grab tracks and terminates normally,
        // with the monotonic id sequence intact.
        assert.equal(harness.tracker.grabBegin(win, 1), true);
        assert.equal(harness.tracker.pendingIngress()?.row.id, "2");
        harness.tracker.grabEnd(win, releaseEvent());
        assert.equal(harness.tracker.pendingIngress()?.row.phase, "released");
    });
});

describe("pending ownership", () => {
    it("preserves an unacknowledged terminal across a second rapid grab, in order", () => {
        const harness = makeHarness();
        const winA = addWindow(harness, "win-a", { x: 100, y: 50, width: 400, height: 300 });
        harness.pointer = [110, 60];
        assert.equal(harness.tracker.grabBegin(winA, 1), true);
        harness.pointer = [200, 150];
        harness.tracker.grabEnd(winA, releaseEvent());
        const first = harness.tracker.pendingIngress();
        assert.ok(first !== null);
        assert.equal(first.row.phase, "released");
        assert.equal(first.row.win, "win-a");
        const firstSeq = first.seq;

        // Second grab starts and moves while the first terminal is
        // still unacknowledged: its rows queue behind, never overwrite.
        const winB = addWindow(harness, "win-b", { x: 300, y: 200, width: 200, height: 150 });
        harness.pointer = [310, 210];
        assert.equal(harness.tracker.grabBegin(winB, 1), true);
        assert.equal(harness.tracker.pendingIngress(), first);
        harness.pointer = [350, 250];
        harness.tracker.noteWindowMoved(winB);
        assert.equal(harness.tracker.pendingIngress(), first);

        // Acking the older exact handle exposes the newer active
        // sample intact (not discarded, not overwritten).
        assert.equal(harness.tracker.acknowledgePending(first), true);
        const activeSample = harness.tracker.pendingIngress();
        assert.ok(activeSample !== null);
        assert.equal(activeSample.row.phase, "updated");
        assert.equal(activeSample.row.win, "win-b");
        assert.deepEqual(activeSample.row.start, [300, 200, 200, 150]);
        assert.deepEqual(activeSample.row.startCursor, [310, 210]);
        assert.deepEqual(activeSample.row.cursor, [350, 250]);
        assert.ok(activeSample.seq > firstSeq);

        // The second terminal replaces its active sample in place;
        // both terminals were preserved in order until acked.
        harness.pointer = [390, 290];
        harness.tracker.grabEnd(winB, releaseEvent());
        const second = harness.tracker.pendingIngress();
        assert.ok(second !== null);
        assert.notEqual(second, first);
        assert.equal(second.row.phase, "released");
        assert.equal(second.row.win, "win-b");
        assert.deepEqual(second.row.start, [300, 200, 200, 150]);
        assert.deepEqual(second.row.startCursor, [310, 210]);
        assert.deepEqual(second.row.cursor, [390, 290]);
        ack(harness);
        assert.equal(harness.tracker.pendingIngress(), null);
        assert.equal(harness.tracker.pendingOverflow, false);
    });

    it("fails closed on pending overflow without disturbing queued terminals, then recovers on drain", () => {
        const harness = makeHarness();
        const win = addWindow(harness, "win-a", { x: 100, y: 50, width: 400, height: 300 });
        for (let grab = 0; grab < MAX_PENDING_INGRESS; grab += 1) {
            assert.equal(harness.tracker.grabBegin(win, 1), true);
            harness.tracker.grabEnd(win, releaseEvent());
        }
        const head = harness.tracker.pendingIngress();
        assert.ok(head !== null);
        assert.equal(head.row.id, "1");
        assert.equal(harness.tracker.pendingOverflow, false);

        // One more whole grab past the bound: its rows drop, queue intact.
        assert.equal(harness.tracker.grabBegin(win, 1), true);
        harness.tracker.grabEnd(win, releaseEvent());
        assert.equal(harness.tracker.pendingOverflow, true);
        assert.equal(harness.tracker.pendingIngress(), head);

        const ids: string[] = [];
        let entry = harness.tracker.pendingIngress();
        while (entry !== null) {
            ids.push(entry.row.id);
            assert.equal(harness.tracker.acknowledgePending(entry), true);
            entry = harness.tracker.pendingIngress();
        }
        assert.deepEqual(
            ids,
            Array.from({ length: MAX_PENDING_INGRESS }, (_unused, index) => String(index + 1))
        );
        assert.equal(harness.tracker.pendingOverflow, false);

        // Ownership recovers after the drain.
        assert.equal(harness.tracker.grabBegin(win, 1), true);
        harness.tracker.grabEnd(win, releaseEvent());
        assert.equal(harness.tracker.pendingIngress()?.row.phase, "released");
    });
});

describe("focus-follows-cursor crossings", () => {
    it("owns no hook, never picks, and reports no facts while disabled", () => {
        const harness = makeHarness();
        const win = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        harness.tracker.filterEvent(makeEvent(CLUTTER_EVENT_TYPE_MOTION), windowActorChain(win));
        assert.equal(harness.wakes, 0);
        assert.deepEqual(harness.wantedLog, []);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "" });
        assert.equal(harness.pickCalls, 0);
    });

    it("wakes only on crossings (no pick on the motion path) and capture facts are always fresh", () => {
        const harness = makeHarness();
        const winA = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        const winB = addWindow(harness, "win-b", { x: 200, y: 0, width: 200, height: 200 });
        harness.tracker.setFocusFollowsCursor(true);
        assert.deepEqual(harness.wantedLog, [true]);

        harness.tracker.filterEvent(makeEvent(CLUTTER_EVENT_TYPE_MOTION), windowActorChain(winA));
        assert.equal(harness.wakes, 1);
        harness.tracker.filterEvent(makeEvent(CLUTTER_EVENT_TYPE_MOTION), windowActorChain(winA));
        assert.equal(harness.wakes, 1);

        // Synthetic motion never crosses.
        harness.tracker.filterEvent(
            makeEvent(CLUTTER_EVENT_TYPE_MOTION, { flags: CLUTTER_EVENT_FLAG_SYNTHETIC }),
            windowActorChain(winB)
        );
        assert.equal(harness.wakes, 1);

        harness.tracker.filterEvent(makeEvent(CLUTTER_EVENT_TYPE_MOTION), windowActorChain(winB));
        assert.equal(harness.wakes, 2);

        // Leaving all windows wakes once.
        const panel = new FakeActor(null);
        harness.tracker.filterEvent(makeEvent(CLUTTER_EVENT_TYPE_MOTION), panel);
        assert.equal(harness.wakes, 3);
        harness.tracker.filterEvent(makeEvent(CLUTTER_EVENT_TYPE_MOTION), panel);
        assert.equal(harness.wakes, 3);

        // No pick ran on the high-rate motion path.
        assert.equal(harness.pickCalls, 0);

        // Capture-time facts: fresh pointer + fresh pick, both
        // deliberately different from the last cached motion.
        harness.pointer = [250, 10];
        harness.pickActor = windowActorChain(winB);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [250, 10], cursorHit: "win-b" });
        assert.equal(harness.pickCalls, 1);

        harness.pointer = [5, 5];
        harness.pickActor = windowActorChain(winA);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [5, 5], cursorHit: "win-a" });
        assert.equal(harness.pickCalls, 2);

        // Unreadable pointer: no guessed point, no pick.
        harness.pointer = null;
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "" });
        assert.equal(harness.pickCalls, 2);
    });

    it("fullscreen suspension disarms, suppresses facts without picking, then re-arms honestly", () => {
        const harness = makeHarness();
        const win = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        harness.tracker.setFocusFollowsCursor(true);
        harness.tracker.filterEvent(makeEvent(CLUTTER_EVENT_TYPE_MOTION), windowActorChain(win));
        assert.equal(harness.wakes, 1);

        harness.tracker.setFullscreenSuspended(true);
        assert.deepEqual(harness.wantedLog, [true, false]);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "" });
        assert.equal(harness.pickCalls, 0);
        harness.tracker.filterEvent(makeEvent(CLUTTER_EVENT_TYPE_MOTION), windowActorChain(win));
        assert.equal(harness.wakes, 1);

        harness.tracker.setFullscreenSuspended(false);
        assert.deepEqual(harness.wantedLog, [true, false, true]);
        harness.tracker.filterEvent(makeEvent(CLUTTER_EVENT_TYPE_MOTION), windowActorChain(win));
        assert.equal(harness.wakes, 2);
    });

    it("turning FFC off disarms the hook and suppresses facts", () => {
        const harness = makeHarness();
        const win = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        harness.tracker.setFocusFollowsCursor(true);
        harness.tracker.filterEvent(makeEvent(CLUTTER_EVENT_TYPE_MOTION), windowActorChain(win));
        assert.equal(harness.wakes, 1);
        harness.tracker.setFocusFollowsCursor(false);
        assert.deepEqual(harness.wantedLog, [true, false]);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "" });
        assert.equal(harness.pickCalls, 0);
    });
});

describe("liveness", () => {
    it("dispose disarms, clears pending, suppresses facts and ignores later calls", () => {
        const harness = makeHarness();
        const win = addWindow(harness, "win-a", { x: 100, y: 50, width: 400, height: 300 });
        harness.tracker.setFocusFollowsCursor(true);
        assert.equal(harness.tracker.grabBegin(win, 1), true);
        assert.ok(harness.tracker.pendingIngress() !== null);
        // Grab begin already disarmed the FFC filter.
        assert.deepEqual(harness.wantedLog, [true, false]);

        harness.tracker.dispose();
        assert.equal(harness.tracker.disposed, true);
        assert.equal(harness.tracker.pendingIngress(), null);
        assert.equal(harness.tracker.isGrabActive(), false);
        assert.deepEqual(harness.wantedLog, [true, false]);
        assert.equal(harness.tracker.filterEvent(makeEvent(CLUTTER_EVENT_TYPE_MOTION), null), 0);
        assert.equal(harness.tracker.grabBegin(win, 1), false);
        assert.equal(harness.tracker.grabEnd(win, null), false);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "" });
        assert.equal(harness.pickCalls, 0);
        harness.tracker.dispose();
    });
});
