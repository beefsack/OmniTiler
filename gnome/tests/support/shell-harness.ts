// Shared GJS-shim boot/planner harness for the extension test files
// split out of shell-bridge.test.ts: fake globals and settings,
// planner bind/capture acceptance, broker drain helpers, and the
// M3 presentation-adapter fixtures.

import assert from "node:assert/strict";

import type { SettingsLike } from "gi://Gio";
import type { WorkspaceLike } from "gi://Meta";
import OmnitilerExtension from "../../src/extension";
import { createOmnitilerLogger } from "../../src/log";
import { captureObservation, type ObserveSnapshot, type OutputIdentityRow } from "../../src/observe";
import { GnomePresentationAdapter, type OverlayRendererLike, type PresentationAdapterPort } from "../../src/presentation";
import { GNOME_SHORTCUT_CATALOG, gnomeShortcutKeyForToken } from "../../src/shortcuts";
import type { ActiveGrabFacts } from "../../src/input";
import { FALLBACK_APPEARANCE, type GnomeAppearance } from "../../src/appearance";
import type { GnomeOverlayAcceptInput, GnomeOverlayAcceptResult, GnomeOverlayHost, GnomeOverlayKind, LiveWindowJoin } from "../../src/overlays";
import type { GnomeTopBarPager } from "../../src/pager";
import type { GnomePagerStrip } from "../../src/pager-strip";
import { parseWorldReply, type WorldReply } from "../../../ts/world-client/src/index";
import { OWNED_DEV_ENV_KEY, ownedIntentReady, type RuntimeState } from "../../src/runtime-state";
import { BrokerEvalTransport, FakeCursorTracker, FakeDisplay, FakeManager, FakeMonitorManager, FakeWindow, FakeWindowActor, FakeWindowGroup, readyConfig, replyShell, shellHost } from "./shell-fakes";
import { gjsFake } from "../gjs/state";
import { __appearPlanner, __completeNextPlannerCall, __fireCapturePause } from "../gjs/Gio";
import { __flushGlue } from "../gjs/GLib";
import { Widget as FakeStWidget } from "../gjs/St";
import { __pressWmAction, __resetMain, layoutManager } from "../gjs/main";

let currentMonitorManager: FakeMonitorManager | null = null;

export function installFakeGlobal(display: FakeDisplay, manager: FakeManager): Record<string, unknown> {
    const scope = globalThis as unknown as Record<string, unknown>;
    const monitorManager = new FakeMonitorManager();
    currentMonitorManager = monitorManager;
    const backend = {
        get_monitor_manager: (): FakeMonitorManager => monitorManager,
        get_stage: (): unknown => null,
        // The display's fake cursor tracker: the FFC lane's
        // subscription target (position-invalidated). Tests
        // fire it through display.cursorTracker and pin its
        // subscriber counts.
        get_cursor_tracker: (): FakeCursorTracker => display.cursorTracker,
    };
    scope.display = display;
    scope.backend = backend;
    scope.workspace_manager = manager;
    return scope;
}

// Omit the cursor-tracker accessor from the installed backend
// (API-missing modelling): the FFC lane must fail closed - no
// subscription, no witness, no cursor facts - never a fallback.
export function omitCursorTrackerAccess(scope: Record<string, unknown>): void {
    const backend = scope.backend as Record<string, unknown> | null;
    if (backend !== null && typeof backend === "object") {
        delete backend.get_cursor_tracker;
    }
}

// Fire the installed backend cursor tracker's
// position-invalidated signal (the production FFC ingress).
export function firePointerInvalidated(display: FakeDisplay): void {
    display.cursorTracker.fire("position-invalidated");
}

// Fire the backend monitor manager's monitors-changed signal (the
// production hotplug seam) on the instance installFakeGlobal wired.
export function fireMonitorsChanged(): void {
    assert.ok(currentMonitorManager !== null, "no fake monitor manager installed");
    currentMonitorManager.fire("monitors-changed");
}

// Drive the transport's `org.gnome.Shell` (PLANNER_TRUSTED_OWNER)
// name watch directly: the fake helpers only dispatch
// PLANNER_SERVICE appearances, so the trusted-owner watch entry
// recorded in gjsFake.watches is fired with `owner` here. This
// exercises the world-client trusted-owner replacement fence
// (reset on a different owner than the bind-pinned one); it does
// not simulate a broker process/owner epoch on the broker side.
export function fireTrustedShellOwner(owner: string): void {
    const watches = gjsFake.watches.filter((watch) => watch.name === "org.gnome.Shell");
    assert.ok(watches.length > 0, "no org.gnome.Shell name watch registered");
    watches[watches.length - 1]?.appeared({}, "org.gnome.Shell", owner);
}

