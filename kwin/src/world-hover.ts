// Cursor-motion hover lane: owns the `cursorPosChanged` subscription and
// its fullscreen-window guard for exactly one adapter lifetime. Motion
// itself never reads the foreground; the subscription inspects only the
// native foreground (including a fullscreen window outside the tiler's
// managed scope) to decide whether motion may invalidate. `isStopped` is
// a live getter because the entry owns the stopped flag and flips it in
// `stop()` after this lane is created.
import { connectSignal, readSignal } from "./signal-capability";

export interface WorldHoverLaneDeps {
    readonly surface: object;
    readonly readProp: (value: object, property: string) => unknown;
    readonly isStopped: () => boolean;
    readonly onNativeInvalidation: () => void;
}

export interface WorldHoverLane {
    readonly isHoverEnabledInValues: (values: ReadonlyArray<readonly [string, unknown]>) => boolean;
    readonly setHoverMotionEnabled: (enabled: boolean) => void;
    readonly syncCursorMotionSubscription: () => void;
    readonly isHoverMotionEnabled: () => boolean;
}

export function createWorldHoverLane(deps: WorldHoverLaneDeps): WorldHoverLane {
    const { surface, readProp, isStopped, onNativeInvalidation } = deps;
    const isHoverEnabledInValues = (values: ReadonlyArray<readonly [string, unknown]>): boolean => {
        for (let i = 0; i < values.length; i += 1) {
            const entry = values[i];
            if (entry !== undefined && entry[0] === "focusFollowsCursor") {
                return entry[1] === true;
            }
        }
        return false;
    };
    let cursorMotionDetach: (() => void) | null = null;
    let hoverMotionEnabled = false;
    let hoverForeground: object | null = null;
    let hoverFullscreenDetach: (() => void) | null = null;
    const detachCursorMotion = (): void => {
        const detach = cursorMotionDetach;
        cursorMotionDetach = null;
        if (detach === null) {
            return;
        }
        try {
            detach();
        } catch (error) {
            void error;
        }
    };
    const syncCursorMotionSubscription = (): void => {
        // Inspect only the native foreground, including a fullscreen window
        // outside the tiler's managed scope. Motion itself never reads it.
        let allowMotion = false;
        let foreground: object | null = null;
        if (!isStopped() && hoverMotionEnabled) {
            try {
                const active = readProp(surface, "activeWindow");
                if (active === null) {
                    allowMotion = true;
                } else if (typeof active === "object") {
                    foreground = active;
                    allowMotion = readProp(active, "fullScreen") === false;
                }
            } catch (error) {
                void error;
            }
        }
        if (foreground !== hoverForeground) {
            const detach = hoverFullscreenDetach;
            hoverFullscreenDetach = null;
            hoverForeground = foreground;
            try {
                detach?.();
            } catch (error) {
                void error;
            }
        }
        if (foreground !== null && hoverFullscreenDetach === null) {
            try {
                const watched = foreground;
                hoverFullscreenDetach = connectSignal(readSignal(watched, "fullScreenChanged"), () => {
                    if (hoverForeground === watched && hoverMotionEnabled && !isStopped()) {
                        syncCursorMotionSubscription();
                        onNativeInvalidation();
                    }
                });
            } catch (error) {
                void error;
            }
        }
        if (!allowMotion || (foreground !== null && hoverFullscreenDetach === null)) {
            detachCursorMotion();
            return;
        }
        if (cursorMotionDetach !== null) {
            return;
        }
        try {
            cursorMotionDetach = connectSignal(readSignal(surface, "cursorPosChanged"), onNativeInvalidation);
        } catch (error) {
            void error;
            cursorMotionDetach = null;
        }
    };
    const setHoverMotionEnabled = (enabled: boolean): void => {
        hoverMotionEnabled = enabled;
        syncCursorMotionSubscription();
    };

    return {
        isHoverEnabledInValues,
        setHoverMotionEnabled,
        syncCursorMotionSubscription,
        isHoverMotionEnabled: () => hoverMotionEnabled,
    };
}
