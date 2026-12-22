// Values from gnome-shell src/shell-action-modes.h (NORMAL=1<<0).
const ActionMode = {
    NONE: 0,
    NORMAL: 1,
    OVERVIEW: 2,
    LOCK_SCREEN: 4,
    UNLOCK_SCREEN: 8,
    LOGIN_SCREEN: 16,
    SYSTEM_MODAL: 32,
    LOOKING_GLASS: 64,
    POPUP: 128,
    ALL: -1,
} as const;

// Shell.WindowTracker fake mirroring shell-window-tracker.c:
// get_window_app resolves a window object to its registered app
// (null when untracked), and "tracked-windows-changed" fires on
// demand through __fireTrackedWindowsChanged.
export interface FakeShellApp {
    icon: unknown;
    is_window_backed(): boolean;
    create_icon_texture(size: number): unknown;
}

const windowApps = new Map<object, FakeShellApp>();
const trackedHandlers = new Map<number, () => void>();
let nextTrackedId = 1;

export const WindowTracker = {
    get_default(): unknown {
        return {
            get_window_app(win: unknown): unknown {
                if (win === null || (typeof win !== "object" && typeof win !== "function")) {
                    return null;
                }
                return windowApps.get(win as object) ?? null;
            },
            connect(
                signal: string,
                callback: () => void,
            ): number {
                if (signal !== "tracked-windows-changed") {
                    throw new Error(`unexpected tracker signal ${signal}`);
                }
                const id = nextTrackedId;
                nextTrackedId += 1;
                trackedHandlers.set(id, callback);
                return id;
            },
            disconnect(id: number): void {
                trackedHandlers.delete(id);
            },
        };
    },
};

export function __setWindowApp(win: object, app: FakeShellApp | null): void {
    if (app === null) {
        windowApps.delete(win);
    } else {
        windowApps.set(win, app);
    }
}

export function __fireTrackedWindowsChanged(): void {
    for (const handler of [...trackedHandlers.values()]) {
        handler();
    }
}

export function __trackedHandlerCount(): number {
    return trackedHandlers.size;
}

export function __resetShellTracker(): void {
    windowApps.clear();
    trackedHandlers.clear();
    nextTrackedId = 1;
}

const ShellDefault = { ActionMode, WindowTracker };

export default ShellDefault;
