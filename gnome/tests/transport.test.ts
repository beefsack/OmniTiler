// Gio.DBus transport + thin client behavior against fakes that
// mirror the real GJS surface: GLib.Variant construction with
// nested unpack()/deep_unpack(), Gio.Cancellable.is_cancelled() as
// a method, bus_watch_name supplying the connection and unique
// owner, and callback results completed through call_finish. No
// real timers: delayed replies are flushed by hand, Gio deadlines
// arrive as D-Bus errors, and cancellation fires callbacks the way
// libdbus does.
import { describe, it } from "node:test";
import assert from "node:assert/strict";

import {
    buildWorldReportV4InnerJson,
    cmdToggleMaximize,
    type ApplicationIdentity,
    type HostCapabilities,
    type WorldCommand,
} from "../../ts/world-client/src/index";
import {
    PLANNER_CAPTURE_PAUSE_SIGNAL,
    PLANNER_DISCOVER_METHOD,
    PLANNER_RESTORE_METHOD,
    PLANNER_SERVICE,
    GnomeTransportError,
    classifyGioError,
    createGioDbusTransport,
    type GioCancellableLike,
    type GioDbusConnectionLike,
    type GioModuleLike,
    type GlibModuleLike,
    type GlibVariantLike,
    type GnomeDbusTransport,
} from "../src/dbus-client";
import { GnomeWorldClient } from "../src/world-client";

// Real GLib.Variant surface for the "(s)" tuple the transport
// builds: unpack() yields child variants, deep_unpack() unwraps to
// plain JS, get_string() only suits a string variant.
class FakeVariant implements GlibVariantLike {
    readonly deep = true;
    constructor(readonly format: string, readonly value: unknown) {}
    unpack(): unknown {
        if (this.format === "(s)") {
            const items = this.value as ReadonlyArray<unknown>;
            return items.map((item) => new FakeVariant("s", item));
        }
        return this.value;
    }
    deep_unpack(): unknown {
        return this.value;
    }
    get_string(): string {
        if (typeof this.value !== "string") {
            throw new Error("GLib.Variant.get_string: variant is not a string");
        }
        return this.value;
    }
}

class FakeCancellable implements GioCancellableLike {
    cancelledFlag = false;
    // Wired by FakeConnection when a call is issued with this
    // cancellable: libdbus fires the call callback on cancel.
    onCancel: (() => void) | null = null;
    is_cancelled(): boolean {
        return this.cancelledFlag;
    }
    cancel(): void {
        if (this.cancelledFlag) {
            return;
        }
        this.cancelledFlag = true;
        this.onCancel?.();
    }
}

interface WatchEntry {
    readonly name: string;
    readonly appeared: (connection: unknown, name: string, owner: string) => void;
    readonly vanished: (connection: unknown, name: string) => void;
    live: boolean;
}

interface PendingCall {
    readonly method: string;
    readonly body: string;
    readonly callback: (connection: unknown, result: unknown) => void;
}

type SignalCallback = (
    connection: unknown,
    senderName: string,
    objectPath: string,
    interfaceName: string,
    memberName: string,
    parameters: unknown,
) => void;

class FakeConnection implements GioDbusConnectionLike {
    handler: ((method: string, payload: string) => string) | null = null;
    // Test-only accessor (named boundary, not an inline cast): tests
    // reach the connection through the FakeGio that owns it.
    static of(gio: FakeGio): FakeConnection {
        return gio.connection;
    }
    delayReply = false;
    pending: PendingCall | null = null;
    lastBusName = "";
    lastCancellable: GioCancellableLike | null = null;
    lastTimeout = -1;
    lastFlags = -1;
    lastMethod = "";
    lastParametersFormat = "";
    // When set, the next RestoreShortcutPreimage call replies with
    // this D-Bus error text instead of invoking the handler.
    restoreError: string | null = null;
    readonly signalSubs = new Map<number, { sender: string; iface: string; member: string; path: string; cb: SignalCallback }>();
    readonly unsubscribed: number[] = [];
    private signalSeq = 0;

    signal_subscribe(
        sender: string,
        interfaceName: string,
        memberName: string,
        objectPath: string,
        _arg0: string | null,
        _flags: number,
        callback: SignalCallback,
    ): number {
        this.signalSeq += 1;
        const id = this.signalSeq;
        this.signalSubs.set(id, { sender, iface: interfaceName, member: memberName, path: objectPath, cb: callback });
        return id;
    }

    signal_unsubscribe(subscriptionId: number): void {
        this.unsubscribed.push(subscriptionId);
        this.signalSubs.delete(subscriptionId);
    }

    // Deliver a capture-pause shaped "(b)" signal to every live
    // subscription, claiming `sender` as the origin (the transport
    // under test must filter by exact owner itself).
    emitCapturePause(sender: string, paused: boolean): void {
        this.emitSignal(sender, new FakeVariant("(b)", [paused]));
    }

    emitSignal(sender: string, parameters: unknown): void {
        for (const sub of this.signalSubs.values()) {
            sub.cb(this, sender, sub.path, sub.iface, sub.member, parameters);
        }
    }

    call(
        busName: string,
        _objectPath: string,
        _interfaceName: string,
        methodName: string,
        parameters: unknown,
        _replyType: unknown,
        flags: number,
        timeoutMsec: number,
        cancellable: unknown,
        callback: (connection: unknown, result: unknown) => void,
    ): void {
        this.lastBusName = busName;
        this.lastFlags = flags;
        this.lastTimeout = timeoutMsec;
        this.lastCancellable = cancellable as GioCancellableLike;
        this.lastMethod = methodName;
        const variant = parameters as FakeVariant;
        this.lastParametersFormat = variant.format;
        const body = variant.format === "()"
            ? ""
            : (variant.deep_unpack() as [string])[0] as string;
        if (this.delayReply) {
            this.pending = { method: methodName, body, callback };
            // Untracked calls carry a null cancellable: nothing to
            // wire, and cancelInFlight must not settle them.
            if (cancellable !== null && cancellable !== undefined) {
                const fake = cancellable as FakeCancellable;
                fake.onCancel = () => {
                    if (this.pending?.callback === callback) {
                        this.pending = null;
                        callback(this, { error: "The operation was cancelled" });
                    }
                };
            }
            return;
        }
        if (methodName === PLANNER_RESTORE_METHOD) {
            if (this.restoreError !== null) {
                callback(this, { error: this.restoreError });
            } else {
                callback(this, { variant: new FakeVariant("()", []) });
            }
            return;
        }
        const reply = this.handler ? this.handler(methodName, body) : "";
        callback(this, { variant: new FakeVariant("(s)", [reply]) });
    }

    flushPending(): void {
        const pending = this.pending;
        this.pending = null;
        if (pending === null) {
            return;
        }
        const reply = this.handler ? this.handler(pending.method, pending.body) : "";
        pending.callback(this, { variant: new FakeVariant("(s)", [reply]) });
    }

    failPending(message: string): void {
        const pending = this.pending;
        this.pending = null;
        if (pending === null) {
            return;
        }
        pending.callback(this, { error: message });
    }

    call_finish(result: unknown): unknown {
        const handle = result as { variant?: unknown; error?: string } | null;
        if (handle !== null && typeof handle === "object") {
            if (typeof handle.error === "string") {
                throw new Error(handle.error);
            }
            if ("variant" in handle) {
                return handle.variant;
            }
        }
        return result;
    }
}

class FakeGio implements GioModuleLike {
    readonly BusType = { SESSION: 2 };
    readonly DBusCallFlags = { NO_AUTO_START: 1 };
    readonly Cancellable = FakeCancellable;
    calls: Array<{ method: string; payload: string }> = [];
    watches = new Map<string, WatchEntry>();
    private watchSeq = 0;

    constructor(readonly connection: FakeConnection) {}

    bus_watch_name(
        _busType: number,
        name: string,
        _flags: number,
        appearedCallback: WatchEntry["appeared"],
        vanishedCallback: WatchEntry["vanished"],
    ): number {
        this.watchSeq += 1;
        const id = this.watchSeq;
        this.watches.set(String(id), {
            name,
            appeared: appearedCallback,
            vanished: vanishedCallback,
            live: true,
        });
        return id;
    }

    bus_unwatch_name(id: number): void {
        const entry = this.watches.get(String(id));
        if (entry) {
            entry.live = false;
        }
    }

    appear(name: string, owner = ":1.42"): void {
        for (const entry of this.watches.values()) {
            if (entry.live && entry.name === name) {
                entry.appeared(this.connection, name, owner);
            }
        }
    }

    vanish(name: string): void {
        for (const entry of this.watches.values()) {
            if (entry.live && entry.name === name) {
                entry.vanished(this.connection, name);
            }
        }
    }
}

const FAKE_GLIB: GlibModuleLike = {
    Variant: FakeVariant,
};

const IDENTITY: ApplicationIdentity = { appId: null, executable: null, processId: null };

// Mirrors the shell entry's gnomeCapabilities(false, false): the
// actual supported GNOME surface (above unsupported, no pager, no
// shared roster), never an aspirational superset.
function capabilities(): HostCapabilities {
    return {
        hostOwned: true,
        equalCount: false,
        sharedNativeRoster: false,
        birthClear: true,
        nativeSelectorScope: "all-outputs",
        windowSuppression: false,
        stateNeutralSuppression: false,
        levelTriggeredVisibility: false,
        maximize: true,
        fullscreen: true,
        nativeSticky: true,
        above: false,
        warp: false,
        tiledFloatTransfer: false,
        detachedFullscreenView: false,
        nonOverlayPager: false,
        nativeDynamicRoster: false,
        clearFocus: true,
        attachedModalDialogs: true,
        // Catalogue-ordered union of every fact GNOME cannot
        // produce (encoder emits null; broker holds undeclared
        // null facts unreadable). See conformance suite note.
        unavailableFacts: ["privileged", "activationInhibited", "toolWindow", "owned", "executable", "processId", "activationPolicy", "layer", "shellSurface"],
    };
}

