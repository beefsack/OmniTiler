import {
    PLANNER_CAPTURE_PAUSE_SIGNAL,
    PLANNER_INTERFACE,
    PLANNER_OBJECT,
    PLANNER_SERVICE,
} from "../../src/dbus-client";
import { gjsFake, type FakeSettings, type RecordedPauseSub } from "./state";

const pauseSubs: RecordedPauseSub[] = [];

export function __fireCapturePause(paused: boolean): void {
    for (const sub of [...pauseSubs]) {
        if (sub.sender !== gjsFake.plannerOwner) {
            continue;
        }
        sub.callback(
            fakePlannerConnection,
            sub.sender,
            PLANNER_OBJECT,
            PLANNER_INTERFACE,
            PLANNER_CAPTURE_PAUSE_SIGNAL,
            new FakeVariant("(b)", [paused]),
        );
    }
}

class FakeCancellable {
    cancelled = false;

    constructor() {
        // Display-config fetch fault seam (post-attach enable
        // abort tests): the fetch constructs its cancellable
        // unguarded, so throwing here fails enable() late.
        if (gjsFake.displayConfigFetchThrows) {
            throw new Error("display-config fetch failed");
        }
        gjsFake.cancellables.push(this);
    }

    cancel(): void {
        this.cancelled = true;
    }

    is_cancelled(): boolean {
        return this.cancelled;
    }
}

// Mutter-settings changed handlers recorded by signal, so tests
// can fire changed::dynamic-workspaces etc. A freshly constructed
// Mutter settings object replaces the previous instance's handlers.
const mutterHandlers = new Map<string, Array<(...args: never[]) => void>>();

export function __fireMutterChanged(signal: string): void {
    for (const cb of [...(mutterHandlers.get(signal) ?? [])]) {
        cb();
    }
}

class FakeSettingsImpl implements FakeSettings {
    private static nextHandlerId = 1;
    private readonly schemaId: string;

    constructor(params: { schema_id?: string; settings_schema?: unknown }) {
        // A verified-schema construction carries no id string;
        // the only such caller probes the interface schema first.
        this.schemaId = params.schema_id ?? "org.gnome.desktop.interface";
        gjsFake.mutterSchemaIds.push(this.schemaId);
        if (this.schemaId === "org.gnome.mutter") {
            mutterHandlers.clear();
        }
    }

    get_boolean(key: string): boolean {
        if (this.schemaId === "org.gnome.mutter" && gjsFake.mutterBooleansThrow) {
            throw new Error("fake mutter settings unreadable");
        }
        return gjsFake.mutterBooleans.get(key) === true;
    }

    get_int(_key: string): number {
        return 0;
    }

    get_double(_key: string): number {
        return 0;
    }

    get_string(key: string): string {
        // The interface accent gate reads the symbolic token;
        // the GNOME default is blue. Other schemas return empty.
        if (this.schemaId === "org.gnome.desktop.interface" && key === "accent-color") {
            return gjsFake.interfaceAccentToken;
        }
        return "";
    }

    get_strv(_key: string): string[] {
        return [];
    }

    connect(signal: string, callback: (...args: never[]) => void): number {
        const id = FakeSettingsImpl.nextHandlerId++;
        if (this.schemaId === "org.gnome.mutter") {
            const list = mutterHandlers.get(signal) ?? [];
            list.push(callback);
            mutterHandlers.set(signal, list);
        } else if (this.schemaId === "org.gnome.desktop.interface") {
            gjsFake.interfaceSettingsSignals.set(id, signal);
        }
        return id;
    }

