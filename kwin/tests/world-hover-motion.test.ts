import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { startWorldAdapterEntry, WORLD_DEBOUNCE_MS } from "../src/world-entry";
import { awaitDescribeFrom, discover, lastDescribeReply, makeHarness, replyFrames, winById, type FakeSignal, type Harness } from "./world-producer-harness";

function installHitTest(h: Harness, pos: { x: number; y: number }): void {
    (h.workspace as Record<string, unknown>)["cursorPos"] = pos;
    (h.workspace as Record<string, unknown>)["windowAt"] = (point: { x: number; y: number }) =>
        h.wins.filter((w) => {
            const f = w.frameGeometry as { x: number; y: number; width: number; height: number };
            return point.x >= f.x && point.x < f.x + f.width && point.y >= f.y && point.y < f.y + f.height;
        });
}

function centerOf(h: Harness, id: string): { x: number; y: number } {
    const f = winById(h, id).frameGeometry as { x: number; y: number; width: number; height: number };
    return { x: Math.floor(f.x + f.width / 2), y: Math.floor(f.y + f.height / 2) };
}

function makeFakeSignal(): FakeSignal {
    const handlers: Array<(payload?: unknown) => void> = [];
    return {
        handlers,
        signal: {
            connect: (handler: (payload?: unknown) => void): void => {
                handlers.push(handler);
            },
            disconnect: (handler: (payload?: unknown) => void): void => {
                const idx = handlers.indexOf(handler);
                if (idx >= 0) {
                    handlers.splice(idx, 1);
                }
            },
        },
    };
}

