// Native drag / focus-follows-cursor input wiring: the cursor
// tracker subscription lifetime and the GnomeInputTracker
// construction whose wakes enter the shared capture wake in
// capture-loop.ts. Grab-begin/end signal handling itself stays
// in signal-wiring.ts beside the other display signals.
//
// The subscription rides `Meta.Backend.get_cursor_tracker()`
// (transfer none; MetaCursorTracker, 48-51) and its
// `position-invalidated` signal: emitted on pointer MOTION after
// stage dispatch on 50/51 (meta_backend_update_from_event) and
// from the display filter itself on 48/49, so it observes
// crossings the earlier FIFO filter path can never see. There
// is deliberately no Clutter event filter here any more. Every
// probe fails closed: a missing accessor, tracker, connect, or
// signal id leaves the lane unsubscribed (no witness, no cursor
// facts), never a filter fallback and never a poll.

import Clutter from "gi://Clutter";
import Meta from "gi://Meta";
import type { BackendLike, CursorTrackerLike, DisplayLike, WindowLike, WorkspaceManagerLike } from "gi://Meta";
import type { StageLike } from "gi://Clutter";
import { GnomeInputTracker, type NativeActorLike } from "./input";
import { scheduleBeforeRedraw } from "./compat";
import { stableSequenceId, windowMatchesScope } from "./observe";
import { constNumber, type RuntimeState } from "./runtime-state";
import { scheduleCaptureWake } from "./capture-loop";

declare const global: {
    display: DisplayLike;
    backend: BackendLike;
    workspace_manager: WorkspaceManagerLike;
    stage: StageLike | null;
    window_group: unknown;
    get_pointer(): [number, number];
};

function readCursorTracker(): CursorTrackerLike | null {
    try {
        const backend = global.backend as BackendLike | null | undefined;
        if (backend === null || backend === undefined || typeof backend.get_cursor_tracker !== "function") {
            return null;
        }
        const tracker = backend.get_cursor_tracker();
        if (tracker === null || tracker === undefined || typeof tracker.connect !== "function") {
            return null;
        }
        return tracker;
    } catch (error) {
        void error;
        return null;
    }
}

export function subscribeCursorTracking(state: RuntimeState): void {
    const tracker = state.inputTracker;
    if (tracker === null || state.ffcCursorSignalId !== null) {
        return;
    }
    const cursorTracker = readCursorTracker();
    if (cursorTracker === null) {
        return;
    }
    try {
        const id = cursorTracker.connect("position-invalidated", (): void => {
            tracker.notePointerInvalidated();
        });
        if (typeof id === "number" && Number.isSafeInteger(id) && id !== 0) {
            state.ffcCursorTracker = cursorTracker;
            state.ffcCursorSignalId = id;
        }
    } catch (error) {
        void error;
    }
}

export function unsubscribeCursorTracking(state: RuntimeState): void {
    if (state.ffcCursorSignalId === null || state.ffcCursorTracker === null) {
        state.ffcCursorSignalId = null;
        return;
    }
    const cursorTracker = state.ffcCursorTracker;
    const id = state.ffcCursorSignalId;
    state.ffcCursorSignalId = null;
    state.ffcCursorTracker = null;
    try {
        cursorTracker.disconnect(id);
    } catch (error) {
        void error;
    }
}

export function createInputTracker(state: RuntimeState): GnomeInputTracker {
    return new GnomeInputTracker({
        resolveWindow: (nativeWindow: unknown): string | null => {
            if (nativeWindow === null || nativeWindow === undefined || typeof nativeWindow !== "object") {
                return null;
            }
            const win = nativeWindow as WindowLike;
            const id = stableSequenceId(win);
            if (id === null || !state.liveSet.has(win)) {
                return null;
            }
            if (state.scope.length > 0 && !windowMatchesScope(win, state.scope)) {
                return null;
            }
            return id;
        },
        samplePointer: (): readonly [number, number] | null => {
            try {
                if (typeof global.get_pointer !== "function") {
                    return null;
                }
                const point = global.get_pointer();
                if (!Array.isArray(point)) {
                    return null;
                }
                const x = point[0];
                const y = point[1];
                return typeof x === "number" && typeof y === "number"
                    && Number.isFinite(x) && Number.isFinite(y)
                    ? [x, y]
                    : null;
            } catch (error) {
                void error;
                return null;
            }
        },
        pickActorAt: (x: number, y: number): NativeActorLike | null => {
            try {
                const stage = global.stage;
                if (stage === null || stage === undefined || typeof stage.get_actor_at_pos !== "function") {
                    return null;
                }
                const mode = constNumber(Clutter.PickMode.REACTIVE, 1);
                return stage.get_actor_at_pos(mode, x, y) as unknown as NativeActorLike | null;
            } catch (error) {
                void error;
                return null;
            }
        },
        isReleaseButton: (button: number): boolean => {
            if (button === 1) {
                return true;
            }
            try {
                return typeof Meta.prefs_get_mouse_button_resize === "function"
                    && button === Meta.prefs_get_mouse_button_resize();
            } catch (error) {
                void error;
                return false;
            }
        },
        onTrackingWanted: (wanted: boolean): void => {
            if (wanted) {
                subscribeCursorTracking(state);
            } else {
                unsubscribeCursorTracking(state);
            }
        },
        scheduleCursorCheck: (check: () => void): (() => void) | null => {
            return scheduleBeforeRedraw(global.display, (): boolean => {
                check();
                return false;
            });
        },
        onWake: (): void => {
            scheduleCaptureWake(state);
        },
    });
}
