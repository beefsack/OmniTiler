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

import type { WorldFocusFeedback } from "../../ts/world-client/src/index";
import type { GnomeDbusTransport } from "../src/dbus-client";
import type { ObserveSnapshot } from "../src/observe";
import { buildReport, type RetainedAttempts } from "../src/report";
import { createState, gnomeIdentity, gnomeOwnedCapabilities, type RuntimeState } from "../src/runtime-state";
import { createGnomeIntentStore } from "../src/world-intent";
import { GnomeWorldClient } from "../src/world-client";
import { observedFact, readyConfig } from "./support/shell-fakes";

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
        state.client = { generation: "gen-1" } as unknown as RuntimeState["client"];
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
});
