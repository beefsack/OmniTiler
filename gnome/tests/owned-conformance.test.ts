// Stage 4a owned conformance against the real broker/core
// (broker_world_eval --host gnome): owned handshake + settings +
// report through the GNOME producer path (buildReport over an
// observe snapshot), proving seed adoption, stored-intent
// precedence, and shared-mode seed refusal in the real codec.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync } from "node:fs";
import { createInterface } from "node:readline";
import { dirname, join, resolve } from "node:path";

import type { WindowLike } from "gi://Meta";
import type { WorldFocusFeedback, WorldInlineCommandEntry, WorldMemberAttempt, WorldReply } from "../../ts/world-client/src/index";
import { applyWorldReply, type ApplyOutcome } from "../src/apply";
import type { GnomeDbusTransport } from "../src/dbus-client";
import type { ObserveSnapshot } from "../src/observe";
import { buildReport, type RetainedAttempts } from "../src/report";
import { createState, gnomeIdentity, gnomeOwnedCapabilities, type RuntimeState } from "../src/runtime-state";
import { createGnomeIntentStore } from "../src/world-intent";
import { GnomeWorldClient } from "../src/world-client";
import { FakeWindow, applyHost, observedFact, readyConfig } from "./support/shell-fakes";

function repoRoot(): string {
    let dir = resolve(process.cwd());
    for (let depth = 0; depth < 5; depth += 1) {
        if (existsSync(join(dir, "Cargo.toml"))) {
            return dir;
        }
        dir = dirname(dir);
    }
    throw new Error("repo root not found");
}

class BrokerEvalTransport implements GnomeDbusTransport {
    private readonly proc: ChildProcess;
    private readonly waiters: Array<{ resolve: (reply: string) => void; reject: (error: Error) => void }> = [];
    private dead: string | null = null;

    private constructor(proc: ChildProcess) {
        this.proc = proc;
        const stdout = proc.stdout;
        assert.ok(stdout !== null && stdout !== undefined);
        createInterface({ input: stdout }).on("line", (line: string) => {
            this.waiters.shift()?.resolve(line);
        });
        proc.on("error", (error) => this.failAll(error instanceof Error ? error : new Error(String(error))));
        proc.on("close", (code, signal) => {
            this.failAll(new Error(`broker_world_eval exited code=${String(code)} signal=${String(signal)}`));
        });
    }

    static start(): BrokerEvalTransport {
        return new BrokerEvalTransport(
            spawn("cargo", ["run", "--offline", "-q", "-p", "tiler-broker", "--example", "broker_world_eval", "--", "--host", "gnome"], {
                cwd: repoRoot(),
                stdio: ["pipe", "pipe", "pipe"],
            }),
        );
    }

    private failAll(error: Error): void {
        if (this.dead === null) {
            this.dead = error.message;
        }
        while (this.waiters.length > 0) {
            this.waiters.shift()?.reject(error);
        }
    }

    get ready(): boolean {
        return this.dead === null;
    }

    get currentOwner(): string | null {
        return this.dead === null ? ":1.eval" : null;
    }

    watchCapturePause(): () => void {
        return () => undefined;
    }

    restoreShortcutPreimage(): Promise<void> {
        return Promise.reject(new Error("owned conformance stub: restore unsupported"));
    }

    sendLifecycleHint(payload: string): Promise<string> {
        return this.call("DiscoverWorld", payload);
    }

    cancelInFlight(): void {
        // No in-flight Gio calls exist on this seam.
    }

    dispose(): void {
        void this.close();
    }

    call(method: string, payload: string): Promise<string> {
        if (this.dead !== null) {
            return Promise.reject(new Error(this.dead));
        }
        const line = JSON.stringify({ method, body: payload });
        let resolveFn: (reply: string) => void = () => undefined;
        let rejectFn: (error: Error) => void = () => undefined;
        const promise = new Promise<string>((resolvePromise, rejectPromise) => {
            resolveFn = resolvePromise;
            rejectFn = rejectPromise;
        });
        this.waiters.push({ resolve: resolveFn, reject: rejectFn });
        this.proc.stdin?.write(`${line}\n`, (error) => {
            if (error) {
                rejectFn(error instanceof Error ? error : new Error(String(error)));
            }
        });
        return promise;
    }

    watchName(): () => void {
        return () => undefined;
    }

    async close(): Promise<void> {
        try {
            this.proc.stdin?.end();
        } catch (error) {
            void error;
        }
        await new Promise<void>((resolvePromise) => {
            const timer = setTimeout(() => {
                try {
                    this.proc.kill("SIGKILL");
                } catch (error) {
                    void error;
                }
                resolvePromise();
            }, 3000);
            this.proc.on("exit", () => {
                clearTimeout(timer);
                resolvePromise();
            });
        });
    }
}

const EMPTY_RETAINED: RetainedAttempts = { frames: [], members: [], views: [], states: [], creations: [], focus: [] };

const STORED_HOME_WS5 =
    "{\"v\":1,\"float\":null,\"stickyPrior\":null,\"home\":{\"ws\":5,\"manufacturer\":\"ACME\",\"model\":\"Mon\",\"serial\":\"S1\",\"connector\":\"HDMI-1\"}}";

function ownedSnapshot(homeSeed: number | null): ObserveSnapshot {
    const win = {
        ...observedFact("win-a", { x: 0, y: 0, w: 800, h: 600 }),
        out: "out-a",
        homeSeed,
        suppressedByUs: false,
    };
    return {
        windows: [win],
        native: [],
        focusedGlobal: "win-a",
        foregroundKnown: true,
        complete: true,
        workspaceCount: 1,
        primaryOnly: false,
        displayConfig: readyConfig(),
        outputs: [{
            out: "out-a",
            connector: "HDMI-1",
            manufacturer: "ACME",
            model: "Mon",
            serial: "S1",
            full: { x: 0, y: 0, w: 1920, h: 1080 },
            work: { x: 0, y: 0, w: 1920, h: 1040 },
            scale: 1,
            monitorIndex: 0,
        }],
    };
}

// Two-output owned snapshot for send settlement (stage 4b-2):
// win-a homes on the given output (suppressed when ledger-hidden),
// win-b keeps out-b's view populated.
function sendSnapshot(winAOut: string, winASuppressed = false, focusedWin = "win-a"): ObserveSnapshot {
    const winA = {
        ...observedFact("win-a", { x: 0, y: 0, w: 800, h: 600 }),
        out: winAOut,
        nativeWs: "",
        homeSeed: null,
        suppressedByUs: winASuppressed,
        hidden: winASuppressed,
    };
    const winB = {
        ...observedFact("win-b", { x: 1920, y: 0, w: 800, h: 600 }),
        out: "out-b",
        nativeWs: "",
        homeSeed: null,
        suppressedByUs: false,
        hidden: false,
    };
    return {
        windows: [winA, winB],
        native: [],
        focusedGlobal: focusedWin,
        foregroundKnown: true,
        complete: true,
        workspaceCount: 3,
        primaryOnly: false,
        displayConfig: readyConfig(),
        outputs: [
            {
                out: "out-a", connector: "HDMI-1", manufacturer: "ACME", model: "Mon", serial: "S1",
                full: { x: 0, y: 0, w: 1920, h: 1080 }, work: { x: 0, y: 0, w: 1920, h: 1040 }, scale: 1, monitorIndex: 0,
            },
            {
                out: "out-b", connector: "DP-1", manufacturer: "ACME", model: "Mon", serial: "S2",
                full: { x: 1920, y: 0, w: 1920, h: 1080 }, work: { x: 1920, y: 0, w: 1920, h: 1040 }, scale: 1, monitorIndex: 1,
            },
        ],
    };
}

async function captureWith(
    client: GnomeWorldClient,
    snap: ObserveSnapshot,
    members: readonly WorldMemberAttempt[],
    commands?: readonly WorldInlineCommandEntry[],
): Promise<WorldReply> {
    const inner = buildReport(snap, [], { ...EMPTY_RETAINED, members: [...members] }, 0, {
        ownedMode: true,
        suppressionAvailable: true,
        intentRecords: [],
    });
    assert.ok(inner !== null, "send conformance report must encode");
    const cap = await client.capture(inner, commands === undefined ? undefined : { inlineCommands: commands });
    assert.equal(cap.status, "ok", JSON.stringify(cap));
    assert.ok(cap.status === "ok");
    return cap.value.reply;
}