    disconnect(id: number): void {
        if (this.schemaId === "org.gnome.desktop.interface") {
            gjsFake.interfaceSettingsSignals.delete(id);
        }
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
    signal_subscribe(
        sender: string,
        _interfaceName: string,
        _memberName: string,
        _objectPath: string,
        _arg0: string | null,
        _flags: number,
        callback: RecordedPauseSub["callback"],
    ): number {
        const id = pauseSubs.length + 1;
        pauseSubs.push({ id, sender, callback });
        return id;
    },
    signal_unsubscribe(id: number): void {
        const at = pauseSubs.findIndex((sub) => sub.id === id);
        if (at >= 0) {
            pauseSubs.splice(at, 1);
        }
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
    call_sync(
        busName: string,
        _objectPath: string,
        _interfaceName: string,
        _methodName: string,
        _parameters: unknown,
        _replyType: unknown,
        _flags: number,
        _timeoutMs: number,
        _cancellable: unknown,
    ): unknown {
        if (busName === "org.gnome.Shell") {
            if (gjsFake.shellVersion === null) {
                throw new Error("ShellVersion unavailable");
            }
            return new FakeVariant("(v)", [gjsFake.shellVersion]);
        }
        throw new Error(`unexpected synchronous call to ${busName}`);
    },
};

// Fake system-bus connection for the logind PrepareForSleep
// watcher: subscriptions record against the fake state and
// __firePrepareForSleep delivers `(b)` payloads exactly like the
// real Gio signal surface. bus_get itself is async (microtask),
// mirroring the production cancellable acquisition.
const fakeSystemConnection = {
    signal_subscribe(
        sender: string,
        interfaceName: string,
        memberName: string,
        objectPath: string,
        _arg0: string | null,
        _flags: number,
        callback: RecordedPauseSub["callback"],
    ): number {
        const id = gjsFake.logindSubs.length + 1;
        gjsFake.logindSubs.push({ id, sender, interfaceName, memberName, objectPath, callback });
        return id;
    },
    signal_unsubscribe(id: number): void {
        const at = gjsFake.logindSubs.findIndex((sub) => sub.id === id);
        if (at >= 0) {
            gjsFake.logindSubs.splice(at, 1);
        }
    },
};

// Real Gio signal_subscribe callbacks receive the sender's UNIQUE
// name, never the well-known subscription filter. Deliveries here
// therefore default to the current fake unique owner; tests pass
// an explicit sender for wrong/stale-unique cases, and a null
// owner (unknown) fails authentication in production.
export function __firePrepareForSleep(asleep: boolean, sender?: string): void {
    const senderName = sender ?? gjsFake.logindOwner ?? "";
    for (const sub of [...gjsFake.logindSubs]) {
        if (sub.memberName !== "PrepareForSleep") {
            continue;
        }
        sub.callback(
            fakeSystemConnection,
            senderName,
            sub.objectPath,
            sub.interfaceName,
            sub.memberName,
            new FakeVariant("(b)", [asleep]),
        );
    }
}

// Move the fake system-bus logind owner: a new unique name fires
// appeared on every registered owner watch, null fires vanished.
export function __setLogindOwner(owner: string | null): void {
    gjsFake.logindOwner = owner;
    for (const watch of [...gjsFake.logindWatches]) {
        if (owner === null) {
            watch.vanished(fakeSystemConnection, watch.name);
        } else {
            watch.appeared(fakeSystemConnection, watch.name, owner);
        }
    }
}

function recordLogindWatch(
    name: string,
    appeared: (connection: unknown, name: string, owner: string) => void,
    vanished: (connection: unknown, name: string) => void,
): number {
    // Shared counter with bus_watch_name: real watch IDs come from
    // one namespace and bus_unwatch_name releases either kind.
    gjsFake.watchCounter += 1;
    const id = gjsFake.watchCounter;
    gjsFake.logindWatches.push({ id, name, appeared, vanished });
    if (gjsFake.logindOwner !== null) {
        const owner = gjsFake.logindOwner;
        queueMicrotask((): void => {
            if (gjsFake.logindWatches.some((watch) => watch.id === id)) {
                appeared(fakeSystemConnection, name, owner);
            }
        });
    }
    return id;
}

class FakeDesktopAppInfo {
    constructor(private readonly id: string) {}

    launch(uris: string[], _context: unknown): boolean {
        if (gjsFake.pagerSettingsLaunchThrows) {
            throw new Error("gio launch failed");
        }
        gjsFake.pagerSettingsLaunches.push({ id: this.id, uris: [...uris] });
        return gjsFake.pagerSettingsLaunchResult;
    }
}

export class FakeFile {
    constructor(readonly pathValue: string) {}

    get_path(): string {
        return this.pathValue;
    }

    static new_for_path(path: string): FakeFile {
        return new FakeFile(path);
    }
}

export class FakeFileIcon {
    constructor(readonly params: { file: FakeFile }) {}
}

function fakeDesktopAppInfoNew(id: string): FakeDesktopAppInfo | null {
    return gjsFake.pagerSettingsDesktop === id ? new FakeDesktopAppInfo(id) : null;
}

function fakeDesktopAppInfoNewFromFilename(filename: string): FakeDesktopAppInfo | null {
    return gjsFake.pagerSettingsDesktop === filename ? new FakeDesktopAppInfo(filename) : null;
}

class FakeAppLaunchContext {}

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
    BusType: { SESSION: 0, SYSTEM: 1 },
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
    SettingsSchemaSource: {
        get_default(): unknown {
            if (gjsFake.interfaceSchemaProbe === "unavailable") {
                return null;
            }
            return {
                lookup: (id: string): unknown => {
                    if (id !== "org.gnome.desktop.interface" || gjsFake.interfaceSchemaProbe === "absent") {
                        return null;
                    }
                    return {
                        has_key: (key: string): boolean =>
                            !(gjsFake.interfaceSchemaProbe === "nokey" && key === "accent-color"),
                    };
                },
            };
        },
    },
    // Member access, not the lookup, is the warn site on real GJS:
    // record the probe here so tests prove the caller never reached
    // for Gio.DesktopAppInfo at all.
    get DesktopAppInfo() {
        gjsFake.pagerSettingsProbes.push("gio");
        return Object.assign(fakeDesktopAppInfoNew, {
            new: fakeDesktopAppInfoNew,
            new_from_filename: fakeDesktopAppInfoNewFromFilename,
        });
    },
    AppLaunchContext: FakeAppLaunchContext,
    File: FakeFile,
    FileIcon: FakeFileIcon,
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
        // One real namespace: this releases bus_watch_name watches
        // and bus_watch_name_on_connection watches alike.
        gjsFake.watches = gjsFake.watches.filter((w) => w.id !== id);
        gjsFake.logindWatches = gjsFake.logindWatches.filter((watch) => watch.id !== id);
    },
    bus_get_sync(_busType: number, _cancellable: unknown): unknown {
        return fakeSession;
    },
    bus_get(
        busType: number,
        cancellable: { cancelled: boolean } | null,
        callback: (sourceObject: unknown, res: unknown) => void,
    ): void {
        gjsFake.logindBusGets.push({ busType, cancellable });
        queueMicrotask((): void => {
            if (cancellable?.cancelled === true) {
                callback(null, new Error("bus_get cancelled"));
            } else {
                callback(null, fakeSystemConnection);
            }
        });
    },
    bus_get_finish(res: unknown): unknown {
        if (res instanceof Error) {
            throw res;
        }
        return res;
    },
    BusNameWatcherFlags: { NONE: 0, ALLOW_REPLACEMENT: 1, REPLACE: 2 },
    bus_watch_name_on_connection(
        _connection: unknown,
        name: string,
        _flags: number,
        appeared: (connection: unknown, name: string, owner: string) => void,
        vanished: (connection: unknown, name: string) => void,
    ): number {
        return recordLogindWatch(name, appeared, vanished);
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
