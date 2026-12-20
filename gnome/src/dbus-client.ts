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
export const PLANNER_RESTORE_METHOD = "RestoreShortcutPreimage";
// GNOME adapter signal (broker `capture_pause_changed`): emitted on
// lease transitions to every listener, and unicast once to a newly
// joined selected GNOME unique owner before its accepted handshake
// reply. The payload is one boolean (`(b)`): true while a capture
// lease pauses shortcut grabbing.
export const PLANNER_CAPTURE_PAUSE_SIGNAL = "CapturePauseChanged";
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
    // Real Gio.DBusConnection signal subscription (optional here so
    // fakes without signal support stay structurally valid; the
    // transport feature-checks before subscribing and never
    // fabricates pause state without it). Callback shape matches
    // GJS: (connection, senderName, objectPath, interfaceName,
    // memberName, parameters).
    signal_subscribe?(
        sender: string,
        interfaceName: string,
        memberName: string,
        objectPath: string,
        arg0: string | null,
        flags: number,
        callback: (
            connection: unknown,
            senderName: string,
            objectPath: string,
            interfaceName: string,
            memberName: string,
            parameters: unknown,
        ) => void,
    ): number;
    signal_unsubscribe?(subscriptionId: number): void;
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
    | "not-ready"
    | "unauthorized"
    | "unsupported";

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
    // GNOME-only void route (`RestoreShortcutPreimage`, broker
    // `shortcut_preimage.rs`): async, directed at the watcher-pinned
    // unique planner owner with NO_AUTO_START and a null (never
    // self-cancelled) cancellable. Resolves only on a real reply;
    // broker refusals (unauthorized when the caller is not the
    // current selected Shell owner, unsupported off GNOME,
    // unavailable when the ledger cannot be restored) reject with
    // the classified kind. No owner means no call is issued at all:
    // the broker is never auto-started for a restore.
    restoreShortcutPreimage(): Promise<void>;
    // GN5 lifecycle hint (`DiscoverWorld`, "(s)" payload): async,
    // directed at the watcher-pinned unique planner owner with
    // NO_AUTO_START and a null (never self-cancelled) cancellable.
    // Untracked: cancelInFlight()/dispose() never cancel it, so a
    // hint fired during teardown still settles on its reply.
    // Resolves with the raw reply string (correlation is the
    // caller's job); broker/D-Bus refusals reject with the
    // classified kind. No owner means no call is issued at all.
    sendLifecycleHint(payload: string): Promise<string>;
    // Exact-owner `CapturePauseChanged(bool)` subscription. The
    // signal filter pins the watcher-vouched unique planner owner
    // (never the well-known name), is (re)installed synchronously
    // whenever that owner or its connection changes, and deliveries
    // from any other sender are dropped. Listeners registered
    // before the owner appears subscribe the moment it does, so a
    // caller that subscribes before its handshake still receives
    // the broker's joining unicast. Returns an idempotent
    // unsubscribe. Without connection signal support no delivery
    // ever happens (pause state is never fabricated).
    watchCapturePause(onChanged: (paused: boolean) => void): () => void;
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
    // Planner1 route errors carry their kind in the D-Bus error name
    // (e.g. `com.omnitiler.Planner1.Unauthorized`); keep the restore
    // route's refusal reasons distinct instead of collapsing them
    // into unavailable. Fixed messages only, never payload echoes.
    if (lower.includes("unauthorized")) {
        return new GnomeTransportError("unauthorized", "caller unauthorized");
    }
    if (lower.includes("unsupportedoperation") || lower.includes("unsupported operation")) {
        return new GnomeTransportError("unsupported", "operation unsupported");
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

// The capture-pause reply payload is a "(b)" GLib.Variant:
// deep_unpack() yields [boolean] directly; shallower surfaces yield
// child variants. Unwrap a bounded number of levels through the
// checked accessors only, and refuse anything that is not exactly
// one boolean (a malformed delivery must never move pause state).
function boolFromResult(result: unknown): boolean {
    if (result === null || typeof result !== "object") {
        throw new GnomeTransportError("malformed", "signal payload is not a D-Bus result");
    }
    let current: unknown = variantUnpacked(result as GlibVariantLike);
    for (let depth = 0; depth < 4; depth += 1) {
        if (typeof current === "boolean") {
            return current;
        }
        if (Array.isArray(current)) {
            if (current.length !== 1) {
                break;
            }
            current = current[0];
            continue;
        }
        if (current !== null && typeof current === "object") {
            const variant = current as GlibVariantLike;
            if (typeof variant.unpack === "function" || typeof variant.deep_unpack === "function") {
                current = variantUnpacked(variant);
                continue;
            }
        }
        break;
    }
    throw new GnomeTransportError("malformed", "signal payload is not a boolean");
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

    // Exact-owner capture-pause interest. The signal filter pins the
    // watcher-vouched unique planner owner at subscribe time and is
    // synchronously reinstalled whenever owner/connection changes,
    // so the broker's joining unicast (sent before the handshake
    // reply) reaches a pre-handshake subscriber and no impostor
    // sender is ever listened to.
    const capturePauseListeners = new Set<(paused: boolean) => void>();
    let capturePauseSub: {
        readonly id: number;
        readonly owner: string;
        readonly connection: GioDbusConnectionLike;
    } | null = null;

    const dropCapturePauseSubscription = (): void => {
        const sub = capturePauseSub;
        capturePauseSub = null;
        if (sub !== null) {
            try {
                sub.connection.signal_unsubscribe?.(sub.id);
            } catch (error) {
                void error;
            }
        }
    };

    const syncCapturePauseSubscription = (): void => {
        if (disposed || capturePauseListeners.size === 0) {
            dropCapturePauseSubscription();
            return;
        }
        const watcher = watchers.get(service);
        const owner = watcher?.owner ?? null;
        const conn = watcher?.connection ?? null;
        if (
            capturePauseSub !== null &&
            (capturePauseSub.owner !== owner || capturePauseSub.connection !== conn)
        ) {
            dropCapturePauseSubscription();
        }
        if (owner === null || conn === null || typeof conn.signal_subscribe !== "function") {
            return;
        }
        if (
            capturePauseSub !== null &&
            capturePauseSub.owner === owner &&
            capturePauseSub.connection === conn
        ) {
            return;
        }
        let id: number;
        try {
            id = conn.signal_subscribe(
                owner,
                interfaceName,
                PLANNER_CAPTURE_PAUSE_SIGNAL,
                objectPath,
                null,
                0,
                (_connection, senderName, _path, iface, member, parameters) => {
                    if (disposed || senderName !== owner) {
                        return;
                    }
                    if (iface !== interfaceName || member !== PLANNER_CAPTURE_PAUSE_SIGNAL) {
                        return;
                    }
                    if (watchers.get(service)?.owner !== owner) {
                        return;
                    }
                    let paused: boolean;
                    try {
                        paused = boolFromResult(parameters);
                    } catch (error) {
                        void error;
                        return;
                    }
                    for (const listener of [...capturePauseListeners]) {
                        try {
                            listener(paused);
                        } catch (error) {
                            void error;
                        }
                    }
                },
            );
        } catch (error) {
            void error;
            return;
        }
        capturePauseSub = { id, owner, connection: conn };
    };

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
                    // Install the exact-owner pause filter BEFORE any
                    // appeared subscriber can start a handshake.
                    if (name === service) {
                        syncCapturePauseSubscription();
                    }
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
                    if (name === service) {
                        dropCapturePauseSubscription();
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

    // Shared untracked call shape (restore + GN5 lifecycle hint):
    // watcher-pinned unique owner, NO_AUTO_START, null cancellable
    // (never a self-cancelled handle, never in `inFlight`, so
    // cancelInFlight/dispose cannot cancel it), single Gio timeout.
    // No owner means no call is issued at all.
    const callUntracked = (
        method: string,
        makeParameters: (glib: GlibModuleLike) => unknown,
        unpackReply: (finished: unknown) => string,
    ): Promise<string> => {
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
        let settled = false;
        const finish = (reply: string): void => {
            if (settled) {
                return;
            }
            settled = true;
            resolve(reply);
        };
        const fail = (error: GnomeTransportError): void => {
            if (settled) {
                return;
            }
            settled = true;
            reject(error);
        };
        try {
            const parameters = makeParameters(mods.glib);
            conn.call(
                owner,
                objectPath,
                interfaceName,
                method,
                parameters,
                null,
                mods.gio.DBusCallFlags.NO_AUTO_START,
                PLANNER_CALL_TIMEOUT_MS,
                null,
                (_connection: unknown, result: unknown) => {
                    if (settled) {
                        return;
                    }
                    try {
                        finish(unpackReply(conn.call_finish(result)));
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
    };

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
        restoreShortcutPreimage(): Promise<void> {
            // Never auto-start the broker for a restore: without a
            // watcher-vouched owner there is nobody trusted to ask,
            // and no call is issued (callUntracked guarantees it).
            return callUntracked(
                PLANNER_RESTORE_METHOD,
                (glib) => new glib.Variant("()", []),
                () => "",
            ).then(() => undefined);
        },
        sendLifecycleHint(payload: string): Promise<string> {
            if (utf8ByteLength(payload) > WORLD_MAX_REQUEST_BYTES) {
                return Promise.reject(new GnomeTransportError("oversized", "request exceeds size bound"));
            }
            return callUntracked(
                PLANNER_DISCOVER_METHOD,
                (glib) => new glib.Variant("(s)", [payload]),
                (finished) => unpackStringResult(finished as GlibVariantLike),
            );
        },
        watchCapturePause(onChanged: (paused: boolean) => void): () => void {
            if (disposed) {
                return () => undefined;
            }
            capturePauseListeners.add(onChanged);
            syncCapturePauseSubscription();
            let live = true;
            return () => {
                if (!live) {
                    return;
                }
                live = false;
                capturePauseListeners.delete(onChanged);
                syncCapturePauseSubscription();
            };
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
            dropCapturePauseSubscription();
            capturePauseListeners.clear();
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
