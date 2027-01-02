// Extension enable/disable sequencing (lifecycle subset) through
// the Node GJS shims: enable/disable wiring, broker-backed
// toggle/pager routing, workspace binding proofs, and production
// workspace creation/removal. Split from shell-bridge.test.ts; see
// tests/support for the shared fakes and harness.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";

import Meta from "gi://Meta";
import type { WindowLike, WorkspaceLike } from "gi://Meta";
import OmnitilerExtension from "../src/extension";
import { boundLogicalWorkspaceId, isProvedStaticSecondaryRow, publishWorkspaceBindings, workspaceBindingKey, type StaticSecondaryProof } from "../src/workspace-bindings";
import { proofRefusalReason } from "../src/capture-loop";
import type { ObserveSnapshot } from "../src/observe";
import type { WorldFrameAttempt, WorldReply } from "../../ts/world-client/src/index";
import { gjsFake } from "./gjs/state";
import { __appearPlanner, __completeNextPlannerCall, __fireCapturePause, __fireMutterChanged, __firePrepareForSleep, __setLogindOwner, __vanishPlanner } from "./gjs/Gio";
import { __flushGlue } from "./gjs/GLib";
import { __pressWmAction, __resetMain, __setPagerSurfacePresent, __setSessionLocked, layoutManager, panel, __fireSessionUpdated, __installShellPanelSessionHandler, __sessionHandlerCount, __setActivitiesContainer, __setSessionPanel } from "./gjs/main";
import { DrawingArea, Widget } from "./gjs/St";
import { GnomePagerStrip } from "../src/pager-strip";
import { GnomePresentationAdapter, type PresentationAdapterPort } from "../src/presentation";
import { FALLBACK_APPEARANCE } from "../src/appearance";
import { silentLogger } from "../src/log";
import { MAX_BIND_ATTEMPTS, type RuntimeState } from "../src/runtime-state";
import { BrokerEvalTransport, FakeDisplay, FakeManager, FakeWindow, FakeWindowGroup, FakeWorkspace, replyShell } from "./support/shell-fakes";
import { acceptBaselineSettings, acceptCapture, acceptPlannerBind, bindShortcutLane, bootParked, bootToCreation, cleanGlobal, completeDisplayConfig, creationReply, drainPlannerCalls, drainPlannerToBroker, failDisplayConfig, fakeSettings, fireMonitorsChanged, fireTrustedShellOwner, flushMicrotasks, installFakeGlobal, lastCaptureReply, pendingPlannerBody, pressToggleWorkspaceTiling, setMonitorConnectorIndex, shortcutSettings, workspaceRows, type BrokerReplyRecord } from "./support/shell-harness";

// GN5 armed boot-to-suspend shared by the resume-refusal and
// proof-seal fallback cases below: ready gen1 under the real
// broker, locked disable, suspend acked, extension disabled.
// Each case applies its causal mutation while locked, then
// re-enables and asserts the genuine broker outcome (never a
// stubbed core verdict).
interface Gn5SuspendedBoot {
    readonly ext: OmnitilerExtension;
    readonly display: FakeDisplay;
    readonly manager: FakeManager;
    readonly winA: FakeWindow;
    readonly winB: FakeWindow;
    readonly transport: BrokerEvalTransport;
    readonly replies: BrokerReplyRecord[];
    readonly gen1: string;
    readonly scope: Record<string, unknown>;
}

