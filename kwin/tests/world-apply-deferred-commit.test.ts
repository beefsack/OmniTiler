// Deferred Wayland commits through the production route: the real
// `WorldEngine` (via the test-only `world_eval` example) behind the
// production `startWorldAdapterEntry`, on scripted fake KWin windows
// whose `frameGeometry` setter mirrors pinned KWin XDG behaviour
// (`XdgSurfaceWindow::moveResizeInternal`): a same-size write lands
// synchronously, a size-changing write only schedules the configure
// and the frame stays at the old rect until the client commits (the
// test commits explicitly, firing `frameGeometryChanged`, exactly as
// `WaylandWindow::updateGeometry` does on commit; a refusal commits
// at the old size, emits nothing, and never lands).
//
// The follow-up capture runs on the 120 ms debounce after the write's
// dirty mark. When the client has not committed by that capture, the
// staged fact and the immediate readback both still show the old
// size: recording that readback as proof would pin a false clamp and,
// for a same-origin shrink, learn the old size as a minimum that
// undoes the shrink. These legs replay the exact order:
// write, debounce capture (no commit yet), then the commit signal.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { createInterface } from "node:readline";
import { existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { startWorldAdapterEntry, WORLD_DEBOUNCE_MS } from "../src/world-entry";
import { createMiniBroker, parseRawEvalWithSettlements, type MiniBroker } from "./world-wire-harness";

function repoRoot(): string {
    let dir = resolve(process.cwd());
    for (let depth = 0; depth < 4; depth += 1) {
        if (existsSync(join(dir, "Cargo.toml"))) {
            return dir;
        }
        dir = dirname(dir);
    }
    throw new Error("fixture root not found");
}

class WorldBridge {
    private readonly proc: ChildProcess;
    private readonly waiters: Array<{
        resolve: (reply: string) => void;
        reject: (error: Error) => void;
    }> = [];
    private dead: string | null = null;
    private stderrTail = "";

    private constructor(proc: ChildProcess) {
        this.proc = proc;
        const stdout = proc.stdout;
        if (stdout === null || stdout === undefined) {
            throw new Error("world_eval stdout unavailable");
        }
        createInterface({ input: stdout }).on("line", (line: string) => {
            this.waiters.shift()?.resolve(line);
        });
        proc.stderr?.on("data", (chunk: unknown) => {
            this.stderrTail = (this.stderrTail + String(chunk)).slice(-8192);
        });
        proc.on("error", (error) => {
            this.failAll(error instanceof Error ? error : new Error(String(error)));
        });
        proc.on("close", (code, signal) => {
            this.failAll(new Error(`world_eval exited with code ${String(code)} signal=${String(signal)} stderr=${this.stderrTail.slice(-2000)}`));
        });
    }

    private failAll(error: Error): void {
        if (this.dead === null) {
            this.dead = error.message;
        }
        while (this.waiters.length > 0) {
            this.waiters.shift()?.reject(error);
        }
    }

    static start(): WorldBridge {
        return new WorldBridge(
            spawn("cargo", ["run", "--offline", "-q", "-p", "tiler-protocol", "--example", "world_eval"], {
                cwd: repoRoot(),
                stdio: ["pipe", "pipe", "pipe"],
            }),
        );
    }

    send(method: string, payload: string): Promise<string> {
        if (this.dead !== null) {
            return Promise.reject(new Error(this.dead));
        }
        if (this.proc.exitCode !== null || this.proc.signalCode !== null) {
            return Promise.reject(new Error("world_eval process already exited"));
        }
        const line = JSON.stringify({ method, body: payload });
        return new Promise<string>((resolve, reject) => {
            this.waiters.push({ resolve, reject });
            try {
                this.proc.stdin?.write(line + "\n");
            } catch (error) {
                reject(error instanceof Error ? error : new Error(String(error)));
            }
        });
    }

    async close(): Promise<void> {
        try {
            this.proc.stdin?.end();
        } catch (error) {
            void error;
        }
        await new Promise<void>((resolve) => {
            const timer = setTimeout(() => {
                try {
                    this.proc.kill("SIGKILL");
                } catch (error) {
                    void error;
                }
                resolve();
            }, 3000);
            this.proc.on("exit", () => {
                clearTimeout(timer);
                resolve();
            });
        });
    }
}

interface FakeSignal {
    readonly handlers: Array<(payload?: unknown) => void>;
    readonly signal: {
        connect: (handler: (payload?: unknown) => void) => void;
        disconnect: (handler: (payload?: unknown) => void) => void;
    };
}

function makeSignal(): FakeSignal {
    const handlers: Array<(payload?: unknown) => void> = [];
    return {
        handlers,
        signal: {
            connect: (handler: (payload?: unknown) => void): void => {
                handlers.push(handler);
            },
            disconnect: (handler: (payload?: unknown) => void): void => {
                const index = handlers.indexOf(handler);
                if (index >= 0) {
                    handlers.splice(index, 1);
                }
            },
        },
    };
}

interface FakeScreen {
    readonly name: string;
    geometry: { x: number; y: number; width: number; height: number };
}
interface FakeDesktop {
    readonly id: string;
    readonly name: string;
}
type RectLike = { x: number; y: number; width: number; height: number };
interface FakeWindow {
    managed: boolean;
    deleted: boolean;
    transient: boolean;
    transientFor: unknown;
    dialog: boolean;
    modal: boolean;
    wantsInput: boolean;
    internalId: string;
    normalWindow: boolean;
    frameGeometry: RectLike;
    clientGeometry: RectLike;
    output: FakeScreen;
    desktops: FakeDesktop[];
    minimized: boolean;
    hidden: boolean;
    fullScreen: boolean;
    maximizeMode: number;
    onAllDesktops: boolean;
    minSize: { width: number; height: number } | null;
    maxSize: { width: number; height: number } | null;
    pid: number;
    resourceClass: string;
    caption: string;
    windowRole: string;
    desktopFileName: string;
    resizeable: boolean;
    keepAbove: boolean;
    keepBelow: boolean;
    readonly outputChanged: FakeSignal["signal"];
    readonly desktopsChanged: FakeSignal["signal"];
    readonly hiddenChanged: FakeSignal["signal"];
    readonly frameGeometryChanged: FakeSignal["signal"];
    readonly __signals?: { readonly outputChanged: FakeSignal; readonly desktopsChanged: FakeSignal; readonly hiddenChanged: FakeSignal; readonly frameGeometryChanged: FakeSignal };
}
interface CapturedCall {
    readonly method: string;
    readonly payload: string;
    readonly callback: (reply: unknown) => void;
}
interface Harness {
    readonly bridge: WorldBridge;
    readonly broker: MiniBroker;
    workspace: Record<string, unknown>;
    readonly screen: FakeScreen;
    readonly wins: FakeWindow[];
    readonly calls: CapturedCall[];
    readonly answered: Set<number>;
    readonly replies: Map<number, string>;
    readonly timers: Array<{ delayMs: number; callback: () => void; cancelled: boolean; fired: boolean }>;
    readonly logs: string[];
    readonly geometryWrites: string[];
    readonly pending: Map<string, RectLike>;
    readonly handle: NonNullable<ReturnType<typeof startWorldAdapterEntry>>;
    readonly gestureCalls: CapturedCall[];
    readonly usedGestureCallbacks: Set<(reply: unknown) => void>;
    readonly signals: Record<string, FakeSignal>;
    fire: (name: string, payload?: unknown) => void;
    runTimers: (maxDelay?: number) => void;
    flush: () => Promise<number>;
    flushAll: () => Promise<void>;
    stop: () => Promise<void>;
    addWindow: (internalId: string, frame: RectLike) => FakeWindow;
    winById: (internalId: string) => FakeWindow;
    commitWindow: (internalId: string) => boolean;
    commitAllPending: () => void;
    refuseWindow: (internalId: string) => void;
    liveFrame: (internalId: string) => RectLike;
}

async function makeHarness(): Promise<Harness> {
    const screen: FakeScreen = { name: "out-1", geometry: { x: 0, y: 0, width: 1600, height: 600 } };
    const ws: FakeDesktop = { id: "ws-1", name: "WS 1" };
    const liveDesktops: FakeDesktop[] = [ws];
    const truthfulClient = (f: RectLike): RectLike => ({
        x: f.x + 2,
        y: f.y + 21,
        width: Math.max(1, f.width - 4),
        height: Math.max(1, f.height - 22),
    });
    const mkWin = (
        internalId: string,
        frame: RectLike,
    ): FakeWindow => {
        const outputChanged = makeSignal();
        const winDesktopsChanged = makeSignal();
        const winHiddenChanged = makeSignal();
        const winFrameChanged = makeSignal();
        return {
            internalId,
            managed: true,
            deleted: false,
            transient: false,
            transientFor: null,
            dialog: false,
            modal: false,
            wantsInput: true,
            normalWindow: true,
            frameGeometry: { ...frame },
            clientGeometry: truthfulClient(frame),
            output: screen,
            desktops: [ws],
            minimized: false,
            hidden: false,
            fullScreen: false,
            maximizeMode: 0,
            onAllDesktops: false,
            minSize: { width: 100, height: 100 },
            maxSize: { width: 2147483647, height: 2147483647 },
            pid: 1234,
            resourceClass: "Example",
            caption: "Window",
            windowRole: "normal",
            desktopFileName: "example.app",
            resizeable: true,
            keepAbove: false,
            keepBelow: false,
            outputChanged: outputChanged.signal,
            desktopsChanged: winDesktopsChanged.signal,
            hiddenChanged: winHiddenChanged.signal,
            frameGeometryChanged: winFrameChanged.signal,
            __signals: { outputChanged, desktopsChanged: winDesktopsChanged, hiddenChanged: winHiddenChanged, frameGeometryChanged: winFrameChanged },
        };
    };
    const wins: FakeWindow[] = [
        mkWin("master", { x: 0, y: 0, width: 800, height: 600 }),
        mkWin("victim", { x: 800, y: 0, width: 800, height: 600 }),
    ];
    const geometryWrites: string[] = [];
    const pending = new Map<string, RectLike>();
    const sigNames = [
        "windowAdded",
        "windowRemoved",
        "windowActivated",
        "desktopsChanged",
        "screensChanged",
        "currentDesktopChanged",
        "activeScreenChanged",
    ] as const;
    const signals: Record<string, FakeSignal> = {};
    for (const name of sigNames) {
        signals[name] = makeSignal();
    }
    const fireFrameChanged = (win: FakeWindow): void => {
        const sig = win.__signals?.frameGeometryChanged;
        if (sig !== undefined) {
            for (const handler of [...sig.handlers]) {
                handler({ ...win.frameGeometry });
            }
        }
    };
    // Deferred XDG setter per window: same-size writes land and emit
    // synchronously (inside the entry's homing-suppression wrapper, like
    // KWin); size-changing writes park a pending rect with no frame
    // change and no signal until the test commits the client.
    const installDeferred = (win: FakeWindow): void => {
        let frame = { ...win.frameGeometry };
        let client = { ...win.clientGeometry };
        Object.defineProperty(win, "frameGeometry", {
            configurable: true,
            get: () => frame,
            set: (rect: RectLike) => {
                harness.geometryWrites.push(`${win.internalId}@${rect.x},${rect.y},${rect.width},${rect.height}`);
                if (rect.width === frame.width && rect.height === frame.height) {
                    frame = { ...rect };
                    client = truthfulClient(frame);
                    fireFrameChanged(win);
                } else {
                    pending.set(win.internalId, { ...rect });
                }
                return true;
            },
        });
        Object.defineProperty(win, "clientGeometry", {
            configurable: true,
            get: () => client,
            set: (rect: RectLike) => {
                client = rect;
            },
        });
        deferredState.set(win.internalId, {
            commit: (): boolean => {
                const target = pending.get(win.internalId);
                if (target === undefined) {
                    return false;
                }
                pending.delete(win.internalId);
                frame = { ...target };
                client = truthfulClient(frame);
                fireFrameChanged(win);
                return true;
            },
            refuse: (): void => {
                pending.delete(win.internalId);
            },
            live: (): RectLike => ({ ...frame }),
        });
    };
    const deferredState = new Map<string, { commit: () => boolean; refuse: () => void; live: () => RectLike }>();
    for (const win of wins) {
        installDeferred(win);
    }
    const harness: Harness = {
        bridge: WorldBridge.start(),
        broker: createMiniBroker(),
        workspace: {},
        screen,
        wins,
        calls: [],
        answered: new Set<number>(),
        replies: new Map<number, string>(),
        timers: [],
        logs: [],
        geometryWrites,
        pending,
        gestureCalls: [],
        usedGestureCallbacks: new Set(),
        handle: null as unknown as NonNullable<ReturnType<typeof startWorldAdapterEntry>>,
        signals,
        fire: (name: string, payload?: unknown): void => {
            for (const handler of [...(signals[name] as FakeSignal).handlers]) {
                handler(payload);
            }
        },
        runTimers: (maxDelay = WORLD_DEBOUNCE_MS): void => {
            for (let i = 0; i < harness.timers.length; i += 1) {
                const timer = harness.timers[i] as { delayMs: number; callback: () => void; cancelled: boolean; fired: boolean };
                if (timer.delayMs <= maxDelay && !timer.cancelled && !timer.fired) {
                    timer.fired = true;
                    harness.timers.splice(i, 1);
                    i -= 1;
                    timer.callback();
                }
            }
        },
        flush: async () => {
            const index = harness.calls.findIndex((call, at) => call.method === "DescribeWorld" && !harness.answered.has(at));
            assert.ok(index >= 0, "expected a pending DescribeWorld dispatch to flush to the real Engine");
            const envelope = (harness.calls[index] as CapturedCall).payload;
            const stamped = harness.broker.stampCapture(envelope);
            const { reply: coreReply, settlements } = parseRawEvalWithSettlements(await harness.bridge.send("DescribeWorldWithSettlements", stamped));
            const reply = harness.broker.bindReply(coreReply, envelope, settlements);
            harness.answered.add(index);
            harness.replies.set(index, reply);
            (harness.calls[index] as CapturedCall).callback(reply);
            return index;
        },
        flushAll: async (): Promise<void> => {
            for (let round = 0; round < 16; round += 1) {
                const next = harness.calls.findIndex((call, at) => call.method === "DescribeWorld" && !harness.answered.has(at));
                if (next < 0) {
                    return;
                }
                await harness.flush();
            }
            throw new Error("flushAll did not converge: planner keeps dispatching");
        },
        stop: async (): Promise<void> => {
            try {
                harness.handle?.stop();
            } catch (error) {
                void error;
            }
            await harness.bridge.close();
        },
        addWindow: (internalId: string, frame: RectLike): FakeWindow => {
            const win = mkWin(internalId, frame);
            installDeferred(win);
            wins.push(win);
            harness.fire("windowAdded", win);
            return win;
        },
        winById: (internalId: string): FakeWindow => {
            const win = wins.find((w) => w.internalId === internalId);
            assert.ok(win !== undefined, `fake window ${internalId} exists`);
            return win;
        },
        commitWindow: (internalId: string): boolean => deferredState.get(internalId)?.commit() ?? false,
        commitAllPending: (): void => {
            for (const win of [...wins]) {
                deferredState.get(win.internalId)?.commit();
            }
        },
        refuseWindow: (internalId: string): void => {
            deferredState.get(internalId)?.refuse();
        },
        liveFrame: (internalId: string): RectLike => deferredState.get(internalId)?.live() ?? harness.winById(internalId).frameGeometry,
    };
    let activeRef: FakeWindow | null = wins[1] as FakeWindow;
    const surface: Record<string, unknown> = {
        windowList: (): FakeWindow[] => [...harness.wins],
        screens: [screen],
        desktops: liveDesktops,
        get activeScreen(): FakeScreen {
            return (activeRef?.output as FakeScreen | undefined) ?? screen;
        },
        cursorPos: { x: 400, y: 300 },
        windowAdded: (signals["windowAdded"] as FakeSignal).signal,
        windowRemoved: (signals["windowRemoved"] as FakeSignal).signal,
        windowActivated: (signals["windowActivated"] as FakeSignal).signal,
        desktopsChanged: (signals["desktopsChanged"] as FakeSignal).signal,
        screensChanged: (signals["screensChanged"] as FakeSignal).signal,
        currentDesktopChanged: (signals["currentDesktopChanged"] as FakeSignal).signal,
        activeScreenChanged: (signals["activeScreenChanged"] as FakeSignal).signal,
        get activeWindow(): FakeWindow | null {
            return activeRef;
        },
        set activeWindow(ref: unknown) {
            const found = harness.wins.find((win) => (win as unknown) === ref);
            if (found !== undefined) {
                activeRef = found;
            }
        },
        get currentDesktop(): FakeDesktop {
            return ws;
        },
        set currentDesktop(ref: unknown) {
            void ref;
        },
        clientArea: (_kind: number, _output: unknown, _desktop: unknown): Record<string, number> => ({ x: 0, y: 0, width: 1600, height: 600 }),
        currentDesktopForScreen: (): FakeDesktop => ws,
        setCurrentDesktopForScreen: (): void => undefined,
        sendClientToScreen: (): void => undefined,
        createDesktop: (): void => undefined,
        removeDesktop: (): boolean => false,
    };
    harness.workspace = surface;
    const handle = startWorldAdapterEntry({
        options: { perOutputVirtualDesktops: true },
        workspace: surface,
        owner: "owner-a",
        adapter: "test-adapter",
        callDbus: (_service, _path, _iface, method, payload, callback): void => {
            if (method !== "DiscoverWorld" && method !== "DescribeWorld") {
                return;
            }
            harness.calls.push({ method, payload, callback });
        },
        scheduleOnce: (delayMs, callback): (() => void) => {
            const timer = { delayMs, callback, cancelled: false, fired: false };
            harness.timers.push(timer);
            return (): void => {
                timer.cancelled = true;
            };
        },
        log: (message: string): void => {
            harness.logs.push(message);
        },
        gestureCallDbus: (_service: string, _path: string, _iface: string, method: string, payload: string, callback: (reply: unknown) => void): void => {
            harness.gestureCalls.push({ method, payload, callback });
        },
        registerShortcutFn: () => true,
        readWorkspaceModeFn: () => "per-output-local",
        readDefaultTiledFn: () => true,
    });
    assert.notEqual(handle, null, "world production entry starts on the fake surface");
    (harness as { handle: unknown }).handle = handle;
    return harness;
}

async function discover(h: Harness): Promise<string> {
    const hsIndex = h.calls.findIndex((call) => call.method === "DiscoverWorld");
    assert.ok(hsIndex >= 0, "entry discovers on start");
    const hsBody = JSON.parse((h.calls[hsIndex] as CapturedCall).payload) as Record<string, unknown>;
    assert.equal(hsBody["type"], "handshake", "first discovery is the handshake");
    const hsReplyText = await h.bridge.send("DiscoverWorld", (h.calls[hsIndex] as CapturedCall).payload);
    const hsReply = JSON.parse(hsReplyText) as Record<string, unknown>;
    assert.equal(hsReply["type"], "handshake-reply", "engine answers the handshake");
    assert.equal((hsReply["ready"] as unknown) === false, true, "accepted handshake carries ready:false");
    const gen = hsReply["gen"] as string;
    assert.equal(typeof gen, "string", "handshake mints the serving generation");
    const boundHs = h.broker.bindDiscovery(hsReplyText);
    assert.equal((JSON.parse(boundHs) as Record<string, unknown>)["adapter"], "test-adapter", "harness passes the producer lifetime through");
    (h.calls[hsIndex] as CapturedCall).callback(boundHs);
    const settingsIndex = h.calls.findIndex((call, at) => at > hsIndex && call.method === "DiscoverWorld");
    assert.ok(settingsIndex >= 0, "revisioned settings follow the handshake");
    const setBody = JSON.parse((h.calls[settingsIndex] as CapturedCall).payload) as Record<string, unknown>;
    assert.equal(setBody["type"], "settings", "second discovery is the revisioned settings snapshot");
    const setReplyText = await h.bridge.send("DiscoverWorld", (h.calls[settingsIndex] as CapturedCall).payload);
    const setReply = JSON.parse(setReplyText) as Record<string, unknown>;
    assert.equal(setReply["type"], "settings-reply", "engine answers settings");
    assert.equal(setReply["status"], "accepted", `settings accepted, got ${setReplyText.slice(0, 300)}`);
    (h.calls[settingsIndex] as CapturedCall).callback(setReplyText);
    return gen;
}

function lastReply(h: Harness): Record<string, unknown> {
    assert.ok(h.replies.size > 0, "at least one reply flushed");
    const last = Math.max(...h.replies.keys());
    return JSON.parse(h.replies.get(last) as string) as Record<string, unknown>;
}

function rowOf(h: Harness, win: string): Record<string, unknown> | undefined {
    const reply = lastReply(h);
    const windows = reply["windows"] as Array<Record<string, unknown>>;
    return windows.find((w) => w["win"] === win);
}

function rowWidth(h: Harness, win: string): number {
    const row = rowOf(h, win);
    assert.ok(row !== undefined, `core publishes a tiled row for ${win}: ${JSON.stringify(lastReply(h)["windows"])}`);
    const frame = (row["frame"] ?? row["alloc"]) as [number, number, number, number] | null;
    assert.ok(frame !== null, `row for ${win} carries a frame/alloc: ${JSON.stringify(row)}`);
    return frame[2];
}

function writesOf(h: Harness, win: string): number {
    return h.geometryWrites.filter((w) => w.startsWith(`${win}@`)).length;
}

async function round(h: Harness): Promise<void> {
    h.fire("desktopsChanged");
    h.runTimers();
    await h.flushAll();
}

// Timer-only advance: no native event is fired. After the siblings'
// commits have landed, the only captures that can follow are the ones
// the production fence retry wake drives (620 ms wake + 120 ms
// debounce), so a loop over ticks proves the retry is self-driven
// rather than hand-forced by the test.
async function tick(h: Harness): Promise<void> {
    h.runTimers(1000);
    await h.flushAll();
}

async function settleBaseline(h: Harness): Promise<void> {
    for (let i = 0; i < 6; i += 1) {
        await round(h);
        h.commitAllPending();
    }
    await round(h);
    h.commitAllPending();
    await round(h);
    assert.ok(rowWidth(h, "victim") > 700, `baseline victim tile is wide: ${JSON.stringify(rowOf(h, "victim"))}`);
    assert.ok(rowWidth(h, "master") > 700, `baseline master tile is wide: ${JSON.stringify(rowOf(h, "master"))}`);
}

describe("deferred Wayland commit after the follow-up capture (real Engine)", () => {
    it("does not learn the old size when the client commits after the follow-up capture", { timeout: 180000 }, async () => {
        const h = await makeHarness();
        try {
            await discover(h);
            await settleBaseline(h);
            // A third window opens: the stack tiles shrink to halves.
            // The victim's shrink is same-origin (its stack origin is
            // unchanged), so a pre-commit unchanged readback would
            // learn its old size as a minimum.
            h.addWindow("late", { x: 10, y: 10, width: 100, height: 100 });
            await round(h);
            h.runTimers();
            await h.flushAll();
            assert.ok(writesOf(h, "victim") >= 1, "adapter wrote the shrunk victim tile");
            // Follow-up capture on the debounce, BEFORE any commit: the
            // staged facts and immediate readbacks still show old sizes.
            await round(h);
            assert.ok(
                rowWidth(h, "victim") < 600,
                `follow-up reply must not learn the pre-commit size as a minimum: ${JSON.stringify(rowOf(h, "victim"))}`,
            );
            assert.ok(
                rowWidth(h, "master") > 700,
                `master tile keeps its share: ${JSON.stringify(rowOf(h, "master"))}`,
            );
            assert.equal(h.liveFrame("victim").width, 788, "victim frame has not landed before its commit");
            // The clients commit now (the victim late, after the capture).
            h.commitAllPending();
            for (let i = 0; i < 4; i += 1) {
                await round(h);
                h.commitAllPending();
            }
            assert.ok(h.liveFrame("victim").width < 600, `victim committed at the shrunk tile: ${JSON.stringify(h.liveFrame("victim"))}`);
            assert.ok(rowWidth(h, "victim") < 600, `victim stays at the shrunk tile: ${JSON.stringify(rowOf(h, "victim"))}`);
            assert.ok(rowWidth(h, "master") > 700, `master keeps its share: ${JSON.stringify(rowOf(h, "master"))}`);
            assert.ok(rowWidth(h, "late") > 300 && rowWidth(h, "late") < 600, `new window keeps its stack half: ${JSON.stringify(rowOf(h, "late"))}`);
        } finally {
            await h.stop();
        }
    });

    it("never leaves a permanently wrong minimum when the commit lands after the grace retry", { timeout: 180000 }, async () => {
        const h = await makeHarness();
        try {
            await discover(h);
            await settleBaseline(h);
            h.addWindow("late", { x: 10, y: 10, width: 100, height: 100 });
            await round(h);
            h.runTimers();
            await h.flushAll();
            assert.ok(writesOf(h, "victim") >= 1, "adapter wrote the shrunk victim tile");
            // Siblings commit promptly; the victim stays silent well
            // past the transient-backoff/grace window, so a retry write
            // fires and its still-unchanged readback is the first real
            // proof the core sees.
            h.commitWindow("master");
            h.commitWindow("late");
            const writesAtLate = writesOf(h, "victim");
            let retried = false;
            for (let i = 0; i < 400; i += 1) {
                await round(h);
                if (writesOf(h, "victim") > writesAtLate) {
                    retried = true;
                    break;
                }
            }
            assert.ok(retried, "a grace-expired retry write eventually fires for the silent victim");
            await round(h);
            await round(h);
            assert.ok(
                rowWidth(h, "victim") > 700,
                `pre-commit retry is misread as a refusal before the very late commit: ${JSON.stringify(rowOf(h, "victim"))}`,
            );
            // However late, the commit itself must disprove the floor:
            // the smaller staged fact clears it and the layout returns
            // to the shrunk tile instead of keeping the old minimum.
            assert.equal(h.commitWindow("victim"), true, "victim still has its deferred configure to commit");
            for (let i = 0; i < 4; i += 1) {
                await round(h);
                h.commitAllPending();
            }
            assert.ok(h.liveFrame("victim").width < 600, `victim committed late at the shrunk tile: ${JSON.stringify(h.liveFrame("victim"))}`);
            assert.ok(
                rowWidth(h, "victim") < 600,
                `late commit clears the false minimum instead of leaving it permanently: ${JSON.stringify(rowOf(h, "victim"))}`,
            );
            assert.ok(rowWidth(h, "master") > 700, `master share is restored once the false floor clears: ${JSON.stringify(rowOf(h, "master"))}`);
        } finally {
            await h.stop();
        }
    });

    it("still learns a real refusal to shrink once the grace retry reports it", { timeout: 180000 }, async () => {
        const h = await makeHarness();
        try {
            await discover(h);
            await settleBaseline(h);
            h.addWindow("late", { x: 10, y: 10, width: 100, height: 100 });
            await round(h);
            h.runTimers();
            await h.flushAll();
            assert.ok(writesOf(h, "victim") >= 1, "adapter wrote the shrunk victim tile");
            h.commitWindow("master");
            h.commitWindow("late");
            // The victim refuses: it commits its buffer at the old
            // size, so KWin's frame never changes and no signal fires.
            h.refuseWindow("victim");
            // Drain only the ordinary <=120ms debounce timers: the
            // first attempt is consumed as transient and the fence
            // wake (620ms) is still pending. No learning yet.
            h.runTimers();
            await h.flushAll();
            assert.ok(rowWidth(h, "victim") < 600, `refusal not learned before the grace retry: ${JSON.stringify(rowOf(h, "victim"))}`);
            // Simulate the wake delay passing on the broker clock
            // (production: the broker monotonic clock runs in real
            // milliseconds; this harness advances it one tick per
            // stamp): discarded stamps move monotonicMs past the
            // 500ms grace without dispatching anything.
            const envelope = (h.calls.find((c) => c.method === "DescribeWorld") as CapturedCall).payload;
            for (let i = 0; i < 600; i += 1) {
                h.broker.stampCapture(envelope);
            }
            // From here no native event fires and no ordinary timer is
            // pending: only the production fence retry wake can drive
            // the retry capture whose grace-expired readback is real.
            let learned = false;
            for (let i = 0; i < 60 && !learned; i += 1) {
                await tick(h);
                const row = rowOf(h, "victim");
                const frame = row === undefined ? null : ((row["frame"] ?? row["alloc"]) as [number, number, number, number] | null);
                if (frame !== null && frame[2] > 700) {
                    learned = true;
                }
            }
            assert.ok(learned, `real refusal is eventually learned as the old-size minimum: ${JSON.stringify(rowOf(h, "victim"))}`);
            assert.ok(h.liveFrame("victim").width >= 750, `victim never shrank: ${JSON.stringify(h.liveFrame("victim"))}`);
            assert.ok(rowWidth(h, "master") < 700, `master yields to the proven victim minimum: ${JSON.stringify(rowOf(h, "master"))}`);
        } finally {
            await h.stop();
        }
    });

    it("goes quiet when a held fence target can never change (learning blocked)", { timeout: 180000 }, async () => {
        const h = await makeHarness();
        try {
            await discover(h);
            await settleBaseline(h);
            // Declared max below the old tile width: core refuses to
            // learn the old size as a floor (declared-maximum
            // contradiction), so the clamp hold keeps publishing the
            // same shrunk target forever and the fence entry survives
            // every report. The self-driven wake must still go quiet:
            // at most one wake per fence entry, whatever core decides.
            h.winById("victim").maxSize = { width: 500, height: 2147483647 };
            h.addWindow("late", { x: 10, y: 10, width: 100, height: 100 });
            await round(h);
            h.runTimers();
            await h.flushAll();
            assert.ok(writesOf(h, "victim") >= 1, "adapter wrote the shrunk victim tile");
            h.commitWindow("master");
            h.commitWindow("late");
            h.refuseWindow("victim");
            const captures = (): number => h.calls.filter((c) => c.method === "DescribeWorld").length;
            // Tick (timers only) until the victim sits under a hold at
            // the unchanged shrunk target with no further writes.
            let settled = false;
            let lastWrites = writesOf(h, "victim");
            let quietTicks = 0;
            for (let i = 0; i < 600 && !settled; i += 1) {
                await tick(h);
                const row = rowOf(h, "victim");
                const writes = writesOf(h, "victim");
                if (row !== undefined && row["frame_hold"] === "constraint-clamp" && rowWidth(h, "victim") < 600 && writes === lastWrites) {
                    quietTicks += 1;
                    settled = quietTicks >= 20;
                } else {
                    quietTicks = 0;
                }
                lastWrites = writes;
            }
            assert.ok(settled, `victim reaches a stable hold at the shrunk target: ${JSON.stringify(rowOf(h, "victim"))}`);
            // Idle shell goes quiet: no further captures from timers alone,
            // even though the held target never changes.
            const before = captures();
            for (let i = 0; i < 60; i += 1) {
                await tick(h);
            }
            assert.equal(captures(), before, "no self-driven captures remain once the wake is spent");
        } finally {
            await h.stop();
        }
    });

    // Shared refusal setup for the wake-gate legs: shrink written and
    // deferred, siblings committed, victim refusing, first attempt
    // consumed transient by the ordinary debounce drain. Returns the
    // harness positioned with only the fence wake timer pending;
    // callers advance the broker clock when their leg needs it.
    async function refusedArmed(h: Harness): Promise<void> {
        await discover(h);
        await settleBaseline(h);
        h.addWindow("late", { x: 10, y: 10, width: 100, height: 100 });
        await round(h);
        h.runTimers();
        await h.flushAll();
        assert.ok(writesOf(h, "victim") >= 1, "adapter wrote the shrunk victim tile");
        h.commitWindow("master");
        h.commitWindow("late");
        h.refuseWindow("victim");
        h.runTimers();
        await h.flushAll();
        assert.ok(rowWidth(h, "victim") < 600, `refusal not learned before the grace retry: ${JSON.stringify(rowOf(h, "victim"))}`);
    }

    // Advance the broker monotonic clock past the 500ms grace without
    // dispatching (production: real milliseconds pass during the wake
    // delay; this harness clock advances one tick per stamp).
    function advanceBroker(h: Harness): void {
        const envelope = (h.calls.find((c) => c.method === "DescribeWorld") as CapturedCall).payload;
        for (let i = 0; i < 600; i += 1) {
            h.broker.stampCapture(envelope);
        }
    }

    async function assertLearnedByTicks(h: Harness): Promise<void> {
        let learned = false;
        for (let i = 0; i < 60 && !learned; i += 1) {
            await tick(h);
            const row = rowOf(h, "victim");
            const frame = row === undefined ? null : ((row["frame"] ?? row["alloc"]) as [number, number, number, number] | null);
            if (frame !== null && frame[2] > 700) {
                learned = true;
            }
        }
        assert.ok(learned, `real refusal is eventually learned as the old-size minimum: ${JSON.stringify(rowOf(h, "victim"))}`);
    }

    it("does not wake while a fullscreen window is live", { timeout: 180000 }, async () => {
        const h = await makeHarness();
        try {
            await refusedArmed(h);
            advanceBroker(h);
            const captures = (): number => h.calls.filter((c) => c.method === "DescribeWorld").length;
            h.winById("master").fullScreen = true;
            const before = captures();
            for (let i = 0; i < 5; i += 1) {
                await tick(h);
            }
            assert.equal(captures(), before, "fence wake produces no capture while a fullscreen window is live");
            assert.ok(rowWidth(h, "victim") < 600, "victim still unlearned under fullscreen");
            // Fullscreen ends: the next ordinary capture re-arms the
            // wake and the refusal is learned timer-only from there.
            h.winById("master").fullScreen = false;
            await round(h);
            await assertLearnedByTicks(h);
        } finally {
            await h.stop();
        }
    });

    // Deliver one native gesture snapshot through the held waiter, as
    // the effect would on the named phase change.
    function deliverGesture(h: Harness, over: Record<string, unknown>): void {
        const call = [...h.gestureCalls].reverse()
            .find((c) => c.method === "WaitGesture" && !h.usedGestureCallbacks.has(c.callback));
        assert.ok(call !== undefined, "expected a pending WaitGesture");
        h.usedGestureCallbacks.add(call.callback);
        call.callback(JSON.stringify({
            v: 1, instance: "gesture-1", serial: "1", revision: "1",
            phase: "released", win: "victim", kind: "move",
            startRect: [800, 0, 800, 600], startCursor: [810, 10], cursor: [1400, 300],
            modalMove: 1, changed: 1, superseded: 0, available: 1, ...over,
        }));
    }

    it("expedited drop capture learns no false minimum and cannot loop with the fence wake", { timeout: 180000 }, async () => {
        const h = await makeHarness();
        try {
            await discover(h);
            await settleBaseline(h);
            h.addWindow("late", { x: 10, y: 10, width: 100, height: 100 });
            await round(h);
            h.runTimers();
            await h.flushAll();
            assert.ok(writesOf(h, "victim") >= 1, "adapter wrote the shrunk victim tile");
            h.commitWindow("master");
            h.commitWindow("late");
            assert.equal(h.liveFrame("victim").width, 788, "victim shrink still pre-commit");
            // The drop release lands while the shrink is uncommitted.
            // Its capture must dispatch at 0 ms (not on the 620 ms
            // fence wake), and that immediate capture still sits
            // inside the 500 ms grace, so its attempt readback stays
            // withheld and no false minimum is learned.
            deliverGesture(h, { phase: "released", cursor: [1400, 300] });
            const expedited = h.timers.filter((t) => t.delayMs === 0 && !t.cancelled && !t.fired);
            assert.equal(expedited.length, 1, "release arms a 0 ms expedited dispatch");
            assert.ok(
                h.timers.some((t) => t.delayMs === 620 && !t.cancelled && !t.fired),
                "fence wake remains armed independently of the expedited dispatch",
            );
            h.runTimers(0);
            await h.flushAll();
            assert.ok(
                rowWidth(h, "victim") < 600,
                `expedited drop capture must not learn the pre-commit size as a minimum: ${JSON.stringify(rowOf(h, "victim"))}`,
            );
            // The client commits late; the layout converges shrunk.
            h.commitAllPending();
            for (let i = 0; i < 4; i += 1) {
                await round(h);
                h.commitAllPending();
            }
            assert.ok(h.liveFrame("victim").width < 600, `victim committed at the shrunk tile: ${JSON.stringify(h.liveFrame("victim"))}`);
            assert.ok(rowWidth(h, "victim") < 600, `victim stays at the shrunk tile: ${JSON.stringify(rowOf(h, "victim"))}`);
            // Loop bound: timer-only ticks (the fence wake included)
            // converge to a stable capture count with no new native
            // events; the expedited wake cannot re-arm the fence wake.
            const captures = (): number => h.calls.filter((c) => c.method === "DescribeWorld").length;
            let lastCount = captures();
            let stable = 0;
            for (let i = 0; i < 12 && stable < 3; i += 1) {
                await tick(h);
                const count = captures();
                if (count === lastCount) {
                    stable += 1;
                } else {
                    stable = 0;
                    lastCount = count;
                }
            }
            assert.equal(stable, 3, "expedited dispatch and fence wake converge with no capture loop");
        } finally {
            await h.stop();
        }
    });

    it("wake survives a capture already in flight", { timeout: 180000 }, async () => {
        const h = await makeHarness();
        try {
            await refusedArmed(h);
            // Start a capture and leave it unanswered (in flight) while
            // the broker clock is still inside the grace window, so its
            // reply is transient-held and its apply records no dirty
            // work. The fence wake then fires into dispatch()'s
            // in-flight fence and its dispatch is eaten; only the owed
            // re-drive after this flight completes can retry.
            h.fire("desktopsChanged");
            h.runTimers();
            const pendingFlight = h.calls.some((c, at) => c.method === "DescribeWorld" && !h.answered.has(at));
            assert.ok(pendingFlight, "a capture is in flight when the wake fires");
            await tick(h);
            advanceBroker(h);
            await assertLearnedByTicks(h);
        } finally {
            await h.stop();
        }
    });
});