// The production apply lane over a fake live window whose monitor
// index is the ground truth (move_to_monitor lands it), with the
// previous reply's logical home as the receipt preimage.
function sendApply(
    reply: WorldReply,
    liveWin: FakeWindow,
    prevHome: { out: string; ws: string } | null,
    sourceOut: string,
): ApplyOutcome {
    const host = applyHost({
        windows: new Map([["win-a", liveWin as unknown as WindowLike]]),
        focused: "win-a",
        scope: [],
        ownedMode: true,
        monitorIndexByOut: { "out-a": 0, "out-b": 1 },
        liveMembership: (win: WindowLike): { out: string; ws: string } => ({
            out: (win as unknown as FakeWindow).monitor === 1 ? "out-b" : "out-a",
            ws: "",
        }),
        previousLogicalHome: (): { out: string; ws: string } | null => prevHome,
        // Broker attempt clocks must not run ahead of the reply
        // clock that carries them.
        nowMs: (): string => reply.clock,
    });
    const observed = new Map([
        ["win-a", { ...observedFact("win-a", { x: 0, y: 0, w: 800, h: 600 }), out: sourceOut, nativeWs: "" }],
    ]);
    return applyWorldReply(host, reply, observed, false);
}

function ownedInner(homeSeed: number | null, intentRecords: Array<{ win: string; data: string }>): string {
    const inner = buildReport(ownedSnapshot(homeSeed), [], EMPTY_RETAINED, 0, {
        ownedMode: true,
        suppressionAvailable: true,
        intentRecords,
    });
    assert.ok(inner !== null, "owned report must encode");
    assert.equal(inner.includes("\"suppressionAvailable\":true"), true);
    return inner;
}

async function boundOwnedClient(transport: BrokerEvalTransport, mode: string): Promise<GnomeWorldClient> {
    const client = new GnomeWorldClient({
        transport,
        identity: gnomeIdentity(),
        capabilities: gnomeOwnedCapabilities(false),
        adapterIdProvider: (): string => "gnome-owned-conformance-1",
    });
    const hs = await client.handshake();
    assert.equal(hs.status, "ok", JSON.stringify(hs));
    const st = await client.settings([["mode", mode], ["gap", 8], ["outer", 8]]);
    assert.equal(st.status, "ok", JSON.stringify(st));
    if (st.status === "ok") {
        assert.equal(st.value.status, "accepted", JSON.stringify(st.value.diagnostics));
    }
    assert.equal(client.bound, true);
    return client;
}

function desiredHomeWs(data: string | null): number | null {
    if (data === null) {
        return null;
    }
    const parsed = JSON.parse(data) as { home?: { ws?: unknown } | null };
    return typeof parsed.home?.ws === "number" ? parsed.home.ws : null;
}

// In-memory broker for the intent-store wire only: persists the
// exact WriteFloatIntent records and serves them back on
// ReadFloatIntent, in the closed reply shapes the store accepts.
class FakeIntentBroker implements GnomeDbusTransport {
    private readonly records = new Map<string, string>();

    get ready(): boolean {
        return true;
    }

    get currentOwner(): string | null {
        return ":1.fake";
    }

    watchCapturePause(): () => void {
        return () => undefined;
    }

    restoreShortcutPreimage(): Promise<void> {
        return Promise.reject(new Error("fake broker: restore unsupported"));
    }

    sendLifecycleHint(): Promise<string> {
        return Promise.reject(new Error("fake broker: hint unsupported"));
    }

    cancelInFlight(): void {
        // Replies settle synchronously on microtasks; nothing flies.
    }

    dispose(): void {
        // Stateless across dispose by design (restart survival).
    }

    watchName(): () => void {
        return () => undefined;
    }

    call(method: string, payload: string): Promise<string> {
        const body = JSON.parse(payload) as {
            correlation_id?: unknown;
            records?: Array<{ win: string; data: string }>;
        };
        const corr = typeof body.correlation_id === "string" ? body.correlation_id : "";
        if (method === "ReadFloatIntent") {
            const rows = [...this.records.entries()]
                .sort(([a], [b]) => (a < b ? -1 : 1))
                .map(([win, data]) => ({ win, data }));
            return Promise.resolve(JSON.stringify({
                v: 2,
                correlation_id: corr,
                outcome: "ok",
                records: rows,
                stored: rows.length,
                returned: rows.length,
            }));
        }
        if (method === "WriteFloatIntent") {
            const rows = body.records ?? [];
            this.records.clear();
            for (const row of rows) {
                this.records.set(row.win, row.data);
            }
            return Promise.resolve(JSON.stringify({
                v: 2,
                correlation_id: corr,
                outcome: "stored",
                stored: rows.length,
            }));
        }
        return Promise.reject(new Error(`fake broker: unexpected method ${method}`));
    }
}

// Hotplug sequences (stage 3 pause prerequisite): flexible
// two/three-output owned snapshots. `out` on a window fact is the
// output Mutter currently reports it on; the logical home is
// whatever the broker publishes back.
interface HotWin {
    readonly win: string;
    readonly out: string;
    readonly suppressed?: boolean;
}

const HOT_OUTPUT_ROWS: Record<string, ObserveSnapshot["outputs"][number]> = {
    "out-a": {
        out: "out-a", connector: "HDMI-1", manufacturer: "ACME", model: "Mon", serial: "S1",
        full: { x: 0, y: 0, w: 1920, h: 1080 }, work: { x: 0, y: 0, w: 1920, h: 1040 }, scale: 1, monitorIndex: 0,
    },
    "out-b": {
        out: "out-b", connector: "DP-1", manufacturer: "ACME", model: "Mon", serial: "S2",
        full: { x: 1920, y: 0, w: 1920, h: 1080 }, work: { x: 1920, y: 0, w: 1920, h: 1040 }, scale: 1, monitorIndex: 1,
    },
    "out-c": {
        out: "out-c", connector: "DP-2", manufacturer: "ACME", model: "Mon", serial: "S3",
        full: { x: 3840, y: 0, w: 1920, h: 1080 }, work: { x: 3840, y: 0, w: 1920, h: 1040 }, scale: 1, monitorIndex: 2,
    },
};

function hotplugSnapshot(
    windows: readonly HotWin[],
    outs: readonly string[],
    focusedGlobal: string,
): ObserveSnapshot {
    return {
        windows: windows.map((w, index) => {
            const suppressed = w.suppressed === true;
            return {
                ...observedFact(w.win, { x: index * 820, y: 0, w: 800, h: 600 }),
                out: w.out,
                nativeWs: "",
                homeSeed: null,
                suppressedByUs: suppressed,
                hidden: suppressed,
            };
        }),
        native: [],
        focusedGlobal,
        foregroundKnown: true,
        complete: true,
        workspaceCount: 1,
        primaryOnly: false,
        displayConfig: readyConfig(),
        outputs: outs.map((out) => HOT_OUTPUT_ROWS[out] as ObserveSnapshot["outputs"][number]),
    };
}

async function captureHot(
    client: GnomeWorldClient,
    snap: ObserveSnapshot,
    primaryIndex: number,
    members: readonly WorldMemberAttempt[] = [],
    commands?: readonly WorldInlineCommandEntry[],
): Promise<WorldReply> {
    const inner = buildReport(snap, [], { ...EMPTY_RETAINED, members: [...members] }, primaryIndex, {
        ownedMode: true,
        suppressionAvailable: true,
        intentRecords: [],
    });
    assert.ok(inner !== null, "hotplug report must encode");
    const cap = await client.capture(inner, commands === undefined ? undefined : { inlineCommands: commands });
    assert.equal(cap.status, "ok", JSON.stringify(cap));
    assert.ok(cap.status === "ok");
    return cap.value.reply;
}

function rowOf(reply: WorldReply, win: string): WorldReply["windows"][number] {
    const row = reply.windows.find((candidate) => candidate.win === win);
    assert.ok(row !== undefined, `no row for ${win}: ${JSON.stringify(reply.windows)}`);
    return row;
}

function desiredHome(data: string | null | undefined): { ws?: unknown; serial?: unknown; connector?: unknown } | null {
    if (data === null || data === undefined) {
        return null;
    }
    const parsed = JSON.parse(data) as { home?: { ws?: unknown; serial?: unknown; connector?: unknown } | null };
    return parsed.home ?? null;
}

