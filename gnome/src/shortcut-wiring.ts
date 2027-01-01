// Broker-gated shortcut binding construction: keybinding-handler
// constants and the GnomeShortcutBinder wired to inline command
// submission and press-time target resolution in capture-loop.ts.
// The binder lane itself (pause/apply) is capture-loop state; this
// module only constructs the binder once per enable.

import GLib from "gi://GLib";
import Meta from "gi://Meta";
import Shell from "gi://Shell";
import * as Main from "resource:///org/gnome/shell/ui/main.js";
import type { BackendLike, DisplayLike, WorkspaceManagerLike } from "gi://Meta";
import type { StageLike } from "gi://Clutter";
import type { WorldCommand } from "../../ts/world-client/src/index";
import { GnomeShortcutBinder, type GnomeShortcutBinderOptions, type GnomeShortcutConstants } from "./shortcuts";
import { resolveToggleWorkspaceTilingShortcutCommand, submitInlineCommand } from "./capture-loop";
import { MUTTER_PREFS_IDLE_PRIORITY, constNumber, extensionStringTriIn, readLiveFocusStamp, readLiveResizeSignature, type RuntimeState } from "./runtime-state";

const CONFLICT_RETRY_DELAY_MS = 250;

declare const global: {
    display: DisplayLike;
    backend: BackendLike;
    workspace_manager: WorkspaceManagerLike;
    stage: StageLike | null;
    window_group: unknown;
    get_pointer(): [number, number];
};

function shortcutConstants(): GnomeShortcutConstants {
    const flags = Meta.KeyBindingFlags as { NONE?: unknown; IGNORE_AUTOREPEAT?: unknown } | undefined;
    const actions = Meta.KeyBindingAction as { NONE?: unknown } | undefined;
    const modes = Shell.ActionMode as { NORMAL?: unknown } | undefined;
    return {
        keyBindingFlagsNone: constNumber(flags?.NONE, 0),
        keyBindingIgnoreAutorepeat: constNumber(flags?.IGNORE_AUTOREPEAT, 16),
        actionModeNormal: constNumber(modes?.NORMAL, 1),
        keyBindingActionNone: constNumber(actions?.NONE, 0),
    };
}

