// Stall regression: retired send source refused + inline head drop.
// Fixed builders emit only `home-then-action`; an inline shape refusal
// (a whole-capture `unknown-value`) drops the batch so later focus,
// select and observe work continue. Uses the real engine via MiniBroker.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync } from "node:fs";
import { createInterface } from "node:readline";
import { dirname, join, resolve } from "node:path";

import { startWorldAdapterEntry } from "../src/world-entry";
import { createMiniBroker, inlineCommandsOf, parseRawEvalWithSettlements } from "./world-wire-harness";
import {
    cmdFocus,
    cmdFocusDirectional,
    cmdMigrateDirectional,
    cmdMoveDirectional,
    cmdResize,
    cmdSelectNumbered,
    cmdSelectPrevious,
    cmdSelectRelative,
    cmdSelectTrailing,
    cmdSendDirectional,
    cmdSendNumbered,
    cmdSendRelative,
    cmdToggleMaximize,
    cmdToggleOrientation,
    cmdToggleWorkspaceTiling,
    implicitSource,
} from "../../ts/world-client/src/index";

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
    private readonly waiters: Array<{ resolve: (r: string) => void; reject: (e: Error) => void }> = [];
    private dead: string | null = null;
    private constructor(proc: ChildProcess) {
        this.proc = proc;
        const stdout = proc.stdout;
        if (stdout === null || stdout === undefined) {
            throw new Error("world_eval stdout unavailable");
        }
        createInterface({ input: stdout }).on("line", (line: string) => {
            this.waiters.shift()?.resolve(line);
        });
        proc.on("error", (e) => this.failAll(e instanceof Error ? e : new Error(String(e))));
        proc.on("close", (c, s) => this.failAll(new Error(`world_eval exited ${String(c)}/${String(s)}`)));
    }
    private failAll(e: Error): void {
        if (this.dead === null) {
            this.dead = e.message;
        }
        while (this.waiters.length > 0) {
            this.waiters.shift()?.reject(e);
        }
    }
    static start(): WorldBridge {
        return new WorldBridge(spawn("cargo", ["run", "--offline", "-q", "-p", "tiler-protocol", "--example", "world_eval"], { cwd: repoRoot(), stdio: ["pipe", "pipe", "pipe"] }));
    }
    send(method: string, payload: string): Promise<string> {
        if (this.dead !== null) {
            return Promise.reject(new Error(this.dead));
        }
        return new Promise<string>((resolve, reject) => {
            this.waiters.push({ resolve, reject });
            try {
                this.proc.stdin?.write(JSON.stringify({ method, body: payload }) + "\n");
            } catch (e) {
                reject(e instanceof Error ? e : new Error(String(e)));
            }
        });
    }
    async close(): Promise<void> {
        try {
            this.proc.stdin?.end();
        } catch (e) {
            void e;
        }
        await new Promise<void>((resolve) => {
            const t = setTimeout(() => {
                try {
                    this.proc.kill("SIGKILL");
                } catch (e) {
                    void e;
                }
                resolve();
            }, 3000);
            this.proc.on("exit", () => {
                clearTimeout(t);
                resolve();
            });
        });
    }
}

interface Call { method: string; payload: string; callback: (r: unknown) => void }
interface Timer { delayMs: number; callback: () => void; cancelled: boolean; fired: boolean }