// Generalised sendApply for any window/output (stage 4b-2 lane):
// the fake monitor index is ground truth for live membership.
function applyMemberFor(
    reply: WorldReply,
    winId: string,
    monitor: number,
    prevHome: { out: string; ws: string } | null,
    sourceOut: string,
): ApplyOutcome {
    const liveWin = new FakeWindow(1, "App", { x: 0, y: 0, width: 800, height: 600 }, null);
    liveWin.monitor = monitor;
    const host = applyHost({
        windows: new Map([[winId, liveWin as unknown as WindowLike]]),
        focused: winId,
        scope: [],
        ownedMode: true,
        monitorIndexByOut: { "out-a": 0, "out-b": 1, "out-c": 2 },
        liveMembership: (): { out: string; ws: string } => ({
            out: monitor === 2 ? "out-c" : monitor === 1 ? "out-b" : "out-a",
            ws: "",
        }),
        previousLogicalHome: (): { out: string; ws: string } | null => prevHome,
        nowMs: (): string => reply.clock,
    });
    const observed = new Map([
        [winId, { ...observedFact(winId, { x: 0, y: 0, w: 800, h: 600 }), out: sourceOut, nativeWs: "" }],
    ]);
    return applyWorldReply(host, reply, observed, false);
}

// Boot: win-a sent to a hidden row on out-b, win-b on out-b's
// view, win-c on out-a's view (plus caller extras, e.g. win-d on
// out-c). Returns the logical ws ids at boot.
async function bootHotplug(
    client: GnomeWorldClient,
    outs: readonly string[],
    primaryIndex: number,
    extra: readonly HotWin[] = [],
): Promise<{ readonly viewA: string; readonly viewB: string; readonly hiddenB: string }> {
    const bootWins: HotWin[] = [
        { win: "win-a", out: "out-b" },
        { win: "win-b", out: "out-b" },
        { win: "win-c", out: "out-a" },
        ...extra,
    ];
    const reply0 = await captureHot(client, hotplugSnapshot(bootWins, outs, "win-a"), primaryIndex);
    const viewB = rowOf(reply0, "win-b").ws;
    const viewA = rowOf(reply0, "win-c").ws;
    assert.equal(rowOf(reply0, "win-a").out, "out-b");
    assert.equal(rowOf(reply0, "win-a").ws, viewB);
    assert.equal(rowOf(reply0, "win-c").out, "out-a");
    const reply1 = await captureHot(client, hotplugSnapshot(bootWins, outs, "win-a"), primaryIndex, [], [
        { op: "send-relative", win: "win-a", source: { explicit: "out-b" }, delta: 1, follow: false },
    ]);
    const flight = reply1.transfers.find((t) => t.kind === "window" && t.win === "win-a");
    assert.ok(flight !== undefined, JSON.stringify(reply1.transfers));
    const hiddenB = rowOf(reply1, "win-a").ws;
    assert.notEqual(hiddenB, viewB);
    const outcome = applyMemberFor(reply1, "win-a", 1, { out: "out-b", ws: viewB }, "out-b");
    assert.equal(outcome.members.length, 1, JSON.stringify(outcome));
    const settledWins = bootWins.map((w) => (w.win === "win-a" ? { ...w, suppressed: true } : w));
    const reply2 = await captureHot(client, hotplugSnapshot(settledWins, outs, "win-c"), primaryIndex, outcome.members);
    assert.equal(reply2.transfers.some((t) => t.kind === "window" && t.win === "win-a"), false, "boot send flight must retire");
    assert.equal(rowOf(reply2, "win-a").ws, hiddenB);
    assert.equal(rowOf(reply2, "win-a").visibility?.shown, false);
    return { viewA, viewB, hiddenB };
}

async function untilHydrated(
    store: { isHydrated: (gen: string | null) => boolean },
    gen: string | null,
): Promise<void> {
    for (let tick = 0; tick < 100 && !store.isHydrated(gen); tick += 1) {
        await Promise.resolve();
    }
    assert.equal(store.isHydrated(gen), true);
}

function persistAsync(store: { persist: (done?: (ok: boolean) => void) => void }): Promise<boolean> {
    return new Promise<boolean>((resolvePromise) => {
        store.persist((ok: boolean): void => {
            resolvePromise(ok);
        });
    });
}