export function createShortcutBinder(state: RuntimeState): GnomeShortcutBinder | null {
    const wm = Main.wm as Partial<GnomeShortcutBinderOptions["wm"]> | undefined;
    if (wm === undefined || typeof wm.addKeybinding !== "function" || typeof wm.removeKeybinding !== "function") {
        state.log.warn("event=wm-keybinding-surface-unavailable-shortcuts-unbound");
        return null;
    }
    const realWm = wm as GnomeShortcutBinderOptions["wm"];
    const settings = state.extensionSettings;
    if (settings === null) {
        state.log.warn("event=extension-settings-unavailable-shortcuts-unbound");
        return null;
    }
    const binder = new GnomeShortcutBinder({
        wm: realWm,
        settings,
        display: {
            grabAccelerator: (accelerator: string, flags: number): number => {
                const display = global.display as { grab_accelerator?: unknown; ungrab_accelerator?: unknown };
                if (typeof display.grab_accelerator !== "function") {
                    throw new Error("grab_accelerator unavailable");
                }
                // Never acquire a grab whose release surface is
                // absent: the failure is known before the grab,
                // unlike afterwards, when it could be permanent.
                if (typeof display.ungrab_accelerator !== "function") {
                    throw new Error("ungrab_accelerator unavailable; refusing grab");
                }
                const grab = display.grab_accelerator as (a: string, f: number) => unknown;
                const id = grab.call(global.display, accelerator, flags);
                return typeof id === "number" && Number.isSafeInteger(id) && id >= 0 ? id : 0;
            },
            ungrabAccelerator: (actionId: number): boolean => {
                // False is a proved answer (no external grab for a
                // valid id); a missing surface, a throw, or a
                // non-boolean result is unknown and propagates for
                // the binder to retain and retry - never coerced.
                const display = global.display as { ungrab_accelerator?: unknown };
                if (typeof display.ungrab_accelerator !== "function") {
                    throw new Error("ungrab_accelerator unavailable");
                }
                const ungrab = display.ungrab_accelerator as (a: number) => unknown;
                const result = ungrab.call(global.display, actionId);
                if (result !== true && result !== false) {
                    throw new Error("ungrab_accelerator result unreadable");
                }
                return result;
            },
        },
        constants: shortcutConstants(),
        submitCommand: (command: WorldCommand, token: string, stamp): boolean =>
            submitInlineCommand(state, command, token, stamp),
        onFailed: (token: string): void => {
            state.log.warn(`event=shortcut-press-failed token=${token}`);
        },
        onRefused: (status): void => {
            state.log.warn(`event=shortcut-refused token=${status.token} status=${status.status}`);
        },
        // A completed bind pass settles the refusal record the
        // app-menu conflict row reads; refresh in place (the
        // pager no-ops when nothing visible moved).
        onBindPassComplete: (): void => {
            try {
                state.menuRefresh?.();
            } catch (error) {
                void error;
            }
        },
        onUngrabFailed: (actionId): void => {
            state.log.warn(`event=shortcut-ungrab-failed idx=${actionId}`);
        },
        env: {
            // Callback-entry stamp: raw live foreground identity
            // plus the host break epoch, read before the binder
            // builds or counters anything for this press.
            readPressStamp: () => readLiveFocusStamp(state),
            // Same-axis move (KDE parity): the `move-same-axis`
            // extension setting, re-read per press so a settings
            // change applies to the next move; any other or
            // unreadable value rides the schema default, and the
            // binder validates again before building the command.
            readSameAxisMove: (): "group-with-neighbor" | "swap-with-neighbor" =>
                extensionStringTriIn(state.extensionSettings, "move-same-axis") === "swap-with-neighbor"
                    ? "swap-with-neighbor"
                    : "group-with-neighbor",
            toggleWorkspaceTilingCommand: () => resolveToggleWorkspaceTilingShortcutCommand(state),
            // Live single-window identity only: no roster
            // enumeration and no stale capture snapshot, so a
            // focus change since the last capture still resets.
            readResizeSignature: (): string | null => readLiveResizeSignature(),
        },
        scheduleAfterNativeUpdate: (callback: () => void): (() => void) => {
            let id: number | null = null;
            try {
                const scheduled = GLib.idle_add(MUTTER_PREFS_IDLE_PRIORITY, (): boolean => {
                    id = null;
                    callback();
                    return false;
                });
                if (typeof scheduled === "number" && Number.isSafeInteger(scheduled)) {
                    id = scheduled;
                }
            } catch (error) {
                void error;
            }
            if (id === null) {
                callback();
                return (): void => undefined;
            }
            return (): void => {
                // Only remove while still pending: firing nulls `id`, so
                // stale/repeated cancels cannot remove a recycled id.
                if (id !== null) {
                    const pendingId = id;
                    id = null;
                    try {
                        GLib.source_remove(pendingId);
                    } catch (error) {
                        void error;
                    }
                }
            };
        },
        // Bounded conflict retries wait long enough for a
        // foreign daemon grab to release asynchronously; the
        // binder bounds the chain and cancels on disable.
        scheduleConflictRetry: (callback: () => void): (() => void) => {
            let id: number | null = null;
            try {
                const scheduled = GLib.timeout_add(
                    constNumber(GLib.PRIORITY_DEFAULT, 0),
                    CONFLICT_RETRY_DELAY_MS,
                    (): boolean => {
                        id = null;
                        callback();
                        return false;
                    },
                );
                if (typeof scheduled === "number" && Number.isSafeInteger(scheduled)) {
                    id = scheduled;
                }
            } catch (error) {
                void error;
            }
            if (id === null) {
                callback();
                return (): void => undefined;
            }
            return (): void => {
                // Only remove while still pending: firing nulls `id`, so
                // stale/repeated cancels cannot remove a recycled id.
                if (id !== null) {
                    const pendingId = id;
                    id = null;
                    try {
                        GLib.source_remove(pendingId);
                    } catch (error) {
                        void error;
                    }
                }
            };
        },
    });
    // The binder starts unpaused internally; sync it to the
    // fail-closed lease lane until the broker bootstrap or a lease
    // transition proves the actual pause state.
    binder.setCapturePaused(true);
    return binder;
}
