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
            assert.equal(reply5.focusRequest?.target, "win-a");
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
            assert.equal(request1?.target, "win-a");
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
            const reply2 = await captureWith(client, sendSnapshot("out-a"), outcome.members);
            assert.equal(reply2.transfers.some((t) => t.kind === "window" && t.win === "win-a"), false);
            const request2 = reply2.focusRequest;
            assert.ok(request2 !== null && request2 !== undefined, "follow request persists unblocked after retirement");
            assert.equal(request2?.target, "win-a");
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
            assert.equal(reply5.focusRequest?.target, "win-a");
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
            assert.equal(request1?.target, "win-a");
            assert.equal(request1?.out, "out-b", "request targets the destination output");
            assert.equal(request1?.ws, flight.ws, "request targets the destination workspace");
            assert.equal(request1?.afterShown?.op, flight.op);
            const mover = request1?.afterShown?.members.find((member) => member.win === "win-a");
            assert.ok(mover !== undefined, `mover frozen in afterShown: ${JSON.stringify(request1?.afterShown)}`);
            assert.equal(mover?.out, "out-b");
            assert.equal(mover?.ws, flight.ws);
            const moverRow = reply1.windows.find((row) => row.win === "win-a");
            assert.deepEqual(mover?.frame ?? null, moverRow?.frame ?? null, "frozen frame is the published destination frame");
            const liveWin = new FakeWindow(1, "App", { x: 0, y: 0, width: 800, height: 600 }, null);
            const outcome = sendApply(reply1, liveWin, { out: home0.out, ws: home0.ws }, "out-a");
            assert.equal(liveWin.monitor, 1);
            assert.equal(outcome.members.length, 1);
            // Flight retires on the called receipt; the request
            // survives retirement while arrival is unproven (the
            // facts still carry pre-arrival frames, so the frozen
            // frame equality cannot hold yet).
            const reply2 = await captureWith(client, sendSnapshot("out-b", false, "win-a"), outcome.members);
            assert.equal(reply2.transfers.some((t) => t.kind === "window" && t.win === "win-a"), false, "send flight retires");
            const request2 = reply2.focusRequest;
            assert.ok(request2 !== null && request2 !== undefined, "follow request persists after retirement");
            assert.equal(request2?.target, "win-a");
            assert.equal(request2?.out, "out-b");
            assert.equal(request2?.ws, flight.ws);
            // Proven foreground at the destination, at the frozen
            // frames, completes the binding: the request is spent
            // exactly then, not before.
            const frozenFrames = new Map(
                (request1?.afterShown?.members ?? []).flatMap((member) =>
                    member.frame !== null && member.frame !== undefined
                        ? [[member.win, member.frame] as const]
                        : [],
                ),
            );
            const arrivedBase = sendSnapshot("out-b", false, "win-a");
            assert.ok(
                [...frozenFrames.keys()].every((win) => arrivedBase.windows.some((entry) => entry.win === win)),
                "fact for every frozen member",
            );
            const arrived = {
                ...arrivedBase,
                windows: arrivedBase.windows.map((fact) => {
                    const frame = frozenFrames.get(fact.win);
                    return frame === undefined
                        ? fact
                        : { ...fact, rect: { x: frame[0], y: frame[1], w: frame[2], h: frame[3] } };
                }),
            };
            const reply3 = await captureWith(client, arrived, []);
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
});
