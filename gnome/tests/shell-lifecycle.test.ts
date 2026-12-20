// Extension enable/disable sequencing (lifecycle subset) through
// the Node GJS shims: enable/disable wiring, broker-backed
// toggle/pager routing, workspace binding proofs, and production
// workspace creation/removal. Split from shell-bridge.test.ts; see
// tests/support for the shared fakes and harness.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WorkspaceLike } from "gi://Meta";
import OmnitilerExtension from "../src/extension";
import { boundLogicalWorkspaceId, publishWorkspaceBindings, workspaceBindingKey } from "../src/workspace-bindings";
import type { WorldReply } from "../../ts/world-client/src/index";
import { gjsFake } from "./gjs/state";
import { __appearPlanner, __completeNextPlannerCall, __fireCapturePause, __fireMutterChanged, __vanishPlanner } from "./gjs/Gio";
import { __flushGlue } from "./gjs/GLib";
import { __resetMain, __setPagerSurfacePresent, layoutManager, panel } from "./gjs/main";
import { BrokerEvalTransport, FakeDisplay, FakeManager, FakeWindow, FakeWorkspace, replyShell } from "./support/shell-fakes";
import { acceptCapture, acceptPlannerBind, bindShortcutLane, bootParked, bootToCreation, cleanGlobal, completeDisplayConfig, creationReply, drainPlannerCalls, drainPlannerToBroker, fakeSettings, flushMicrotasks, installFakeGlobal, lastCaptureReply, pendingPlannerBody, pressToggleWorkspaceTiling, shortcutSettings, workspaceRows, type BrokerReplyRecord } from "./support/shell-harness";