describe("kde command ingress stall", () => {
    it("builders decode and a shape-rejected head drops", async () => {
        const ws1 = { id: "ws1" };
        const ws2 = { id: "ws2" };
        const wins = ["win-a", "win-b"].map((id, i) => ({
            internalId: id, normalWindow: true, managed: true, deleted: false, transient: false, transientFor: null, dialog: false, modal: false, wantsInput: true,
            frameGeometry: { x: i * 300, y: 0, width: 200, height: 200 },
            clientGeometry: { x: i * 300, y: 0, width: 200, height: 200 },
            output: { name: "out" }, desktops: [i === 0 ? ws1 : ws2],
            minimized: false, hidden: false, fullScreen: false, maximizeMode: 0, onAllDesktops: false,
            minSize: null, maxSize: null, pid: 1234, resourceClass: "Example", caption: id,
            windowRole: "normal", desktopFileName: "example.app", resizeable: true, keepAbove: false, keepBelow: false,
        }));
        const calls: Call[] = [];
        const answered = new Set<number>();
        const timers: Timer[] = [];
        const logs: string[] = [];
        const tail = (): string => ` logs-tail:\n${logs.slice(-12).join("\n")}`;
        const surface = {
            windowList: () => wins,
            screens: [{ name: "out", geometry: { x: 0, y: 0, width: 1920, height: 1080 } }],
            desktops: [ws1, ws2],
            activeScreen: { name: "out" },
            cursorPos: { x: 2, y: 2 },
            activeWindow: wins[0],
            currentDesktop: ws1,
            clientArea: () => ({ x: 0, y: 0, width: 1920, height: 400 }),
            currentDesktopForScreen: () => ws1,
            setCurrentDesktopForScreen: () => undefined,
            sendClientToScreen: () => undefined,
            createDesktop: () => null as unknown as object,
            removeDesktop: () => undefined,
        };
        const bridge = WorldBridge.start();
        const broker = createMiniBroker();
        const handle = startWorldAdapterEntry({
            options: { perOutputVirtualDesktops: true },
            workspace: surface,
            owner: "owner-a",
            adapter: "test-adapter",
            callDbus: (_s, _p, _i, method, payload, callback) => {
                calls.push({ method, payload, callback });
            },
            scheduleOnce: (delay, cb) => {
                const t: Timer = { delayMs: delay, callback: cb, cancelled: false, fired: false };
                timers.push(t);
                return () => {
                    t.cancelled = true;
                };
            },
            log: (m: string) => {
                logs.push(m);
            },
            gestureActive: () => false,
            registerShortcutFn: () => true,
            readWorkspaceModeFn: () => "per-output-local",
        });
        assert.ok(handle !== null);
        const h = handle as NonNullable<typeof handle>;
        const runTimers = (maxDelay = 120): void => {
            for (let i = 0; i < timers.length; i += 1) {
                const t = timers[i] as Timer;
                if (t.delayMs <= maxDelay && !t.cancelled && !t.fired) {
                    t.fired = true;
                    timers.splice(i, 1);
                    i -= 1;
                    t.callback();
                }
            }
        };
        const stampedOps: string[] = [];
        const commandReplies: Array<{ op: string; reply: Record<string, unknown> }> = [];
        const flushAt = async (index: number): Promise<Record<string, unknown>> => {
            assert.ok(calls[index]?.method === "DescribeWorld" && !answered.has(index), `expected unanswered DescribeWorld at ${index}${tail()}`);
            const envelope = calls[index]!.payload;
            const stamped = broker.stampCapture(envelope);
            const stampedCmd = (JSON.parse(stamped) as Record<string, unknown>)["command"] as Record<string, unknown> | null;
            stampedOps.push(stampedCmd === null ? "(commandless)" : String(stampedCmd["op"]));
            const { reply: coreText, settlements } = parseRawEvalWithSettlements(await bridge.send("DescribeWorldWithSettlements", stamped));
            const core = JSON.parse(coreText) as Record<string, unknown>;
            // The broker owns positional `inlineResults` on the bound reply;
            // the raw engine reply carries only dispositions.
            const bound = broker.bindReply(coreText, envelope, settlements);
            if (stampedCmd !== null) {
                commandReplies.push({ op: String(stampedCmd["op"]), reply: JSON.parse(bound) as Record<string, unknown> });
            }
            answered.add(index);
            calls[index]!.callback(bound);
            return core;
        };
        const flushAll = async (): Promise<Array<Record<string, unknown>>> => {
            const out: Array<Record<string, unknown>> = [];
            for (let round = 0; round < 16; round += 1) {
                const next = calls.findIndex((c, at) => c.method === "DescribeWorld" && !answered.has(at));
                if (next < 0) {
                    return out;
                }
                out.push(await flushAt(next));
            }
            throw new Error(`flushAll did not converge${tail()}`);
        };
        const settle = async (): Promise<Array<Record<string, unknown>>> => {
            const replies: Array<Record<string, unknown>> = [];
            for (let round = 0; round < 10; round += 1) {
                runTimers();
                const before = calls.length;
                replies.push(...await flushAll());
                runTimers();
                replies.push(...await flushAll());
                if (calls.length === before) {
                    return replies;
                }
            }
            throw new Error(`settle did not converge${tail()}`);
        };
        const inlineCommandsIn = (op: string): Array<{ index: number; command: Record<string, unknown> }> => {
            const out: Array<{ index: number; command: Record<string, unknown> }> = [];
            for (let index = 0; index < calls.length; index += 1) {
                const call = calls[index];
                if (call?.method !== "DescribeWorld") {
                    continue;
                }
                try {
                    for (const command of inlineCommandsOf(call.payload)) {
                        if (command["op"] === op) {
                            out.push({ index, command });
                        }
                    }
                } catch {
                    continue;
                }
            }
            return out;
        };
        const forgeInline = (envelopePayload: string, command: Record<string, unknown>): string => {
            const envelope = JSON.parse(envelopePayload) as Record<string, unknown>;
            envelope["inlineCommands"] = [command];
            return JSON.stringify(envelope);
        };
        try {
            const hsIdx = calls.findIndex((c) => {
                if (c.method !== "DiscoverWorld") {
                    return false;
                }
                try {
                    return (JSON.parse(c.payload) as Record<string, unknown>)["type"] === "handshake";
                } catch (e) {
                    void e;
                    return false;
                }
            });
            assert.ok(hsIdx >= 0, "handshake flies");
            const hsText = await bridge.send("DiscoverWorld", calls[hsIdx]!.payload);
            const hs = JSON.parse(hsText) as Record<string, unknown>;
            assert.equal(hs["type"], "handshake-reply");
            const gen = hs["gen"] as string;
            assert.ok(typeof gen === "string" && gen !== "");
            calls[hsIdx]!.callback(broker.bindDiscovery(hsText));
            const setIdx = calls.findIndex((c, at) => {
                if (at <= hsIdx || c.method !== "DiscoverWorld") {
                    return false;
                }
                try {
                    return (JSON.parse(c.payload) as Record<string, unknown>)["type"] === "settings";
                } catch (e) {
                    void e;
                    return false;
                }
            });
            assert.ok(setIdx >= 0, "settings fly");
            const setText = await bridge.send("DiscoverWorld", calls[setIdx]!.payload);
            assert.equal((JSON.parse(setText) as Record<string, unknown>)["status"], "accepted");
            calls[setIdx]!.callback(setText);
            const settled = await settle();
            assert.ok(settled.length > 0, `baseline capture flies${tail()}`);
            let core = settled[settled.length - 1] as Record<string, unknown>;
            assert.notEqual(core["outcome"], "rejected", `baseline accepted, got ${JSON.stringify(core).slice(0, 200)}${tail()}`);
            const revOf = (r: Record<string, unknown>): string => String(r["rev"] ?? "");
            const revBase = revOf(core);
            assert.ok(revBase !== "", "baseline carries rev");
            assert.ok(Array.isArray(core["windows"]) && (core["windows"] as unknown[]).length > 0, "baseline observes windows");

            // Part A: isolated raw-decoder table of every builder with a src
            // caller. Each candidate is forged into a real capture envelope's
            // `inlineCommands` and stamped, so a pending commandless capture
            // cannot false-positive as a decode pass.
            const templateIdx = [...answered].reverse().find((at) => calls[at]?.method === "DescribeWorld");
            assert.ok(templateIdx !== undefined, `capture template exists${tail()}`);
            const template = calls[templateIdx as number]!.payload;
            const candidates: Array<{ op: string; command: Record<string, unknown> }> = [];
            const push = (command: unknown, op: string): void => {
                assert.ok(command !== null, `${op} builds${tail()}`);
                candidates.push({ op, command: command as Record<string, unknown> });
            };
            const home = implicitSource("home-then-action");
            push(cmdFocus("win-a"), "focus");
            push(cmdFocusDirectional("win-a", "left"), "focus-directional");
            push(cmdMoveDirectional("win-a", "right", "swap-with-neighbor"), "move-directional");
            push(cmdResize("win-a", "left", "inwards", 0), "resize");
            push(cmdToggleOrientation("win-a"), "toggle-orientation");
            candidates.push({ op: "toggle-float", command: { op: "toggle-float", win: "win-a", rect: null } });
            push(cmdToggleMaximize("win-a"), "toggle-maximize");
            push(cmdSelectNumbered(null, 2), "select-numbered");
            push(cmdSelectTrailing(null), "select-trailing");
            push(cmdSendNumbered("win-a", home, 2, true), "send-numbered");
            push(cmdSelectPrevious(null), "select-previous");
            push(cmdSelectRelative(null, 1), "select-relative");
            push(cmdSendRelative("win-a", home, 1, true), "send-relative");
            push(cmdSendDirectional("win-a", "left", true), "send-directional");
            push(cmdMigrateDirectional("left"), "migrate-directional");
            push(cmdToggleWorkspaceTiling("out", "ws1"), "toggle-workspace-tiling");
            for (const { op, command } of candidates) {
                const forged = forgeInline(template, command);
                const stamped = broker.stampCapture(forged);
                const stampedCmd = (JSON.parse(stamped) as Record<string, unknown>)["command"] as Record<string, unknown> | null;
                assert.ok(stampedCmd !== null && String(stampedCmd["op"]) === op, `${op} rides the stamped report${tail()}`);
                if (op === "send-numbered" || op === "send-relative") {
                    assert.deepEqual(stampedCmd["source"], { implicit: "home-then-action" }, `${op} callsite source${tail()}`);
                }
                const { reply: text, settlements } = parseRawEvalWithSettlements(await bridge.send("DescribeWorldWithSettlements", stamped));
                const reply = JSON.parse(text) as Record<string, unknown>;
                const bound = broker.bindReply(text, forged, settlements);
                // A stale frozen template may refuse the whole capture for a
                // non-decode reason; only the command decode classes prove a
                // builder failure. A decode-invalid inline command refuses
                // the whole capture before any settlement.
                if (reply["outcome"] === "rejected") {
                    assert.ok(reply["kind"] !== "unknown-value" && reply["kind"] !== "unknown-field" && reply["kind"] !== "malformed",
                        `${op} decodes, got ${JSON.stringify(reply).slice(0, 200)}${tail()}`);
                    assert.notEqual(reply["message"], "command-invalid", `${op} no shape refusal${tail()}`);
                    continue;
                }
                const rows = (JSON.parse(bound) as Record<string, unknown>)["inlineResults"] as Array<Record<string, unknown>>;
                assert.equal(rows?.length, 1, `${op} binds one positional inline outcome${tail()}`);
                assert.notEqual(rows[0]?.["outcome"], "not-run", `${op} executes inline${tail()}`);
            }

            // Part B: production entry capture plus the native toggle-float
            // callback on this non-floating fixture (no live-rect read needed
            // on the float path; readLiveRect only guards floating unfloat).
            stampedOps.length = 0;
            h.requestFloat();
            runTimers();
            const floated = await settle();
            assert.ok(inlineCommandsIn("toggle-float").length >= 1, `toggle-float rides a production capture inline${tail()}`);
            assert.ok(stampedOps.includes("toggle-float"), `toggle-float rides its draining capture${tail()}`);
            const floatReply = commandReplies.find((r) => r.op === "toggle-float")?.reply;
            assert.ok(floatReply !== undefined, `toggle-float capture answered${tail()}`);
            assert.notEqual(floatReply["outcome"], "rejected", `toggle-float capture accepted, got ${JSON.stringify(floatReply).slice(0, 200)}${tail()}`);
            const floatOutcomes = floatReply["inlineResults"] as Array<Record<string, unknown>>;
            assert.equal(floatOutcomes?.length, 1, `toggle-float binds one inline outcome${tail()}`);
            assert.notEqual(floatOutcomes[0]?.["outcome"], "not-run", `toggle-float executes inline${tail()}`);
            assert.ok(!logs.some((l) => l.includes("command-busy")), `no busy while draining${tail()}`);
            core = floated.length > 0 ? (floated[floated.length - 1] as Record<string, unknown>) : core;

            // Inline poison: take the next production capture carrying the
            // built `send-numbered`, mutate its inline command at the
            // transport seam to the retired token, prove the same bytes fail
            // the strict decoder as a whole-capture `unknown-value` refusal,
            // then deliver that genuine refusal to the producer and prove the
            // batch drops (no replay) while later commands still drain.
            h.requestWorkspaceMove(1, false);
            runTimers();
            const poison = inlineCommandsIn("send-numbered").find((entry) => !answered.has(entry.index));
            assert.ok(poison !== undefined, `poison capture files${tail()}`);
            assert.deepEqual(poison.command["source"], { implicit: "home-then-action" });
            const poisonCmd = { ...poison.command, source: { implicit: "home-then-cached-live" } };
            const mutatedEnvelope = forgeInline(calls[poison.index]!.payload, poisonCmd);
            const probeStamped = broker.stampCapture(mutatedEnvelope);
            const probeCmd = (JSON.parse(probeStamped) as Record<string, unknown>)["command"] as Record<string, unknown> | null;
            assert.ok(probeCmd !== null && String(probeCmd["op"]) === "send-numbered", `probe carries the mutated retired command${tail()}`);
            assert.deepEqual(probeCmd["source"], { implicit: "home-then-cached-live" });
            const { reply: probeText, settlements: probeSettlements } = parseRawEvalWithSettlements(await bridge.send("DescribeWorldWithSettlements", probeStamped));
            const probeReply = JSON.parse(probeText) as Record<string, unknown>;
            assert.equal(probeReply["outcome"], "rejected", `retired token refuses on the real decoder${tail()}`);
            assert.equal(probeReply["kind"], "unknown-value", "retired source fails command decoding");
            const probeBound = broker.bindReply(probeText, mutatedEnvelope, probeSettlements);
            assert.equal((JSON.parse(probeBound) as Record<string, unknown>)["inlineResults"], undefined,
                "a whole-capture refusal carries no inline outcomes");
            answered.add(poison.index);
            calls[poison.index]!.callback(probeBound);
            assert.ok(logs.some((l) => l.includes("inline-dropped reason=rejected count=1")),
                `shape refusal drops the batch${tail()}`);
            await settle();
            assert.equal(inlineCommandsIn("send-numbered").length, 1, `dropped inline command never replays${tail()}`);

            stampedOps.length = 0;
            h.requestFocus("right");
            runTimers();
            const focusReplies = await settle();
            const focusFiled = inlineCommandsIn("focus-directional");
            assert.ok(focusFiled.length >= 1, `focus rides a capture after the drop${tail()}`);
            assert.ok(stampedOps.includes("focus-directional"), `focus drains its own command${tail()}`);
            const focusReply = commandReplies.find((r) => r.op === "focus-directional")?.reply;
            assert.ok(focusReply !== undefined, "focus command capture answered");
            assert.notEqual(focusReply["outcome"], "rejected", "focus command capture accepted");
            const focusOutcomes = focusReply["inlineResults"] as Array<Record<string, unknown>>;
            assert.equal(focusOutcomes?.length, 1, "focus binds one inline outcome");
            assert.notEqual(focusOutcomes[0]?.["outcome"], "not-run", "focus executes inline");
            core = focusReplies.length > 0 ? (focusReplies[focusReplies.length - 1] as Record<string, unknown>) : core;
            assert.notEqual(core["outcome"], "rejected", `focus drains core-accepted after the drop${tail()}`);

            stampedOps.length = 0;
            h.requestWorkspaceSelect(1);
            runTimers();
            const selectReplies = await settle();
            const selectFiled = inlineCommandsIn("select-numbered");
            assert.ok(selectFiled.length >= 1, `select rides a capture after the drop${tail()}`);
            assert.ok(stampedOps.includes("select-numbered"), `select drains its own command${tail()}`);
            const selectReply = commandReplies.find((r) => r.op === "select-numbered")?.reply;
            assert.ok(selectReply !== undefined, "select command capture answered");
            assert.notEqual(selectReply["outcome"], "rejected", "select command capture accepted");
            const selectOutcomes = selectReply["inlineResults"] as Array<Record<string, unknown>>;
            assert.equal(selectOutcomes?.length, 1, "select binds one inline outcome");
            assert.notEqual(selectOutcomes[0]?.["outcome"], "not-run", "select executes inline");
            core = selectReplies.length > 0 ? (selectReplies[selectReplies.length - 1] as Record<string, unknown>) : core;
            assert.notEqual(core["outcome"], "rejected", `select drains core-accepted after the drop${tail()}`);

            // Explicit commandless observe after the drop: settle to idle so
            // no command rides, then stamp a fresh commandless report when
            // the entry is quiet (fallback when no DescribeWorld is owed).
            runTimers();
            const pending = calls.findIndex((c, at) => c.method === "DescribeWorld" && !answered.has(at));
            if (pending >= 0) {
                core = await flushAt(pending);
            } else {
                const stamped = broker.stampCapture(template);
                assert.ok((JSON.parse(stamped) as Record<string, unknown>)["command"] === null, `observe is commandless${tail()}`);
                const { reply: text, settlements } = parseRawEvalWithSettlements(await bridge.send("DescribeWorldWithSettlements", stamped));
                core = JSON.parse(text) as Record<string, unknown>;
                broker.bindReply(text, template, settlements);
            }
            assert.notEqual(core["outcome"], "rejected", `commandless observe accepted after the drop${tail()}`);
            assert.ok(BigInt(revOf(core)) > BigInt(revBase), "observe advances beyond the baseline revision");
            assert.ok(Array.isArray(core["windows"]) && (core["windows"] as unknown[]).length > 0, "nonempty fixture still observes windows");
            assert.ok(!logs.some((l) => l.includes("command-busy")), `drop never wedges as busy${tail()}`);
            h.stop();
        } finally {
            await bridge.close();
        }
    });
});