function innerReport(): string {
    const json = buildWorldReportV4InnerJson({
        screens: [
            {
                out: "out-a",
                full: { x: 0, y: 0, w: 1920, h: 1080 },
                work: { x: 0, y: 0, w: 1920, h: 1040 },
                complete: true,
                scale: 1,
                manufacturer: null,
                model: null,
                serial: null,
                connector: null,
            },
        ],
        windows: [
            {
                win: "win-a",
                out: "out-a",
                rectV4: { x: 0, y: 0, w: 800, h: 600 },
                hintsV4: { minW: null, minH: null, maxW: null, maxH: null },
                nativeWsV4: "native-a",
                resizable: true,
                above: null,
                below: null,
                fullScreenable: true,
                minimized: false,
                hidden: false,
                fullScreen: false,
                maximizeMode: 0,
                onAllDesktops: false,
                managed: true,
                wantsInput: true,
                transient: false,
                modal: false,
                transientFor: null,
                role: null,
                appId: null,
                processId: null,
                class: null,
                title: null,
                windowType: "normal",
            },
        ],
        closed: [],
        native: [{ out: "out-a", order: ["native-a"], current: "native-a", occupancy: [{ native: "native-a", count: 1 }] }],
        hostOwned: true,
        focusedGlobal: "win-a",
        foregroundKnown: true,
        complete: true,
        gesture: false,
        cursor: null,
        cursorHit: null,
        actionForeground: "win-a",
        actionCached: null,
        actionOutputs: ["out-a"],
        presentation: {
            foreground: "win-a",
            moveWindow: "",
            hiddenWorkspace: false,
            chordHeld: false,
            pagerOrder: ["native-a"],
            pagerFrames: [{ win: "win-a", live: { x: 0, y: 0, w: 800, h: 600 } }],
        },
        witness: null,
        creationAttempts: [],
        frameAttempts: [],
        memberAttempts: [],
        viewAttempts: [],
        stateAttempts: [],
        focusFeedbacks: [],
        intentRecords: [],
        focusChanges: null,
    });
    assert.ok(json !== null);
    return json;
}

// Bound v4 rejection wire shape (broker `bind_response` over the 5-key
// error): the exact 10-key body `parseWorldReply` admits on the
// capture/wait lanes.
function boundRejection(kind: string, message: string): string {
    return JSON.stringify({
        v: 4,
        outcome: "rejected",
        kind,
        message,
        gen: "w-test-1",
        source: "",
        nativeInvalid: "0",
        clock: "0",
        gestureAssoc: null,
        gestureSettledAssoc: null,
    });
}

function fakeBroker(opts?: { readonly inlineMode?: "match" | "short" | "absent" | "spurious" }): { gio: FakeGio; transport: GnomeDbusTransport } {
    const connection = new FakeConnection();
    const gio = new FakeGio(connection);
    let gen = "w-test-1";
    let counter = 0;
    const handler = (method: string, payload: string): string => {
        gio.calls.push({ method, payload });
        const body = JSON.parse(payload) as Record<string, unknown>;
        if (method === "DiscoverWorld") {
            if (body["type"] === "handshake") {
                counter += 1;
                gen = `w-test-${counter}`;
                return JSON.stringify({
                    type: "handshake-reply",
                    v: 4,
                    adapter: body["adapter"],
                    req: body["req"],
                    gen,
                    ready: false,
                    kind: "",
                });
            }
            if (body["type"] === "settings") {
                return JSON.stringify({
                    type: "settings-reply",
                    v: 4,
                    adapter: body["adapter"],
                    gen: body["gen"],
                    req: body["req"],
                    rev: body["rev"],
                    status: "accepted",
                    diagnostics: [],
                });
            }
            if (body["type"] === "suspend-for-lock" || body["type"] === "reset") {
                return JSON.stringify({
                    type: "lifecycle-reply",
                    v: 4,
                    adapter: body["adapter"],
                    req: body["req"],
                    gen: body["gen"],
                });
            }
            if (body["type"] === "resume") {
                counter += 1;
                return JSON.stringify({
                    type: "resume-reply",
                    v: 4,
                    adapter: body["adapter"],
                    req: body["req"],
                    gen: "w-resumed-1",
                    ready: false,
                    sourceFloor: "7",
                    clock: "9",
                    settingsRev: "3",
                    nativeRoster: ["native-a", "native-b"],
                });
            }
            return JSON.stringify({ v: 4, outcome: "rejected", kind: "malformed", message: "malformed", gen: "" });
        }
        if (method === "DescribeWorld") {
            counter += 1;
            const reply: Record<string, unknown> = {
                v: 4,
                adapter: body["adapter"],
                gen: body["gen"],
                req: body["source"],
                obs: String(counter),
                rev: "1",
                ready: true,
                consumed: false,
                scopes: [],
                workspaces: [],
                outputs: [],
                windows: [],
                transfers: [],
                focusRequest: null,
                dragPreview: null,
                gestureSettled: null,
                gestureAssoc: null,
                gestureSettledAssoc: null,
                operationSettled: [],
                switchSettled: [],
                diagnostics: [],
                nativeCreations: [],
                warpRequest: null,
                intentDesired: [],
                presentation: {
                    foreground: "win-a",
                    rev: "1",
                    border: {
                        visible: true,
                        reason: "",
                        subject: "win-a",
                        outsets: [3, 3, 3, 3],
                        width: 3,
                        radius: 6,
                        witness: { win: "win-a", obs: "1", frame: [8, 8, 800, 600], foreground: "win-a" },
                    },
                    underlay: { status: "hidden", reason: "no-group", baseRev: null },
                    pager: [],
                },
                source: body["source"],
                nativeInvalid: body["nativeInvalid"],
                clock: String(counter),
            };
            const sentInline = Array.isArray(body["inlineCommands"]) ? (body["inlineCommands"] as unknown[]).length : 0;
            const inlineMode = opts?.inlineMode ?? "match";
            if (sentInline > 0 && inlineMode === "match") {
                reply["inlineResults"] = Array.from({ length: sentInline }, () => ({ outcome: "ready", result: null }));
            } else if (sentInline > 0 && inlineMode === "short") {
                reply["inlineResults"] = Array.from({ length: Math.max(1, sentInline - 1) }, () => ({ outcome: "not-run" }));
            } else if (sentInline === 0 && inlineMode === "spurious") {
                reply["inlineResults"] = [{ outcome: "not-run" }];
            }
            return JSON.stringify(reply);
        }
        if (method === "WaitWorldWake") {
            return JSON.stringify({ v: 4, outcome: "wake", gen: body["gen"], cursor: "7" });
        }
        return JSON.stringify({ v: 4, outcome: "rejected", kind: "unknown-value", message: "unknown", gen: "" });
    };
    connection.handler = handler;
    const transport = createGioDbusTransport({ gio, glib: FAKE_GLIB });
    gio.appear(PLANNER_SERVICE);
    return { gio, transport };
}

// Hand-rolled transport with manually settled DescribeWorld calls:
// the flight-token regression needs an old capture to settle AFTER
// a newer one has started, which the single-slot fake connection
// cannot interleave.
class StubTransport implements GnomeDbusTransport {
    readonly currentOwner: string | null = ":1.stub";
    readonly ready = true;
    private readonly describes: Array<{
        payload: string;
        resolve: (reply: string) => void;
        reject: (error: Error) => void;
    }> = [];
    private readonly intents: Array<{
        resolve: (reply: string) => void;
        reject: (error: Error) => void;
    }> = [];
    private handshakeSeq = 0;

    call(method: string, payload: string): Promise<string> {
        const body = JSON.parse(payload) as Record<string, unknown>;
        if (method === "DiscoverWorld" && body["type"] === "handshake") {
            this.handshakeSeq += 1;
            return Promise.resolve(JSON.stringify({
                type: "handshake-reply",
                v: 4,
                adapter: body["adapter"],
                req: body["req"],
                gen: `gen-stub-${this.handshakeSeq}`,
                ready: false,
                kind: "",
            }));
        }
        if (method === "ReadFloatIntent" || method === "WriteFloatIntent") {
            const resolvers = Promise.withResolvers<string>();
            this.intents.push({ resolve: resolvers.resolve, reject: resolvers.reject });
            return resolvers.promise;
        }
        if (method === "DiscoverWorld" && body["type"] === "settings") {
            return Promise.resolve(JSON.stringify({
                type: "settings-reply",
                v: 4,
                adapter: body["adapter"],
                gen: body["gen"],
                req: body["req"],
                rev: body["rev"],
                status: "accepted",
                diagnostics: [],
            }));
        }
        if (method === "DescribeWorld") {
            let resolveFn: (reply: string) => void = () => undefined;
            let rejectFn: (error: Error) => void = () => undefined;
            const promise = new Promise<string>((resolve, reject) => {
                resolveFn = resolve;
                rejectFn = reject;
            });
            this.describes.push({ payload, resolve: resolveFn, reject: rejectFn });
            return promise;
        }
        return Promise.reject(new Error(`unexpected method ${method}`));
    }

    watchName(): () => void {
        return () => undefined;
    }

    watchCapturePause(): () => void {
        return () => undefined;
    }

    restoreShortcutPreimage(): Promise<void> {
        return Promise.reject(new GnomeTransportError("unavailable", "service unavailable"));
    }

    sendLifecycleHint(): Promise<string> {
        return Promise.reject(new GnomeTransportError("unavailable", "service unavailable"));
    }

    cancelInFlight(): void {}

    dispose(): void {}

    failDescribe(index: number, error: Error): void {
        const entry = this.describes[index];
        assert.ok(entry !== undefined);
        entry.reject(error);
    }

    failIntent(index: number, error: Error): void {
        const entry = this.intents[index];
        assert.ok(entry !== undefined);
        entry.reject(error);
    }