describe("extension enable/disable sequencing", () => {
    it("non-Wayland enable connects nothing and calls no D-Bus", () => {
        gjsFake.reset();
        __resetMain();
        gjsFake.wayland = false;
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(50, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        try {
            const ext = new OmnitilerExtension();
            ext.enable();
            assert.equal(display.handlers.size, 0);
            assert.equal(win.handlerTotal(), 0);
            assert.equal(gjsFake.dbusCalls.length, 0);
            ext.disable();
        } finally {
            cleanGlobal(scope);
        }
    });

    it("missing is_wayland_compositor (Meta 51) still enables the Wayland branch", () => {
        gjsFake.reset();
        __resetMain();
        gjsFake.waylandPresent = false;
        gjsFake.wayland = false;
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(66, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        try {
            const ext = new OmnitilerExtension();
            ext.enable();
            assert.equal(display.handlers.has("window-created"), true);
            assert.equal(win.handlers.has("position-changed"), true);
            ext.disable();
        } finally {
            cleanGlobal(scope);
        }
    });

    it("Wayland enable wires signals, fetches DisplayConfig; disable cancels and disconnects; re-enable is fresh", () => {
        gjsFake.reset();
        __resetMain();
        gjsFake.wayland = true;
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(51, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        try {
            const ext = new OmnitilerExtension();
            ext.enable();
            assert.equal(display.handlers.has("window-created"), true);
            assert.equal(display.handlers.has("notify::focus-window"), true);
            assert.equal(win.handlers.has("position-changed"), true);
            assert.equal(display.handlers.has("workareas-changed"), true);
            assert.equal(display.handlers.has("window-entered-monitor"), true);
            assert.equal(display.handlers.has("window-left-monitor"), true);
            assert.equal(win.handlers.has("monitor-changed"), false);
            const created = new FakeWindow(53, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
            display.fire("window-created", display as never, created as never);
            assert.equal(created.handlerTotal() > 0, true);
            assert.equal(gjsFake.dbusCalls.some((c) => c.methodName === "GetCurrentState"), true);
            assert.equal(gjsFake.dbusCalls.every((c) => c.cancellable !== null), true);
            const staleCreated = display.handlers.get("window-created")?.[0]?.cb;
            assert.ok(staleCreated !== undefined);
            ext.disable();
            assert.equal(display.disconnectCount > 0, true);
            assert.equal(win.disconnectCount > 0, true);
            assert.equal(gjsFake.cancellables.some((c) => c.cancelled), true);
            const late = new FakeWindow(52, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
            (staleCreated as (...a: never[]) => void)(display as never, late as never);
            assert.equal(late.handlerTotal(), 0);
            ext.enable();
            const createdNow = display.handlers.get("window-created") ?? [];
            assert.equal(createdNow.length, 1);
            assert.notEqual(createdNow[0]?.cb, staleCreated);
            assert.equal(win.handlerTotal() > 0, true);
            ext.disable();
        } finally {
            cleanGlobal(scope);
        }
    });

    it("toggle-workspace-tiling resolves logical ids through broker_world_eval (focused and empty)", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const win = new FakeWindow(85, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start();
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const firstReply = lastCaptureReply(replies);
            assert.equal(firstReply["ready"], true, `first capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
            const rows = workspaceRows(firstReply);
            const rowW1 = rows.find((row) => row.bind === "w1");
            const rowW0 = rows.find((row) => row.bind === "w0");
            assert.ok(rowW1 !== undefined && rowW0 !== undefined, `native binds missing: ${JSON.stringify(rows)}`);
            assert.notEqual(rowW1.id, "w1");
            assert.notEqual(rowW0.id, "w0");
            assert.equal(rowW1.mode, "tiled");
            // Focused path: the press must name the core logical id
            // bound to the focused window's native workspace, and
            // the real broker must accept it (mode flips).
            bindShortcutLane();
            await flushMicrotasks();
            assert.equal(gjsFake.wmBindings.has("toggle-workspace-tiling"), true);
            const focused = await pressToggleWorkspaceTiling();
            assert.deepEqual(focused, { op: "toggle-workspace-tiling", out: rowW1.out, ws: rowW1.id });
            await drainPlannerToBroker(transport, replies);
            const afterFocused = lastCaptureReply(replies);
            const inlineFocused = afterFocused["inlineResults"] as Array<Record<string, unknown>>;
            assert.equal(inlineFocused?.[0]?.["outcome"], "ready", JSON.stringify(inlineFocused));
            assert.equal(workspaceRows(afterFocused).find((row) => row.id === rowW1.id)?.mode, "floating");
            // Empty path: no focused window, so the active workspace
            // (w0, on the primary output) is the fallback identity -
            // never the previously focused window's workspace.
            display.focus = null;
            const empty = await pressToggleWorkspaceTiling();
            assert.deepEqual(empty, { op: "toggle-workspace-tiling", out: rowW0.out, ws: rowW0.id });
            await drainPlannerToBroker(transport, replies);
            const afterEmpty = lastCaptureReply(replies);
            const inlineEmpty = afterEmpty["inlineResults"] as Array<Record<string, unknown>>;
            assert.equal(inlineEmpty?.[0]?.["outcome"], "ready", JSON.stringify(inlineEmpty));
            assert.equal(workspaceRows(afterEmpty).find((row) => row.id === rowW0.id)?.mode, "floating");
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("toggle-workspace-tiling fails closed until bindings publish, survives broker pause, and republishes after generation loss", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const win = new FakeWindow(86, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start();
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            // DisplayConfig never completed: the first capture is
            // unaccepted (not ready), so no binding may publish and
            // the press must fail closed with nothing queued.
            await drainPlannerToBroker(transport, replies);
            bindShortcutLane();
            await flushMicrotasks();
            assert.equal(gjsFake.wmBindings.has("toggle-workspace-tiling"), true);
            assert.equal(await pressToggleWorkspaceTiling(), undefined);
            // Completing DisplayConfig triggers a ready capture that
            // publishes bindings; the same press now resolves.
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const readyReply = lastCaptureReply(replies);
            assert.equal(readyReply["ready"], true, `capture not ready: ${JSON.stringify(readyReply).slice(0, 400)}`);
            const rowW0 = workspaceRows(readyReply).find((row) => row.bind === "w0");
            assert.ok(rowW0 !== undefined);
            const afterReady = await pressToggleWorkspaceTiling();
            assert.deepEqual(afterReady, { op: "toggle-workspace-tiling", out: rowW0.out, ws: rowW0.id });
            await drainPlannerToBroker(transport, replies);
            // Unbound native: a workspace the broker has not bound
            // yet resolves to nothing (fail closed, no guessing).
            const ws2 = new FakeWorkspace(2);
            ws2.manager = manager;
            manager.workspaces.push(ws2);
            win.workspace = ws2;
            assert.equal(await pressToggleWorkspaceTiling(), undefined);
            display.fire("notify::focus-window");
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            const withW2 = workspaceRows(lastCaptureReply(replies)).find((row) => row.bind === "w2");
            assert.ok(withW2 !== undefined, "new native workspace never bound by broker");
            const bound = await pressToggleWorkspaceTiling();
            assert.deepEqual(bound, { op: "toggle-workspace-tiling", out: withW2.out, ws: withW2.id });
            await drainPlannerToBroker(transport, replies);
            // Broker-only pause: the lease gates shortcut capture,
            // not world authority. Losing it unbinds, but the last
            // accepted mapping is retained, and unpause schedules
            // no capture - so the very next press, with no focus or
            // other desktop event in between, must resolve through
            // the retained mapping and be accepted by the broker.
            __fireCapturePause(true);
            assert.equal(gjsFake.wmBindings.has("toggle-workspace-tiling"), false);
            bindShortcutLane();
            await flushMicrotasks();
            assert.equal(gjsFake.wmBindings.has("toggle-workspace-tiling"), true);
            const afterUnpause = await pressToggleWorkspaceTiling();
            assert.deepEqual(afterUnpause, { op: "toggle-workspace-tiling", out: withW2.out, ws: withW2.id });
            await drainPlannerToBroker(transport, replies);
            const afterUnpauseReply = lastCaptureReply(replies);
            const inlineAfterUnpause = afterUnpauseReply["inlineResults"] as Array<Record<string, unknown>>;
            assert.equal(inlineAfterUnpause?.[0]?.["outcome"], "ready", JSON.stringify(inlineAfterUnpause));
            // Generation protection: planner loss pauses the lane
            // and a rebind alone publishes nothing until its first
            // accepted capture lands.
            __vanishPlanner();
            await flushMicrotasks();
            assert.equal(gjsFake.wmBindings.has("toggle-workspace-tiling"), false);
            __appearPlanner(":1.99");
            await flushMicrotasks();
            bindShortcutLane();
            await flushMicrotasks();
            // The new generation is unaccepted until its rebind
            // lands, so the binder stays paused even though the
            // lease proof arrived: no live chord, no press.
            assert.equal(gjsFake.wmBindings.has("toggle-workspace-tiling"), false);
            await drainPlannerToBroker(transport, replies);
            bindShortcutLane();
            await flushMicrotasks();
            const rebound = await pressToggleWorkspaceTiling();
            assert.notEqual(rebound, undefined);
            assert.equal(rebound?.["op"], "toggle-workspace-tiling");
            await drainPlannerToBroker(transport, replies);
            const reboundReply = lastCaptureReply(replies);
            const inlineRebound = reboundReply["inlineResults"] as Array<Record<string, unknown>>;
            assert.equal(inlineRebound?.[0]?.["outcome"], "ready", JSON.stringify(inlineRebound));
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("pager row activation selects the exact logical workspace through the real broker", async () => {
        gjsFake.reset();
        __resetMain();
        __setPagerSurfacePresent(true);
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const win = new FakeWindow(87, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start();
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            // Stepwise drain observing the menu after every ready
            // capture: the row's render stamp is the presentation
            // revision of the reply that created the item instance
            // currently mounted - which may be older than the
            // latest cached reply when a later identical projection
            // correctly skips the rebuild. Native and logical ids
            // are distinct lanes: the press must name the logical
            // id, never the native bind.
            type PagerMenuItemLike = {
                label?: { text: string };
                params?: Record<string, unknown>;
                __fireActivate?: () => void;
            };
            const entry = panel.statusArea["omnitiler-pager"] as unknown as {
                menu: { items: PagerMenuItemLike[] };
            } | undefined;
            assert.ok(entry !== undefined, "pager panel entry present");
            let targetOut: string | null = null;
            let targetId: string | null = null;
            let targetBind: string | null = null;
            let targetLabel: string | null = null;
            let renderedItem: PagerMenuItemLike | null = null;
            let renderedRev: string | null = null;
            let parked = false;
            for (let round = 0; round < 64; round += 1) {
                await flushMicrotasks();
                const call = gjsFake.plannerCalls.find((candidate) => !candidate.completed && candidate.method !== "WaitWorldWake");
                if (call === undefined) {
                    parked = true;
                    break;
                }
                const replyText = await transport.call(call.method, call.body);
                let parsed: Record<string, unknown> = {};
                try {
                    parsed = JSON.parse(replyText) as Record<string, unknown>;
                } catch (error) {
                    void error;
                    parsed = {};
                }
                replies.push({ method: call.method, reply: parsed });
                assert.equal(__completeNextPlannerCall(replyText, call.method), true);
                await flushMicrotasks();
                await flushMicrotasks();
                if (call.method !== "DescribeWorld" || parsed["ready"] !== true) {
                    continue;
                }
                const presentation = parsed["presentation"] as {
                    rev: string;
                    pager: Array<{
                        out: string;
                        workspaces: Array<{ id: string; label: string; current: boolean; trailing?: boolean }>;
                    }>;
                };
                const rowsNow = workspaceRows(parsed);
                if (targetId === null) {
                    const outRow = presentation.pager.find((row) =>
                        row.workspaces.some((ws) => !ws.current && rowsNow.some((reply) => reply.id === ws.id && reply.bind !== "")));
                    if (outRow === undefined) {
                        continue;
                    }
                    const wsRow = outRow.workspaces.find((ws) =>
                        !ws.current && rowsNow.some((reply) => reply.id === ws.id && reply.bind !== ""));
                    if (wsRow === undefined) {
                        continue;
                    }
                    targetOut = outRow.out;
                    targetId = wsRow.id;
                    targetBind = rowsNow.find((row) => row.id === wsRow.id)?.bind ?? "";
                    targetLabel = wsRow.trailing === true ? `${wsRow.label} (new)` : wsRow.label;
                }
                const itemNow = entry.menu.items.find((candidate) => candidate.label?.text === targetLabel);
                if (itemNow !== undefined && itemNow !== renderedItem) {
                    renderedItem = itemNow;
                    renderedRev = presentation.rev;
                }
            }
            assert.equal(parked, true, "planner drain did not park on a wait");
            assert.equal(lastCaptureReply(replies)["ready"], true, `first capture not ready: ${JSON.stringify(lastCaptureReply(replies)).slice(0, 400)}`);
            assert.ok(targetOut !== null && targetId !== null && targetBind !== null && targetBind !== "",
                `no bound non-current pager row: ${JSON.stringify(lastCaptureReply(replies)["presentation"])}`);
            assert.notEqual(targetId, targetBind);
            // The mounted row is still the instance observed at
            // its render reply: any later identical projection
            // (even at a newer revision) did not rebuild it, so
            // its stamp is renderedRev, not the latest reply rev.
            assert.ok(renderedItem !== null && renderedRev !== null,
                `pager row ${targetLabel} never rendered: ${JSON.stringify(entry.menu.items.map((i) => i.label?.text))}`);
            assert.equal(entry.menu.items.find((candidate) => candidate.label?.text === targetLabel), renderedItem);
            const item = renderedItem;
            assert.equal(item.params?.["reactive"], true);
            assert.equal(item.params?.["can_focus"], true);
            bindShortcutLane();
            await flushMicrotasks();
            const repliesBeforeActivation = replies.length;
            item.__fireActivate?.();
            __flushGlue();
            await flushMicrotasks();
            const call = gjsFake.plannerCalls.find((candidate) => !candidate.completed && candidate.method === "DescribeWorld");
            assert.ok(call !== undefined, "pager activation queued no capture");
            const body = JSON.parse(call.body) as Record<string, unknown>;
            assert.deepEqual(body["inlineCommands"], [{
                op: "select-workspace",
                out: targetOut,
                ws: targetId,
                rendererInput: {
                    rev: renderedRev,
                    target: { kind: "workspace", out: targetOut, ws: targetId },
                },
            }]);
            await drainPlannerToBroker(transport, replies);
            const after = lastCaptureReply(replies);
            // The reply that executed the inline batch carries
            // inlineResults; a follow-up capture drained after it
            // (apply follow-through) has no inline lane.
            const activationReply = replies.slice(repliesBeforeActivation).find((record) =>
                record.method === "DescribeWorld" && Array.isArray(record.reply["inlineResults"]));
            assert.ok(activationReply !== undefined, "no capture reply carried inlineResults");
            const inlineResults = activationReply.reply["inlineResults"] as Array<Record<string, unknown>>;
            assert.equal(inlineResults?.[0]?.["outcome"], "ready", JSON.stringify(inlineResults));
            const outputs = after["outputs"] as Array<{ out: string; view: string }>;
            assert.equal(outputs.find((row) => row.out === targetOut)?.view, targetId);
        } finally {
            ext.disable();
            __setPagerSurfacePresent(false);
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("publishWorkspaceBindings replaces wholesale and drops unbound, dead, and conflicting rows", () => {
        const state = {
            workspaceBindings: new Map<string, string>(),
            workspaceBoundIdentities: new Set<string>(),
            workspaceBindingsGeneration: -1,
        };
        const row = (over: Partial<WorldReply["workspaces"][number]> = {}): WorldReply["workspaces"][number] => ({
            id: "ws-1",
            out: "o1",
            bind: "w0",
            scope: { kind: "output", out: "o1" },
            order: 0,
            mode: "tiled",
            exist: true,
            hold: "",
            trailing: false,
            ...over,
        });
        publishWorkspaceBindings(state, [
            row(),
            row({ bind: "" }),
            row({ id: "ws-2", bind: "w1", exist: false }),
            row({ id: "ws-3", out: "o2", bind: "w0" }),
            row({ id: "" }),
        ], 3);
        assert.equal(state.workspaceBindingsGeneration, 3);
        assert.equal(state.workspaceBindings.get(workspaceBindingKey("o1", "w0")), "ws-1");
        assert.equal(state.workspaceBindings.get(workspaceBindingKey("o2", "w0")), "ws-3");
        assert.equal(state.workspaceBindings.has(workspaceBindingKey("o1", "w1")), false);
        assert.equal(state.workspaceBindings.size, 2);
        // Wholesale replace: the next snapshot drops the old cells,
        // and a key claimed by two logical ids fails closed.
        publishWorkspaceBindings(state, [row(), row({ id: "ws-9" })], 4);
        assert.equal(state.workspaceBindingsGeneration, 4);
        assert.equal(state.workspaceBindings.size, 0);
    });

    it("boundLogicalWorkspaceId proves only live, bound, unambiguous published identities", () => {
        const state = {
            workspaceBindings: new Map<string, string>(),
            workspaceBoundIdentities: new Set<string>(),
            workspaceBindingsGeneration: -1,
        };
        const row = (over: Partial<WorldReply["workspaces"][number]> = {}): WorldReply["workspaces"][number] => ({
            id: "ws-1",
            out: "o1",
            bind: "w0",
            scope: { kind: "output", out: "o1" },
            order: 0,
            mode: "tiled",
            exist: true,
            hold: "",
            trailing: false,
            ...over,
        });
        publishWorkspaceBindings(state, [
            row(),
            row({ id: "ws-unbound", bind: "" }),
            row({ id: "ws-dead", bind: "w2", exist: false }),
        ], 1);
        assert.equal(boundLogicalWorkspaceId(state, "o1", "ws-1"), "ws-1");
        // The reverse proof is derived once at publish from the
        // final map and replaced wholesale with it.
        assert.equal(state.workspaceBoundIdentities.has(workspaceBindingKey("o1", "ws-1")), true);
        assert.equal(state.workspaceBoundIdentities.has(workspaceBindingKey("o1", "ws-unbound")), false);
        assert.equal(state.workspaceBoundIdentities.size, 1);
        // Unbound and exiting rows publish no binding to prove.
        assert.equal(boundLogicalWorkspaceId(state, "o1", "ws-unbound"), null);
        assert.equal(boundLogicalWorkspaceId(state, "o1", "ws-dead"), null);
        // The native bind is not a logical identity, and a proved
        // identity on one output proves nothing on another.
        assert.equal(boundLogicalWorkspaceId(state, "o1", "w0"), null);
        assert.equal(boundLogicalWorkspaceId(state, "o2", "ws-1"), null);
        // A cell claimed by two logical ids was dropped at publish.
        publishWorkspaceBindings(state, [row(), row({ id: "ws-9" })], 2);
        assert.equal(boundLogicalWorkspaceId(state, "o1", "ws-1"), null);
        assert.equal(boundLogicalWorkspaceId(state, "o1", "ws-9"), null);
        assert.equal(state.workspaceBoundIdentities.size, 0);
    });

    it("re-parks one wait on a bound native event after a timeout, without idle retries", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const manager = new FakeManager(1);
        const display = new FakeDisplay(manager, [], null);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            await acceptPlannerBind();
            await acceptCapture();
            assert.equal(__completeNextPlannerCall(new Error("Timeout was reached"), "WaitWorldWake"), true);
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "WaitWorldWake").length, 1);

            display.fire("notify::focus-window");
            await flushMicrotasks();
            const reparked = pendingPlannerBody("WaitWorldWake");
            assert.equal(reparked.gen, "gen-1");
            await acceptCapture();

            const config = gjsFake.dbusCalls.find((call) => call.methodName === "GetCurrentState");
            assert.ok(config?.callback);
            assert.ok(config.timeoutMs > 0);
            config.callback(null, new Error("Timeout was reached"));
            await flushMicrotasks();
            await acceptCapture();
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "WaitWorldWake").length, 2);
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DiscoverWorld").length, 3);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("delivers a member call once immediately and stands down when the transfer reappears", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const manager = new FakeManager(2);
        const win = new FakeWindow(71, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            await acceptPlannerBind();
            const base = replyShell([]);
            const transferReply: Partial<WorldReply> = {
                workspaces: base.workspaces,
                outputs: base.outputs,
                transfers: [{
                    op: "op-held", kind: "window", win: "71", out: "o0", ws: "ws-b",
                    follow: false, held: false, cmdSeq: null, parent: null,
                }],
            };
            await acceptCapture(transferReply);
            const next = pendingPlannerBody("DescribeWorld");
            const report = next.report as { propertyAttempts: Array<Record<string, unknown>> };
            assert.deepEqual(report.propertyAttempts.map(({ op, disposition, pre, post }) => ({ op, disposition, pre, post })), [{
                op: "op-held", disposition: { kind: "called", setter: "accepted" },
                pre: { kind: "native", out: "o0", ws: "w0" },
                post: { kind: "native", out: "o0", ws: "w1" },
            }]);
            assert.deepEqual(win.workspaceCalls, [manager.workspaces[1]]);
            await acceptCapture(transferReply);
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length, 2);
            pendingPlannerBody("WaitWorldWake");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("creates a native workspace from a core desire and reports the receipt", async () => {
        gjsFake.reset();
        gjsFake.mutterBooleans.set("dynamic-workspaces", false);
        __resetMain();
        layoutManager.monitors = [{}];
        const manager = new FakeManager(1);
        const win = new FakeWindow(72, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            const config = gjsFake.dbusCalls.find((call) => call.methodName === "GetCurrentState");
            assert.ok(config?.callback);
            config.callback(null, [0, [[["HDMI-1", "ACME", "Mon", "S1"]]]]);
            await flushMicrotasks();
            await acceptPlannerBind();
            const base = replyShell([]);
            await acceptCapture({
                workspaces: [
                    ...base.workspaces,
                    { id: "ws-c", out: "o-HDMI-1", bind: "", scope: { kind: "output", out: "o-HDMI-1" }, order: 2, mode: "tiled", exist: true, hold: "", trailing: false },
                ],
                outputs: base.outputs,
                nativeCreations: [{ op: "op-c1", ws: "ws-c", out: "o-HDMI-1" }],
            });
            assert.equal(manager.appendedWorkspaces.length, 1);
            // H1: append carries (activate=false, timestamp=42) -
            // the Meta 51 GIR arity, never a bare call.
            assert.deepEqual(manager.appendCalls, [{ via: "append_new_workspace", activate: false, timestamp: 42 }]);
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const next = pendingPlannerBody("DescribeWorld");
            const report = next.report as { creationAttempts?: Array<Record<string, unknown>> };
            const creation = report.creationAttempts?.find((row) => row.op === "op-c1");
            assert.ok(creation !== undefined, JSON.stringify(report.creationAttempts));
            assert.equal(creation.setter, "accepted");
            assert.equal(creation.created, "w1");
            assert.deepEqual(creation.before, ["w0"]);
            assert.deepEqual(creation.after, ["w0", "w1"]);
            pendingPlannerBody("WaitWorldWake");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("retires an unoccupied exist:false workspace through the production path", async () => {
        gjsFake.reset();
        gjsFake.mutterBooleans.set("dynamic-workspaces", false);
        __resetMain();
        layoutManager.monitors = [{}];
        const manager = new FakeManager(2);
        const retiring = manager.workspaces[1] as WorkspaceLike;
        const win = new FakeWindow(73, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            const config = gjsFake.dbusCalls.find((call) => call.methodName === "GetCurrentState");
            assert.ok(config?.callback);
            config.callback(null, [0, [[["HDMI-1", "ACME", "Mon", "S1"]]]]);
            await flushMicrotasks();
            await acceptPlannerBind();
            const base = replyShell([]);
            await acceptCapture({
                workspaces: [
                    base.workspaces[0] as WorldReply["workspaces"][number],
                    { id: "ws-b", out: "o0", bind: "w1", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: false, hold: "", trailing: false },
                ],
                outputs: base.outputs,
            });
            assert.deepEqual(manager.removedWorkspaces, [retiring]);
            // H1: removal carries (workspace, timestamp=42).
            assert.deepEqual(manager.removeCalls, [{ workspace: retiring, timestamp: 42 }]);
            pendingPlannerBody("WaitWorldWake");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("serializes bind across boot and owner appearance, drains one queued generation, re-arms on next event", async () => {
        gjsFake.reset();
        __resetMain();
        gjsFake.wayland = true;
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(70, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            await flushMicrotasks();
            // Boot binder: exactly one planner call in flight.
            assert.equal(gjsFake.plannerCalls.length, 1);
            assert.equal(gjsFake.maxPlannerInFlight, 1);
            // Owner re-appears (generation change) and native events
            // fire mid-flight: queued behind the flight, never parallel.
            __appearPlanner(":1.43");
            display.fire("window-created", display as never, win as never);
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, 1);
            await drainPlannerCalls();
            assert.equal(gjsFake.maxPlannerInFlight, 1);
            // The first flight went stale on generation; the queued
            // drain ran exactly one more bounded sequence (3 attempts
            // max, plus the stale flight's single send).
            assert.equal(gjsFake.plannerCalls.length > 3, true);
            assert.equal(gjsFake.plannerCalls.length <= 6, true);
            // After exhaustion the next native event re-arms one
            // bounded sequence: exactly one new call in flight.
            const before = gjsFake.plannerCalls.length;
            display.fire("window-created", display as never, win as never);
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, before + 1);
            await drainPlannerCalls();
            assert.equal(gjsFake.maxPlannerInFlight, 1);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("M1: unreadable mutter gates refuse enable and connect nothing", () => {
        gjsFake.reset();
        __resetMain();
        gjsFake.mutterBooleansThrow = true;
        gjsFake.wayland = true;
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(80, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        try {
            const ext = new OmnitilerExtension();
            ext.enable();
            assert.equal(display.handlers.size, 0);
            assert.equal(win.handlerTotal(), 0);
            assert.equal(gjsFake.plannerCalls.length, 0);
            assert.equal(gjsFake.dbusCalls.length, 0);
            ext.disable();
        } finally {
            cleanGlobal(scope);
        }
    });

    it("unreadable Mutter gates withhold native-event rebind until the gates recover", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(81, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            const callsBefore = gjsFake.plannerCalls.length;
            gjsFake.mutterBooleansThrow = true;
            __fireMutterChanged("changed::dynamic-workspaces");
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsBefore);

            gjsFake.mutterBooleansThrow = false;
            gjsFake.mutterBooleans.set("dynamic-workspaces", false);
            __fireMutterChanged("changed::dynamic-workspaces");
            await flushMicrotasks();
            const { capabilities } = pendingPlannerBody("DiscoverWorld");
            assert.ok(capabilities && typeof capabilities === "object" && "nativeDynamicRoster" in capabilities);
            assert.equal(capabilities.nativeDynamicRoster, false);
            await acceptPlannerBind();
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("M3: a throwing roster read vetoes workspace creation", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(82, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootToCreation(ext);
            manager.throwOnGetWorkspaces = true;
            try {
                await acceptCapture(creationReply());
            } finally {
                manager.throwOnGetWorkspaces = false;
            }
            assert.deepEqual(manager.appendCalls, []);
            assert.equal(manager.appendedWorkspaces.length, 0);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("L1: a refused creation receipt rides the immediate next capture", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(83, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            manager.throwOnAppend = true;
            await bootToCreation(ext);
            await acceptCapture(creationReply());
            assert.deepEqual(manager.appendCalls, [{ via: "append_new_workspace", activate: false, timestamp: 42 }]);
            // No synthetic native event fired: the followup capture
            // exists immediately and carries the refused receipt.
            const next = pendingPlannerBody("DescribeWorld");
            const report = next.report as { creationAttempts?: Array<Record<string, unknown>> };
            const creation = report.creationAttempts?.find((row) => row.op === "op-c1");
            assert.ok(creation !== undefined, JSON.stringify(report.creationAttempts));
            assert.equal(creation.created, null);
            assert.notEqual(creation.setter, "accepted");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });
});
