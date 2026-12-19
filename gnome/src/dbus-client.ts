// Async Gio.DBus transport for the GNOME planner-service client.
// Single JSON string payloads on com.omnitiler.Planner1, matching the
// broker's D-Bus surface exactly (service/object/interface/methods in
// crates/tiler-broker/src/planner_service.rs). This module owns only
// the bus: it watches the planner well-known name, pins the unique
// owner and the connection that appeared callback handed it, and
// directs every call at that unique owner. There is no bus_get_sync
// here: the connection always comes from the watcher, so a call can
// never race a same-name impostor the watcher has not vouched for.
//
// Variant construction is GLib's, not Gio's: the factory takes `gio`
// and `glib` separately (the shell entry injects both from its own
// gi:// imports; the legacy imports.gi shape is probed at factory
// time only, never at module load). Each call mints a real
// Gio.Cancellable that the transport tracks; owner vanish, owner
// change, cancelInFlight, or dispose cancels every tracked call.
// Nothing monkeypatches a caller's handle: timeouts are the single
// Gio timeout_msec stack (2 s data / 25 s parked wait), and
// cancellation is transport-scoped. Node tests inject fakes that
// mirror the real GJS surface (is_cancelled() as a method, GLib
// Variant with deep_unpack(), callback result + call_finish).

import { WORLD_MAX_REQUEST_BYTES, utf8ByteLength } from "../../ts/world-client/src/index";

// Promise.withResolvers is ES2024; the extension targets older libs
// (and GJS) while node tests run a newer runtime. One typed boundary.
interface PromiseResolvers<T> {
    readonly promise: Promise<T>;
    readonly resolve: (value: T) => void;
    readonly reject: (reason?: unknown) => void;
}

function promiseResolvers<T>(): PromiseResolvers<T> {
    const host = Promise as PromiseConstructor & {
        withResolvers?: <U>() => PromiseResolvers<U>;
    };
    if (typeof host.withResolvers === "function") {
        return host.withResolvers<T>();
    }
    let resolveFn: (value: T) => void = () => undefined;
    let rejectFn: (reason?: unknown) => void = () => undefined;
    const promise = new Promise<T>((resolve, reject) => {
        resolveFn = resolve;
        rejectFn = reject;
    });
    return { promise, resolve: resolveFn, reject: rejectFn };
}

export const PLANNER_SERVICE = "com.omnitiler.Planner";
export const PLANNER_OBJECT = "/com/omnitiler/Planner";
export const PLANNER_INTERFACE = "com.omnitiler.Planner1";
export const PLANNER_DISCOVER_METHOD = "DiscoverWorld";
export const PLANNER_DESCRIBE_METHOD = "DescribeWorld";
export const PLANNER_WAIT_METHOD = "WaitWorldWake";
export const PLANNER_TRUSTED_OWNER = "org.gnome.Shell";

// Short calls bound at the KWin-proven 2 s shape; the parked wait is a
// long-held call bounded by the idle server lease (20 s) plus margin,
// under the 25 s libdbus default deadline recorded broker-side.
export const PLANNER_CALL_TIMEOUT_MS = 2000;
export const PLANNER_WAIT_TIMEOUT_MS = 25000;

// Minimal structural surfaces, spelled exactly as GJS exposes them.
// GLib.Variant: deep_unpack() fully unwraps nested variants, unpack()
// yields child variants, get_string() only suits a string variant.
export interface GlibVariantLike {
    readonly deep: boolean;
    unpack(): unknown;
    deep_unpack?: () => unknown;
    get_string(): string;
}

export interface GlibModuleLike {
    readonly Variant: new (format: string, value: unknown) => GlibVariantLike;
}

// Real Gio.Cancellable: is_cancelled is a method, not a property.
export interface GioCancellableLike {
    cancel(): void;
    is_cancelled(): boolean;
}

export interface GioDbusConnectionLike {
    call(
        busName: string,
        objectPath: string,
        interfaceName: string,
        methodName: string,
        parameters: unknown,
        replyType: unknown,
        flags: number,
        timeoutMsec: number,
        cancellable: unknown,
        callback: (connection: unknown, result: unknown) => void,
    ): void;
    call_finish(result: unknown): unknown;
}