describe("owned conformance against broker_world_eval --host gnome", () => {
    it("adopts the homeSeed on first admission with no stored intent", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const cap = await client.capture(ownedInner(2, []));
            assert.equal(cap.status, "ok", JSON.stringify(cap));
            if (cap.status === "ok") {
                assert.equal(cap.value.reply.ready, true);
                const desire = cap.value.reply.intentDesired.find((d) => d.win === "win-a");
                assert.ok(desire !== undefined, JSON.stringify(cap.value.reply.intentDesired));
                // Seed 2 adopted: a home rides (ordinal compacts to
                // 1 with a single window - empty rows prune, design
                // section 4) naming this output's identity. The
                // no-seed control below lands on ordinal 0.
                assert.equal(desiredHomeWs(desire.data), 1);
                const parsed = JSON.parse(desire.data ?? "{}") as { home?: { connector?: unknown } };
                assert.equal(parsed.home?.connector, "HDMI-1");
            }
        } finally {
            await transport.close();
        }
    });

    it("lets a stored intent home override the seed", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            // Two windows, both seeded 2: win-b seeds alone to
            // ordinal 2, win-a carries a stored home at ordinal 5.
            // Stored intent wins, so win-a homes strictly past
            // win-b (empty ordinals compact, so positions, not raw
            // seed values, are what can be pinned). If the seed
            // overrode the stored record both would share one home.
            const snap = ownedSnapshot(2);
            const winB = {
                ...observedFact("win-b", { x: 820, y: 0, w: 800, h: 600 }),
                out: "out-a",
                homeSeed: 2,
                suppressedByUs: false,
            };
            const inner = buildReport(
                { ...snap, windows: [...snap.windows, winB] },
                [],
                EMPTY_RETAINED,
                0,
                {
                    ownedMode: true,
                    suppressionAvailable: true,
                    intentRecords: [{ win: "win-a", data: STORED_HOME_WS5 }],
                },
            );
            assert.ok(inner !== null);
            const cap = await client.capture(inner);
            assert.equal(cap.status, "ok", JSON.stringify(cap));
            if (cap.status === "ok") {
                assert.equal(cap.value.reply.ready, true);
                const desireA = cap.value.reply.intentDesired.find((d) => d.win === "win-a");
                const desireB = cap.value.reply.intentDesired.find((d) => d.win === "win-b");
                assert.ok(desireA !== undefined && desireB !== undefined, JSON.stringify(cap.value.reply.intentDesired));
                assert.equal(desiredHomeWs(desireB.data), 1);
                assert.equal(desiredHomeWs(desireA.data), 2);
            }
        } finally {
            await transport.close();
        }
    });

    it("pins output-arm wire bytes (no home payload) and the real broker admits them", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const sample = {
                obs: "2",
                lifetimeMatched: true,
                visible: true,
                suppressionOwned: false,
                minimized: false,
                hostHidden: false,
            };
            const focus: WorldFocusFeedback[] = [{
                id: "fb-out-arm",
                target: "win-a",
                rev: "1",
                disposition: { kind: "called", setter: "accepted" },
                reason: "",
                pre: null,
                post: "win-a",
                foregroundProven: true,
                arrival: [{
                    win: "win-a",
                    obs: "2",
                    before: sample,
                    kind: "output",
                    out: "out-a",
                    home: null,
                    frame: [8, 8, 800, 600],
                    after: sample,
                }],
                attemptMs: "7",
            }];
            const inner = buildReport(ownedSnapshot(null), [], { ...EMPTY_RETAINED, focus }, 0, {
                ownedMode: true,
                suppressionAvailable: true,
                intentRecords: [],
            });
            assert.ok(inner !== null, "owned report with output arm must encode");
            assert.ok(inner.includes("\"kind\":\"output\",\"out\":\"out-a\""));
            assert.ok(!inner.includes("\"kind\":\"output\",\"out\":\"out-a\",\"home\":{"), "output arm rides no home payload");
            const cap = await client.capture(inner);
            assert.equal(cap.status, "ok", JSON.stringify(cap));
            if (cap.status === "ok") {
                assert.equal(cap.value.reply.ready, true);
            }
        } finally {
            await transport.close();
        }
    });

    it("restores persisted intent bytes across a fresh store (extension restart)", async () => {
        const broker = new FakeIntentBroker();
        const state = createState();
        state.transport = broker;
        state.client = {
            generation: "gen-1",
            // The store adapter now routes through the client's
            // intent lane; the fake broker is that lane's transport.
            callIntentRequest: (method: string, payload: string): Promise<string> => broker.call(method, payload),
        } as unknown as RuntimeState["client"];
        const store1 = createGnomeIntentStore(state);
        assert.ok(store1 !== null);
        store1.seed("gen-1");
        await untilHydrated(store1, "gen-1");
        store1.setDesired([{ win: "win-a", data: STORED_HOME_WS5 }], "gen-1");
        assert.equal(await persistAsync(store1), true);
        store1.stop();
        // Restart: a fresh store over the same broker must seed
        // back the exact persisted bytes.
        const store2 = createGnomeIntentStore(state);
        assert.ok(store2 !== null);
        try {
            store2.seed("gen-1");
            await untilHydrated(store2, "gen-1");
            const records = store2.recordsForReport(new Set(["win-a"]));
            assert.deepEqual(records, [{ win: "win-a", data: STORED_HOME_WS5 }]);
            // And those restored bytes reach buildReport and win
            // over the seed in the real broker (two-window
            // positions, as in the stored-override case above).
            const transport = BrokerEvalTransport.start();
            try {
                const client = await boundOwnedClient(transport, "per-output-local");
                const snap = ownedSnapshot(2);
                const winB = {
                    ...observedFact("win-b", { x: 820, y: 0, w: 800, h: 600 }),
                    out: "out-a",
                    homeSeed: 2,
                    suppressedByUs: false,
                };
                const inner = buildReport(
                    { ...snap, windows: [...snap.windows, winB] },
                    [],
                    EMPTY_RETAINED,
                    0,
                    { ownedMode: true, suppressionAvailable: true, intentRecords: records },
                );
                assert.ok(inner !== null);
                const cap = await client.capture(inner);
                assert.equal(cap.status, "ok", JSON.stringify(cap));
                if (cap.status === "ok") {
                    const desireA = cap.value.reply.intentDesired.find((d) => d.win === "win-a");
                    const desireB = cap.value.reply.intentDesired.find((d) => d.win === "win-b");
                    assert.ok(desireA !== undefined && desireB !== undefined, JSON.stringify(cap.value.reply.intentDesired));
                    assert.equal(desiredHomeWs(desireB.data), 1);
                    assert.equal(desiredHomeWs(desireA.data), 2);
                }
            } finally {
                await transport.close();
            }
        } finally {
            store2.stop();
        }
    });

    it("ignores seeds under a shared workspace mode", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "shared");
            const cap = await client.capture(ownedInner(2, []));
            assert.equal(cap.status, "ok", JSON.stringify(cap));
            if (cap.status === "ok") {
                assert.equal(cap.value.reply.ready, true);
                const desire = cap.value.reply.intentDesired.find((d) => d.win === "win-a");
                assert.ok(desire !== undefined, JSON.stringify(cap.value.reply.intentDesired));
                // Seed refused under shared: the window homes to
                // the current view (ordinal 0), where the adopted
                // seed above compacts to ordinal 1.
                assert.equal(desiredHomeWs(desire.data), 0);
            }
        } finally {
            await transport.close();
        }
    });

    it("retires a same-output send flight on the already-at-target receipt", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const reply0 = await captureWith(client, sendSnapshot("out-a"), []);
            const home0 = reply0.windows.find((row) => row.win === "win-a");
            assert.ok(home0 !== undefined, JSON.stringify(reply0.windows));
            const reply1 = await captureWith(client, sendSnapshot("out-a"), [], [
                { op: "send-relative", win: "win-a", source: { explicit: "out-a" }, delta: 1, follow: false },
            ]);
            const flight = reply1.transfers.find((t) => t.kind === "window" && t.win === "win-a");
            assert.ok(flight !== undefined, JSON.stringify(reply1.transfers));
            assert.equal(flight.out, "out-a");
            assert.notEqual(flight.ws, home0.ws);
            assert.equal(reply1.windows.find((row) => row.win === "win-a")?.ws, flight.ws);
            const liveWin = new FakeWindow(1, "App", { x: 0, y: 0, width: 800, height: 600 }, null);
            const outcome = sendApply(reply1, liveWin, { out: home0.out, ws: home0.ws }, "out-a");
            assert.deepEqual(liveWin.monitorCalls, [], "same-output send makes no monitor call");
            assert.equal(outcome.members.length, 1, JSON.stringify(outcome.members));
            assert.deepEqual(outcome.members[0]?.disposition, { kind: "already-at-target" });
            assert.deepEqual(outcome.members[0]?.pre, { kind: "logical", out: "out-a", ws: flight.ws });
            assert.deepEqual(outcome.members[0]?.post, { kind: "logical", out: "out-a", ws: flight.ws });
            const reply2 = await captureWith(client, sendSnapshot("out-a"), outcome.members);
            assert.equal(
                reply2.transfers.some((t) => t.kind === "window" && t.win === "win-a"),
                false,
                `flight must retire: ${JSON.stringify(reply2.transfers)}`,
            );
            // A later selection including the window is no longer
            // blocked by the retired flight: its follow focus
            // surfaces on the capture after that flight retires.
            const reply3 = await captureWith(client, sendSnapshot("out-a"), [], [
                { op: "send", win: "win-a", out: "out-a", ws: home0.ws, follow: true },
            ]);
            assert.ok(reply3.transfers.some((t) => t.kind === "window" && t.win === "win-a"));
            const backOutcome = sendApply(reply3, new FakeWindow(1, "App", { x: 0, y: 0, width: 800, height: 600 }, null), { out: "out-a", ws: flight.ws }, "out-a");
            assert.equal(backOutcome.members.length, 1);
            const reply4 = await captureWith(client, sendSnapshot("out-a", false, "win-b"), backOutcome.members);
            assert.equal(reply4.transfers.some((t) => t.kind === "window" && t.win === "win-a"), false);
            // The retired flight no longer blocks a later selection
            // including the window (real follow activation is
            // proven in the extension rig; this report carries no
            // presentation view material).
            const reply5 = await captureWith(client, sendSnapshot("out-a", false, "win-b"), [], [
                { op: "focus", win: "win-a" },
            ]);
            assert.ok(reply5.focusRequest !== null && reply5.focusRequest !== undefined, JSON.stringify(reply5.focusRequest));
            assert.equal(reply5.focusRequest?.kind === "window" ? reply5.focusRequest.target : undefined, "win-a");
        } finally {
            await transport.close();
        }
    });

    it("same-output follow: core envelope targets the destination and persists after retirement", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const reply0 = await captureWith(client, sendSnapshot("out-a"), []);
            const home0 = reply0.windows.find((row) => row.win === "win-a");
            assert.ok(home0 !== undefined);
            const reply1 = await captureWith(client, sendSnapshot("out-a"), [], [
                { op: "send-relative", win: "win-a", source: { explicit: "out-a" }, delta: 1, follow: true },
            ]);
            const flight = reply1.transfers.find((t) => t.kind === "window" && t.win === "win-a");
            assert.ok(flight !== undefined, JSON.stringify(reply1.transfers));
            const request1 = reply1.focusRequest;
            assert.ok(request1 !== null && request1 !== undefined, "follow send carries a focus request");
            assert.equal(request1?.kind === "window" ? request1.target : undefined, "win-a");
            assert.equal(request1?.out, "out-a");
            assert.equal(request1?.ws, flight.ws, "request targets the destination, not the source");
            assert.equal(request1?.afterShown?.op, flight.op);
            assert.ok(
                request1?.afterShown?.members.some((member) => member.win === "win-a" && member.out === "out-a" && member.ws === flight.ws),
                JSON.stringify(request1?.afterShown),
            );
            const liveWin = new FakeWindow(1, "App", { x: 0, y: 0, width: 800, height: 600 }, null);
            const outcome = sendApply(reply1, liveWin, { out: home0.out, ws: home0.ws }, "out-a");
            assert.equal(outcome.members.length, 1);
            assert.deepEqual(outcome.members[0]?.disposition, { kind: "already-at-target" });
            // Arrival member ledger-hidden this fresh capture, so
            // arrival is unproven (foreground stays the target).
            const reply2 = await captureWith(client, sendSnapshot("out-a", true, "win-a"), outcome.members);
            assert.equal(reply2.transfers.some((t) => t.kind === "window" && t.win === "win-a"), false);
            const request2 = reply2.focusRequest;
            assert.ok(request2 !== null && request2 !== undefined, "follow request persists unblocked after retirement");
            assert.equal(request2?.kind === "window" ? request2.target : undefined, "win-a");
            assert.equal(request2?.ws, flight.ws);
        } finally {
            await transport.close();
        }
    });

    it("retires a cross-output send flight on the called receipt after the move", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const reply0 = await captureWith(client, sendSnapshot("out-a"), []);
            const home0 = reply0.windows.find((row) => row.win === "win-a");
            assert.ok(home0 !== undefined);
            const reply1 = await captureWith(client, sendSnapshot("out-a"), [], [
                { op: "send-directional", win: "win-a", direction: "right", follow: false },
            ]);
            const flight = reply1.transfers.find((t) => t.kind === "window" && t.win === "win-a");
            assert.ok(flight !== undefined, JSON.stringify(reply1.transfers));
            assert.equal(flight.out, "out-b");
            const targetWs = flight.ws;
            assert.equal(reply1.windows.find((row) => row.win === "win-a")?.out, "out-b");
            const liveWin = new FakeWindow(1, "App", { x: 0, y: 0, width: 800, height: 600 }, null);
            const outcome = sendApply(reply1, liveWin, { out: home0.out, ws: home0.ws }, "out-a");
            assert.deepEqual(liveWin.monitorCalls, [1], "cross-output send moves the live window once");
            assert.equal(outcome.members.length, 1, JSON.stringify(outcome.members));
            assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
            assert.deepEqual(outcome.members[0]?.pre, { kind: "logical", out: home0.out, ws: home0.ws });
            assert.deepEqual(outcome.members[0]?.post, { kind: "logical", out: "out-b", ws: targetWs });
            const reply2 = await captureWith(client, sendSnapshot("out-b"), outcome.members);
            assert.equal(
                reply2.transfers.some((t) => t.kind === "window" && t.win === "win-a"),
                false,
                `flight must retire: ${JSON.stringify(reply2.transfers)}`,
            );
            const reply3 = await captureWith(client, sendSnapshot("out-b"), [], [
                { op: "send-directional", win: "win-a", direction: "left", follow: true },
            ]);
            assert.ok(reply3.transfers.some((t) => t.kind === "window" && t.win === "win-a" && t.out === "out-a"));
            const backWin = new FakeWindow(1, "App", { x: 1920, y: 0, width: 800, height: 600 }, null);
            backWin.monitor = 1;
            const backOutcome = sendApply(reply3, backWin, { out: "out-b", ws: targetWs }, "out-b");
            assert.equal(backWin.monitor, 0);
            assert.equal(backOutcome.members.length, 1);
            const reply4 = await captureWith(client, sendSnapshot("out-a", false, "win-b"), backOutcome.members);
            assert.equal(reply4.transfers.some((t) => t.kind === "window" && t.win === "win-a"), false);
            const reply5 = await captureWith(client, sendSnapshot("out-a", false, "win-b"), [], [
                { op: "focus", win: "win-a" },
            ]);
            assert.ok(reply5.focusRequest !== null && reply5.focusRequest !== undefined, JSON.stringify(reply5.focusRequest));
            assert.equal(reply5.focusRequest?.kind === "window" ? reply5.focusRequest.target : undefined, "win-a");
        } finally {
            await transport.close();
        }
    });

    it("cross-output follow: request targets the destination, survives retirement, spends on proven foreground there", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const reply0 = await captureWith(client, sendSnapshot("out-a"), []);
            const home0 = reply0.windows.find((row) => row.win === "win-a");
            assert.ok(home0 !== undefined);
            const reply1 = await captureWith(client, sendSnapshot("out-a"), [], [
                { op: "send-directional", win: "win-a", direction: "right", follow: true },
            ]);
            const flight = reply1.transfers.find((t) => t.kind === "window" && t.win === "win-a" && t.out === "out-b");
            assert.ok(flight !== undefined, JSON.stringify(reply1.transfers));
            // Real broker, focused sender: the frozen binding
            // carries the mover at the destination, and the
            // request's slot home is the destination (updated
            // from the frozen member at freeze), never the source.
            const request1 = reply1.focusRequest;
            assert.ok(request1 !== null && request1 !== undefined, "follow send carries a focus request");
            assert.equal(request1?.kind === "window" ? request1.target : undefined, "win-a");
            assert.equal(request1?.out, "out-b", "request targets the destination output");
            assert.equal(request1?.ws, flight.ws, "request targets the destination workspace");
            assert.equal(request1?.afterShown?.op, flight.op);
            const mover = request1?.afterShown?.members.find((member) => member.win === "win-a");
            assert.ok(mover !== undefined, `mover frozen in afterShown: ${JSON.stringify(request1?.afterShown)}`);
            assert.equal(mover?.out, "out-b");
            assert.equal(mover?.ws, flight.ws);
            const moverRow = reply1.windows.find((row) => row.win === "win-a");
            assert.ok(moverRow?.frame != null, "published destination frame rides the window row");
            const liveWin = new FakeWindow(1, "App", { x: 0, y: 0, width: 800, height: 600 }, null);
            const outcome = sendApply(reply1, liveWin, { out: home0.out, ws: home0.ws }, "out-a");
            assert.equal(liveWin.monitor, 1);
            assert.equal(outcome.members.length, 1);
            // Flight retires on the called receipt; the request
            // survives retirement while arrival is unproven
            // because the arrival member is ledger-hidden here.
            const reply2 = await captureWith(client, sendSnapshot("out-b", true, "win-a"), outcome.members);
            assert.equal(reply2.transfers.some((t) => t.kind === "window" && t.win === "win-a"), false, "send flight retires");
            const request2 = reply2.focusRequest;
            assert.ok(request2 !== null && request2 !== undefined, "follow request persists after retirement");
            assert.equal(request2?.kind === "window" ? request2.target : undefined, "win-a");
            assert.equal(request2?.out, "out-b");
            assert.equal(request2?.ws, flight.ws);
            // Proven foreground at the destination completes the
            // binding: the request is spent exactly then, not
            // before. The fresh live rects still mismatch the
            // published destination frames here (and remain mismatched);
            // a readable live frame is the arrival requirement.
            const frozenFrames = new Map(
                (request1?.afterShown?.members ?? []).flatMap((member) => {
                    const row = reply1.windows.find((entry) => entry.win === member.win);
                    return row?.frame != null ? [[member.win, row.frame] as const] : [];
                }),
            );
            const arrivedBase = sendSnapshot("out-b", false, "win-a");
            assert.ok(
                [...frozenFrames.keys()].every((win) => arrivedBase.windows.some((entry) => entry.win === win)),
                "fact for every frozen member",
            );
            const moverFact = arrivedBase.windows.find((entry) => entry.win === "win-a");
            const frozenMoverFrame = frozenFrames.get("win-a");
            assert.ok(moverFact !== undefined && frozenMoverFrame !== undefined);
            assert.notDeepEqual(
                [moverFact.rect.x, moverFact.rect.y, moverFact.rect.w, moverFact.rect.h],
                frozenMoverFrame,
                "live rect still mismatches the published destination frame",
            );
            const reply3 = await captureWith(client, arrivedBase, []);
            assert.equal(reply3.focusRequest ?? null, null, `request spent on proven destination foreground: ${JSON.stringify(reply3.focusRequest)}`);
        } finally {
            await transport.close();
        }
    });

    it("retires a send to a hidden workspace and ends ledger-hidden there", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const reply0 = await captureWith(client, sendSnapshot("out-a"), []);
            const home0 = reply0.windows.find((row) => row.win === "win-a");
            assert.ok(home0 !== undefined);
            const reply1 = await captureWith(client, sendSnapshot("out-a"), [], [
                { op: "send-relative", win: "win-a", source: { explicit: "out-a" }, delta: 1, follow: false },
            ]);
            const flight = reply1.transfers.find((t) => t.kind === "window" && t.win === "win-a");
            assert.ok(flight !== undefined, JSON.stringify(reply1.transfers));
            const row1 = reply1.windows.find((row) => row.win === "win-a");
            assert.ok(row1 !== undefined);
            assert.equal(row1.ws, flight.ws);
            assert.equal(row1.visibility?.shown, false, "hidden target rides a hidden visibility row");
            const liveWin = new FakeWindow(1, "App", { x: 0, y: 0, width: 800, height: 600 }, null);
            const outcome = sendApply(reply1, liveWin, { out: home0.out, ws: home0.ws }, "out-a");
            assert.equal(outcome.members.length, 1);
            assert.deepEqual(outcome.members[0]?.disposition, { kind: "already-at-target" });
            const reply2 = await captureWith(client, sendSnapshot("out-a", true), outcome.members);
            assert.equal(
                reply2.transfers.some((t) => t.kind === "window" && t.win === "win-a"),
                false,
                `flight must retire: ${JSON.stringify(reply2.transfers)}`,
            );
            const row2 = reply2.windows.find((row) => row.win === "win-a");
            assert.equal(row2?.ws, flight.ws);
            assert.equal(row2?.visibility?.shown, false);
        } finally {
            await transport.close();
        }
    });

    it("retires a workspace migration flight member by member", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const reply0 = await captureWith(client, sendSnapshot("out-a"), []);
            const home0 = reply0.windows.find((row) => row.win === "win-a");
            assert.ok(home0 !== undefined);
            const reply1 = await captureWith(client, sendSnapshot("out-a"), [], [
                { op: "migrate-workspace", from: "out-a", to: "out-b", ws: home0.ws },
            ]);
            const flight = reply1.transfers.find((t) => t.kind === "migration");
            assert.ok(flight !== undefined, JSON.stringify(reply1.transfers));
            assert.equal(flight.out, "out-b");
            const liveWin = new FakeWindow(1, "App", { x: 0, y: 0, width: 800, height: 600 }, null);
            const outcome = sendApply(reply1, liveWin, { out: home0.out, ws: home0.ws }, "out-a");
            assert.deepEqual(liveWin.monitorCalls, [1], "migration moves the live member once");
            assert.ok(outcome.members.length >= 1, JSON.stringify(outcome.members));
            assert.ok(outcome.members.some((row) => row.win === "win-a" && row.op === flight.op));
            const reply2 = await captureWith(client, sendSnapshot("out-b"), outcome.members);
            assert.equal(
                reply2.transfers.some((t) => t.kind === "migration"),
                false,
                `migration must retire: ${JSON.stringify(reply2.transfers)}`,
            );
        } finally {
            await transport.close();
        }
    });

    it("hotplug: removed display's windows ride guest rows on the survivor, then reclaim on return while facts stay on the survivor", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const { viewA, viewB, hiddenB } = await bootHotplug(client, ["out-a", "out-b"], 0);
            // out-b removed; Mutter has moved both its windows to
            // out-a (win-a still inhibited, win-b shown).
            const removed = await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-a" },
                { win: "win-c", out: "out-a" },
            ], ["out-a"], "win-c"), 0);
            // No adoption onto out-a's view: both keep their out-b
            // workspace ids, now hosted as guest rows on out-a.
            assert.equal(rowOf(removed, "win-a").out, "out-a");
            assert.equal(rowOf(removed, "win-a").ws, hiddenB);
            assert.equal(rowOf(removed, "win-a").visibility?.shown, false);
            assert.equal(rowOf(removed, "win-b").out, "out-a");
            assert.equal(rowOf(removed, "win-b").ws, viewB);
            assert.notEqual(rowOf(removed, "win-b").ws, viewA, "win-b must not adopt out-a's view while displaced");
            assert.equal(rowOf(removed, "win-b").visibility?.shown, false);
            assert.equal(rowOf(removed, "win-c").out, "out-a");
            assert.equal(rowOf(removed, "win-c").ws, viewA);
            assert.equal(rowOf(removed, "win-c").visibility?.shown, true);
            const guestOnA = removed.workspaces.filter((row) => row.out === "out-a").map((row) => row.id);
            assert.ok(guestOnA.includes(viewB) && guestOnA.includes(hiddenB), `guest rows hosted on out-a: ${guestOnA.join(",")}`);
            // Stored homes keep naming the removed origin panel.
            for (const win of ["win-a", "win-b"]) {
                const desire = removed.intentDesired.find((d) => d.win === win);
                assert.ok(desire !== undefined, `intent desire for ${win}`);
                assert.equal(desiredHome(desire.data)?.serial, "S2", `${win} origin serial kept while displaced`);
                assert.equal(desiredHome(desire.data)?.connector, "DP-1");
            }
            // out-b returns (same connector identity); the facts
            // are still observed on out-a. Reclaim must beat
            // adoption onto out-a's view.
            const returnedSnap = hotplugSnapshot([
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-a" },
                { win: "win-c", out: "out-a" },
            ], ["out-a", "out-b"], "win-c");
            const returned = await captureHot(client, returnedSnap, 0);
            assert.equal(rowOf(returned, "win-a").out, "out-b", "win-a reclaims to the returned display");
            assert.equal(rowOf(returned, "win-a").ws, hiddenB);
            assert.equal(rowOf(returned, "win-b").out, "out-b", "win-b reclaims instead of adopting out-a's view");
            assert.equal(rowOf(returned, "win-b").ws, viewB);
            // A second fact round on the survivor (policy flight
            // still outstanding, no receipt sent) must not drift
            // either window onto out-a.
            const again = await captureHot(client, returnedSnap, 0);
            assert.equal(rowOf(again, "win-a").out, "out-b");
            assert.equal(rowOf(again, "win-a").ws, hiddenB);
            assert.equal(rowOf(again, "win-b").out, "out-b");
            assert.equal(rowOf(again, "win-b").ws, viewB);
            for (const win of ["win-a", "win-b"]) {
                const desire = again.intentDesired.find((d) => d.win === win);
                assert.ok(desire !== undefined, `intent desire for ${win} after return`);
                assert.equal(desiredHome(desire.data)?.serial, "S2");
            }
        } finally {
            await transport.close();
        }
    });

    it("hotplug: return with Mutter moving the windows back itself reclaims straight onto their rows", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const { viewB, hiddenB } = await bootHotplug(client, ["out-a", "out-b"], 0);
            await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-a" },
                { win: "win-c", out: "out-a" },
            ], ["out-a"], "win-c"), 0);
            // out-b returns and Mutter has already moved both
            // windows back onto it before the first capture.
            const back = await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-b", suppressed: true },
                { win: "win-b", out: "out-b" },
                { win: "win-c", out: "out-a" },
            ], ["out-a", "out-b"], "win-c"), 0);
            assert.equal(rowOf(back, "win-a").out, "out-b");
            assert.equal(rowOf(back, "win-a").ws, hiddenB);
            assert.equal(rowOf(back, "win-b").out, "out-b");
            assert.equal(rowOf(back, "win-b").ws, viewB);
            // Coming home to hidden workspaces: neither row is
            // out-b's post-return view unless core restored it.
            // Pin the published targets exactly as core rules them.
            assert.equal(rowOf(back, "win-a").visibility?.shown, false, "hidden row stays hidden on return");
            // The returning windows are not focused in this
            // sequence (win-c holds focus throughout), but a
            // returning display still shows the workspace it had
            // when unplugged unless the focused window's workspace
            // is on it; beyond that, only prior-view history is
            // restored (decisions/workspaces.md: 266-277). The
            // focused returning window's workspace IS shown
            // instead - see the focused hotplug test.
            assert.equal(rowOf(back, "win-b").visibility?.shown, true, "returning display restores its unplugged view");
        } finally {
            await transport.close();
        }
    });

    it("hotplug: a send meanwhile wins over reclaim on return", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const { viewA, viewB, hiddenB } = await bootHotplug(client, ["out-a", "out-b"], 0);
            await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-a" },
                { win: "win-c", out: "out-a" },
            ], ["out-a"], "win-c"), 0);
            // While out-b is gone the user first activates win-b
            // (focus on a hidden-window subject switches out-a's
            // view to the guest row, G6), which is the only way a
            // guest-row window can be reached to send it at all.
            const guestWins: HotWin[] = [
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-a", suppressed: true },
                { win: "win-c", out: "out-a" },
            ];
            const activated = await captureHot(client, hotplugSnapshot(guestWins, ["out-a"], "win-c"), 0, [], [
                { op: "focus", win: "win-b" },
            ]);
            assert.equal(activated.inlineResults?.[0]?.outcome, "ready", JSON.stringify(activated.inlineResults));
            assert.equal(rowOf(activated, "win-b").visibility?.shown, true, "activation switches the survivor view to the guest row");
            // Then the user sends win-b to out-a's former view
            // workspace; settle that flight.
            const absentWins: HotWin[] = [
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-a", suppressed: true },
                { win: "win-c", out: "out-a" },
            ];
            const sent = await captureHot(client, hotplugSnapshot(absentWins, ["out-a"], "win-b"), 0, [], [
                { op: "send", win: "win-b", out: "out-a", ws: viewA, follow: false },
            ]);
            assert.equal(sent.inlineResults?.[0]?.outcome, "ready", JSON.stringify(sent.inlineResults));
            const flight = sent.transfers.find((t) => t.kind === "window" && t.win === "win-b");
            assert.ok(flight !== undefined, JSON.stringify(sent.transfers));
            assert.equal(rowOf(sent, "win-b").out, "out-a");
            assert.equal(rowOf(sent, "win-b").ws, viewA);
            const outcome = applyMemberFor(sent, "win-b", 0, { out: "out-a", ws: viewB }, "out-a");
            assert.equal(outcome.members.length, 1, JSON.stringify(outcome));
            const shownWins: HotWin[] = absentWins.map((w) => (w.win === "win-b" ? { ...w, suppressed: false } : w));
            const settled = await captureHot(client, hotplugSnapshot(shownWins, ["out-a"], "win-c"), 0, outcome.members);
            assert.equal(settled.transfers.some((t) => t.kind === "window" && t.win === "win-b"), false, "meanwhile send flight must retire");
            assert.equal(rowOf(settled, "win-b").ws, viewA);
            // out-b returns; the user's send must win for win-b
            // while the untouched win-a reclaims.
            const back = await captureHot(client, hotplugSnapshot(shownWins, ["out-a", "out-b"], "win-c"), 0);
            assert.equal(rowOf(back, "win-b").out, "out-a", "user send meanwhile wins over reclaim");
            assert.equal(rowOf(back, "win-b").ws, viewA);
            assert.equal(rowOf(back, "win-a").out, "out-b", "untouched window still reclaims");
            assert.equal(rowOf(back, "win-a").ws, hiddenB);
        } finally {
            await transport.close();
        }
    });

    it("hotplug: a physical drag onto a third display meanwhile wins over reclaim on return", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const { viewB, hiddenB } = await bootHotplug(client, ["out-a", "out-b", "out-c"], 0, [
                { win: "win-d", out: "out-c" },
            ]);
            const viewC = rowOf(await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-b", suppressed: true },
                { win: "win-b", out: "out-b" },
                { win: "win-c", out: "out-a" },
                { win: "win-d", out: "out-c" },
            ], ["out-a", "out-b", "out-c"], "win-c"), 0), "win-d").ws;
            // out-b removed; Mutter moves its windows to out-a.
            await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-a" },
                { win: "win-c", out: "out-a" },
                { win: "win-d", out: "out-c" },
            ], ["out-a", "out-c"], "win-c"), 0);
            // Meanwhile the user drags win-b onto out-c (the only
            // core-visible trace of a drag is the fact's output).
            const dragged = await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-c" },
                { win: "win-c", out: "out-a" },
                { win: "win-d", out: "out-c" },
            ], ["out-a", "out-c"], "win-c"), 0);
            assert.equal(rowOf(dragged, "win-b").out, "out-c", "drag adopts the destination display");
            assert.equal(rowOf(dragged, "win-b").ws, viewC, "drag adopts the destination current view");
            assert.equal(rowOf(dragged, "win-b").visibility?.shown, true);
            // out-b returns; the drag must win for win-b while
            // the untouched win-a reclaims.
            const back = await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-c" },
                { win: "win-c", out: "out-a" },
                { win: "win-d", out: "out-c" },
            ], ["out-a", "out-b", "out-c"], "win-c"), 0);
            assert.equal(rowOf(back, "win-b").out, "out-c", "user drag meanwhile wins over reclaim");
            assert.equal(rowOf(back, "win-b").ws, viewC);
            assert.equal(rowOf(back, "win-a").out, "out-b", "untouched window still reclaims");
            assert.equal(rowOf(back, "win-a").ws, hiddenB);
            assert.notEqual(rowOf(back, "win-a").ws, viewB === hiddenB ? hiddenB : viewB);
        } finally {
            await transport.close();
        }
    });

    it("hotplug: primary display removed and returned", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            // out-b is primary (monitor index 1) at boot.
            const { viewA, viewB, hiddenB } = await bootHotplug(client, ["out-a", "out-b"], 1);
            assert.ok(viewB.length > 0 && viewA.length > 0);
            // Primary removed: out-a becomes primary, both out-b
            // windows ride guest rows there.
            const removed = await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-a" },
                { win: "win-c", out: "out-a" },
            ], ["out-a"], "win-c"), 0);
            assert.equal(rowOf(removed, "win-a").ws, hiddenB);
            assert.equal(rowOf(removed, "win-b").ws, viewB);
            assert.equal(rowOf(removed, "win-b").visibility?.shown, false);
            // Primary returns (facts still on out-a): reclaim.
            const back = await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-a" },
                { win: "win-c", out: "out-a" },
            ], ["out-a", "out-b"], "win-c"), 1);
            assert.equal(rowOf(back, "win-a").out, "out-b");
            assert.equal(rowOf(back, "win-a").ws, hiddenB);
            assert.equal(rowOf(back, "win-b").out, "out-b");
            assert.equal(rowOf(back, "win-b").ws, viewB);
        } finally {
            await transport.close();
        }
    });

    it("hotplug: removed and returned within one pause (no intermediate capture) adopts the survivor view for a window Mutter left there", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const { viewA, viewB, hiddenB } = await bootHotplug(client, ["out-a", "out-b"], 0);
            // One fresh capture after a flap the extension paused
            // through: both displays present again, Mutter left
            // win-b on out-a and moved win-a back to out-b. Core
            // never saw an absence report, so no displaced entry
            // exists to reclaim from: win-b's observed output
            // differs from its home with no flight outstanding,
            // which is exactly the physical-drag adoption shape.
            // Adoption is core's rule here: the window stays
            // visible on out-a's view and is never stranded
            // hidden. The evidence is the same shape as a
            // physical drag onto out-a, which adopts likewise.
            // Accepted for 0.1 as a known issue:
            // docs/backlog.md "window may not go home after a
            // brief display dropout".
            const back = await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-b", suppressed: true },
                { win: "win-b", out: "out-a" },
                { win: "win-c", out: "out-a" },
            ], ["out-a", "out-b"], "win-c"), 0);
            assert.equal(rowOf(back, "win-a").out, "out-b");
            assert.equal(rowOf(back, "win-a").ws, hiddenB);
            assert.equal(rowOf(back, "win-b").out, "out-a", "flap-window adopts the survivor display");
            assert.equal(rowOf(back, "win-b").ws, viewA, "flap-window adopts the survivor current view, not its out-b home");
            assert.notEqual(rowOf(back, "win-b").ws, viewB);
            assert.equal(rowOf(back, "win-b").visibility?.shown, true, "adopted window is visible, never stranded hidden");
        } finally {
            await transport.close();
        }
    });

    it("hotplug focused: a focused window from the removed display keeps its workspace shown on the survivor, then on return (decisions/workspaces.md:266,274)", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const { viewB, hiddenB } = await bootHotplug(client, ["out-a", "out-b"], 0);
            // out-b removed while win-b (its view window) holds
            // focus; Mutter moved it to out-a and kept focus.
            const removed = await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-a" },
                { win: "win-c", out: "out-a" },
            ], ["out-a"], "win-b"), 0);
            assert.equal(rowOf(removed, "win-b").out, "out-a");
            assert.equal(rowOf(removed, "win-b").ws, viewB, "focused window keeps its relocated workspace id");
            assert.equal(rowOf(removed, "win-b").visibility?.shown, true, "relocated workspace is shown on the survivor");
            assert.equal(rowOf(removed, "win-c").visibility?.shown, false, "survivor view switched away from win-c's workspace");
            assert.equal(rowOf(removed, "win-a").visibility?.shown, false);
            assert.ok(
                removed.focusRequest == null || (removed.focusRequest.kind === "window" && removed.focusRequest.target === "win-b"),
                `focus stays with win-b: request=${JSON.stringify(removed.focusRequest)} reply=${JSON.stringify(removed)}`,
            );
            // out-b returns while win-b still holds focus (facts
            // still observed on out-a). The return reply reclaims
            // the home, shows the returning active workspace under
            // a focusless policy view flight, and never hides the
            // focused window. Only prior-view history is not
            // restored (decisions/workspaces.md:266-277).
            const back = await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-a" },
                { win: "win-c", out: "out-a" },
            ], ["out-a", "out-b"], "win-b"), 0);
            assert.equal(rowOf(back, "win-b").out, "out-b", "focused window reclaims to the returned display");
            assert.equal(rowOf(back, "win-b").ws, viewB);
            assert.equal(rowOf(back, "win-b").visibility?.shown, true, "returning workspace is shown on the return reply itself, never hidden");
            assert.equal(rowOf(back, "win-a").ws, hiddenB);
            assert.equal(rowOf(back, "win-a").visibility?.shown, false);
            assert.ok(
                back.focusRequest == null || (back.focusRequest.kind === "window" && back.focusRequest.target === "win-b"),
                `focus stays with win-b on return: request=${JSON.stringify(back.focusRequest)} reply=${JSON.stringify(back)}`,
            );
            const policyFlight = back.transfers.find((t) => t.kind === "window" && t.win === "win-b");
            assert.ok(policyFlight !== undefined, `policy transfer carries win-b home: ${JSON.stringify(back.transfers)}`);
            const viewFlight = back.transfers.find((t) => t.kind === "view" && t.out === "out-b");
            assert.ok(
                viewFlight !== undefined && viewFlight.ws === viewB,
                `policy view flight shows the returned display: ${JSON.stringify(back.transfers)}`,
            );
            assert.equal(policyFlight.out, "out-b");
            assert.equal(policyFlight.ws, viewB);
            const moved = applyMemberFor(back, "win-b", 0, { out: "out-a", ws: viewB }, "out-a");
            assert.equal(moved.members.length, 1, JSON.stringify(moved));
            // Observed on out-b at last: the returning active
            // workspace is shown, focus held throughout.
            const settledWins: HotWin[] = [
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-b" },
                { win: "win-c", out: "out-a" },
            ];
            const settled = await captureHot(client, hotplugSnapshot(settledWins, ["out-a", "out-b"], "win-b"), 0, moved.members);
            assert.equal(rowOf(settled, "win-b").out, "out-b");
            assert.equal(rowOf(settled, "win-b").ws, viewB);
            assert.equal(rowOf(settled, "win-b").visibility?.shown, true, "returning workspace shown once observed home");
            // One further round with the same facts: still shown,
            // and no new view operation is minted (the outstanding
            // policy flight keeps its identity or has retired).
            const settled2 = await captureHot(client, hotplugSnapshot(settledWins, ["out-a", "out-b"], "win-b"), 0);
            assert.equal(rowOf(settled2, "win-b").out, "out-b");
            assert.equal(rowOf(settled2, "win-b").ws, viewB);
            assert.equal(rowOf(settled2, "win-b").visibility?.shown, true, "returning workspace stays shown at quiescence");
            assert.ok(
                settled2.transfers
                    .filter((t) => t.kind === "view" && t.out === "out-b")
                    .every((t) => t.op === viewFlight.op),
                `quiescence mints no repeated view operation: ${JSON.stringify(settled2.transfers)}`,
            );
            assert.ok(
                settled2.focusRequest == null || (settled2.focusRequest.kind === "window" && settled2.focusRequest.target === "win-b"),
                `focus stays with win-b once home: request=${JSON.stringify(settled2.focusRequest)} reply=${JSON.stringify(settled2)}`,
            );
        } finally {
            await transport.close();
        }
    });

    it("hotplug focused on the survivor throughout: survivor view and focus unchanged across removal and return", async () => {
        const transport = BrokerEvalTransport.start();
        try {
            const client = await boundOwnedClient(transport, "per-output-local");
            const { viewA, viewB, hiddenB } = await bootHotplug(client, ["out-a", "out-b"], 0);
            const removed = await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-a" },
                { win: "win-c", out: "out-a" },
            ], ["out-a"], "win-c"), 0);
            assert.equal(rowOf(removed, "win-c").ws, viewA);
            assert.equal(rowOf(removed, "win-c").visibility?.shown, true, "survivor view unchanged on removal");
            assert.equal(rowOf(removed, "win-b").visibility?.shown, false);
            assert.ok(
                removed.focusRequest == null || (removed.focusRequest.kind === "window" && removed.focusRequest.target === "win-c"),
                `focus stays on the survivor window: request=${JSON.stringify(removed.focusRequest)} reply=${JSON.stringify(removed)}`,
            );
            const back = await captureHot(client, hotplugSnapshot([
                { win: "win-a", out: "out-a", suppressed: true },
                { win: "win-b", out: "out-a" },
                { win: "win-c", out: "out-a" },
            ], ["out-a", "out-b"], "win-c"), 0);
            assert.equal(rowOf(back, "win-c").out, "out-a");
            assert.equal(rowOf(back, "win-c").ws, viewA);
            assert.equal(rowOf(back, "win-c").visibility?.shown, true, "survivor view unchanged on return");
            assert.equal(rowOf(back, "win-b").out, "out-b");
            assert.equal(rowOf(back, "win-b").ws, viewB);
            assert.equal(rowOf(back, "win-a").ws, hiddenB);
            assert.ok(
                back.focusRequest == null || (back.focusRequest.kind === "window" && back.focusRequest.target === "win-c"),
                `focus stays on the survivor window on return: request=${JSON.stringify(back.focusRequest)} reply=${JSON.stringify(back)}`,
            );
        } finally {
            await transport.close();
        }
    });
});