    resolveDescribe(index: number): void {
        const entry = this.describes[index];
        assert.ok(entry !== undefined);
        const body = JSON.parse(entry.payload) as Record<string, unknown>;
        entry.resolve(JSON.stringify({
            v: 4,
            adapter: body["adapter"],
            gen: body["gen"],
            req: body["source"],
            obs: "1",
            rev: "1",
            ready: true,
            consumed: false,
            scopes: [],
            workspaces: [],
            outputs: [],
            windows: [],
            transfers: [],
            focusRequest: null,
            dragPreview: null,
            gestureSettled: null,
            gestureAssoc: null,
            gestureSettledAssoc: null,
            operationSettled: [],
            switchSettled: [],
            diagnostics: [],
            nativeCreations: [],
            warpRequest: null,
            intentDesired: [],
            presentation: {
                foreground: "win-a",
                rev: "1",
                border: {
                    visible: true,
                    reason: "",
                    subject: "win-a",
                    outsets: [3, 3, 3, 3],
                    width: 3,
                    radius: 6,
                    witness: { win: "win-a", obs: "1", frame: [8, 8, 800, 600], foreground: "win-a" },
                },
                underlay: { status: "hidden", reason: "no-group", baseRev: null },
                pager: [],
            },
            source: body["source"],
            nativeInvalid: body["nativeInvalid"],
            clock: "1",
        }));
    }
}

describe("gio transport classification", () => {
    it("maps busy/unavailable/timeout/cancelled without echoing payloads", () => {
        assert.equal(classifyGioError(new Error("planner is busy")).kind, "busy");
        assert.equal(classifyGioError(new Error("Gio.DBusError: timed out")).kind, "timeout");
        assert.equal(classifyGioError(new Error("operation cancelled")).kind, "cancelled");
        assert.equal(classifyGioError(new Error("request exceeds size bound")).kind, "oversized");
        assert.equal(
            classifyGioError(new Error("GDBus.Error:com.omnitiler.Planner1.Unauthorized: ")).kind,
            "unauthorized",
        );
        assert.equal(
            classifyGioError(new Error("GDBus.Error:com.omnitiler.Planner1.UnsupportedOperation: ")).kind,
            "unsupported",
        );
        const secret = classifyGioError(new Error("leak SECRET-PAYLOAD"));
        assert.equal(secret.message.includes("SECRET"), false);
    });

    it("calls the watched unique owner with NO_AUTO_START and the wait timeout", async () => {
        const { gio, transport } = fakeBroker();
        const reply = await transport.call("WaitWorldWake", "{}", { timeoutMs: 25000 });
        const parsed = JSON.parse(reply) as { outcome?: unknown };
        assert.equal(parsed.outcome, "wake");
        const connection = FakeConnection.of(gio);
        assert.equal(connection.lastBusName, ":1.42");
        assert.equal(connection.lastFlags, 1);
        assert.equal(connection.lastTimeout, 25000);
    });

    it("refuses calls before the planner appears, sending nothing", async () => {
        const connection = new FakeConnection();
        connection.handler = () => "{}";
        const gio = new FakeGio(connection);
        const transport = createGioDbusTransport({ gio, glib: FAKE_GLIB });
        assert.equal(transport.currentOwner, null);
        assert.equal(transport.ready, false);
        await assert.rejects(
            transport.call("DiscoverWorld", "{}"),
            (error: unknown) => error instanceof Error && "kind" in error && (error as { kind: unknown }).kind === "unavailable",
        );
        assert.equal(gio.calls.length, 0);
        transport.dispose();
    });

    it("cancels in-flight calls when the owner vanishes", async () => {
        const { gio, transport } = fakeBroker();
        const connection = FakeConnection.of(gio);
        connection.delayReply = true;
        const pending = transport.call("WaitWorldWake", "{}", { timeoutMs: 25000 });
        gio.vanish(PLANNER_SERVICE);
        await assert.rejects(
            pending,
            (error: unknown) => error instanceof Error && "kind" in error && (error as { kind: unknown }).kind === "cancelled",
        );
        assert.equal(connection.lastCancellable?.is_cancelled(), true);
        assert.equal(transport.currentOwner, null);
        transport.dispose();
    });

    it("cancels in-flight calls when the owner is replaced without a vanish", async () => {
        const { gio, transport } = fakeBroker();
        const connection = FakeConnection.of(gio);
        connection.delayReply = true;
        const pending = transport.call("WaitWorldWake", "{}", { timeoutMs: 25000 });
        // Direct replacement: appeared with a new owner, no vanish first.
        gio.appear(PLANNER_SERVICE, ":1.99");
        await assert.rejects(
            pending,
            (error: unknown) => error instanceof Error && "kind" in error && (error as { kind: unknown }).kind === "cancelled",
        );
        assert.equal(connection.lastCancellable?.is_cancelled(), true);
        assert.equal(transport.currentOwner, ":1.99");
        transport.dispose();
    });
});

