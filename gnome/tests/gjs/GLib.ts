import { gjsFake } from "./state";

// Test-only: make timeout_add throw (deadline arm-failure path).
let timeoutFailure = false;
export function __setTimeoutFailure(on: boolean): void {
    timeoutFailure = on;
}

// Test-only compositor monotonic clock (milliseconds): production
// reads GLib.get_monotonic_time() exactly as Mutter's Wayland
// roundtrip does, so fixtures set the millisecond value directly.
let monotonicMs = 42000;
export function __setMonotonicMs(ms: number): void {
    monotonicMs = ms;
}

class FakeVariant {
    readonly deep = true;

    constructor(
        readonly format: string,
        readonly value: unknown,
    ) {}

    unpack(): unknown {
        return this.value;
    }

    deep_unpack(): unknown {
        return this.value;
    }

    get_string(): string {
        return String(this.value);
    }
}

const GLibDefault = {
    Variant: FakeVariant,
    getenv(name: string): string | null {
        return gjsFake.env.get(name) ?? null;
    },
    PRIORITY_DEFAULT: 0,
    PRIORITY_DEFAULT_IDLE: 200,
    get_monotonic_time(): number {
        return monotonicMs * 1000;
    },
    uuid_string_random(): string {
        gjsFake.uuidCounter += 1;
        return `00000000-0000-4000-8000-${String(gjsFake.uuidCounter).padStart(12, "0")}`;
    },
    source_remove(id: number): void {
        gjsFake.glueQueue = gjsFake.glueQueue.filter((entry) => entry.id !== id);
    },
    timeout_add(priority: number, interval: number, callback: () => boolean): number {
        if (timeoutFailure) {
            throw new Error("injected timeout_add failure");
        }
        gjsFake.glueCounter += 1;
        const id = gjsFake.glueCounter;
        gjsFake.glueQueue.push({ id, kind: "timeout", priority, interval, callback });
        return id;
    },
    idle_add(priority: number, callback: () => boolean): number {
        gjsFake.glueCounter += 1;
        const id = gjsFake.glueCounter;
        gjsFake.glueQueue.push({ id, kind: "idle", priority, interval: 0, callback });
        return id;
    },
};

// Runs every queued one-shot source once, in queue order. Production
// callbacks return false (remove); the fake drops them either way so
// a test flush is a single deterministic main-loop turn.
export function __flushGlue(): number {
    const queued = gjsFake.glueQueue;
    gjsFake.glueQueue = [];
    for (const entry of queued) {
        entry.callback();
    }
    return queued.length;
}

export function __pendingGlue(): number {
    return gjsFake.glueQueue.length;
}

export default GLibDefault;