// Join a DisplayConfig connector to its backend monitor index (the
// monitorIndexForConnector seam), so a changed topology factually
// carries a second output instead of collapsing onto index 0.
export function setMonitorConnectorIndex(connector: string, index: number): void {
    assert.ok(currentMonitorManager !== null, "no fake monitor manager installed");
    currentMonitorManager.monitorIndices.set(connector, index);
}

export function cleanGlobal(scope: Record<string, unknown>): void {
    delete scope.display;
    delete scope.backend;
    delete scope.workspace_manager;
}

// Schema-default computational reads shared by the settings
// factories below, so complete-snapshot publications carry the
// shipped defaults unless a test overrides a value.
const SETTINGS_BOOL_DEFAULTS: Record<string, boolean> = {
    // Mirrors the shipped schema default: unset reads true, so
    // GNOME 50+ starts owned (the inhibit probe still gates
    // 48/49). The factories below opt out explicitly for the
    // many native-mode rigs; a rig modelling "unset" uses
    // schemaDefaultSettings() and reads this true.
    "per-display-workspaces": true,
    "workspace-default-tiled": true,
    "border-enabled": true,
    "underlay-enabled": true,
    "cursor-warp": false,
    "focus-follows-cursor": false,
    "border-use-theme": true,
    "drag-preview-enabled": true,
    "pager-highlight-use-theme": true,
    "top-bar-pager": true,
    "replace-activities-button": true,
};

const SETTINGS_INT_DEFAULTS: Record<string, number> = {
    "gaps-inner": 8,
    "gaps-outer": 8,
};

const SETTINGS_DOUBLE_DEFAULTS: Record<string, number> = {
    "border-width": 3,
    "border-gap": 0,
    "border-radius": 10,
    "underlay-extension": -1,
};

const SETTINGS_STRING_DEFAULTS: Record<string, string> = {
    "workspace-mode": "per-output-local",
    "border-color": "#2a82da",
    "underlay-color": "#662a82da",
    "drag-preview-color": "#402a82da",
    "pager-highlight-color": "#2a82da",
    "move-same-axis": "group-with-neighbor",
    "admission-born-maximized": "tile-on-launch",
    "admission-fixed-size": "both-axes-fixed",
    "migration-refill": "last-remaining-workspace",
    "output-switch-target": "active-output",
    "output-fresh-placement": "active-output-last-focused",
};

// One settings fake with a live boolean store and signal
// registry: set_boolean writes through and emits
// changed::<key> synchronously exactly like Gio.Settings, so
// production write paths (app-menu default radios) drive the
// real signal wiring offline. is_writable consults
// gjsFake.settingsUnwritable (default writable).
function liveFakeSettings(
    booleans: Record<string, boolean>,
    strvValues: Map<string, string[]>,
    perDisplayDefault?: boolean,
): SettingsLike {
    const boolValues = new Map<string, boolean>(Object.entries(SETTINGS_BOOL_DEFAULTS));
    boolValues.set("debug-logging", true);
    if (perDisplayDefault !== undefined) {
        boolValues.set("per-display-workspaces", perDisplayDefault);
    }
    for (const [key, value] of Object.entries(booleans)) {
        boolValues.set(key, value);
    }
    const handlers = new Map<number, { signal: string; callback: (...args: never[]) => void }>();
    let nextHandlerId = 1;
    const settings: SettingsLike = {
        // Keys present in the caller's record read through live:
        // tests mutate that record to simulate foreign writes.
        get_boolean: (k: string): boolean => (k in booleans ? booleans[k] === true : boolValues.get(k) === true),
        get_int: (k: string): number => SETTINGS_INT_DEFAULTS[k] ?? 0,
        get_double: (k: string): number => SETTINGS_DOUBLE_DEFAULTS[k] ?? 0,
        get_string: (k: string): string => SETTINGS_STRING_DEFAULTS[k] ?? "",
        get_strv: (k: string): string[] => strvValues.get(k) ?? [],
        set_boolean: (k: string, value: boolean): void => {
            boolValues.set(k, value);
            if (k in booleans) {
                booleans[k] = value;
            }
            const signal = `changed::${k}`;
            for (const handler of [...handlers.values()]) {
                if (handler.signal === signal) {
                    handler.callback(settings as never, k as never);
                }
            }
        },
        is_writable: (k: string): boolean => !gjsFake.settingsUnwritable.has(k),
        connect: (signal: string, callback: (...args: never[]) => void): number => {
            const id = nextHandlerId;
            nextHandlerId += 1;
            handlers.set(id, { signal, callback });
            return id;
        },
        disconnect: (id: number): void => {
            handlers.delete(id);
        },
    };
    return settings;
}