describe("thin client over fake gio", () => {
    it("handshakes, settings, captures, and parks a wake", async () => {
        const { transport } = fakeBroker();
        let appeared = 0;
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
            onPlannerAppeared: () => {
                appeared += 1;
            },
        });
        const hs = await client.handshake();
        assert.equal(hs.status, "ok");
        const st = await client.settings([["gap", 8]]);
        assert.equal(st.status, "ok");
        const cap = await client.capture(innerReport());
        assert.equal(cap.status, "ok", JSON.stringify(cap));
        if (cap.status === "ok") {
            assert.equal(cap.value.clock, "2");
            assert.equal(client.brokerClock, "2");
        }
        const wait = await client.waitWake();
        assert.equal(wait.status, "ok", JSON.stringify(wait));
        if (wait.status === "ok" && wait.value.outcome === "wake") {
            assert.equal(wait.value.cursor, "7");
        }
        client.dispose();
    });

    it("refuses handshake locally while no planner owner is vouched for", async () => {
        const connection = new FakeConnection();
        const gio = new FakeGio(connection);
        let sent = 0;
        connection.handler = () => {
            sent += 1;
            return "{}";
        };
        const transport = createGioDbusTransport({ gio, glib: FAKE_GLIB });
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
        });
        const hs = await client.handshake();
        assert.equal(hs.status, "transport");
        if (hs.status === "transport") {
            assert.equal(hs.kind, "unavailable");
        }
        assert.equal(sent, 0);
        client.dispose();
    });

    it("surfaces the Gio deadline as timeout and exact-resends the retained bytes", async () => {
        const { gio, transport } = fakeBroker();
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
        });
        assert.equal((await client.handshake()).status, "ok");
        assert.equal((await client.settings([["gap", 8]])).status, "ok");
        const connection = FakeConnection.of(gio);
        connection.delayReply = true;
        const pending = client.capture(innerReport());
        connection.delayReply = false;
        connection.failPending("Gio.DBusError: timed out");
        const outcome = await pending;
        assert.equal(outcome.status, "transport");
        if (outcome.status === "transport") {
            assert.equal(outcome.kind, "timeout");
        }
        const resent = await client.resendLastCapture();
        assert.equal(resent.status, "ok", JSON.stringify(resent));
        client.dispose();
    });

    it("marks a replay stale when native input lands between timeout and resend", async () => {
        const { gio, transport } = fakeBroker();
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
        });
        assert.equal((await client.handshake()).status, "ok");
        assert.equal((await client.settings([["gap", 8]])).status, "ok");
        const connection = FakeConnection.of(gio);
        connection.delayReply = true;
        const pending = client.capture(innerReport());
        connection.delayReply = false;
        connection.failPending("Gio.DBusError: timed out");
        const timedOut = await pending;
        assert.equal(timedOut.status, "transport");
        if (timedOut.status === "transport") {
            assert.equal(timedOut.kind, "timeout");
        }
        // Native input lands AFTER the lost capture, BEFORE replay:
        // the replayed reply (watermark "0") must read stale against
        // the retained original watermark, not the replay-time floor.
        assert.equal(client.noteNativeInvalid("5"), true);
        const resent = await client.resendLastCapture();
        assert.equal(resent.status, "ok", JSON.stringify(resent));
        if (resent.status === "ok") {
            assert.equal(resent.value.staleReply, true, "invalidation between timeout and replay supersedes the reply");
        }
        client.dispose();
    });

    it("refuses a reply whose watermark does not echo the sent capture", async () => {
        const { gio, transport } = fakeBroker();
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
        });
        assert.equal((await client.handshake()).status, "ok");
        assert.equal((await client.settings([["gap", 8]])).status, "ok");
        const connection = FakeConnection.of(gio);
        const original = connection.handler;
        assert.ok(original !== null);
        connection.handler = (method: string, payload: string): string => {
            const reply = JSON.parse(original(method, payload)) as Record<string, unknown>;
            if (method === "DescribeWorld") {
                reply["nativeInvalid"] = "99";
            }
            return JSON.stringify(reply);
        };
        const bad = await client.capture(innerReport());
        assert.equal(bad.status, "transport", JSON.stringify(bad));
        if (bad.status === "transport") {
            assert.equal(bad.kind, "malformed");
        }
        assert.equal(client.brokerClock, null, "wrong-watermark reply advances no clock");
        connection.handler = original;
        const fresh = await client.capture(innerReport());
        assert.equal(fresh.status, "ok", JSON.stringify(fresh));
        client.dispose();
    });

    it("a late-settling cancelled capture cannot clear a newer flight", async () => {
        const stub = new StubTransport();
        const client = new GnomeWorldClient({
            transport: stub,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
        });
        assert.equal((await client.handshake()).status, "ok");
        assert.equal((await client.settings([["gap", 8]])).status, "ok");
        const first = client.capture(innerReport());
        client.reset("test-reset");
        assert.equal((await client.handshake()).status, "ok");
        assert.equal((await client.settings([["gap", 8]])).status, "ok");
        const second = client.capture(innerReport());
        // The pre-reset capture settles late (cancelled class at the
        // transport); its release must not free the newer flight.
        stub.failDescribe(0, new GnomeTransportError("timeout", "call timed out"));
        const firstOutcome = await first;
        assert.equal(firstOutcome.status, "transport");
        if (firstOutcome.status === "transport") {
            assert.equal(firstOutcome.kind, "superseded");
        }
        const third = await client.capture(innerReport());
        assert.equal(third.status, "transport");
        if (third.status === "transport") {
            assert.equal(third.kind, "busy", "newer flight still owns the single-flight slot");
        }
        stub.resolveDescribe(1);
        const secondOutcome = await second;
        assert.equal(secondOutcome.status, "ok", JSON.stringify(secondOutcome));
        client.dispose();
    });

    it("R1: a stale intent rejection after a same-owner re-handshake never notifies", async () => {
        const stub = new StubTransport();
        const failures: Array<readonly [string, string]> = [];
        const client = new GnomeWorldClient({
            transport: stub,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
            onTransportFailure: (method: string, kind: string): void => {
                failures.push([method, kind]);
            },
        });
        assert.equal((await client.handshake()).status, "ok");
        assert.equal(client.generation, "gen-stub-1");
        const stale = client.callIntentRequest("WriteFloatIntent", "{}");
        // Same owner, no reset: the second handshake adopts gen-2
        // with no epoch bump, so only a generation fence can stop
        // the gen-1 intent flight releasing gen-2 authority.
        assert.equal((await client.handshake()).status, "ok");
        assert.equal(client.generation, "gen-stub-2");
        stub.failIntent(0, new GnomeTransportError("timeout", "call timed out"));
        await assert.rejects(
            stale,
            (error: unknown) => error instanceof GnomeTransportError && error.kind === "timeout",
        );
        assert.deepEqual(failures, [], "obsolete gen-1 intent rejection must not notify under gen-2");
        // A rejection sent under the current generation still notifies.
        const current = client.callIntentRequest("ReadFloatIntent", "{}");
        stub.failIntent(1, new GnomeTransportError("timeout", "call timed out"));
        await assert.rejects(
            current,
            (error: unknown) => error instanceof GnomeTransportError && error.kind === "timeout",
        );
        assert.deepEqual(failures, [["ReadFloatIntent", "timeout"]]);
        client.dispose();
    });

    it("reset cancels a parked wait through the transport", async () => {
        const { gio, transport } = fakeBroker();
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
        });
        assert.equal((await client.handshake()).status, "ok");
        const connection = FakeConnection.of(gio);
        connection.delayReply = true;
        const pending = client.waitWake();
        client.reset("test-reset");
        connection.delayReply = false;
        const outcome = await pending;
        assert.equal(outcome.status, "transport");
        if (outcome.status === "transport") {
            assert.equal(outcome.kind, "superseded");
        }
        assert.equal(connection.lastCancellable?.is_cancelled(), true);
        client.dispose();
    });

    it("resets on planner vanish and trusted-owner loss, notifying once per bind", async () => {
        const { gio, transport } = fakeBroker();
        let lost = 0;
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
            onSessionLost: () => {
                lost += 1;
            },
        });
        assert.equal((await client.handshake()).status, "ok");
        assert.equal(client.bound, true);
        gio.vanish(PLANNER_SERVICE);
        assert.equal(client.bound, false);
        assert.equal(lost, 1);
        gio.vanish("org.gnome.Shell");
        assert.equal(lost, 1, "vanishes while unbound stay silent");
        gio.appear(PLANNER_SERVICE, ":1.99");
        assert.equal((await client.handshake()).status, "ok");
        gio.vanish("org.gnome.Shell");
        assert.equal(client.bound, false);
        assert.equal(lost, 2, "a fresh bind earns a fresh loss notification");
        client.dispose();
    });

    it("resets on a wait generation-mismatch, retiring the old authority", async () => {
        const { gio, transport } = fakeBroker();
        let lost = 0;
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
            onSessionLost: () => {
                lost += 1;
            },
        });
        assert.equal((await client.handshake()).status, "ok");
        assert.equal((await client.settings([["gap", 8]])).status, "ok");
        const connection = FakeConnection.of(gio);
        const original = connection.handler;
        assert.ok(original !== null);
        connection.handler = (method: string, payload: string): string => {
            if (method === "WaitWorldWake") {
                // The broker rotated under the parked wait: stranded
                // waiters complete immediately with this rejection.
                return boundRejection("generation-mismatch", "generation mismatch");
            }
            return original(method, payload);
        };
        const wait = await client.waitWake();
        assert.equal(wait.status, "rejected", JSON.stringify(wait));
        if (wait.status === "rejected") {
            assert.equal(wait.kind, "generation-mismatch");
        }
        assert.equal(client.bound, false, "the old generation authority retires");
        assert.equal(client.generation, null);
        assert.equal(lost, 1, "the reset notifies session loss once");
        const callsBefore = gio.calls.length;
        const cap = await client.capture(innerReport());
        assert.equal(cap.status, "transport");
        if (cap.status === "transport") {
            assert.equal(cap.kind, "not-bound");
        }
        assert.equal(gio.calls.length, callsBefore, "nothing is sent under the dead generation");
        // Recovery needs no vanish: a fresh handshake binds anew.
        connection.handler = original;
        assert.equal((await client.handshake()).status, "ok");
        assert.equal(client.bound, true);
        assert.equal((await client.settings([["gap", 8]])).status, "ok");
        assert.equal((await client.capture(innerReport())).status, "ok");
        client.dispose();
    });

    it("keeps the bound generation on a non-generation-mismatch wait rejection", async () => {
        const { gio, transport } = fakeBroker();
        let lost = 0;
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
            onSessionLost: () => {
                lost += 1;
            },
        });
        assert.equal((await client.handshake()).status, "ok");
        const connection = FakeConnection.of(gio);
        const original = connection.handler;
        assert.ok(original !== null);
        connection.handler = (method: string, payload: string): string => {
            if (method === "WaitWorldWake") {
                return boundRejection("unknown-adapter", "unknown adapter");
            }
            return original(method, payload);
        };
        const wait = await client.waitWake();
        assert.equal(wait.status, "rejected", JSON.stringify(wait));
        if (wait.status === "rejected") {
            assert.equal(wait.kind, "unknown-adapter");
        }
        assert.equal(client.bound, true, "only generation-mismatch retires the authority");
        assert.equal(lost, 0);
        connection.handler = original;
        assert.equal((await client.waitWake()).status, "ok", "the wait lane still parks afterwards");
        client.dispose();
    });

    it("treats appeared-with-new-owner while bound as session loss, without a vanish", async () => {
        const { gio, transport } = fakeBroker();
        let lost = 0;
        let appeared = 0;
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
            onSessionLost: () => {
                lost += 1;
            },
            onPlannerAppeared: () => {
                appeared += 1;
            },
        });
        assert.equal((await client.handshake()).status, "ok");
        assert.equal(client.bound, true);
        // Construction replayed the already-present owner once; count
        // transitions from here.
        const appearedAtBind = appeared;
        // The bound owner re-announcing itself is inert.
        gio.appear(PLANNER_SERVICE, ":1.42");
        assert.equal(client.bound, true);
        assert.equal(lost, 0);
        assert.equal(appeared, appearedAtBind, "a same-owner duplicate is not an appearance");
        // Direct replacement: a new owner appears with no vanish first.
        gio.appear(PLANNER_SERVICE, ":1.99");
        assert.equal(client.bound, false, "the replacement retires the old authority immediately");
        assert.equal(lost, 1, "session loss notifies exactly once");
        assert.equal(appeared, appearedAtBind + 1, "the replacement fires planner-appeared for rebind");
        // Recovery binds to the replacement owner with no vanish owed.
        assert.equal((await client.handshake()).status, "ok");
        assert.equal(client.bound, true);
        assert.equal(transport.currentOwner, ":1.99");
        gio.appear(PLANNER_SERVICE, ":1.99");
        assert.equal(client.bound, true, "the new bound owner is equally inert to duplicates");
        assert.equal(lost, 1);
        client.dispose();
    });

    it("fences a stale reply at receive without blocking the next fresh capture", async () => {
        const { gio, transport } = fakeBroker();
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
        });
        assert.equal((await client.handshake()).status, "ok");
        assert.equal((await client.settings([["gap", 8]])).status, "ok");
        const connection = FakeConnection.of(gio);
        connection.delayReply = true;
        const pending = client.capture(innerReport(), { nativeInvalid: "0" });
        assert.equal(client.noteNativeInvalid("5"), true);
        connection.delayReply = false;
        connection.flushPending();
        const stale = await pending;
        assert.equal(stale.status, "ok", JSON.stringify(stale));
        if (stale.status === "ok") {
            assert.equal(stale.value.staleReply, true);
        }
        const fresh = await client.capture(innerReport(), { nativeInvalid: "5" });
        assert.equal(fresh.status, "ok", JSON.stringify(fresh));
        client.dispose();
    });

    it("refuses malformed replies locally", async () => {
        const connection = new FakeConnection();
        connection.handler = () => "not json";
        const gio = new FakeGio(connection);
        const transport = createGioDbusTransport({ gio, glib: FAKE_GLIB });
        gio.appear(PLANNER_SERVICE);
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
        });
        const hs = await client.handshake();
        assert.equal(hs.status, "transport");
        if (hs.status === "transport") {
            assert.equal(hs.kind, "malformed");
        }
        client.dispose();
    });
});