async function gn5BootSuspended(pinWinA = false): Promise<Gn5SuspendedBoot> {
    gjsFake.reset();
    __resetMain();
    layoutManager.monitors = [{}];
    gjsFake.settings = shortcutSettings();
    const manager = new FakeManager(2);
    const winA = new FakeWindow(211, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
    if (pinWinA) {
        // Pinned beside an ordinary anchor on the same workspace:
        // a pin proves id/output/pin only and never anchors, so
        // winB shares winA's workspace to anchor it independently.
        winA.onAllWorkspaces = true;
    }
    const winB = new FakeWindow(212, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[pinWinA ? 0 : 1] as WorkspaceLike);
    const display = new FakeDisplay(manager, [winA, winB], winA);
    const scope = installFakeGlobal(display, manager);
    // Window group with both window actors, so the overlay renderer
    // can pin and prove the border above the focused subject
    // (without it every visible border refuses stacking-failed).
    const group = new FakeWindowGroup();
    group.insert_child_above(winA.get_compositor_private(), null);
    group.insert_child_above(winB.get_compositor_private(), null);
    scope.window_group = group;
    const ext = new OmnitilerExtension();
    const transport = BrokerEvalTransport.start({ gnome: true });
    const replies: BrokerReplyRecord[] = [];
    __appearPlanner(":1.42");
    ext.enable();
    completeDisplayConfig();
    await drainPlannerToBroker(transport, replies);
    const firstReply = lastCaptureReply(replies);
    assert.equal(firstReply["ready"], true, `boot capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
    const gen1 = firstReply["gen"] as string;
    __setSessionLocked(true);
    ext.disable();
    await drainPlannerToBroker(transport, replies);
    const ack = replies.find((record) => record.reply["type"] === "lifecycle-reply");
    assert.ok(ack !== undefined && ack.reply["gen"] === gen1, "suspend hint not acked");
    return { ext, display, manager, winA, winB, transport, replies, gen1, scope };
}

async function gn5Reenable(boot: Gn5SuspendedBoot): Promise<{
    readonly segment: BrokerReplyRecord[];
    readonly calls: Array<{ readonly method: string; readonly body: string; readonly completed: boolean }>;
}> {
    const segmentStart = boot.replies.length;
    const callsBeforeResume = gjsFake.plannerCalls.length;
    __setSessionLocked(false);
    boot.ext.enable();
    completeDisplayConfig();
    await drainPlannerToBroker(boot.transport, boot.replies);
    return {
        segment: boot.replies.slice(segmentStart),
        calls: gjsFake.plannerCalls.slice(callsBeforeResume),
    };
}

function gn5HandshakeReply(segment: readonly BrokerReplyRecord[]): Record<string, unknown> {
    const reply = segment.find((record) => record.reply["type"] === "handshake-reply")?.reply;
    assert.ok(reply !== undefined, `no handshake reply: ${JSON.stringify(segment).slice(0, 600)}`);
    return reply;
}

async function gn5Cleanup(boot: Gn5SuspendedBoot): Promise<void> {
    boot.ext.disable();
    cleanGlobal(boot.scope);
    await boot.transport.close();
}

function lifecycleActivities(visible = true): Widget {
    const container = new Widget();
    container.visible = visible;
    __setActivitiesContainer(container);
    return container;
}

function lifecycleStripButton(): { container: { visible: boolean } } {
    const button = panel.statusArea["omnitiler-pager-strip"] as { container: { visible: boolean } } | undefined;
    assert.ok(button !== undefined, "strip panel entry present");
    return button;
}

// Forward a re-enable's bind legs to the real broker until the
// resume proof capture is sent, then hold that flight: the
// pending DescribeWorld planner call stays uncompleted, which
// is the genuine seam at which a sleep/hotplug fence can land
// while the proof is in flight.
async function gn5HoldProofFlight(boot: Gn5SuspendedBoot): Promise<{
    readonly grant: Record<string, unknown>;
    readonly state: RuntimeState;
}> {
    __setSessionLocked(false);
    boot.ext.enable();
    completeDisplayConfig();
    for (let round = 0; round < 16; round += 1) {
        await flushMicrotasks();
        const call = gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method !== "WaitWorldWake");
        assert.ok(call !== undefined, "no pending planner call before the proof");
        if (call.method === "DescribeWorld") {
            break;
        }
        const replyText = await boot.transport.call(call.method, call.body);
        boot.replies.push({ method: call.method, reply: JSON.parse(replyText) as Record<string, unknown> });
        assert.equal(__completeNextPlannerCall(replyText, call.method), true);
    }
    const proofCall = gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method === "DescribeWorld");
    assert.ok(proofCall !== undefined, "resume proof was never sent");
    const grant = boot.replies.find((record) => record.reply["type"] === "resume-reply")?.reply;
    assert.ok(grant !== undefined, JSON.stringify(boot.replies).slice(0, 600));
    const state = (boot.ext as unknown as { _state: RuntimeState })._state;
    assert.equal(state.client?.awaitingProof, true, "client is not awaiting the held proof");
    assert.deepEqual(state.resumeRoster, ["w0", "w1"], "resume roster latch was not seeded by the grant");
    return { grant, state };
}

function gn5CallIndex(
    calls: ReadonlyArray<{ readonly method: string; readonly body: string }>,
    type: string,
): number {
    return calls.findIndex((call) => {
        if (call.method !== "DiscoverWorld") {
            return false;
        }
        return (JSON.parse(call.body) as Record<string, unknown>)["type"] === type;
    });
}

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
            assert.deepEqual([...gjsFake.interfaceSettingsSignals.values()], ["changed::accent-color"]);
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
            assert.equal(gjsFake.interfaceSettingsSignals.size, 0);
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
        // Real Shell always reports a pointer; the implicit arm's
        // active output resolves from it when no latch is retained.
        scope.get_pointer = (): [number, number] => [100, 100];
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
            // Focused path: the focused window lives on w1, but
            // the press names neither leg regardless of focus -
            // the real broker/core resolves the active output's
            // shown workspace (w0, the native-active workspace,
            // pointer on the primary) and flips that one.
            bindShortcutLane();
            await flushMicrotasks();
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), true);
            const focused = await pressToggleWorkspaceTiling();
            assert.deepEqual(focused, { op: "toggle-workspace-tiling" });
            await drainPlannerToBroker(transport, replies);
            const afterFocused = lastCaptureReply(replies);
            const inlineFocused = afterFocused["inlineResults"] as Array<Record<string, unknown>>;
            assert.equal(inlineFocused?.[0]?.["outcome"], "ready", JSON.stringify(inlineFocused));
            assert.equal(workspaceRows(afterFocused).find((row) => row.id === rowW0.id)?.mode, "floating");
            assert.equal(workspaceRows(afterFocused).find((row) => row.id === rowW1.id)?.mode, "tiled");
            // Empty path: no focused window, the same implicit
            // arm flips the active workspace back.
            display.focus = null;
            const empty = await pressToggleWorkspaceTiling();
            assert.deepEqual(empty, { op: "toggle-workspace-tiling" });
            await drainPlannerToBroker(transport, replies);
            const afterEmpty = lastCaptureReply(replies);
            const inlineEmpty = afterEmpty["inlineResults"] as Array<Record<string, unknown>>;
            assert.equal(inlineEmpty?.[0]?.["outcome"], "ready", JSON.stringify(inlineEmpty));
            assert.equal(workspaceRows(afterEmpty).find((row) => row.id === rowW0.id)?.mode, "tiled");
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("toggle-workspace-tiling on a fresh launch with no focus and no pointer movement flips the active workspace", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const win = new FakeWindow(85, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        // No focused window from the first capture: no focus latch
        // can seed the core's active output.
        const display = new FakeDisplay(manager, [win], null);
        const scope = installFakeGlobal(display, manager);
        // Static pointer, never moved and never invalidated: the
        // only seed is the production capture-time sample of
        // global.get_pointer().
        scope.get_pointer = (): [number, number] => [100, 100];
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
            assert.equal(rowW1.mode, "tiled");
            assert.equal(rowW0.mode, "tiled");
            bindShortcutLane();
            await flushMicrotasks();
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), true);
            const pressed = await pressToggleWorkspaceTiling();
            assert.deepEqual(pressed, { op: "toggle-workspace-tiling" });
            await drainPlannerToBroker(transport, replies);
            const afterPress = lastCaptureReply(replies);
            const inline = afterPress["inlineResults"] as Array<Record<string, unknown>>;
            assert.equal(inline?.[0]?.["outcome"], "ready", JSON.stringify(inline));
            assert.equal(workspaceRows(afterPress).find((row) => row.id === rowW0.id)?.mode, "floating");
            assert.equal(workspaceRows(afterPress).find((row) => row.id === rowW1.id)?.mode, "tiled");
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("proves static-secondary directional follow through the real broker after an asynchronous landing", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}, {}];
        gjsFake.settings = shortcutSettings();
        gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
        gjsFake.mutterBooleans.set("dynamic-workspaces", false);
        const manager = new FakeManager(2);
        const first = manager.workspaces[0] as FakeWorkspace;
        manager.get_active_workspace = () => first;
        manager.get_active_workspace_index = () => 0;
        first.workAreas.set(1, { x: 1920, y: 0, width: 1280, height: 984 });
        const mover = new FakeWindow(301, "App", { x: 0, y: 0, width: 200, height: 200 }, first);
        mover.move_to_monitor = (monitor): void => { mover.monitorCalls.push(monitor); };
        // Keep the secondary's singleton native home readable before and after landing.
        const seedB = new FakeWindow(302, "App", { x: 1930, y: 50, width: 200, height: 200 }, first);
        seedB.monitor = 1;
        const display = new FakeDisplay(manager, [mover, seedB], mover);
        display.monitorGeometries = [
            { x: 0, y: 0, width: 1920, height: 1080 },
            { x: 1920, y: 0, width: 1280, height: 1024 },
        ];
        const scope = installFakeGlobal(display, manager);
        setMonitorConnectorIndex("HDMI-1", 0);
        setMonitorConnectorIndex("DP-1", 1);
        const connectors: Array<[string, string, string, string]> = [
            ["HDMI-1", "ACME", "Mon", "S1"],
            ["DP-1", "ACME", "MonTwo", "S2"],
        ];
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        const captures = (): Partial<WorldReply>[] => replies
            .filter(({ method }) => method === "DescribeWorld")
            .map(({ reply }) => reply);
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig(connectors);
            await drainPlannerToBroker(transport, replies);
            const boot = lastCaptureReply(replies);
            assert.equal(boot["ready"], true);
            assert.ok(workspaceRows(boot).some((row) => row.out === "o-DP-1" && row.bind !== ""));
            bindShortcutLane();
            await flushMicrotasks();
            assert.equal(__pressWmAction("send-output-right"), true);
            __flushGlue();
            await drainPlannerToBroker(transport, replies);

            const sendFocus = captures().map((reply) => reply.focusRequest).find((focus) => focus?.kind === "window" && focus.target === "301");
            assert.ok(sendFocus?.afterShown, "send did not issue frozen focus");
            const op = sendFocus.afterShown.op;
            assert.ok(
                captures().some((reply) => reply.transfers?.some((transfer) =>
                    transfer.op === op && transfer.kind === "window" && transfer.held)),
                "member attempt didn't hold before the monitor landing",
            );
            assert.ok(!captures().some((reply) => reply.switchSettled?.some((event) => event.op === op)));

            mover.monitor = 1;
            display.fire("notify::focus-window");
            await drainPlannerToBroker(transport, replies);

            const settled = captures().flatMap((reply) => reply.switchSettled ?? []).find((event) => event.op === op);
            assert.equal(settled?.outcome, "complete");
            assert.equal(settled?.focus, "proven");

            const sendFeedback = gjsFake.plannerCalls
                .filter(({ method, completed }) => method === "DescribeWorld" && completed)
                .flatMap(({ body }) => JSON.parse(body).report.focusFeedback ?? [])
                .find((row) => row.id === sendFocus.id);
            assert.ok(sendFeedback, "no focus feedback for the frozen request reached the broker");
            assert.deepEqual(sendFeedback.disposition, { kind: "not-called", reason: "focus-no-reason" });
            assert.equal(sendFeedback.foregroundProven, true);
            assert.deepEqual(sendFeedback.arrival.map((row: { win: string }) => row.win).sort(), ["301", "302"]);
            assert.deepEqual(mover.monitorCalls, [1]);
            assert.equal(mover.activated, false, "an already-focused window was redundantly activated");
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
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), true);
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
            assert.deepEqual(afterReady, { op: "toggle-workspace-tiling" });
            await drainPlannerToBroker(transport, replies);
            // Unbound native focus: the focused window's new
            // workspace is not broker-bound yet, but the press
            // names neither leg, so it still rides the implicit
            // arm instead of failing on target selection.
            const ws2 = new FakeWorkspace(2);
            ws2.manager = manager;
            manager.workspaces.push(ws2);
            win.workspace = ws2;
            assert.deepEqual(await pressToggleWorkspaceTiling(), { op: "toggle-workspace-tiling" });
            display.fire("notify::focus-window");
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            const withW2 = workspaceRows(lastCaptureReply(replies)).find((row) => row.bind === "w2");
            assert.ok(withW2 !== undefined, "new native workspace never bound by broker");
            const bound = await pressToggleWorkspaceTiling();
            assert.deepEqual(bound, { op: "toggle-workspace-tiling" });
            await drainPlannerToBroker(transport, replies);
            // Broker-only pause: the lease gates shortcut capture,
            // not world authority. Losing it unbinds, but the last
            // accepted readiness is retained, and unpause schedules
            // no capture - so the very next press, with no focus or
            // other desktop event in between, must ride the
            // implicit arm and be accepted by the broker.
            __fireCapturePause(true);
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), false);
            bindShortcutLane();
            await flushMicrotasks();
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), true);
            const afterUnpause = await pressToggleWorkspaceTiling();
            assert.deepEqual(afterUnpause, { op: "toggle-workspace-tiling" });
            await drainPlannerToBroker(transport, replies);
            const afterUnpauseReply = lastCaptureReply(replies);
            const inlineAfterUnpause = afterUnpauseReply["inlineResults"] as Array<Record<string, unknown>>;
            assert.equal(inlineAfterUnpause?.[0]?.["outcome"], "ready", JSON.stringify(inlineAfterUnpause));
            // Generation protection: planner loss pauses the lane
            // and a rebind alone publishes nothing until its first
            // accepted capture lands.
            __vanishPlanner();
            await flushMicrotasks();
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), false);
            __appearPlanner(":1.99");
            await flushMicrotasks();
            bindShortcutLane();
            await flushMicrotasks();
            // The new generation is unaccepted until its rebind
            // lands, so the binder stays paused even though the
            // lease proof arrived: no live chord, no press.
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), false);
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

    it("app-menu toggle rides while the capture lease pauses shortcuts", async () => {
        gjsFake.reset();
        __resetMain();
        __setPagerSurfacePresent(true);
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const win = new FakeWindow(90, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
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
            assert.equal(lastCaptureReply(replies)["ready"], true, `boot capture not ready: ${JSON.stringify(lastCaptureReply(replies)).slice(0, 400)}`);
            bindShortcutLane();
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            // Broker pause unbinds every shortcut, but the lease
            // gates shortcut capture only: the app-menu toggle on
            // the mounted panel surface must still ride.
            __fireCapturePause(true);
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), false);
            type MenuItemLike = { label?: { text: string }; __fireActivate?: () => void };
            const entry = panel.statusArea["omnitiler-pager"] as unknown as {
                menu: { items: MenuItemLike[]; open(): void };
            } | undefined;
            assert.ok(entry !== undefined, "pager panel entry present");
            // Open so the retained reply renders for inspection.
            entry.menu.open();
            const item = entry.menu.items.find((candidate) => candidate.label?.text === "Tile current workspace");
            assert.ok(item !== undefined, `current-workspace menu row missing: ${JSON.stringify(entry.menu.items.map((i) => i.label?.text))}`);
            item.__fireActivate?.();
            __flushGlue();
            await drainPlannerToBroker(transport, replies);
            const sent: Array<Record<string, unknown>> = [];
            for (const call of gjsFake.plannerCalls) {
                if (call.method !== "DescribeWorld" || !call.completed) continue;
                const body = JSON.parse(call.body) as { inlineCommands?: Array<Record<string, unknown>> };
                for (const cmd of body.inlineCommands ?? []) sent.push(cmd);
            }
            assert.ok(
                sent.some((cmd) => cmd.op === "toggle-workspace-tiling"),
                `menu toggle never reached the broker while paused: ${JSON.stringify(sent)}`,
            );
            const reply = lastCaptureReply(replies);
            const inlineResults = reply["inlineResults"] as Array<Record<string, unknown>> | undefined;
            assert.equal(inlineResults?.[0]?.["outcome"], "ready", JSON.stringify(inlineResults));
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("rapid burst processes CurrentFocus across an own focus advance", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const winA = new FakeWindow(91, "App", { x: 100, y: 100, width: 80, height: 60 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(92, "Other", { x: 300, y: 100, width: 80, height: 60 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        // Model Mutter landing the activation synchronously: the
        // own focus write moves the foreground and delivers the
        // transition inside the apply dispatch.
        winB.activate = (): void => {
            display.focus = winB;
            display.fire("notify::focus-window");
        };
        winA.activate = (): void => {
            display.focus = winA;
            display.fire("notify::focus-window");
        };
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            assert.equal(lastCaptureReply(replies)["ready"], true, `boot capture not ready: ${JSON.stringify(lastCaptureReply(replies)).slice(0, 400)}`);
            bindShortcutLane();
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            assert.equal(__pressWmAction("focus-right"), true);
            __flushGlue();
            await flushMicrotasks();
            // Second press lands while the first capture is in
            // flight, still stamped on A. The first reply's own
            // focus advance to B must not strand it: the continued
            // cut reproves against the verified advance and rides
            // execution-time CurrentFocus in the next capture,
            // executing leftward from B back to A.
            assert.equal(__pressWmAction("focus-left"), true);
            await drainPlannerToBroker(transport, replies);
            const batches: Array<Array<Record<string, unknown>>> = [];
            for (const call of gjsFake.plannerCalls) {
                if (call.method !== "DescribeWorld" || !call.completed) continue;
                const body = JSON.parse(call.body) as { inlineCommands?: Array<Record<string, unknown>> };
                if (body.inlineCommands !== undefined && body.inlineCommands.length > 0) {
                    batches.push(body.inlineCommands);
                }
            }
            assert.equal(batches.length, 2, `expected one cut per capture: ${JSON.stringify(batches)}`);
            for (const batch of batches) {
                assert.equal(batch.length, 1);
                assert.equal(batch[0]?.op, "focus-directional");
                assert.deepEqual(batch[0]?.win, { currentFocus: true });
            }
            assert.equal(batches[1]?.[0]?.["direction"], "left", `continued cut must execute from the advanced window: ${JSON.stringify(batches)}`);
            for (const reply of replies) {
                const results = reply.reply["inlineResults"] as Array<Record<string, unknown>> | undefined;
                if (results !== undefined) {
                    assert.equal(results[0]?.["outcome"], "ready", JSON.stringify(results));
                }
            }
            assert.equal(display.focus, winA);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });
    it("landed own notify without proved read-back licences no continuation", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const winA = new FakeWindow(91, "App", { x: 100, y: 100, width: 80, height: 60 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(92, "Other", { x: 300, y: 100, width: 80, height: 60 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        // The activation really lands on B and delivers the
        // transition synchronously, but the very next foreground
        // read (the apply read-back) still sees A exactly once:
        // feedback is unproved, so no advance may be licensed
        // even though the notify landed on the armed expectation.
        // Later reads see B again, so a wrongly licensed advance
        // would let the A-stamped second press ride onto B.
        winB.activate = (): void => {
            display.focus = winB;
            display.fire("notify::focus-window");
            let staleReads = 1;
            display.get_focus_window = (): FakeWindow => {
                if (staleReads > 0) {
                    staleReads -= 1;
                    return winA;
                }
                return winB;
            };
        };
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            assert.equal(lastCaptureReply(replies)["ready"], true, `boot capture not ready: ${JSON.stringify(lastCaptureReply(replies)).slice(0, 400)}`);
            bindShortcutLane();
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            assert.equal(__pressWmAction("focus-right"), true);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(__pressWmAction("focus-left"), true);
            await drainPlannerToBroker(transport, replies);
            const batches: Array<Array<Record<string, unknown>>> = [];
            for (const call of gjsFake.plannerCalls) {
                if (call.method !== "DescribeWorld" || !call.completed) continue;
                const body = JSON.parse(call.body) as { inlineCommands?: Array<Record<string, unknown>> };
                if (body.inlineCommands !== undefined && body.inlineCommands.length > 0) {
                    batches.push(body.inlineCommands);
                }
            }
            assert.equal(batches.length, 1, `unproved advance must not license the stamped press: ${JSON.stringify(batches)}`);
            assert.equal(batches[0]?.[0]?.["direction"], "right");
            for (const reply of replies) {
                const results = reply.reply["inlineResults"] as Array<Record<string, unknown>> | undefined;
                if (results !== undefined) {
                    assert.equal(results[0]?.["outcome"], "ready", JSON.stringify(results));
                }
            }
            assert.equal(display.focus, winB);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("automatic-admission focus licences no continuation for a queued press", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const winA = new FakeWindow(91, "App", { x: 100, y: 100, width: 80, height: 60 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(92, "Other", { x: 300, y: 100, width: 80, height: 60 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const winC = new FakeWindow(93, "New", { x: 500, y: 100, width: 80, height: 60 }, manager.workspaces[0] as WorkspaceLike);
        winC.activate = (): void => {
            display.focus = winC;
            display.fire("notify::focus-window");
        };
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            assert.equal(lastCaptureReply(replies)["ready"], true, `boot capture not ready: ${JSON.stringify(lastCaptureReply(replies)).slice(0, 400)}`);
            bindShortcutLane();
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            // A newcomer is born while A holds focus: the covering
            // capture carries an automatic-admission focus request
            // to it, applied through the activate hook above.
            display.windows.push(winC);
            display.fire("window-created", display as never, winC as never);
            await flushMicrotasks();
            // Press lands during that flight, still stamped on A.
            // The admission advance A->C is not our dispatched
            // command's own move, so it must not licence this
            // press: selection drops it as foreground-changed
            // instead of executing it from C.
            assert.equal(__pressWmAction("focus-left"), true);
            await drainPlannerToBroker(transport, replies);
            const admission = replies
                .map((record) => record.reply["focusRequest"] as Record<string, unknown> | null | undefined)
                .find((request) => request?.["cause"] === "automatic-admission");
            assert.deepEqual(
                { cause: admission?.["cause"], target: admission?.["target"] },
                { cause: "automatic-admission", target: "93" },
                "harness route never produced the admission focus request",
            );
            const batches: Array<Array<Record<string, unknown>>> = [];
            for (const call of gjsFake.plannerCalls) {
                if (call.method !== "DescribeWorld" || !call.completed) continue;
                const body = JSON.parse(call.body) as { inlineCommands?: Array<Record<string, unknown>> };
                if (body.inlineCommands !== undefined && body.inlineCommands.length > 0) {
                    batches.push(body.inlineCommands);
                }
            }
            assert.equal(batches.length, 0, `admission advance must not license the stamped press: ${JSON.stringify(batches)}`);
            assert.equal(display.focus, winC);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("workspace select landing refuses an implicit move pressed mid-flight (characterization: current behaviour, shared with KDE)", async () => {
        gjsFake.reset();
        __resetMain();
        __setPagerSurfacePresent(true);
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const winA = new FakeWindow(91, "App", { x: 100, y: 100, width: 80, height: 60 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(92, "Other", { x: 300, y: 100, width: 80, height: 60 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        // Model Mutter's own landing synchronously inside the
        // apply dispatch (meta_workspace_activate_with_focus,
        // 48.0/51.1): the active workspace flips and
        // "active-workspace-changed" fires first (calc-showing
        // queued behind it), then focus lands on the target
        // workspace's window and "notify::focus-window" fires.
        // Idempotent: the focus spend and the view dispatch
        // model the one landing, never two transitions.
        const landOnB = (): void => {
            if (manager.activeIndex !== 1) {
                manager.modelActivate(1);
            }
            if (display.focus !== winB) {
                display.focus = winB;
                display.fire("notify::focus-window");
            }
        };
        (manager.workspaces[1] as FakeWorkspace).activate = landOnB;
        winB.activate = landOnB;
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start();
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            assert.equal(lastCaptureReply(replies)["ready"], true, `boot capture not ready: ${JSON.stringify(lastCaptureReply(replies)).slice(0, 400)}`);
            const gen1 = lastCaptureReply(replies)["gen"] as string;
            bindShortcutLane();
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);

            type MenuItemLike = {
                label?: { text: string };
                params?: Record<string, unknown>;
                __fireActivate?: () => void;
            };
            const entry = panel.statusArea["omnitiler-pager"] as unknown as {
                menu: { items: MenuItemLike[]; open(): void };
            } | undefined;
            assert.ok(entry !== undefined, "pager panel entry present");
            entry.menu.open();
            const replyNow = lastCaptureReply(replies);
            const presentation = replyNow["presentation"] as {
                pager: Array<{ out: string; workspaces: Array<{ id: string; ordinal: number; label: string; current: boolean; trailing?: boolean }> }>;
            };
            const rowsNow = workspaceRows(replyNow);
            let target: { out: string; id: string; label: string } | null = null;
            for (const outRow of presentation.pager) {
                for (const wsRow of outRow.workspaces) {
                    if (!wsRow.current && rowsNow.some((row) => row.id === wsRow.id && row.bind !== "")) {
                        target = {
                            out: outRow.out,
                            id: wsRow.id,
                            label: wsRow.trailing === true ? `Workspace ${wsRow.ordinal} (spare)` : `Workspace ${wsRow.ordinal}`,
                        };
                    }
                }
            }
            assert.ok(target !== null, `no bound non-current workspace row: ${JSON.stringify(replyNow["presentation"])}`);
            const item = entry.menu.items.find((candidate) => candidate.label?.text === target.label);
            assert.ok(item !== undefined, `pager row ${target.label} not mounted`);
            assert.equal(item.params?.["reactive"], true);
            const callsBeforeSelect = gjsFake.plannerCalls.length;
            item.__fireActivate?.();
            __flushGlue();
            await flushMicrotasks();
            const selectCall = gjsFake.plannerCalls.find((candidate) => !candidate.completed && candidate.method === "DescribeWorld");
            assert.ok(selectCall !== undefined, "pager activation queued no capture");
            const selectBody = JSON.parse(selectCall.body) as Record<string, unknown>;
            const selectInline = selectBody["inlineCommands"] as Array<Record<string, unknown>> | undefined;
            assert.equal(selectInline?.length, 1, JSON.stringify(selectInline));
            assert.equal(selectInline?.[0]?.["op"], "select-workspace");
            assert.equal(selectInline?.[0]?.["out"], target.out);
            assert.equal(selectInline?.[0]?.["ws"], target.id);
            // The implicit move presses while the select capture
            // is in flight, still stamped on A before any landing.
            assert.equal(__pressWmAction("move-right"), true);
            await flushMicrotasks();
            // Complete only the select flight to the real broker;
            // its reply applies (and lands) inside this step.
            const replyText = await transport.call(selectCall.method, selectCall.body);
            const parsed = JSON.parse(replyText) as Record<string, unknown>;
            replies.push({ method: selectCall.method, reply: parsed });
            assert.equal(__completeNextPlannerCall(replyText, selectCall.method), true);
            await flushMicrotasks();
            await flushMicrotasks();
            const selectResults = parsed["inlineResults"] as Array<Record<string, unknown>> | undefined;
            assert.equal(selectResults?.[0]?.["outcome"], "ready", JSON.stringify(selectResults));
            const selectOutputs = parsed["outputs"] as Array<{ out: string; view: string }>;
            assert.equal(selectOutputs.find((row) => row.out === target.out)?.view, target.id, JSON.stringify(selectOutputs));
            // The select reply carries both halves of the
            // landing: a view transfer to the target and an
            // explicit-command focus request (with its
            // afterShown selection) for the target window.
            const selectTransfers = parsed["transfers"] as Array<Record<string, unknown>>;
            assert.equal(selectTransfers.length, 1, JSON.stringify(selectTransfers));
            assert.equal(selectTransfers[0]?.["kind"], "view");
            assert.equal(selectTransfers[0]?.["ws"], target.id);
            const selectFocus = parsed["focusRequest"] as Record<string, unknown> | null;
            assert.deepEqual(
                { cause: selectFocus?.["cause"], target: selectFocus?.["target"] },
                { cause: "explicit-command", target: "92" },
                `select reply focus request: ${JSON.stringify(selectFocus)}`,
            );
            // Mutter's own landing happened inside the apply
            // dispatch: the workspace flipped and focus moved
            // to the target window synchronously.
            assert.equal(manager.activeIndex, 1);
            assert.equal(display.focus, winB);
            // Deferred view: calc-showing is queued behind the
            // activation signal, so no follow-up capture may
            // observe (or send the queued move) until the
            // modelled show pass releases the settle gate.
            assert.equal(
                gjsFake.plannerCalls.some((candidate) => !candidate.completed && candidate.method === "DescribeWorld"),
                false,
                "follow-up capture bypassed the deferred-show gate",
            );
            display.modelShowPass();
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            // Characterization of current behaviour, not a
            // desired-policy claim: the landing preserves the
            // press epoch (the focus notify lands exactly on
            // the armed explicit-command expectation for winB),
            // but the focus spend deferred behind its
            // afterShown selection, so no read-back-proved
            // feedback pins an own advance A->B for this
            // dispatch. The mid-flight move (stamped on A)
            // therefore fails its fresh reprove on focus
            // identity alone and is refused as
            // foreground-changed, never sent. The select
            // itself executed ready on the same generation.
            const batches: Array<Array<Record<string, unknown>>> = [];
            for (const call of gjsFake.plannerCalls.slice(callsBeforeSelect)) {
                if (call.method !== "DescribeWorld" || !call.completed) continue;
                const body = JSON.parse(call.body) as { inlineCommands?: Array<Record<string, unknown>> };
                if (body.inlineCommands !== undefined && body.inlineCommands.length > 0) {
                    batches.push(body.inlineCommands);
                }
            }
            assert.equal(batches.length, 1, `mid-flight implicit move must never send: ${JSON.stringify(batches)}`);
            assert.equal(batches[0]?.[0]?.["op"], "select-workspace");
            const after = lastCaptureReply(replies);
            assert.equal(after["gen"], gen1, "the refused press must not rebind the generation");
            const outputs = after["outputs"] as Array<{ out: string; view: string }>;
            assert.equal(outputs.find((row) => row.out === target.out)?.view, target.id, JSON.stringify(outputs));
            assert.equal(manager.activeIndex, 1);
            assert.equal(display.focus, winB);
        } finally {
            ext.disable();
            __setPagerSurfacePresent(false);
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("implicit move queued before the select send moves the selected focus in the same cut", async () => {
        gjsFake.reset();
        __resetMain();
        __setPagerSurfacePresent(true);
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const winA = new FakeWindow(91, "App", { x: 100, y: 100, width: 80, height: 60 }, manager.workspaces[0] as WorkspaceLike);
        // Core selects C (92), the right-hand tile. Model the native
        // workspace landing on that same window, which can move left.
        const winB = new FakeWindow(93, "Other", { x: 300, y: 100, width: 80, height: 60 }, manager.workspaces[1] as WorkspaceLike);
        const winC = new FakeWindow(92, "Third", { x: 500, y: 100, width: 80, height: 60 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB, winC], winA);
        const landOnC = (): void => {
            if (manager.activeIndex !== 1) {
                manager.modelActivate(1);
            }
            if (display.focus !== winC) {
                display.focus = winC;
                display.fire("notify::focus-window");
            }
        };
        (manager.workspaces[1] as FakeWorkspace).activate = landOnC;
        winC.activate = landOnC;
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start();
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            assert.equal(lastCaptureReply(replies)["ready"], true, `boot capture not ready: ${JSON.stringify(lastCaptureReply(replies)).slice(0, 400)}`);
            const gen1 = lastCaptureReply(replies)["gen"] as string;
            bindShortcutLane();
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);

            type MenuItemLike = {
                label?: { text: string };
                params?: Record<string, unknown>;
                __fireActivate?: () => void;
            };
            const entry = panel.statusArea["omnitiler-pager"] as unknown as {
                menu: { items: MenuItemLike[]; open(): void };
            } | undefined;
            assert.ok(entry !== undefined, "pager panel entry present");
            entry.menu.open();
            const replyNow = lastCaptureReply(replies);
            const presentation = replyNow["presentation"] as {
                pager: Array<{ out: string; workspaces: Array<{ id: string; ordinal: number; current: boolean; trailing?: boolean }> }>;
            };
            const rowsNow = workspaceRows(replyNow);
            let target: { out: string; id: string; label: string } | null = null;
            for (const outRow of presentation.pager) {
                for (const wsRow of outRow.workspaces) {
                    if (!wsRow.current && rowsNow.some((row) => row.id === wsRow.id && row.bind !== "")) {
                        target = {
                            out: outRow.out,
                            id: wsRow.id,
                            label: wsRow.trailing === true ? `Workspace ${wsRow.ordinal} (spare)` : `Workspace ${wsRow.ordinal}`,
                        };
                    }
                }
            }
            assert.ok(target !== null, `no bound non-current workspace row: ${JSON.stringify(replyNow["presentation"])}`);
            const item = entry.menu.items.find((candidate) => candidate.label?.text === target.label);
            assert.ok(item !== undefined, `pager row ${target.label} not mounted`);
            const rectA0 = { ...winA.rect };
            const rectB0 = { ...winB.rect };
            const rectC0 = { ...winC.rect };
            // Both entries ride the same cut while native focus is
            // still A; core must resolve the move after the select.
            item.__fireActivate?.();
            assert.equal(__pressWmAction("move-left"), true);
            __flushGlue();
            await flushMicrotasks();
            const call = gjsFake.plannerCalls.find((candidate) => !candidate.completed && candidate.method === "DescribeWorld");
            assert.ok(call !== undefined, "queued select+move queued no capture");
            const body = JSON.parse(call.body) as Record<string, unknown>;
            const inline = body["inlineCommands"] as Array<Record<string, unknown>> | undefined;
            assert.deepEqual(
                inline?.map((cmd) => cmd["op"]),
                ["select-workspace", "move-directional"],
                `pre-queued cut must ride one batch: ${JSON.stringify(inline)}`,
            );
            assert.deepEqual(inline?.[1]?.["win"], { currentFocus: true });
            const replyText = await transport.call(call.method, call.body);
            const parsed = JSON.parse(replyText) as Record<string, unknown>;
            replies.push({ method: call.method, reply: parsed });
            assert.equal(__completeNextPlannerCall(replyText, call.method), true);
            await flushMicrotasks();
            await flushMicrotasks();
            const results = parsed["inlineResults"] as Array<Record<string, unknown>> | undefined;
            assert.equal(results?.length, 2, JSON.stringify(results));
            assert.equal(results?.[0]?.["outcome"], "ready", JSON.stringify(results));
            assert.equal(results?.[1]?.["outcome"], "ready", JSON.stringify(results));
            const selectFocus = parsed["focusRequest"] as Record<string, unknown> | null;
            assert.deepEqual(
                { cause: selectFocus?.["cause"], target: selectFocus?.["target"] },
                { cause: "explicit-command", target: "92" },
                `select reply focus request: ${JSON.stringify(selectFocus)}`,
            );
            const outputs = parsed["outputs"] as Array<{ out: string; view: string }>;
            assert.equal(outputs.find((row) => row.out === target.out)?.view, target.id, JSON.stringify(outputs));
            assert.equal(manager.activeIndex, 1);
            assert.equal(display.focus, winC);
            display.modelShowPass();
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            assert.equal(lastCaptureReply(replies)["gen"], gen1, "the pre-queued cut must not rebind the generation");
            assert.deepEqual(winA.rect, rectA0, "the move must not frame the departure window");
            assert.deepEqual(winC.rect, rectB0, "the selected window must move into the left-hand slot");
            assert.deepEqual(winB.rect, rectC0, "the neighbour must move into the right-hand slot");
            assert.equal(display.focus, winC);
        } finally {
            ext.disable();
            __setPagerSurfacePresent(false);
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
                menu: { items: PagerMenuItemLike[]; open(): void };
            } | undefined;
            assert.ok(entry !== undefined, "pager panel entry present");
            // Held open for the stepwise drain below: replies
            // render immediately, stamp identity included.
            entry.menu.open();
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
                        workspaces: Array<{ id: string; ordinal: number; label: string; current: boolean; trailing?: boolean }>;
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
                    targetLabel = wsRow.trailing === true ? `Workspace ${wsRow.ordinal} (spare)` : `Workspace ${wsRow.ordinal}`;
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
            // The bind pass completes into a menu refresh: host
            // state (status/conflict/current tiling) becomes
            // readable, the menu re-renders at the same rendered
            // revision, and the pre-bind row instance retires.
            // The press names the row mounted after the pass;
            // its stamp is still renderedRev.
            const mounted = entry.menu.items.find((candidate) => candidate.label?.text === targetLabel);
            assert.ok(mounted !== undefined, `pager row ${targetLabel} not mounted after the bind pass`);
            assert.equal(mounted.params?.["reactive"], true);
            const repliesBeforeActivation = replies.length;
            mounted.__fireActivate?.();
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

    it("app-menu default radio writes through the settings signal and the freshly mounted workspace click immediately after selects through the broker", async () => {
        gjsFake.reset();
        __resetMain();
        __setPagerSurfacePresent(true);
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const win = new FakeWindow(88, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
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
            assert.equal(lastCaptureReply(replies)["ready"], true, `boot capture not ready: ${JSON.stringify(lastCaptureReply(replies)).slice(0, 400)}`);
            bindShortcutLane();
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);

            type MenuItemLike = {
                label?: { text: string };
                params?: Record<string, unknown>;
                ornament?: number;
                __fireActivate?: () => void;
                menu?: { items: MenuItemLike[] };
            };
            const entry = panel.statusArea["omnitiler-pager"] as unknown as {
                menu: { items: MenuItemLike[]; open(): void };
            } | undefined;
            assert.ok(entry !== undefined, "pager panel entry present");
            entry.menu.open();
            const findItem = (label: string): MenuItemLike => {
                const item = entry.menu.items.find((candidate) => candidate.label?.text === label);
                assert.ok(item !== undefined, `menu row "${label}" missing from ${JSON.stringify(entry.menu.items.map((i) => i.label?.text))}`);
                return item;
            };
            const findChild = (parentLabel: string, label: string): MenuItemLike => {
                const parent = findItem(parentLabel);
                const item = parent.menu?.items.find((candidate) => candidate.label?.text === label);
                assert.ok(item !== undefined, `submenu child "${label}" missing`);
                return item;
            };
            const pendingDescribe = (): Record<string, unknown> | undefined => {
                const call = gjsFake.plannerCalls.find((candidate) => !candidate.completed && candidate.method === "DescribeWorld");
                return call === undefined ? undefined : JSON.parse(call.body) as Record<string, unknown>;
            };
            const boundNonCurrent = (): { out: string; id: string; label: string } => {
                const reply = lastCaptureReply(replies);
                const presentation = reply["presentation"] as {
                    pager: Array<{ out: string; workspaces: Array<{ id: string; ordinal: number; label: string; current: boolean; trailing?: boolean }> }>;
                };
                const rowsNow = workspaceRows(reply);
                for (const outRow of presentation.pager) {
                    for (const wsRow of outRow.workspaces) {
                        if (!wsRow.current && rowsNow.some((row) => row.id === wsRow.id && row.bind !== "")) {
                            return {
                                out: outRow.out,
                                id: wsRow.id,
                                label: wsRow.trailing === true ? `Workspace ${wsRow.ordinal} (spare)` : `Workspace ${wsRow.ordinal}`,
                            };
                        }
                    }
                }
                assert.fail(`no bound non-current workspace row: ${JSON.stringify(reply["presentation"])}`);
            };

            // Boot menu: running status, tiled default checked in
            // its submenu, workspace row live.
            assert.ok(findItem("Status: Running") !== undefined);
            assert.equal(findChild("New workspaces: Tiled", "Tiled").ornament, 1);
            assert.equal(findChild("New workspaces: Tiled", "Floating").ornament, 0);
            assert.equal(findChild("New workspaces: Tiled", "Floating").params?.["reactive"], true);
            const beforeRadio = boundNonCurrent();
            const preRadioItem = findItem(beforeRadio.label);
            assert.equal(preRadioItem.params?.["reactive"], true);

            // Radio press: the production handler writes the
            // workspace-default-tiled key; the fake settings emit
            // changed::workspace-default-tiled synchronously into
            // the real signal wiring. Source check (signal-wiring
            // .ts): this ordinary extension-settings path only
            // calls noteSettingsChanged - it does NOT advance
            // settingsGeneration (only retireAuthority, the
            // mutter gate keys, a proved gate change, and
            // onPlannerAppeared do that). The dirty ticket makes
            // the next capture publish the diverged snapshot;
            // its reply re-reads host state, the pager
            // fingerprint flips on defaultTiled, and the rebuild
            // retires the old stamps by menu-generation fence.
            const repliesBeforeRadio = replies.length;
            findChild("New workspaces: Tiled", "Floating").__fireActivate?.();
            assert.equal(gjsFake.settings?.get_boolean("workspace-default-tiled"), false);
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            // The diverged snapshot really published on this
            // ordinary path (no owner change involved).
            const publishedValues: Array<Record<string, unknown>> = [];
            for (const call of gjsFake.plannerCalls.slice(repliesBeforeRadio)) {
                if (call.method !== "DiscoverWorld" || !call.completed) {
                    continue;
                }
                const parsedBody: unknown = JSON.parse(call.body);
                if (parsedBody !== null && typeof parsedBody === "object" && "values" in parsedBody) {
                    const values: unknown = parsedBody.values;
                    if (values !== null && typeof values === "object") {
                        publishedValues.push(values as Record<string, unknown>);
                    }
                }
            }
            assert.ok(
                publishedValues.some((values) => values["defaultTiled"] === false),
                `no settings publication carried defaultTiled=false: ${JSON.stringify(publishedValues)}`,
            );
            assert.equal(findItem("New workspaces: Floating").label?.text, "New workspaces: Floating");
            assert.equal(findChild("New workspaces: Floating", "Floating").ornament, 1);
            assert.equal(findChild("New workspaces: Floating", "Tiled").ornament, 0);
            // The pre-radio row retired by the actual mechanism:
            // the capture reply rebuilt the menu under a new
            // menu generation, so firing the captured instance
            // dispatches nothing and queues no capture.
            assert.notEqual(findItem(beforeRadio.label), preRadioItem);
            const callsBeforeOldFire = gjsFake.plannerCalls.length;
            preRadioItem.__fireActivate?.();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsBeforeOldFire, "retired pre-radio row queued a planner call");
            assert.equal(pendingDescribe(), undefined, "retired pre-radio row queued a capture");

            // Immediately: the freshly mounted row, with no
            // owner loss/appearance and no artificially
            // introduced rebind in between, selects through the
            // real broker on the very next click.
            const target = boundNonCurrent();
            const freshItem = findItem(target.label);
            assert.equal(freshItem.params?.["reactive"], true, `fresh row for ${target.label} not reactive`);
            const repliesBeforeActivation = replies.length;
            freshItem.__fireActivate?.();
            __flushGlue();
            await flushMicrotasks();
            const body = pendingDescribe();
            assert.ok(body !== undefined, "fresh workspace click queued no capture");
            const inline = body["inlineCommands"] as Array<Record<string, unknown>> | undefined;
            assert.equal(inline?.length, 1, JSON.stringify(inline));
            assert.equal(inline?.[0]?.["op"], "select-workspace");
            assert.equal(inline?.[0]?.["out"], target.out);
            assert.equal(inline?.[0]?.["ws"], target.id);
            await drainPlannerToBroker(transport, replies);
            const activationReply = replies.slice(repliesBeforeActivation).find((record) =>
                record.method === "DescribeWorld" && Array.isArray(record.reply["inlineResults"]));
            assert.ok(activationReply !== undefined, "no capture reply carried inlineResults");
            const inlineResults = activationReply.reply["inlineResults"] as Array<Record<string, unknown>>;
            assert.equal(inlineResults?.[0]?.["outcome"], "ready", JSON.stringify(inlineResults));
            const after = lastCaptureReply(replies);
            const outputs = after["outputs"] as Array<{ out: string; view: string }>;
            assert.equal(outputs.find((row) => row.out === target.out)?.view, target.id);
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

    it("isProvedStaticSecondaryRow proves only a single unbound row on a proved non-primary output", () => {
        const state = {
            workspaceBindings: new Map<string, string>(),
            workspaceBoundIdentities: new Set<string>(),
            workspaceBindingsGeneration: -1,
        };
        const row = (over: Partial<WorldReply["workspaces"][number]> = {}): WorldReply["workspaces"][number] => ({
            id: "ws-b",
            out: "o-B",
            bind: "",
            scope: { kind: "output", out: "o-B" },
            order: 0,
            mode: "tiled",
            exist: true,
            hold: "",
            trailing: false,
            ...over,
        });
        const proof = (over: Partial<StaticSecondaryProof> = {}): StaticSecondaryProof => ({
            primaryOnly: true,
            primaryOut: "o-A",
            isProvedNonPrimaryOutput: (out: string): boolean => out === "o-B",
            ...over,
        });
        publishWorkspaceBindings(state, [
            row({ id: "ws-a", out: "o-A", bind: "wa0" }),
            row(),
        ], 1);
        // Genuinely unbound (no bind proof), yet the single row on a
        // proved non-primary output under proved PrimaryOnly proves.
        assert.equal(boundLogicalWorkspaceId(state, "o-B", "ws-b"), null);
        assert.equal(isProvedStaticSecondaryRow(state, "o-B", "ws-b", proof()), true);
        // Every weakening fails closed.
        assert.equal(isProvedStaticSecondaryRow(state, "o-B", "ws-b", proof({ primaryOut: null })), false, "no primary proof");
        assert.equal(isProvedStaticSecondaryRow(state, "o-B", "ws-b", proof({ primaryOnly: false })), false, "not PrimaryOnly");
        assert.equal(isProvedStaticSecondaryRow(state, "o-B", "ws-b", proof({ primaryOnly: null })), false, "unreadable selector");
        assert.equal(isProvedStaticSecondaryRow(state, "o-B", "ws-b", proof({ isProvedNonPrimaryOutput: (): boolean => false })), false, "output not proved non-primary");
        assert.equal(isProvedStaticSecondaryRow(state, "o-B", "ws-b", proof({ isProvedNonPrimaryOutput: (): boolean => { throw new Error("unreadable"); } })), false, "throwing output proof");
        assert.equal(isProvedStaticSecondaryRow(state, "o-A", "ws-a", proof()), false, "primary row never proves as static");
        assert.equal(isProvedStaticSecondaryRow(state, "o-B", "ws-gone", proof()), false, "unknown row");
        assert.equal(isProvedStaticSecondaryRow(state, "o-Z", "ws-b", proof()), false, "unknown output");
        // More than one live row on the output fails closed.
        publishWorkspaceBindings(state, [
            row({ id: "ws-a", out: "o-A", bind: "wa0" }),
            row(),
            row({ id: "ws-b2" }),
        ], 2);
        assert.equal(isProvedStaticSecondaryRow(state, "o-B", "ws-b", proof()), false, "two rows on the output");
        // A dead generation proves nothing.
        publishWorkspaceBindings(state, [row()], 3);
        state.workspaceBindingsGeneration = -1;
        assert.equal(isProvedStaticSecondaryRow(state, "o-B", "ws-b", proof()), false, "dead generation");
    });

    it("proofRefusalReason fails closed on incoherent or incomplete inventory, roster echo strict", () => {
        const state = { resumeRoster: ["w0", "w1"] } as unknown as RuntimeState;
        const win = (over: Record<string, unknown> = {}): Record<string, unknown> => ({
            win: "211", out: "o-A", nativeWs: "w0", windowType: "normal", ...over,
        });
        const nativeRow = (over: Record<string, unknown> = {}): Record<string, unknown> => ({
            out: "o-A", order: ["w0", "w1"], current: "w0", occupancy: [], ...over,
        });
        const outRow = (over: Record<string, unknown> = {}): Record<string, unknown> => ({
            out: "o-A", connector: "HDMI-1", manufacturer: null, model: null,
            serial: null, full: null, work: null, scale: 1, monitorIndex: 0, ...over,
        });
        const snapshot = (over: Record<string, unknown> = {}): ObserveSnapshot => ({
            windows: [win()],
            native: [nativeRow()],
            focusedGlobal: "211",
            foregroundKnown: true,
            complete: true,
            workspaceCount: 2,
            primaryOnly: false,
            displayConfig: { kind: "ready", rows: [outRow()] },
            outputs: [outRow()],
            ...over,
        }) as unknown as ObserveSnapshot;
        // Coherent complete inventory on the exact granted roster passes.
        assert.equal(proofRefusalReason(state, snapshot(), 0), null);
        // Roster count and order stay strict, both directions.
        assert.equal(proofRefusalReason(state, snapshot({ native: [nativeRow({ order: ["w1", "w0"] })] }), 0), "roster-mismatch");
        assert.equal(proofRefusalReason(state, snapshot({ native: [nativeRow({ order: ["w0"] })] }), 0), "roster-mismatch");
        assert.equal(proofRefusalReason(state, snapshot({ native: [nativeRow({ order: ["w0", "w1", "w2"] })] }), 0), "roster-mismatch");
        // Incomplete or unsettled inventory never rides.
        assert.equal(proofRefusalReason(state, snapshot({ complete: false }), 0), "incomplete-inventory");
        assert.equal(proofRefusalReason(state, snapshot({ displayConfig: { kind: "pending" } }), 0), "displayconfig-unavailable");
        // An incomplete DisplayConfig must never ride as proof: a
        // short ready report leaves the extra monitor on its
        // fallback output id (connector null). Ordinary captures
        // keep the fallback; only the proof refuses locally.
        const fallbackOut = outRow({ out: "o1", connector: null, monitorIndex: 1 });
        assert.equal(proofRefusalReason(state, snapshot({
            outputs: [outRow(), fallbackOut],
            native: [nativeRow(), nativeRow({ out: "o1" })],
        }), 0), "displayconfig-incomplete");
        // Raw config rows are physical: mirrored connectors
        // legitimately share one logical index and a disabled
        // connector carries a null index, so neither may refuse.
        // The sole observed output joined the first proved row
        // at index 0 and carries its connector.
        assert.equal(proofRefusalReason(state, snapshot({
            displayConfig: { kind: "ready", rows: [
                outRow(),
                outRow({ out: "o-B", connector: "DP-1" }),
                outRow({ out: "o-eDP-1", connector: "eDP-1", monitorIndex: null }),
            ] },
        }), 0), null);
        // A proved primary change still admits locally: the new
        // primary's roster echoes the grant verbatim (dock: former
        // secondary promoted; undock: former secondary sole).
        assert.equal(proofRefusalReason(state, snapshot({
            primaryOnly: true,
            outputs: [outRow(), outRow({ out: "o-B", connector: "DP-1", monitorIndex: 1 })],
            displayConfig: { kind: "ready", rows: [outRow(), outRow({ out: "o-B", connector: "DP-1", monitorIndex: 1 })] },
            native: [nativeRow({ order: ["w0"] }), nativeRow({ out: "o-B" })],
            windows: [win({ out: "o-B" })],
        }), 1), null);
        assert.equal(proofRefusalReason(state, snapshot({
            primaryOnly: true,
            outputs: [outRow({ out: "o-B", connector: "DP-1" })],
            displayConfig: { kind: "ready", rows: [outRow({ out: "o-B", connector: "DP-1" })] },
            native: [nativeRow({ out: "o-B" })],
            windows: [win({ out: "o-B" })],
        }), 0), null);
        // Contradictory output projections refuse locally.
        assert.equal(proofRefusalReason(state, snapshot({
            native: [nativeRow(), nativeRow()],
        }), 0), "duplicate-output-row");
        assert.equal(proofRefusalReason(state, snapshot({
            windows: [win({ out: "o-Z" })],
        }), 0), "window-on-unknown-output");
        assert.equal(proofRefusalReason(state, snapshot({
            windows: [win(), win()],
        }), 0), "duplicate-window-id");
        assert.equal(proofRefusalReason(state, snapshot({
            windows: [win({ win: "" })],
        }), 0), "duplicate-window-id");
        assert.equal(proofRefusalReason(state, snapshot({
            windows: [win({ nativeWs: null })],
        }), 0), "homeless-window");
        // Desktop/dock surfaces are excluded from proof by design,
        // never held rows: they may name no native workspace.
        assert.equal(proofRefusalReason(state, snapshot({
            windows: [win(), win({ win: "210", windowType: "desktop", nativeWs: null, out: "o-Z" })],
        }), 0), null);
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
            // Resume-first + handshake + one complete snapshot.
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

    it("retires a workspace whose only listed windows are on-all-workspaces", async () => {
        gjsFake.reset();
        gjsFake.mutterBooleans.set("dynamic-workspaces", false);
        __resetMain();
        layoutManager.monitors = [{}];
        const manager = new FakeManager(2);
        const retiring = manager.workspaces[1] as WorkspaceLike;
        const win = new FakeWindow(74, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const sticky = new FakeWindow(75, "Sticky", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        sticky.onAllWorkspaces = true;
        // Exact is_on_all_workspaces()===true alone must ignore the
        // window; the alternate always probe is never consulted.
        sticky.is_always_on_all_workspaces = (): boolean => false;
        const display = new FakeDisplay(manager, [win, sticky], win);
        // Model MetaWorkspace.list_windows: on-all windows appear on
        // every workspace, so the retiring workspace lists only the
        // sticky window even though nothing is homed on it.
        (retiring as FakeWorkspace).windows = [sticky];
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
            assert.deepEqual(manager.removeCalls, [{ workspace: retiring, timestamp: 42 }]);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("keeps a workspace listed with an ordinary occupant or a malformed on-all probe", async () => {
        for (const mode of ["ordinary", "unreadable-on-all", "nonboolean-on-all", "always-only", "unreadable-list", "nonarray-list"] as const) {
            gjsFake.reset();
            gjsFake.mutterBooleans.set("dynamic-workspaces", false);
            __resetMain();
            layoutManager.monitors = [{}];
            const manager = new FakeManager(2);
            const retiring = manager.workspaces[1] as FakeWorkspace;
            const win = new FakeWindow(76, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
            const occupant = new FakeWindow(77, "Occupant", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
            // Malformed cases also set the alternate always probe
            // true: if occupancy consulted it (OR/fallback), the
            // window would be wrongly ignored and removal would run.
            if (mode === "unreadable-on-all") {
                occupant.is_on_all_workspaces = (): boolean => {
                    throw new Error("on-all unreadable");
                };
                occupant.is_always_on_all_workspaces = (): boolean => true;
            }
            if (mode === "nonboolean-on-all") {
                occupant.is_on_all_workspaces = (): boolean => "yes" as unknown as boolean;
                occupant.is_always_on_all_workspaces = (): boolean => true;
            }
            if (mode === "always-only") {
                occupant.is_always_on_all_workspaces = (): boolean => true;
            }
            if (mode === "unreadable-list") {
                retiring.list_windows = (): never => {
                    throw new Error("list unreadable");
                };
            } else if (mode === "nonarray-list") {
                retiring.list_windows = (): WindowLike[] => new Set([occupant]) as unknown as WindowLike[];
            } else {
                retiring.windows = [occupant];
            }
            const display = new FakeDisplay(manager, [win, occupant], win);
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
                assert.deepEqual(manager.removedWorkspaces, [], mode);
                assert.deepEqual(manager.removeCalls, [], mode);
            } finally {
                ext.disable();
                cleanGlobal(scope);
            }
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

    it("unproven interface schema or accent key is never constructed or read", async () => {
        for (const probe of ["absent", "nokey", "unavailable"] as const) {
            gjsFake.reset();
            __resetMain();
            layoutManager.monitors = [{}];
            gjsFake.settings = fakeSettings();
            gjsFake.interfaceSchemaProbe = probe;
            const manager = new FakeManager(1);
            const win = new FakeWindow(83, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
            const display = new FakeDisplay(manager, [win], win);
            const scope = installFakeGlobal(display, manager);
            const ext = new OmnitilerExtension();
            try {
                await bootParked(ext);
                assert.equal(
                    gjsFake.mutterSchemaIds.includes("org.gnome.desktop.interface"),
                    false,
                    `${probe}: interface settings constructed despite failed probe`,
                );
            } finally {
                ext.disable();
                cleanGlobal(scope);
            }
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
            manager.throwOnRosterRead = true;
            try {
                await acceptCapture(creationReply());
            } finally {
                manager.throwOnRosterRead = false;
            }
            assert.deepEqual(manager.appendCalls, []);
            assert.equal(manager.appendedWorkspaces.length, 0);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("M3: a null roster slot vetoes workspace creation", async () => {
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
            const saved = manager.workspaces[0] as FakeWorkspace;
            (manager.workspaces as unknown[])[0] = null;
            try {
                await acceptCapture(creationReply());
            } finally {
                manager.workspaces[0] = saved;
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

    it("GN5 armed evaluator: locked disable suspends and re-enable proves a settled resume", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(3);
        const winA = new FakeWindow(201, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        const winMin = new FakeWindow(202, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[2] as WorkspaceLike);
        winMin.minimized = true;
        const winDesk = new FakeWindow(203, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        winDesk.windowType = Meta.WindowType.DESKTOP;
        const display = new FakeDisplay(manager, [winA, winMin, winDesk], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const firstReply = lastCaptureReply(replies);
            assert.equal(firstReply["ready"], true, `first capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
            const gen1 = firstReply["gen"] as string;
            assert.ok(workspaceRows(firstReply).some((row) => row.bind === "w0"));
            assert.ok(workspaceRows(firstReply).some((row) => row.bind === "w1"));
            assert.ok(workspaceRows(firstReply).some((row) => row.bind === "w2"));
            // Retire the first workspace before locking so the
            // granted roster is non-default ([w1, w2]): ordinal
            // seeding, not fresh w-minting, must carry the proof.
            const ws0 = manager.workspaces[0] as WorkspaceLike;
            manager.workspaces.splice(0, 1);
            manager.fire("workspace-removed", manager as never, ws0 as never);
            await drainPlannerToBroker(transport, replies);
            const afterRemoval = lastCaptureReply(replies);
            assert.equal(afterRemoval["ready"], true, `removal capture not ready: ${JSON.stringify(afterRemoval).slice(0, 400)}`);
            const bindsAfterRemoval = workspaceRows(afterRemoval).map((row) => row.bind);
            assert.equal(bindsAfterRemoval.includes("w0"), false, JSON.stringify(bindsAfterRemoval));
            assert.equal(bindsAfterRemoval.includes("w1"), true);
            assert.equal(bindsAfterRemoval.includes("w2"), true);

            const callsBeforeLock = gjsFake.plannerCalls.length;
            __setSessionLocked(true);
            ext.disable();
            await drainPlannerToBroker(transport, replies);
            const hintCall = gjsFake.plannerCalls.slice(callsBeforeLock).find((call) => call.method === "DiscoverWorld");
            assert.ok(hintCall !== undefined, "locked disable issued no lifecycle hint");
            const hintBody = JSON.parse(hintCall.body) as Record<string, unknown>;
            assert.equal(hintBody.type, "suspend-for-lock");
            assert.equal(hintBody.gen, gen1);
            assert.equal(typeof hintBody.adapter, "string");
            const ack = replies.find((record) => record.reply["type"] === "lifecycle-reply");
            assert.ok(ack !== undefined, "broker never acked the suspend hint");
            assert.equal(ack.reply["gen"], gen1);
            assert.equal(gjsFake.plannerCalls.slice(callsBeforeLock).some((call) => call.method === "RestoreShortcutPreimage"), false);

            // Re-enable: resume grants and settings land, but the
            // proof capture is withheld while the initial
            // DisplayConfig discovery is still pending.
            const segmentStart = replies.length;
            const callsBeforeResume = gjsFake.plannerCalls.length;
            __setSessionLocked(false);
            ext.enable();
            await drainPlannerToBroker(transport, replies);
            const withheldSegment = replies.slice(segmentStart);
            assert.ok(withheldSegment.some((record) => record.reply["type"] === "resume-reply"), JSON.stringify(withheldSegment).slice(0, 400));
            assert.equal(gjsFake.plannerCalls.slice(callsBeforeResume).some((call) => call.method === "DescribeWorld"), false,
                "proof capture sent before DisplayConfig settled");

            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            const grant = segment.find((record) => record.reply["type"] === "resume-reply")?.reply;
            assert.ok(grant !== undefined, JSON.stringify(segment).slice(0, 400));
            assert.equal(grant["ready"], false);
            assert.deepEqual(grant["nativeRoster"], ["w1", "w2"]);
            const gen2 = grant["gen"] as string;
            assert.notEqual(gen2, gen1);
            // One complete snapshot flight on the resumed generation.
            const settingsRevs = segment.filter((record) => record.reply["type"] === "settings-reply").map((record) => record.reply["rev"]);
            assert.deepEqual(settingsRevs, [
                String(BigInt(grant["settingsRev"] as string) + 1n),
            ]);

            // Raw proof request: commandless, empty closed, the
            // minimised homed fixture rides, Desktop is skipped.
            const proofCall = gjsFake.plannerCalls.slice(callsBeforeResume).find((call) => call.method === "DescribeWorld");
            assert.ok(proofCall !== undefined, "no proof capture issued");
            const proofBody = JSON.parse(proofCall.body) as Record<string, unknown>;
            const report = proofBody["report"] as Record<string, unknown>;
            const proofWindows = report["windows"] as Array<Record<string, unknown>>;
            assert.deepEqual(proofWindows.map((row) => row["win"]).sort(), ["201", "202"]);
            assert.deepEqual(report["closed"], []);
            assert.equal(report["gesture"], false);
            assert.equal(report["gestureIngress"], undefined);
            assert.equal(report["cursor"], null);
            assert.deepEqual(report["propertyAttempts"], []);
            assert.deepEqual(report["focusFeedback"], []);
            assert.deepEqual(report["intentRecords"], []);
            assert.equal(proofBody["inlineCommands"], undefined);
            assert.ok(BigInt(proofBody["sourceSeq"] as string) > BigInt(grant["sourceFloor"] as string));
            const proofReply = segment.find((record) => record.method === "DescribeWorld")?.reply;
            assert.ok(proofReply !== undefined);
            assert.equal(proofReply["ready"], true, `proof refused: ${JSON.stringify(proofReply).slice(0, 600)}`);
            assert.equal(proofReply["gen"], gen2);
            const proofBinds = workspaceRows(proofReply).map((row) => row.bind);
            assert.equal(proofBinds.includes("w1"), true, JSON.stringify(proofBinds));
            assert.equal(proofBinds.includes("w2"), true, JSON.stringify(proofBinds));
            assert.equal(proofBinds.includes("w0"), false);

            // Normal capture is unchanged: the Desktop surface
            // rides again outside the proof.
            display.fire("notify::focus-window");
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            const normalReply = lastCaptureReply(replies);
            assert.equal(normalReply["ready"], true, `normal capture not ready: ${JSON.stringify(normalReply).slice(0, 400)}`);
            const normalCall = [...gjsFake.plannerCalls].reverse().find((call) => call.method === "DescribeWorld");
            assert.ok(normalCall !== undefined);
            const normalReport = (JSON.parse(normalCall.body) as Record<string, unknown>)["report"] as Record<string, unknown>;
            const normalWins = ((normalReport["windows"] as Array<Record<string, unknown>>).map((row) => row["win"]));
            assert.equal(normalWins.includes("203"), true, JSON.stringify(normalWins));
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 settled resume owes exactly one ordinary capture after the proof, with no later native event", async () => {
        const boot = await gn5BootSuspended();
        try {
            const movesBefore = boot.winA.moveCalls.length + boot.winB.moveCalls.length;
            const segmentStart = boot.replies.length;
            const callsBeforeResume = gjsFake.plannerCalls.length;
            __setSessionLocked(false);
            boot.ext.enable();
            // Capture the presentation refusal from the proof reply:
            // the proof rides commandless without deriveIngress, so
            // its accept lands on a null pendingStructural fence.
            const state = boot.ext["_state"];
            assert.ok(state !== null && state !== undefined, "resumed state present");
            const logs: string[] = [];
            const origDebug = state.log.debug.bind(state.log);
            const origWarn = state.log.warn.bind(state.log);
            state.log.debug = (m: string) => { logs.push(m); origDebug(m); };
            state.log.warn = (m: string) => { logs.push(m); origWarn(m); };
            completeDisplayConfig();
            await drainPlannerToBroker(boot.transport, boot.replies);
            // No native event is fired after the proof: the ordinary
            // capture must be owed by the committed proof itself.
            const calls = gjsFake.plannerCalls.slice(callsBeforeResume).filter((call) => call.method === "DescribeWorld");
            // Border first: at idle after the ordinary follow-up the
            // focused border really shows - core's ordinary reply
            // carries a visible border for the focused window, the
            // adapter accepted it shown, and nothing refused a border
            // anywhere in the segment.
            assert.equal(logs.filter((line) => line.startsWith("event=presentation-border-refused")).length, 0,
                `no border refusal expected once the ordinary capture derives ingress, logs: ${JSON.stringify(logs.filter((l) => l.includes("presentation")))}`);
            const ordinaryReply = boot.replies.slice(segmentStart).filter((r) => r.method === "DescribeWorld").at(-1)?.reply;
            const ordinaryBorder = (ordinaryReply?.["presentation"] as Record<string, unknown> | undefined)?.["border"] as Record<string, unknown> | undefined;
            assert.equal(ordinaryBorder?.["visible"], true, `ordinary reply border not visible: ${JSON.stringify(ordinaryBorder)}`);
            assert.equal(ordinaryBorder?.["subject"], "211", `ordinary reply border subject is not the focused window: ${JSON.stringify(ordinaryBorder)}`);
            const resumedPresentation = state.presentation;
            assert.ok(resumedPresentation !== null && resumedPresentation !== undefined, "presentation adapter present");
            const lastResult = resumedPresentation["lastResult"] as { borderShown: boolean; borderRefusal?: string | null } | null;
            assert.equal(lastResult?.borderShown, true, `focused border not shown at idle: ${JSON.stringify(lastResult)}`);
            assert.equal(calls.length, 2, `expected proof plus exactly one ordinary capture, got ${calls.length}: ${JSON.stringify(calls.map((c) => c.body)).slice(0, 800)}`);
            const proofReport = (JSON.parse(calls[0]?.body ?? "{}") as Record<string, unknown>)["report"] as Record<string, unknown>;
            assert.deepEqual(((proofReport["windows"] as Array<Record<string, unknown>>).map((row) => row["win"])).sort(), ["211", "212"]);
            assert.equal(proofReport["witness"] ?? null, null, "proof must not ride a derived presentation witness");
            const ordinaryReport = (JSON.parse(calls[1]?.body ?? "{}") as Record<string, unknown>)["report"] as Record<string, unknown>;
            const ordinaryPresentation = ordinaryReport["presentation"] as Record<string, unknown>;
            assert.ok(Array.isArray(ordinaryPresentation["pagerFrames"]) && ordinaryPresentation["pagerFrames"].length > 0,
                "ordinary follow-up must derive presentation ingress (derived pager frames) so its border can show");
            assert.deepEqual(((ordinaryReport["windows"] as Array<Record<string, unknown>>).map((row) => row["win"])).sort(), ["211", "212"]);
            // The proof reply has no witness (proofs skip ingress), so
            // core emits no visible border to refuse; the local fence
            // is the evidence: acceptReply hides the whole surface
            // exactly once for the proof.
            const fenced = logs.filter((line) => line === "event=presentation-structurally-fenced-hidden");
            assert.equal(fenced.length, 1, `proof structural fence expected exactly once, logs: ${JSON.stringify(logs.filter((l) => l.includes("presentation")))}`);
            const segment = boot.replies.slice(segmentStart);
            assert.equal(segment.filter((r) => r.reply["type"] === "settings-reply").length, 1,
                "resume settings publish exactly once across proof and ordinary captures");
            assert.equal(boot.winA.moveCalls.length + boot.winB.moveCalls.length, movesBefore,
                "settled proof plus ordinary follow-up must not write settled windows");
            const internal = boot.ext["_state"];
            assert.equal(internal?.capturePending, false, "no second ordinary capture owed after the follow-up");
            assert.equal(internal?.captureInFlight, false);
        } finally {
            await gn5Cleanup(boot);
        }
    });

    it("GN5 resumes a static secondary whose workspace proxy changed while locked", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}, {}];
        gjsFake.settings = shortcutSettings();
        gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
        const manager = new FakeManager(2);
        const [first, second] = manager.workspaces as [FakeWorkspace, FakeWorkspace];
        let active = first;
        manager.get_active_workspace = () => active;
        manager.get_active_workspace_index = () => active === first ? 0 : 1;
        first.workAreas.set(1, { x: 1920, y: 0, width: 1280, height: 984 });
        second.workAreas.set(1, { x: 1920, y: 0, width: 1280, height: 984 });
        const winA = new FakeWindow(221, "App", { x: 0, y: 0, width: 200, height: 200 }, first);
        const winB = new FakeWindow(222, "App", { x: 0, y: 0, width: 200, height: 200 }, second);
        const winStatic = new FakeWindow(223, "App", { x: 1930, y: 50, width: 200, height: 200 }, first);
        winStatic.monitor = 1;
        winStatic.onAllWorkspaces = true;
        winStatic.get_workspace = () => active;
        const display = new FakeDisplay(manager, [winA, winB, winStatic], winA);
        display.monitorGeometries = [
            { x: 0, y: 0, width: 1920, height: 1080 },
            { x: 1920, y: 0, width: 1280, height: 1024 },
        ];
        const scope = installFakeGlobal(display, manager);
        setMonitorConnectorIndex("HDMI-1", 0);
        setMonitorConnectorIndex("DP-1", 1);
        const connectors: Array<[string, string, string, string]> = [
            ["HDMI-1", "ACME", "Mon", "S1"],
            ["DP-1", "ACME", "MonTwo", "S2"],
        ];
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig(connectors);
            await drainPlannerToBroker(transport, replies);
            const before = lastCaptureReply(replies);
            assert.equal(before["ready"], true);
            assert.ok(winStatic.moveCalls.length > 0, "secondary member never tiled");

            __setSessionLocked(true);
            ext.disable();
            await drainPlannerToBroker(transport, replies);
            active = second;
            const segmentStart = replies.length;
            const callsBeforeResume = gjsFake.plannerCalls.length;
            __setSessionLocked(false);
            ext.enable();
            completeDisplayConfig(connectors);
            await drainPlannerToBroker(transport, replies);

            const segment = replies.slice(segmentStart);
            const grant = segment.find((record) => record.reply["type"] === "resume-reply")?.reply;
            assert.ok(grant !== undefined, JSON.stringify(segment).slice(0, 600));
            const proofCall = gjsFake.plannerCalls.slice(callsBeforeResume).find((call) => call.method === "DescribeWorld");
            assert.ok(proofCall !== undefined, "ambiguous secondary pin stopped the proof before submission");
            const body: unknown = JSON.parse(proofCall.body);
            assert.ok(body && typeof body === "object" && "report" in body);
            const report = body.report;
            assert.ok(report && typeof report === "object" && "windows" in report && Array.isArray(report.windows));
            const row = report.windows.find((window: unknown) =>
                window && typeof window === "object" && "win" in window && window.win === "223");
            assert.ok(row && typeof row === "object" && "sticky" in row && "nativeWs" in row);
            assert.equal(row.sticky, null);
            assert.equal(row.nativeWs, "w1");
            assert.equal(segment.some((record) => record.reply["type"] === "handshake-reply"), false);
            const resumed = lastCaptureReply(segment);
            assert.equal(resumed["gen"], grant["gen"]);
            assert.equal(resumed["ready"], true, JSON.stringify(resumed).slice(0, 600));
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 pinned member reaches the retained proof unchanged", async () => {
        // winA is pinned (always on all workspaces) before lock and
        // stays pinned across it. The proof is core's to verify: the
        // local admissibility check must not veto the resumed
        // binding for the pin, so the proof capture rides with the
        // readable sticky fact and native token core needs (the
        // token is the active-workspace proxy, never home proof).
        const boot = await gn5BootSuspended(true);
        try {
            const { segment, calls } = await gn5Reenable(boot);
            const grant = segment.find((record) => record.reply["type"] === "resume-reply")?.reply;
            assert.ok(grant !== undefined, JSON.stringify(segment).slice(0, 600));
            const proofCall = calls.find((call) => call.method === "DescribeWorld");
            assert.ok(proofCall !== undefined, "pinned member stopped the proof before submission");
            const body: unknown = JSON.parse(proofCall.body);
            assert.ok(body && typeof body === "object" && "report" in body);
            const report = body.report;
            assert.ok(report && typeof report === "object" && "windows" in report && Array.isArray(report.windows));
            const windows = report.windows as Array<Record<string, unknown>>;
            assert.deepEqual(windows.map((row) => row["win"]).sort(), ["211", "212"]);
            const row = windows.find((window) => window["win"] === "211");
            assert.ok(row !== undefined, "pinned row missing from the proof");
            assert.equal(row["sticky"], true);
            assert.equal(row["nativeWs"], "w0");
            assert.equal(segment.some((record) => record.reply["type"] === "handshake-reply"), false);
            const resumed = lastCaptureReply(segment);
            assert.equal(resumed["gen"], grant["gen"]);
            assert.equal(resumed["ready"], true, JSON.stringify(resumed).slice(0, 600));
        } finally {
            await gn5Cleanup(boot);
        }
    });

    it("GN5 native-pinned tile takes tiled directional focus after retained resume", async () => {
        // Super+Arrow focus sequence on a window pinned natively
        // (always on all workspaces, never OmniTiler-toggled), after
        // a genuine retained lock/resume of the same generation:
        // focus must land on the neighbouring tile through the tiled
        // leg, not the float lattice.
        const leg = async (boot: Gn5SuspendedBoot): Promise<{
            captureNow: () => Promise<void>;
            press: (action: string) => Promise<void>;
            inlineOps: () => string[];
        }> => {
            const { segment } = await gn5Reenable(boot);
            const grant = segment.find((record) => record.reply["type"] === "resume-reply")?.reply;
            assert.ok(grant !== undefined, JSON.stringify(segment).slice(0, 600));
            assert.equal(segment.some((record) => record.reply["type"] === "handshake-reply"), false);
            assert.equal(boot.winA.onAllWorkspaces, true, "native pin lost across retained resume");
            return {
                captureNow: async (): Promise<void> => {
                    boot.display.fire("notify::focus-window");
                    await flushMicrotasks();
                    await drainPlannerToBroker(boot.transport, boot.replies);
                },
                press: async (action: string): Promise<void> => {
                    bindShortcutLane();
                    assert.equal(__pressWmAction(action), true, `${action} binding never bound`);
                    __flushGlue();
                    await flushMicrotasks();
                    await drainPlannerToBroker(boot.transport, boot.replies);
                },
                inlineOps: (): string[] => {
                    const ops: string[] = [];
                    for (const call of gjsFake.plannerCalls) {
                        if (call.method !== "DescribeWorld") continue;
                        const body = JSON.parse(call.body) as Record<string, unknown>;
                        const inline = body["inlineCommands"] as Array<Record<string, unknown>> | undefined;
                        for (const cmd of inline ?? []) {
                            if (typeof cmd["op"] === "string") ops.push(cmd["op"] as string);
                        }
                    }
                    return ops;
                },
            };
        };

        // Focus leg: winA (pinned, focused) -> neighbour.
        const focusBoot = await gn5BootSuspended(true);
        try {
            const { captureNow, press, inlineOps } = await leg(focusBoot);
            bindShortcutLane();
            focusBoot.display.focus = focusBoot.winA;
            await captureNow();
            const aFrame = { ...focusBoot.winA.rect };
            const bFrame = { ...focusBoot.winB.rect };
            assert.notDeepEqual(aFrame, bFrame, "tiles were never laid out side by side");
            const aLeft = aFrame.x < bFrame.x;
            focusBoot.winB.activated = false;
            await press(aLeft ? "focus-right" : "focus-left");
            assert.equal(focusBoot.winB.activated, true, "directional focus never activated the neighbouring tile");
            assert.ok(inlineOps().includes("focus-directional"), JSON.stringify(inlineOps()));
        } finally {
            await gn5Cleanup(focusBoot);
        }
    });

    it("GN5 retained pin journey: OmniTiler pin survives lock/resume, native move unpins, toggle settles and next toggle pins", async () => {
        // Full journey through the real broker: (1) toggle-sticky
        // pins winA and the pin settles, (2) locked disable +
        // re-enable resumes the retained generation with the pin
        // proof intact, (3) a native move-to-workspace unsticks
        // (modelled Mutter change_workspace clears the pin),
        // (4) toggle-sticky must really call unstick() and settle
        // on the already-satisfied receipt instead of wedging,
        // (5) the next toggle pins again. Settled targets must
        // never re-call: core publishes spent non-excluded
        // bindings as Hold(Unreadable) and excluded ones as
        // Untouched (decorate_native_sticky_state), neither of
        // which is Controlled, so the host apply lane skips them.
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const winA = new FakeWindow(211, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        // Mutter-truthful setters (conformance precedent): stick
        // records the on-all-workspaces pin the capture reads.
        winA.stick = (): void => { winA.stickCalls += 1; winA.onAllWorkspaces = true; };
        winA.unstick = (): void => { winA.stickCalls -= 1; winA.onAllWorkspaces = false; };
        const winB = new FakeWindow(212, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        const stickyAttemptsInReports = (): Array<Record<string, unknown>> => {
            const rows: Array<Record<string, unknown>> = [];
            for (const call of gjsFake.plannerCalls) {
                if (call.method !== "DescribeWorld") continue;
                const body = JSON.parse(call.body) as Record<string, unknown>;
                const report = body["report"] as Record<string, unknown> | undefined;
                const attempts = report?.["propertyAttempts"] as Array<Record<string, unknown>> | undefined;
                for (const row of attempts ?? []) {
                    if (row["kind"] === "state" && row["property"] === "sticky" && row["win"] === "211") rows.push(row);
                }
            }
            return rows;
        };
        const captureNow = async (): Promise<void> => {
            display.fire("notify::focus-window");
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
        };
        const pressToggleSticky = async (): Promise<void> => {
            bindShortcutLane();
            display.focus = winA;
            assert.equal(__pressWmAction("toggle-sticky"), true, "toggle-sticky binding never bound");
            __flushGlue();
            await drainPlannerToBroker(transport, replies);
        };
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            assert.equal(lastCaptureReply(replies)["ready"], true);

            // (1) OmniTiler pin, settled by a fresh capture receipt.
            await pressToggleSticky();
            assert.equal(winA.onAllWorkspaces, true, "toggle-sticky never stuck the window");
            assert.equal(winA.stickCalls, 1);
            await captureNow();
            assert.ok(
                stickyAttemptsInReports().some((row) => row["target"] === true && row["pre"] === false && row["post"] === true),
                JSON.stringify(stickyAttemptsInReports()),
            );

            // (2) Retained lock/resume: resume-reply, no handshake,
            // proof/resumed capture still reports the pin.
            __setSessionLocked(true);
            ext.disable();
            await drainPlannerToBroker(transport, replies);
            const segmentStart = replies.length;
            const callsBeforeResume = gjsFake.plannerCalls.length;
            __setSessionLocked(false);
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            const grant = segment.find((record) => record.reply["type"] === "resume-reply")?.reply;
            assert.ok(grant !== undefined, JSON.stringify(segment).slice(0, 600));
            assert.equal(segment.some((record) => record.reply["type"] === "handshake-reply"), false);
            const proofCall = gjsFake.plannerCalls.slice(callsBeforeResume).find((call) => call.method === "DescribeWorld");
            assert.ok(proofCall !== undefined, "retained resume never produced a proof capture");
            const proofReport = (JSON.parse(proofCall.body) as Record<string, unknown>)["report"] as Record<string, unknown>;
            const proofWindows = proofReport["windows"] as Array<Record<string, unknown>>;
            assert.equal(proofWindows.find((row) => row["win"] === "211")?.["sticky"], true, "pin lost across retained resume");
            assert.equal(lastCaptureReply(replies)["gen"], grant["gen"]);

            // (3) Native move-to-workspace unsticks (Mutter model).
            winA.change_workspace(manager.workspaces[1] as WorkspaceLike);
            assert.equal(winA.onAllWorkspaces, false, "native move did not unstick");
            // The user follows the window to its new workspace.
            manager.activeIndex = 1;
            await captureNow();

            // (4) Toggle: unstick() really runs despite the live
            // value already being false, and its receipt settles.
            await pressToggleSticky();
            assert.equal(winA.stickCalls, 0, "toggle after external unpin never called unstick()");
            await captureNow();
            const offAttempts = stickyAttemptsInReports().filter((row) => row["target"] === false);
            assert.ok(
                offAttempts.some((row) => row["pre"] === false && row["post"] === false),
                JSON.stringify(offAttempts),
            );
            // Settled target never re-calls on further captures.
            await captureNow();
            assert.equal(winA.stickCalls, 0, "settled off target re-called unstick()");

            // (5) Next toggle pins again, exactly once.
            await pressToggleSticky();
            assert.equal(winA.onAllWorkspaces, true, "next toggle did not pin again");
            assert.equal(winA.stickCalls, 1);
            await captureNow();
            assert.equal(winA.stickCalls, 1, "settled on target re-called stick()");
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 B1: DisplayConfig resolving after resume bind parks the wake wait on proof commit and publishes held settings without a native event", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        // Mutable computational settings (the live-gaps pattern
        // below): getters answer from these maps and changed::key
        // signals fire by hand, so a change landing while the
        // proof is held on DisplayConfig is observable.
        const boolValues: Record<string, boolean> = {
            "debug-logging": false,
            "focus-follows-cursor": false,
            "workspace-default-tiled": true,
            "border-enabled": true,
            "underlay-enabled": true,
        };
        const intValues = new Map<string, number>([["gaps-inner", 8], ["gaps-outer", 8]]);
        const doubleValues: Record<string, number> = {
            "border-width": 3,
            "border-gap": 0,
            "border-radius": 10,
            "underlay-extension": -1,
        };
        const stringValues: Record<string, string> = {
            "move-same-axis": "group-with-neighbor",
            "admission-born-maximized": "tile-on-launch",
            "admission-fixed-size": "both-axes-fixed",
            "migration-refill": "last-remaining-workspace",
            "output-switch-target": "active-output",
            "output-fresh-placement": "active-output-last-focused",
        };
        const baseSettings = shortcutSettings();
        const handlers = new Map<number, { readonly signal: string; readonly callback: () => void }>();
        let nextHandlerId = 0;
        gjsFake.settings = {
            get_boolean: (key: string): boolean => boolValues[key] ?? false,
            get_int: (key: string): number => {
                const value = intValues.get(key);
                if (value === undefined) {
                    throw new Error(`fake settings: no int ${key}`);
                }
                return value;
            },
            get_double: (key: string): number => {
                const value = doubleValues[key];
                if (value === undefined) {
                    throw new Error(`fake settings: no double ${key}`);
                }
                return value;
            },
            get_string: (key: string): string => stringValues[key] ?? "",
            get_strv: (key: string): string[] => baseSettings.get_strv(key),
            connect: (signal: string, callback: (...args: never[]) => void): number => {
                nextHandlerId += 1;
                handlers.set(nextHandlerId, { signal, callback: callback as () => void });
                return nextHandlerId;
            },
            disconnect: (id: number): void => {
                handlers.delete(id);
            },
        };
        const fireChanged = (key: string): void => {
            for (const handler of [...handlers.values()]) {
                if (handler.signal === `changed::${key}`) {
                    handler.callback();
                }
            }
        };
        const manager = new FakeManager(2);
        const winA = new FakeWindow(211, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(212, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const firstReply = lastCaptureReply(replies);
            assert.equal(firstReply["ready"], true, `boot capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
            const gen1 = firstReply["gen"] as string;
            __setSessionLocked(true);
            ext.disable();
            await drainPlannerToBroker(transport, replies);
            assert.ok(replies.some((record) => record.reply["type"] === "lifecycle-reply" && record.reply["gen"] === gen1));

            // Re-enable: resume grants and bind settings land, but
            // the proof capture is held while the initial
            // DisplayConfig discovery is still pending. No native
            // window/display event fires from here on: the
            // DisplayConfig finish below is the only production
            // event that may move the proof.
            const segmentStart = replies.length;
            const callsBeforeResume = gjsFake.plannerCalls.length;
            __setSessionLocked(false);
            ext.enable();
            await drainPlannerToBroker(transport, replies);
            const withheldSegment = replies.slice(segmentStart);
            assert.ok(withheldSegment.some((record) => record.reply["type"] === "resume-reply"), JSON.stringify(withheldSegment).slice(0, 400));
            assert.equal(
                gjsFake.plannerCalls.slice(callsBeforeResume).some((call) => call.method === "DescribeWorld"),
                false,
                "proof capture sent before DisplayConfig settled",
            );

            // A settings change lands while the proof is held:
            // the dirty ticket is set, no flight rides yet.
            intValues.set("gaps-outer", 24);
            fireChanged("gaps-outer");
            await flushMicrotasks();
            assert.equal(
                gjsFake.plannerCalls.slice(callsBeforeResume).some((call) => call.method === "DescribeWorld"),
                false,
                "held settings change forced a capture before DisplayConfig settled",
            );

            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            const grant = segment.find((record) => record.reply["type"] === "resume-reply")?.reply;
            assert.ok(grant !== undefined, JSON.stringify(segment).slice(0, 400));
            const gen2 = grant["gen"] as string;
            const proofReply = segment.find((record) => record.method === "DescribeWorld")?.reply;
            assert.ok(proofReply !== undefined);
            assert.equal(proofReply["ready"], true, `proof refused: ${JSON.stringify(proofReply).slice(0, 600)}`);
            assert.equal(proofReply["gen"], gen2);

            // B1: the wake wait parks immediately on the proof
            // commit above - a pending WaitWorldWake issued after
            // the proof capture, with no native event since the
            // DisplayConfig finish.
            const segmentCalls = gjsFake.plannerCalls.slice(callsBeforeResume);
            const proofCallIndex = segmentCalls.findIndex((call) => call.method === "DescribeWorld");
            assert.ok(proofCallIndex >= 0, "no proof capture issued");
            const waitCalls = segmentCalls.filter((call) => call.method === "WaitWorldWake");
            assert.equal(waitCalls.length, 1, "WaitWorldWake never parked after proof commit");
            assert.equal(waitCalls[0]?.completed, false, "parked wait already settled");
            assert.ok(
                segmentCalls.indexOf(waitCalls[0] as typeof waitCalls[0]) > proofCallIndex,
                "wake wait parked before the proof capture",
            );

            // The held settings change publishes right after the
            // proof commit (bind flight, then the live flight
            // carrying the new full snapshot), still with no
            // native event, and the follow-up capture is ready on
            // the resumed generation.
            const settingsCalls = segmentCalls.filter((call) => call.method === "DiscoverWorld"
                && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "settings");
            assert.equal(settingsCalls.length, 2, JSON.stringify(settingsCalls.map((call) => call.body)).slice(0, 600));
            const liveValues = (JSON.parse(settingsCalls[1]?.body ?? "") as Record<string, unknown>)["values"] as Record<string, unknown>;
            assert.equal(liveValues["outer"], 24);
            assert.ok(
                segmentCalls.indexOf(settingsCalls[1] as typeof settingsCalls[1]) > proofCallIndex,
                "held settings published before the proof commit",
            );
            const settingsRevs = segment.filter((record) => record.reply["type"] === "settings-reply").map((record) => record.reply["rev"]);
            assert.deepEqual(settingsRevs, [
                String(BigInt(grant["settingsRev"] as string) + 1n),
                String(BigInt(grant["settingsRev"] as string) + 2n),
            ]);
            const followupReply = lastCaptureReply(replies);
            assert.equal(followupReply["ready"], true, `follow-up capture not ready: ${JSON.stringify(followupReply).slice(0, 400)}`);
            assert.equal(followupReply["gen"], gen2);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 armed evaluator: lock-time close prunes ordinarily and the proof succeeds on the resumed generation", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const winA = new FakeWindow(211, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(212, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const firstReply = lastCaptureReply(replies);
            assert.equal(firstReply["ready"], true, `first capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
            const gen1 = firstReply["gen"] as string;

            __setSessionLocked(true);
            ext.disable();
            await drainPlannerToBroker(transport, replies);
            const ack = replies.find((record) => record.reply["type"] === "lifecycle-reply");
            assert.ok(ack !== undefined && ack.reply["gen"] === gen1, "suspend hint not acked");

            // Close the homed window during the lock: the fresh
            // enable has no emitted-id history, so the proof rides
            // with empty `closed` over a complete inventory that
            // simply omits it; core prunes the departed lifetime
            // as an ordinary close and the proof succeeds.
            display.windows.splice(display.windows.indexOf(winB), 1);
            const segmentStart = replies.length;
            const callsBeforeResume = gjsFake.plannerCalls.length;
            __setSessionLocked(false);
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            const grant = segment.find((record) => record.reply["type"] === "resume-reply")?.reply;
            assert.ok(grant !== undefined, JSON.stringify(segment).slice(0, 400));
            assert.deepEqual(grant["nativeRoster"], ["w0", "w1"]);
            const calls = gjsFake.plannerCalls.slice(callsBeforeResume);
            const proofIndex = calls.findIndex((call) => call.method === "DescribeWorld");
            assert.ok(proofIndex >= 0, "no proof capture issued");
            const proofBody = JSON.parse(calls[proofIndex]?.body ?? "") as Record<string, unknown>;
            const report = proofBody["report"] as Record<string, unknown>;
            assert.deepEqual(report["closed"], [], "proof fabricated a close it cannot prove");
            assert.deepEqual(((report["windows"] as Array<Record<string, unknown>>).map((row) => row["win"])), ["211"]);
            const proofReply = segment.find((record) => record.method === "DescribeWorld")?.reply;
            assert.ok(proofReply !== undefined);
            assert.equal(proofReply["ready"], true, `proof refused: ${JSON.stringify(proofReply).slice(0, 600)}`);
            assert.equal(proofReply["gen"], grant["gen"]);
            // No fresh handshake follows a successful proof: the
            // resumed generation carries the ordinary close.
            const handshakeAfter = calls.slice(proofIndex + 1).some((call) => call.method === "DiscoverWorld"
                && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "handshake");
            assert.equal(handshakeAfter, false, "successful proof handshook fresh instead of resuming");
            const finalReply = lastCaptureReply(replies);
            assert.equal(finalReply["ready"], true, `post-proof capture not ready: ${JSON.stringify(finalReply).slice(0, 400)}`);
            assert.equal(finalReply["gen"], grant["gen"]);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 armed evaluator: PrepareForSleep retains the binding native-side, stands down asleep, and captures the same generation on wake", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const winA = new FakeWindow(211, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        // Pinned from boot: the survivor whose pin and tiled
        // placement must ride the sleep edge unchanged. winB
        // shares winA's workspace as the ordinary anchor a pin
        // never provides, so the later lock proof can anchor w0.
        winA.onAllWorkspaces = true;
        const winB = new FakeWindow(212, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        const displayConfigFetches = (): number =>
            gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length;
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const firstReply = lastCaptureReply(replies);
            assert.equal(firstReply["ready"], true, `first capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
            const gen1 = firstReply["gen"] as string;
            // One owned async system-bus acquisition + subscription
            // per enable, and no synthetic bootstrap wake fetch.
            assert.equal(gjsFake.logindBusGets.length, 1);
            assert.equal(gjsFake.logindSubs.length, 1);
            assert.equal(gjsFake.logindSubs[0]?.sender, "org.freedesktop.login1");
            assert.equal(gjsFake.logindSubs[0]?.memberName, "PrepareForSleep");
            assert.equal(displayConfigFetches(), 1, "bootstrap issued a synthetic wake fetch");
            bindShortcutLane();
            const wmRemovesAtBind = gjsFake.wmRemoveLog.length;
            // Survivor placement baseline: winA's tiled frame in
            // the last pre-sleep reply must come back identical
            // after the retained wake (pin rides from boot).
            const frame211Pre = (lastCaptureReply(replies)["windows"] as Array<Record<string, unknown>>)
                .find((row) => row["win"] === "211")?.["frame"];
            assert.ok(frame211Pre !== undefined, "pre-sleep reply lacks the survivor frame");

            // Sender authentication is by current UNIQUE owner
            // (real Gio never delivers the well-known name): a
            // wrong unique sender and a stale unique sender while
            // the owner is unknown both fail closed - no fence, no
            // consumption, nothing moves.
            const callsBeforeAuth = gjsFake.plannerCalls.length;
            __firePrepareForSleep(true, ":1.999");
            assert.equal(gjsFake.wmRemoveLog.length, wmRemovesAtBind,
                "sleep edge from a wrong unique sender fenced authority");
            __setLogindOwner(null);
            __firePrepareForSleep(true, ":1.7");
            await flushMicrotasks();
            assert.equal(gjsFake.wmRemoveLog.length, wmRemovesAtBind,
                "sleep edge while logind owner unknown fenced authority");
            assert.equal(gjsFake.plannerCalls.length, callsBeforeAuth);
            __setLogindOwner(":1.7");

            // Sleep start fences synchronously: owned shortcuts
            // release before any await, then nothing moves.
            const callsAtSleep = gjsFake.plannerCalls.length;
            __firePrepareForSleep(true);
            assert.ok(gjsFake.wmRemoveLog.length > wmRemovesAtBind,
                "sleep start did not synchronously release owned shortcuts");
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), false,
                "shortcut lane stayed bound while asleep");
            await flushMicrotasks();
            __flushGlue();
            display.fire("notify::focus-window");
            await flushMicrotasks();
            __flushGlue();
            assert.equal(gjsFake.plannerCalls.length, callsAtSleep,
                "planner traffic moved while asleep (bind/capture/wait/settings)");
            // Duplicate sleep edges coalesce inertly.
            __firePrepareForSleep(true);
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsAtSleep);

            // The world moves during sleep: winB is resized by
            // hand (a live-facts change the wake must observe,
            // not a close: winB anchors winA's workspace for the
            // lock proof below).
            winB.rect = { x: 300, y: 300, width: 150, height: 150 };

            // Wake starts a fresh DisplayConfig fetch; until it
            // positively completes, still no planner traffic. The
            // owner rotates during sleep: the previous unique
            // sender is stale and its wake is inert, only the
            // current owner's wake recovers.
            const fetchesAtWake = displayConfigFetches();
            __setLogindOwner(":1.8");
            __firePrepareForSleep(false, ":1.7");
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesAtWake,
                "wake from a superseded unique owner started recovery");
            assert.equal(gjsFake.plannerCalls.length, callsAtSleep);
            __firePrepareForSleep(false);
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesAtWake + 1, "wake did not fetch fresh DisplayConfig");
            assert.equal(gjsFake.plannerCalls.length, callsAtSleep,
                "bind/capture issued before positive DisplayConfig on wake");
            // Duplicate wakes coalesce: no second fetch, no bind.
            __firePrepareForSleep(false);
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesAtWake + 1);
            assert.equal(gjsFake.plannerCalls.length, callsAtSleep);

            const segmentStart = replies.length;
            const callsBeforeWakeDrain = gjsFake.plannerCalls.length;
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            assert.equal(segment.some((record) => record.reply["type"] === "resume-reply"), false,
                "wake sent a resume instead of capturing the retained generation");
            assert.equal(segment.some((record) => record.reply["type"] === "handshake-reply"), false,
                "wake handshook fresh instead of capturing the retained generation");
            const ready = lastCaptureReply(replies);
            assert.equal(ready["gen"], gen1, "wake capture left the retained generation");
            assert.equal(ready["ready"], true, `wake capture not ready: ${JSON.stringify(ready).slice(0, 600)}`);
            const frame211Post = (ready["windows"] as Array<Record<string, unknown>>)
                .find((row) => row["win"] === "211")?.["frame"];
            assert.deepEqual(frame211Post, frame211Pre, "survivor tiled placement changed across sleep");
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), true,
                "shortcut lane did not rebind after the wake capture");
            // Fresh evidence only: the hand-resized window rides
            // the first post-wake capture at its new rect (report
            // rects are [x, y, w, h] arrays).
            const wakeCall = gjsFake.plannerCalls.slice(callsBeforeWakeDrain)
                .find((call) => call.method === "DescribeWorld" && call.completed);
            assert.ok(wakeCall !== undefined);
            const wakeReport = (JSON.parse(wakeCall.body) as Record<string, unknown>)["report"] as Record<string, unknown>;
            const wakeWins = (wakeReport["windows"] as Array<Record<string, unknown>>).map((row) => row["win"]);
            assert.deepEqual(wakeWins, ["211", "212"], JSON.stringify(wakeWins));
            const movedRow = (wakeReport["windows"] as Array<Record<string, unknown>>).find((row) => row["win"] === "212");
            assert.deepEqual(movedRow?.["rect"], [300, 300, 150, 150]);
            const pinnedRow = (wakeReport["windows"] as Array<Record<string, unknown>>).find((row) => row["win"] === "211");
            assert.equal(pinnedRow?.["sticky"], true, "survivor pin fact lost across sleep");

            // Sleep crosses a locked disable: the retained binding
            // suspends for lock, no logind or adapter state
            // survives, stale signals stay inert, and the
            // re-enable (after this wake) resumes that generation.
            __firePrepareForSleep(true);
            await flushMicrotasks();
            const callsBeforeDisable = gjsFake.plannerCalls.length;
            __setSessionLocked(true);
            ext.disable();
            await flushMicrotasks();
            assert.equal(gjsFake.logindSubs.length, 0, "logind subscription survived disable");
            assert.equal(gjsFake.logindWatches.length, 0, "logind owner watch survived disable");
            const hintCall = gjsFake.plannerCalls.slice(callsBeforeDisable)
                .find((call) => call.method === "DiscoverWorld");
            assert.ok(hintCall !== undefined, "locked disable during sleep sent no lifecycle hint");
            const hintBody = JSON.parse(hintCall.body) as Record<string, unknown>;
            assert.equal(hintBody["type"], "suspend-for-lock");
            assert.equal(hintBody["gen"], gen1);
            await drainPlannerToBroker(transport, replies);
            const callsAfterDisable = gjsFake.plannerCalls.length;
            __firePrepareForSleep(false);
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsAfterDisable, "stale wake after disable moved state");

            const reenableStart = replies.length;
            __setSessionLocked(false);
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            assert.equal(gjsFake.logindSubs.length, 1, "re-enable did not subscribe logind afresh");
            assert.equal(gjsFake.logindWatches.length, 1, "re-enable did not rewatch the logind owner");
            const reenableSegment = replies.slice(reenableStart);
            const reGrant = reenableSegment.find((record) => record.reply["type"] === "resume-reply")?.reply;
            assert.ok(reGrant !== undefined, JSON.stringify(reenableSegment).slice(0, 600));
            assert.equal(reenableSegment.some((record) => record.reply["type"] === "handshake-reply"), false,
                `re-enable handshook fresh instead of resuming the suspended generation: ${JSON.stringify(reenableSegment).slice(0, 1200)}`);
            const reReady = lastCaptureReply(replies);
            assert.equal(reReady["ready"], true, `re-enable capture not ready: ${JSON.stringify(reReady).slice(0, 400)}`);
            assert.equal(reReady["gen"], reGrant["gen"]);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 armed evaluator: first authenticated wake with no preceding sleep edge recovers exactly once", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const winA = new FakeWindow(211, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        // Pinned from boot: the survivor whose pin and tiled
        // placement must ride the sleep edge unchanged.
        winA.onAllWorkspaces = true;
        const winB = new FakeWindow(212, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        const displayConfigFetches = (): number =>
            gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length;
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const firstReply = lastCaptureReply(replies);
            assert.equal(firstReply["ready"], true, `first capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
            const gen1 = firstReply["gen"] as string;
            bindShortcutLane();
            const wmRemovesAtBind = gjsFake.wmRemoveLog.length;

            // Float winA's workspace before the wake: the choice
            // must ride the retained generation afterwards.
            const rowW0 = workspaceRows(firstReply).find((row) => row.bind === "w0");
            assert.ok(rowW0 !== undefined, `native bind w0 missing: ${JSON.stringify(firstReply).slice(0, 400)}`);
            const floated = await pressToggleWorkspaceTiling();
            assert.deepEqual(floated, { op: "toggle-workspace-tiling" });
            await drainPlannerToBroker(transport, replies);
            assert.equal(
                workspaceRows(lastCaptureReply(replies)).find((row) => row.id === rowW0.id)?.mode,
                "floating",
                "pre-wake float toggle did not land",
            );
            const callsAtWake = gjsFake.plannerCalls.length;
            const fetchesAtWake = displayConfigFetches();

            // Enable landed between the logind edges: no true was
            // ever seen in this enable. A wake from a wrong unique
            // sender is no evidence at all - it fences nothing and
            // consumes nothing.
            __firePrepareForSleep(false, ":1.999");
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesAtWake,
                "unauthenticated first wake started a recovery fetch");
            assert.equal(gjsFake.wmRemoveLog.length, wmRemovesAtBind,
                "unauthenticated first wake released shortcuts");
            assert.equal(gjsFake.plannerCalls.length, callsAtWake);

            // The current owner's first wake retires bound
            // authority synchronously (shortcuts release now) and
            // owes a fresh handshake gated on positive config.
            __firePrepareForSleep(false);
            assert.ok(gjsFake.wmRemoveLog.length > wmRemovesAtBind,
                "first authenticated wake did not synchronously release shortcuts");
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesAtWake + 1);
            assert.equal(gjsFake.plannerCalls.length, callsAtWake,
                "bind/capture issued before positive DisplayConfig on first wake");

            // Duplicates coalesce until the next true: no second
            // fetch, no bind, still event-driven on the first.
            __firePrepareForSleep(false);
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesAtWake + 1,
                "duplicate first wake started a second recovery fetch");
            assert.equal(gjsFake.plannerCalls.length, callsAtWake);

            const segmentStart = replies.length;
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            assert.equal(segment.some((record) => record.reply["type"] === "resume-reply"), false,
                "first wake sent a resume instead of capturing the retained generation");
            assert.equal(segment.some((record) => record.reply["type"] === "handshake-reply"), false,
                "first wake handshook fresh instead of capturing the retained generation");
            const ready = lastCaptureReply(replies);
            assert.equal(ready["ready"], true, `first-wake capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
            assert.equal(ready["gen"], gen1);
            assert.equal(workspaceRows(ready).find((row) => row.id === rowW0.id)?.mode, "floating",
                "float choice lost across a wake-without-start");
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    // Shared armed boot for the sleep-composition cases below:
    // ready gen1 under the real broker, parked wait live.
    const bootArmedReady = async (): Promise<{
        ext: OmnitilerExtension;
        manager: FakeManager;
        display: FakeDisplay;
        scope: Record<string, unknown>;
        transport: BrokerEvalTransport;
        replies: BrokerReplyRecord[];
        gen1: string;
        displayConfigFetches: () => number;
    }> => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const winA = new FakeWindow(211, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(212, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        __appearPlanner(":1.42");
        ext.enable();
        completeDisplayConfig();
        await drainPlannerToBroker(transport, replies);
        const firstReply = lastCaptureReply(replies);
        assert.equal(firstReply["ready"], true, `boot capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
        return {
            ext,
            manager,
            display,
            scope,
            transport,
            replies,
            gen1: firstReply["gen"] as string,
            displayConfigFetches: (): number =>
                gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length,
        };
    };

    it("GN5 armed evaluator: displays changed during sleep wake through the monitors gate onto the same generation", async () => {
        const boot = await bootArmedReady();
        const { ext, scope, transport, replies, gen1, displayConfigFetches } = boot;
        try {
            __firePrepareForSleep(true);
            await flushMicrotasks();
            const callsAtSleep = gjsFake.plannerCalls.length;
            // The latch records the signal without moving anything
            // while asleep; the wake replays it through the gate.
            fireMonitorsChanged();
            await flushMicrotasks();
            __flushGlue();
            assert.equal(gjsFake.plannerCalls.length, callsAtSleep,
                "monitors-changed during sleep moved planner traffic");
            const fetchesAtWake = displayConfigFetches();
            __firePrepareForSleep(false);
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesAtWake + 1, "wake did not fetch fresh DisplayConfig");
            assert.equal(gjsFake.plannerCalls.length, callsAtSleep,
                "capture issued before positive DisplayConfig through the monitors gate");
            const segmentStart = replies.length;
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            assert.equal(segment.some((record) => record.reply["type"] === "handshake-reply"), false,
                "monitors-during-sleep wake handshook fresh instead of resuming in place");
            assert.equal(segment.some((record) => record.reply["type"] === "resume-reply"), false,
                "monitors-during-sleep wake sent a resume");
            const ready = lastCaptureReply(replies);
            assert.equal(ready["gen"], gen1);
            assert.equal(ready["ready"], true, `gate-lifted capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    // Planner-service loss/replacement (PLANNER_SERVICE watch):
    // the retained binding fences while asleep and the wake
    // rebinds fresh. The distinct `org.gnome.Shell` trusted-owner
    // watch has its own case below.
    it("GN5 armed evaluator: broker loss while sleeping fences the retained binding and handshakes fresh on wake", async () => {
        const boot = await bootArmedReady();
        const { ext, scope, transport, replies, gen1 } = boot;
        try {
            __firePrepareForSleep(true);
            await flushMicrotasks();
            const callsAtLoss = gjsFake.plannerCalls.length;
            __vanishPlanner();
            __appearPlanner(":1.99");
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(
                gjsFake.plannerCalls.slice(callsAtLoss).some((call) => call.method === "DiscoverWorld"),
                false,
                "owner change while asleep started a bind flight",
            );
            const segmentStart = replies.length;
            __firePrepareForSleep(false);
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            const handshakeReply = segment.find((record) => record.reply["type"] === "handshake-reply")?.reply;
            assert.ok(handshakeReply !== undefined, JSON.stringify(segment).slice(0, 600));
            assert.notEqual(handshakeReply["gen"], gen1);
            const ready = lastCaptureReply(replies);
            assert.equal(ready["ready"], true, `post-loss capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
            assert.equal(ready["gen"], handshakeReply["gen"]);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    // Trusted-owner replacement (PLANNER_TRUSTED_OWNER =
    // `org.gnome.Shell` watch, distinct from PLANNER_SERVICE):
    // seeding the first trusted owner adopts it as the
    // bind-pinned owner; a different owner while asleep fires
    // the trusted-owner-replaced reset fence with no bind
    // traffic asleep, and the wake handshakes fresh. This drives
    // the adapter-side fence only; a broker-side owner epoch
    // change is not simulated by this harness (real
    // selected-owner logic is covered broker-side).
    it("GN5 armed evaluator: trusted Shell owner replacement while sleeping fences the retained binding and handshakes fresh on wake", async () => {
        const boot = await bootArmedReady();
        const { ext, scope, transport, replies, gen1 } = boot;
        try {
            const repliesAtSeed = replies.length;
            fireTrustedShellOwner(":1.50");
            await flushMicrotasks();
            assert.equal(replies.length, repliesAtSeed,
                "first trusted-owner appearance reset the bound session");
            __firePrepareForSleep(true);
            await flushMicrotasks();
            const callsAtReplacement = gjsFake.plannerCalls.length;
            fireTrustedShellOwner(":1.99");
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(
                gjsFake.plannerCalls.slice(callsAtReplacement).some((call) => call.method === "DiscoverWorld"),
                false,
                "trusted-owner replacement while asleep started a bind flight",
            );
            const segmentStart = replies.length;
            __firePrepareForSleep(false);
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            const handshakeReply = segment.find((record) => record.reply["type"] === "handshake-reply")?.reply;
            assert.ok(handshakeReply !== undefined, JSON.stringify(segment).slice(0, 600));
            assert.notEqual(handshakeReply["gen"], gen1);
            const ready = lastCaptureReply(replies);
            assert.equal(ready["ready"], true, `post-replacement capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
            assert.equal(ready["gen"], handshakeReply["gen"]);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 armed evaluator: unlock and re-enable before the wake edge still settle ready", async () => {
        const boot = await bootArmedReady();
        const { ext, scope, transport, replies } = boot;
        try {
            // Sleep, then a locked disable (suspend-for-lock), then
            // unlock/re-enable all before PrepareForSleep(false):
            // the wake lands inside the new enable with no
            // preceding true there and must not strand the bind.
            __firePrepareForSleep(true);
            await flushMicrotasks();
            __setSessionLocked(true);
            ext.disable();
            await drainPlannerToBroker(transport, replies);
            const segmentStart = replies.length;
            __setSessionLocked(false);
            ext.enable();
            __firePrepareForSleep(false);
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            assert.ok(segment.length > 0, "no bind traffic after unlock-before-wake");
            // The in-flight grant adopted across the wake fence
            // settles through the normal lock proof: resumed
            // generation, model binds intact, no fallback.
            const grant = segment.find((record) => record.reply["type"] === "resume-reply")?.reply;
            assert.ok(grant !== undefined, JSON.stringify(segment).slice(0, 600));
            assert.equal(segment.some((record) => record.reply["type"] === "handshake-reply"), false,
                `unlock-before-wake fell back to a fresh handshake: ${JSON.stringify(segment).slice(0, 1200)}`);
            const ready = lastCaptureReply(replies);
            assert.equal(ready["ready"], true,
                `unlock-before-wake capture not ready: ${JSON.stringify(segment).slice(0, 600)}`);
            assert.equal(ready["gen"], grant["gen"], "unlock-before-wake left the resumed generation");
            assert.deepEqual(workspaceRows(ready).map((row) => row.bind).sort(), ["w0", "w1"],
                "retained model binds lost across unlock-before-wake");
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 armed evaluator: a pre-sleep fetch finishing asleep cannot rebaseline the wake topology comparison", async () => {
        const boot = await bootArmedReady();
        const { ext, scope, transport, replies, gen1, displayConfigFetches } = boot;
        try {
            const twoMonitors: Array<readonly [string, string, string, string]> = [
                ["HDMI-1", "ACME", "Mon", "S1"],
                ["DP-1", "ACME", "Mon", "S2"],
            ];
            setMonitorConnectorIndex("DP-1", 0);
            // A recovery fetch goes in flight awake (rows discarded
            // to pending; last-ready signature still names the
            // one-connector topology). Sleep then latches that
            // baseline, and the fetch finishes DURING sleep with
            // changed topology: fence it whole or the wake
            // re-fence would rebaseline from its rows and miss
            // the delta entirely.
            fireMonitorsChanged();
            await flushMicrotasks();
            const fetchesAtSleep = displayConfigFetches();
            __firePrepareForSleep(true);
            await flushMicrotasks();
            const callsAtSleep = gjsFake.plannerCalls.length;
            completeDisplayConfig(twoMonitors);
            await flushMicrotasks();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsAtSleep,
                "asleep fetch completion moved planner traffic");
            assert.equal(displayConfigFetches(), fetchesAtSleep,
                "asleep fetch completion started another fetch");
            __firePrepareForSleep(false);
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesAtSleep + 1, "wake did not fetch fresh DisplayConfig");
            completeDisplayConfig(twoMonitors);
            await flushMicrotasks();
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesAtSleep + 2,
                "wake fetch echoing the asleep rows skipped the topology gate replay");
            assert.equal(gjsFake.plannerCalls.length, callsAtSleep,
                "capture issued before the gate refetch settled");
            const segmentStart = replies.length;
            completeDisplayConfig(twoMonitors);
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            assert.equal(segment.some((record) => record.reply["type"] === "handshake-reply"), false,
                "race wake handshook fresh instead of lifting the gate in place");
            assert.equal(segment.some((record) => record.reply["type"] === "resume-reply"), false,
                "race wake sent a resume");
            const ready = lastCaptureReply(replies);
            assert.equal(ready["gen"], gen1);
            assert.equal(ready["ready"], true, `race gate-lifted capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 armed evaluator: topology delta during sleep without a monitors signal wakes through the gate onto the same generation", async () => {
        const boot = await bootArmedReady();
        const { ext, scope, transport, replies, gen1, displayConfigFetches } = boot;
        try {
            __firePrepareForSleep(true);
            await flushMicrotasks();
            const callsAtSleep = gjsFake.plannerCalls.length;
            const fetchesAtWake = displayConfigFetches();
            // No monitors-changed signal fires: the dock gained a
            // second connector while suspended. Only the fresh
            // DisplayConfig topology comparison can see it.
            __firePrepareForSleep(false);
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesAtWake + 1, "wake did not fetch fresh DisplayConfig");
            const twoMonitors: Array<readonly [string, string, string, string]> = [
                ["HDMI-1", "ACME", "Mon", "S1"],
                ["DP-1", "ACME", "Mon", "S2"],
            ];
            // The fake display still proves one logical monitor:
            // index the new connector onto it (mirrored) so the
            // gate's freshness proof can pass on the refetch.
            setMonitorConnectorIndex("DP-1", 0);
            completeDisplayConfig(twoMonitors);
            await flushMicrotasks();
            await flushMicrotasks();
            // The delta replayed the monitors gate, which
            // refetches under itself: a second fetch is pending
            // and no capture has moved yet.
            assert.equal(displayConfigFetches(), fetchesAtWake + 2,
                "topology delta did not replay the monitors gate fetch");
            assert.equal(gjsFake.plannerCalls.length, callsAtSleep,
                "capture issued before the gate refetch settled");
            const segmentStart = replies.length;
            completeDisplayConfig(twoMonitors);
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            assert.equal(segment.some((record) => record.reply["type"] === "handshake-reply"), false,
                `topology-delta wake handshook fresh instead of lifting the gate in place: ${JSON.stringify(segment.map((r) => [r.method, r.reply["type"], r.reply["kind"], r.reply["ready"]])).slice(0, 800)}`);
            assert.equal(segment.some((record) => record.reply["type"] === "resume-reply"), false,
                "topology-delta wake sent a resume");
            const ready = lastCaptureReply(replies);
            assert.equal(ready["gen"], gen1);
            assert.equal(ready["ready"], true, `gate-lifted capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 armed evaluator: logind owner disappearance while sleeping ends the episode through the wake path", async () => {
        const boot = await bootArmedReady();
        const { ext, scope, transport, replies, gen1, displayConfigFetches } = boot;
        try {
            // Disappearance with no sleep episode standing is not
            // a wake: no fetch, nothing moves.
            const fetchesAwake = displayConfigFetches();
            __setLogindOwner(null);
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesAwake,
                "logind disappearance while awake started a recovery fetch");
            __setLogindOwner(":1.7");
            await flushMicrotasks();

            __firePrepareForSleep(true);
            await flushMicrotasks();
            const callsAtSleep = gjsFake.plannerCalls.length;
            const fetchesAtVanish = displayConfigFetches();
            // The authenticated owner vanishes mid-episode: its
            // matching false can never arrive, so the disappearance
            // itself ends the episode via the existing wake path -
            // exactly one fresh DisplayConfig fetch, no capture
            // before it positively completes.
            __setLogindOwner(null);
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesAtVanish + 1,
                "owner disappearance while sleeping did not start the wake fetch");
            assert.equal(gjsFake.plannerCalls.length, callsAtSleep,
                "bind/capture issued before positive DisplayConfig on disappearance wake");
            // Duplicates coalesce, and the old owner's late false
            // (unauthenticated while the owner is unknown, spent
            // besides) starts nothing.
            __setLogindOwner(null);
            __firePrepareForSleep(false, ":1.7");
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesAtVanish + 1,
                "duplicate disappearance wake started a second fetch");
            const segmentStart = replies.length;
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            assert.equal(segment.some((record) => record.reply["type"] === "handshake-reply"), false,
                "disappearance wake handshook fresh instead of capturing the retained generation");
            assert.equal(segment.some((record) => record.reply["type"] === "resume-reply"), false,
                "disappearance wake sent a resume");
            const ready = lastCaptureReply(replies);
            assert.equal(ready["gen"], gen1);
            assert.equal(ready["ready"], true, `disappearance-wake capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);

            // The replacement owner works normally: its stray false
            // coalesces onto the spent wake, its true starts a new
            // episode, and its false wakes that episode.
            __setLogindOwner(":1.9");
            await flushMicrotasks();
            const fetchesNewOwner = displayConfigFetches();
            __firePrepareForSleep(false);
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesNewOwner,
                "new owner's stray false re-woke a spent episode");
            __firePrepareForSleep(true);
            await flushMicrotasks();
            const callsAtSecondSleep = gjsFake.plannerCalls.length;
            __firePrepareForSleep(false);
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesNewOwner + 1,
                "new owner's true/false episode did not wake");
            assert.equal(gjsFake.plannerCalls.length, callsAtSecondSleep,
                "capture issued before positive DisplayConfig on new owner's wake");
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const ready2 = lastCaptureReply(replies);
            assert.equal(ready2["gen"], gen1);
            assert.equal(ready2["ready"], true, `new-owner wake capture not ready: ${JSON.stringify(ready2).slice(0, 400)}`);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 armed evaluator: ordinary unlocked disable while asleep sends reset, never suspend-for-lock", async () => {
        const boot = await bootArmedReady();
        const { ext, scope, transport } = boot;
        try {
            __firePrepareForSleep(true);
            await flushMicrotasks();
            const callsBeforeDisable = gjsFake.plannerCalls.length;
            // Not locked: a manual disable during sleep must not
            // retain broker state; sleeping is not lock evidence.
            ext.disable();
            await flushMicrotasks();
            const hintCall = gjsFake.plannerCalls.slice(callsBeforeDisable)
                .find((call) => call.method === "DiscoverWorld");
            assert.ok(hintCall !== undefined, "unlocked disable while asleep sent no lifecycle hint");
            const hintBody = JSON.parse(hintCall.body) as Record<string, unknown>;
            assert.equal(hintBody["type"], "reset");
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 armed evaluator: lock-first order resumes by proof after inert sleep edges while disabled", async () => {
        const boot = await bootArmedReady();
        const { ext, scope, transport, replies } = boot;
        try {
            // Locked disable first (suspend-for-lock), then the
            // whole sleep edge pair fires while disabled: inert.
            __setSessionLocked(true);
            ext.disable();
            await drainPlannerToBroker(transport, replies);
            const callsAfterDisable = gjsFake.plannerCalls.length;
            __firePrepareForSleep(true);
            __firePrepareForSleep(false);
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsAfterDisable,
                "sleep edges moved state while disabled");
            const segmentStart = replies.length;
            __setSessionLocked(false);
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            const grant = segment.find((record) => record.reply["type"] === "resume-reply")?.reply;
            assert.ok(grant !== undefined, JSON.stringify(segment).slice(0, 600));
            assert.equal(segment.some((record) => record.reply["type"] === "handshake-reply"), false,
                "lock-first re-enable handshook fresh instead of resuming by proof");
            const ready = lastCaptureReply(replies);
            assert.equal(ready["ready"], true, `lock-first capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
            assert.equal(ready["gen"], grant["gen"]);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 armed evaluator: monitor hotplug gates capture and retains authority when the actual roster is proved", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const winA = new FakeWindow(211, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(212, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const firstReply = lastCaptureReply(replies);
            assert.equal(firstReply["ready"], true, `first capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
            const gen1 = firstReply["gen"] as string;
            assert.deepEqual(workspaceRows(firstReply).map((row) => row.bind).sort(), ["w0", "w1"]);
            assert.deepEqual(
                (firstReply["outputs"] as Array<Record<string, unknown>>).map((row) => row["out"]),
                ["o-HDMI-1"],
                "boot topology is not the single HDMI-1 output",
            );

            // Hotplug gates capture synchronously: while the fresh
            // DisplayConfig is pending (and after it fails), no
            // bind or capture may apply through the old roster
            // and no window setter may move.
            const callsAtHotplug = gjsFake.plannerCalls.length;
            const moveCallsAtHotplug = winA.moveCalls.length + winB.moveCalls.length;
            const displayConfigFetches = (): number =>
                gjsFake.dbusCalls.filter((call) => call.methodName === "GetCurrentState").length;
            const fetchesAtHotplug = displayConfigFetches();
            fireMonitorsChanged();
            await flushMicrotasks();
            display.fire("notify::focus-window");
            await flushMicrotasks();
            __flushGlue();
            assert.equal(gjsFake.plannerCalls.length, callsAtHotplug,
                "planner traffic moved while hotplug DisplayConfig pending");
            assert.equal(winA.moveCalls.length + winB.moveCalls.length, moveCallsAtHotplug,
                "window setter moved while hotplug DisplayConfig pending");
            assert.equal(displayConfigFetches(), fetchesAtHotplug + 1,
                "hotplug did not start exactly one recovery fetch");
            failDisplayConfig();
            await flushMicrotasks();
            // The failed finish must not self-retry: still no bind,
            // no setter, and no second fetch until a genuine
            // structural event re-arms recovery.
            assert.equal(gjsFake.plannerCalls.length, callsAtHotplug,
                "failed DisplayConfig released a bind/capture via the old roster");
            assert.equal(winA.moveCalls.length + winB.moveCalls.length, moveCallsAtHotplug,
                "window setter moved after failed DisplayConfig");
            assert.equal(displayConfigFetches(), fetchesAtHotplug + 1,
                "failed DisplayConfig finish self-triggered a retry fetch");

            // Transient failure recovery: the next genuine
            // structural event (no second hotplug) re-arms exactly
            // one bounded fetch; further structural events while
            // it is pending coalesce onto it, with still no calls
            // or setters until the current config completes.
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(displayConfigFetches(), fetchesAtHotplug + 2,
                "structural event did not re-arm one recovery fetch after transient failure");
            assert.equal(gjsFake.plannerCalls.length, callsAtHotplug,
                "planner traffic moved while re-armed DisplayConfig pending");
            assert.equal(winA.moveCalls.length + winB.moveCalls.length, moveCallsAtHotplug,
                "window setter moved while re-armed DisplayConfig pending");
            display.fire("notify::focus-window");
            display.fire("notify::focus-window");
            await flushMicrotasks();
            __flushGlue();
            assert.equal(displayConfigFetches(), fetchesAtHotplug + 2,
                "structural events while a fetch is pending started extra fetches");
            assert.equal(gjsFake.plannerCalls.length, callsAtHotplug,
                "planner traffic moved while coalesced DisplayConfig pending");

            // The actual roster gains a third workspace.
            manager.workspaces.push(new FakeWorkspace(2));
            // Real topology change alongside the roster change: a
            // second output joins (layout monitors, the
            // connector-to-index join, per-monitor geometry and
            // work area, winB physically on monitor 1) instead of
            // the same single monitor under a workspace signal.
            layoutManager.monitors = [{}, {}];
            display.monitorGeometries = [
                { x: 0, y: 0, width: 1920, height: 1080 },
                { x: 1920, y: 0, width: 1280, height: 1024 },
            ];
            setMonitorConnectorIndex("HDMI-1", 0);
            setMonitorConnectorIndex("DP-1", 1);
            (manager.workspaces[0] as FakeWorkspace).workAreas.set(1, { x: 1920, y: 0, width: 1280, height: 984 });
            winB.monitor = 1;
            const segmentStart = replies.length;
            completeDisplayConfig([
                ["HDMI-1", "ACME", "Mon", "S1"],
                ["DP-1", "ACME", "MonTwo", "S2"],
            ]);
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            assert.equal(segment.some((record) => record.reply["type"] === "resume-reply"), false,
                "hotplug replayed a resume instead of a fresh handshake");
            const handshakes = segment.filter((record) => record.reply["type"] === "handshake-reply");
            assert.equal(handshakes.length, 0, "proved roster recovery started a fresh handshake");
            const ready = lastCaptureReply(replies);
            assert.equal(ready["ready"], true, `hotplug capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
            assert.equal(ready["gen"], gen1);
            assert.deepEqual([...new Set(workspaceRows(ready).map((row) => row.bind))].sort(), ["w0", "w1", "w2"],
                "retained session did not bind the actual post-hotplug roster");
            assert.deepEqual(
                (ready["outputs"] as Array<Record<string, unknown>>).map((row) => row["out"]).sort(),
                ["o-DP-1", "o-HDMI-1"],
                "retained session did not bind the actual two-output topology",
            );
            const hotplugCall = [...gjsFake.plannerCalls].reverse()
                .find((call) => call.method === "DescribeWorld" && call.completed);
            assert.ok(hotplugCall !== undefined);
            const hotplugReport = (JSON.parse(hotplugCall.body) as Record<string, unknown>)["report"] as Record<string, unknown>;
            const hotplugScreens = hotplugReport["screens"] as Array<Record<string, unknown>>;
            assert.equal(hotplugScreens.length, 2, JSON.stringify(hotplugScreens));
            const dpScreen = hotplugScreens.find((row) => row["out"] === "o-DP-1");
            assert.ok(dpScreen !== undefined, JSON.stringify(hotplugScreens));
            assert.deepEqual(dpScreen["full"], [1920, 0, 1280, 1024]);
            assert.deepEqual(dpScreen["work"], [1920, 0, 1280, 984]);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 armed evaluator: planner restart rebinds under a genuinely new process owner with no writes while ownerless", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const winA = new FakeWindow(211, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(212, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        let transport: BrokerEvalTransport | null = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const firstReply = lastCaptureReply(replies);
            assert.equal(firstReply["ready"], true, `first capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
            const gen1 = firstReply["gen"] as string;
            bindShortcutLane();
            const wmRemovesAtBind = gjsFake.wmRemoveLog.length;
            const moveCallsAtBind = winA.moveCalls.length;

            // Owner vanish: local authority fences (shortcuts
            // release), and native events while ownerless issue
            // no planner call and no window write at all.
            const callsAtVanish = gjsFake.plannerCalls.length;
            __vanishPlanner();
            assert.ok(gjsFake.wmRemoveLog.length > wmRemovesAtBind,
                "owner vanish did not release owned shortcuts");
            await flushMicrotasks();
            display.fire("notify::focus-window");
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsAtVanish,
                "planner traffic issued while ownerless");
            assert.equal(winA.moveCalls.length, moveCallsAtBind, "window write landed while ownerless");

            // Genuinely separate broker process + unique owner:
            // the armed handshake replays under the new owner.
            await transport.close();
            transport = BrokerEvalTransport.start({ gnome: true });
            const replies2: BrokerReplyRecord[] = [];
            __appearPlanner(":1.99");
            await drainPlannerToBroker(transport, replies2);
            assert.equal(replies2.some((record) => record.reply["type"] === "resume-reply"), false,
                JSON.stringify(replies2).slice(0, 400));
            const handshakeReply = replies2.find((record) => record.reply["type"] === "handshake-reply")?.reply;
            assert.ok(handshakeReply !== undefined, JSON.stringify(replies2).slice(0, 400));
            assert.notEqual(handshakeReply["gen"], gen1);
            const ready = lastCaptureReply(replies2);
            assert.equal(ready["ready"], true, `restart capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
            assert.equal(ready["gen"], handshakeReply["gen"]);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport?.close();
        }
    });

    it("GN5 armed evaluator: count-mismatched resume refuses resume-unavailable and handshakes fresh", async () => {
        const boot = await gn5BootSuspended();
        try {
            // Causal count mismatch: a third physical workspace
            // appears during the lock, so the resume count (the
            // live roster length) no longer matches the suspended
            // snapshot's two-workspace roster.
            boot.manager.workspaces.push(new FakeWorkspace(2));
            const { segment, calls } = await gn5Reenable(boot);
            const refused = segment.find((record) => record.reply["kind"] === "resume-unavailable")?.reply;
            assert.ok(refused !== undefined, JSON.stringify(segment).slice(0, 600));
            assert.equal(refused["gen"], "");
            const resumeIndex = gn5CallIndex(calls, "resume");
            const handshakeIndex = gn5CallIndex(calls, "handshake");
            assert.ok(resumeIndex >= 0 && handshakeIndex > resumeIndex,
                "count refusal did not fall through to an explicit handshake in the same flight");
            const handshakeReply = gn5HandshakeReply(segment);
            assert.notEqual(handshakeReply["gen"], boot.gen1);
            const ready = lastCaptureReply(boot.replies);
            assert.equal(ready["gen"], handshakeReply["gen"]);
            assert.equal(ready["ready"], true, `post-refusal capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
            assert.deepEqual(workspaceRows(ready).map((row) => row.bind).sort(), ["w0", "w1", "w2"]);
        } finally {
            await gn5Cleanup(boot);
        }
    });

    it("GN5 armed evaluator: capability-mismatched resume refuses resume-unavailable and handshakes fresh", async () => {
        const boot = await gn5BootSuspended();
        try {
            // Causal capability mismatch: flip the dynamic-
            // workspaces Mutter gate during the lock so the
            // resume declaration (nativeDynamicRoster:false)
            // differs from the bound gen1 declaration (true).
            const boundHandshake = gjsFake.plannerCalls.find((call) => {
                if (call.method !== "DiscoverWorld") {
                    return false;
                }
                return (JSON.parse(call.body) as Record<string, unknown>)["type"] === "handshake";
            });
            assert.ok(boundHandshake !== undefined);
            const boundCaps = (JSON.parse(boundHandshake.body) as Record<string, unknown>)["capabilities"] as Record<string, unknown>;
            assert.equal(boundCaps["nativeDynamicRoster"], true);
            gjsFake.mutterBooleans.set("dynamic-workspaces", false);
            const { segment, calls } = await gn5Reenable(boot);
            const resumeIndex = gn5CallIndex(calls, "resume");
            assert.ok(resumeIndex >= 0, "resume was never sent");
            const resumeCaps = (JSON.parse(calls[resumeIndex]?.body ?? "") as Record<string, unknown>)["capabilities"] as Record<string, unknown>;
            assert.equal(resumeCaps["nativeDynamicRoster"], false,
                "resume did not carry the flipped capability declaration");
            const refused = segment.find((record) => record.reply["kind"] === "resume-unavailable")?.reply;
            assert.ok(refused !== undefined, JSON.stringify(segment).slice(0, 600));
            assert.equal(refused["gen"], "");
            const handshakeIndex = gn5CallIndex(calls, "handshake");
            assert.ok(handshakeIndex > resumeIndex,
                "capability refusal did not fall through to an explicit handshake in the same flight");
            const handshakeReply = gn5HandshakeReply(segment);
            assert.notEqual(handshakeReply["gen"], boot.gen1);
            const ready = lastCaptureReply(boot.replies);
            assert.equal(ready["gen"], handshakeReply["gen"]);
            assert.equal(ready["ready"], true, `post-refusal capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
            // Static-roster mode (the flipped gate) carries a
            // trailing non-existent row; the bound live roster is
            // still exactly the two physical workspaces.
            const liveBinds = (ready["workspaces"] as Array<Record<string, unknown>>)
                .filter((row) => row["exist"] === true && row["trailing"] !== true)
                .map((row) => row["bind"] as string)
                .sort();
            assert.deepEqual(liveBinds, ["w0", "w1"]);
        } finally {
            await gn5Cleanup(boot);
        }
    });

    it("GN5 armed evaluator: a window born during lock seals the proof and handshakes fresh", async () => {
        const boot = await gn5BootSuspended();
        try {
            // Born during suspension: no retained home exists for
            // the new window, so the sent proof must seal at core.
            const winBorn = new FakeWindow(213, "App", { x: 0, y: 0, width: 200, height: 200 }, boot.manager.workspaces[0] as WorkspaceLike);
            boot.display.windows.push(winBorn);
            const { segment, calls } = await gn5Reenable(boot);
            const grant = segment.find((record) => record.reply["type"] === "resume-reply")?.reply;
            assert.ok(grant !== undefined, JSON.stringify(segment).slice(0, 600));
            const proofCall = calls.find((call) => call.method === "DescribeWorld");
            assert.ok(proofCall !== undefined, "proof capture was never sent");
            const proofReport = (JSON.parse(proofCall.body) as Record<string, unknown>)["report"] as Record<string, unknown>;
            assert.deepEqual(
                (proofReport["windows"] as Array<Record<string, unknown>>).map((row) => row["win"]).sort(),
                ["211", "212", "213"],
            );
            const proofReply = segment.find((record) => record.method === "DescribeWorld")?.reply;
            assert.ok(proofReply !== undefined);
            assert.equal(proofReply["kind"], "resume-proof-failed", JSON.stringify(proofReply).slice(0, 600));
            const handshakeReply = gn5HandshakeReply(segment);
            assert.notEqual(handshakeReply["gen"], grant["gen"]);
            const ready = lastCaptureReply(boot.replies);
            assert.equal(ready["gen"], handshakeReply["gen"]);
            assert.equal(ready["ready"], true, `post-seal capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
        } finally {
            await gn5Cleanup(boot);
        }
    });

    it("GN5 armed evaluator: a member moved during lock seals the proof on home mismatch and handshakes fresh", async () => {
        const boot = await gn5BootSuspended();
        try {
            // Membership mismatch: winB's retained home is
            // workspace 1, but fresh facts place it on
            // workspace 0 -- the sent proof must seal at core.
            boot.winB.workspace = boot.manager.workspaces[0] as WorkspaceLike;
            const { segment, calls } = await gn5Reenable(boot);
            const grant = segment.find((record) => record.reply["type"] === "resume-reply")?.reply;
            assert.ok(grant !== undefined, JSON.stringify(segment).slice(0, 600));
            const proofCall = calls.find((call) => call.method === "DescribeWorld");
            assert.ok(proofCall !== undefined, "proof capture was never sent");
            const proofReport = (JSON.parse(proofCall.body) as Record<string, unknown>)["report"] as Record<string, unknown>;
            const moved = (proofReport["windows"] as Array<Record<string, unknown>>)
                .find((row) => row["win"] === "212");
            assert.ok(moved !== undefined, JSON.stringify(proofReport["windows"]));
            assert.equal(moved["nativeWs"], "w0", "proof did not ride the moved member's fresh home");
            const proofReply = segment.find((record) => record.method === "DescribeWorld")?.reply;
            assert.ok(proofReply !== undefined);
            assert.equal(proofReply["kind"], "resume-proof-failed", JSON.stringify(proofReply).slice(0, 600));
            const handshakeReply = gn5HandshakeReply(segment);
            assert.notEqual(handshakeReply["gen"], grant["gen"]);
            const ready = lastCaptureReply(boot.replies);
            assert.equal(ready["gen"], handshakeReply["gen"]);
            assert.equal(ready["ready"], true, `post-seal capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
        } finally {
            await gn5Cleanup(boot);
        }
    });

    it("GN5 armed evaluator: a member pinned during lock seals the sent proof and handshakes fresh", async () => {
        const boot = await gn5BootSuspended();
        try {
            // Pin gained during the lock: winA becomes
            // always-on-all-workspaces while locked. No local veto
            // stops the proof: it rides with the readable sticky
            // fact and native home, core seals it (the pin changed
            // under the retained home), and the extension rebinds
            // by explicit fresh handshake.
            boot.winA.alwaysOnAll = true;
            const { segment, calls } = await gn5Reenable(boot);
            const grant = segment.find((record) => record.reply["type"] === "resume-reply")?.reply;
            assert.ok(grant !== undefined, JSON.stringify(segment).slice(0, 600));
            const handshakeIndex = gn5CallIndex(calls, "handshake");
            assert.ok(handshakeIndex >= 0, "no explicit handshake after the sealed proof");
            const proofIndex = calls.findIndex((call) => call.method === "DescribeWorld");
            assert.ok(proofIndex >= 0 && proofIndex < handshakeIndex, "pinned proof was not sent before the handshake");
            const proofBody = JSON.parse(calls[proofIndex]?.body ?? "") as Record<string, unknown>;
            const report = proofBody["report"] as Record<string, unknown>;
            const windows = report["windows"] as Array<Record<string, unknown>>;
            const row = windows.find((window) => window["win"] === "211");
            assert.ok(row !== undefined, "pinned row missing from the proof");
            assert.equal(row["sticky"], true);
            assert.equal(row["nativeWs"], "w0");
            assert.equal(
                segment.some((record) => record.reply["kind"] === "resume-proof-failed"),
                true,
                "core did not seal the pin gained during lock",
            );
            const handshakeReply = gn5HandshakeReply(segment);
            assert.notEqual(handshakeReply["gen"], grant["gen"]);
            const ready = lastCaptureReply(boot.replies);
            assert.equal(ready["gen"], handshakeReply["gen"]);
            assert.equal(ready["ready"], true, `post-seal capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
        } finally {
            await gn5Cleanup(boot);
        }
    });

    it("GN5 armed evaluator: a dropped genuine resume grant is never replayed and handshakes fresh", async () => {
        const boot = await gn5BootSuspended();
        try {
            const segmentStart = boot.replies.length;
            const callsAtSegmentStart = gjsFake.plannerCalls.length;
            __setSessionLocked(false);
            boot.ext.enable();
            completeDisplayConfig();
            let resumeCall: { readonly method: string; readonly body: string } | undefined;
            for (let round = 0; round < 16 && resumeCall === undefined; round += 1) {
                await flushMicrotasks();
                resumeCall = gjsFake.plannerCalls.find((entry) => !entry.completed
                    && entry.method === "DiscoverWorld"
                    && (JSON.parse(entry.body) as Record<string, unknown>)["type"] === "resume");
            }
            assert.ok(resumeCall !== undefined, "resume was never sent");
            // Forward the genuine resume to the real broker (the
            // grant is minted there), then drop it in transport:
            // the client sees unusable bytes and must handshake
            // explicitly -- the test never replays the resume.
            const grantText = await boot.transport.call(resumeCall.method, resumeCall.body);
            const grant = JSON.parse(grantText) as Record<string, unknown>;
            assert.equal(grant["type"], "resume-reply", grantText.slice(0, 400));
            assert.notEqual(grant["gen"], boot.gen1);
            assert.equal(__completeNextPlannerCall("not-a-reply", "DiscoverWorld"), true);
            await flushMicrotasks();
            await drainPlannerToBroker(boot.transport, boot.replies);
            const segment = boot.replies.slice(segmentStart);
            const resumeCalls = gjsFake.plannerCalls.slice(callsAtSegmentStart).filter((call) => call.method === "DiscoverWorld"
                && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "resume");
            assert.equal(resumeCalls.length, 1, "the dropped grant was replayed");
            const handshakeReply = gn5HandshakeReply(segment);
            assert.notEqual(handshakeReply["gen"], grant["gen"]);
            const ready = lastCaptureReply(boot.replies);
            assert.equal(ready["gen"], handshakeReply["gen"]);
            assert.equal(ready["ready"], true, `post-drop capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
        } finally {
            await gn5Cleanup(boot);
        }
    });

    it("GN5 armed evaluator: a sent proof returned unusable malformed retires to an explicit fresh handshake", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const winA = new FakeWindow(211, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(212, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const firstReply = lastCaptureReply(replies);
            assert.equal(firstReply["ready"], true, `first capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
            const gen1 = firstReply["gen"] as string;
            __setSessionLocked(true);
            ext.disable();
            await drainPlannerToBroker(transport, replies);
            assert.ok(replies.some((record) => record.reply["type"] === "lifecycle-reply" && record.reply["gen"] === gen1));

            // Re-enable and forward only up to the sent proof,
            // then answer it with unusable bytes.
            const segmentStart = replies.length;
            __setSessionLocked(false);
            ext.enable();
            completeDisplayConfig();
            for (let round = 0; round < 16; round += 1) {
                await flushMicrotasks();
                const call = gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method !== "WaitWorldWake");
                assert.ok(call !== undefined, "no pending planner call before the proof");
                if (call.method === "DescribeWorld") {
                    break;
                }
                const replyText = await transport.call(call.method, call.body);
                replies.push({ method: call.method, reply: JSON.parse(replyText) as Record<string, unknown> });
                assert.equal(__completeNextPlannerCall(replyText, call.method), true);
            }
            const proofCall = gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method === "DescribeWorld");
            assert.ok(proofCall !== undefined, "resume proof was never sent");
            const grant = replies.slice(segmentStart).find((record) => record.reply["type"] === "resume-reply")?.reply;
            assert.ok(grant !== undefined, JSON.stringify(replies.slice(segmentStart)).slice(0, 400));

            assert.equal(__completeNextPlannerCall("not-a-reply", "DescribeWorld"), true);
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            const segment = replies.slice(segmentStart);
            assert.equal(segment.filter((record) => record.reply["type"] === "resume-reply").length, 1,
                "malformed proof triggered a second resume instead of a fresh handshake");
            const handshakeReply = segment.find((record) => record.reply["type"] === "handshake-reply")?.reply;
            assert.ok(handshakeReply !== undefined,
                `no explicit fresh handshake after malformed proof: ${JSON.stringify(segment).slice(0, 600)}`);
            assert.notEqual(handshakeReply["gen"], grant["gen"]);
            assert.notEqual(handshakeReply["gen"], gen1);
            const ready = lastCaptureReply(replies);
            assert.equal(ready["ready"], true, `post-proof capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
            assert.equal(ready["gen"], handshakeReply["gen"]);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("GN5 armed evaluator: a ready proof fenced by sleep settles locally on the next accepted current capture, with no writes from the discarded reply", async () => {
        const boot = await gn5BootSuspended();
        try {
            const { grant, state } = await gn5HoldProofFlight(boot);
            // The broker evaluates the held proof to a ready reply,
            // but the reply is held at the flight seam: sleep lands
            // first, so the reply arrives fenced and must be
            // discarded whole.
            const proofCall = gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method === "DescribeWorld");
            assert.ok(proofCall !== undefined, "held proof call vanished");
            const proofText = await boot.transport.call(proofCall.method, proofCall.body);
            const proofReply = JSON.parse(proofText) as Record<string, unknown>;
            assert.equal(proofReply["ready"], true, `held proof not ready: ${proofText.slice(0, 400)}`);
            assert.equal(proofReply["gen"], grant["gen"]);
            boot.replies.push({ method: "DescribeWorld", reply: proofReply });
            const movesBefore = boot.winA.moveCalls.length + boot.winB.moveCalls.length;
            const rectsBefore = [boot.winA.rect, boot.winB.rect].map((rect) => ({ ...rect }));
            // Lease unpause lands before the fence, while the
            // proof latch still pauses the lane: settlement alone
            // must release the shortcuts afterwards, with no
            // separate lease event masking the assertion.
            bindShortcutLane();

            __firePrepareForSleep(true);
            await flushMicrotasks();
            const callsAtSleep = gjsFake.plannerCalls.length;
            assert.equal(__completeNextPlannerCall(proofText, "DescribeWorld"), true);
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            // The client consumes a ready proof before runCapture
            // sees the sleep fence, so the client-side gate is open
            // while the producer-local latch still stands: the
            // resume roster stays set, shortcuts stay paused, no
            // waiter parks, and the discarded reply writes nothing.
            assert.equal(state.client?.awaitingProof, false, "client did not consume the fenced ready proof");
            assert.deepEqual(state.resumeRoster, ["w0", "w1"],
                "producer-local resume latch cleared by the discarded fenced proof");
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), false,
                "shortcut lane released by the discarded fenced proof");
            assert.equal(state.waitParked, false, "waiter parked by the discarded fenced proof");
            assert.equal(boot.winA.moveCalls.length + boot.winB.moveCalls.length, movesBefore,
                "discarded proof reply moved a window");
            assert.deepEqual([boot.winA.rect, boot.winB.rect], rectsBefore,
                "discarded proof reply changed a window rect");
            assert.equal(gjsFake.plannerCalls.length, callsAtSleep,
                "planner traffic moved while asleep after the fenced proof");

            // Wake: the positive DisplayConfig finish sends the next
            // current ordinary capture on the retained generation.
            // Until that capture is accepted the local latch, the
            // shortcut pause and the unparked waiter all stand.
            __firePrepareForSleep(false);
            await flushMicrotasks();
            completeDisplayConfig();
            let nextCapture: { readonly completed: boolean; readonly method: string } | undefined;
            for (let round = 0; round < 24 && nextCapture === undefined; round += 1) {
                await flushMicrotasks();
                __flushGlue();
                nextCapture = gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method === "DescribeWorld");
            }
            assert.ok(nextCapture !== undefined, "no post-wake ordinary capture was sent");
            assert.deepEqual(state.resumeRoster, ["w0", "w1"],
                "producer-local latch cleared before the next accepted capture");
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), false,
                "shortcut lane released before the next accepted capture");
            assert.equal(state.waitParked, false,
                "waiter parked before the next accepted capture settled the proof");

            await drainPlannerToBroker(boot.transport, boot.replies);
            const ready = lastCaptureReply(boot.replies);
            assert.equal(ready["gen"], grant["gen"], "post-wake capture left the resumed generation");
            assert.equal(ready["ready"], true, `post-wake capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
            assert.equal(state.resumeRoster, null,
                "next accepted current capture did not clear the producer-local latch");
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.wmBindings.has("omnitiler-toggle-workspace-tiling"), true,
                "shortcut lane stayed paused after the settling capture");
            assert.equal(state.waitParked, true, "settling capture did not repark the waiter");
            assert.ok(
                gjsFake.plannerCalls.some((call) => call.method === "WaitWorldWake" && !call.completed),
                "no pending WaitWorldWake after settlement",
            );
        } finally {
            await gn5Cleanup(boot);
        }
    });

    it("GN5 armed evaluator: a proof refusal fenced by sleep binds nothing while asleep and resolves with exactly one fresh handshake after wake", async () => {
        const boot = await gn5BootSuspended();
        try {
            // Pin gained during the lock seals the sent proof at
            // the real broker, so the held flight's reply refuses.
            boot.winA.alwaysOnAll = true;
            const segmentStart = boot.replies.length;
            const callsBeforeResume = gjsFake.plannerCalls.length;
            const { grant } = await gn5HoldProofFlight(boot);
            const segmentCalls = (): Array<{ readonly method: string; readonly body: string; readonly completed: boolean }> =>
                gjsFake.plannerCalls.slice(callsBeforeResume);
            const handshakeCalls = (): number =>
                segmentCalls().filter((call) => call.method === "DiscoverWorld"
                    && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "handshake").length;
            const proofCall = gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method === "DescribeWorld");
            assert.ok(proofCall !== undefined, "held proof call vanished");
            const proofText = await boot.transport.call(proofCall.method, proofCall.body);
            const proofReply = JSON.parse(proofText) as Record<string, unknown>;
            assert.notEqual(proofReply["ready"], true, `held proof was not refused: ${proofText.slice(0, 400)}`);
            assert.equal(proofReply["kind"], "resume-proof-failed", `held proof refused otherwise: ${proofText.slice(0, 400)}`);
            boot.replies.push({ method: "DescribeWorld", reply: proofReply });

            // Sleep fences the refusal: delivering it asleep must
            // not bind, handshake, capture or park anything.
            __firePrepareForSleep(true);
            await flushMicrotasks();
            const callsAtSleep = gjsFake.plannerCalls.length;
            assert.equal(__completeNextPlannerCall(proofText, "DescribeWorld"), true);
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(handshakeCalls(), 0, "fenced refusal handshook while asleep");
            assert.equal(gjsFake.plannerCalls.length, callsAtSleep,
                "planner traffic moved while asleep after the fenced refusal");

            // Wake plus a positive DisplayConfig makes the refusal
            // eligible exactly once: whether the next attempt
            // re-proves (and refuses again) or handshakes straight
            // away, the episode ends in one fresh handshake on a
            // ready parked generation - never a stuck proof and
            // never a refusal loop.
            __firePrepareForSleep(false);
            await flushMicrotasks();
            assert.equal(handshakeCalls(), 0, "handshake issued before positive DisplayConfig on wake");
            const wakeSegmentStart = boot.replies.length;
            completeDisplayConfig();
            await drainPlannerToBroker(boot.transport, boot.replies);
            assert.equal(handshakeCalls(), 1,
                `fenced refusal resolved with ${handshakeCalls()} handshakes, expected exactly one`);
            const resumeCalls = segmentCalls().filter((call) => call.method === "DiscoverWorld"
                && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "resume");
            assert.equal(resumeCalls.length, 1, "fenced refusal replayed the resume");
            const wakeSegment = boot.replies.slice(wakeSegmentStart);
            const handshakeReply = wakeSegment.find((record) => record.reply["type"] === "handshake-reply")?.reply;
            assert.ok(handshakeReply !== undefined, `no fresh handshake after wake: ${JSON.stringify(wakeSegment).slice(0, 600)}`);
            assert.notEqual(handshakeReply["gen"], grant["gen"]);
            const ready = lastCaptureReply(boot.replies);
            assert.equal(ready["gen"], handshakeReply["gen"]);
            assert.equal(ready["ready"], true, `post-handshake capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
            const state = (boot.ext as unknown as { _state: RuntimeState })._state;
            assert.equal(state.waitParked, true, "waiter never parked after the resolving handshake capture");
            assert.ok(
                gjsFake.plannerCalls.some((call) => call.method === "WaitWorldWake" && !call.completed),
                "no pending WaitWorldWake after resolution",
            );
            assert.ok(boot.replies.slice(segmentStart).length > 0, "segment vanished");
        } finally {
            await gn5Cleanup(boot);
        }
    });

    it("GN5 armed evaluator: a proof refusal fenced by a hotplug gate that expires awake rebinds fresh exactly once with no later native event", async () => {
        const boot = await gn5BootSuspended();
        try {
            // Same sealed proof as the sleep-fenced refusal case,
            // but the fence here is the awake hotplug gate: its
            // expiry (not a wake) is what must ticket the rebind.
            boot.winA.alwaysOnAll = true;
            const callsBeforeResume = gjsFake.plannerCalls.length;
            const { grant, state } = await gn5HoldProofFlight(boot);
            const handshakeCalls = (): number =>
                gjsFake.plannerCalls.slice(callsBeforeResume).filter((call) => call.method === "DiscoverWorld"
                    && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "handshake").length;
            const proofCall = gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method === "DescribeWorld");
            assert.ok(proofCall !== undefined, "held proof call vanished");
            const proofText = await boot.transport.call(proofCall.method, proofCall.body);
            const proofReply = JSON.parse(proofText) as Record<string, unknown>;
            assert.notEqual(proofReply["ready"], true, `held proof was not refused: ${proofText.slice(0, 400)}`);
            assert.equal(proofReply["kind"], "resume-proof-failed", `held proof refused otherwise: ${proofText.slice(0, 400)}`);
            boot.replies.push({ method: "DescribeWorld", reply: proofReply });

            // Monitors-changed fences the in-flight proof and arms
            // the gate. The unchanged coherent DisplayConfig lands
            // while the proof is still in flight, so its
            // noteInvalid can only ticket the capture round, never
            // send one; the gate itself stays armed because no
            // capture has been accepted in the new epoch.
            fireMonitorsChanged();
            await flushMicrotasks();
            assert.equal(state.hotplugPaused, true, "hotplug gate did not arm over the proof flight");
            assert.notEqual(state.hotplugGateTimerId, null, "hotplug gate timer not armed");
            assert.equal(handshakeCalls(), 0, "hotplug fence handshook before gate expiry");
            completeDisplayConfig();
            await flushMicrotasks();
            await flushMicrotasks();
            assert.equal(state.capturePending, true,
                "coherent DisplayConfig finish did not ticket the in-flight capture round");
            assert.equal(state.hotplugPaused, true, "hotplug gate lifted without an accepted capture or expiry");
            assert.equal(handshakeCalls(), 0, "bind started under the standing hotplug gate");

            // Expire the armed gate: expiry lifts the gate in
            // place only - it bumps the fence epoch and tickets
            // the capture round through noteInvalid, but it must
            // not reset the session or queue a bind before the
            // refused reply itself arrives.
            __flushGlue();
            await flushMicrotasks();
            assert.equal(state.hotplugPaused, false, "gate expiry did not lift the hotplug pause");
            assert.equal(state.client?.bound, true, "gate expiry reset the client session before the refusal arrived");
            assert.equal(state.client?.generation, grant["gen"],
                "gate expiry changed the session generation before the refusal arrived");
            assert.equal(state.client?.awaitingProof, true,
                "gate expiry settled the proof before the refusal arrived");
            assert.deepEqual(state.resumeRoster, ["w0", "w1"],
                "gate expiry cleared the producer-local latch before the refusal arrived");
            assert.equal(state.bindQueued, false,
                "gate expiry queued a bind before the refused reply arrived");
            assert.equal(handshakeCalls(), 0,
                "gate expiry handshook before the refused reply arrived");

            // The fenced refusal now lands on the retired epoch:
            // discarded whole, it ends the proof capture, and the
            // queued ticket alone - no later native event - must
            // drain into exactly one fresh handshake.
            assert.equal(__completeNextPlannerCall(proofText, "DescribeWorld"), true);
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(handshakeCalls(), 1,
                "queued ticket did not drain into exactly one fresh handshake after the fenced refusal");
            assert.equal(
                gjsFake.plannerCalls.some((call) => !call.completed && call.method === "DiscoverWorld"
                    && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "handshake"),
                true,
                "ticketed fresh handshake is not in flight after the refusal delivery",
            );

            await drainPlannerToBroker(boot.transport, boot.replies);
            assert.equal(handshakeCalls(), 1,
                `expired-gate refusal resolved with ${handshakeCalls()} handshakes, expected exactly one`);
            const resumeCalls = gjsFake.plannerCalls.slice(callsBeforeResume).filter((call) => call.method === "DiscoverWorld"
                && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "resume");
            assert.equal(resumeCalls.length, 1, "expired-gate refusal replayed the resume");
            const grantIndex = boot.replies.findIndex((record) => record.reply === grant);
            const handshakeReply = boot.replies.slice(grantIndex)
                .find((record) => record.reply["type"] === "handshake-reply")?.reply;
            assert.ok(handshakeReply !== undefined, `no fresh handshake reply: ${JSON.stringify(boot.replies).slice(0, 600)}`);
            assert.notEqual(handshakeReply["gen"], grant["gen"]);
            const ready = lastCaptureReply(boot.replies);
            assert.equal(ready["gen"], handshakeReply["gen"]);
            assert.equal(ready["ready"], true, `post-handshake capture not ready: ${JSON.stringify(ready).slice(0, 400)}`);
            assert.equal(state.waitParked, true, "waiter never parked after the ticketed rebind capture");
            assert.ok(
                gjsFake.plannerCalls.some((call) => call.method === "WaitWorldWake" && !call.completed),
                "no pending WaitWorldWake after resolution",
            );
        } finally {
            await gn5Cleanup(boot);
        }
    });

    it("GN5 armed evaluator: a sleep-fenced pre-ready proof stays pending locally, retries on wake, and a second pre-ready resolves with exactly one fresh handshake", async () => {
        // The real broker settles a sealed proof with a rejection,
        // never an ok pre-ready reply, so this case drives the
        // existing fake-planner seam: a genuine resume grant is
        // minted by hand (closed resume-reply shape) and the proof
        // replies are the harness ready:false captures.
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(2);
        const winA = new FakeWindow(211, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(212, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [winA, winB], winA);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const handshakeCalls = (): number =>
            gjsFake.plannerCalls.filter((call) => call.method === "DiscoverWorld"
                && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "handshake").length;
        const resumeCalls = (): number =>
            gjsFake.plannerCalls.filter((call) => call.method === "DiscoverWorld"
                && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "resume").length;
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await flushMicrotasks();
            const resumeBody = pendingPlannerBody("DiscoverWorld");
            assert.equal(resumeBody["type"], "resume", "first bind did not send the resume arm");
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                type: "resume-reply", v: 4, adapter: resumeBody["adapter"], req: resumeBody["req"],
                gen: "gen-resumed", ready: false, sourceFloor: "0", clock: "1", settingsRev: "0",
                nativeRoster: ["w0", "w1"],
            }), "DiscoverWorld"), true);
            await acceptBaselineSettings();
            const state = (ext as unknown as { _state: RuntimeState })._state;
            assert.equal(state.client?.awaitingProof, true, "hand-minted grant did not leave the client awaiting proof");
            assert.deepEqual(state.resumeRoster, ["w0", "w1"], "producer-local latch not seeded by the grant");

            // The proof capture is in flight at the fake-planner
            // seam. Sleep fences it; the pre-ready reply is then
            // delivered asleep and discarded whole: the client
            // sent nothing ready, so its proof gate stays pending
            // and the local latch stands with it.
            pendingPlannerBody("DescribeWorld");
            __firePrepareForSleep(true);
            await flushMicrotasks();
            const callsAtSleep = gjsFake.plannerCalls.length;
            await acceptCapture({ ready: false });
            __flushGlue();
            await flushMicrotasks();
            assert.equal(state.client?.awaitingProof, true,
                "fenced pre-ready reply settled the client proof gate");
            assert.deepEqual(state.resumeRoster, ["w0", "w1"],
                "fenced pre-ready reply cleared the producer-local latch");
            assert.equal(handshakeCalls(), 0, "fenced pre-ready reply handshook while asleep");
            assert.equal(gjsFake.plannerCalls.length, callsAtSleep,
                "planner traffic moved while asleep after the fenced pre-ready reply");

            // Wake makes the proof eligible again: the next capture
            // is a proof retry on the same generation, never a
            // stuck gate. A second pre-ready now lands unfenced
            // and must retire the proof into exactly one fresh
            // handshake - no resume replay, no retry loop.
            __firePrepareForSleep(false);
            await flushMicrotasks();
            completeDisplayConfig();
            await flushMicrotasks();
            await flushMicrotasks();
            const retryBody = pendingPlannerBody("DescribeWorld");
            assert.equal(retryBody["gen"], "gen-resumed",
                "post-wake eligible capture did not retry the proof on the resumed generation");
            await acceptCapture({ ready: false });
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(handshakeCalls(), 1,
                `second pre-ready resolved with ${handshakeCalls()} handshakes, expected exactly one`);
            assert.equal(resumeCalls(), 1, "refused proof replayed the resume");
            const hsBody = pendingPlannerBody("DiscoverWorld");
            assert.equal(hsBody["type"], "handshake", "retired proof did not bind by fresh handshake");
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                type: "handshake-reply", v: 4, adapter: hsBody["adapter"], req: hsBody["req"],
                gen: "gen-2", ready: false, kind: "",
            }), "DiscoverWorld"), true);
            await acceptBaselineSettings();
            await acceptCapture();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(handshakeCalls(), 1, "fresh handshake looped after the ready capture");
            assert.equal(state.client?.generation, "gen-2", "settled generation is not the fresh handshake");
            assert.equal(state.client?.awaitingProof, false, "client still awaiting proof after settlement");
            assert.equal(state.resumeRoster, null, "producer-local latch survived settlement");
            assert.equal(state.waitParked, true, "waiter never parked after the resolving capture");
            pendingPlannerBody("WaitWorldWake");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("GN5 armed evaluator: disposing during a held refused proof spends no ticketed bind when the held reply is released", async () => {
        const boot = await gn5BootSuspended();
        try {
            boot.winA.alwaysOnAll = true;
            const callsBeforeResume = gjsFake.plannerCalls.length;
            await gn5HoldProofFlight(boot);
            const proofCall = gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method === "DescribeWorld");
            assert.ok(proofCall !== undefined, "held proof call vanished");
            const proofText = await boot.transport.call(proofCall.method, proofCall.body);
            const proofReply = JSON.parse(proofText) as Record<string, unknown>;
            assert.equal(proofReply["kind"], "resume-proof-failed", `held proof refused otherwise: ${proofText.slice(0, 400)}`);
            boot.replies.push({ method: "DescribeWorld", reply: proofReply });

            // Dispose mid-flight (the disable lifecycle reset
            // itself is unrelated to the ticket and not asserted).
            // Releasing the held refusal afterwards must spend no
            // bind, handshake, capture or wait on the dead state.
            boot.ext.disable();
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            const callsAfterDisable = gjsFake.plannerCalls.length;
            assert.equal(__completeNextPlannerCall(proofText, "DescribeWorld"), true);
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsAfterDisable,
                "held refusal released after dispose moved planner traffic");
            const handshakes = gjsFake.plannerCalls.slice(callsBeforeResume).filter((call) => call.method === "DiscoverWorld"
                && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "handshake");
            assert.equal(handshakes.length, 0, "disposed proof flight ticketed a fresh handshake");
        } finally {
            cleanGlobal(boot.scope);
            await boot.transport.close();
        }
    });

    it("live GSettings gaps change publishes one snapshot and retargets broker geometry without rebind or timer", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        // Honest computational settings over mutable stores: every
        // getter answers from these maps and changed::key signals
        // fire by hand, exactly like the real GSettings surface.
        // border-width throws on read: the whole border/underlay
        // group must omit (never guessed) while gaps still publish.
        const boolValues = new Map<string, boolean>([
            ["debug-logging", false],
            ["focus-follows-cursor", false],
            ["workspace-default-tiled", true],
            ["border-enabled", true],
            ["underlay-enabled", true],
        ]);
        const intValues = new Map<string, number>([["gaps-inner", 8], ["gaps-outer", 8]]);
        const doubleValues = new Map<string, number>([
            ["border-gap", 0],
            ["border-radius", 10],
            ["underlay-extension", -1],
        ]);
        const stringValues = new Map<string, string>([
            ["move-same-axis", "group-with-neighbor"],
            ["admission-born-maximized", "tile-on-launch"],
            ["admission-fixed-size", "both-axes-fixed"],
            ["migration-refill", "last-remaining-workspace"],
            ["output-switch-target", "active-output"],
            ["output-fresh-placement", "active-output-last-focused"],
        ]);
        const baseSettings = shortcutSettings();
        const handlers = new Map<number, { readonly signal: string; readonly callback: () => void }>();
        const disconnected: number[] = [];
        let nextHandlerId = 0;
        // Counts snapshot-getter reads only (the four typed
        // getters below): ordinary captures on unchanged settings
        // must not move it after binding.
        let extensionReads = 0;
        gjsFake.settings = {
            get_boolean: (key: string): boolean => {
                extensionReads += 1;
                return boolValues.get(key) ?? false;
            },
            get_int: (key: string): number => {
                extensionReads += 1;
                const value = intValues.get(key);
                if (value === undefined) {
                    throw new Error(`fake settings: no int ${key}`);
                }
                return value;
            },
            get_double: (key: string): number => {
                extensionReads += 1;
                if (key === "border-width") {
                    throw new Error("fake settings: border-width unreadable");
                }
                const value = doubleValues.get(key);
                if (value === undefined) {
                    throw new Error(`fake settings: no double ${key}`);
                }
                return value;
            },
            get_string: (key: string): string => {
                extensionReads += 1;
                const value = stringValues.get(key);
                if (value === undefined) {
                    throw new Error(`fake settings: no string ${key}`);
                }
                return value;
            },
            get_strv: (key: string): string[] => baseSettings.get_strv(key),
            connect: (signal: string, callback: (...args: never[]) => void): number => {
                nextHandlerId += 1;
                handlers.set(nextHandlerId, { signal, callback: callback as () => void });
                return nextHandlerId;
            },
            disconnect: (id: number): void => {
                disconnected.push(id);
                handlers.delete(id);
            },
        };
        const fireChanged = (key: string): void => {
            for (const handler of [...handlers.values()]) {
                if (handler.signal === `changed::${key}`) {
                    handler.callback();
                }
            }
        };
        const manager = new FakeManager(1);
        const win = new FakeWindow(301, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        const settingsBodies = (): Array<Record<string, unknown>> => gjsFake.plannerCalls
            .filter((call) => call.method === "DiscoverWorld")
            .map((call) => JSON.parse(call.body) as Record<string, unknown>)
            .filter((body) => body["type"] === "settings");
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const firstReply = lastCaptureReply(replies);
            assert.equal(firstReply["ready"], true, `boot capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
            const gen1 = firstReply["gen"] as string;
            // Boot published the complete snapshot in one flight:
            // schema gaps, the gate-derived shared mode (mutter
            // workspaces-only-on-primary=false above), no warp, and
            // no border group (border-width unreadable).
            const bootSettings = settingsBodies();
            assert.equal(bootSettings.length, 1, JSON.stringify(bootSettings).slice(0, 400));
            const bootValues = bootSettings[0]?.["values"] as Record<string, unknown>;
            assert.equal(bootValues["gap"], 8);
            assert.equal(bootValues["outer"], 8);
            assert.equal(bootValues["mode"], "shared");
            assert.equal("cursorWarp" in bootValues, false);
            assert.equal("borderWidth" in bootValues, false);
            assert.deepEqual(win.rect, { x: 8, y: 8, width: 1904, height: 1024 });

            // Ordinary native capture (structural focus event) on
            // unchanged settings: the capture really runs against
            // the real broker, but no snapshot getter is read -
            // the cached snapshot keys equal with no dirty ticket.
            const readsAfterBoot = extensionReads;
            const capturesAfterBoot = replies.filter((record) => record.method === "DescribeWorld").length;
            display.fire("notify::focus-window");
            await drainPlannerToBroker(transport, replies);
            assert.ok(
                replies.filter((record) => record.method === "DescribeWorld").length > capturesAfterBoot,
                "ordinary capture never reached the broker",
            );
            assert.equal(lastCaptureReply(replies)["gen"], gen1);
            assert.equal(extensionReads, readsAfterBoot, "ordinary capture re-read extension GSettings");

            // Live change: both gap keys move, both signals fire.
            // One serialized snapshot flight must carry both new
            // values to the real broker, whose next capture retargets
            // the window to the new outer inset - same generation,
            // no fresh handshake, no timer source anywhere.
            const handshakesBefore = replies.filter((record) => record.reply["type"] === "handshake-reply").length;
            intValues.set("gaps-outer", 24);
            intValues.set("gaps-inner", 16);
            fireChanged("gaps-outer");
            fireChanged("gaps-inner");
            await drainPlannerToBroker(transport, replies);
            const liveSettings = settingsBodies();
            assert.equal(liveSettings.length, bootSettings.length + 1, JSON.stringify(liveSettings).slice(0, 600));
            const liveValues = liveSettings[liveSettings.length - 1]?.["values"] as Record<string, unknown>;
            assert.equal(liveValues["gap"], 16);
            assert.equal(liveValues["outer"], 24);
            assert.equal(liveValues["mode"], "shared");
            assert.equal(
                Number(liveSettings[liveSettings.length - 1]?.["rev"]),
                Number(bootSettings[0]?.["rev"]) + 1,
            );
            const afterReply = lastCaptureReply(replies);
            assert.equal(afterReply["ready"], true, `live capture not ready: ${JSON.stringify(afterReply).slice(0, 400)}`);
            assert.equal(afterReply["gen"], gen1, "settings change rebound the generation");
            assert.equal(
                replies.filter((record) => record.reply["type"] === "handshake-reply").length,
                handshakesBefore,
                "settings change caused a fresh handshake",
            );
            assert.deepEqual(win.rect, { x: 24, y: 24, width: 1872, height: 992 });
            assert.equal(gjsFake.glueQueue.every((entry) => entry.kind === "idle"), true);

            // Edit while a settings flight is pending: the
            // in-flight snapshot (outer 40) publishes first, the
            // mid-flight edit (outer 48) re-dirties the ticket and
            // publishes next - latest wins, in wire order, still
            // the same generation, no spin.
            const settingsBeforePending = settingsBodies().length;
            intValues.set("gaps-outer", 40);
            fireChanged("gaps-outer");
            await flushMicrotasks();
            const pending = pendingPlannerBody("DiscoverWorld");
            assert.equal((pending["values"] as Record<string, unknown>)["outer"], 40);
            intValues.set("gaps-outer", 48);
            intValues.set("gaps-inner", 20);
            fireChanged("gaps-outer");
            fireChanged("gaps-inner");
            await drainPlannerToBroker(transport, replies);
            const allSettings = settingsBodies();
            assert.equal(allSettings.length, settingsBeforePending + 2, JSON.stringify(allSettings).slice(0, 600));
            assert.equal((allSettings[settingsBeforePending]?.["values"] as Record<string, unknown>)["outer"], 40);
            const latestValues = allSettings[allSettings.length - 1]?.["values"] as Record<string, unknown>;
            assert.equal(latestValues["outer"], 48);
            assert.equal(latestValues["gap"], 20);
            assert.equal(
                Number(allSettings[allSettings.length - 1]?.["rev"]),
                Number(allSettings[settingsBeforePending]?.["rev"]) + 1,
            );
            const pendingReply = lastCaptureReply(replies);
            assert.equal(pendingReply["gen"], gen1);
            assert.equal(pendingReply["ready"], true, `pending-edit capture not ready: ${JSON.stringify(pendingReply).slice(0, 400)}`);
            assert.deepEqual(win.rect, { x: 48, y: 48, width: 1824, height: 944 });

            // A host-local appearance key repaints in place only:
            // the handler exists, but it schedules no capture, no
            // settings publication and no bind.
            assert.equal([...handlers.values()].some((handler) => handler.signal === "changed::border-color"), true);
            const callsBeforeLocal = gjsFake.plannerCalls.length;
            const settingsBeforeLocal = settingsBodies().length;
            fireChanged("border-color");
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsBeforeLocal);
            assert.equal(settingsBodies().length, settingsBeforeLocal);

            // Disable disconnects the settings handlers: a later
            // signal (handlers gone) publishes and captures nothing.
            const gapsHandlerIds = [...handlers.entries()]
                .filter(([, handler]) => handler.signal === "changed::gaps-outer")
                .map(([id]) => id);
            assert.ok(gapsHandlerIds.length > 0, "gaps-outer changed handler never connected");
            const borderHandlerIds = [...handlers.entries()]
                .filter(([, handler]) => handler.signal === "changed::border-color")
                .map(([id]) => id);
            assert.ok(borderHandlerIds.length > 0, "border-color changed handler never connected");
            ext.disable();
            await drainPlannerToBroker(transport, replies);
            for (const id of gapsHandlerIds) {
                assert.ok(disconnected.includes(id), `gaps handler ${id} not disconnected at disable`);
            }
            for (const id of borderHandlerIds) {
                assert.ok(disconnected.includes(id), `border-color handler ${id} not disconnected at disable`);
            }
            const callsAfterDisable = gjsFake.plannerCalls.length;
            intValues.set("gaps-outer", 40);
            fireChanged("gaps-outer");
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsAfterDisable);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("mid-run settings generation-mismatch dispatches a fresh binder under the same owner", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        // Live boolean record: set_boolean fires changed::key
        // synchronously into the real signal wiring, exactly like
        // the live GSettings case above.
        gjsFake.settings = shortcutSettings({}, { "workspace-default-tiled": true });
        const manager = new FakeManager(1);
        const win = new FakeWindow(301, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        const settingsBodies = (): Array<Record<string, unknown>> => gjsFake.plannerCalls
            .filter((call) => call.method === "DiscoverWorld")
            .map((call) => JSON.parse(call.body) as Record<string, unknown>)
            .filter((body) => body["type"] === "settings");
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const firstReply = lastCaptureReply(replies);
            assert.equal(firstReply["ready"], true, `boot capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
            const gen1 = firstReply["gen"] as string;
            const bootSettings = settingsBodies();
            assert.equal(bootSettings.length, 1, JSON.stringify(bootSettings).slice(0, 400));
            assert.equal((bootSettings[0]?.["values"] as Record<string, unknown>)["defaultTiled"], true);
            const handshakesBefore = replies.filter((record) => record.reply["type"] === "handshake-reply").length;

            // Mid-run edit: the changed signal dirties the ticket
            // and the next capture reads fresh, sees the diverged
            // snapshot, and publishes it on the same generation.
            const settings = gjsFake.settings;
            assert.ok(settings !== null && typeof settings.set_boolean === "function", "fake settings cannot fire changed::key");
            settings.set_boolean("workspace-default-tiled", false);
            await flushMicrotasks();
            const pending = pendingPlannerBody("DiscoverWorld");
            assert.equal(pending["type"], "settings", JSON.stringify(pending).slice(0, 400));
            assert.equal(pending["gen"], gen1, "the mid-run publication must ride the bound generation");
            assert.equal((pending["values"] as Record<string, unknown>)["defaultTiled"], false);
            assert.equal(
                Number(pending["rev"]),
                Number(bootSettings[0]?.["rev"]) + 1,
                "the mid-run publication continues the generation revision chain",
            );
            // The broker answers the settings flight with the
            // verified bound-generation mismatch (strict five-key
            // setup envelope): the client resets under the SAME
            // local settings generation, so the publish lane
            // reports the causal mismatch, not a generic loss.
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                v: 4,
                outcome: "rejected",
                kind: "generation-mismatch",
                message: "stale generation",
                gen: gen1,
            }), "DiscoverWorld"), true);
            await flushMicrotasks();
            await flushMicrotasks();
            // No native event, window change, or owner edge
            // follows: the causal mismatch alone must dispatch
            // the explicit fresh binder (a fresh handshake) -
            // a generic "lost" outcome would stand down unbound
            // until the next native event.
            const hs = pendingPlannerBody("DiscoverWorld");
            assert.equal(hs["type"], "handshake", `settings mismatch must dispatch a fresh handshake: ${JSON.stringify(hs).slice(0, 400)}`);
            // The binder completes against the real broker with
            // no further stimulus: fresh generation, the dirty
            // value republished, and a ready capture.
            await drainPlannerToBroker(transport, replies);
            assert.equal(
                replies.filter((record) => record.reply["type"] === "handshake-reply").length,
                handshakesBefore + 1,
                "exactly one fresh handshake must follow the mismatch",
            );
            const reboundSettings = settingsBodies();
            assert.equal(reboundSettings.length, bootSettings.length + 2, JSON.stringify(reboundSettings).slice(0, 600));
            assert.equal((reboundSettings[reboundSettings.length - 1]?.["values"] as Record<string, unknown>)["defaultTiled"], false);
            const afterReply = lastCaptureReply(replies);
            assert.equal(afterReply["ready"], true, `rebound capture not ready: ${JSON.stringify(afterReply).slice(0, 400)}`);
            assert.notEqual(afterReply["gen"], gen1, "the fresh binder must mint a new generation");
            assert.equal(gjsFake.settings?.get_boolean("workspace-default-tiled"), false);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("settings generation-mismatch with a queued capture ticket under an in-flight bind spends exactly one bind budget", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings({}, { "workspace-default-tiled": true });
        const manager = new FakeManager(1);
        const win = new FakeWindow(302, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const firstReply = lastCaptureReply(replies);
            assert.equal(firstReply["ready"], true, `boot capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
            const gen1 = firstReply["gen"] as string;
            const state = (ext as unknown as { _state: RuntimeState })._state;
            assert.ok(state !== null && typeof state === "object", "live state missing after boot");

            // The mid-run settings flight is in flight when a
            // second event queues a capture ticket behind it:
            // the ticket is the only owed work, spent when the
            // running capture exits.
            const settings = gjsFake.settings;
            assert.ok(settings !== null && typeof settings.set_boolean === "function", "fake settings cannot fire changed::key");
            settings.set_boolean("workspace-default-tiled", false);
            await flushMicrotasks();
            const pending = pendingPlannerBody("DiscoverWorld");
            assert.equal(pending["type"], "settings", JSON.stringify(pending).slice(0, 400));
            assert.equal(pending["gen"], gen1);
            settings.set_boolean("workspace-default-tiled", true);
            await flushMicrotasks();
            assert.equal(state.captureInFlight, true, "first capture left its settings flight");
            assert.equal(state.capturePending, true, "second event queued no capture ticket behind the flight");

            const callsBeforeBind = gjsFake.plannerCalls.length;
            const handshakeAttempts = (): number => gjsFake.plannerCalls.slice(callsBeforeBind)
                .filter((call) => call.method === "DiscoverWorld"
                    && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "handshake")
                .length;
            // The verified mismatch: the client resets, the
            // settings lane dispatches the binder immediately,
            // and the exiting capture's finally sees its queued
            // ticket against the now-unbound client.
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                v: 4,
                outcome: "rejected",
                kind: "generation-mismatch",
                message: "stale generation",
                gen: gen1,
            }), "DiscoverWorld"), true);
            await flushMicrotasks();
            await flushMicrotasks();
            assert.equal(state.bindInFlight, true, "mismatch did not dispatch the immediate binder");
            assert.equal(pendingPlannerBody("DiscoverWorld")["type"], "handshake");

            // The planner refuses every handshake: one bind run
            // is one budget of MAX_BIND_ATTEMPTS handshakes. The
            // ticket spent by the exiting capture was owed to
            // that same run, never a second queued run behind it.
            for (let refuse = 0; refuse < MAX_BIND_ATTEMPTS * 4; refuse += 1) {
                await flushMicrotasks();
                const pendingHandshake = gjsFake.plannerCalls.find(
                    (call) => !call.completed && call.method === "DiscoverWorld",
                );
                if (pendingHandshake === undefined) {
                    break;
                }
                assert.equal(
                    (JSON.parse(pendingHandshake.body) as Record<string, unknown>)["type"],
                    "handshake",
                    "planner call after the mismatch is not a handshake leg",
                );
                assert.equal(__completeNextPlannerCall("not-a-reply", "DiscoverWorld"), true);
            }
            await flushMicrotasks();
            await flushMicrotasks();
            assert.equal(
                handshakeAttempts(),
                MAX_BIND_ATTEMPTS,
                "queued capture ticket queued a second bind run behind the in-flight mismatch binder",
            );
            assert.equal(state.bindInFlight, false, "bind flight still running after exhaustion");
            assert.equal(state.bindQueued, false, "exhausted mismatch binder left a queued follow-up run");
            assert.equal(state.capturePending, false, "capture ticket survived bind exhaustion");

            // No delayed scheduled work re-drives a bind after
            // exhaustion: two glue turns dispatch nothing.
            const callsAfterExhaustion = gjsFake.plannerCalls.length;
            __flushGlue();
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(
                gjsFake.plannerCalls.length,
                callsAfterExhaustion,
                "delayed scheduled work dispatched a planner call after bind exhaustion",
            );
            assert.equal(handshakeAttempts(), MAX_BIND_ATTEMPTS);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("queued capture ticket under an independent in-flight bind queues no follow-up when that bind succeeds", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings({}, { "workspace-default-tiled": true });
        const manager = new FakeManager(1);
        const win = new FakeWindow(303, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            const firstReply = lastCaptureReply(replies);
            assert.equal(firstReply["ready"], true, `boot capture not ready: ${JSON.stringify(firstReply).slice(0, 400)}`);
            const gen1 = firstReply["gen"] as string;
            const state = (ext as unknown as { _state: RuntimeState })._state;
            assert.ok(state !== null && typeof state === "object", "live state missing after boot");

            // Same held settings flight and queued ticket as the
            // exhaustion case above, but the binder the mismatch
            // dispatched is independent of the exiting capture:
            // it pumps its own capture on success, so the ticket
            // must queue nothing behind it.
            const settings = gjsFake.settings;
            assert.ok(settings !== null && typeof settings.set_boolean === "function", "fake settings cannot fire changed::key");
            settings.set_boolean("workspace-default-tiled", false);
            await flushMicrotasks();
            assert.equal(pendingPlannerBody("DiscoverWorld")["type"], "settings");
            settings.set_boolean("workspace-default-tiled", true);
            await flushMicrotasks();
            assert.equal(state.captureInFlight, true, "first capture left its settings flight");
            assert.equal(state.capturePending, true, "second event queued no capture ticket behind the flight");

            const callsBeforeBind = gjsFake.plannerCalls.length;
            const handshakeAttempts = (): number => gjsFake.plannerCalls.slice(callsBeforeBind)
                .filter((call) => call.method === "DiscoverWorld"
                    && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "handshake")
                .length;
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                v: 4,
                outcome: "rejected",
                kind: "generation-mismatch",
                message: "stale generation",
                gen: gen1,
            }), "DiscoverWorld"), true);
            await flushMicrotasks();
            await flushMicrotasks();
            assert.equal(state.bindInFlight, true, "mismatch did not dispatch the immediate binder");
            assert.equal(pendingPlannerBody("DiscoverWorld")["type"], "handshake");
            // The discriminating assertion, before the handshake
            // is accepted: a queued flag here would drain a
            // redundant second bind run after this one lands,
            // even though the drain's healthy-client check would
            // then skip it silently.
            assert.equal(state.bindQueued, false, "exiting capture queued a follow-up behind the independent in-flight bind");
            assert.equal(state.capturePending, false, "ticket not spent by the exiting capture");

            await drainPlannerToBroker(transport, replies);
            assert.equal(handshakeAttempts(), 1, "independent successful bind ran more than one handshake");
            assert.equal(state.bindInFlight, false, "bind flight still running after success");
            assert.equal(state.bindQueued, false, "successful bind left a queued follow-up run");
            const afterReply = lastCaptureReply(replies);
            assert.equal(afterReply["ready"], true, `rebound capture not ready: ${JSON.stringify(afterReply).slice(0, 400)}`);
            assert.notEqual(afterReply["gen"], gen1, "the independent binder must mint a new generation");
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("generation-mismatch in the binder-owned first capture queues exactly one follow-up bind run", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings({}, { "workspace-default-tiled": true });
        const manager = new FakeManager(1);
        const win = new FakeWindow(304, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            completeDisplayConfig();
            await flushMicrotasks();
            // Handshake+settings legs accepted by hand: the
            // binder now awaits its own first capture
            // (binder-owned), sent but uncompleted.
            await acceptPlannerBind();
            await flushMicrotasks();
            const state = (ext as unknown as { _state: RuntimeState })._state;
            assert.ok(state !== null && typeof state === "object", "live state missing after bind");
            assert.equal(state.bindInFlight, true, "binder is not awaiting its first capture");
            assert.equal(state.captureInFlight, true, "binder-owned first capture not in flight");
            const firstCapture = pendingPlannerBody("DescribeWorld");

            // Queue a capture ticket behind the binder-owned
            // flight, then answer that flight with the verified
            // bound generation-mismatch.
            const settings = gjsFake.settings;
            assert.ok(settings !== null && typeof settings.set_boolean === "function", "fake settings cannot fire changed::key");
            settings.set_boolean("workspace-default-tiled", false);
            await flushMicrotasks();
            assert.equal(state.capturePending, true, "event queued no ticket behind the binder-owned capture");
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                v: 4,
                outcome: "rejected",
                kind: "generation-mismatch",
                message: "generation mismatch",
                gen: firstCapture["gen"],
                source: firstCapture["source"] ?? "",
                nativeInvalid: firstCapture["nativeInvalid"] ?? "0",
                clock: "12",
                gestureAssoc: null,
                gestureSettledAssoc: null,
            }), "DescribeWorld"), true);
            await flushMicrotasks();
            await flushMicrotasks();
            // The mismatch handler queued exactly one follow-up
            // behind the binder that owns this capture (the
            // binder cannot pump a capture it is still awaiting),
            // and that follow-up is now the pending handshake.
            assert.equal(pendingPlannerBody("DiscoverWorld")["type"], "handshake", "no follow-up handshake pending after the binder-owned mismatch");

            // Refuse every follow-up handshake: exactly one
            // follow-up run is one budget, never two.
            const followupStart = gjsFake.plannerCalls.findIndex(
                (call) => call.method === "DiscoverWorld"
                    && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "handshake"
                    && !call.completed,
            );
            assert.notEqual(followupStart, -1, "follow-up handshake not found");
            for (let refuse = 0; refuse < MAX_BIND_ATTEMPTS * 4; refuse += 1) {
                await flushMicrotasks();
                const pendingHandshake = gjsFake.plannerCalls.find(
                    (call) => !call.completed && call.method === "DiscoverWorld",
                );
                if (pendingHandshake === undefined) {
                    break;
                }
                assert.equal(
                    (JSON.parse(pendingHandshake.body) as Record<string, unknown>)["type"],
                    "handshake",
                    "planner call after the binder-owned mismatch is not a handshake leg",
                );
                assert.equal(__completeNextPlannerCall("not-a-reply", "DiscoverWorld"), true);
            }
            await flushMicrotasks();
            await flushMicrotasks();
            const followupHandshakes = gjsFake.plannerCalls.slice(followupStart)
                .filter((call) => call.method === "DiscoverWorld"
                    && (JSON.parse(call.body) as Record<string, unknown>)["type"] === "handshake").length;
            assert.equal(
                followupHandshakes,
                MAX_BIND_ATTEMPTS,
                "binder-owned mismatch queued more than one follow-up bind run",
            );
            assert.equal(state.bindInFlight, false, "bind flight still running after follow-up exhaustion");
            assert.equal(state.bindQueued, false, "follow-up exhaustion left another queued bind run");
            assert.equal(state.capturePending, false, "capture ticket survived follow-up exhaustion");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("tears down and rethrows when enable fails before pager attach, and a following enable succeeds", () => {
        gjsFake.reset();
        __resetMain();
        gjsFake.wayland = true;
        gjsFake.waylandPresent = true;
        gjsFake.settings = shortcutSettings({}, { "top-bar-pager": true, "replace-activities-button": true });
        gjsFake.pagerSurfacePresent = true;
        const manager = new FakeManager(1);
        const win = new FakeWindow(92, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            // Boundary fault: extensionStringTriIn reads typeof
            // settings.get_string outside its try, so a throwing
            // property getter propagates out of
            // refreshStateAppearance - after the debug gate is
            // wired, before pager construction and the old guard.
            const settings = gjsFake.settings;
            assert.ok(settings !== null, "fake settings installed");
            const fault = new Error("early enable failed");
            const originalConnect = settings.connect;
            const originalDisconnect = settings.disconnect;
            const originalGetString = settings.get_string;
            let debugHandlerId = -1;
            const disconnected: number[] = [];
            settings.connect = (signal: string, callback: (...args: never[]) => void): number => {
                const id = originalConnect.call(settings, signal, callback);
                if (signal === "changed::debug-logging") {
                    debugHandlerId = id;
                }
                return id;
            };
            settings.disconnect = (id: number): void => {
                disconnected.push(id);
                originalDisconnect.call(settings, id);
            };
            Object.defineProperty(settings, "get_string", {
                configurable: true,
                get(): never {
                    throw fault;
                },
            });
            assert.throws(() => ext.enable(), (error: unknown): boolean => error === fault);
            const internal = ext as unknown as { _state: unknown };
            assert.equal(internal._state, null, "state cleared on early abort");
            assert.notEqual(debugHandlerId, -1, "debug gate was wired");
            assert.equal(disconnected.includes(debugHandlerId), true, "debug gate disconnected on early abort");
            Object.defineProperty(settings, "get_string", {
                configurable: true,
                enumerable: true,
                writable: true,
                value: originalGetString,
            });
            settings.connect = originalConnect;
            settings.disconnect = originalDisconnect;
            ext.enable();
            assert.notEqual(internal._state, null, "re-enable produced live state");
            ext.disable();
            assert.equal(internal._state, null, "re-enable torn down by disable");
        } finally {
            ext.disable();
            __setPagerSurfacePresent(false);
            cleanGlobal(scope);
        }
    });
});

// Deferred-commit broker trials: native Wayland windows whose
// move_resize_frame only sends a configure. The first layout size
// write reports readback null so core holds transiently instead of
// learning the pre-commit dimensions as a minimum; a refused
// shrink matures to real readback after core's 500 ms transient
// window (the broker clock is wall-clock here, so the refusal
// trial waits it out). Retirement runs through real entrypoints:
// unmanaged, disable/enable, and generation reset.
describe("deferred-commit Wayland resize through the real broker", () => {
    const WAYLAND = Meta.WindowClientType.WAYLAND;

    function attemptsSince(start: number, win: FakeWindow): WorldFrameAttempt[] {
        return gjsFake.plannerCalls.slice(start)
            .filter((call) => call.method === "DescribeWorld")
            .flatMap((call) => {
                const { report } = JSON.parse(call.body) as {
                    report: { propertyAttempts: Array<WorldFrameAttempt & { kind: string }> };
                };
                return report.propertyAttempts.filter((row) => row.kind === "frame" && row.win === String(win.get_stable_sequence()));
            });
    }

    function replyFrames(reply: Record<string, unknown>, win: string): Array<Record<string, unknown>> {
        const rows = reply["windows"];
        assert.ok(Array.isArray(rows), `windows missing in reply: ${JSON.stringify(reply).slice(0, 300)}`);
        return (rows as Array<Record<string, unknown>>).filter((row) => row["win"] === win);
    }

    async function bootBroker(ext: OmnitilerExtension, transport: BrokerEvalTransport, replies: BrokerReplyRecord[]): Promise<void> {
        __appearPlanner(":1.42");
        ext.enable();
        completeDisplayConfig();
        await drainPlannerToBroker(transport, replies);
        assert.equal(lastCaptureReply(replies)["ready"], true, `boot not ready: ${JSON.stringify(lastCaptureReply(replies)).slice(0, 300)}`);
        bindShortcutLane();
        await flushMicrotasks();
    }

    // Focus through the real focus path: Mutter focus plus the
    // notify signal the capture wiring already listens to.
    async function focusWindow(display: FakeDisplay, win: FakeWindow): Promise<void> {
        display.focus = win;
        display.fire("notify::focus-window");
        await flushMicrotasks();
    }

    it("slow Wayland commit settles without a false floor moving siblings, then a refusal learns its minimum", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const ws = manager.workspaces[0] as WorkspaceLike;
        const left = new FakeWindow(961, "Left", { x: 0, y: 0, width: 960, height: 1040 }, ws);
        const rightTop = new FakeWindow(962, "RightTop", { x: 960, y: 0, width: 960, height: 520 }, ws);
        const rightBottom = new FakeWindow(963, "RightBottom", { x: 960, y: 520, width: 960, height: 520 }, ws);
        const display = new FakeDisplay(manager, [left, rightTop, rightBottom], rightTop);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            await bootBroker(ext, transport, replies);
            await drainPlannerToBroker(transport, replies);
            const stack = [rightTop, rightBottom].sort((a, b) => a.rect.y - b.rect.y);
            const topWin = stack[0];
            const bottomWin = stack[1];
            assert.ok(topWin !== undefined && bottomWin !== undefined);
            assert.equal(topWin.rect.x, bottomWin.rect.x);
            assert.ok(topWin.rect.y < bottomWin.rect.y);
            await focusWindow(display, topWin);
            await drainPlannerToBroker(transport, replies);
            const preShrink = { ...topWin.rect };
            const topH = preShrink.height;
            const preSibling = { ...bottomWin.rect };
            topWin.clientType = WAYLAND;
            topWin.deferred = true;
            const siblingCalls = bottomWin.moveCalls.length;
            const leftCalls = left.moveCalls.length;
            const start = gjsFake.plannerCalls.length;
            // The top tile defers while the sibling can move synchronously.
            // The old half-height is a feasible floor on this split, so a
            // false minimum would send the sibling back to its previous frame.
            const repliesBeforePress = replies.length;
            assert.equal(__pressWmAction("resize-shrink-down"), true);
            __flushGlue();
            await drainPlannerToBroker(transport, replies);
            const pressReplies = replies.slice(repliesBeforePress).filter((r) => r.method === "DescribeWorld");
            const shrinkInline = pressReplies.flatMap((r) => (r.reply["inlineResults"] as Array<Record<string, unknown>> | undefined) ?? []);
            assert.equal(shrinkInline[0]?.["outcome"], "ready", `shrink refused: ${JSON.stringify(shrinkInline)} replies=${JSON.stringify(pressReplies.map((r) => r.reply)).slice(0, 600)} focus=${display.focus?.get_stable_sequence()} wins=${JSON.stringify([left.rect, rightTop.rect, rightBottom.rect])}`);
            const resizeReply = pressReplies.find((r) => Array.isArray(r.reply["inlineResults"]) && r.reply["inlineResults"].length > 0)?.reply;
            assert.ok(resizeReply !== undefined);
            const sibling = replyFrames(resizeReply, String(bottomWin.get_stable_sequence()))[0];
            assert.ok(sibling !== undefined);
            const siblingTarget = sibling["frame"] as number[];
            assert.ok(siblingTarget[3]! > preSibling.height, "the shrink must give space to the sibling");
            assert.deepEqual(bottomWin.moveCalls.slice(siblingCalls), [[false, ...siblingTarget]], "false minimum undid the sibling's resize");
            assert.equal(left.moveCalls.length, leftCalls);
            const [waiting] = attemptsSince(start, topWin);
            assert.ok(waiting !== undefined);
            assert.equal(waiting.readback, null);
            const held = replyFrames(lastCaptureReply(replies), String(topWin.get_stable_sequence()))[0];
            assert.equal(held?.["frame_hold"], "constraint-clamp");
            assert.deepEqual(held?.["frame"], waiting.target, "pre-commit size became a false minimum");
            const pending = ext["_state"]?.pendingWaylandResizes;
            assert.ok(pending !== undefined && pending.has(String(topWin.get_stable_sequence())));
            assert.ok(topWin.pendingFrame !== null && topWin.pendingFrame.height < topH, "shrink configure never issued");
            assert.equal(topWin.pendingFrame.x, preShrink.x);
            assert.equal(topWin.pendingFrame.y, preShrink.y);
            topWin.commitPending();
            await drainPlannerToBroker(transport, replies);
            const afterCommit = replyFrames(lastCaptureReply(replies), String(topWin.get_stable_sequence()))[0];
            assert.equal(afterCommit?.["frame_hold"], "");
            assert.equal(topWin.rect.height, waiting.target[3], "commit landed the smaller height");
            assert.equal(pending.has(String(topWin.get_stable_sequence())), false);
            assert.deepEqual(bottomWin.moveCalls.slice(siblingCalls), [[false, ...siblingTarget]], "committing the top tile must not move the sibling again");
            // Refusal: shrink again but never commit; after core's
            // 500 ms transient window an unrelated event retries and
            // the matured real readback teaches the minimum.
            await focusWindow(display, topWin);
            await drainPlannerToBroker(transport, replies);
            const beforeRefusal = { ...topWin.rect };
            const refusalStart = gjsFake.plannerCalls.length;
            assert.equal(__pressWmAction("resize-shrink-down"), true);
            __flushGlue();
            await drainPlannerToBroker(transport, replies);
            topWin.refusePending();
            // On this feasible topology the learned minimum is the
            // evidence, not a durable wire clamp: core can pin the
            // clamp and clear it in the same transaction once the
            // published allocation is restored to the observed
            // size (world_publish exact-target clear). Assert the
            // matured real readback rode a report and the desired
            // allocation came back to the refused height.
            // The subprocess uses Rust's real monotonic clock, not the GJS test clock.
            await delay(600);
            bottomWin.fire("position-changed");
            await drainPlannerToBroker(transport, replies);
            const [first, second] = attemptsSince(refusalStart, topWin);
            assert.ok(first !== undefined && second !== undefined);
            assert.equal(first.readback, null);
            assert.deepEqual(second.target, first.target);
            assert.deepEqual(second.readback, [beforeRefusal.x, beforeRefusal.y, beforeRefusal.width, beforeRefusal.height]);
            assert.ok(first.attemptMs !== null && second.attemptMs !== null);
            assert.ok(BigInt(second.attemptMs) - BigInt(first.attemptMs) >= 500n);
            assert.equal(topWin.rect.height, beforeRefusal.height);
            const settled = lastCaptureReply(replies);
            const settledRow = replyFrames(settled, String(topWin.get_stable_sequence()))[0];
            assert.ok(settledRow !== undefined, `no settled row: ${JSON.stringify(settled).slice(0, 400)}`);
            const settledFrame = settledRow["frame"] as number[];
            assert.equal(settledFrame[3], beforeRefusal.height, `learned minimum must restore the desired height: ${JSON.stringify(settledRow)}`);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    for (const outcome of ["refusal", "unmanaged", "disable", "planner loss"] as const) {
        it(`handles ${outcome} with a pending full-width shrink`, async () => {
            gjsFake.reset();
            __resetMain();
            layoutManager.monitors = [{}];
            gjsFake.settings = shortcutSettings();
            const manager = new FakeManager(1);
            const ws = manager.workspaces[0] as WorkspaceLike;
            const win = new FakeWindow(964, "FullWidth", { x: 0, y: 0, width: 960, height: 1040 }, ws);
            const peer = new FakeWindow(965, "Peer", { x: 960, y: 0, width: 960, height: 1040 }, ws);
            const display = new FakeDisplay(manager, [win], win);
            const scope = installFakeGlobal(display, manager);
            const ext = new OmnitilerExtension();
            const transport = BrokerEvalTransport.start({ gnome: true });
            const replies: BrokerReplyRecord[] = [];
            try {
                await bootBroker(ext, transport, replies);
                await drainPlannerToBroker(transport, replies);
                const pre = { ...win.rect };
                win.clientType = WAYLAND;
                win.deferred = true;
                const start = gjsFake.plannerCalls.length;
                display.windows.push(peer);
                display.fire("window-created", display as never, peer as never);
                await drainPlannerToBroker(transport, replies);
                const [first] = attemptsSince(start, win);
                assert.ok(first !== undefined && first.target[2] < pre.width);
                assert.equal(first.readback, null);

                if (outcome === "refusal") {
                    // This minimum cannot fit alongside the peer, so the
                    // learned bound cannot restore the target to the old frame.
                    await delay(600);
                    peer.fire("position-changed");
                    await drainPlannerToBroker(transport, replies);
                    const [, second] = attemptsSince(start, win);
                    assert.ok(second !== undefined);
                    assert.deepEqual(second.target, first.target);
                    assert.deepEqual(second.readback, [pre.x, pre.y, pre.width, pre.height]);
                    const row = replyFrames(lastCaptureReply(replies), String(win.get_stable_sequence()))[0];
                    assert.deepEqual(row?.["frame"], first.target);
                    assert.equal(row?.["frame_hold"], "constraint-clamp");
                } else {
                    // Inspect the original owner: absence from a later report
                    // cannot prove a retired lifetime stopped consuming memory.
                    const state = ext["_state"];
                    assert.ok(state !== null && state.pendingWaylandResizes.has(String(win.get_stable_sequence())));
                    if (outcome === "unmanaged") {
                        display.windows = [peer];
                        win.fire("unmanaged");
                    } else if (outcome === "disable") {
                        ext.disable();
                    } else {
                        __vanishPlanner();
                    }
                    assert.equal(state.pendingWaylandResizes.size, 0);
                }
            } finally {
                ext.disable();
                cleanGlobal(scope);
                await transport.close();
            }
        });
    }

    async function flushWakeTimer(transport: BrokerEvalTransport, replies: BrokerReplyRecord[]): Promise<void> {
        __flushGlue();
        await drainPlannerToBroker(transport, replies);
        __flushGlue();
        await drainPlannerToBroker(transport, replies);
    }

    async function flushWakeOnce(transport: BrokerEvalTransport, replies: BrokerReplyRecord[]): Promise<void> {
        __flushGlue();
        await drainPlannerToBroker(transport, replies);
    }

    it("idle desktop: a held resize refusal learns its minimum on the bounded wake with no native event", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const ws = manager.workspaces[0] as WorkspaceLike;
        const win = new FakeWindow(966, "Held", { x: 0, y: 0, width: 960, height: 1040 }, ws);
        const peer = new FakeWindow(967, "Peer", { x: 960, y: 0, width: 960, height: 1040 }, ws);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            await bootBroker(ext, transport, replies);
            await drainPlannerToBroker(transport, replies);
            const pre = { ...win.rect };
            win.clientType = WAYLAND;
            win.deferred = true;
            const start = gjsFake.plannerCalls.length;
            display.windows.push(peer);
            display.fire("window-created", display as never, peer as never);
            await drainPlannerToBroker(transport, replies);
            const [first] = attemptsSince(start, win);
            assert.ok(first !== undefined && first.target[2] < pre.width);
            assert.equal(first.readback, null);
            const state = ext["_state"];
            assert.ok(state !== null);
            assert.equal(state.pendingWaylandResizes.has(String(win.get_stable_sequence())), true);
            assert.equal(state.waylandWakeId !== null, true, "a held entry must arm its bounded wake");
            assert.equal(gjsFake.glueQueue.some((e) => e.kind === "timeout" && e.interval === 620), true);
            win.refusePending();
            const callsBeforeWake = gjsFake.plannerCalls.length;
            await delay(620);
            await flushWakeTimer(transport, replies);
            const [, second] = attemptsSince(start, win);
            assert.ok(second !== undefined, "wake dispatch must re-drive the held entry on an idle desktop");
            assert.deepEqual(second.target, first.target);
            assert.deepEqual(second.readback, [pre.x, pre.y, pre.width, pre.height]);
            assert.ok(second.attemptMs !== null && first.attemptMs !== null);
            assert.ok(BigInt(second.attemptMs) - BigInt(first.attemptMs) >= 500n);
            const row = replyFrames(lastCaptureReply(replies), String(win.get_stable_sequence()))[0];
            assert.deepEqual(row?.["frame"], first.target);
            assert.equal(row?.["frame_hold"], "constraint-clamp");
            assert.ok(gjsFake.plannerCalls.length > callsBeforeWake);
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("idle desktop: a late slow commit learns no false minimum from the wake", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const ws = manager.workspaces[0] as WorkspaceLike;
        const win = new FakeWindow(968, "Slow", { x: 0, y: 0, width: 960, height: 1040 }, ws);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            await bootBroker(ext, transport, replies);
            await drainPlannerToBroker(transport, replies);
            const peer = new FakeWindow(969, "Peer", { x: 960, y: 0, width: 960, height: 1040 }, ws);
            const pre = { ...win.rect };
            win.clientType = WAYLAND;
            win.deferred = true;
            const start = gjsFake.plannerCalls.length;
            display.windows.push(peer);
            display.fire("window-created", display as never, peer as never);
            await drainPlannerToBroker(transport, replies);
            const [first] = attemptsSince(start, win);
            assert.ok(first !== undefined && first.target[2] < pre.width);
            assert.equal(first.readback, null);
            win.commitPending();
            await flushWakeTimer(transport, replies);
            await delay(620);
            await flushWakeTimer(transport, replies);
            const rows = attemptsSince(start, win);
            for (const row of rows) {
                if (row.readback !== null) {
                    assert.deepEqual(row.readback, first.target, "no attempt may report the pre-commit size as a refusal");
                }
            }
            const settled = replyFrames(lastCaptureReply(replies), String(win.get_stable_sequence()))[0];
            assert.equal(settled?.["frame_hold"], "", "late commit must clear the hold, not pin a false minimum");
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("idle desktop: a commit landing between the 500 ms grace and the 620 ms wake learns no minimum", async () => {
        const h = await heldSetup(1002);
        try {
            // Land the deferred configure at +550 ms: after the
            // 500 ms grace, before the 620 ms wake fires.
            await delay(550);
            h.win.commitPending();
            await flushMicrotasks();
            await drainPlannerToBroker(h.transport, h.replies);
            const beforeWake = replyFrames(lastCaptureReply(h.replies), String(h.win.get_stable_sequence()))[0];
            assert.equal(beforeWake?.["frame_hold"], "", "the late commit itself settles the hold before the wake");
            assert.deepEqual(beforeWake?.["frame"], h.first.target);
            for (const row of attemptsSince(h.start, h.win)) {
                if (row.readback !== null) {
                    assert.deepEqual(row.readback, h.first.target, "no attempt may report the pre-commit size as a refusal");
                }
            }
            // The wake timer now fires into an entry already
            // settled by the commit: nothing is learned from it.
            await delay(150);
            await flushWakeTimer(h.transport, h.replies);
            const afterWake = replyFrames(lastCaptureReply(h.replies), String(h.win.get_stable_sequence()))[0];
            assert.equal(afterWake?.["frame_hold"], "", "the wake must not pin a false minimum after a late commit");
            for (const row of attemptsSince(h.start, h.win)) {
                if (row.readback !== null) {
                    assert.deepEqual(row.readback, h.first.target, "the wake learns no minimum from a committed size");
                }
            }
        } finally {
            h.ext.disable();
            cleanGlobal(h.scope);
            await h.transport.close();
        }
    });

    async function heldSetup(seq: number): Promise<{
        ext: OmnitilerExtension; transport: BrokerEvalTransport; replies: BrokerReplyRecord[];
        win: FakeWindow; peer: FakeWindow; display: FakeDisplay; scope: Record<string, unknown>;
        first: WorldFrameAttempt; start: number; pre: { x: number; y: number; width: number; height: number }; state: RuntimeState;
    }> {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const ws = manager.workspaces[0] as WorkspaceLike;
        const win = new FakeWindow(seq, "Held", { x: 0, y: 0, width: 960, height: 1040 }, ws);
        const peer = new FakeWindow(seq + 1, "Peer", { x: 960, y: 0, width: 960, height: 1040 }, ws);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        await bootBroker(ext, transport, replies);
        await drainPlannerToBroker(transport, replies);
        const pre = { ...win.rect };
        win.clientType = WAYLAND;
        win.deferred = true;
        const start = gjsFake.plannerCalls.length;
        display.windows.push(peer);
        display.fire("window-created", display as never, peer as never);
        await drainPlannerToBroker(transport, replies);
        const [first] = attemptsSince(start, win);
        assert.ok(first !== undefined && first.target[2] < pre.width);
        assert.equal(first.readback, null);
        const state = ext["_state"];
        assert.ok(state !== null);
        assert.equal(state.pendingWaylandResizes.has(String(win.get_stable_sequence())), true);
        return { ext, transport, replies, win, peer, display, scope, first, start, pre, state };
    }

    it("idle desktop: a persistently held entry gets at most one wake over long virtual time and none with no held entry", async () => {
        const h = await heldSetup(970);
        try {
            h.win.refusePending();
            await delay(620);
            await flushWakeTimer(h.transport, h.replies);
            const rowsAfterWake = attemptsSince(h.start, h.win);
            assert.equal(rowsAfterWake.length, 2, "exactly one wake attempt");
            for (let i = 0; i < 100; i += 1) {
                __flushGlue();
                await drainPlannerToBroker(h.transport, h.replies);
            }
            assert.equal(attemptsSince(h.start, h.win).length, 2, "no repeat loop over 60+ s of virtual time");
            const state = h.ext["_state"];
            assert.ok(state !== null);
            assert.equal(gjsFake.glueQueue.some((e) => e.kind === "timeout" && e.interval === 620), false);
            const callsBeforeIdle = gjsFake.plannerCalls.length;
            for (let i = 0; i < 5; i += 1) {
                __flushGlue();
                await drainPlannerToBroker(h.transport, h.replies);
            }
            assert.equal(gjsFake.plannerCalls.length, callsBeforeIdle, "an idle desktop with a spent entry dispatches nothing");
        } finally {
            h.ext.disable();
            cleanGlobal(h.scope);
            await h.transport.close();
        }
    });

    it("no wake is armed or dispatched while any window is fullscreen", async () => {
        const h = await heldSetup(972);
        try {
            h.peer.fullscreen = true;
            h.win.refusePending();
            await delay(620);
            await flushWakeTimer(h.transport, h.replies);
            assert.equal(attemptsSince(h.start, h.win).length, 1, "fullscreen must suppress the wake dispatch");
            h.peer.fullscreen = false;
            h.peer.fire("notify::fullscreen");
            await flushMicrotasks();
            await drainPlannerToBroker(h.transport, h.replies);
            assert.equal(attemptsSince(h.start, h.win).length >= 2, true, "leaving fullscreen re-arms the owed wake once");
        } finally {
            h.ext.disable();
            cleanGlobal(h.scope);
            await h.transport.close();
        }
    });

    for (const point of ["disable", "suspend", "planner loss", "generation change"] as const) {
        it(`held wake timer is cleared at ${point}`, async () => {
            const h = await heldSetup(974 + ["disable", "suspend", "planner loss", "generation change"].indexOf(point) * 2);
            try {
                const state = h.ext["_state"];
                assert.ok(state !== null);
                assert.equal(state.waylandWakeId !== null, true, "precondition: wake armed");
                assert.equal(gjsFake.glueQueue.some((e) => e.kind === "timeout" && e.interval === 620), true);
                if (point === "disable") {
                    h.ext.disable();
                } else if (point === "suspend") {
                    __firePrepareForSleep(true);
                } else if (point === "planner loss") {
                    __vanishPlanner();
                } else {
                    fireMonitorsChanged();
                }
                assert.equal(state.waylandWakeId, null, `${point} must clear the wake timer`);
                assert.equal(gjsFake.glueQueue.some((e) => e.kind === "timeout" && e.interval === 620), false, `${point} must remove the queued wake`);
                h.win.refusePending();
                await flushWakeTimer(h.transport, h.replies);
                assert.equal(attemptsSince(h.start, h.win).length, 1, `${point}: no stale wake dispatch`);
            } finally {
                h.ext.disable();
                cleanGlobal(h.scope);
                await h.transport.close();
            }
        });
    }

    it("wake meeting an in-flight capture is kept, not lost", async () => {
        const h = await heldSetup(982);
        try {
            const state = h.ext["_state"];
            assert.ok(state !== null);
            assert.equal(state.waylandWakeId !== null, true, "precondition: wake armed");
            h.win.refusePending();
            await delay(620);
            const capturesBefore = gjsFake.plannerCalls.slice(h.start).filter((c) => c.method === "DescribeWorld").length;
            h.win.fire("position-changed");
            await flushMicrotasks();
            assert.equal(state.captureInFlight, true, "precondition: a capture is in flight when the wake fires");
            __flushGlue();
            assert.equal(state.waylandWakeOwed, true, "the wake meeting the in-flight capture must be kept as owed");
            await flushWakeTimer(h.transport, h.replies);
            assert.equal(state.waylandWakeOwed, false);
            const capturesAfter = gjsFake.plannerCalls.slice(h.start).filter((c) => c.method === "DescribeWorld").length;
            assert.equal(capturesAfter - capturesBefore >= 2, true, "the owed wake must drive a fresh capture after the in-flight one");
        } finally {
            h.ext.disable();
            cleanGlobal(h.scope);
            await h.transport.close();
        }
    });

    async function drainBrokerOnce(transport: BrokerEvalTransport, replies: BrokerReplyRecord[]): Promise<void> {
        const call = gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method !== "WaitWorldWake");
        if (call === undefined) {
            return;
        }
        const replyText = await transport.call(call.method, call.body);
        try {
            replies.push({ method: call.method, reply: JSON.parse(replyText) as Record<string, unknown> });
        } catch (error) {
            void error;
        }
        assert.equal(__completeNextPlannerCall(replyText, call.method), true);
        await flushMicrotasks();
    }

    it("a younger held entry is not spent by an older entry's wake and gets its own wake", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const ws = manager.workspaces[0] as WorkspaceLike;
        const elder = new FakeWindow(984, "Elder", { x: 0, y: 0, width: 1200, height: 1040 }, ws);
        const younger = new FakeWindow(985, "Younger", { x: 968, y: 8, width: 948, height: 1024 }, ws);
        elder.clientType = Meta.WindowClientType.WAYLAND;
        younger.clientType = Meta.WindowClientType.WAYLAND;
        const display = new FakeDisplay(manager, [elder], elder);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            await bootBroker(ext, transport, replies);
            await drainPlannerToBroker(transport, replies);
            const preElder = { ...elder.rect };
            const preYounger = { ...younger.rect };
            elder.deferred = true;
            younger.deferred = true;
            const start = gjsFake.plannerCalls.length;
            // First shrink (the heldSetup shape): a peer window
            // joining forces the first window's layout write to
            // fence a held entry and arm the shared timer.
            display.windows.push(younger);
            display.fire("window-created", display as never, younger as never);
            await drainPlannerToBroker(transport, replies);
            const state = ext["_state"];
            assert.ok(state !== null);
            const youngerId = String(younger.get_stable_sequence());
            const elderId = String(elder.get_stable_sequence());
            assert.equal(attemptsSince(start, elder).length > 0, true, "first shrink attempted");
            assert.equal(state.pendingWaylandResizes.has(elderId), true, "first held entry");
            assert.equal(state.waylandWakeId !== null, true, "timer armed for the first entry");
            // Second shrink after the timer is armed: the younger
            // window joins off-target at its own rect, so its
            // layout write fences a fresh entry the armed timer
            // must not spend.
            younger.rect = { x: 960, y: 0, width: 1200, height: 1040 };
            younger.fire("position-changed");
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            while (!state.pendingWaylandResizes.has(youngerId)) {
                younger.rect = { x: 960, y: 0, width: 1200, height: 1040 };
                display.fire("window-created", display as never, younger as never);
                await flushMicrotasks();
                await drainPlannerToBroker(transport, replies);
            }
            const elderEntry = state.pendingWaylandResizes.get(elderId);
            assert.ok(elderEntry !== undefined, "first entry must be held");
            assert.equal(elderEntry.wakeSpent ?? false, false);
            const youngerEntry = state.pendingWaylandResizes.get(youngerId);
            assert.ok(youngerEntry !== undefined, "younger entry must be held");
            assert.equal(youngerEntry.wakeSpent ?? false, false);
            elder.refusePending();
            younger.refusePending();
            await delay(620);
            await flushWakeOnce(transport, replies);
            // First wake matures only the entry the timer was
            // armed for; the later entry stays unspent.
            assert.equal(state.pendingWaylandResizes.get(elderId)?.wakeSpent, true, "armed entry spent at its wake");
            assert.equal(state.pendingWaylandResizes.get(youngerId)?.wakeSpent ?? false, false, "later entry must remain unspent after the first wake");
            await delay(620);
            await flushWakeTimer(transport, replies);
            assert.equal(state.pendingWaylandResizes.get(youngerId)?.wakeSpent, true, "later entry gets its own wake");
            // The younger entry is actually LEARNED at its own
            // wake, not merely flagged spent.
            const youngerRows = attemptsSince(start, younger);
            assert.equal(youngerRows.length >= 2, true, "younger entry attempted again at its own wake");
            const lastYounger = youngerRows[youngerRows.length - 1];
            assert.ok(lastYounger !== undefined);
            assert.deepEqual(lastYounger.readback, [960, 0, 1200, 1040], "younger refusal learned at its own wake");
            const firstYounger = youngerRows[0];
            assert.ok(firstYounger !== undefined && lastYounger.attemptMs !== null && firstYounger.attemptMs !== null);
            assert.ok(BigInt(lastYounger.attemptMs) - BigInt(firstYounger.attemptMs) >= 500n, "younger learned only after its grace");
            const youngerRow = replyFrames(lastCaptureReply(replies), youngerId)[0];
            assert.equal(youngerRow?.["frame_hold"], "constraint-clamp", "younger hold is a learned clamp");
            void preElder;
            void preYounger;
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("a same-window replacement entry is not spent by the replaced entry's timer", async () => {
        const h = await heldSetup(1004);
        try {
            const state = h.state;
            const winId = String(h.win.get_stable_sequence());
            const entryA = state.pendingWaylandResizes.get(winId);
            assert.ok(entryA !== undefined, "precondition: entry A held");
            assert.equal(state.waylandWakeId !== null, true, "precondition: timer armed for A");
            // At +400 ms the peer leaves: the core republishes
            // this window at a different (full-width) target,
            // apply prunes A and writes a fresh entry B for the
            // same window id.
            await delay(400);
            h.win.rect = { x: 0, y: 0, width: 1200, height: 1040 };
            h.display.windows = [h.win];
            h.peer.fire("unmanaged");
            await flushMicrotasks();
            await drainPlannerToBroker(h.transport, h.replies);
            const entryB = state.pendingWaylandResizes.get(winId);
            assert.ok(entryB !== undefined, "replacement entry B held");
            assert.equal(entryB === entryA, false, "B is a fresh entry object");
            assert.notEqual(entryB.targetW, entryA.targetW, "B carries the republished target");
            assert.equal(entryB.wakeSpent ?? false, false, "B starts unspent");
            h.win.refusePending();
            // A's timer fires at +620 ms, when B is 220 ms old and
            // still inside its grace: it must not spend B.
            await delay(220);
            await flushWakeOnce(h.transport, h.replies);
            assert.equal(state.pendingWaylandResizes.get(winId) === entryB, true, "B survives A's wake");
            assert.equal(entryB.wakeSpent ?? false, false, "A's timer must not spend replacement B");
            // B gets its own wake and is learned there.
            await delay(620);
            await flushWakeTimer(h.transport, h.replies);
            assert.equal(entryB.wakeSpent, true, "B spent at its own wake");
            const rows = attemptsSince(h.start, h.win);
            const last = rows[rows.length - 1];
            assert.ok(last !== undefined);
            assert.deepEqual(last.readback, [0, 0, 1200, 1040], "B refusal learned at its own wake");
            const row = replyFrames(lastCaptureReply(h.replies), winId)[0];
            assert.equal(row?.["frame_hold"], "constraint-clamp", "B hold is a learned clamp");
        } finally {
            h.ext.disable();
            cleanGlobal(h.scope);
            await h.transport.close();
        }
    });

    it("an unspent younger entry is re-armed from the finally lane when the wake capture fails", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const ws = manager.workspaces[0] as WorkspaceLike;
        const elder = new FakeWindow(1020, "Elder", { x: 0, y: 0, width: 1200, height: 1040 }, ws);
        const younger = new FakeWindow(1022, "Younger", { x: 968, y: 8, width: 948, height: 1024 }, ws);
        elder.clientType = Meta.WindowClientType.WAYLAND;
        younger.clientType = Meta.WindowClientType.WAYLAND;
        const display = new FakeDisplay(manager, [elder], elder);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start({ gnome: true });
        const replies: BrokerReplyRecord[] = [];
        try {
            await bootBroker(ext, transport, replies);
            await drainPlannerToBroker(transport, replies);
            elder.deferred = true;
            younger.deferred = true;
            const start = gjsFake.plannerCalls.length;
            display.windows.push(younger);
            display.fire("window-created", display as never, younger as never);
            await drainPlannerToBroker(transport, replies);
            const state = ext["_state"];
            assert.ok(state !== null);
            const youngerId = String(younger.get_stable_sequence());
            const elderId = String(elder.get_stable_sequence());
            assert.equal(state.pendingWaylandResizes.has(elderId), true, "precondition: elder held, timer armed");
            assert.equal(state.waylandWakeId !== null, true, "precondition: timer armed for elder");
            younger.rect = { x: 960, y: 0, width: 1200, height: 1040 };
            younger.fire("position-changed");
            await flushMicrotasks();
            await drainPlannerToBroker(transport, replies);
            while (!state.pendingWaylandResizes.has(youngerId)) {
                younger.rect = { x: 960, y: 0, width: 1200, height: 1040 };
                display.fire("window-created", display as never, younger as never);
                await flushMicrotasks();
                await drainPlannerToBroker(transport, replies);
            }
            elder.refusePending();
            younger.refusePending();
            await delay(620);
            __flushGlue();
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(state.pendingWaylandResizes.get(elderId)?.wakeSpent, true, "precondition: elder spent at the wake");
            assert.equal(state.pendingWaylandResizes.get(youngerId)?.wakeSpent ?? false, false, "precondition: younger unspent at the wake");
            const pending = gjsFake.plannerCalls.find((c) => !c.completed && c.method === "DescribeWorld");
            assert.ok(pending !== undefined, "precondition: the wake dispatched a capture");
            // The wake's capture fails before any committed apply:
            // the finally lane must re-arm for the unspent younger.
            assert.equal(__completeNextPlannerCall(new Error("planner gone"), "DescribeWorld"), true);
            await flushMicrotasks();
            assert.equal(state.waylandWakeId !== null, true, "finally lane re-arms a wake for the unspent younger entry");
            assert.equal(gjsFake.glueQueue.some((e) => e.kind === "timeout" && e.interval === 620), true, "re-armed wake queued");
            await delay(620);
            await flushWakeTimer(transport, replies);
            assert.equal(state.pendingWaylandResizes.get(youngerId)?.wakeSpent, true, "younger spent at its re-armed wake");
            const rows = attemptsSince(start, younger);
            const last = rows[rows.length - 1];
            assert.ok(last !== undefined);
            assert.deepEqual(last.readback, [960, 0, 1200, 1040], "younger refusal learned after the failed wake capture");
            const row = replyFrames(lastCaptureReply(replies), youngerId)[0];
            assert.equal(row?.["frame_hold"], "constraint-clamp", "younger hold is a learned clamp");
        } finally {
            ext.disable();
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("permanently failing captures over long virtual time make no wake loop", async () => {
        const h = await heldSetup(1012);
        try {
            h.win.refusePending();
            const capturesAtStart = gjsFake.plannerCalls.slice(h.start).filter((c) => c.method === "DescribeWorld").length;
            // 100 virtual wake cycles (each >> 620 ms of glue time)
            // with every capture failing: a re-arming loop would
            // mint a capture per cycle here.
            for (let i = 0; i < 100; i += 1) {
                __flushGlue();
                await flushMicrotasks();
                __flushGlue();
                await flushMicrotasks();
                const pending = gjsFake.plannerCalls.find((c) => !c.completed && c.method === "DescribeWorld");
                if (pending !== undefined) {
                    assert.equal(__completeNextPlannerCall(new Error("planner gone"), "DescribeWorld"), true);
                    await flushMicrotasks();
                }
            }
            const captures = gjsFake.plannerCalls.slice(h.start).filter((c) => c.method === "DescribeWorld").length;
            assert.equal(captures - capturesAtStart <= 2, true, "one spent wake, bounded failed retries, no loop over 60+ s virtual time");
            assert.equal(gjsFake.glueQueue.some((e) => e.kind === "timeout" && e.interval === 620), false, "no wake timer left queued");
            assert.equal(h.state.waylandWakeId, null, "no wake left armed");
        } finally {
            h.ext.disable();
            cleanGlobal(h.scope);
            await h.transport.close();
        }
    });

    it("owed wake survives a capture failure, a stale reply, and no-apply exits", async () => {
        const h = await heldSetup(986);
        try {
            const state = h.ext["_state"];
            assert.ok(state !== null);
            h.win.refusePending();
            await delay(620);
            // In-flight capture plus wake owed (same shape as the kept-wake test).
            h.win.fire("position-changed");
            await flushMicrotasks();
            assert.equal(state.captureInFlight, true, "precondition: in flight");
            __flushGlue();
            assert.equal(state.waylandWakeOwed, true, "precondition: owed");
            // Fail the in-flight DescribeWorld: the flight breaks without
            // apply, and the owed wake must still drive a fresh capture.
            const pending = gjsFake.plannerCalls.find((c) => !c.completed && c.method === "DescribeWorld");
            assert.ok(pending !== undefined);
            const completions = gjsFake.plannerCalls.filter((c) => c.method === "DescribeWorld").length;
            assert.equal(__completeNextPlannerCall(new Error("planner gone"), "DescribeWorld"), true);
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.filter((c) => c.method === "DescribeWorld").length > completions, true, "owed wake must re-drive after a failed flight");
            await drainPlannerToBroker(h.transport, h.replies);
            assert.equal(attemptsSince(h.start, h.win).length >= 2, true, "refusal learned after the owed re-drive");
        } finally {
            h.ext.disable();
            cleanGlobal(h.scope);
            await h.transport.close();
        }
    });

    it("persistently held target republishing on native events gets no fresh wake per republish", async () => {
        const h = await heldSetup(988);
        try {
            const state = h.ext["_state"];
            assert.ok(state !== null);
            h.win.refusePending();
            await delay(620);
            await flushWakeTimer(h.transport, h.replies);
            const learned = attemptsSince(h.start, h.win).length;
            assert.equal(learned >= 2, true, "first wake learned the refusal");
            const entryId = String(h.win.get_stable_sequence());
            assert.equal(state.pendingWaylandResizes.get(entryId)?.wakeSpent, true);
            for (let i = 0; i < 40; i += 1) {
                h.win.fire("position-changed");
                await flushMicrotasks();
                await drainPlannerToBroker(h.transport, h.replies);
            }
            assert.equal(state.pendingWaylandResizes.get(entryId)?.wakeSpent, true, "wakeSpent must survive same-target republish");
            assert.equal(attemptsSince(h.start, h.win).length, learned, "no fresh wake per republish: attempt count frozen");
            for (let i = 0; i < 100; i += 1) {
                __flushGlue();
            }
            await drainPlannerToBroker(h.transport, h.replies);
            assert.equal(attemptsSince(h.start, h.win).length, learned, "attempt count still frozen on idle virtual time");
        } finally {
            h.ext.disable();
            cleanGlobal(h.scope);
            await h.transport.close();
        }
    });

    it("owed wake does not dispatch while fullscreen starts before the re-drive", async () => {
        const h = await heldSetup(990);
        try {
            const state = h.ext["_state"];
            assert.ok(state !== null);
            h.win.refusePending();
            await delay(620);
            h.win.fire("position-changed");
            await flushMicrotasks();
            assert.equal(state.captureInFlight, true, "precondition: in flight");
            __flushGlue();
            assert.equal(state.waylandWakeOwed, true, "precondition: owed");
            // Fullscreen starts before the in-flight flight commits:
            // its post-apply owed re-drive must be suppressed, and
            // the finally lane must keep the flag.
            h.peer.fullscreen = true;
            h.peer.fire("notify::fullscreen");
            const pending = gjsFake.plannerCalls.find((c) => !c.completed && c.method === "DescribeWorld");
            assert.ok(pending !== undefined);
            const beforeFullscreenRedrive = attemptsSince(h.start, h.win).length;
            await drainBrokerOnce(h.transport, h.replies);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(attemptsSince(h.start, h.win).length, beforeFullscreenRedrive, "no wake dispatch while fullscreen at re-drive");
            assert.equal(state.waylandWakeOwed, true, "owed flag kept while fullscreen");
            h.peer.fullscreen = false;
            const beforeClear = attemptsSince(h.start, h.win).length;
            h.peer.fire("notify::fullscreen");
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            await drainPlannerToBroker(h.transport, h.replies);
            assert.equal(attemptsSince(h.start, h.win).length > beforeClear, true, "owed wake re-drives once fullscreen clears");
        } finally {
            h.ext.disable();
            cleanGlobal(h.scope);
            await h.transport.close();
        }
    });

    it("an owed wake does not survive a planner-appeared generation bump", async () => {
        const h = await heldSetup(1024);
        try {
            const state = h.state;
            h.win.refusePending();
            await delay(620);
            h.win.fire("position-changed");
            await flushMicrotasks();
            assert.equal(state.captureInFlight, true, "precondition: in flight");
            __flushGlue();
            assert.equal(state.waylandWakeOwed, true, "precondition: owed");
            const generation = state.settingsGeneration;
            // A different planner owner appears while bound: the
            // client resets first (session-lost fence clears the
            // owed flag and retained entries), then the appeared
            // handler bumps the generation - the owed wake must
            // not ride into the next generation.
            __appearPlanner(":1.99");
            await flushMicrotasks();
            assert.equal(state.settingsGeneration > generation, true, "generation bumped by the appeared handler");
            assert.equal(state.waylandWakeOwed, false, "owed flag cleared across the generation bump");
            assert.equal(state.waylandWakeId, null, "no wake timer survives into the next generation");
            assert.equal(state.pendingWaylandResizes.size, 0, "retained entries fenced with the old generation");
        } finally {
            h.ext.disable();
            cleanGlobal(h.scope);
            await h.transport.close();
        }
    });

    it("top-bar pager preferences apply live with no rebind/capture, re-show repaints retained state, and the app menu stays independent", async () => {
        gjsFake.reset();
        __resetMain();
        __setPagerSurfacePresent(true);
        layoutManager.monitors = [{}];
        const settings = shortcutSettings();
        assert.ok(typeof settings.set_boolean === "function");
        gjsFake.settings = settings;
        const activities = lifecycleActivities(true);
        __setSessionPanel({ left: ["activities"], center: ["dateMenu"], right: [] });
        // Shell's panel session handler is live before enable,
        // exactly as in Shell startup.
        __installShellPanelSessionHandler();
        const manager = new FakeManager(2);
        const win = new FakeWindow(301, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[1] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const transport = BrokerEvalTransport.start();
        const replies: BrokerReplyRecord[] = [];
        try {
            __appearPlanner(":1.42");
            ext.enable();
            const [background, numbers] = DrawingArea.instances.slice(-2);
            assert.ok(background !== undefined && numbers !== undefined, "both strip drawing layers created");
            const viewport = numbers.parent;
            assert.ok(viewport instanceof Widget && viewport === background.parent, "layers share the strip viewport");
            const surface = viewport.parent;
            assert.ok(surface instanceof Widget, "strip surface created");
            surface.set_size(300, 36);
            surface.setMapped(true);
            const paints = (): [number, number] => [background.contexts.length, numbers.contexts.length];
            completeDisplayConfig();
            await drainPlannerToBroker(transport, replies);
            assert.equal(lastCaptureReply(replies)["ready"], true, `boot capture not ready: ${JSON.stringify(lastCaptureReply(replies)).slice(0, 400)}`);
            assert.ok(paints().every((count) => count >= 1), "both layers painted the accepted projection");
            assert.equal(lifecycleStripButton().container.visible, true);
            assert.equal(activities.visible, false, "default replace hides Activities at startup");
            assert.notEqual(panel.statusArea["omnitiler-pager"], undefined, "app menu surface mounted");
            const callsAfterBoot = gjsFake.plannerCalls.length;
            const contextsAfterBoot = paints();
            const contextsAfterReshow = contextsAfterBoot.map((count) => count + 1);

            const attachedStripButton = lifecycleStripButton();
            settings.set_boolean!("top-bar-pager", false);
            assert.equal(attachedStripButton.container.visible, false, "opt-out hides the strip container synchronously");
            assert.equal(activities.visible, true, "pager opt-out restores Activities");
            assert.notEqual(panel.statusArea["omnitiler-pager"], undefined, "app menu is independent of the strip preference");
            assert.equal(panel.statusArea["omnitiler-pager-strip"], attachedStripButton, "strip stays attached");
            assert.deepEqual(paints(), contextsAfterBoot, "opt-out paints nothing");

            settings.set_boolean!("replace-activities-button", true);
            assert.equal(activities.visible, true, "replacement stays inert while the pager is opted out");
            settings.set_boolean!("top-bar-pager", true);
            assert.equal(lifecycleStripButton().container.visible, true);
            assert.equal(activities.visible, false, "re-enabled pager replaces Activities again");
            assert.deepEqual(paints(), contextsAfterReshow, "re-show repaints the retained accepted projection with no new capture");

            settings.set_boolean!("replace-activities-button", false);
            assert.equal(activities.visible, true, "replacement opt-out restores Activities live");
            settings.set_boolean!("replace-activities-button", true);
            assert.equal(activities.visible, false);
            assert.deepEqual(paints(), contextsAfterReshow, "replacement-only edits do no strip container or paint work");

            __setSessionPanel({ left: ["activities"], center: [], right: [] });
            __fireSessionUpdated();
            assert.equal(activities.visible, false, "strip re-hides after Shell's session update");
            assert.deepEqual(paints(), contextsAfterReshow, "session re-hide does no strip paint work");

            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsAfterBoot, "visibility toggles never rebind or capture");

            ext.disable();
            assert.equal(activities.visible, true, "disable restores Activities");
            assert.equal(panel.statusArea["omnitiler-pager-strip"], undefined, "strip role removed on disable");
            assert.equal(__sessionHandlerCount(), 1, "only Shell's session handler survives disable");
            __fireSessionUpdated();
            assert.equal(activities.visible, true, "disabled strip never re-hides");
        } finally {
            ext.disable();
            __setPagerSurfacePresent(false);
            cleanGlobal(scope);
            await transport.close();
        }
    });

    it("startup top-bar-pager=false attaches hidden and hands-off; live enable then replaces Activities", () => {
        gjsFake.reset();
        __resetMain();
        __setPagerSurfacePresent(true);
        const settings = shortcutSettings({}, { "top-bar-pager": false, "replace-activities-button": true });
        assert.ok(typeof settings.set_boolean === "function");
        gjsFake.settings = settings;
        const activities = lifecycleActivities(true);
        __setSessionPanel({ left: ["activities"], center: [], right: [] });
        __installShellPanelSessionHandler();
        const manager = new FakeManager(1);
        const win = new FakeWindow(302, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            ext.enable();
            const button = lifecycleStripButton();
            assert.equal(button.container.visible, false, "strip attached but hidden at startup");
            assert.equal(activities.visible, true, "Activities untouched while the pager is opted out");
            assert.equal(gjsFake.plannerCalls.length, 0);
            settings.set_boolean!("top-bar-pager", true);
            assert.equal(button.container.visible, true);
            assert.equal(activities.visible, false, "live enable hides Activities (replacement was on)");
            settings.set_boolean!("top-bar-pager", false);
            assert.equal(button.container.visible, false);
            assert.equal(activities.visible, true, "live opt-out restores Activities");
            assert.equal(gjsFake.plannerCalls.length, 0, "no planner traffic from visibility toggles");
            ext.disable();
            assert.equal(activities.visible, true);
            assert.equal(panel.statusArea["omnitiler-pager-strip"], undefined);
        } finally {
            ext.disable();
            __setPagerSurfacePresent(false);
            cleanGlobal(scope);
        }
    });

    it("strip attach failure leaves Activities untouched, and a throwing presentation teardown still restores them", () => {
        gjsFake.reset();
        __resetMain();
        // No pager surface: strip attach fails and connects no
        // strip session handler, and Activities is never hidden.
        // (The extension's lock listener still connects.)
        const settings = shortcutSettings();
        gjsFake.settings = settings;
        const activities = lifecycleActivities(true);
        __setSessionPanel({ left: ["activities"], center: [], right: [] });
        __installShellPanelSessionHandler();
        const hidesAfterShellInstall = activities.hideCalls;
        const manager = new FakeManager(1);
        const win = new FakeWindow(303, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            ext.enable();
            assert.equal(activities.visible, true);
            assert.equal(activities.hideCalls, hidesAfterShellInstall, "failed attach never hid Activities");
            assert.equal(__sessionHandlerCount(), 2, "Shell handler plus the extension lock listener; failed attach connected no strip handler");
            ext.disable();
            assert.equal(activities.visible, true);
            assert.equal(__sessionHandlerCount(), 1, "only Shell's session handler remains after disable");
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }

        // Presentation teardown failure: the renderer destroy
        // throws inside adapter disposal; the strip beneath it
        // must still restore Activities and remove its role.
        gjsFake.reset();
        __resetMain();
        __setPagerSurfacePresent(true);
        gjsFake.settings = shortcutSettings();
        const restored = lifecycleActivities(true);
        __setSessionPanel({ left: ["activities"], center: [], right: [] });
        __installShellPanelSessionHandler();
        const manager2 = new FakeManager(1);
        const win2 = new FakeWindow(304, "App", { x: 0, y: 0, width: 100, height: 100 }, manager2.workspaces[0] as WorkspaceLike);
        const display2 = new FakeDisplay(manager2, [win2], win2);
        const scope2 = installFakeGlobal(display2, manager2);
        const ext2 = new OmnitilerExtension();
        try {
            ext2.enable();
            assert.equal(restored.visible, false, "Activities hidden by the replacement");
            const internal = ext2 as unknown as {
                _state: { presentation: { renderer: { destroy(): void } } | null } | null;
            };
            const renderer = internal._state?.presentation?.renderer;
            assert.ok(renderer !== undefined, "presentation renderer present");
            renderer.destroy = (): void => {
                throw new Error("renderer teardown failed");
            };
            ext2.disable();
            assert.equal(restored.visible, true, "Activities restored despite presentation teardown failure");
            assert.equal(panel.statusArea["omnitiler-pager-strip"], undefined);
            assert.equal(__sessionHandlerCount(), 1);
        } finally {
            ext2.disable();
            __setPagerSurfacePresent(false);
            cleanGlobal(scope2);
        }
    });

    it("Activities restore survives a teardown throw before presentation disposal", () => {
        gjsFake.reset();
        __resetMain();
        __setPagerSurfacePresent(true);
        gjsFake.settings = shortcutSettings();
        const activities = lifecycleActivities(true);
        __setSessionPanel({ left: ["activities"], center: [], right: [] });
        __installShellPanelSessionHandler();
        const manager = new FakeManager(1);
        const win = new FakeWindow(305, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            ext.enable();
            assert.equal(activities.visible, false, "Activities hidden by the replacement");
            const state = ext["_state"] as unknown as { signalIds: Array<() => void> } | null;
            assert.ok(state !== null, "extension state present");
            // A disconnect step that throws ahead of binder and
            // presentation disposal: teardown itself propagates,
            // but the strip was already disposed first.
            state.signalIds.push((): void => {
                throw new Error("teardown disconnect failed");
            });
            assert.throws(() => ext.disable(), /teardown disconnect failed/);
            assert.equal(activities.visible, true, "Activities restored despite the teardown throw");
            assert.equal(panel.statusArea["omnitiler-pager-strip"], undefined, "strip role removed");
            assert.equal(__sessionHandlerCount(), 1, "only Shell's session handler remains");
        } finally {
            ext.disable();
            __setPagerSurfacePresent(false);
            cleanGlobal(scope);
        }
    });

    it("teardown completes post-disconnect cleanup before propagating first disconnect failure", () => {
        gjsFake.reset();
        __resetMain();
        __setPagerSurfacePresent(true);
        gjsFake.settings = shortcutSettings();
        const activities = lifecycleActivities(true);
        __setSessionPanel({ left: ["activities"], center: [], right: [] });
        __installShellPanelSessionHandler();
        const manager = new FakeManager(1);
        const win = new FakeWindow(306, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            ext.enable();
            type TeardownState = {
                signalIds: Array<() => void>;
                windowWiring: Map<unknown, unknown>;
                shortcutBinder: { dispose(): void } | null;
                presentation: { dispose(): void } | null;
                client: { dispose(): void; lifecycleHint(kind: string): Promise<unknown> } | null;
                transport: { restoreShortcutPreimage(): Promise<unknown> } | null;
                liveSet: Set<unknown>;
            };
            const state = ext["_state"] as unknown as TeardownState | null;
            assert.ok(state !== null, "extension state present");
            assert.ok(state.windowWiring.size > 0, "window wired before disable");
            assert.ok(state.shortcutBinder !== null, "binder present before disable");
            assert.ok(state.presentation !== null, "presentation present before disable");
            assert.ok(state.client !== null, "client present before disable");
            assert.ok(state.transport !== null, "transport present before disable");
            let binderDisposed = false;
            let clientDisposed = false;
            let lifecycleHints = 0;
            let shortcutRestores = 0;
            state.shortcutBinder.dispose = (): void => {
                binderDisposed = true;
            };
            state.client.dispose = (): void => {
                clientDisposed = true;
            };
            state.client.lifecycleHint = async (): Promise<unknown> => {
                lifecycleHints += 1;
                return null;
            };
            state.transport.restoreShortcutPreimage = async (): Promise<unknown> => {
                shortcutRestores += 1;
                return null;
            };
            state.signalIds.push((): void => {
                throw new Error("teardown disconnect failed");
            });
            assert.throws(() => ext.disable(), /teardown disconnect failed/);
            assert.equal(state.windowWiring.size, 0, "windows unwired despite disconnect failure");
            assert.equal(binderDisposed, true, "shortcut binder disposed despite disconnect failure");
            assert.equal(state.shortcutBinder, null, "binder cleared");
            assert.equal(state.presentation, null, "presentation disposed and cleared");
            assert.equal(lifecycleHints, 1, "lifecycle hint fired despite disconnect failure");
            assert.equal(shortcutRestores, 1, "shortcuts restored despite disconnect failure");
            assert.equal(clientDisposed, true, "client disposed despite disconnect failure");
            assert.equal(state.client, null, "client cleared");
            assert.equal(state.liveSet.size, 0, "live set cleared");
            assert.equal(activities.visible, true, "Activities restored");
        } finally {
            ext.disable();
            __setPagerSurfacePresent(false);
            cleanGlobal(scope);
        }
    });

    it("presentation setup failure at the adapter seam still restores Activities through strip disposal", () => {
        // The extension injects no renderer factory, so a throwing
        // presentation construction is only reachable at this seam;
        // the extension's setup-failure catch disposes the strip
        // exactly as mirrored here, and strip disposal is the
        // Activities restore point.
        gjsFake.reset();
        __resetMain();
        __setPagerSurfacePresent(true);
        const activities = lifecycleActivities(true);
        __setSessionPanel({ left: ["activities"], center: [], right: [] });
        __installShellPanelSessionHandler();
        const strip = new GnomePagerStrip({
            logger: silentLogger,
            enabled: true,
            replaceActivities: true,
        });
        assert.equal(strip.attach(), true);
        assert.equal(activities.visible, false);
        const port: PresentationAdapterPort = {
            windowGroup: () => null,
            current: () => null,
            liveHome: () => null,
            outputPaintable: () => false,
            borderPaintable: () => false,
            activeGrab: () => null,
            focusedWindow: () => null,
            invalidWatermark: () => "0",
            structuralWatermark: () => "0",
            tokenOfActor: () => null,
            stage: () => null,
            appearance: () => FALLBACK_APPEARANCE,
            ownedMode: () => false,
            log: silentLogger,
        };
        assert.throws(() => new GnomePresentationAdapter(port, null, {
            strip,
            createRenderer: () => {
                throw new Error("presentation setup failed");
            },
        }));
        strip.dispose();
        assert.equal(activities.visible, true, "setup failure owner path restores Activities");
        assert.equal(__sessionHandlerCount(), 1);
    });

    it("tears down and rethrows when enable fails after the pager strip attaches", () => {
        gjsFake.reset();
        __resetMain();
        gjsFake.wayland = true;
        gjsFake.waylandPresent = true;
        gjsFake.settings = shortcutSettings({}, { "top-bar-pager": true, "replace-activities-button": true });
        gjsFake.pagerSurfacePresent = true;
        const manager = new FakeManager(1);
        const win = new FakeWindow(91, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        try {
            const ext = new OmnitilerExtension();
            // Fault the one unguarded post-attach statement in
            // enable(): the enable-complete log line runs past
            // pager attach, binder, client, tracker and signal
            // wiring with no try/catch, so the guarded section
            // must tear the whole enable down and rethrow
            // instead of stranding the strip, the menu button,
            // the binder or any wiring. The logger swap lands
            // after the debug gate, so patch the live logger
            // when wireSignals connects the extension-settings
            // changed lanes (post-swap, post-attach, pre-log).
            const realSettings = gjsFake.settings as { connect(signal: string, callback: (...args: never[]) => void): number; disconnect(id: number): void };
            const originalConnect = realSettings.connect.bind(realSettings);
            let faultArmed = false;
            realSettings.connect = (signal: string, callback: (...args: never[]) => void): number => {
                const id = originalConnect(signal, callback);
                if (!faultArmed && signal.startsWith("changed::") && signal !== "changed::debug-logging") {
                    faultArmed = true;
                    const state = (ext as unknown as { _state: { log: { info(message: string): void } } | null })._state;
                    assert.ok(state !== null, "state exists at signal wiring");
                    const realInfo = state.log.info.bind(state.log);
                    state.log.info = (message: string): void => {
                        if (message.startsWith("event=enabled")) {
                            throw new Error("post-attach enable failed");
                        }
                        realInfo(message);
                    };
                }
                return id;
            };
            assert.throws(() => ext.enable(), /post-attach enable failed/);
            // The original failure rethrew and the whole enable
            // was torn down synchronously: panel roles cleared,
            // signals disconnected, state cleared (no disable
            // call from Shell would have done this).
            assert.equal((ext as unknown as { _state: unknown })._state, null);
            assert.deepEqual(gjsFake.pagerPanelAdds.map((add) => add.role), ["omnitiler-pager", "omnitiler-pager-strip"]);
            assert.equal(panel.statusArea["omnitiler-pager-strip"], undefined, "strip removed from the panel on abort");
            assert.equal(panel.statusArea["omnitiler-pager"], undefined, "menu button removed from the panel on abort");
            assert.equal([...display.handlers.values()].reduce((total, list) => total + list.length, 0), 0, "all display handlers disconnected on abort");
            // A following disable is a harmless no-op.
            ext.disable();
        } finally {
            cleanGlobal(scope);
        }
    });
});