export function fakeSettings(): import("gi://Gio").SettingsLike {
    // Explicit opt-out: native rigs must not silently inherit
    // the schema-default true for per-display-workspaces.
    return liveFakeSettings({}, new Map<string, string[]>(), false);
}

// Settings with no explicit per-display-workspaces value: reads
// fall through to SETTINGS_BOOL_DEFAULTS (the schema default),
// modelling an unset key. Only the owned-entry rig uses this.
export function schemaDefaultSettings(
    overrides: Record<string, string[]> = {},
): import("gi://Gio").SettingsLike {
    const values = new Map<string, string[]>();
    for (const entry of GNOME_SHORTCUT_CATALOG) {
        values.set(gnomeShortcutKeyForToken(entry.token), [...entry.defaultAccelerators]);
    }
    for (const [token, chords] of Object.entries(overrides)) {
        values.set(gnomeShortcutKeyForToken(token), chords);
    }
    return liveFakeSettings({}, values);
}

// Extension settings carrying the binder catalog defaults (an
// empty strv means unbound-empty in the binder, never a default
// chord), with per-test overrides.
export function shortcutSettings(
    overrides: Record<string, string[]> = {},
    booleans: Record<string, boolean> = {},
): import("gi://Gio").SettingsLike {
    const values = new Map<string, string[]>();
    for (const entry of GNOME_SHORTCUT_CATALOG) {
        values.set(gnomeShortcutKeyForToken(entry.token), [...entry.defaultAccelerators]);
    }
    for (const [token, chords] of Object.entries(overrides)) {
        values.set(gnomeShortcutKeyForToken(token), chords);
    }
    return liveFakeSettings(booleans, values, false);
}

export async function bootParked(ext: OmnitilerExtension): Promise<void> {
    __appearPlanner(":1.42");
    ext.enable();
    await acceptPlannerBind();
    await acceptCapture();
    pendingPlannerBody("WaitWorldWake");
}

// Wait (bounded) for a pending planner call, flushing microtasks
// and glue between attempts like the owned-mode entry boot does.
export async function waitForPendingPlannerBody(method: string): Promise<Record<string, unknown>> {
    for (let attempt = 0; attempt < 24; attempt += 1) {
        const call = gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method === method);
        if (call !== undefined) {
            return JSON.parse(call.body) as Record<string, unknown>;
        }
        await flushMicrotasks();
        __flushGlue();
    }
    assert.fail(`no pending ${method} planner call`);
}

export function intentWriteCount(): number {
    return gjsFake.plannerCalls.filter((call) => call.method === "WriteFloatIntent").length;
}

// Answer the production store's seed round with the closed ok
// shape (records empty unless a test seeds durable bytes).
export async function completeIntentSeed(records: Array<{ win: string; data: string }> = []): Promise<Record<string, unknown>> {
    const seed = await waitForPendingPlannerBody("ReadFloatIntent");
    const correlation = seed.correlation_id;
    assert.equal(typeof correlation, "string", "seed read carries a correlation");
    assert.equal(__completeNextPlannerCall(JSON.stringify({
        v: 2, correlation_id: correlation, outcome: "ok", records, stored: records.length, returned: records.length,
    }), "ReadFloatIntent"), true);
    await flushMicrotasks();
    return seed;
}

// Answer the pending production WriteFloatIntent like a real
// planner: `stored` with the exact sent row count settles the
// gate true; the closed rejected shape settles it false.
export async function answerPendingIntentWrite(ok: boolean): Promise<void> {
    const call = await waitForPendingPlannerBody("WriteFloatIntent");
    const correlation = call.correlation_id;
    assert.equal(typeof correlation, "string", "intent write carries a correlation");
    const records = call.records;
    assert.ok(Array.isArray(records), "intent write payload carries records");
    const reply = ok
        ? { v: 2, correlation_id: correlation, outcome: "stored", stored: records.length }
        : { v: 2, correlation_id: correlation, outcome: "rejected", reason: "store-unavailable" };
    assert.equal(__completeNextPlannerCall(JSON.stringify(reply), "WriteFloatIntent"), true);
    await flushMicrotasks();
    __flushGlue();
    await flushMicrotasks();
}