describe("capture admission evidence", () => {
    // Correlated bound rejection wire text for the capture in
    // `payload`, with caller-chosen watermark/clock lanes.
    function correlatedRejection(kind: string, payload: string, nativeInvalid: string, clock = "12"): string {
        const body = JSON.parse(payload) as Record<string, unknown>;
        return JSON.stringify({
            v: 4,
            outcome: "rejected",
            kind,
            message: kind,
            gen: body["gen"],
            source: body["source"],
            nativeInvalid,
            clock,
            gestureAssoc: null,
            gestureSettledAssoc: null,
        });
    }

    interface BoundSetup {
        readonly gio: FakeGio;
        readonly connection: FakeConnection;
        readonly client: GnomeWorldClient;
    }

    function boundClient(): BoundSetup {
        const { gio, transport } = fakeBroker();
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
        });
        return { gio, connection: FakeConnection.of(gio), client };
    }

    async function boundReady(setup: BoundSetup): Promise<void> {
        assert.equal((await setup.client.handshake()).status, "ok");
        assert.equal((await setup.client.settings([["gap", 8]])).status, "ok");
    }

    it("marks a fresh triple-correlated bound refusal not-admitted and advances broker position", async () => {
        const setup = boundClient();
        await boundReady(setup);
        const original = setup.connection.handler;
        assert.ok(original !== null);
        setup.connection.handler = (method: string, payload: string): string => {
            if (method === "DescribeWorld") {
                return correlatedRejection("busy", payload, "5");
            }
            return original(method, payload);
        };
        const cap = await setup.client.capture(innerReport(), { nativeInvalid: "5" });
        assert.equal(cap.status, "rejected", JSON.stringify(cap));
        if (cap.status === "rejected") {
            assert.equal(cap.kind, "busy");
            assert.equal(cap.admission, "not-admitted");
        }
        assert.equal(setup.client.nativeInvalidFloor, "5");
        assert.equal(setup.client.brokerClock, "12");
        const resent = await setup.client.resendLastCapture();
        assert.equal(resent.status, "transport", JSON.stringify(resent));
        if (resent.status === "transport") {
            assert.equal(resent.kind, "malformed", "correlated refusal clears the replay slot");
            assert.equal(resent.admission, "ambiguous");
        }
        setup.client.dispose();
    });

    it("does not treat a fresh rejection with mismatched watermark as definitive", async () => {
        const setup = boundClient();
        await boundReady(setup);
        const original = setup.connection.handler;
        assert.ok(original !== null);
        setup.connection.handler = (method: string, payload: string): string => {
            if (method === "DescribeWorld") {
                return correlatedRejection("busy", payload, "99");
            }
            return original(method, payload);
        };
        const cap = await setup.client.capture(innerReport());
        assert.equal(cap.status, "rejected", JSON.stringify(cap));
        if (cap.status === "rejected") {
            assert.equal(cap.kind, "busy");
            assert.equal(cap.admission, "ambiguous", "watermark mismatch proves nothing about this capture");
        }
        assert.equal(setup.client.nativeInvalidFloor, "0", "mismatched watermark advances no floor");
        assert.equal(setup.client.brokerClock, null, "mismatched watermark advances no clock");
        assert.equal(setup.client.bound, true);
        setup.connection.handler = original;
        const resent = await setup.client.resendLastCapture();
        assert.equal(resent.status, "ok", JSON.stringify(resent));
        setup.client.dispose();
    });

    it("does not treat a fresh correlated source-reused refusal as not-admitted", async () => {
        const setup = boundClient();
        await boundReady(setup);
        const original = setup.connection.handler;
        assert.ok(original !== null);
        setup.connection.handler = (method: string, payload: string): string => {
            if (method === "DescribeWorld") {
                return correlatedRejection("source-reused", payload, "0");
            }
            return original(method, payload);
        };
        const cap = await setup.client.capture(innerReport());
        assert.equal(cap.status, "rejected", JSON.stringify(cap));
        if (cap.status === "rejected") {
            assert.equal(cap.kind, "source-reused");
            assert.equal(cap.admission, "ambiguous", "the colliding remembered capture may have executed");
        }
        assert.equal(setup.client.bound, true, "source-reused reset is the caller's decision, not the client's");
        setup.client.dispose();
    });

    it("classifies fresh transport failures by known pre-evaluation evidence only", async () => {
        const rows: Array<{
            readonly failKind: "busy" | "not-ready" | "timeout" | "unavailable" | "oversized";
            readonly kind: string;
            readonly admission: string;
        }> = [
            { failKind: "busy", kind: "busy", admission: "not-admitted" },
            { failKind: "not-ready", kind: "unavailable", admission: "not-admitted" },
            { failKind: "timeout", kind: "timeout", admission: "ambiguous" },
            { failKind: "unavailable", kind: "unavailable", admission: "ambiguous" },
            { failKind: "oversized", kind: "oversized", admission: "ambiguous" },
        ];
        for (const row of rows) {
            const stub = new StubTransport();
            const client = new GnomeWorldClient({
                transport: stub,
                identity: IDENTITY,
                capabilities: capabilities(),
                adapterIdProvider: () => "gnome-test-adapter",
            });
            assert.equal((await client.handshake()).status, "ok");
            assert.equal((await client.settings([["gap", 8]])).status, "ok");
            const pending = client.capture(innerReport());
            stub.failDescribe(0, new GnomeTransportError(row.failKind, "stub failure"));
            const outcome = await pending;
            assert.equal(outcome.status, "transport", JSON.stringify(outcome));
            if (outcome.status === "transport") {
                assert.equal(outcome.kind, row.kind, row.failKind);
                assert.equal(outcome.admission, row.admission, row.failKind);
            }
            client.dispose();
        }
    });

    it("marks a fresh pre-send refusal not-admitted without sending", async () => {
        const setup = boundClient();
        await boundReady(setup);
        assert.equal(setup.client.noteNativeInvalid("5"), true);
        const describesBefore = setup.gio.calls.filter((call) => call.method === "DescribeWorld").length;
        const cap = await setup.client.capture(innerReport(), { nativeInvalid: "3" });
        assert.equal(cap.status, "transport", JSON.stringify(cap));
        if (cap.status === "transport") {
            assert.equal(cap.kind, "malformed");
            assert.equal(cap.admission, "not-admitted");
        }
        assert.equal(
            setup.gio.calls.filter((call) => call.method === "DescribeWorld").length,
            describesBefore,
            "the refused capture was never sent",
        );
        setup.client.dispose();
    });

    it("never licenses fresh retry from a replay refusal, even when correlated", async () => {
        for (const kind of ["busy", "stale-source"]) {
            const setup = boundClient();
            await boundReady(setup);
            setup.connection.delayReply = true;
            const pending = setup.client.capture(innerReport());
            setup.connection.delayReply = false;
            setup.connection.failPending("Gio.DBusError: timed out");
            const timedOut = await pending;
            assert.equal(timedOut.status, "transport", kind);
            if (timedOut.status === "transport") {
                assert.equal(timedOut.kind, "timeout", kind);
                assert.equal(timedOut.admission, "ambiguous", kind);
            }
            const original = setup.connection.handler;
            assert.ok(original !== null);
            setup.connection.handler = (method: string, payload: string): string => {
                if (method === "DescribeWorld") {
                    const body = JSON.parse(payload) as Record<string, unknown>;
                    return correlatedRejection(kind, payload, body["nativeInvalid"] as string);
                }
                return original(method, payload);
            };
            const resent = await setup.client.resendLastCapture();
            assert.equal(resent.status, "rejected", JSON.stringify(resent));
            if (resent.status === "rejected") {
                assert.equal(resent.kind, kind);
                assert.equal(resent.admission, "ambiguous", "a refusal on exact replay proves nothing about the original");
            }
            setup.client.dispose();
        }
    });

    it("exact replay success sends byte-identical bytes and returns them unchanged", async () => {
        const setup = boundClient();
        await boundReady(setup);
        setup.connection.delayReply = true;
        const pending = setup.client.capture(innerReport());
        const sent = setup.connection.pending?.body;
        assert.ok(sent !== undefined && sent !== "", "the delayed capture carries the original bytes");
        setup.connection.delayReply = false;
        setup.connection.failPending("Gio.DBusError: timed out");
        const timedOut = await pending;
        assert.equal(timedOut.status, "transport", JSON.stringify(timedOut));
        if (timedOut.status === "transport") {
            assert.equal(timedOut.admission, "ambiguous");
        }
        const resent = await setup.client.resendLastCapture();
        assert.equal(resent.status, "ok", JSON.stringify(resent));
        if (resent.status === "ok") {
            assert.equal(resent.value.exactBytes, sent, "exact replay returns the identical bytes");
        }
        assert.deepEqual(
            setup.gio.calls.filter((call) => call.method === "DescribeWorld").map((call) => call.payload),
            [sent],
            "replay transmits the identical bytes",
        );
        setup.client.dispose();
    });
});