describe("world entry enabled hover motion capture", () => {
    it("subscribes to cursorPosChanged when focusFollowsCursor is true, coalesces, mints genuine core hover request, attempts once, and disconnects on stop", async () => {
        const h = await makeHarness("win-b", ["win-a", "win-b"], {
            scopeClass: "OmniTilerTestWindow",
            devSettingsJson: JSON.stringify({ focusFollowsCursor: true }),
        });
        try {
            await discover(h);
            await h.settle();

            assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 1, "cursorPosChanged subscribed once when hover enabled");

            const callsBefore = h.calls.length;
            const focusedBefore = h.focused.length;
            const posA = centerOf(h, "win-a");
            installHitTest(h, posA);

            // Burst of genuine cursorPosChanged signals must coalesce into one capture.
            h.fire("cursorPosChanged");
            h.fire("cursorPosChanged");
            h.fire("cursorPosChanged");
            h.runTimers(WORLD_DEBOUNCE_MS);

            const newDescribes = h.calls.slice(callsBefore).filter((c) => c.method === "DescribeWorld");
            assert.equal(newDescribes.length, 1, "cursorPosChanged burst coalesces into one DescribeWorld capture");
            const report = (JSON.parse(newDescribes[0]!.payload) as { report: Record<string, unknown> }).report;
            assert.deepEqual(report["cursor"], [posA.x, posA.y]);
            assert.equal(report["cursorWindow"], "win-a");

            await h.settle();
            const newFocused = h.focused.slice(focusedBefore);
            assert.deepEqual(newFocused, ["win-a"], "genuine core FocusFollowsCursor request focuses win-a once");
            assert.equal(h.activeRef?.internalId, "win-a");

            // Teardown disconnects cursorPosChanged and suppresses trailing motion captures.
            h.handle.stop();
            assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 0, "stop disconnects cursorPosChanged");
            const callsAfterStop = h.calls.length;
            h.fire("cursorPosChanged");
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(
                h.calls.slice(callsAfterStop).filter((c) => c.method === "DescribeWorld").length,
                0,
                "cursorPosChanged after stop schedules no captures",
            );
        } finally {
            await h.stop();
        }
    });

    it("parks motion during native fullscreen and resumes from activation and fullscreen exits", async () => {
        const h = await makeHarness("win-b", ["win-a", "win-b"], {
            scopeClass: "OmniTilerTestWindow",
            devSettingsJson: JSON.stringify({ focusFollowsCursor: true }),
        });
        try {
            const game = winById(h, "win-b");
            game.resourceClass = "ForeignGame";
            game.fullScreen = true;
            const changeFullscreen = (fullScreen: boolean): void => {
                game.fullScreen = fullScreen;
                for (const handler of [...game.__signals.fullScreenChanged!.handlers]) handler();
            };
            const assertNoMotionCapture = async (): Promise<void> => {
                const before = h.calls.length;
                h.fire("cursorPosChanged");
                h.runTimers(WORLD_DEBOUNCE_MS);
                await h.settle();
                assert.ok(!h.calls.slice(before).some((call) => call.method === "DescribeWorld"));
            };

            await discover(h);
            await h.settle();
            assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 0);
            await assertNoMotionCapture();

            changeFullscreen(false);
            h.runTimers(WORLD_DEBOUNCE_MS);
            await h.settle();
            assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 1);

            changeFullscreen(true);
            assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 0, "synchronous fullscreen entry detaches motion");
            h.runTimers(WORLD_DEBOUNCE_MS);
            await h.settle();
            await assertNoMotionCapture();

            h.activeRef = winById(h, "win-a");
            h.fire("windowActivated");
            h.runTimers(WORLD_DEBOUNCE_MS);
            await h.settle();
            installHitTest(h, centerOf(h, "win-a"));
            const before = h.calls.length;
            h.fire("cursorPosChanged");
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(h.calls.slice(before).filter((call) => call.method === "DescribeWorld").length, 1);

            h.activeRef = game;
            h.fire("windowActivated");
            assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 0, "activating an already fullscreen window detaches motion");
            h.handle.stop();
            assert.equal(game.__signals.fullScreenChanged!.handlers.length, 0);
        } finally {
            await h.stop();
        }
    });

    it("does not mint a new focus request when cursorPosChanged repeats at the same cursor position", async () => {
        const h = await makeHarness("win-b", ["win-a", "win-b"], {
            scopeClass: "OmniTilerTestWindow",
            devSettingsJson: JSON.stringify({ focusFollowsCursor: true }),
        });
        try {
            await discover(h);
            await h.settle();

            const posA = centerOf(h, "win-a");
            installHitTest(h, posA);
            h.fire("cursorPosChanged");
            h.runTimers(WORLD_DEBOUNCE_MS);
            await h.settle();
            assert.equal(h.activeRef?.internalId, "win-a");

            // Keyboard/activation moves focus to win-b while cursor stays static over win-a.
            h.activeRef = winById(h, "win-b");
            h.fire("windowActivated");
            h.runTimers(WORLD_DEBOUNCE_MS);
            await h.settle();
            assert.equal(h.activeRef?.internalId, "win-b");

            const focusedBefore = h.focused.length;
            // Repeated cursorPosChanged at the exact same static cursor position.
            h.fire("cursorPosChanged");
            h.runTimers(WORLD_DEBOUNCE_MS);
            await h.settle();
            assert.equal(h.focused.length, focusedBefore, "static cursor repeated signal must not steal focus");
            assert.equal(h.activeRef?.internalId, "win-b");
        } finally {
            await h.stop();
        }
    });

    it("does not reclaim focus on same-window motion after native activation moves focus elsewhere, but re-enters honestly", async () => {
        const h = await makeHarness("win-b", ["win-a", "win-b"], {
            scopeClass: "OmniTilerTestWindow",
            devSettingsJson: JSON.stringify({ focusFollowsCursor: true }),
        });
        try {
            await discover(h);
            await h.settle();

            const moveTo = async (pos: { x: number; y: number }): Promise<void> => {
                installHitTest(h, pos);
                h.fire("cursorPosChanged");
                h.runTimers(WORLD_DEBOUNCE_MS);
                await h.settle();
            };
            const centerA = centerOf(h, "win-a");

            // Pointer enters win-a: focus follows the cursor there.
            await moveTo(centerA);
            assert.equal(h.activeRef?.internalId, "win-a", "entering win-a focuses it");

            // Pointer moves within win-a: focus stays (already there).
            await moveTo({ x: centerA.x - 40, y: centerA.y - 30 });
            assert.equal(h.activeRef?.internalId, "win-a");

            // Native keyboard activation (Alt-Tab) focuses win-b while
            // the pointer stays over win-a.
            h.activeRef = winById(h, "win-b");
            h.fire("windowActivated");
            h.runTimers(WORLD_DEBOUNCE_MS);
            await h.settle();
            assert.equal(h.activeRef?.internalId, "win-b", "native activation focuses win-b");

            // A later capture with the pointer still static over win-a
            // must not steal focus back.
            h.fire("windowActivated");
            h.runTimers(WORLD_DEBOUNCE_MS);
            await h.settle();
            assert.equal(h.activeRef?.internalId, "win-b", "static later capture keeps win-b focused");

            // Further motion inside win-a must not reclaim focus: only
            // a real entering crossing re-authorises hover focus.
            const focusedBefore = h.focused.length;
            await moveTo({ x: centerA.x + 40, y: centerA.y + 30 });
            assert.equal(h.activeRef?.internalId, "win-b", "same-window motion after keyboard focus keeps win-b focused");
            assert.ok(!h.focused.slice(focusedBefore).includes("win-a"), "no reclaim activation of win-a");
            const describes = h.calls.filter((c) => c.method === "DescribeWorld");
            const lastReport = (JSON.parse(describes[describes.length - 1]!.payload) as { report: Record<string, unknown> }).report;
            assert.notEqual(lastReport["cursorWindow"], "win-a", "spent hover hit does not ride the same-window motion report");

            // Leaving every window, then re-entering win-a, is a fresh
            // crossing: ordinary focus-follows-cursor works again.
            await moveTo({ x: 1000, y: 100 });
            assert.equal(h.activeRef?.internalId, "win-b", "leaving all windows keeps win-b focused");
            await moveTo(centerA);
            assert.equal(h.activeRef?.internalId, "win-a", "re-entering win-a focuses it again");

            // Crossing directly into win-b focuses win-b.
            await moveTo(centerOf(h, "win-b"));
            assert.equal(h.activeRef?.internalId, "win-b", "entering win-b focuses it");
        } finally {
            await h.stop();
        }
    });

    it("does not reclaim focus on same-window motion after an OmniTiler focus shortcut moves focus elsewhere", async () => {
        const h = await makeHarness("win-b", ["win-a", "win-b"], {
            scopeClass: "OmniTilerTestWindow",
            devSettingsJson: JSON.stringify({ focusFollowsCursor: true }),
        });
        try {
            await discover(h);
            await h.settle();

            const moveTo = async (pos: { x: number; y: number }): Promise<void> => {
                installHitTest(h, pos);
                h.fire("cursorPosChanged");
                h.runTimers(WORLD_DEBOUNCE_MS);
                await h.settle();
            };
            const centerA = centerOf(h, "win-a");

            await moveTo(centerA);
            assert.equal(h.activeRef?.internalId, "win-a", "entering win-a focuses it");
            await moveTo({ x: centerA.x - 40, y: centerA.y - 30 });
            assert.equal(h.activeRef?.internalId, "win-a");

            // OmniTiler keyboard shortcut focuses win-b under a still
            // pointer over win-a. Direction follows the settled Engine
            // frames, never the seed order.
            const frames = replyFrames(lastDescribeReply(h));
            const towardB = (frames.get("win-b")?.x ?? 0) > (frames.get("win-a")?.x ?? 0) ? "Meta+L" : "Meta+H";
            const focusShortcut = h.shortcuts.get(towardB);
            assert.ok(focusShortcut !== undefined, "directional focus shortcut registered");
            const pressFrom = h.calls.length;
            focusShortcut();
            const pressIndex = await awaitDescribeFrom(h, pressFrom);
            const pressBody = JSON.parse((h.calls[pressIndex] as { payload: string }).payload) as { inlineCommands?: Array<Record<string, unknown>> };
            assert.equal(pressBody.inlineCommands?.[0]?.["op"], "focus-directional", "shortcut press rides its inline command");
            await h.flushAt(pressIndex);
            await h.settle();
            assert.equal(h.activeRef?.internalId, "win-b", "focus shortcut focuses win-b");

            await moveTo({ x: centerA.x + 40, y: centerA.y + 30 });
            assert.equal(h.activeRef?.internalId, "win-b", "same-window motion after shortcut focus keeps win-b focused");

            await moveTo({ x: 1000, y: 100 });
            await moveTo(centerA);
            assert.equal(h.activeRef?.internalId, "win-a", "re-entering win-a focuses it again");
        } finally {
            await h.stop();
        }
    });

    it("does not subscribe to cursorPosChanged when focusFollowsCursor is false", async () => {
        const h = await makeHarness("win-b", ["win-a", "win-b"], {
            scopeClass: "OmniTilerTestWindow",
            devSettingsJson: JSON.stringify({ focusFollowsCursor: false }),
        });
        try {
            await discover(h);
            await h.settle();

            assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 0, "no cursorPosChanged subscription when hover disabled");
            const callsBefore = h.calls.length;
            installHitTest(h, centerOf(h, "win-a"));
            h.fire("cursorPosChanged");
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(
                h.calls.slice(callsBefore).filter((c) => c.method === "DescribeWorld").length,
                0,
                "cursorPosChanged schedules no capture when hover disabled",
            );
        } finally {
            await h.stop();
        }
    });

    it("keeps single subscription across configChanged and rebinds cleanly across generation rotation", async () => {
        const configChanged = makeFakeSignal();
        const h = await makeHarness("win-b", ["win-a", "win-b"], {
            scopeClass: "OmniTilerTestWindow",
            devSettingsJson: JSON.stringify({ focusFollowsCursor: true }),
            options: { configChanged: configChanged.signal },
        });
        try {
            await discover(h);
            await h.settle();
            assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 1);

            for (const handler of [...configChanged.handlers]) {
                handler();
            }
            h.runTimers(WORLD_DEBOUNCE_MS);
            await h.settle();
            assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 1, "configChanged does not double-subscribe");

            // Trigger generation rotation via restart on the same surface/bridge.
            const callsBeforeRestart = h.calls.length;
            h.restart();
            assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 0, "old subscription detached on teardown/rotation");

            await discover(h, callsBeforeRestart);
            await h.settle();
            assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 1, "re-subscribed after new generation settings accepted");

            const callsBeforeMotion = h.calls.length;
            installHitTest(h, centerOf(h, "win-a"));
            h.fire("cursorPosChanged");
            h.runTimers(WORLD_DEBOUNCE_MS);
            assert.equal(
                h.calls.slice(callsBeforeMotion).filter((c) => c.method === "DescribeWorld").length,
                1,
                "motion capture works after generation rotation",
            );
        } finally {
            await h.stop();
        }
    });

    it("normal accepted snapshot subscribes on true and detaches on false or stop", async () => {
        const previousReadConfig = (globalThis as Record<string, unknown>)["readConfig"];
        let hover = true;
        (globalThis as Record<string, unknown>)["readConfig"] = (key: string, fallback: unknown) =>
            key === "focusFollowsCursor" ? hover : fallback;
        const configChanged = makeFakeSignal();
        try {
            const h = await makeHarness("win-b", ["win-a", "win-b"], {
                scopeClass: "OmniTilerTestWindow",
                options: { configChanged: configChanged.signal },
            });
            try {
                const gen = await discover(h);
                await h.settle();
                assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 1, "normal enabled snapshot subscribes");

                async function acceptSettingsReload(wantRev: string): Promise<void> {
                    const candidates = h.calls.filter(
                        (call) => call.method === "DiscoverWorld" && (JSON.parse(call.payload) as Record<string, unknown>)["type"] === "settings",
                    );
                    const latest = candidates[candidates.length - 1] as { payload: string; callback: (reply: unknown) => void };
                    const latestBody = JSON.parse(latest.payload) as Record<string, unknown>;
                    assert.equal(latestBody["gen"], gen, "configChanged reload binds current generation");
                    assert.equal(latestBody["rev"], wantRev, "configChanged reload bumps revision");
                    const latestReply = await h.bridge.send("DiscoverWorld", latest.payload);
                    const latestParsed = JSON.parse(latestReply) as Record<string, unknown>;
                    assert.equal(latestParsed["status"], "accepted", "configChanged reload settings accepted");
                    latest.callback(latestReply);
                    h.runTimers(WORLD_DEBOUNCE_MS);
                    await h.settle();
                }

                hover = false;
                for (const handler of [...configChanged.handlers]) {
                    handler();
                }
                await acceptSettingsReload("2");
                assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 0, "normal disable detaches");
                const describesBefore = h.calls.filter((c) => c.method === "DescribeWorld").length;
                h.fire("cursorPosChanged");
                h.runTimers(WORLD_DEBOUNCE_MS);
                assert.equal(
                    h.calls.filter((c) => c.method === "DescribeWorld").length,
                    describesBefore,
                    "disabled normal snapshot accepts no motion captures",
                );

                hover = true;
                for (const handler of [...configChanged.handlers]) {
                    handler();
                }
                await acceptSettingsReload("3");
                assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 1, "normal re-enable resubscribes");

                h.handle.stop();
                assert.equal(h.signals["cursorPosChanged"]?.handlers.length, 0, "normal stop detaches");
                const callsAfterStop = h.calls.length;
                h.fire("cursorPosChanged");
                h.runTimers(WORLD_DEBOUNCE_MS);
                assert.equal(
                    h.calls.slice(callsAfterStop).filter((c) => c.method === "DescribeWorld").length,
                    0,
                    "normal stop accepts no motion captures",
                );
            } finally {
                await h.stop();
            }
        } finally {
            if (previousReadConfig === undefined) {
                delete (globalThis as Record<string, unknown>)["readConfig"];
            } else {
                (globalThis as Record<string, unknown>)["readConfig"] = previousReadConfig;
            }
        }
    });

    it("fails open without captures when cursorPosChanged is absent or throws", () => {
        for (const mode of ["absent", "getter-throws", "connect-throws"] as const) {
            const calls: Array<{ method: string; payload: string; callback: (reply: unknown) => void }> = [];
            const timers: Array<{ delayMs: number; callback: () => void; cancelled: boolean }> = [];
            const noopSig = makeFakeSignal().signal;
            const surface: Record<string, unknown> = {
                windowList: () => [],
                desktops: [{ id: "ws1", name: "WS1" }],
                screens: [{ name: "out", geometry: { x: 0, y: 0, width: 1920, height: 1080 } }],
                activeScreen: { name: "out" },
                activeWindow: null,
                currentDesktop: { id: "ws1", name: "WS1" },
                clientArea: () => ({ x: 0, y: 0, width: 1920, height: 1080 }),
                windowAdded: noopSig,
                windowRemoved: noopSig,
                windowActivated: noopSig,
                desktopsChanged: noopSig,
                screensChanged: noopSig,
                currentDesktopChanged: noopSig,
                activeScreenChanged: noopSig,
            };
            if (mode === "getter-throws") {
                Object.defineProperty(surface, "cursorPosChanged", {
                    configurable: true,
                    get: () => {
                        throw new Error("boom-get");
                    },
                });
            } else if (mode === "connect-throws") {
                surface["cursorPosChanged"] = {
                    connect: () => {
                        throw new Error("boom-connect");
                    },
                    disconnect: () => undefined,
                };
            }

            const handle = startWorldAdapterEntry({
                workspace: surface,
                owner: "owner-a",
                adapter: "test-adapter",
                readScopeClassFn: () => "OmniTilerTestWindow",
                devSettingsJson: JSON.stringify({ focusFollowsCursor: true }),
                callDbus: (_s, _p, _i, method, payload, callback) => {
                    calls.push({ method, payload, callback });
                },
                scheduleOnce: (delayMs, callback) => {
                    const entry = { delayMs, callback, cancelled: false };
                    timers.push(entry);
                    return () => {
                        entry.cancelled = true;
                    };
                },
                log: () => undefined,
                gestureActive: () => false,
                registerShortcutFn: () => true,
                readWorkspaceModeFn: () => "per-output-local",
                readDefaultTiledFn: () => true,
            });
            assert.notEqual(handle, null, `entry starts when cursorPosChanged is ${mode}`);

            const hs = calls.find((c) => c.method === "DiscoverWorld");
            assert.ok(hs !== undefined);
            const hsReq = (JSON.parse(hs.payload) as { req: string }).req;
            hs.callback(JSON.stringify({ v: 4, type: "handshake-reply", adapter: "test-adapter", req: hsReq, gen: "gen-1", ready: false, kind: "" }));

            const setCall = calls.find((c) => c.method === "DiscoverWorld" && c !== hs);
            assert.ok(setCall !== undefined);
            const setBody = JSON.parse(setCall.payload) as { req: string; rev: string };
            setCall.callback(JSON.stringify({
                v: 4, type: "settings-reply", adapter: "test-adapter", gen: "gen-1",
                req: setBody.req, rev: setBody.rev, status: "accepted", diagnostics: [],
            }));

            const describesBefore = calls.filter((c) => c.method === "DescribeWorld").length;
            for (const t of [...timers]) {
                if (!t.cancelled && t.delayMs <= WORLD_DEBOUNCE_MS) {
                    t.callback();
                }
            }
            const describesAfter = calls.filter((c) => c.method === "DescribeWorld").length;
            // Only the initial post-settings describe runs; no extra motion captures.
            assert.ok(describesAfter - describesBefore <= 1, `no spurious captures on ${mode}`);
            handle?.stop();
        }
    });
});