for (const shape of ["pick", "parent-pick", "move", "plain-float-move"]) it(`owned visibility retains ${shape} focus`, async () => {
    const transport = BrokerEvalTransport.start();
    try {
        const client = await boundOwnedClient(transport, "per-output-local");
        function frame(focused: string, hidden: boolean): ObserveSnapshot {
            const seed = (win: string, homeSeed: number, x: number) => ({
                ...observedFact(win, { x, y: 10, w: 650, h: 500 }), homeSeed, out: "out-a", nativeWs: "",
            });
            const parent = {...seed("editor", 0, 0), hidden, suppressedByUs: hidden};
            const modal = {...seed("print", 0, 40), ...(shape === "plain-float-move" ? {} : {windowType: "dialog", transient: true, modal: true, transientFor: "editor"}), hidden, suppressedByUs: hidden};
            const calendar = {...seed("calendar", 1, 700), hidden: !hidden, suppressedByUs: !hidden};
            return {...ownedSnapshot(0), workspaceCount: 3, focusedGlobal: focused, windows: [parent, modal, calendar]};
        }
        if (shape === "move" || shape === "plain-float-move") {
            const initial = frame("calendar", false);
            let here = {...initial, windows: initial.windows.map(w => w.win === "calendar"
                ? {...w, homeSeed: 0, hidden: false, suppressedByUs: false}
                : w)};
            const start = await captureWith(client, here, []);
            assert.equal(rowOf(start, "calendar").ws, rowOf(start, "print").ws);
            if (shape === "plain-float-move") {
                const floated = await captureWith(client, here, [], [{op:"toggle-float",win:"print",rect:null}]);
                assert.equal(floated.inlineResults?.[0]?.outcome, "ready");
            }
            const down = await captureWith(client, here, [], [{op:"send-relative",win:"calendar",source:{explicit:"out-a"},delta:1,follow:true}]);
            const away = {...frame("calendar", true), windows: frame("calendar", true).windows.map(w => ({...w, homeSeed: null}))};
            const downReceipt = applyMemberFor(down, "calendar", 0, { out: "out-a", ws: rowOf(start, "calendar").ws }, "out-a").members;
            assert.equal(downReceipt.length, 1);
            await captureWith(client, away, downReceipt);
            const up = await captureWith(client, away, [], [{op:"send-relative",win:"calendar",source:{explicit:"out-a"},delta:-1,follow:true}]);
            const upReceipt = applyMemberFor(up, "calendar", 0, { out: "out-a", ws: rowOf(down, "calendar").ws }, "out-a").members;
            assert.equal(upReceipt.length, 1);
            here = {...here, windows: here.windows.map(w => ({...w, homeSeed: null}))};
            // Calendar ledger-hidden in this fresh capture, so
            // arrival is unproven (foreground stays calendar).
            const returnedSnap = {...here, windows: here.windows.map(w => w.win === "calendar" ? {...w, hidden: true, suppressedByUs: true} : w)};
            const returned = await captureWith(client, returnedSnap, upReceipt);
            assert.equal(up.inlineResults?.[0]?.outcome, "ready");
            assert.equal(returned.focusRequest?.kind === "window" ? returned.focusRequest.target : null, "calendar");
            return;
        }
        const last = await captureWith(client, frame("editor", false), []);
        assert.equal(rowOf(last, "print").ws, rowOf(last, "editor").ws);
        await captureWith(client, frame("editor", false), [], [{op:"select-relative",out:"out-a",delta:1}]);
        await captureWith(client, frame("calendar", true), []);
        const pickTarget = shape === "parent-pick" ? "editor" : "print";
        const picked = await captureWith(client, frame("", true), [], [{op:"focus",win:pickTarget}]);
        const granted = picked.focusRequest;
        assert.equal(granted?.kind === "window" && granted.target, pickTarget);
        assert.deepEqual(granted?.afterShown?.members.map(w => w.win).sort(), ["editor", "print"]);
        const next = await captureWith(client, frame("", false), []);
        assert.equal(next.focusRequest?.id, granted?.id);
    } finally { await transport.close(); }
});