// Real owned-mode boot to the parked wake: enable() itself reads
// the fake OMNITILER_DEV_OWNED_MODE=1 switch, binds by owned
// handshake (never resume), runs the production intent store's
// ReadFloatIntent seed, and lands the first capture. The caller
// keeps its own seed/timing steps after this returns.
export async function bootOwnedParked(ext: OmnitilerExtension): Promise<{
    handshake: Record<string, unknown>;
    capture: Record<string, unknown>;
}> {
    gjsFake.env.set(OWNED_DEV_ENV_KEY, "1");
    __appearPlanner(":1.42");
    ext.enable();
    await flushMicrotasks();
    const hs = pendingPlannerBody("DiscoverWorld");
    assert.equal(hs.type, "handshake", "owned mode binds by handshake, never resume");
    const capsRaw = hs.capabilities;
    assert.ok(capsRaw !== null && typeof capsRaw === "object" && !Array.isArray(capsRaw), "handshake carries capabilities");
    const caps = capsRaw as Record<string, unknown>;
    assert.equal(caps.hostOwned, false, "owned handshake declares hostOwned=false");
    assert.equal(caps.windowSuppression, true, "owned handshake declares windowSuppression");
    assert.equal(caps.stateNeutralSuppression, true);
    assert.equal(caps.levelTriggeredVisibility, true);
    assert.equal(caps.attachedModalDialogs, true);
    assert.equal(caps.nativeSelectorScope, "per-output");
    await acceptPlannerBind();
    await completeIntentSeed();
    const cap = await waitForPendingPlannerBody("DescribeWorld");
    const reportRaw = cap.report;
    assert.ok(reportRaw !== null && typeof reportRaw === "object" && !Array.isArray(reportRaw), "first capture carries a report");
    const report = reportRaw as Record<string, unknown>;
    assert.deepEqual(report.intentRecords, [], "seeded empty intent store rides the first capture");
    await acceptCapture();
    __flushGlue();
    await flushMicrotasks();
    pendingPlannerBody("WaitWorldWake");
    const state = (ext as unknown as { _state: RuntimeState })._state;
    assert.equal(state.ownedMode, true, "real enable resolved owned mode from the dev switch");
    assert.equal(state.visibilityArmed, true, "real enable armed visibility");
    assert.notEqual(state.intentStore, null, "production intent store constructed at enable");
    assert.notEqual(state.intentGate, null, "production intent gate constructed at enable");
    assert.equal(ownedIntentReady(state), true);
    assert.equal(state.intentStore?.isHydrated(state.client?.generation ?? null), true, "intent seed settled for this generation");
    return { handshake: hs, capture: cap };
}

export function creationReply(): Partial<WorldReply> {
    const base = replyShell([]);
    return {
        workspaces: [
            ...base.workspaces,
            { id: "ws-c", out: "o-HDMI-1", bind: "", scope: { kind: "output", out: "o-HDMI-1" }, order: 2, mode: "tiled", exist: true, hold: "", trailing: false },
        ],
        outputs: base.outputs,
        nativeCreations: [{ op: "op-c1", ws: "ws-c", out: "o-HDMI-1" }],
    };
}

export async function bootToCreation(ext: OmnitilerExtension): Promise<void> {
    gjsFake.mutterBooleans.set("dynamic-workspaces", false);
    layoutManager.monitors = [{}];
    __appearPlanner(":1.42");
    ext.enable();
    const config = gjsFake.dbusCalls.find((call) => call.methodName === "GetCurrentState");
    assert.ok(config?.callback);
    config.callback(null, [0, [[["HDMI-1", "ACME", "Mon", "S1"]]]]);
    await flushMicrotasks();
    await acceptPlannerBind();
}

export async function flushMicrotasks(): Promise<void> {
    for (let i = 0; i < 20; i += 1) {
        await Promise.resolve();
    }
    const tick = Promise.withResolvers<void>();
    setImmediate(tick.resolve);
    await tick.promise;
    for (let i = 0; i < 20; i += 1) {
        await Promise.resolve();
    }
}

export async function drainPlannerCalls(): Promise<void> {
    for (let i = 0; i < 16; i += 1) {
        await flushMicrotasks();
        if (!__completeNextPlannerCall("not-a-reply")) {
            return;
        }
    }
    await flushMicrotasks();
}

export function pendingPlannerBody(method: string): Record<string, unknown> {
    const call = gjsFake.plannerCalls.find((entry) => entry.method === method && !entry.completed);
    assert.ok(call, `pending ${method}`);
    return JSON.parse(call.body) as Record<string, unknown>;
}

// Resume-first bind: the first DiscoverWorld of an enable may
// carry the GN5 resume arm, which a fake (never suspended)
// planner refuses with the five-key setup refusal; the adapter
// then handshakes explicitly in the same flight. Returns false
// when the pending call is already the handshake (rebinds after
// a sent resume never re-send it).
export async function refusePendingResume(): Promise<boolean> {
    await flushMicrotasks();
    const pending = gjsFake.plannerCalls.find((entry) => entry.method === "DiscoverWorld" && !entry.completed);
    if (pending === undefined) {
        return false;
    }
    const body = JSON.parse(pending.body) as Record<string, unknown>;
    if (body["type"] !== "resume") {
        return false;
    }
    assert.equal(__completeNextPlannerCall(JSON.stringify({
        v: 4, outcome: "rejected", kind: "resume-unavailable", message: "resume unavailable", gen: "",
    }), "DiscoverWorld"), true);
    await flushMicrotasks();
    return true;
}