export interface GioModuleLike {
    readonly BusType: { SESSION: number };
    readonly DBusCallFlags: { NO_AUTO_START: number };
    readonly Cancellable: { new (): GioCancellableLike };
    bus_watch_name(
        busType: number,
        name: string,
        flags: number,
        appearedCallback: (connection: unknown, name: string, owner: string) => void,
        vanishedCallback: (connection: unknown, name: string) => void,
    ): number;
    bus_unwatch_name(id: number): void;
}

export interface GnomeTransportCallOptions {
    readonly timeoutMs?: number;
}

export type GnomeTransportErrorKind =
    | "busy"
    | "unavailable"
    | "timeout"
    | "cancelled"
    | "oversized"
    | "malformed"
    | "not-ready";

export class GnomeTransportError extends Error {
    readonly kind: GnomeTransportErrorKind;

    constructor(kind: GnomeTransportErrorKind, message: string) {
        super(message);
        this.name = "GnomeTransportError";
        this.kind = kind;
    }
}

export interface GnomeDbusTransport {
    call(method: string, payload: string, opts?: GnomeTransportCallOptions): Promise<string>;
    watchName(name: string, onAppeared: (owner: string) => void, onVanished: () => void): () => void;
    // Unique planner owner the watcher currently vouches for; null
    // when the name is unowned (or the transport is disposed). Calls
    // are directed at exactly this owner.
    readonly currentOwner: string | null;
    readonly ready: boolean;
    // Cancels every in-flight Gio call. Owner vanish/change, client
    // reset, and dispose all funnel here; no caller handle is ever
    // monkeypatched to achieve it.
    cancelInFlight(): void;
    // Unwatches every watched name, cancels in-flight calls, and
    // refuses all further calls unavailable. Idempotent.
    dispose(): void;
}

function errorText(error: unknown): string {
    if (error instanceof Error) {
        return error.message;
    }
    if (typeof error === "string") {
        return error;
    }
    return "";
}

// Broker D-Bus errors surface fixed tokens only (PlannerError variants);
// payload bytes never echo. Busy (single-flight contention) and
// unavailable stay distinct so the client never retries implicitly.
export function classifyGioError(error: unknown): GnomeTransportError {
    const text = errorText(error);
    const lower = text.toLowerCase();
    if (lower.includes("cancelled") || lower.includes("canceled")) {
        return new GnomeTransportError("cancelled", "call cancelled");
    }
    if (lower.includes("timed out") || lower.includes("timeout")) {
        return new GnomeTransportError("timeout", "call timed out");
    }
    if (lower.includes("busy")) {
        return new GnomeTransportError("busy", "planner is busy");
    }
    if (lower.includes("exceeds size bound")) {
        return new GnomeTransportError("oversized", "request exceeds size bound");
    }
    if (lower.includes("reply-invalid") || lower.includes("invalidreply")) {
        return new GnomeTransportError("malformed", "reply-invalid");
    }
    return new GnomeTransportError("unavailable", "service unavailable");
}

function variantUnpacked(variant: GlibVariantLike): unknown {
    if (typeof variant.deep_unpack === "function") {
        return variant.deep_unpack();
    }
    return variant.unpack();
}

// The reply is a "(s)" GLib.Variant: deep_unpack() yields [string]
// directly; shallower surfaces yield child variants. Unwrap a
// bounded number of levels through the checked accessors only.
function stringFromUnpacked(value: unknown): string {
    let current: unknown = value;
    for (let depth = 0; depth < 4; depth += 1) {
        if (typeof current === "string") {
            return current;
        }
        if (Array.isArray(current)) {
            current = current[0];
            continue;
        }
        if (current !== null && typeof current === "object") {
            const variant = current as GlibVariantLike;
            if (typeof variant.unpack === "function" || typeof variant.deep_unpack === "function") {
                current = variantUnpacked(variant);
                continue;
            }
            if (typeof variant.get_string === "function") {
                const text = variant.get_string();
                if (typeof text === "string") {
                    return text;
                }
            }
        }
        break;
    }
    throw new GnomeTransportError("malformed", "reply payload is not a string");
}

function unpackStringResult(result: unknown): string {
    if (result === null || typeof result !== "object") {
        throw new GnomeTransportError("malformed", "reply is not a D-Bus result");
    }
    const variant = result as GlibVariantLike;
    if (typeof variant.unpack !== "function" && typeof variant.deep_unpack !== "function") {
        throw new GnomeTransportError("malformed", "reply is not a D-Bus result");
    }
    return stringFromUnpacked(variantUnpacked(variant));
}