describe("capture pause subscription and shortcut restore transport", () => {
    it("installs the exact-owner filter before appeared subscribers run", () => {
        const connection = new FakeConnection();
        connection.handler = () => "{}";
        const gio = new FakeGio(connection);
        const transport = createGioDbusTransport({ gio, glib: FAKE_GLIB });
        const seen: boolean[] = [];
        let subsAtAppear = -1;
        transport.watchCapturePause((paused) => {
            seen.push(paused);
        });
        transport.watchName(PLANNER_SERVICE, () => {
            subsAtAppear = connection.signalSubs.size;
        }, () => undefined);
        assert.equal(connection.signalSubs.size, 0, "no owner, no subscription yet");
        gio.appear(PLANNER_SERVICE, ":1.42");
        assert.equal(subsAtAppear, 1, "filter installed before appeared subscribers");
        const subs = [...connection.signalSubs.values()];
        assert.equal(subs[0]?.sender, ":1.42");
        assert.equal(subs[0]?.member, PLANNER_CAPTURE_PAUSE_SIGNAL);
        assert.equal(subs[0]?.iface, "com.omnitiler.Planner1");
        connection.emitCapturePause(":1.42", true);
        connection.emitCapturePause(":1.impostor", false);
        assert.deepEqual(seen, [true], "only the pinned owner moves pause state");
        connection.emitSignal(":1.42", new FakeVariant("(s)", ["true"]));
        assert.deepEqual(seen, [true], "malformed payloads never fabricate state");
        transport.dispose();
    });

    it("reinstalls on owner replacement and drops on vanish", () => {
        const { gio, transport } = fakeBroker();
        const connection = FakeConnection.of(gio);
        const seen: boolean[] = [];
        transport.watchCapturePause((paused) => {
            seen.push(paused);
        });
        assert.equal([...connection.signalSubs.values()][0]?.sender, ":1.42");
        gio.appear(PLANNER_SERVICE, ":1.77");
        assert.equal(connection.unsubscribed.length, 1, "stale-owner subscription dropped");
        assert.equal([...connection.signalSubs.values()][0]?.sender, ":1.77");
        connection.emitCapturePause(":1.42", true);
        connection.emitCapturePause(":1.77", false);
        assert.deepEqual(seen, [false]);
        gio.vanish(PLANNER_SERVICE);
        assert.equal(connection.signalSubs.size, 0);
        assert.equal(connection.unsubscribed.length, 2);
        connection.emitCapturePause(":1.77", true);
        assert.deepEqual(seen, [false], "no deliveries after vanish");
        transport.dispose();
    });

    it("restore issues one NO_AUTO_START void call with no cancellable", async () => {
        const { gio, transport } = fakeBroker();
        const connection = FakeConnection.of(gio);
        await transport.restoreShortcutPreimage();
        assert.equal(connection.lastMethod, PLANNER_RESTORE_METHOD);
        assert.equal(connection.lastBusName, ":1.42");
        assert.equal(connection.lastFlags, 1, "NO_AUTO_START");
        assert.equal(connection.lastParametersFormat, "()");
        assert.equal(connection.lastCancellable as unknown, null, "no self-cancelled cancellable");
        transport.dispose();
    });

    it("restore surfaces unauthorized and unsupported refusals distinctly", async () => {
        const { gio, transport } = fakeBroker();
        const connection = FakeConnection.of(gio);
        connection.restoreError = "GDBus.Error:com.omnitiler.Planner1.Unauthorized: ";
        await assert.rejects(transport.restoreShortcutPreimage(), (error: unknown) => {
            return error instanceof GnomeTransportError && error.kind === "unauthorized";
        });
        connection.restoreError = "GDBus.Error:com.omnitiler.Planner1.UnsupportedOperation: ";
        await assert.rejects(transport.restoreShortcutPreimage(), (error: unknown) => {
            return error instanceof GnomeTransportError && error.kind === "unsupported";
        });
        transport.dispose();
    });

    it("restore refuses without an owner and sends nothing", async () => {
        const connection = new FakeConnection();
        connection.handler = () => "{}";
        const gio = new FakeGio(connection);
        const transport = createGioDbusTransport({ gio, glib: FAKE_GLIB });
        await assert.rejects(transport.restoreShortcutPreimage(), (error: unknown) => {
            return error instanceof GnomeTransportError && error.kind === "unavailable";
        });
        assert.equal(connection.lastMethod, "", "never auto-starts for a restore");
        transport.dispose();
    });
});

describe("inline batch capture fencing", () => {
    async function boundInlineClient(inlineMode?: "match" | "short" | "absent" | "spurious"): Promise<{
        gio: FakeGio;
        client: GnomeWorldClient;
    }> {
        const { gio, transport } = fakeBroker(inlineMode === undefined ? undefined : { inlineMode });
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
        });
        assert.equal((await client.handshake()).status, "ok");
        assert.equal((await client.settings([["gap", 8]])).status, "ok");
        return { gio, client };
    }

    function inlineCommands(count: number): WorldCommand[] {
        const commands: WorldCommand[] = [];
        for (let i = 0; i < count; i += 1) {
            const cmd = cmdToggleMaximize("win-a");
            assert.ok(cmd !== null);
            commands.push(cmd);
        }
        return commands;
    }

    it("omits the inline lane byte-exactly on commandless captures", async () => {
        const { client } = await boundInlineClient();
        const cap = await client.capture(innerReport());
        assert.equal(cap.status, "ok", JSON.stringify(cap));
        if (cap.status === "ok") {
            assert.equal(cap.value.exactBytes.includes("inlineCommands"), false);
            assert.equal(cap.value.reply.inlineResults, undefined);
        }
        client.dispose();
    });

    it("carries a matching positional batch in one round trip", async () => {
        const { client } = await boundInlineClient("match");
        const cap = await client.capture(innerReport(), { inlineCommands: inlineCommands(2) });
        assert.equal(cap.status, "ok", JSON.stringify(cap));
        if (cap.status === "ok") {
            assert.ok(cap.value.exactBytes.includes(',"inlineCommands":['));
            assert.equal(cap.value.reply.inlineResults?.length, 2);
            assert.deepEqual(
                cap.value.reply.inlineResults?.map((row) => row.outcome),
                ["ready", "ready"],
            );
        }
        client.dispose();
    });

    it("refuses short, absent, and spurious inline result lanes", async () => {
        for (const mode of ["short", "absent"] as const) {
            const { client } = await boundInlineClient(mode);
            const cap = await client.capture(innerReport(), { inlineCommands: inlineCommands(2) });
            assert.equal(cap.status, "transport", mode);
            if (cap.status === "transport") {
                assert.equal(cap.kind, "malformed", mode);
            }
            client.dispose();
        }
        const { client } = await boundInlineClient("spurious");
        const cap = await client.capture(innerReport());
        assert.equal(cap.status, "transport");
        if (cap.status === "transport") {
            assert.equal(cap.kind, "malformed");
        }
        client.dispose();
    });

    it("refuses over-cap inline batches locally without sending", async () => {
        const { gio, client } = await boundInlineClient("match");
        const describesBefore = gio.calls.filter((call) => call.method === "DescribeWorld").length;
        const cap = await client.capture(innerReport(), { inlineCommands: inlineCommands(129) });
        assert.equal(cap.status, "transport");
        if (cap.status === "transport") {
            assert.equal(cap.kind, "malformed");
        }
        assert.equal(
            gio.calls.filter((call) => call.method === "DescribeWorld").length,
            describesBefore,
            "nothing was sent for the refused batch",
        );
        client.dispose();
    });
});

describe("lifecycle hint transport", () => {
    it("issues one NO_AUTO_START (s) call to the pinned owner with no cancellable", async () => {
        const { gio, transport } = fakeBroker();
        const connection = FakeConnection.of(gio);
        const payload = JSON.stringify({ type: "suspend-for-lock", v: 4, adapter: "a-1", req: "hint-1", gen: "w-test-1" });
        const reply = await transport.sendLifecycleHint(payload);
        assert.equal(JSON.parse(reply).type, "lifecycle-reply");
        assert.equal(connection.lastMethod, PLANNER_DISCOVER_METHOD);
        assert.equal(connection.lastBusName, ":1.42");
        assert.equal(connection.lastFlags, 1, "NO_AUTO_START");
        assert.equal(connection.lastParametersFormat, "(s)");
        assert.equal(connection.lastCancellable as unknown, null, "no self-cancelled cancellable");
        transport.dispose();
    });

    it("refuses without an owner and sends nothing", async () => {
        const connection = new FakeConnection();
        connection.handler = () => "{}";
        const gio = new FakeGio(connection);
        const transport = createGioDbusTransport({ gio, glib: FAKE_GLIB });
        await assert.rejects(
            transport.sendLifecycleHint("{}"),
            (error: unknown) => error instanceof GnomeTransportError && error.kind === "unavailable",
        );
        assert.equal(connection.lastMethod, "", "never auto-starts for a hint");
        transport.dispose();
    });

    it("refuses an oversized hint locally without sending", async () => {
        const { gio, transport } = fakeBroker();
        const connection = FakeConnection.of(gio);
        await assert.rejects(
            transport.sendLifecycleHint("x".repeat(4 * 1024 * 1024 + 1)),
            (error: unknown) => error instanceof GnomeTransportError && error.kind === "oversized",
        );
        assert.equal(connection.lastMethod, "");
        transport.dispose();
    });

    it("is untracked: cancelInFlight and dispose cannot cancel it", async () => {
        const { gio, transport } = fakeBroker();
        const connection = FakeConnection.of(gio);
        connection.delayReply = true;
        const payload = JSON.stringify({ type: "reset", v: 4, adapter: "a-1", req: "hint-2", gen: "w-test-1" });
        const pending = transport.sendLifecycleHint(payload);
        transport.cancelInFlight();
        transport.dispose();
        connection.delayReply = false;
        connection.flushPending();
        const reply = await pending;
        assert.equal(JSON.parse(reply).type, "lifecycle-reply", "teardown hint survives disposal");
    });
});