// Complete only the handshake leg of a bind (refusing a pending
// resume first), for tests that drive the settings legs by hand.
export async function completePendingHandshake(gen = "gen-1"): Promise<void> {
    await refusePendingResume();
    const hs = pendingPlannerBody("DiscoverWorld");
    assert.equal(hs.type, "handshake");
    assert.equal(__completeNextPlannerCall(JSON.stringify({
        type: "handshake-reply", v: 4, adapter: hs.adapter, req: hs.req, gen, ready: false, kind: "",
    }), "DiscoverWorld"), true);
    await flushMicrotasks();
}

export async function acceptPlannerBind(expected?: boolean): Promise<void> {
    await refusePendingResume();
    const hs = pendingPlannerBody("DiscoverWorld");
    assert.equal(hs.type, "handshake");
    assert.equal(__completeNextPlannerCall(JSON.stringify({
        type: "handshake-reply", v: 4, adapter: hs.adapter, req: hs.req, gen: "gen-1", ready: false, kind: "",
    }), "DiscoverWorld"), true);
    // One complete snapshot flight carries every key, including
    // focus-follows-cursor; `expected` pins that one field.
    await acceptBaselineSettings("accepted", expected);
}

// The single complete settings publication: readiness latches on
// its acceptance for the generation.
export async function acceptBaselineSettings(status = "accepted", expectedFfc?: boolean): Promise<void> {
    await flushMicrotasks();
    const settings = pendingPlannerBody("DiscoverWorld");
    assert.equal(settings.type, "settings");
    assert.ok(settings.values !== null && typeof settings.values === "object", "settings values present");
    if (expectedFfc !== undefined) {
        assert.equal((settings.values as Record<string, unknown>)["focusFollowsCursor"], expectedFfc);
    }
    assert.equal(__completeNextPlannerCall(JSON.stringify({
        type: "settings-reply", v: 4, adapter: settings.adapter, gen: settings.gen, req: settings.req,
        rev: settings.rev, status, diagnostics: [],
    }), "DiscoverWorld"), true);
    await flushMicrotasks();
}

// A live complete-snapshot publication (settings changed signal
// or capture-start divergence), optionally pinning the
// focus-follows-cursor field among its siblings.
export async function acceptPlannerSettings(expected?: boolean): Promise<void> {
    await flushMicrotasks();
    const settings = pendingPlannerBody("DiscoverWorld");
    assert.equal(settings.type, "settings");
    if (expected !== undefined) {
        assert.equal((settings.values as Record<string, unknown>)["focusFollowsCursor"], expected);
    }
    assert.equal(__completeNextPlannerCall(JSON.stringify({
        type: "settings-reply", v: 4, adapter: settings.adapter, gen: settings.gen, req: settings.req,
        rev: settings.rev, status: "accepted", diagnostics: [],
    }), "DiscoverWorld"), true);
    await flushMicrotasks();
}

export async function acceptCapture(extra: Partial<WorldReply> = {}): Promise<void> {
    const capture = pendingPlannerBody("DescribeWorld");
    const reply = replyShell([], { workspaces: [], outputs: [], ...extra });
    const { suspendedOutput, ...presentation } = reply.presentation;
    const wire = JSON.stringify({
        ...reply,
        presentation: suspendedOutput === null ? presentation : reply.presentation,
        workspaces: reply.workspaces.map(({ trailing, ...row }) => trailing ? { ...row, trailing } : row),
        transfers: reply.transfers.map((row) => ({ ...row, detachedDestination: null })),
        v: 4, adapter: capture.adapter, gen: capture.gen, req: capture.source,
        source: capture.source, nativeInvalid: capture.nativeInvalid,
    });
    assert.ok(parseWorldReply(wire), `invalid fake planner reply: ${wire}`);
    assert.equal(__completeNextPlannerCall(wire, "DescribeWorld"), true);
    await flushMicrotasks();
}

// --- broker_world_eval integration (Blocking #4) ---
// Planner calls recorded by the Gio fake are forwarded to the
// real broker; replies (parsed) are collected for assertions.
// Forwarding is sequential in recorded order, so a GNOME-mode
// transport (`BrokerEvalTransport.start({ gnome: true })`) commits
// lifecycle DiscoverWorld arms in exactly the order the shell
// issued them. WaitWorldWake stays parked: the eval seam has no
// wait route in either mode.
export interface BrokerReplyRecord {
    readonly method: string;
    readonly reply: Record<string, unknown>;
}

