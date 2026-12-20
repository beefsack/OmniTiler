// Native drag / focus-follows-cursor input wiring: the Clutter
// event filter lifetime and the GnomeInputTracker construction
// whose wakes enter the shared capture wake in capture-loop.ts.
// Grab-begin/end signal handling itself stays in signal-wiring.ts
// beside the other display signals.

import Clutter from "gi://Clutter";
import Meta from "gi://Meta";
import type { BackendLike, DisplayLike, WindowLike, WorkspaceManagerLike } from "gi://Meta";
import type { StageLike } from "gi://Clutter";
import { GnomeInputTracker, type NativeActorLike } from "./input";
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

export function installClutterFilter(state: RuntimeState): void {
    const tracker = state.inputTracker;
    if (tracker === null || state.clutterFilterId !== null) {
        return;
    }
    const stage = global.stage;
    if (stage === null || stage === undefined || typeof stage.get_actor_at_pos !== "function") {
        return;
    }
    try {
        const id = Clutter.Event.add_filter(stage, (event, actor) =>
            tracker.filterEvent(
                event as unknown as Parameters<GnomeInputTracker["filterEvent"]>[0],
                actor as unknown as Parameters<GnomeInputTracker["filterEvent"]>[1],
            ));
        if (typeof id === "number" && Number.isSafeInteger(id)) {
            state.clutterFilterId = id;
        }
    } catch (error) {
        void error;
    }
}

export function removeClutterFilter(state: RuntimeState): void {
    if (state.clutterFilterId === null) {
        return;
    }
    const id = state.clutterFilterId;
    state.clutterFilterId = null;
    try {
        Clutter.Event.remove_filter(id);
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
        onFilterWanted: (wanted: boolean): void => {
            if (wanted) {
                installClutterFilter(state);
            } else {
                removeClutterFilter(state);
            }
        },
        onWake: (): void => {
            scheduleCaptureWake(state);
        },
    });
}