function safeIsCancelled(cancellable: GioCancellableLike): boolean {
    try {
        return cancellable.is_cancelled() === true;
    } catch (error) {
        void error;
        return false;
    }
}

export interface GioDbusTransportOptions {
    readonly gio?: GioModuleLike;
    readonly glib?: GlibModuleLike;
    readonly busType?: number;
    readonly service?: string;
    readonly object?: string;
    readonly interfaceName?: string;
}

interface Modules {
    readonly gio: GioModuleLike;
    readonly glib: GlibModuleLike;
}

interface WatchSubscriber {
    readonly appeared: (owner: string) => void;
    readonly vanished: () => void;
}

interface NameWatcher {
    readonly id: number;
    connection: GioDbusConnectionLike | null;
    owner: string | null;
    readonly subscribers: Set<WatchSubscriber>;
}

/**
 * Production Gio.DBus transport. Modules resolve in order: explicit
 * injection wins; otherwise the legacy GJS `imports.gi` shape is
 * probed lazily (first use, never module load, so importing this
 * file under node --test stays side-effect free). Missing modules
 * fail closed: calls refuse unavailable and no name is watched. The
 * planner watcher starts eagerly at factory time when modules
 * resolve, so `currentOwner` is meaningful before any subscription.
 */
export function createGioDbusTransport(options: GioDbusTransportOptions = {}): GnomeDbusTransport {
    const service = options.service ?? PLANNER_SERVICE;
    const objectPath = options.object ?? PLANNER_OBJECT;
    const interfaceName = options.interfaceName ?? PLANNER_INTERFACE;
    let gio: GioModuleLike | null = options.gio ?? null;
    let glib: GlibModuleLike | null = options.glib ?? null;
    let disposed = false;

    const watchers = new Map<string, NameWatcher>();
    const inFlight = new Set<GioCancellableLike>();

    const resolveModules = (): Modules | null => {
        if (gio !== null && glib !== null) {
            return { gio, glib };
        }
        const scope = globalThis as {
            imports?: { gi?: { Gio?: GioModuleLike; GLib?: GlibModuleLike } };
        };
        const gi = scope.imports?.gi;
        if (gio === null && gi?.Gio !== undefined && typeof gi.Gio.bus_watch_name === "function") {
            gio = gi.Gio;
        }
        if (glib === null && gi?.GLib !== undefined && typeof gi.GLib.Variant === "function") {
            glib = gi.GLib;
        }
        if (gio !== null && glib !== null) {
            return { gio, glib };
        }
        return null;
    };

    const cancelInFlight = (): void => {
        for (const cancellable of inFlight) {
            try {
                cancellable.cancel();
            } catch (error) {
                void error;
            }
        }
    };

    const ensureWatcher = (name: string): NameWatcher | null => {
        const existing = watchers.get(name);
        if (existing !== undefined) {
            return existing;
        }
        if (disposed) {
            return null;
        }
        const mods = resolveModules();
        if (mods === null) {
            return null;
        }
        const { gio: mod } = mods;
        let id: number;
        try {
            id = mod.bus_watch_name(
                options.busType ?? mod.BusType.SESSION,
                name,
                0,
                (connectionShape: unknown, _name: string, owner: string) => {
                    const watcher = watchers.get(name);
                    if (watcher === undefined || disposed) {
                        return;
                    }
                    const changed = watcher.owner !== null && watcher.owner !== owner;
                    watcher.connection = connectionShape as GioDbusConnectionLike;
                    watcher.owner = owner;
                    if (changed && name === service) {
                        cancelInFlight();
                    }
                    for (const subscriber of [...watcher.subscribers]) {
                        try {
                            subscriber.appeared(owner);
                        } catch (error) {
                            void error;
                        }
                    }
                },
                (_connectionShape: unknown, _name: string) => {
                    const watcher = watchers.get(name);
                    if (watcher === undefined || disposed) {
                        return;
                    }
                    watcher.connection = null;
                    watcher.owner = null;
                    if (name === service) {
                        cancelInFlight();
                    }
                    for (const subscriber of [...watcher.subscribers]) {
                        try {
                            subscriber.vanished();
                        } catch (error) {
                            void error;
                        }
                    }
                },
            );
        } catch (error) {
            void error;
            return null;
        }
        const watcher: NameWatcher = {
            id,
            connection: null,
            owner: null,
            subscribers: new Set<WatchSubscriber>(),
        };
        watchers.set(name, watcher);
        return watcher;
    };

    // Eager planner watch: currentOwner must be trustworthy before
    // the client subscribes or calls.
    ensureWatcher(service);

    const transport: GnomeDbusTransport = {
        get currentOwner(): string | null {
            if (disposed) {
                return null;
            }
            return watchers.get(service)?.owner ?? null;
        },
        get ready(): boolean {
            return transport.currentOwner !== null;
        },
        call(method: string, payload: string, opts: GnomeTransportCallOptions = {}): Promise<string> {
            const { promise, resolve, reject } = promiseResolvers<string>();
            if (disposed) {
                reject(new GnomeTransportError("unavailable", "service unavailable"));
                return promise;
            }
            const watcher = ensureWatcher(service);
            const mods = resolveModules();
            const owner = watcher?.owner ?? null;
            const conn = watcher?.connection ?? null;
            if (mods === null || owner === null || conn === null) {
                reject(new GnomeTransportError("unavailable", "service unavailable"));
                return promise;
            }
            if (utf8ByteLength(payload) > WORLD_MAX_REQUEST_BYTES) {
                reject(new GnomeTransportError("oversized", "request exceeds size bound"));
                return promise;
            }
            const timeoutMs = opts.timeoutMs ?? PLANNER_CALL_TIMEOUT_MS;
            const cancellable = new mods.gio.Cancellable();
            inFlight.add(cancellable);
            let settled = false;
            const finish = (reply: string): void => {
                if (settled) {
                    return;
                }
                settled = true;
                inFlight.delete(cancellable);
                resolve(reply);
            };
            const fail = (error: GnomeTransportError): void => {
                if (settled) {
                    return;
                }
                settled = true;
                inFlight.delete(cancellable);
                reject(error);
            };
            try {
                const parameters = new mods.glib.Variant("(s)", [payload]);
                conn.call(
                    owner,
                    objectPath,
                    interfaceName,
                    method,
                    parameters,
                    null,
                    mods.gio.DBusCallFlags.NO_AUTO_START,
                    timeoutMs,
                    cancellable,
                    (_connection: unknown, result: unknown) => {
                        if (settled) {
                            return;
                        }
                        if (safeIsCancelled(cancellable)) {
                            fail(new GnomeTransportError("cancelled", "call cancelled"));
                            return;
                        }
                        try {
                            const reply = conn.call_finish(result);
                            finish(unpackStringResult(reply));
                        } catch (error) {
                            if (error instanceof GnomeTransportError) {
                                fail(error);
                            } else {
                                fail(classifyGioError(error));
                            }
                        }
                    },
                );
            } catch (error) {
                fail(classifyGioError(error));
            }
            return promise;
        },
        watchName(name: string, onAppeared: (owner: string) => void, onVanished: () => void): () => void {
            if (disposed) {
                return () => undefined;
            }
            const watcher = ensureWatcher(name);
            if (watcher === null) {
                return () => undefined;
            }
            const subscriber: WatchSubscriber = { appeared: onAppeared, vanished: onVanished };
            watcher.subscribers.add(subscriber);
            // Real bus_watch_name reports an already-owned name on
            // registration; replay here so late subscribers see the
            // same edge exactly once.
            if (watcher.owner !== null) {
                try {
                    onAppeared(watcher.owner);
                } catch (error) {
                    void error;
                }
            }
            let live = true;
            return () => {
                if (!live) {
                    return;
                }
                live = false;
                watcher.subscribers.delete(subscriber);
            };
        },
        cancelInFlight,
        dispose(): void {
            if (disposed) {
                return;
            }
            disposed = true;
            cancelInFlight();
            const mods = resolveModules();
            for (const watcher of watchers.values()) {
                watcher.subscribers.clear();
                watcher.connection = null;
                watcher.owner = null;
                if (mods !== null) {
                    try {
                        mods.gio.bus_unwatch_name(watcher.id);
                    } catch (error) {
                        void error;
                    }
                }
            }
            watchers.clear();
        },
    };
    return transport;
}