export async function drainPlannerToBroker(
    transport: BrokerEvalTransport,
    replies: BrokerReplyRecord[],
): Promise<void> {
    for (let round = 0; round < 64; round += 1) {
        await flushMicrotasks();
        const call = gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method !== "WaitWorldWake");
        if (call === undefined) {
            return;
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
    }
    assert.fail("planner drain did not park on a wait");
}

// Fail the latest DisplayConfig fetch (the callback resolves with
// an error, exactly like a refused/timed-out GetCurrentState).
export function failDisplayConfig(): void {
    const config = [...gjsFake.dbusCalls].reverse().find((call) => call.methodName === "GetCurrentState" && call.callback);
    assert.ok(config?.callback);
    config.callback(null, new Error("fake GetCurrentState failed"));
}

export function completeDisplayConfig(
    monitors: ReadonlyArray<readonly [string, string, string, string]> = [["HDMI-1", "ACME", "Mon", "S1"]],
): void {
    // Latest fetch wins: later enables append their own call and
    // earlier callbacks belong to disposed states.
    const config = [...gjsFake.dbusCalls].reverse().find((call) => call.methodName === "GetCurrentState" && call.callback);
    assert.ok(config?.callback);
    config.callback(null, [0, monitors.map((spec) => [spec])]);
}

export interface BrokerWorkspaceRow {
    readonly id: string;
    readonly out: string;
    readonly bind: string;
    readonly mode: string;
}

export function lastCaptureReply(replies: readonly BrokerReplyRecord[]): Record<string, unknown> {
    for (let index = replies.length - 1; index >= 0; index -= 1) {
        if (replies[index]?.method === "DescribeWorld") {
            return replies[index]?.reply ?? {};
        }
    }
    assert.fail("no capture reply recorded");
}

export function workspaceRows(reply: Record<string, unknown>): BrokerWorkspaceRow[] {
    const rows = reply["workspaces"];
    assert.ok(Array.isArray(rows), `capture reply carries no workspaces: ${JSON.stringify(reply).slice(0, 400)}`);
    return rows as BrokerWorkspaceRow[];
}

export function bindShortcutLane(): void {
    __fireCapturePause(false);
    __flushGlue();
}

// Presses toggle-workspace-tiling and returns the inline command
// riding the resulting capture, or undefined when the press
// failed closed before queueing anything.
export async function pressToggleWorkspaceTiling(): Promise<Record<string, unknown> | undefined> {
    assert.equal(__pressWmAction("toggle-workspace-tiling"), true);
    __flushGlue();
    await flushMicrotasks();
    const call = gjsFake.plannerCalls.find((entry) => !entry.completed && entry.method === "DescribeWorld");
    if (call === undefined) {
        return undefined;
    }
    const body = JSON.parse(call.body) as Record<string, unknown>;
    const inline = body["inlineCommands"] as Array<Record<string, unknown>> | undefined;
    return inline?.[0];
}

export function grabEvent(typeValue: number, button: number, keySymbol: number): Record<string, unknown> {
    return {
        type: (): number => typeValue,
        get_button: (): number => button,
        get_key_symbol: (): number => keySymbol,
        get_flags: (): number => 0,
    };
}

export function outputRow(out: string, monitorIndex: number | null, scale: number | null = 1): OutputIdentityRow {
    return {
        out,
        connector: "HDMI-1",
        manufacturer: "ACME",
        model: "Mon",
        serial: "S1",
        full: { x: 0, y: 0, w: 1920, h: 1080 },
        work: { x: 0, y: 0, w: 1920, h: 1040 },
        scale,
        monitorIndex,
    };
}

export function snapshotWith(outputs: OutputIdentityRow[], primaryOnly: boolean, order: string[] = ["w0"]): ObserveSnapshot {
    return {
        windows: [],
        native: [{ out: "o0", order, current: order[0] ?? "", occupancy: [] }],
        focusedGlobal: "",
        foregroundKnown: false,
        complete: true,
        workspaceCount: order.length,
        primaryOnly,
        displayConfig: { kind: "unavailable" },
        outputs,
    };
}

export const emptyRetained = { frames: [], members: [], views: [], states: [], creations: [], focus: [] };

// --- M3 presentation adapter (unit) ---