describe("gnome lifecycle client: resume, proof gate, hint", () => {
    function lifecycleClient(): {
        gio: FakeGio;
        client: GnomeWorldClient;
        lost: () => number;
    } {
        const { gio, transport } = fakeBroker();
        let lost = 0;
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
            onSessionLost: () => {
                lost += 1;
            },
        });
        return { gio, client, lost: () => lost };
    }

    function lifecycleBoundRejection(kind: string, gen: string, source: string, clock = "9"): string {
        return JSON.stringify({
            v: 4,
            outcome: "rejected",
            kind,
            message: kind,
            gen,
            source,
            nativeInvalid: "0",
            clock,
            gestureAssoc: null,
            gestureSettledAssoc: null,
        });
    }

    function setupRefusal(kind: string, gen: string): string {
        return JSON.stringify({ v: 4, outcome: "rejected", kind, message: kind, gen });
    }

    it("adopts a correlated grant at the granted floors and gates until proof commits", async () => {
        const { gio, client } = lifecycleClient();
        const grant = await client.resume(2);
        assert.equal(grant.status, "ok", JSON.stringify(grant));
        if (grant.status === "ok") {
            assert.equal(grant.value.gen, "w-resumed-1");
            assert.equal(grant.value.ready, false);
            assert.deepEqual([...grant.value.nativeRoster], ["native-a", "native-b"]);
        }
        assert.equal(client.bound, true);
        assert.equal(client.awaitingProof, true);
        assert.equal(client.resumeAttempted, true);
        assert.equal(client.brokerClock, "9", "clock seeds from the grant, never local time");
        // Gate: handshake, wait, and inline captures refuse locally.
        const hs = await client.handshake();
        assert.equal(hs.status, "transport");
        if (hs.status === "transport") {
            assert.equal(hs.kind, "busy");
        }
        const wait = await client.waitWake();
        assert.equal(wait.status, "transport");
        if (wait.status === "transport") {
            assert.equal(wait.kind, "busy");
        }
        const cmd = cmdToggleMaximize("win-a");
        assert.ok(cmd !== null);
        const describesBefore = gio.calls.filter((call) => call.method === "DescribeWorld").length;
        const inlineCap = await client.capture(innerReport(), { inlineCommands: [cmd] });
        assert.equal(inlineCap.status, "transport");
        if (inlineCap.status === "transport") {
            assert.equal(inlineCap.kind, "malformed", "proof capture must be commandless");
        }
        assert.equal(
            gio.calls.filter((call) => call.method === "DescribeWorld").length,
            describesBefore,
            "gated calls send nothing and consume no source",
        );
        assert.equal(gio.calls.filter((call) => call.method === "WaitWorldWake").length, 0);
        // Settings stay legal pre-proof and ride floor+1.
        const st = await client.settings([["gap", 8]]);
        assert.equal(st.status, "ok", JSON.stringify(st));
        const settingsPayload = JSON.parse(
            [...gio.calls].reverse().find((call) => {
                const body = JSON.parse(call.payload) as Record<string, unknown>;
                return call.method === "DiscoverWorld" && body["type"] === "settings";
            })?.payload as string,
        ) as Record<string, unknown>;
        assert.equal(settingsPayload["rev"], "4", "settings rev rides grant floor + 1");
        assert.equal(client.awaitingProof, true, "settings acknowledgement never releases the gate");
        // The commandless proof capture commits the gate.
        const cap = await client.capture(innerReport());
        assert.equal(cap.status, "ok", JSON.stringify(cap));
        const describePayload = JSON.parse(
            [...gio.calls].reverse().find((call) => call.method === "DescribeWorld")?.payload as string,
        ) as Record<string, unknown>;
        assert.equal(describePayload["gen"], "w-resumed-1");
        assert.equal(describePayload["sourceSeq"], "8", "source seq rides grant floor + 1");
        assert.equal(client.awaitingProof, false, "correlated accepted capture commits proof");
        assert.equal((await client.waitWake()).status, "ok", "waits park again after proof");
        client.dispose();
    });

    it("surfaces resume-unavailable as refused and latches resume to explicit handshake", async () => {
        const { gio, client } = lifecycleClient();
        const connection = FakeConnection.of(gio);
        const original = connection.handler;
        assert.ok(original !== null);
        connection.handler = (method: string, payload: string): string => {
            const body = JSON.parse(payload) as Record<string, unknown>;
            if (method === "DiscoverWorld" && body["type"] === "resume") {
                return setupRefusal("resume-unavailable", "");
            }
            return original(method, payload);
        };
        const refused = await client.resume(2);
        assert.equal(refused.status, "refused", JSON.stringify(refused));
        if (refused.status === "refused") {
            assert.equal(refused.kind, "resume-unavailable");
            assert.equal(refused.gen, "");
        }
        assert.equal(client.bound, false);
        assert.equal(client.awaitingProof, false);
        assert.equal(client.resumeAttempted, true);
        const resumesBefore = gio.calls.filter((call) => JSON.parse(call.payload).type === "resume").length;
        const retry = await client.resume(2);
        assert.equal(retry.status, "lost");
        if (retry.status === "lost") {
            assert.equal(retry.kind, "resume-already-attempted");
        }
        assert.equal(
            gio.calls.filter((call) => JSON.parse(call.payload).type === "resume").length,
            resumesBefore,
            "a sent resume is never re-sent",
        );
        connection.handler = original;
        assert.equal((await client.handshake()).status, "ok", "explicit handshake follows refusal");
        client.dispose();
    });

    it("reports a malformed grant reply as a lost grant needing explicit handshake", async () => {
        const { gio, client } = lifecycleClient();
        const connection = FakeConnection.of(gio);
        const original = connection.handler;
        assert.ok(original !== null);
        connection.handler = (method: string, payload: string): string => {
            const body = JSON.parse(payload) as Record<string, unknown>;
            if (method === "DiscoverWorld" && body["type"] === "resume") {
                return "{}";
            }
            return original(method, payload);
        };
        const lostGrant = await client.resume(2);
        assert.equal(lostGrant.status, "lost", JSON.stringify(lostGrant));
        if (lostGrant.status === "lost") {
            assert.equal(lostGrant.kind, "malformed");
        }
        assert.equal(client.bound, false, "nothing is adopted from an unusable reply");
        assert.equal(client.awaitingProof, false);
        connection.handler = original;
        assert.equal((await client.handshake()).status, "ok");
        client.dispose();
    });

    it("reports a timed-out resume as lost and never retries it", async () => {
        const { gio, client } = lifecycleClient();
        const connection = FakeConnection.of(gio);
        connection.delayReply = true;
        const pending = client.resume(2);
        connection.delayReply = false;
        connection.failPending("Gio.DBusError: timed out");
        const lostGrant = await pending;
        assert.equal(lostGrant.status, "lost", JSON.stringify(lostGrant));
        if (lostGrant.status === "lost") {
            assert.equal(lostGrant.kind, "timeout");
        }
        assert.equal(client.bound, false);
        assert.equal((await client.handshake()).status, "ok");
        client.dispose();
    });

    it("refuses unusable resume counts locally without sending or latching", async () => {
        const { gio, client } = lifecycleClient();
        for (const count of [0, 257, 1.5]) {
            const refused = await client.resume(count);
            assert.equal(refused.status, "transport", String(count));
            if (refused.status === "transport") {
                assert.equal(refused.kind, "malformed");
            }
        }
        assert.equal(gio.calls.length, 0, "local refusals send nothing");
        assert.equal(client.resumeAttempted, false, "pre-send refusals never latch the gate");
        assert.equal((await client.resume(2)).status, "ok", "a well-formed retry still sends");
        client.dispose();
    });

    it("refuses resume while bound without sending or latching", async () => {
        const { gio, client } = lifecycleClient();
        assert.equal((await client.handshake()).status, "ok");
        const callsBefore = gio.calls.length;
        const refused = await client.resume(2);
        assert.equal(refused.status, "transport");
        if (refused.status === "transport") {
            assert.equal(refused.kind, "busy");
        }
        assert.equal(gio.calls.length, callsBefore);
        assert.equal(client.resumeAttempted, false);
        client.reset("test-reset");
        assert.equal((await client.resume(2)).status, "ok", "bound refusal consumed nothing");
        client.dispose();
    });

    it("seals the session on a correlated resume-proof-failed bound refusal", async () => {
        const { gio, client, lost } = lifecycleClient();
        assert.equal((await client.resume(2)).status, "ok");
        assert.equal((await client.settings([["gap", 8]])).status, "ok");
        const connection = FakeConnection.of(gio);
        const original = connection.handler;
        assert.ok(original !== null);
        connection.handler = (method: string, payload: string): string => {
            if (method === "DescribeWorld") {
                const body = JSON.parse(payload) as Record<string, unknown>;
                return lifecycleBoundRejection("resume-proof-failed", body["gen"] as string, body["source"] as string);
            }
            return original(method, payload);
        };
        const cap = await client.capture(innerReport());
        assert.equal(cap.status, "rejected", JSON.stringify(cap));
        if (cap.status === "rejected") {
            assert.equal(cap.kind, "resume-proof-failed");
            assert.equal(cap.gen, "w-resumed-1");
            assert.equal(cap.admission, "not-admitted");
        }
        assert.equal(client.bound, false, "sealed proof retires the session locally");
        assert.equal(client.awaitingProof, false);
        assert.equal(lost(), 1);
        connection.handler = original;
        assert.equal((await client.handshake()).status, "ok", "explicit handshake recovers");
        client.dispose();
    });

    it("keeps the proof slot open on a correlated lifecycle-unavailable bound refusal", async () => {
        const { gio, client, lost } = lifecycleClient();
        assert.equal((await client.resume(2)).status, "ok");
        assert.equal((await client.settings([["gap", 8]])).status, "ok");
        const connection = FakeConnection.of(gio);
        const original = connection.handler;
        assert.ok(original !== null);
        connection.handler = (method: string, payload: string): string => {
            if (method === "DescribeWorld") {
                const body = JSON.parse(payload) as Record<string, unknown>;
                return lifecycleBoundRejection("lifecycle-unavailable", body["gen"] as string, body["source"] as string, "10");
            }
            return original(method, payload);
        };
        const cap = await client.capture(innerReport());
        assert.equal(cap.status, "rejected", JSON.stringify(cap));
        if (cap.status === "rejected") {
            assert.equal(cap.kind, "lifecycle-unavailable");
            assert.equal(cap.admission, "not-admitted");
        }
        assert.equal(client.bound, true, "phase-blocked refusal consumes nothing");
        assert.equal(client.awaitingProof, true, "the proof slot stays open");
        assert.equal(client.brokerClock, "10", "correlated refusal still advances broker position");
        assert.equal(lost(), 0);
        connection.handler = original;
        assert.equal((await client.capture(innerReport())).status, "ok");
        assert.equal(client.awaitingProof, false);
        client.dispose();
    });

    it("keeps the proof pending on a correlated pre-ready capture reply", async () => {
        const { gio, client } = lifecycleClient();
        assert.equal((await client.resume(2)).status, "ok");
        assert.equal((await client.settings([["gap", 8]])).status, "ok");
        const connection = FakeConnection.of(gio);
        const original = connection.handler;
        assert.ok(original !== null);
        connection.handler = (method: string, payload: string): string => {
            const text = original(method, payload);
            if (method === "DescribeWorld") {
                const reply = JSON.parse(text) as Record<string, unknown>;
                reply["ready"] = false;
                return JSON.stringify(reply);
            }
            return text;
        };
        const cap = await client.capture(innerReport());
        assert.equal(cap.status, "ok", JSON.stringify(cap));
        if (cap.status === "ok") {
            assert.equal(cap.value.reply.ready, false);
        }
        assert.equal(client.bound, true);
        assert.equal(client.awaitingProof, true, "a pre-ready reply proved nothing; the proof gate stays shut");
        connection.handler = original;
        const commit = await client.capture(innerReport());
        assert.equal(commit.status, "ok", JSON.stringify(commit));
        if (commit.status === "ok") {
            assert.equal(commit.value.reply.ready, true);
        }
        assert.equal(client.awaitingProof, false, "a ready correlated capture commits the proof");
        client.dispose();
    });

    it("moves nothing on strict-malformed or uncorrelated lifecycle bound refusals", async () => {
        const variants: Array<(gen: string, source: string) => string> = [
            (gen, source) => JSON.stringify({
                v: 4, outcome: "rejected", kind: "resume-proof-failed", message: "x",
                gen, source, nativeInvalid: "0", clock: "10",
                gestureAssoc: "bogus", gestureSettledAssoc: null,
            }),
            (gen, _source) => lifecycleBoundRejection("resume-proof-failed", gen, "src-other", "10"),
            (gen, source) => JSON.stringify({
                v: 4, outcome: "rejected", kind: "resume-proof-failed", message: "x",
                gen, source, nativeInvalid: "10", clock: "10",
                gestureAssoc: null, gestureSettledAssoc: null,
            }),
        ];
        for (const variant of variants) {
            const { gio, client, lost } = lifecycleClient();
            assert.equal((await client.resume(2)).status, "ok");
            const connection = FakeConnection.of(gio);
            const original = connection.handler;
            assert.ok(original !== null);
            connection.handler = (method: string, payload: string): string => {
                if (method === "DescribeWorld") {
                    const body = JSON.parse(payload) as Record<string, unknown>;
                    return variant(body["gen"] as string, body["source"] as string);
                }
                return original(method, payload);
            };
            const cap = await client.capture(innerReport());
            assert.equal(cap.status, "transport", JSON.stringify(cap));
            if (cap.status === "transport") {
                assert.equal(cap.kind, "malformed");
                assert.equal(cap.admission, "ambiguous");
            }
            assert.equal(client.bound, true);
            assert.equal(client.awaitingProof, true, "unproven refusals never commit or seal");
            assert.equal(client.brokerClock, "9", "no clock advance from an unproven refusal");
            assert.equal(lost(), 0);
            client.dispose();
        }
    });

    it("sends a correlated hint for the retiring binding and stays pure", async () => {
        const { gio, client } = lifecycleClient();
        assert.equal((await client.handshake()).status, "ok");
        const hint = await client.lifecycleHint("suspend-for-lock");
        assert.equal(hint.status, "ok", JSON.stringify(hint));
        if (hint.status === "ok") {
            assert.equal(hint.value.gen, "w-test-1");
            assert.equal(hint.value.adapter, "gnome-test-adapter");
        }
        const sent = JSON.parse([...gio.calls].reverse()[0]?.payload as string) as Record<string, unknown>;
        assert.equal(sent["type"], "suspend-for-lock");
        assert.equal(sent["gen"], "w-test-1");
        assert.equal(client.bound, true, "hint settle mutates no session state");
        assert.equal((await client.lifecycleHint("reset")).status, "ok");
        client.dispose();
    });

    it("sends no hint while unbound", async () => {
        const { gio, client } = lifecycleClient();
        const hint = await client.lifecycleHint("suspend-for-lock");
        assert.equal(hint.status, "transport");
        if (hint.status === "transport") {
            assert.equal(hint.kind, "not-bound");
        }
        assert.equal(gio.calls.length, 0);
        client.dispose();
    });

    it("surfaces a hint setup refusal without touching the session", async () => {
        const { gio, client } = lifecycleClient();
        assert.equal((await client.handshake()).status, "ok");
        const connection = FakeConnection.of(gio);
        const original = connection.handler;
        assert.ok(original !== null);
        connection.handler = (method: string, payload: string): string => {
            const body = JSON.parse(payload) as Record<string, unknown>;
            if (method === "DiscoverWorld" && (body["type"] === "suspend-for-lock" || body["type"] === "reset")) {
                return setupRefusal("lifecycle-unavailable", body["gen"] as string);
            }
            return original(method, payload);
        };
        const hint = await client.lifecycleHint("suspend-for-lock");
        assert.equal(hint.status, "rejected", JSON.stringify(hint));
        if (hint.status === "rejected") {
            assert.equal(hint.kind, "lifecycle-unavailable");
        }
        assert.equal(client.bound, true);
        client.dispose();
    });

    it("completes a teardown hint after dispose (untracked)", async () => {
        const { gio, client } = lifecycleClient();
        assert.equal((await client.handshake()).status, "ok");
        const connection = FakeConnection.of(gio);
        connection.delayReply = true;
        const pending = client.lifecycleHint("suspend-for-lock");
        client.dispose();
        connection.delayReply = false;
        connection.flushPending();
        const hint = await pending;
        assert.equal(hint.status, "ok", JSON.stringify(hint));
    });
});

