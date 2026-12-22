// Offline behaviour of the structural GNOME input tracker against
// fakes mirroring the real GJS callback shapes: ClutterEvent
// methods (type/get_key_symbol/get_button/get_flags), Meta.Window
// get_frame_rect() objects, actor parent chains ending at a
// MetaWindowActor answering get_meta_window(), a synchronous host
// tracking subscription driven by onTrackingWanted, a manual
// one-check coalescing scheduler, and a counting stage pick
// port. Event-type/keysum literals are the values from
// clutter-enums.h / clutter-keysyms.h (48 and 51 identical).
import { describe, it } from "node:test";
import assert from "node:assert/strict";

import {
    CLUTTER_EVENT_TYPE_BUTTON_PRESS,
    CLUTTER_EVENT_TYPE_BUTTON_RELEASE,
    CLUTTER_EVENT_TYPE_KEY_PRESS,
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
    // Scheduler absent: every note fails closed, never schedules.
    readonly noScheduler?: boolean;
    // Scheduler present but refusing (returns null).
    readonly schedulerRefuses?: boolean;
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
    // Coalesced-check scheduler state: arms counted, at most one
    // outstanding check, cancels counted.
    scheduleCalls: number;
    outstandingCheck: (() => void) | null;
    cancelCalls: number;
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
        pointerThrows: false,
        scheduleCalls: 0,
        outstandingCheck: null as (() => void) | null,
        cancelCalls: 0
    };
    // Manual one-check scheduler fake: mirrors the host laters
    // port contract (one outstanding check, idempotent cancel,
    // run exactly once by the test). Runs the check only when
    // the test fires it - the modelled before-redraw pass.
    const scheduleCursorCheck = (check: () => void): (() => void) | null => {
        state.scheduleCalls += 1;
        if (options.schedulerRefuses === true) {
            return null;
        }
        assert.equal(state.outstandingCheck, null, "tracker armed a second outstanding check");
        state.outstandingCheck = check;
        let cancelled = false;
        return (): void => {
            if (cancelled) {
                return;
            }
            cancelled = true;
            state.cancelCalls += 1;
            if (state.outstandingCheck === check) {
                state.outstandingCheck = null;
            }
        };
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
        ...(options.noScheduler === true ? {} : { scheduleCursorCheck }),
        onWake(): void {
            state.wakes += 1;
            const pending = tracker.pendingIngress();
            if (pending !== null) {
                pendingLog.push(pending);
            }
        },
        onTrackingWanted(wanted: boolean): void {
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
        },
        get scheduleCalls(): number {
            return state.scheduleCalls;
        },
        set scheduleCalls(value: number) {
            state.scheduleCalls = value;
        },
        get outstandingCheck(): (() => void) | null {
            return state.outstandingCheck;
        },
        set outstandingCheck(value: (() => void) | null) {
            state.outstandingCheck = value;
        },
        get cancelCalls(): number {
            return state.cancelCalls;
        },
        set cancelCalls(value: number) {
            state.cancelCalls = value;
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

function send(_harness: Harness, _event: NativeClutterEventLike): void {
    // Events during a grab are never fed to the tracker any
    // more: grab-end classification reads only the currently
    // dispatched event. Kept as the call-site sink for those
    // historical mid-grab deliveries.
}

function releaseEvent(button = 1): NativeClutterEventLike {
    return makeEvent(CLUTTER_EVENT_TYPE_BUTTON_RELEASE, { button });
}

// Run the one outstanding coalesced check (the modelled
// before-redraw pass). Exactly one must be armed.
function runCheck(harness: Harness): void {
    const check = harness.outstandingCheck;
    assert.ok(check !== null, "expected one outstanding cursor check");
    harness.outstandingCheck = null;
    check();
}

// Note a pointer invalidation at the harness pointer and run
// the resulting coalesced check, if one armed.
function noteAndRun(harness: Harness): void {
    harness.tracker.notePointerInvalidated();
    if (harness.outstandingCheck !== null) {
        runCheck(harness);
    }
}

function beginBound(harness: Harness, grabOp = 1): FakeWindow {
    const win = addWindow(harness, "win-a", { x: 100, y: 50, width: 400, height: 300 });
    assert.equal(harness.tracker.grabBegin(win, grabOp), true);
    return win;
}

describe("Clutter constants match the header values", () => {
    it("pins event types and keysyms", () => {
        assert.equal(CLUTTER_EVENT_TYPE_KEY_PRESS, 1);
        assert.equal(CLUTTER_EVENT_TYPE_BUTTON_PRESS, 6);
        assert.equal(CLUTTER_EVENT_TYPE_BUTTON_RELEASE, 7);
        assert.equal(CLUTTER_EVENT_TYPE_TOUCH_END, 11);
        assert.equal(CLUTTER_EVENT_TYPE_TOUCH_CANCEL, 12);
        assert.equal(CLUTTER_KEY_ESCAPE, 0xff1b);
        assert.equal(CLUTTER_KEY_RETURN, 0xff0d);
        assert.equal(CLUTTER_KEY_KP_ENTER, 0xff8d);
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
        harnessB.tracker.grabEnd(winB, makeEvent(3));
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
        send(harness, makeEvent(3));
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

    it("FFC tracking disarms for the whole grab and re-arms after, with no drag filter", () => {
        const harness = makeHarness();
        const win = addWindow(harness, "win-a", { x: 100, y: 50, width: 400, height: 300 });
        harness.tracker.setFocusFollowsCursor(true);
        assert.deepEqual(harness.wantedLog, [true]);
        assert.equal(harness.tracker.grabBegin(win, 1), true);
        assert.deepEqual(harness.wantedLog, [true, false]);
        const wakesAtBegin = harness.wakes;
        // Notes during the grab are suppressed entirely.
        harness.pointer = [500, 500];
        harness.tracker.notePointerInvalidated();
        assert.equal(harness.wakes, wakesAtBegin);
        assert.equal(harness.scheduleCalls, 0);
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

        harness.pointer = [500, 500];
        harness.pickActor = windowActorChain(bound);
        harness.tracker.notePointerInvalidated();
        assert.equal(harness.wakes, 0);
        assert.equal(harness.scheduleCalls, 0);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "", witness: null });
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
    it("owns no subscription, never picks, and reports no facts while disabled", () => {
        const harness = makeHarness();
        const win = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        harness.pickActor = windowActorChain(win);
        harness.pointer = [500, 500];
        harness.tracker.notePointerInvalidated();
        assert.equal(harness.wakes, 0);
        assert.equal(harness.scheduleCalls, 0);
        assert.deepEqual(harness.wantedLog, []);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "", witness: null });
        assert.equal(harness.pickCalls, 0);
    });

    it("wakes only on witnessed crossings; notes never pick or wake", () => {
        const harness = makeHarness();
        const winA = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        const winB = addWindow(harness, "win-b", { x: 200, y: 0, width: 200, height: 200 });
        // Baseline samples [10, 20] at arm.
        harness.tracker.setFocusFollowsCursor(true);
        assert.deepEqual(harness.wantedLog, [true]);

        // Entry onto win-a: note arms one check; no pick, no wake yet.
        harness.pointer = [50, 50];
        harness.pickActor = windowActorChain(winA);
        harness.tracker.notePointerInvalidated();
        assert.equal(harness.pickCalls, 0);
        assert.equal(harness.wakes, 0);
        assert.equal(harness.scheduleCalls, 1);
        runCheck(harness);
        assert.equal(harness.pickCalls, 1);
        assert.equal(harness.wakes, 1);

        // Same-window motion re-witnesses silently (check ran,
        // no second wake).
        harness.pointer = [60, 60];
        noteAndRun(harness);
        assert.equal(harness.pickCalls, 2);
        assert.equal(harness.wakes, 1);

        // Repeated same-window motion: still silent.
        harness.pointer = [70, 60];
        noteAndRun(harness);
        assert.equal(harness.pickCalls, 3);
        assert.equal(harness.wakes, 1);

        // Crossing to win-b wakes.
        harness.pointer = [250, 50];
        harness.pickActor = windowActorChain(winB);
        noteAndRun(harness);
        assert.equal(harness.pickCalls, 4);
        assert.equal(harness.wakes, 2);

        // Leaving all windows wakes once (departure).
        const panel = new FakeActor(null);
        harness.pointer = [900, 900];
        harness.pickActor = panel;
        noteAndRun(harness);
        assert.equal(harness.wakes, 3);
        // Staying away stays silent.
        harness.pointer = [950, 900];
        noteAndRun(harness);
        assert.equal(harness.wakes, 3);

        // Capture-time facts: fresh pointer + fresh pick, gated
        // by the witness. No witness for win-a here (pointer is
        // away from all windows): departure publishes empty.
        harness.pointer = [950, 900];
        harness.pickActor = panel;
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [950, 900], cursorHit: "", witness: null });

        // Unreadable pointer: no guessed point, no pick.
        const picksBefore = harness.pickCalls;
        harness.pointer = null;
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "", witness: null });
        assert.equal(harness.pickCalls, picksBefore);
    });

    it("a stationary pointer never authorises a hit, however often repicked", () => {
        const harness = makeHarness();
        const winA = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        const winB = addWindow(harness, "win-b", { x: 200, y: 0, width: 200, height: 200 });
        // Arm at [10, 20], over win-a.
        harness.tracker.setFocusFollowsCursor(true);

        // Stationary notes enqueue one coalesced check; at redraw
        // the sample still equals the prior point, so the check
        // picks nothing and wakes nothing - even with a pick staged.
        harness.pickActor = windowActorChain(winA);
        harness.tracker.notePointerInvalidated();
        harness.tracker.notePointerInvalidated();
        assert.equal(harness.scheduleCalls, 1);
        runCheck(harness);
        assert.equal(harness.pickCalls, 0);
        assert.equal(harness.wakes, 0);

        // A capture right now publishes the point but spends no
        // pick: with no live witness there is nothing to prove.
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [10, 20], cursorHit: "", witness: null });
        assert.equal(harness.pickCalls, 0);

        // Relayout slides win-b under the stationary pointer:
        // still no witness, still no pick, still no hit.
        harness.pickActor = windowActorChain(winB);
        harness.tracker.notePointerInvalidated();
        runCheck(harness);
        assert.equal(harness.pickCalls, 0);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [10, 20], cursorHit: "", witness: null });
        assert.equal(harness.pickCalls, 0);
        assert.equal(harness.wakes, 0);
    });

    it("a witnessed crossing publishes only its token, only until consumed", () => {
        const harness = makeHarness();
        const winA = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        const winB = addWindow(harness, "win-b", { x: 200, y: 0, width: 200, height: 200 });
        // Arm at [10, 20].
        harness.tracker.setFocusFollowsCursor(true);

        // Move onto win-b and run the check: witness = win-b.
        harness.pointer = [250, 50];
        harness.pickActor = windowActorChain(winB);
        noteAndRun(harness);
        assert.equal(harness.wakes, 1);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [250, 50], cursorHit: "win-b", witness: { token: "win-b" } });

        // Stationary capture again (unrelated capture, no
        // motion): the witness still authorises - retry of an
        // unincorporated capture stays possible until the host
        // consumes on ready.
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [250, 50], cursorHit: "win-b", witness: { token: "win-b" } });

        // Consume the exact handle (ready capture incorporated
        // the facts): the same stationary capture now publishes
        // no hit, and a stationary redraw check picks nothing.
        const witnessed = harness.tracker.captureCursorFacts();
        assert.equal(harness.tracker.consumeCursorWitness(witnessed.witness), true);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [250, 50], cursorHit: "", witness: null });
        const picksBeforeStationary = harness.pickCalls;
        harness.tracker.notePointerInvalidated();
        runCheck(harness);
        assert.equal(harness.pickCalls, picksBeforeStationary, "stationary check after consume picks nothing");

        // Continued motion on the same token mints NO new
        // authority after consume: no wake, and a capture here
        // (e.g. an unrelated keyboard-focus capture) publishes
        // no hit - hover authority is spent until a real change.
        harness.pointer = [260, 50];
        harness.pickActor = windowActorChain(winB);
        noteAndRun(harness);
        assert.equal(harness.wakes, 1);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [260, 50], cursorHit: "", witness: null });

        // A real crossing mints again: win-b -> win-a wakes and
        // the fresh capture pick proves the new witness token.
        harness.pointer = [60, 50];
        harness.pickActor = windowActorChain(winA);
        noteAndRun(harness);
        assert.equal(harness.wakes, 2);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [60, 50], cursorHit: "win-a", witness: { token: "win-a" } });

        // A fresh pick proving a DIFFERENT token than witnessed
        // publishes no hit (never the witnessed token verbatim).
        harness.pickActor = windowActorChain(winB);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [60, 50], cursorHit: "", witness: null });

        // The pointer may move within the window before capture:
        // the fresh pick still proves the token, so the hit
        // publishes at the moved point with the pending witness.
        harness.pointer = [70, 60];
        harness.pickActor = windowActorChain(winA);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [70, 60], cursorHit: "win-a", witness: { token: "win-a" } });
    });

    it("motion within the window between redraw and capture still publishes the crossing hit", () => {
        const harness = makeHarness();
        const winA = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        harness.tracker.setFocusFollowsCursor(true);

        // Enter win-a: the redraw check witnesses and wakes.
        harness.pointer = [50, 50];
        harness.pickActor = windowActorChain(winA);
        noteAndRun(harness);
        assert.equal(harness.wakes, 1);

        // Before the woken capture samples facts, the pointer
        // moves within win-a and stops. The follow-up check
        // keeps the pending witness (same object, no wake).
        harness.pointer = [90, 80];
        noteAndRun(harness);
        assert.equal(harness.wakes, 1);

        // No further events: the capture must still hit win-a.
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [90, 80], cursorHit: "win-a", witness: { token: "win-a" } });
    });

    it("a high-rate burst coalesces into one check at the latest point", () => {
        const harness = makeHarness();
        const winA = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        const winB = addWindow(harness, "win-b", { x: 200, y: 0, width: 200, height: 200 });
        harness.tracker.setFocusFollowsCursor(true);

        // 50 notes over win-b territory without a redraw pass:
        // one schedule, zero picks, zero wakes.
        harness.pickActor = windowActorChain(winB);
        for (let i = 0; i < 50; i += 1) {
            harness.pointer = [210 + i, 50];
            harness.tracker.notePointerInvalidated();
        }
        assert.equal(harness.scheduleCalls, 1);
        assert.equal(harness.pickCalls, 0);
        assert.equal(harness.wakes, 0);

        // The pointer ends over win-a: the single check samples
        // the LATEST point and picks there.
        harness.pointer = [60, 50];
        harness.pickActor = windowActorChain(winA);
        runCheck(harness);
        assert.equal(harness.pickCalls, 1);
        assert.equal(harness.wakes, 1);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [60, 50], cursorHit: "win-a", witness: { token: "win-a" } });
    });

    it("disarming, suspension, and destroy each clear the witness and cancel the check", () => {
        const harness = makeHarness();
        const winA = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        harness.tracker.setFocusFollowsCursor(true);
        harness.pointer = [50, 50];
        harness.pickActor = windowActorChain(winA);
        noteAndRun(harness);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [50, 50], cursorHit: "win-a", witness: { token: "win-a" } });

        // Arm a fresh check, then disarm: the check is cancelled
        // and the witness cleared.
        harness.pointer = [60, 50];
        harness.tracker.notePointerInvalidated();
        assert.ok(harness.outstandingCheck !== null);
        harness.tracker.setFocusFollowsCursor(false);
        assert.deepEqual(harness.wantedLog, [true, false]);
        assert.equal(harness.outstandingCheck, null);
        assert.ok(harness.cancelCalls >= 1);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "", witness: null });

        // Re-arm baselines at the current point: stationary here
        // authorises nothing.
        harness.tracker.setFocusFollowsCursor(true);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [60, 50], cursorHit: "", witness: null });

        // Witness again, then destroy (dispose) cancels.
        harness.pointer = [70, 50];
        noteAndRun(harness);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [70, 50], cursorHit: "win-a", witness: { token: "win-a" } });
        harness.pointer = [80, 50];
        harness.tracker.notePointerInvalidated();
        assert.ok(harness.outstandingCheck !== null);
        harness.tracker.dispose();
        assert.equal(harness.outstandingCheck, null);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "", witness: null });
        harness.tracker.notePointerInvalidated();
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "", witness: null });
    });

    it("an unavailable or refusing scheduler fails closed without polling", () => {
        for (const options of [{ noScheduler: true }, { schedulerRefuses: true }]) {
            const harness = makeHarness(options);
            const winA = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
            harness.tracker.setFocusFollowsCursor(true);
            harness.pointer = [50, 50];
            harness.pickActor = windowActorChain(winA);
            harness.tracker.notePointerInvalidated();
            assert.equal(harness.pickCalls, 0);
            assert.equal(harness.wakes, 0);
            assert.equal(harness.outstandingCheck, null);
            // No witness: even a fresh capture pick proves no hit.
            assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [50, 50], cursorHit: "", witness: null });
        }
    });

    it("fullscreen suspension disarms, suppresses facts without picking, then re-arms honestly", () => {
        const harness = makeHarness();
        const win = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        harness.tracker.setFocusFollowsCursor(true);
        harness.pointer = [50, 50];
        harness.pickActor = windowActorChain(win);
        noteAndRun(harness);
        assert.equal(harness.wakes, 1);

        harness.tracker.setFullscreenSuspended(true);
        assert.deepEqual(harness.wantedLog, [true, false]);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "", witness: null });
        const picksAtSuspend = harness.pickCalls;
        harness.pointer = [60, 50];
        harness.tracker.notePointerInvalidated();
        assert.equal(harness.wakes, 1);
        assert.equal(harness.pickCalls, picksAtSuspend);

        // Suspension cleared the witness; re-arm re-baselines.
        harness.tracker.setFullscreenSuspended(false);
        assert.deepEqual(harness.wantedLog, [true, false, true]);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [60, 50], cursorHit: "", witness: null });
        // Honest motion after re-arm re-witnesses.
        harness.pointer = [70, 50];
        noteAndRun(harness);
        assert.equal(harness.wakes, 2);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [70, 50], cursorHit: "win-a", witness: { token: "win-a" } });
    });

    it("turning FFC off disarms the subscription and suppresses facts", () => {
        const harness = makeHarness();
        const win = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        harness.tracker.setFocusFollowsCursor(true);
        harness.pointer = [50, 50];
        harness.pickActor = windowActorChain(win);
        noteAndRun(harness);
        assert.equal(harness.wakes, 1);
        harness.tracker.setFocusFollowsCursor(false);
        assert.deepEqual(harness.wantedLog, [true, false]);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "", witness: null });
        const picks = harness.pickCalls;
        harness.pointer = [60, 50];
        harness.tracker.notePointerInvalidated();
        assert.equal(harness.wakes, 1);
        assert.equal(harness.pickCalls, picks);
    });

    it("a grab clears the witness and re-baselines at release", () => {
        const harness = makeHarness();
        const winA = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        harness.tracker.setFocusFollowsCursor(true);
        harness.pointer = [50, 50];
        harness.pickActor = windowActorChain(winA);
        noteAndRun(harness);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [50, 50], cursorHit: "win-a", witness: { token: "win-a" } });

        // Grab begin (pointer still over win-a) clears it all.
        assert.equal(harness.tracker.grabBegin(winA, 1), true);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "", witness: null });
        harness.tracker.grabEnd(winA, releaseEvent());
        ack(harness);

        // Released at [50, 50]: that point is the new baseline,
        // so stationary there authorises nothing...
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [50, 50], cursorHit: "", witness: null });
        // ...until honest motion re-witnesses.
        harness.pointer = [60, 50];
        noteAndRun(harness);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [60, 50], cursorHit: "win-a", witness: { token: "win-a" } });
    });

    it("ack of an in-flight capture consumes only its exact witness, never a newer one or a pending check", () => {
        const harness = makeHarness();
        const winA = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        const winB = addWindow(harness, "win-b", { x: 200, y: 0, width: 200, height: 200 });
        harness.tracker.setFocusFollowsCursor(true);

        // Crossing A witnessed; its capture is in flight (facts
        // sampled, not yet acked ready).
        harness.pointer = [50, 50];
        harness.pickActor = windowActorChain(winA);
        noteAndRun(harness);
        const factsA = harness.tracker.captureCursorFacts();
        assert.equal(factsA.cursorHit, "win-a");
        const witnessA = factsA.witness;
        assert.ok(witnessA !== null);

        // A newer crossing B lands, and a further check is queued.
        harness.pointer = [250, 50];
        harness.pickActor = windowActorChain(winB);
        noteAndRun(harness);
        harness.pointer = [260, 50];
        harness.tracker.notePointerInvalidated();
        assert.ok(harness.outstandingCheck !== null);

        // The stale ack for A must not erase B or cancel the
        // queued check.
        assert.equal(harness.tracker.consumeCursorWitness(witnessA), false);
        assert.equal(harness.tracker.consumeCursorWitness(null), false);
        assert.ok(harness.outstandingCheck !== null, "pending check survives a stale ack");
        harness.pointer = [250, 50];
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [250, 50], cursorHit: "win-b", witness: { token: "win-b" } });

        // The queued check still runs: same-token motion keeps
        // the pending B witness object intact, so its capture
        // can still consume it exactly.
        harness.pointer = [260, 50];
        runCheck(harness);
        const factsB = harness.tracker.captureCursorFacts();
        assert.equal(factsB.cursorHit, "win-b");
        assert.deepEqual(factsB.witness, { token: "win-b" });
        assert.equal(harness.tracker.consumeCursorWitness(factsB.witness), true);
        assert.equal(harness.tracker.captureCursorFacts().cursorHit, "");
    });

    it("a coalesced burst returning to the prior point by redraw witnesses nothing", () => {
        const harness = makeHarness();
        const winA = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        harness.tracker.setFocusFollowsCursor(true);
        harness.pickActor = windowActorChain(winA);

        harness.pointer = [50, 50];
        harness.tracker.notePointerInvalidated();
        harness.pointer = [60, 50];
        harness.tracker.notePointerInvalidated();
        harness.pointer = [10, 20];
        harness.tracker.notePointerInvalidated();
        assert.equal(harness.scheduleCalls, 1);
        runCheck(harness);
        assert.equal(harness.pickCalls, 0);
        assert.equal(harness.wakes, 0);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [10, 20], cursorHit: "", witness: null });

        // Motion counts from the last sampled point: leaving it
        // again witnesses honestly.
        harness.pointer = [50, 50];
        noteAndRun(harness);
        assert.equal(harness.wakes, 1);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [50, 50], cursorHit: "win-a", witness: { token: "win-a" } });
    });

    it("sequence: consumed hover, same-window motion, keyboard capture, then leave and re-enter", () => {
        const harness = makeHarness();
        const winA = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        const panel = new FakeActor(null);
        harness.tracker.setFocusFollowsCursor(true);

        // Hover enters win-a; capture corroborates and the host
        // consumes on ready. Authority spent.
        harness.pointer = [50, 50];
        harness.pickActor = windowActorChain(winA);
        noteAndRun(harness);
        assert.equal(harness.wakes, 1);
        const facts = harness.tracker.captureCursorFacts();
        assert.equal(facts.cursorHit, "win-a");
        assert.equal(harness.tracker.consumeCursorWitness(facts.witness), true);

        // Motion within win-a mints nothing and wakes nothing.
        harness.pointer = [80, 60];
        noteAndRun(harness);
        assert.equal(harness.wakes, 1);

        // Keyboard focus moves to win-b; the unrelated capture
        // samples the pointer still over win-a (pick proves
        // win-a) but publishes no hit, so win-b stays focused
        // (no hover steal from same-window motion).
        harness.pointer = [80, 60];
        harness.pickActor = windowActorChain(winA);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [80, 60], cursorHit: "", witness: null });

        // Leave all windows, then re-enter win-a: a real token
        // change mints fresh authority and wakes; win-a focuses.
        harness.pointer = [900, 900];
        harness.pickActor = panel;
        noteAndRun(harness);
        assert.equal(harness.wakes, 2);
        harness.pointer = [60, 50];
        harness.pickActor = windowActorChain(winA);
        noteAndRun(harness);
        assert.equal(harness.wakes, 3);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [60, 50], cursorHit: "win-a", witness: { token: "win-a" } });
    });

    it("returning to the arm point after honest motion still witnesses (prior point moves)", () => {
        const harness = makeHarness();
        const winB = addWindow(harness, "win-b", { x: 200, y: 0, width: 200, height: 200 });
        harness.tracker.setFocusFollowsCursor(true);
        harness.pickActor = windowActorChain(winB);
        harness.pointer = [250, 50];
        noteAndRun(harness);
        const facts = harness.tracker.captureCursorFacts();
        assert.equal(harness.tracker.consumeCursorWitness(facts.witness), true);

        // Wander within win-b and come back to the arm point
        // [10, 20] (pick stub still win-b): prior-point tracking
        // sees each move, but same-token motion after consume
        // mints no authority, so the capture publishes no hit.
        harness.pointer = [260, 50];
        noteAndRun(harness);
        harness.pointer = [10, 20];
        noteAndRun(harness);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [10, 20], cursorHit: "", witness: null });
    });

    it("reset reseeds the prior point without churning the live subscription", () => {
        const harness = makeHarness();
        const winA = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        harness.tracker.setFocusFollowsCursor(true);
        harness.pickActor = windowActorChain(winA);
        harness.pointer = [50, 50];
        noteAndRun(harness);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [50, 50], cursorHit: "win-a", witness: { token: "win-a" } });

        harness.pointer = [55, 50];
        harness.tracker.reset();
        assert.deepEqual(harness.wantedLog, [true], "reset keeps the live subscription");
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [55, 50], cursorHit: "", witness: null });

        // Stationary at the reseeded point witnesses nothing;
        // honest motion from it witnesses again.
        const picksBefore = harness.pickCalls;
        noteAndRun(harness);
        assert.equal(harness.pickCalls, picksBefore, "stationary check compares before any pick");
        harness.pointer = [65, 50];
        noteAndRun(harness);
        assert.equal(harness.tracker.captureCursorFacts().cursorHit, "win-a");
    });

    it("a missing pointer sample at arm fails closed until a later edge samples", () => {
        const harness = makeHarness();
        const winA = addWindow(harness, "win-a", { x: 0, y: 0, width: 200, height: 200 });
        harness.pickActor = windowActorChain(winA);
        harness.pointer = null;
        harness.tracker.setFocusFollowsCursor(true);
        assert.deepEqual(harness.wantedLog, [true]);

        harness.pointer = [50, 50];
        harness.tracker.notePointerInvalidated();
        assert.equal(harness.scheduleCalls, 0, "no prior point: notes arm nothing");
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [50, 50], cursorHit: "", witness: null });

        // A later arm edge (un-suspend) reseeds at the live point.
        harness.tracker.setFullscreenSuspended(true);
        harness.tracker.setFullscreenSuspended(false);
        const picksBefore = harness.pickCalls;
        noteAndRun(harness);
        assert.equal(harness.pickCalls, picksBefore, "stationary at the reseeded point picks nothing");
        harness.pointer = [60, 50];
        noteAndRun(harness);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: [60, 50], cursorHit: "win-a", witness: { token: "win-a" } });
    });
});