export class FakeOverlayRenderer implements OverlayRendererLike {
    host: GnomeOverlayHost | null = null;
    readonly accepts: GnomeOverlayAcceptInput[] = [];
    result: GnomeOverlayAcceptResult = {
        borderShown: false,
        underlayShown: false,
        previewShown: false,
        underlay: { status: "hidden", reason: "idle", baseRev: null },
        underlayStackingFailed: false,
    };
    invalidateCount = 0;
    destroyed = false;

    accept(input: GnomeOverlayAcceptInput): GnomeOverlayAcceptResult {
        this.accepts.push(input);
        return this.result;
    }

    readonly hideRetiredCalls: Array<{ input: GnomeOverlayAcceptInput; kinds: readonly GnomeOverlayKind[] }> = [];

    hideRetired(input: GnomeOverlayAcceptInput, kinds: readonly GnomeOverlayKind[]): GnomeOverlayAcceptResult {
        this.hideRetiredCalls.push({ input, kinds: [...kinds] });
        return this.result;
    }

    restackCount = 0;

    restack(): GnomeOverlayAcceptResult {
        this.restackCount += 1;
        return this.result;
    }

    restyleCount = 0;

    restyle(): GnomeOverlayAcceptResult {
        this.restyleCount += 1;
        return this.result;
    }

    invalidate(): void {
        this.invalidateCount += 1;
    }

    destroy(): void {
        this.destroyed = true;
    }
}

export interface AdapterHarnessState {
    appearance: GnomeAppearance | null;
    watermark: string;
    structural: string;
    grab: ActiveGrabFacts | null;
    focused: string | null;
    home: { out: string; ws: string } | null;
    paintable: ((out: string) => boolean) | null;
    borderPaintable: ((out: string) => boolean) | null;
    joins: Map<string, LiveWindowJoin>;
    currentThrows: boolean;
    ownedMode: boolean;
    tokens: Map<unknown, string>;
    group: unknown;
    warns: string[];
    debugs: string[];
}

export function makeAdapterHarness(): {
    adapter: GnomePresentationAdapter;
    renderer: FakeOverlayRenderer;
    state: AdapterHarnessState;
    pagerState: { updates: unknown[]; clears: number; disposed: boolean; highlights: string[]; disposeThrows: boolean };
    stripState: { updates: unknown[]; clears: number; disposed: boolean; highlights: string[]; disposeThrows: boolean };
} {
    const renderer = new FakeOverlayRenderer();
    const pagerState = {
        updates: [] as unknown[],
        clears: 0,
        disposed: false,
        highlights: [] as string[],
        disposeThrows: false,
    };
    const pager = {
        ready: true,
        updatePresentation: (p: unknown): void => { pagerState.updates.push(p); },
        setHighlightStyle: (color: string): void => { pagerState.highlights.push(color); },
        clear: (): void => { pagerState.clears += 1; },
        dispose: (): void => {
            if (pagerState.disposeThrows) {
                throw new Error("menu pager dispose failed");
            }
            pagerState.disposed = true;
        },
    } as unknown as GnomeTopBarPager;
    const stripState = {
        updates: [] as unknown[],
        clears: 0,
        disposed: false,
        highlights: [] as string[],
        disposeThrows: false,
    };
    const strip = {
        ready: true,
        updatePresentation: (p: unknown): void => { stripState.updates.push(p); },
        setHighlightStyle: (color: string): void => { stripState.highlights.push(color); },
        clear: (): void => { stripState.clears += 1; },
        dispose: (): void => {
            if (stripState.disposeThrows) {
                throw new Error("pager strip dispose failed");
            }
            stripState.disposed = true;
        },
    } as unknown as GnomePagerStrip;
    const state: AdapterHarnessState = {
        appearance: null,
        watermark: "1",
        structural: "0",
        grab: null,
        focused: "71",
        home: { out: "o-HDMI-1", ws: "w0" },
        paintable: null,
        borderPaintable: null,
        joins: new Map(),
        currentThrows: false,
        ownedMode: false,
        tokens: new Map(),
        group: null,
        warns: [],
        debugs: [],
    };
    const logger = {
        debug: (m: string): void => { state.debugs.push(m); },
        info: (): void => undefined,
        warn: (m: string): void => { state.warns.push(m); },
        error: (): void => undefined,
    } as unknown as ReturnType<typeof createOmnitilerLogger>;
    const port: PresentationAdapterPort = {
        windowGroup: (): unknown => state.group,
        current: (win: string): LiveWindowJoin | null => {
            if (state.currentThrows) {
                throw new Error("join unreadable");
            }
            return state.joins.get(win) ?? null;
        },
        liveHome: (): { out: string; ws: string } | null => state.home,
        outputPaintable: (out: string): boolean => state.paintable === null ? true : state.paintable(out),
        borderPaintable: (out: string): boolean => state.borderPaintable !== null
            ? state.borderPaintable(out)
            : state.paintable === null ? true : state.paintable(out),
        activeGrab: (): ActiveGrabFacts | null => state.grab,
        focusedWindow: (): string | null => state.focused,
        invalidWatermark: (): string => state.watermark,
        structuralWatermark: (): string => state.structural,
        tokenOfActor: (actor: unknown): string | null => state.tokens.get(actor) ?? null,
        appearance: (): GnomeAppearance => state.appearance ?? FALLBACK_APPEARANCE,
        ownedMode: (): boolean => state.ownedMode === true,
        stage: (): unknown => null,
        log: logger,
    };
    const adapter = new GnomePresentationAdapter(port, pager, {
        createRenderer: (host: GnomeOverlayHost): OverlayRendererLike => {
            renderer.host = host;
            return renderer;
        },
        strip,
    });
    return { adapter, renderer, state, pagerState, stripState };
}

