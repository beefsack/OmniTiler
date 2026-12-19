import { gjsFake } from "./state";

interface Handler {
    id: number;
    signal: string;
    callback: () => void;
}

const handlers: Handler[] = [];
let nextId = 1;

function connect(signal: string, callback: () => void): number {
    const id = nextId;
    nextId += 1;
    handlers.push({ id, signal, callback });
    return id;
}

function disconnect(id: number): void {
    const at = handlers.findIndex((h) => h.id === id);
    if (at >= 0) {
        handlers.splice(at, 1);
    }
}

export const overview = {
    visible: false,
    connect,
    disconnect,
};

export const layoutManager = {
    monitors: [] as ReadonlyArray<unknown>,
};

export function __handlerCount(): number {
    return handlers.length;
}

export function __resetMain(): void {
    handlers.length = 0;
    overview.visible = false;
    layoutManager.monitors = [];
    Object.defineProperty(sessionMode, "isLocked", {
        value: false,
        writable: true,
        configurable: true,
        enumerable: true,
    });
    sessionMode.isGreeter = false;
    sessionMode.currentMode = "user";
    sessionMode.hasOverview = true;
    gjsFake.wmBindings = new Map();
    gjsFake.wmAddLog = [];
    gjsFake.wmRemoveLog = [];
    gjsFake.wmNoneTokens = new Set();
}

// sessionMode.js shape: the 'user' mode by default (unlocked).
export const sessionMode = {
    isLocked: false,
    isGreeter: false,
    currentMode: "user",
    hasOverview: true,
};

export function __setSessionLocked(locked: boolean): void {
    sessionMode.isLocked = locked;
    sessionMode.currentMode = locked ? "unlock-dialog" : "user";
}

// Lock state unreadable to the adapter: "throw" makes the isLocked
// read raise, "unknown" stores a non-boolean. Both must fail the
// positive-unlock check closed; null restores a readable false.
export function __setSessionLockUnreadable(kind: "throw" | "unknown" | null): void {
    if (kind === "throw") {
        Object.defineProperty(sessionMode, "isLocked", {
            configurable: true,
            enumerable: true,
            get(): boolean {
                throw new Error("fake session lock unreadable");
            },
        });
        return;
    }
    Object.defineProperty(sessionMode, "isLocked", {
        value: kind === "unknown" ? undefined : false,
        writable: true,
        configurable: true,
        enumerable: true,
    });
}

// windowManager.js shape: addKeybinding returns the action id
// (0 = Meta.KeyBindingAction.NONE refusal), remove drops by name.
export const wm = {
    addKeybinding(
        name: string,
        _settings: unknown,
        flags: number,
        modes: number,
        handler: (...args: readonly unknown[]) => void,
    ): number {
        gjsFake.wmAddLog.push(name);
        if (gjsFake.wmNoneTokens.has(name)) {
            return 0;
        }
        gjsFake.wmBindings.set(name, { flags, modes, handler });
        return 1;
    },
    removeKeybinding(name: string): void {
        gjsFake.wmRemoveLog.push(name);
        gjsFake.wmBindings.delete(name);
    },
};

export function __pressWmAction(name: string): boolean {
    const binding = gjsFake.wmBindings.get(name);
    if (binding === undefined) {
        return false;
    }
    binding.handler();
    return true;
}