describe("liveness", () => {
    it("dispose disarms, clears pending, suppresses facts and ignores later calls", () => {
        const harness = makeHarness();
        const win = addWindow(harness, "win-a", { x: 100, y: 50, width: 400, height: 300 });
        harness.tracker.setFocusFollowsCursor(true);
        assert.equal(harness.tracker.grabBegin(win, 1), true);
        assert.ok(harness.tracker.pendingIngress() !== null);
        // Grab begin already disarmed the FFC subscription.
        assert.deepEqual(harness.wantedLog, [true, false]);

        harness.tracker.dispose();
        assert.equal(harness.tracker.disposed, true);
        assert.equal(harness.tracker.pendingIngress(), null);
        assert.equal(harness.tracker.isGrabActive(), false);
        assert.deepEqual(harness.wantedLog, [true, false]);
        harness.tracker.notePointerInvalidated();
        assert.equal(harness.scheduleCalls, 0);
        assert.equal(harness.tracker.grabBegin(win, 1), false);
        assert.equal(harness.tracker.grabEnd(win, null), false);
        assert.deepEqual(harness.tracker.captureCursorFacts(), { cursor: null, cursorHit: "", witness: null });
        assert.equal(harness.pickCalls, 0);
        harness.tracker.dispose();
    });
});
