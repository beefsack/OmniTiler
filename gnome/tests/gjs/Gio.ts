import { PLANNER_SERVICE } from "../../src/dbus-client";
import { gjsFake, type FakeSettings } from "./state";

class FakeCancellable {
    cancelled = false;

    constructor() {
        gjsFake.cancellables.push(this);
    }

    cancel(): void {
        this.cancelled = true;
    }

    is_cancelled(): boolean {
        return this.cancelled;
    }
}

class FakeSettingsImpl implements FakeSettings {
    private nextHandlerId = 1;

    constructor(params: { schema_id: string }) {
        gjsFake.mutterSchemaIds.push(params.schema_id);
    }

    get_boolean(key: string): boolean {
        return gjsFake.mutterBooleans.get(key) === true;
    }

    get_string(_key: string): string {
        return "";
    }

    connect(_signal: string, _callback: (...args: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        return id;
    }

    disconnect(_id: number): void {
        // recording only
    }
}

// Connection handed to bus-watch appeared callbacks: planner calls
// are recorded and stay pending until a test completes them via
// __completeNextPlannerCall. In-flight counts pin binder parallelism.
const fakePlannerConnection = {
    call(
        _owner: string,
        _objectPath: string,
        _interfaceName: string,
        method: string,
        parameters: { deep_unpack(): [string] },
        _replyType: unknown,
        _flags: number,
        _timeoutMsec: number,
        _cancellable: unknown,
        callback: ((connection: unknown, result: unknown) => void) | null,
    ): void {
        gjsFake.plannerCalls.push({ method, body: parameters.deep_unpack()[0], callback, completed: false });
        gjsFake.plannerInFlight += 1;
        if (gjsFake.plannerInFlight > gjsFake.maxPlannerInFlight) {
            gjsFake.maxPlannerInFlight = gjsFake.plannerInFlight;
        }
    },
    call_finish(res: unknown): unknown {
        if (res instanceof Error) {
            throw res;
        }
        return res;
    },
};

export function __appearPlanner(owner: string): void {
    gjsFake.plannerOwner = owner;
    for (const watch of [...gjsFake.watches]) {
        if (watch.name === PLANNER_SERVICE) {
            watch.appeared(fakePlannerConnection, watch.name, owner);
        }
    }
}

export function __vanishPlanner(): void {
    gjsFake.plannerOwner = null;
    for (const watch of [...gjsFake.watches]) {
        if (watch.name === PLANNER_SERVICE) {
            watch.vanished(fakePlannerConnection, watch.name);
        }
    }
}

export function __completeNextPlannerCall(reply: string | Error, method?: string): boolean {
    const rec = gjsFake.plannerCalls.find((c) => !c.completed && (method === undefined || method === c.method));
    if (rec === undefined) {
        return false;
    }
    rec.completed = true;
    gjsFake.plannerInFlight = Math.max(0, gjsFake.plannerInFlight - 1);
    rec.callback?.(fakePlannerConnection, reply instanceof Error ? reply : new FakeVariant("(s)", [reply]));
    return true;
}

function recordWatch(
    name: string,
    appeared: (connection: unknown, name: string, owner: string) => void,
    vanished: (connection: unknown, name: string) => void,
): number {
    gjsFake.watchCounter += 1;
    const id = gjsFake.watchCounter;
    gjsFake.watches.push({ id, name, appeared, vanished });
    if (name === PLANNER_SERVICE && gjsFake.plannerOwner !== null) {
        const owner = gjsFake.plannerOwner;
        queueMicrotask((): void => {
            if (gjsFake.watches.some((w) => w.id === id)) {
                appeared(fakePlannerConnection, name, owner);
            }
        });
    }
    return id;
}

const fakeSession = {
    call(
        busName: string,
        objectPath: string,
        interfaceName: string,
        methodName: string,
        _parameters: unknown,
        _replyType: unknown,
        _flags: number,
        timeoutMs: number,
        cancellable: { cancelled: boolean } | null,
        callback: ((connection: unknown, res: unknown) => void) | null,
    ): void {
        // Recorded, never completed: sequencing tests drive completion
        // explicitly where needed and otherwise assert on the calls.
        gjsFake.dbusCalls.push({ busName, objectPath, interfaceName, methodName, timeoutMs, cancellable, callback });
    },
    call_finish(res: unknown): unknown {
        if (res instanceof Error) {
            throw res;
        }
        return res;
    },
};

class FakeVariant {
    constructor(
        readonly type: string,
        readonly value: unknown,
    ) {}

    deep_unpack(): unknown {
        return this.value;
    }
}

const GioDefault = {
    BusType: { SESSION: 0 },
    DBusCallFlags: { NONE: 0, NO_AUTO_START: 1 },
    DBus: {
        session: fakeSession,
        watch_name(
            _busType: number,
            name: string,
            appeared: (connection: unknown, name: string, owner: string) => void,
            vanished: (connection: unknown, name: string) => void,
        ): number {
            return recordWatch(name, appeared, vanished);
        },
        unwatch_name(id: number): void {
            gjsFake.watches = gjsFake.watches.filter((w) => w.id !== id);
        },
    },
    Cancellable: FakeCancellable,
    Settings: FakeSettingsImpl,
    Variant: FakeVariant,
    bus_watch_name(
        _busType: number,
        name: string,
        _flags: number,
        appeared: (connection: unknown, name: string, owner: string) => void,
        vanished: (connection: unknown, name: string) => void,
    ): number {
        return recordWatch(name, appeared, vanished);
    },
    bus_unwatch_name(id: number): void {
        gjsFake.watches = gjsFake.watches.filter((w) => w.id !== id);
    },
    bus_get_sync(_busType: number, _cancellable: unknown): unknown {
        return fakeSession;
    },
    DBusProxy: class {
        call_async(
            _method: string,
            _params: unknown,
            _flags: number,
            _timeoutMs: number,
            _cancellable: unknown,
            _callback: (source: unknown, result: unknown) => void,
        ): void {
            // recorded by session.call paths; proxies stay pending
        }

        call_finish(result: unknown): unknown {
            return result;
        }
    },
};

export default GioDefault;