describe("trusted Shell owner replacement", () => {
    const SHELL = "org.gnome.Shell";

    function trustedClient(): {
        gio: FakeGio;
        client: GnomeWorldClient;
        lost: () => number;
        appeared: () => number;
    } {
        const { gio, transport } = fakeBroker();
        let lost = 0;
        let appeared = 0;
        const client = new GnomeWorldClient({
            transport,
            identity: IDENTITY,
            capabilities: capabilities(),
            adapterIdProvider: () => "gnome-test-adapter",
            onSessionLost: () => {
                lost += 1;
            },
            onPlannerAppeared: () => {
                appeared += 1;
            },
        });
        return { gio, client, lost: () => lost, appeared: () => appeared };
    }

    it("direct replacement fences in-flight capture and the current session", async () => {
        const { gio, client, lost, appeared } = trustedClient();
        assert.equal((await client.handshake()).status, "ok");
        assert.equal((await client.settings([["gap", 8]])).status, "ok");
        const appearedAtBind = appeared();
        const connection = FakeConnection.of(gio);
        connection.delayReply = true;
        const pending = client.capture(innerReport());
        // First trusted owner seen after the bind: adopted, inert.
        gio.appear(SHELL, ":1.shell-a");
        assert.equal(client.bound, true);
        // Direct replacement with no vanish edge: retire now.
        gio.appear(SHELL, ":1.shell-b");
        connection.delayReply = false;
        const outcome = await pending;
        assert.equal(outcome.status, "transport", JSON.stringify(outcome));
        if (outcome.status === "transport") {
            assert.equal(outcome.kind, "superseded", "in-flight capture is fenced");
        }
        assert.equal(client.bound, false, "current session retires with no vanish owed");
        assert.equal(lost(), 1);
        assert.equal(appeared(), appearedAtBind, "trusted replacement fires no planner rebind (no idle retry)");
        assert.equal((await client.handshake()).status, "ok", "recovery binds fresh on the next event");
        client.dispose();
    });

    it("adopts the first post-bind trusted owner and ignores its duplicates", async () => {
        const { gio, client, lost } = trustedClient();
        assert.equal((await client.handshake()).status, "ok");
        gio.appear(SHELL, ":1.shell-a");
        assert.equal(client.bound, true, "initial watch ordering race adopts, never resets");
        gio.appear(SHELL, ":1.shell-a");
        assert.equal(client.bound, true);
        assert.equal(lost(), 0);
        gio.appear(SHELL, ":1.shell-b");
        assert.equal(client.bound, false);
        assert.equal(lost(), 1);
        assert.equal((await client.handshake()).status, "ok");
        gio.appear(SHELL, ":1.shell-b");
        assert.equal(client.bound, true, "the new pinned owner is inert to duplicates");
        gio.appear(SHELL, ":1.shell-a");
        assert.equal(client.bound, false, "reacquiring the old owner still resets");
        assert.equal(lost(), 2);
        client.dispose();
    });

    it("pins the latest trusted owner seen while unbound at the next bind", async () => {
        const { gio, client, lost } = trustedClient();
        gio.appear(SHELL, ":1.shell-a");
        gio.appear(SHELL, ":1.shell-b");
        assert.equal((await client.handshake()).status, "ok");
        gio.appear(SHELL, ":1.shell-b");
        assert.equal(client.bound, true);
        gio.appear(SHELL, ":1.shell-a");
        assert.equal(client.bound, false);
        assert.equal(lost(), 1);
        client.dispose();
    });

    it("fences a handshake flight replaced mid-flight, but adopts a first appearance", async () => {
        // Replacement during flight: adoption refused.
        {
            const { gio, client } = trustedClient();
            gio.appear(SHELL, ":1.shell-a");
            const connection = FakeConnection.of(gio);
            connection.delayReply = true;
            const pending = client.handshake();
            gio.appear(SHELL, ":1.shell-b");
            connection.delayReply = false;
            connection.flushPending();
            const outcome = await pending;
            assert.equal(outcome.status, "transport", JSON.stringify(outcome));
            if (outcome.status === "transport") {
                assert.equal(outcome.kind, "superseded");
            }
            assert.equal(client.bound, false);
            client.dispose();
        }
        // First appearance during flight: adoption proceeds.
        {
            const { gio, client, lost } = trustedClient();
            const connection = FakeConnection.of(gio);
            connection.delayReply = true;
            const pending = client.handshake();
            gio.appear(SHELL, ":1.shell-a");
            connection.delayReply = false;
            connection.flushPending();
            assert.equal((await pending).status, "ok");
            assert.equal(client.bound, true);
            gio.appear(SHELL, ":1.shell-b");
            assert.equal(client.bound, false);
            assert.equal(lost(), 1);
            client.dispose();
        }
    });
});