export function adapterSnapshot(windows: FakeWindow[], focus: FakeWindow | null, manager: FakeManager): ObserveSnapshot {
    const display = new FakeDisplay(manager, windows, focus);
    const snap = captureObservation(shellHost(display), [], readyConfig());
    assert.ok(snap !== null);
    return snap;
}

export function grabFacts(kind: "move" | "resize", token: string | null, stale = false, id = "g1"): ActiveGrabFacts {
    return { id, token, kind, keyboard: false, stale };
}

export function visibleBorderPresentation(witness: { win: string; obs: string; frame: readonly [number, number, number, number]; foreground: string }): WorldReply["presentation"] {
    const base = replyShell([]).presentation;
    return {
        ...base,
        foreground: "71",
        border: {
            visible: true, reason: "", subject: "71", outsets: [0, 0, 0, 0], width: 2, radius: 6,
            witness: {
                win: witness.win, obs: witness.obs, foreground: witness.foreground,
                frame: [witness.frame[0], witness.frame[1], witness.frame[2], witness.frame[3]],
            },
        },
        pager: [{
            out: "o-HDMI-1",
            workspaces: [{
                id: "ws-a", ordinal: 0, label: "1", current: true, occupied: true,
                containsFocused: true, trailing: false,
                windows: [{ win: "71", frame: [10, 20, 200, 150] }],
            }],
        }],
    };
}

// --- M3 lifecycle through enable() ---

export function m3Setup(winSeq = 71): {
    manager: FakeManager;
    win: FakeWindow;
    display: FakeDisplay;
    scope: Record<string, unknown>;
    group: FakeWindowGroup;
    ext: OmnitilerExtension;
    widgetsBefore: number;
} {
    gjsFake.reset();
    __resetMain();
    layoutManager.monitors = [{}];
    gjsFake.settings = shortcutSettings();
    const manager = new FakeManager(1);
    const win = new FakeWindow(winSeq, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
    const display = new FakeDisplay(manager, [win], win);
    const scope = installFakeGlobal(display, manager);
    const group = new FakeWindowGroup();
    const actor = win.get_compositor_private() as unknown as FakeWindowActor;
    group.insert_child_above(actor, null);
    scope.window_group = group;
    const widgetsBefore = FakeStWidget.instances.length;
    return { manager, win, display, scope, group, ext: new OmnitilerExtension(), widgetsBefore };
}

export function m3BorderWidget(widgetsBefore: number, needle = "-st-accent-color"): FakeStWidget | undefined {
    return FakeStWidget.instances.slice(widgetsBefore).find(
        (w) => typeof w.style === "string" && w.style.includes(needle),
    );
}

export function m3PreviewWidget(widgetsBefore: number): FakeStWidget | undefined {
    // Stored drag-preview default #402a82da renders with the
    // unrounded alpha 64/255 in both fill and border.
    return FakeStWidget.instances.slice(widgetsBefore).find(
        (w) => typeof w.style === "string" && w.style.includes("rgba(42, 130, 218, 0.25098039215686274)"),
    );
}

export function m3ReportWitness(body: Record<string, unknown>): { win: string; obs: string; frame: [number, number, number, number]; foreground: string } {
    const report = body.report as { presentation?: { witness?: unknown } };
    const witness = report.presentation?.witness as { win: string; obs: string; frame: [number, number, number, number]; foreground: string } | null | undefined;
    assert.ok(witness !== null && witness !== undefined, `report witness present: ${JSON.stringify(report.presentation)}`);
    return witness;
}

export async function m3WakeAndCapture(ext: OmnitilerExtension): Promise<Record<string, unknown>> {
    void ext;
    await flushMicrotasks();
    await flushMicrotasks();
    return pendingPlannerBody("DescribeWorld");
}
