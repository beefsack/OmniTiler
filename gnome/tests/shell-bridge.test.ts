// Shell-bridge offline tests: observe/apply/compat/log against honest
// fake Meta shapes, plus enable/disable sequencing through the Node
// GJS shims (tests/gjs). No live Shell, no broker. The fakes mirror
// the gnome/src/gjs.d.ts structural surface (canonical decimal
// stable-sequence identity, boxed-rect returns, workspace roster
// membership).

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync } from "node:fs";
import { createInterface } from "node:readline";
import { dirname, join, resolve } from "node:path";

import Meta from "gi://Meta";
import type { DisplayLike, Rectangle, WindowLike, WorkspaceLike, WorkspaceManagerLike } from "gi://Meta";
import {
    applyWorldReply,
    type ApplyHost,
} from "../src/apply";
import {
    createOmnitilerLogger,
} from "../src/log";
import {
    captureObservation,
    normalizeScopeClassList,
    windowMatchesScope,
    WorkspaceLifetimeIds,
    type DisplayConfigState,
    type ShellHost,
} from "../src/observe";
import { readMaximized, compatUnmaximize, readFrameRect } from "../src/compat";
import { buildReport, primaryOutputId } from "../src/report";
import OmnitilerExtension, {
    boundLogicalWorkspaceId,
    completePendingCreations,
    gnomeCapabilities,
    gnomeIdentity,
    mergeCreationAttempt,
    nextEmittedTracking,
    parseDisplayConfigMonitors,
    publishWorkspaceBindings,
    workspaceBindingKey,
    type CreationLaneState,
    type PendingCreationState,
} from "../src/extension";
import { GNOME_SHORTCUT_CATALOG } from "../src/shortcuts";
import {
    GnomePresentationAdapter,
    cssPxFromActorUnits,
    deriveHiddenWorkspace,
    deriveMoveWindow,
    derivePagerFrames,
    derivePagerOrder,
    themeScaleFactor,
    type OverlayRendererLike,
    type PresentationAdapterPort,
} from "../src/presentation";
import type { ActiveGrabFacts } from "../src/input";
import type {
    GnomeOverlayAcceptInput,
    GnomeOverlayAcceptResult,
    GnomeOverlayKind,
    LiveWindowJoin,
} from "../src/overlays";
import type { GnomeTopBarPager } from "../src/pager";
import { Widget as FakeStWidget } from "./gjs/St";
import type { ObserveSnapshot, OutputIdentityRow } from "../src/observe";
import { parseWorldReply, type WorldReply } from "../../ts/world-client/src/index";
import { gjsFake } from "./gjs/state";
import { __appearPlanner, __completeNextPlannerCall, __fireCapturePause, __fireMutterChanged, __vanishPlanner } from "./gjs/Gio";
import { __flushGlue, __pendingGlue } from "./gjs/GLib";
import { __clutterFilterCount, __fireClutterFilter } from "./gjs/Clutter";
import { __fireOverview, __pressWmAction, __resetMain, __setPagerSurfacePresent, __setSessionLocked, __setSessionLockUnreadable, layoutManager, overview, panel } from "./gjs/main";

// Real-broker line transport for the toggle-workspace-tiling
// integration tests below: planner calls recorded by the Gio fake
// are forwarded verbatim to broker_world_eval and its replies are
// completed back into the fake, so the full production enable ->
// binder -> client -> broker route runs offline. Mirrors the
// conformance harness transport; the eval seam has no wait route,
// so WaitWorldWake calls are simply never forwarded.
function brokerRepoRoot(): string {
    let dir = resolve(process.cwd());
    for (let depth = 0; depth < 5; depth += 1) {
        if (existsSync(join(dir, "Cargo.toml"))) {
            return dir;
        }
        dir = dirname(dir);
    }
    throw new Error("repo root not found");
}

class BrokerEvalTransport {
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
            spawn("cargo", ["run", "--offline", "-q", "-p", "tiler-broker", "--example", "broker_world_eval"], {
                cwd: brokerRepoRoot(),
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

    call(method: string, payload: string): Promise<string> {
        if (this.dead !== null) {
            return Promise.reject(new Error(this.dead));
        }
        const line = JSON.stringify({ method, body: payload });
        const { promise, resolve, reject } = Promise.withResolvers<string>();
        this.waiters.push({ resolve, reject });
        this.proc.stdin?.write(`${line}\n`, (error) => {
            if (error) {
                reject(error instanceof Error ? error : new Error(String(error)));
            }
        });
        return promise;
    }

    async close(): Promise<void> {
        try {
            this.proc.stdin?.end();
        } catch (error) {
            void error;
        }
        // The process is a throwaway fixture and every forwarded
        // call has been awaited by now, so the exit event (not a
        // wall-clock wait) is the only signal close needs.
        try {
            this.proc.kill("SIGKILL");
        } catch (error) {
            void error;
        }
        const { promise, resolve } = Promise.withResolvers<void>();
        if (this.proc.exitCode !== null || this.proc.signalCode !== null) {
            resolve();
        } else {
            this.proc.once("exit", () => resolve());
        }
        await promise;
    }
}

// MetaWindowActor fake mirroring the renderer joins: cached per
// window (exact-identity joins), parent-group membership, signal
// connect/disconnect, identity transform and frame-tracking
// allocation, plus get_meta_window for wire-token walks.
class FakeWindowActor {
    parent: unknown = null;
    readonly handlers = new Map<string, Array<{ id: number; cb: (...a: never[]) => void }>>();
    disconnectCount = 0;
    private nextHandlerId = 1;

    constructor(readonly window: FakeWindow) {}

    is_destroyed(): boolean {
        return this.window.destroyed;
    }

    get_meta_window(): FakeWindow {
        return this.window;
    }

    get_parent(): unknown {
        return this.parent;
    }

    get_translation(): readonly [number, number] {
        return [0, 0];
    }

    get_scale(): readonly [number, number] {
        return [1, 1];
    }

    get_pivot_point(): readonly [number, number] {
        return [0, 0];
    }

    get_position(): readonly [number, number] {
        return [this.window.rect.x, this.window.rect.y];
    }

    get_size(): readonly [number, number] {
        return [this.window.rect.width, this.window.rect.height];
    }

    get_visible(): boolean {
        return !this.window.destroyed;
    }

    connect(signal: string, cb: (...a: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        const list = this.handlers.get(signal) ?? [];
        list.push({ id, cb });
        this.handlers.set(signal, list);
        return id;
    }

    disconnect(id: number): void {
        this.disconnectCount += 1;
        for (const [signal, list] of this.handlers) {
            this.handlers.set(signal, list.filter((h) => h.id !== id));
        }
    }

    fire(signal: string): void {
        for (const h of [...(this.handlers.get(signal) ?? [])]) {
            h.cb();
        }
    }

    handlerCount(): number {
        let total = 0;
        for (const list of this.handlers.values()) {
            total += list.length;
        }
        return total;
    }
}

// Clutter window-group fake: one-parent child order with the
// insert/remove surface the overlay renderer pins through.
class FakeWindowGroup {
    readonly childrenArr: unknown[] = [];
    private nextHandlerId = 1;
    readonly handlers = new Map<string, Array<{ id: number; cb: (...a: never[]) => void }>>();

    get_children(): readonly unknown[] {
        return [...this.childrenArr];
    }

    get_parent(): unknown {
        return null;
    }

    connect(signal: string, cb: (...a: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        const list = this.handlers.get(signal) ?? [];
        list.push({ id, cb });
        this.handlers.set(signal, list);
        return id;
    }

    disconnect(id: number): void {
        for (const [signal, list] of this.handlers) {
            this.handlers.set(signal, list.filter((h) => h.id !== id));
        }
    }

    private detach(child: unknown): void {
        const index = this.childrenArr.indexOf(child);
        if (index >= 0) {
            this.childrenArr.splice(index, 1);
        }
        if (child !== null && typeof child === "object" && "parent" in child) {
            (child as { parent: unknown }).parent = null;
        }
    }

    private attach(child: unknown, index: number): void {
        this.detach(child);
        const at = Math.max(0, Math.min(index, this.childrenArr.length));
        this.childrenArr.splice(at, 0, child);
        if (child !== null && typeof child === "object" && "parent" in child) {
            (child as { parent: unknown }).parent = this;
        }
    }

    insert_child_above(child: unknown, sibling: unknown): void {
        if (sibling === null || sibling === undefined) {
            this.attach(child, this.childrenArr.length);
            return;
        }
        const index = this.childrenArr.indexOf(sibling);
        this.attach(child, index < 0 ? this.childrenArr.length : index + 1);
    }

    insert_child_below(child: unknown, sibling: unknown): void {
        if (sibling === null || sibling === undefined) {
            this.attach(child, 0);
            return;
        }
        const index = this.childrenArr.indexOf(sibling);
        this.attach(child, index < 0 ? 0 : index);
    }

    set_child_above_sibling(child: unknown, sibling: unknown): void {
        this.insert_child_above(child, sibling);
    }

    set_child_below_sibling(child: unknown, sibling: unknown): void {
        this.insert_child_below(child, sibling);
    }

    remove_child(child: unknown): void {
        this.detach(child);
    }
}

class FakeWindow implements WindowLike {
    stableSequence: number;
    rect: { x: number; y: number; width: number; height: number };
    minimized = false;
    maximizedH = false;
    maximizedV = false;
    fullscreen = false;
    private _above = false;
    windowType = 0;
    appId: string | null;
    destroyed = false;
    activated = false;
    moveCalls: Array<[boolean, number, number, number, number]> = [];
    unmaximizeFlags: number | null = null;
    stickCalls = 0;
    alwaysOnAll = false;
    onAllWorkspaces = false;
    workspaceCalls: WorkspaceLike[] = [];
    monitorCalls: number[] = [];
    workspace: WorkspaceLike | null;
    manager: WorkspaceManagerLike | null = null;
    monitor = 0;
    transientForWin: WindowLike | null = null;

    constructor(seq: number, appId: string | null, rect: { x: number; y: number; width: number; height: number }, workspace: WorkspaceLike | null) {
        this.stableSequence = seq;
        this.appId = appId;
        this.rect = rect;
        this.workspace = workspace;
    }

    get_stable_sequence(): number { return this.stableSequence; }
    get_frame_rect(): Rectangle {
        return { x: this.rect.x, y: this.rect.y, width: this.rect.width, height: this.rect.height };
    }
    move_resize_frame(userOp: boolean, x: number, y: number, w: number, h: number): void {
        this.moveCalls.push([userOp, x, y, w, h]);
        this.rect = { x, y, width: w, height: h };
    }
    get_window_type(): import("gi://Meta").WindowType { return this.windowType as import("gi://Meta").WindowType; }
    is_hidden(): boolean { return false; }
    allows_resize(): boolean { return true; }
    get_title(): string { return "fake"; }
    get_wm_class(): string | null { return this.appId; }
    get_sandboxed_app_id(): string | null { return this.appId; }
    get_workspace(): WorkspaceLike | null { return this.workspace; }
    get_monitor(): number { return this.monitor; }
    is_fullscreen(): boolean { return this.fullscreen; }
    get_maximize_flags(): number {
        return (this.maximizedH ? 1 : 0) | (this.maximizedV ? 2 : 0);
    }
    is_maximized(): boolean {
        return this.maximizedH || this.maximizedV;
    }
    get maximized_horizontally(): boolean { return this.maximizedH; }
    set maximized_horizontally(v: boolean) { this.maximizedH = v; }
    get maximized_vertically(): boolean { return this.maximizedV; }
    set maximized_vertically(v: boolean) { this.maximizedV = v; }
    get above(): boolean { return this._above; }
    set above(v: boolean) { this._above = v; }
    get_transient_for(): WindowLike | null { return this.transientForWin; }
    is_on_all_workspaces(): boolean { return this.onAllWorkspaces; }
    is_always_on_all_workspaces(): boolean { return this.alwaysOnAll; }
    change_workspace(ws: WorkspaceLike): void { this.workspace = ws; this.workspaceCalls.push(ws); }
    move_to_monitor(monitor: number): void { this.monitor = monitor; this.monitorCalls.push(monitor); }
    is_above(): boolean { return this._above; }
    get_layer(): import("gi://Meta").StackLayer { return 2 as import("gi://Meta").StackLayer; }
    get_pid(): number { return 0; }
    actor: FakeWindowActor | null = null;

    get_compositor_private(): import("gi://Meta").WindowActorLike | null {
        if (this.destroyed) {
            return null;
        }
        if (this.actor === null) {
            this.actor = new FakeWindowActor(this);
        }
        return this.actor as unknown as import("gi://Meta").WindowActorLike;
    }
    maximize(_flags?: number): void { this.maximizedH = true; this.maximizedV = true; }
    unmaximize(flags?: number): void { this.unmaximizeFlags = flags ?? 0; this.maximizedH = false; this.maximizedV = false; }
    set_unmaximize_flags(flags: number): void { this.unmaximizeFlags = flags; }
    make_fullscreen(): void { this.fullscreen = true; }
    unmake_fullscreen(): void { this.fullscreen = false; }
    stick(): void { this.stickCalls += 1; }
    unstick(): void { this.stickCalls -= 1; }
    activate(_time: number): void { this.activated = true; }
    readonly handlers = new Map<string, Array<{ id: number; cb: (...a: never[]) => void }>>();
    disconnectCount = 0;
    private nextHandlerId = 1;
    connect(signal: string, cb: (...a: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        const list = this.handlers.get(signal) ?? [];
        list.push({ id, cb });
        this.handlers.set(signal, list);
        return id;
    }
    disconnect(id: number): void {
        this.disconnectCount += 1;
        for (const [signal, list] of this.handlers) {
            this.handlers.set(signal, list.filter((h) => h.id !== id));
        }
    }
    handlerTotal(): number {
        let total = 0;
        for (const list of this.handlers.values()) {
            total += list.length;
        }
        return total;
    }
    fire(signal: string, ...args: never[]): void {
        for (const h of [...(this.handlers.get(signal) ?? [])]) {
            h.cb(...args);
        }
    }
}

class FakeWorkspace implements WorkspaceLike {
    idx: number;
    activatedAt: number | null = null;
    manager: FakeManager | null = null;
    windows: WindowLike[] = [];
    activate(time: number): void { this.activatedAt = time; }
    constructor(idx: number) { this.idx = idx; }
    index(): number { return this.idx; }
    get_work_area_for_monitor(_m: number): Rectangle { return { x: 0, y: 0, width: 1920, height: 1040 }; }
    get_work_area_all_monitors(): Rectangle { return { x: 0, y: 0, width: 1920, height: 1040 }; }
    list_windows(): WindowLike[] { return this.windows; }
    connect(_s: string, _cb: (...a: never[]) => void): number { return 1; }
    disconnect(_id: number): void { /* fake */ }
}

class FakeManager implements WorkspaceManagerLike {
    workspaces: FakeWorkspace[] = [];
    constructor(count: number) {
        for (let i = 0; i < count; i += 1) {
            const ws = new FakeWorkspace(i);
            ws.manager = this;
            this.workspaces.push(ws);
        }
    }
    get_n_workspaces(): number { return this.workspaces.length; }
    get_workspace_by_index(index: number): WorkspaceLike | null { return this.workspaces[index] ?? null; }
    // M3: when true the roster read throws (unreadable roster must
    // veto creation, never fabricate an empty before-roster).
    throwOnGetWorkspaces = false;
    get_workspaces(): WorkspaceLike[] {
        if (this.throwOnGetWorkspaces) {
            throw new Error("fake roster unreadable");
        }
        return this.workspaces;
    }
    get_active_workspace(): WorkspaceLike | null { return this.workspaces[0] ?? null; }
    get_active_workspace_index(): number { return 0; }
    appendedWorkspaces: FakeWorkspace[] = [];
    removedWorkspaces: WorkspaceLike[] = [];
    // H1: GIR arity recordings pin append(activate, timestamp) and
    // remove(ws, timestamp) - a missing/shifted argument fails here.
    appendCalls: Array<{ via: string; activate: boolean; timestamp: number }> = [];
    removeCalls: Array<{ workspace: WorkspaceLike; timestamp: number }> = [];
    throwOnAppend = false;
    append_workspace(activate: boolean, timestamp: number): WorkspaceLike {
        this.appendCalls.push({ via: "append_workspace", activate, timestamp });
        if (this.throwOnAppend) {
            throw new Error("fake append refused");
        }
        const ws = new FakeWorkspace(this.workspaces.length);
        ws.manager = this;
        this.workspaces.push(ws);
        this.appendedWorkspaces.push(ws);
        return ws;
    }
    append_new_workspace(activate: boolean, timestamp: number): WorkspaceLike {
        this.appendCalls.push({ via: "append_new_workspace", activate, timestamp });
        if (this.throwOnAppend) {
            throw new Error("fake append refused");
        }
        const ws = new FakeWorkspace(this.workspaces.length);
        ws.manager = this;
        this.workspaces.push(ws);
        this.appendedWorkspaces.push(ws);
        return ws;
    }
    remove_workspace(workspace: WorkspaceLike, timestamp: number): void {
        this.removeCalls.push({ workspace, timestamp });
        const index = this.workspaces.indexOf(workspace as FakeWorkspace);
        if (index >= 0) {
            this.workspaces.splice(index, 1);
        }
        this.removedWorkspaces.push(workspace);
    }
    readonly handlers = new Map<string, Array<{ id: number; cb: (...a: never[]) => void }>>();
    disconnectCount = 0;
    private nextHandlerId = 1;
    connect(signal: string, cb: (...a: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        const list = this.handlers.get(signal) ?? [];
        list.push({ id, cb });
        this.handlers.set(signal, list);
        return id;
    }
    disconnect(id: number): void {
        this.disconnectCount += 1;
        for (const [signal, list] of this.handlers) {
            this.handlers.set(signal, list.filter((h) => h.id !== id));
        }
    }
}

class FakeDisplay implements DisplayLike {
    manager: FakeManager;
    windows: FakeWindow[];
    focus: FakeWindow | null;
    constructor(manager: FakeManager, windows: FakeWindow[], focus: FakeWindow | null) {
        this.manager = manager;
        this.windows = windows;
        this.focus = focus;
    }
    get_workspace_manager(): WorkspaceManagerLike { return this.manager; }
    list_all_windows(): WindowLike[] { return this.windows; }
    get_tab_list(_f: number, _w: WorkspaceLike | null): WindowLike[] { return this.windows; }
    get_focus_window(): WindowLike | null { return this.focus; }
    get_n_monitors(): number { return 1; }
    get_monitor_geometry(_m: number): Rectangle { return { x: 0, y: 0, width: 1920, height: 1080 }; }
    get_monitor_scale(_m: number): number { return 1; }
    get_primary_monitor(): number { return 0; }
    get_current_monitor(): number { return 0; }
    get_current_time(): number { return 42; }
    monitorFullscreen = false;
    get_monitor_in_fullscreen(_m: number): boolean { void _m; return this.monitorFullscreen; }
    // Shortcut conflict probe recordings: every probed chord in
    // call order; ids start at 101, conflicts return 0 (NONE).
    acceleratorChords: string[] = [];
    acceleratorConflicts = new Set<string>();
    // "nonboolean" makes ungrab_accelerator return an unreadable
    // value the extension adapter must throw on (never coerce);
    // every attempt is recorded so binder retries are observable.
    ungrabMode: "true" | "nonboolean" = "true";
    ungrabAttempts: number[] = [];
    private nextAcceleratorId = 100;
    grab_accelerator(chord: string, _flags?: number): number {
        this.acceleratorChords.push(chord);
        if (this.acceleratorConflicts.has(chord)) {
            return 0;
        }
        this.nextAcceleratorId += 1;
        return this.nextAcceleratorId;
    }
    ungrab_accelerator(_id: number): boolean {
        this.ungrabAttempts.push(_id);
        if (this.ungrabMode === "nonboolean") {
            return undefined as unknown as boolean;
        }
        return true;
    }
    readonly handlers = new Map<string, Array<{ id: number; cb: (...a: never[]) => void }>>();
    disconnectCount = 0;
    private nextHandlerId = 1;
    connect(signal: string, cb: (...a: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        const list = this.handlers.get(signal) ?? [];
        list.push({ id, cb });
        this.handlers.set(signal, list);
        return id;
    }
    disconnect(id: number): void {
        this.disconnectCount += 1;
        for (const [signal, list] of this.handlers) {
            this.handlers.set(signal, list.filter((h) => h.id !== id));
        }
    }
    fire(signal: string, ...args: never[]): void {
        for (const h of [...(this.handlers.get(signal) ?? [])]) {
            h.cb(...args);
        }
    }
}

function readyConfig(): DisplayConfigState {
    return {
        kind: "ready",
        rows: [{
            out: "o-HDMI-1",
            connector: "HDMI-1",
            manufacturer: "ACME",
            model: "Mon",
            serial: "S1",
            full: null,
            work: null,
            scale: null,
            monitorIndex: 0,
        }],
    };
}

function shellHost(display: DisplayLike, ids: WorkspaceLifetimeIds = new WorkspaceLifetimeIds()): ShellHost {
    return {
        display,
        layoutMonitors: [{}],
        getOverviewVisible: (): boolean => false,
        monitorForConnector: (): number => 0,
        currentWorkspaces: (): ReadonlyArray<WorkspaceLike> => display.get_workspace_manager().get_workspaces(),
        workspaceIdOf: (ws: WorkspaceLike): string => ids.idFor(ws),
        workspacesOnlyOnPrimary: false,
    };
}

function replyShell(windows: WorldReply["windows"], extra: Partial<WorldReply> = {}): WorldReply {
    return {
        adapter: "adapter-1",
        gen: "gen-1",
        req: "req-1",
        obs: "1",
        rev: "1",
        ready: true,
        consumed: true,
        scopes: [],
        workspaces: [
            { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            { id: "ws-b", out: "o0", bind: "w1", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
        ],
        outputs: [{ out: "o0", view: "ws-a", mode: "tiled", hold: "" }],
        windows,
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
            foreground: "",
            border: { visible: false, reason: "no-target", subject: null, outsets: null, width: null, radius: null, witness: null },
            underlay: { status: "hidden", reason: "idle", baseRev: null },
            rev: "1",
            suspendedOutput: null,
            pager: [],
        },
        source: "src-1",
        nativeInvalid: "0",
        clock: "0",
        ...extra,
    } as WorldReply;
}

function applyHost(opts: {
    windows: Map<string, WindowLike>;
    focused: string | null;
    overview?: boolean;
    scope: readonly string[];
    workspaceIds?: WorkspaceLifetimeIds;
    workspaceObjects?: Record<string, WorkspaceLike>;
    liveView?: { out: string; ws: string } | null;
    primaryOut?: string | null;
    primaryOnly?: boolean;
    monitorIndexByOut?: Record<string, number>;
    dynamic?: boolean;
    complete?: boolean;
    spentCreationOps?: readonly string[];
    liveFullscreen?: (win: WindowLike) => boolean | null;
    liveSticky?: (win: WindowLike) => boolean | null;
    focusFollowsCursorProved?: () => boolean;
    rosterNativeIds?: () => string[] | null;
    createWorkspace?: () => WorkspaceLike | null;
    removeWorkspace?: (ws: WorkspaceLike) => boolean;
    windowCount?: (ws: WorkspaceLike) => number | null;
}): ApplyHost {
    let frameSeq = 0;
    const ids = opts.workspaceIds ?? new WorkspaceLifetimeIds();
    return {
        displayLastUserTime: (): number => 42,
        isStillListed: (win: WindowLike): boolean => [...opts.windows.values()].includes(win),
        overviewVisible: (): boolean => opts.overview === true,
        readLiveFrame: (win: WindowLike) => readFrameRect(win),
        readLiveMembership: (win: WindowLike) => {
            const ws = win.get_workspace();
            return ws === null ? null : { out: "o0", ws: ids.idFor(ws) };
        },
        readLiveFullscreen: (win: WindowLike): boolean | null => opts.liveFullscreen ? opts.liveFullscreen(win) : win.is_fullscreen(),
        readLiveMaximized: (win: WindowLike): boolean | null => readMaximized(win),
        readLiveSticky: (win: WindowLike): boolean | null => opts.liveSticky ? opts.liveSticky(win) : win.is_always_on_all_workspaces(),
        resolveWorkspaceByNativeId: (nativeId: string): WorkspaceLike | null => opts.workspaceObjects?.[nativeId] ?? null,
        readLiveView: (): { out: string; ws: string } | null => opts.liveView ?? null,
        primaryOutputId: (): string | null => opts.primaryOut ?? null,
        workspacesOnlyOnPrimary: (): boolean => opts.primaryOnly === true,
        monitorIndexOfOut: (out: string): number | null => opts.monitorIndexByOut?.[out] ?? (out === "o0" ? 0 : null),
        nativeDynamicRoster: (): boolean => opts.dynamic === true,
        inventoryComplete: (): boolean => opts.complete !== false,
        creationSpent: (op: string): boolean => opts.spentCreationOps?.includes(op) === true,
        rosterNativeIds: (): string[] | null => opts.rosterNativeIds ? opts.rosterNativeIds() : null,
        createNativeWorkspace: (): WorkspaceLike | null => opts.createWorkspace ? opts.createWorkspace() : null,
        removeNativeWorkspace: (ws: WorkspaceLike): boolean => opts.removeWorkspace ? opts.removeWorkspace(ws) : false,
        workspaceWindowCount: (ws: WorkspaceLike): number | null => {
            if (opts.windowCount) {
                return opts.windowCount(ws);
            }
            try {
                return ws.list_windows().length;
            } catch (error) {
                void error;
                return null;
            }
        },
        resolveWindow: (winId: string): WindowLike | null => opts.windows.get(winId) ?? null,
        focusedWinId: (): string | null => opts.focused,
        ...(opts.focusFollowsCursorProved === undefined
            ? {}
            : { focusFollowsCursorProved: opts.focusFollowsCursorProved }),
        inScope: (winId: string): boolean => {
            if (opts.scope.length === 0) {
                return true;
            }
            const win = opts.windows.get(winId);
            return win !== undefined && windowMatchesScope(win, opts.scope);
        },
        nowMs: (): string => "100",
        nextFrameAttemptId: (): string => String(++frameSeq),
    };
}

function observedFact(win: string, rect: { x: number; y: number; w: number; h: number }, fullScreen = false): import("../src/observe").ObservedWindowFact {
    return {
        win, out: "o0", rect, nativeWs: "w0",
        minimized: false, hidden: false, fullScreen, maximized: false, maximizeFlags: 0,
        alwaysOnAllWorkspaces: false, above: false, below: null,
        modal: false, transient: false, transientFor: null, resizable: null,
        hints: { minW: null, minH: null, maxW: null, maxH: null },
        title: "t", appId: "App", windowType: "normal", wantsInput: true,
    };
}

describe("compat maximize branches", () => {
    it("reads modern and legacy maximized", () => {
        const manager = new FakeManager(1);
        const modern = new FakeWindow(1, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        modern.maximizedH = true;
        assert.equal(readMaximized(modern), true);
        const legacy = new FakeWindow(2, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        legacy.maximizedV = true;
        Object.assign(legacy, {
            get_maximize_flags: undefined,
            is_maximized: undefined,
            get_maximized: () => 2,
        });
        assert.equal(readMaximized(legacy), true);
    });

    it("unmaximize uses 0-arg on modern shells", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(3, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        compatUnmaximize(win, 3);
        assert.equal(win.unmaximizeFlags, 0);
    });
});

describe("observe scope and liveness", () => {
    it("normalizes scope and fails closed on malformed entries", () => {
        assert.deepEqual(normalizeScopeClassList("OmniTilerTestWindow"), ["OmniTilerTestWindow"]);
        assert.deepEqual(normalizeScopeClassList(""), []);
        assert.equal(normalizeScopeClassList("bad class!"), null);
        assert.deepEqual(normalizeScopeClassList(["A", "A", "B"]), ["A", "B"]);
    });

    it("scoped capture omits foreign windows and hides foreground", () => {
        const manager = new FakeManager(2);
        const fixture = new FakeWindow(10, "OmniTilerTestWindow", { x: 10, y: 10, width: 400, height: 300 }, manager.workspaces[0] as WorkspaceLike);
        const foreign = new FakeWindow(11, "Firefox", { x: 20, y: 20, width: 800, height: 600 }, manager.workspaces[0] as WorkspaceLike);
        const gone = new FakeWindow(12, "OmniTilerTestWindow", { x: 30, y: 30, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        gone.destroyed = true;
        const display = new FakeDisplay(manager, [fixture, foreign, gone], foreign);
        const snapshot = captureObservation(shellHost(display), ["OmniTilerTestWindow"], readyConfig());
        assert.ok(snapshot !== null);
        assert.deepEqual(snapshot.windows.map((w) => w.win), ["10"]);
        assert.equal(snapshot.focusedGlobal, "");
        assert.equal(snapshot.foregroundKnown, false);
        assert.equal(snapshot.workspaceCount, 2);
    });
    it("scoped capture names an in-scope foreground", () => {
        const manager = new FakeManager(1);
        const fixture = new FakeWindow(13, "OmniTilerTestWindow", { x: 10, y: 10, width: 400, height: 300 }, manager.workspaces[0] as WorkspaceLike);
        const foreign = new FakeWindow(14, "Firefox", { x: 20, y: 20, width: 800, height: 600 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [fixture, foreign], fixture);
        const snapshot = captureObservation(shellHost(display), ["OmniTilerTestWindow"], readyConfig());
        assert.ok(snapshot !== null);
        assert.equal(snapshot.focusedGlobal, "13");
        assert.equal(snapshot.foregroundKnown, true);
    });

    it("unscoped capture keeps the real foreground", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(20, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const snapshot = captureObservation(shellHost(display), [], readyConfig());
        assert.ok(snapshot !== null);
        assert.equal(snapshot.focusedGlobal, "20");
        assert.equal(snapshot.foregroundKnown, true);
        assert.equal(snapshot.windows[0]?.nativeWs, "w0");
    });
    it("derives modal from Meta.WindowType.MODAL_DIALOG, not a window property", () => {
        const manager = new FakeManager(1);
        const modalWin = new FakeWindow(61, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        modalWin.windowType = Meta.WindowType.MODAL_DIALOG;
        const normalWin = new FakeWindow(62, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [modalWin, normalWin], null);
        const snapshot = captureObservation(shellHost(display), [], readyConfig());
        assert.ok(snapshot !== null);
        assert.equal(snapshot.windows.find((w) => w.win === "61")?.modal, true);
        assert.equal(snapshot.windows.find((w) => w.win === "62")?.modal, false);
    });

    it("reads work areas only from a roster-proven active workspace", () => {
        const manager = new FakeManager(1);
        const foreign = new FakeWorkspace(9);
        manager.get_active_workspace = (): WorkspaceLike => foreign;
        const win = new FakeWindow(63, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const snapshot = captureObservation(shellHost(display), [], readyConfig());
        assert.ok(snapshot !== null);
        assert.equal(snapshot.outputs[0]?.work, null);
        assert.equal(snapshot.complete, false);
    });
});

describe("apply fences", () => {
    it("defers all writes while the overview is visible", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(30, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["30", win]]);
        const observed = new Map([["30", {
            win: "30", out: "o0", rect: { x: 0, y: 0, w: 100, h: 100 }, nativeWs: "w0",
            minimized: false, hidden: false, fullScreen: false, maximized: false, maximizeFlags: 0,
            alwaysOnAllWorkspaces: false, above: false, below: null,
            modal: false, transient: false, transientFor: null, resizable: null,
            hints: { minW: null, minH: null, maxW: null, maxH: null },
            title: "t", appId: "App", windowType: "normal", wantsInput: true,
        }]]);
        const reply = replyShell([{
            win: "30", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, overview: true, scope: [] }), reply, observed, false);
        assert.equal(outcome.deferredOverview, true);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });

    it("moves a controlled window once and records a frame attempt", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(31, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["31", win]]);
        const observed = new Map([["31", {
            win: "31", out: "o0", rect: { x: 0, y: 0, w: 100, h: 100 }, nativeWs: "w0",
            minimized: false, hidden: false, fullScreen: false, maximized: false, maximizeFlags: 0,
            alwaysOnAllWorkspaces: false, above: false, below: null,
            modal: false, transient: false, transientFor: null, resizable: null,
            hints: { minW: null, minH: null, maxW: null, maxH: null },
            title: "t", appId: "App", windowType: "normal", wantsInput: true,
        }]]);
        const reply = replyShell([{
            win: "31", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, observed, false);
        assert.equal(win.moveCalls.length, 1);
        assert.equal(outcome.frames.length, 1);
        assert.equal(outcome.frames[0]?.attemptId, "1");
        assert.deepEqual(outcome.frames[0]?.readback, [50, 50, 200, 200]);
    });

    it("vetoes a frame write after live drift with no attempt row", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(32, "App", { x: 9, y: 9, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["32", win]]);
        const observed = new Map([["32", {
            win: "32", out: "o0", rect: { x: 0, y: 0, w: 100, h: 100 }, nativeWs: "w0",
            minimized: false, hidden: false, fullScreen: false, maximized: false, maximizeFlags: 0,
            alwaysOnAllWorkspaces: false, above: false, below: null,
            modal: false, transient: false, transientFor: null, resizable: null,
            hints: { minW: null, minH: null, maxW: null, maxH: null },
            title: "t", appId: "App", windowType: "normal", wantsInput: true,
        }]]);
        const reply = replyShell([{
            win: "32", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, observed, false);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });

    it("focus equality spends a no-call with focus-no-reason", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(33, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["33", win]]);
        const observed = new Map([["33", {
            win: "33", out: "o0", rect: { x: 0, y: 0, w: 100, h: 100 }, nativeWs: "w0",
            minimized: false, hidden: false, fullScreen: false, maximized: false, maximizeFlags: 0,
            alwaysOnAllWorkspaces: false, above: false, below: null,
            modal: false, transient: false, transientFor: null, resizable: null,
            hints: { minW: null, minH: null, maxW: null, maxH: null },
            title: "t", appId: "App", windowType: "normal", wantsInput: true,
        }]]);
        const reply = replyShell([{
            win: "33", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        }], {
            focusRequest: { id: "fx-1", target: "33", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1", afterShown: null },
        });
        const outcome = applyWorldReply(applyHost({ windows, focused: "33", scope: [] }), reply, observed, false);
        assert.equal(win.activated, false);
        assert.ok(outcome.focusFeedback !== null);
        assert.equal(outcome.focusFeedback?.disposition.kind, "not-called");
        if (outcome.focusFeedback?.disposition.kind === "not-called") {
            assert.equal(outcome.focusFeedback.disposition.reason, "focus-no-reason");
        }
    });

    it("hover focus is superseded without activate when the FFC lane is unproved, siblings still actuate", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(37, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["37", win]]);
        const reply = replyShell([{
            win: "37", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        }], {
            focusRequest: { id: "fx-hover", target: "37", rev: "1", cause: "focus-follows-cursor", out: "o0", ws: "ws-a", cmdSeq: null, afterShown: null },
        });
        // No proved-lane host fact at all: unproved fails closed.
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["37", observedFact("37", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(win.activated, false);
        assert.equal(outcome.focusFeedback?.id, "fx-hover");
        assert.equal(outcome.focusFeedback?.disposition.kind, "not-called");
        if (outcome.focusFeedback?.disposition.kind === "not-called") {
            assert.equal(outcome.focusFeedback.disposition.reason, "focus-superseded");
        }
        // The sibling frame actuation in the same reply is not
        // suppressed by the fenced hover terminal.
        assert.equal(win.moveCalls.length, 1);
        assert.equal(outcome.frames.length, 1);
    });

    it("hover focus activates only on a proved lane; a throwing proved read fences", () => {
        const manager = new FakeManager(1);
        const provedWin = new FakeWindow(38, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const provedWindows = new Map<string, WindowLike>([["38", provedWin]]);
        const provedReply = replyShell([{
            win: "38", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        }], {
            focusRequest: { id: "fx-proved", target: "38", rev: "1", cause: "focus-follows-cursor", out: "o0", ws: "ws-a", cmdSeq: null, afterShown: null },
        });
        const provedOutcome = applyWorldReply(applyHost({
            windows: provedWindows, focused: null, scope: [],
            focusFollowsCursorProved: (): boolean => true,
        }), provedReply, new Map([["38", observedFact("38", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(provedWin.activated, true);
        assert.equal(provedOutcome.focusFeedback?.disposition.kind, "called");

        const throwingWin = new FakeWindow(39, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const throwingWindows = new Map<string, WindowLike>([["39", throwingWin]]);
        const throwingReply = replyShell([{
            win: "39", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        }], {
            focusRequest: { id: "fx-throw", target: "39", rev: "1", cause: "focus-follows-cursor", out: "o0", ws: "ws-a", cmdSeq: null, afterShown: null },
        });
        const throwingOutcome = applyWorldReply(applyHost({
            windows: throwingWindows, focused: null, scope: [],
            focusFollowsCursorProved: (): boolean => { throw new Error("proved read unreadable"); },
        }), throwingReply, new Map([["39", observedFact("39", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(throwingWin.activated, false);
        if (throwingOutcome.focusFeedback?.disposition.kind === "not-called") {
            assert.equal(throwingOutcome.focusFeedback.disposition.reason, "focus-superseded");
        } else {
            assert.fail("throwing proved read must fence not-called");
        }

        // Explicit commands never consult the hover lane.
        const explicitWin = new FakeWindow(40, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const explicitWindows = new Map<string, WindowLike>([["40", explicitWin]]);
        const explicitReply = replyShell([{
            win: "40", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        }], {
            focusRequest: { id: "fx-explicit", target: "40", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "7", afterShown: null },
        });
        const explicitOutcome = applyWorldReply(applyHost({
            windows: explicitWindows, focused: null, scope: [],
            focusFollowsCursorProved: (): boolean => false,
        }), explicitReply, new Map([["40", observedFact("40", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(explicitWin.activated, true);
        assert.equal(explicitOutcome.focusFeedback?.disposition.kind, "called");
    });

    it("member already-at-target spends without a native move", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(34, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["34", win]]);
        const observed = new Map([["34", {
            win: "34", out: "o0", rect: { x: 0, y: 0, w: 100, h: 100 }, nativeWs: "w0",
            minimized: false, hidden: false, fullScreen: false, maximized: false, maximizeFlags: 0,
            alwaysOnAllWorkspaces: false, above: false, below: null,
            modal: false, transient: false, transientFor: null, resizable: null,
            hints: { minW: null, minH: null, maxW: null, maxH: null },
            title: "t", appId: "App", windowType: "normal", wantsInput: true,
        }]]);
        const reply = replyShell([], {
            transfers: [{ op: "op-1", kind: "window", win: "34", out: "o0", ws: "ws-a", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, observed, false);
        assert.equal(outcome.members.length, 1);
        assert.equal(outcome.members[0]?.disposition.kind, "already-at-target");
    });
    it("refuses a member whose live workspace is not the target, without a native call", () => {
        const manager = new FakeManager(2);
        const win = new FakeWindow(36, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["36", win]]);
        const reply = replyShell([], {
            transfers: [{ op: "op-2", kind: "window", win: "36", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["36", observedFact("36", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(outcome.members.length, 1);
        const member = outcome.members[0];
        assert.equal(member?.disposition.kind, "refused-before-call");
        if (member?.disposition.kind === "refused-before-call") {
            assert.equal(member.pre, null);
            assert.deepEqual(member.post, { kind: "native", out: "o0", ws: "w0" });
        }
    });

    it("member called moves the window to the resolved target workspace", () => {
        const manager = new FakeManager(2);
        const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const win = new FakeWindow(36, "App", { x: 0, y: 0, width: 100, height: 100 }, ws0);
        const windows = new Map<string, WindowLike>([["36", win]]);
        const reply = replyShell([], {
            transfers: [{ op: "op-2", kind: "window", win: "36", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows, focused: null, scope: [],
            workspaceObjects: { w1: ws1 },
        }), reply, new Map([["36", observedFact("36", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(outcome.members.length, 1);
        const member = outcome.members[0];
        assert.deepEqual(member?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(member?.pre, { kind: "native", out: "o0", ws: "w0" });
        assert.deepEqual(member?.post, { kind: "native", out: "o0", ws: "w1" });
        assert.equal(win.workspace, ws1);
        assert.deepEqual(win.monitorCalls, []);
        assert.deepEqual(win.workspaceCalls, [ws1]);
    });

    it("member called crosses to the target monitor before homing", () => {
        const manager = new FakeManager(2);
        const ws0 = manager.workspaces[0] as unknown as FakeWorkspace;
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const win = new FakeWindow(36, "App", { x: 0, y: 0, width: 100, height: 100 }, ws0);
        const windows = new Map<string, WindowLike>([["36", win]]);
        const reply = replyShell([], {
            workspaces: [
                { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b", out: "o1", bind: "w1", scope: { kind: "output", out: "o1" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            transfers: [{ op: "op-3", kind: "window", win: "36", out: "o1", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows, focused: null, scope: [],
            workspaceObjects: { w1: ws1 },
            monitorIndexByOut: { o1: 1 },
        }), reply, new Map([["36", observedFact("36", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(win.monitorCalls, [1]);
        assert.deepEqual(win.workspaceCalls, [ws1]);
    });

    it("view activates the resolved workspace and records pre/post/base", () => {
        const manager = new FakeManager(2);
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const reply = replyShell([], {
            transfers: [{ op: "op-v1", kind: "view", win: "", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows: new Map(), focused: null, scope: [],
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w0" },
        }), reply, new Map(), false);
        assert.equal(outcome.views.length, 1);
        const view = outcome.views[0];
        assert.equal(view?.op, "op-v1");
        assert.deepEqual(view?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(view?.pre, { kind: "native", out: "o0", ws: "w0" });
        assert.deepEqual(view?.base, { kind: "native", out: "o0", ws: "w0" });
        assert.equal(ws1.activatedAt, 42);
    });

    it("view holds silently on a static secondary under primary-only", () => {
        const manager = new FakeManager(2);
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const reply = replyShell([], {
            transfers: [{ op: "op-v2", kind: "view", win: "", out: "o1", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows: new Map(), focused: null, scope: [],
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w0" },
            primaryOnly: true, primaryOut: "o0",
        }), reply, new Map(), false);
        assert.equal(outcome.views.length, 0);
        assert.equal(ws1.activatedAt, null);
    });

    it("view holds when the primary output is unproved under primary-only", () => {
        const manager = new FakeManager(2);
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const reply = replyShell([], {
            transfers: [{ op: "op-v3", kind: "view", win: "", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows: new Map(), focused: null, scope: [],
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w0" },
            primaryOnly: true, primaryOut: null,
        }), reply, new Map(), false);
        assert.equal(outcome.views.length, 0);
        assert.equal(ws1.activatedAt, null);
    });

    it("view defers under overview like every other write", () => {
        const manager = new FakeManager(2);
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const reply = replyShell([], {
            transfers: [{ op: "op-v4", kind: "view", win: "", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows: new Map(), focused: null, scope: [], overview: true,
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w0" },
        }), reply, new Map(), false);
        assert.equal(outcome.deferredOverview, true);
        assert.equal(outcome.views.length, 0);
        assert.equal(ws1.activatedAt, null);
    });

    it("gaming fence: frame write vetoes on unreadable live fullscreen", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(41, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["41", win]]);
        const reply = replyShell([{
            win: "41", out: "o0", ws: "ws-a", alloc: null, frame: [10, 10, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        }]);
        const outcome = applyWorldReply(applyHost({
            windows, focused: null, scope: [], liveFullscreen: () => null,
        }), reply, new Map([["41", observedFact("41", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(outcome.frames.length, 0);
        assert.equal(win.moveCalls.length, 0);
    });

    it("gaming fence: maximized setter never touches a live fullscreen window", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(42, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        win.fullscreen = true;
        const windows = new Map<string, WindowLike>([["42", win]]);
        const reply = replyShell([{
            win: "42", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "",
            state: [{ property: "maximized", value: true, auth: "controlled", reason: "", cmdSeq: null }],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["42", observedFact("42", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(outcome.states.length, 0);
        assert.equal(win.maximizedH, false);
    });

    it("gaming fence: maximized setter vetoed on observed fullscreen though live exited", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(42, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["42", win]]);
        const reply = replyShell([{
            win: "42", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "",
            state: [{ property: "maximized", value: true, auth: "controlled", reason: "", cmdSeq: null }],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["42", observedFact("42", { x: 0, y: 0, w: 100, h: 100 }, true)]]), false);
        assert.equal(outcome.states.length, 0);
        assert.equal(win.maximizedH, false);
    });

    it("sticky setter holds on a fresh null read after observed-known (drift)", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(42, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["42", win]]);
        for (const value of [true, false]) {
            const reply = replyShell([{
                win: "42", out: "o0", ws: "ws-a", alloc: null, frame: null,
                frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
                frame_op: "", floating: false, float_origin: "", cmdSeq: null,
                visibility: null, visibility_auth: "untouched", visibility_hold: "",
                state: [{ property: "sticky", value, auth: "controlled", reason: "", cmdSeq: null }],
            }]);
            // Observed sticky is known (false); the fresh read now
            // returns null (nativesticky ambiguity after drift), so
            // neither stick nor unstick may run and no receipt rows.
            const outcome = applyWorldReply(applyHost({
                windows, focused: null, scope: [], liveSticky: () => null,
            }), reply, new Map([["42", observedFact("42", { x: 0, y: 0, w: 100, h: 100 })]]), false);
            assert.equal(outcome.states.length, 0);
            assert.equal(win.stickCalls, 0);
        }
    });

    it("gaming fence: core-authorised fullscreen clear remains possible", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(42, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        win.fullscreen = true;
        const windows = new Map<string, WindowLike>([["42", win]]);
        const reply = replyShell([{
            win: "42", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "",
            state: [{ property: "fullscreen", value: false, auth: "controlled", reason: "", cmdSeq: null }],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["42", observedFact("42", { x: 0, y: 0, w: 100, h: 100 }, true)]]), false);
        assert.equal(outcome.states.length, 1);
        assert.equal(win.fullscreen, false);
    });

    it("gaming fence: automatic focus vetoed on known fullscreen, explicit command allowed", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(43, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        win.fullscreen = true;
        const windows = new Map<string, WindowLike>([["43", win]]);
        const row: WorldReply["windows"][number] = {
            win: "43", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        };
        const observed = new Map([["43", observedFact("43", { x: 0, y: 0, w: 100, h: 100 }, true)]]);
        const auto = replyShell([row], {
            focusRequest: { id: "fx-g1", target: "43", rev: "1", cause: "automatic-admission", out: "o0", ws: "ws-a", cmdSeq: null, afterShown: null },
        });
        const autoOutcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), auto, observed, false);
        assert.deepEqual(autoOutcome.focusFeedback?.disposition, { kind: "not-called", reason: "focus-fullscreen" });
        assert.equal(win.activated, false);
        const explicit = replyShell([row], {
            focusRequest: { id: "fx-g2", target: "43", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1", afterShown: null },
        });
        const explicitOutcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), explicit, observed, false);
        assert.equal(explicitOutcome.focusFeedback?.disposition.kind, "called");
        assert.equal(win.activated, true);
    });

    it("gaming fence: focus vetoed on unknown fullscreen for every cause", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(43, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["43", win]]);
        const row: WorldReply["windows"][number] = {
            win: "43", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        };
        const observed = new Map([["43", observedFact("43", { x: 0, y: 0, w: 100, h: 100 })]]);
        for (const cause of ["automatic-admission", "explicit-command"] as const) {
            win.activated = false;
            const reply = replyShell([row], {
                focusRequest: { id: "fx-g3", target: "43", rev: "1", cause, out: "o0", ws: "ws-a", cmdSeq: cause === "explicit-command" ? "1" : null, afterShown: null },
            });
            const outcome = applyWorldReply(applyHost({
                windows, focused: null, scope: [], liveFullscreen: () => null,
            }), reply, observed, false);
            assert.deepEqual(outcome.focusFeedback?.disposition, { kind: "not-called", reason: "focus-fullscreen" }, cause);
            assert.equal(win.activated, false, cause);
        }
    });

    it("gaming carry: member rejects unreadable fullscreen after the report", () => {
        const manager = new FakeManager(2);
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const win = new FakeWindow(44, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["44", win]]);
        const reply = replyShell([], {
            transfers: [{ op: "op-g1", kind: "window", win: "44", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows, focused: null, scope: [],
            workspaceObjects: { w1: ws1 }, liveFullscreen: () => null,
        }), reply, new Map([["44", observedFact("44", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(outcome.members[0]?.disposition.kind, "refused-before-call");
        assert.deepEqual(win.workspaceCalls, []);
    });

    it("gaming carry: member rejects a new fullscreen transition", () => {
        const manager = new FakeManager(2);
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const win = new FakeWindow(44, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        win.fullscreen = true;
        const windows = new Map<string, WindowLike>([["44", win]]);
        const reply = replyShell([], {
            transfers: [{ op: "op-g2", kind: "window", win: "44", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows, focused: null, scope: [], workspaceObjects: { w1: ws1 },
        }), reply, new Map([["44", observedFact("44", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(outcome.members[0]?.disposition.kind, "refused-before-call");
        assert.deepEqual(win.workspaceCalls, []);
    });

    it("gaming carry: unchanged known fullscreen-to-fullscreen carry proceeds", () => {
        const manager = new FakeManager(2);
        const ws1 = manager.workspaces[1] as unknown as FakeWorkspace;
        const win = new FakeWindow(44, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        win.fullscreen = true;
        const windows = new Map<string, WindowLike>([["44", win]]);
        const reply = replyShell([], {
            transfers: [{ op: "op-g3", kind: "window", win: "44", out: "o0", ws: "ws-b", follow: false, held: false, cmdSeq: null, parent: null }],
        });
        const outcome = applyWorldReply(applyHost({
            windows, focused: null, scope: [], workspaceObjects: { w1: ws1 },
        }), reply, new Map([["44", observedFact("44", { x: 0, y: 0, w: 100, h: 100 }, true)]]), false);
        assert.deepEqual(outcome.members[0]?.disposition, { kind: "called", setter: "accepted" });
        assert.deepEqual(win.workspaceCalls, [ws1]);
    });

    it("creation: positive append records the causal receipt", () => {
        let roster = ["w0"];
        const ws1 = new FakeWorkspace(1);
        let calls = 0;
        const reply = replyShell([], {
            workspaces: [
                { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-c", out: "o0", bind: "", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            nativeCreations: [{ op: "op-c1", ws: "ws-c", out: "o0" }],
        });
        const outcome = applyWorldReply(applyHost({
            windows: new Map(), focused: null, scope: [],
            rosterNativeIds: (): string[] | null => roster,
            createWorkspace: (): WorkspaceLike | null => {
                calls += 1;
                roster = ["w0", "w1"];
                return ws1;
            },
        }), reply, new Map(), false);
        assert.equal(calls, 1);
        assert.deepEqual(outcome.creations, [{
            op: "op-c1", ws: "ws-c", out: "o0", setter: "accepted",
            before: ["w0"], after: ["w0", "w1"], created: "w1", attemptMs: "100",
        }]);
    });

    it("creation vetoes: dynamic roster, incomplete inventory, spent op, stale backing", () => {
        const wsRow = (bind: string, exist = true): WorldReply["workspaces"][number] => ({
            id: "ws-c", out: "o0", bind, scope: { kind: "output", out: "o0" } as const,
            order: 1, mode: "tiled" as const, exist, hold: "", trailing: false,
        });
        const cases: Array<{ name: string; bind: string; exist?: boolean; host: Partial<Parameters<typeof applyHost>[0]> }> = [
            { name: "dynamic", bind: "", host: { dynamic: true } },
            { name: "incomplete", bind: "", host: { complete: false } },
            { name: "spent", bind: "", host: { spentCreationOps: ["op-c1"] } },
            { name: "backed", bind: "w1", host: {} },
            { name: "removal-row", bind: "", exist: false, host: {} },
        ];
        for (const c of cases) {
            let calls = 0;
            const reply = replyShell([], {
                workspaces: [wsRow(c.bind, c.exist)],
                nativeCreations: [{ op: "op-c1", ws: "ws-c", out: "o0" }],
            });
            const outcome = applyWorldReply(applyHost({
                windows: new Map(), focused: null, scope: [],
                rosterNativeIds: (): string[] | null => ["w0"],
                createWorkspace: (): WorkspaceLike | null => {
                    calls += 1;
                    return new FakeWorkspace(1);
                },
                ...c.host,
            }), reply, new Map(), false);
            assert.equal(calls, 0, c.name);
            assert.deepEqual(outcome.creations, [], c.name);
            assert.deepEqual(outcome.deferredCreations, [], c.name);
        }
    });

    it("removal: positive retire of an unoccupied exist:false workspace", () => {
        const ws1 = new FakeWorkspace(1);
        const removed: WorkspaceLike[] = [];
        const reply = replyShell([], {
            workspaces: [
                { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b", out: "o0", bind: "w1", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: false, hold: "", trailing: false },
            ],
        });
        applyWorldReply(applyHost({
            windows: new Map(), focused: null, scope: [],
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w0" },
            rosterNativeIds: (): string[] | null => ["w0", "w1"],
            removeWorkspace: (ws: WorkspaceLike): boolean => {
                removed.push(ws);
                return true;
            },
        }), reply, new Map(), false);
        assert.deepEqual(removed, [ws1]);
    });

    it("removal vetoes: occupied, dynamic, active, held", () => {
        const mkReply = (hold: WorldReply["workspaces"][number]["hold"]) => replyShell([], {
            workspaces: [
                { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "ws-b", out: "o0", bind: "w1", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: false, hold, trailing: false },
            ],
        });
        const cases: Array<{ name: string; hold: WorldReply["workspaces"][number]["hold"]; occupied: boolean; host: Partial<Parameters<typeof applyHost>[0]> }> = [
            { name: "occupied", hold: "", occupied: true, host: {} },
            { name: "dynamic", hold: "", occupied: false, host: { dynamic: true } },
            { name: "active", hold: "", occupied: false, host: { liveView: { out: "o0", ws: "w1" } } },
            { name: "held-row", hold: "occupied-removal", occupied: false, host: {} },
            { name: "incomplete", hold: "", occupied: false, host: { complete: false } },
        ];
        for (const c of cases) {
            const ws1 = new FakeWorkspace(1);
            if (c.occupied) {
                ws1.windows = [new FakeWindow(90, "App", { x: 0, y: 0, width: 10, height: 10 }, ws1)];
            }
            const removed: WorkspaceLike[] = [];
            applyWorldReply(applyHost({
                windows: new Map(), focused: null, scope: [],
                workspaceObjects: { w1: ws1 },
                liveView: { out: "o0", ws: "w0" },
                rosterNativeIds: (): string[] | null => ["w0", "w1"],
                removeWorkspace: (ws: WorkspaceLike): boolean => {
                    removed.push(ws);
                    return true;
                },
                ...c.host,
            }), mkReply(c.hold), new Map(), false);
            assert.deepEqual(removed, [], c.name);
        }
    });

    it("a throwing minimized getter vetoes only its own frame row; siblings still actuate", () => {
        const manager = new FakeManager(1);
        const bad = new FakeWindow(41, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        Object.defineProperty(bad, "minimized", {
            configurable: true,
            get(): boolean {
                throw new Error("minimized unreadable");
            },
        });
        const good = new FakeWindow(42, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["41", bad], ["42", good]]);
        const frameRow = (win: string): WorldReply["windows"][number] => ({
            win, out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        });
        const reply = replyShell([frameRow("41"), frameRow("42")]);
        const observed = new Map([
            ["41", observedFact("41", { x: 0, y: 0, w: 100, h: 100 })],
            ["42", observedFact("42", { x: 0, y: 0, w: 100, h: 100 })],
        ]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, observed, false);
        assert.equal(bad.moveCalls.length, 0, "unreadable minimized vetoes its own frame");
        assert.equal(good.moveCalls.length, 1, "the sibling frame still actuates");
        assert.deepEqual(outcome.frames.map((frame) => frame.win), ["42"]);
    });

    it("removal: an incoming transfer to any shared row vetoes removal of the bound workspace", () => {
        const ws1 = new FakeWorkspace(1);
        const removed: WorkspaceLike[] = [];
        const rows: WorldReply["workspaces"] = [
            { id: "ws-a", out: "o0", bind: "w0", scope: { kind: "output", out: "o0" }, order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
            { id: "ws-b", out: "o0", bind: "w1", scope: { kind: "output", out: "o0" }, order: 1, mode: "tiled", exist: false, hold: "", trailing: false },
            { id: "ws-c", out: "o1", bind: "w1", scope: { kind: "output", out: "o1" }, order: 1, mode: "tiled", exist: false, hold: "", trailing: false },
        ];
        const host = applyHost({
            windows: new Map(), focused: null, scope: [],
            workspaceObjects: { w1: ws1 },
            liveView: { out: "o0", ws: "w0" },
            rosterNativeIds: (): string[] | null => ["w0", "w1"],
            removeWorkspace: (ws: WorkspaceLike): boolean => {
                removed.push(ws);
                return true;
            },
        });
        // Control: no incoming transfer on either shared row retires.
        applyWorldReply(host, replyShell([], { workspaces: rows }), new Map(), false);
        assert.deepEqual(removed, [ws1], "unreferenced shared workspace retires once");
        removed.length = 0;
        // The transfer targets only the second row sharing bind w1:
        // checking just the first row would wrongly retire it.
        applyWorldReply(host, replyShell([], {
            workspaces: rows,
            transfers: [{ op: "op-1", kind: "window", win: "36", out: "o1", ws: "ws-c", follow: false, held: false, cmdSeq: null, parent: null }],
        }), new Map(), false);
        assert.deepEqual(removed, [], "incoming transfer to a sibling row vetoes removal");
    });

    it("skips a frame write already at target with no attempt row", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(37, "App", { x: 50, y: 50, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["37", win]]);
        const reply = replyShell([{
            win: "37", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["37", observedFact("37", { x: 50, y: 50, w: 200, h: 200 })]]), false);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });
    it("scoped exact frame spends no write", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(65, "App", { x: 50, y: 50, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["65", win]]);
        const reply = replyShell([{
            win: "65", out: "o0", ws: "ws-a", alloc: null, frame: [50, 50, 200, 200],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: ["App"] }), reply, new Map([["65", observedFact("65", { x: 50, y: 50, w: 200, h: 200 })]]), false);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });

    it("spends state before frames: an unmaximize reply makes no move", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(38, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        win.maximizedH = true;
        win.maximizedV = true;
        const windows = new Map<string, WindowLike>([["38", win]]);
        const reply = replyShell([{
            win: "38", out: "o0", ws: "ws-a", alloc: null, frame: [9, 9, 300, 300],
            frame_auth: "controlled", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "",
            state: [{ property: "maximized", value: false, auth: "controlled", reason: "", cmdSeq: null }],
        }]);
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["38", observedFact("38", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(outcome.states.length, 1);
        assert.equal(win.maximizedH, false);
        assert.equal(win.moveCalls.length, 0);
        assert.equal(outcome.frames.length, 0);
    });

    it("blocks show-dependent focus without calling activate", () => {
        const manager = new FakeManager(1);
        const win = new FakeWindow(39, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const windows = new Map<string, WindowLike>([["39", win]]);
        const reply = replyShell([{
            win: "39", out: "o0", ws: "ws-a", alloc: null, frame: null,
            frame_auth: "untouched", frame_hold: "", member_auth: "controlled", member_hold: "",
            frame_op: "", floating: false, float_origin: "", cmdSeq: null,
            visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
        }], {
            focusRequest: {
                id: "fx-2", target: "39", rev: "1", cause: "explicit-command", out: "o0", ws: "ws-a", cmdSeq: "1",
                afterShown: {
                    op: "op-9", obs: "1",
                    members: [{ win: "39", out: "o0", ws: "w0", frame: null }],
                    views: [], selected: [], departing: [],
                },
            },
        });
        const outcome = applyWorldReply(applyHost({ windows, focused: null, scope: [] }), reply, new Map([["39", observedFact("39", { x: 0, y: 0, w: 100, h: 100 })]]), false);
        assert.equal(win.activated, false);
        assert.ok(outcome.focusFeedback !== null);
        assert.equal(outcome.focusFeedback?.disposition.kind, "not-called");
        if (outcome.focusFeedback?.disposition.kind === "not-called") {
            assert.equal(outcome.focusFeedback.disposition.reason, "focus-show-blocked");
        }
    });
});

describe("capabilities and logging", () => {
    it("declares ProcessId unavailable and maps primary-only truthfully", () => {
        const caps = gnomeCapabilities(true, true);
        assert.equal(caps.nativeSelectorScope, "primary-only");
        assert.equal(caps.nativeDynamicRoster, true);
        assert.equal(caps.unavailableFacts.includes("processId"), true);
        assert.deepEqual(caps.unavailableFacts, ["privileged", "activationInhibited", "toolWindow", "owned", "executable", "processId", "activationPolicy", "layer", "shellSurface"]);
        assert.equal(gnomeIdentity().processId, null);
        assert.equal(caps.sharedNativeRoster, true);
        const caps2 = gnomeCapabilities(false, false);
        assert.equal(caps2.nativeSelectorScope, "all-outputs");
        assert.equal(caps2.nativeDynamicRoster, false);
        assert.equal(caps2.sharedNativeRoster, true);
    });

    it("gates debug lines behind debug-logging", () => {
        const lines: string[] = [];
        let enabled = false;
        const log = createOmnitilerLogger({ debugLogging: (): boolean => enabled, emit: (l: string): void => { lines.push(l); } });
        log.debug("hidden");
        log.info("shown");
        enabled = true;
        log.debug("now shown");
        assert.deepEqual(lines, ["[omnitiler] shown", "[omnitiler] debug: now shown"]);
    });
});
describe("DisplayConfig wire parsing", () => {
    it("joins monitors by connector at logical index 2, never by ordinal", () => {
        const indexByConnector = new Map<string, number>([["DP-2", 2], ["HDMI-1", 0]]);
        const rows = parseDisplayConfigMonitors([
            "7",
            [
                [["HDMI-1", "ACME", "MonA", "SA"], [], { primary: true }],
                [["DP-2", "ACME", "MonB", "SB"], [], {}],
            ],
            [],
            {},
        ], (connector: string): number => indexByConnector.get(connector) ?? -1);
        assert.ok(rows !== null);
        assert.equal(rows.length, 2);
        assert.equal(rows[0]?.connector, "HDMI-1");
        assert.equal(rows[0]?.monitorIndex, 0);
        assert.equal(rows[1]?.connector, "DP-2");
        assert.equal(rows[1]?.monitorIndex, 2);
    });

    it("skips malformed monitor rows and rejects a malformed tuple", () => {
        const rows = parseDisplayConfigMonitors([
            "7",
            [
                [["HDMI-1", "ACME", "MonA", "SA"], [], {}],
                ["bad"],
                "not-a-row",
            ],
            [],
            {},
        ], (): number => 0);
        assert.ok(rows !== null);
        assert.equal(rows.length, 1);
        assert.equal(rows[0]?.connector, "HDMI-1");
        assert.equal(parseDisplayConfigMonitors("nope", (): number => 0), null);
    });
    it("joins primary only on a proved monitor index, never fallback zero", () => {
        const rows = [
            { out: "o-a", monitorIndex: 0 },
            { out: "o-b", monitorIndex: 2 },
        ];
        assert.equal(primaryOutputId(rows, 2), "o-b");
        assert.equal(primaryOutputId(rows, 0), "o-a");
        assert.equal(primaryOutputId(rows, 1), undefined);
        assert.equal(primaryOutputId(rows, -1), undefined);
        assert.equal(primaryOutputId(rows, null), undefined);
        assert.equal(primaryOutputId(rows, "2"), undefined);
    });
    it("proves closure by roster/unmanaged witness and retains unreadable roster ids", () => {
        // b still roster-present but unreadable this round: retained, not closed.
        const t1 = nextEmittedTracking(["a", "b", "c"], ["a"], new Set(["a", "b"]), new Set());
        assert.deepEqual(t1.closed, ["c"]);
        assert.deepEqual(new Set(t1.next), new Set(["a", "b"]));
        // unmanaged witness closes even when roster-present.
        const t2 = nextEmittedTracking(["a", "b"], ["a"], new Set(["a", "b"]), new Set(["b"]));
        assert.deepEqual(t2.closed, ["b"]);
        assert.deepEqual(t2.next, ["a"]);
        // Newly appearing snapshot ids join tracking without closures.
        const t3 = nextEmittedTracking(["a"], ["a", "b"], new Set(["a", "b"]), new Set());
        assert.deepEqual(t3.closed, []);
        assert.deepEqual(new Set(t3.next), new Set(["a", "b"]));
    });
});

describe("extension enable/disable sequencing", () => {
    function installFakeGlobal(display: FakeDisplay, manager: FakeManager): Record<string, unknown> {
        const scope = globalThis as unknown as Record<string, unknown>;
        const monitorManager = {
            get_monitor_for_connector: (_c: string): number => 0,
            get_monitors: (): unknown[] => [],
            get_logical_monitors: (): unknown[] => [],
            connect: (): number => 1,
            disconnect: (): void => undefined,
        };
        const backend = {
            get_monitor_manager: (): typeof monitorManager => monitorManager,
            get_stage: (): unknown => null,
        };
        scope.display = display;
        scope.backend = backend;
        scope.workspace_manager = manager;
        return scope;
    }

    function cleanGlobal(scope: Record<string, unknown>): void {
        delete scope.display;
        delete scope.backend;
        delete scope.workspace_manager;
    }

    function fakeSettings(): import("gi://Gio").SettingsLike {
        return {
            get_boolean: (k: string): boolean => k === "debug-logging",
            get_string: (): string => "",
            get_strv: (): string[] => [],
            connect: (): number => 1,
            disconnect: (): void => undefined,
        };
    }

    // Extension settings carrying the binder catalog defaults (an
    // empty strv means unbound-empty in the binder, never a default
    // chord), with per-test overrides.
    function shortcutSettings(
        overrides: Record<string, string[]> = {},
        booleans: Record<string, boolean> = {},
    ): import("gi://Gio").SettingsLike {
        const values = new Map<string, string[]>();
        for (const entry of GNOME_SHORTCUT_CATALOG) {
            values.set(entry.token, [...entry.defaultAccelerators]);
        }
        for (const [key, chords] of Object.entries(overrides)) {
            values.set(key, chords);
        }
        return {
            get_boolean: (k: string): boolean => booleans[k] ?? (k === "debug-logging"),
            get_string: (): string => "",
            get_strv: (k: string): string[] => values.get(k) ?? [],
            connect: (): number => 1,
            disconnect: (): void => undefined,
        };
    }

    async function bootParked(ext: OmnitilerExtension): Promise<void> {
        __appearPlanner(":1.42");
        ext.enable();
        await acceptPlannerBind();
        await acceptCapture();
        pendingPlannerBody("WaitWorldWake");
    }

    function creationReply(): Partial<WorldReply> {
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

    async function bootToCreation(ext: OmnitilerExtension): Promise<void> {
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
    async function flushMicrotasks(): Promise<void> {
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

    async function drainPlannerCalls(): Promise<void> {
        for (let i = 0; i < 16; i += 1) {
            await flushMicrotasks();
            if (!__completeNextPlannerCall("not-a-reply")) {
                return;
            }
        }
        await flushMicrotasks();
    }

    function pendingPlannerBody(method: string): Record<string, unknown> {
        const call = gjsFake.plannerCalls.find((entry) => entry.method === method && !entry.completed);
        assert.ok(call, `pending ${method}`);
        return JSON.parse(call.body) as Record<string, unknown>;
    }

    async function acceptPlannerBind(expected?: boolean): Promise<void> {
        await flushMicrotasks();
        const hs = pendingPlannerBody("DiscoverWorld");
        assert.equal(hs.type, "handshake");
        assert.equal(__completeNextPlannerCall(JSON.stringify({
            type: "handshake-reply", v: 4, adapter: hs.adapter, req: hs.req, gen: "gen-1", ready: false, kind: "",
        }), "DiscoverWorld"), true);
        await acceptBaselineSettings();
        await acceptPlannerSettings(expected);
    }

    // Baseline readiness rides an empty settings publication (core
    // backfills catalog defaults); the optional
    // focus-follows-cursor key is published separately after it.
    async function acceptBaselineSettings(status = "accepted"): Promise<void> {
        await flushMicrotasks();
        const settings = pendingPlannerBody("DiscoverWorld");
        assert.equal(settings.type, "settings");
        assert.deepEqual(settings.values, {});
        assert.equal(__completeNextPlannerCall(JSON.stringify({
            type: "settings-reply", v: 4, adapter: settings.adapter, gen: settings.gen, req: settings.req,
            rev: settings.rev, status, diagnostics: [],
        }), "DiscoverWorld"), true);
        await flushMicrotasks();
    }

    async function acceptPlannerSettings(expected?: boolean): Promise<void> {
        await flushMicrotasks();
        const settings = pendingPlannerBody("DiscoverWorld");
        assert.equal(settings.type, "settings");
        if (expected !== undefined) {
            assert.deepEqual(settings.values, { focusFollowsCursor: expected });
        }
        assert.equal(__completeNextPlannerCall(JSON.stringify({
            type: "settings-reply", v: 4, adapter: settings.adapter, gen: settings.gen, req: settings.req,
            rev: settings.rev, status: "accepted", diagnostics: [],
        }), "DiscoverWorld"), true);
        await flushMicrotasks();
    }

    async function acceptCapture(extra: Partial<WorldReply> = {}): Promise<void> {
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
    // WaitWorldWake stays parked: the eval seam has no wait route.
    interface BrokerReplyRecord {
        readonly method: string;
        readonly reply: Record<string, unknown>;
    }

    async function drainPlannerToBroker(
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

    function completeDisplayConfig(): void {
        const config = gjsFake.dbusCalls.find((call) => call.methodName === "GetCurrentState" && call.callback);
        assert.ok(config?.callback);
        config.callback(null, [0, [[["HDMI-1", "ACME", "Mon", "S1"]]]]);
    }

    interface BrokerWorkspaceRow {
        readonly id: string;
        readonly out: string;
        readonly bind: string;
        readonly mode: string;
    }

    function lastCaptureReply(replies: readonly BrokerReplyRecord[]): Record<string, unknown> {
        for (let index = replies.length - 1; index >= 0; index -= 1) {
            if (replies[index]?.method === "DescribeWorld") {
                return replies[index]?.reply ?? {};
            }
        }
        assert.fail("no capture reply recorded");
    }

    function workspaceRows(reply: Record<string, unknown>): BrokerWorkspaceRow[] {
        const rows = reply["workspaces"];
        assert.ok(Array.isArray(rows), `capture reply carries no workspaces: ${JSON.stringify(reply).slice(0, 400)}`);
        return rows as BrokerWorkspaceRow[];
    }

    function bindShortcutLane(): void {
        __fireCapturePause(false);
        __flushGlue();
    }

    // Presses toggle-workspace-tiling and returns the inline command
    // riding the resulting capture, or undefined when the press
    // failed closed before queueing anything.
    async function pressToggleWorkspaceTiling(): Promise<Record<string, unknown> | undefined> {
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

    function grabEvent(typeValue: number, button: number, keySymbol: number): Record<string, unknown> {
        return {
            type: (): number => typeValue,
            get_button: (): number => button,
            get_key_symbol: (): number => keySymbol,
            get_flags: (): number => 0,
        };
    }

    it("grab lifecycle rides started then released gesture rows", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [5, 5];
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            win.fire("position-changed", win as never);
            await flushMicrotasks();
            const startedBody = pendingPlannerBody("DescribeWorld");
            const startedReport = startedBody.report as { gestureIngress?: Record<string, unknown>; gesture?: boolean };
            assert.equal(startedReport.gesture, true);
            // The position-changed evidence coalesced the started
            // row into its latest-wins updated form before this
            // first capture could ride it.
            assert.equal(startedReport.gestureIngress?.phase, "updated");
            assert.equal(startedReport.gestureIngress?.win, "71");
            await acceptCapture();
            // Terminal witness: BUTTON_RELEASE button 1 is the
            // currently dispatched event at grab-op-end.
            gjsFake.currentEvent = grabEvent(7, 1, 0);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const releasedBody = pendingPlannerBody("DescribeWorld");
            const releasedReport = releasedBody.report as { gestureIngress?: Record<string, unknown>; gesture?: boolean };
            assert.equal(releasedReport.gesture, false);
            assert.equal(releasedReport.gestureIngress?.phase, "released");
            assert.equal(releasedReport.gestureIngress?.win, "71");
            assert.equal(releasedReport.gestureIngress?.esc, false);
            await acceptCapture();
            // Escape path: KEY_PRESS Escape at grab end cancels.
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            win.fire("position-changed", win as never);
            await flushMicrotasks();
            pendingPlannerBody("DescribeWorld");
            await acceptCapture();
            gjsFake.currentEvent = grabEvent(1, 0, 0xff1b);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const cancelledBody = pendingPlannerBody("DescribeWorld");
            const cancelledReport = cancelledBody.report as { gestureIngress?: Record<string, unknown> };
            assert.equal(cancelledReport.gestureIngress?.phase, "cancelled");
            assert.equal(cancelledReport.gestureIngress?.esc, true);
            await acceptCapture();
            // Unmanaging arrives before Mutter ends its drag, potentially
            // while a pointer release is still the current event.
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            win.fire("unmanaging", win as never);
            gjsFake.currentEvent = grabEvent(7, 1, 0);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            __flushGlue();
            await flushMicrotasks();
            const closedReport = pendingPlannerBody("DescribeWorld").report as { gestureIngress?: Record<string, unknown> };
            assert.equal(closedReport.gestureIngress?.phase, "cancelled");
            assert.equal(closedReport.gestureIngress?.esc, false);
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("publishes focus-follows-cursor before capture and stops motion wakes on a live disable", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans = { "focus-follows-cursor": true };
        const changeHandlers: Array<() => void> = [];
        gjsFake.settings = {
            ...shortcutSettings({}, booleans),
            connect: (signal, handler) => {
                if (signal === "changed::focus-follows-cursor") {
                    changeHandlers.push(() => { handler(); });
                }
                return 1;
            },
        };
        const manager = new FakeManager(1);
        const win = new FakeWindow(84, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        let pointer: [number, number] = [10, 10];
        scope.get_pointer = (): [number, number] => pointer;
        scope.stage = { get_actor_at_pos: (): null => null };
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            const ffcSettings = gjsFake.plannerCalls
                .filter((call) => call.method === "DiscoverWorld")
                .map((call) => JSON.parse(call.body) as { values?: Record<string, unknown> })
                .find((body) => body.values !== undefined && "focusFollowsCursor" in body.values);
            assert.deepEqual(ffcSettings?.values, { focusFollowsCursor: true });
            assert.equal(__clutterFilterCount(), 1);
            __flushGlue();
            await flushMicrotasks();
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                await acceptCapture();
            }
            win.fullscreen = true;
            win.fire("notify::fullscreen", win as never);
            assert.equal(__clutterFilterCount(), 0);
            await acceptCapture();
            win.fullscreen = false;
            win.fire("notify::fullscreen", win as never);
            assert.equal(__clutterFilterCount(), 1);
            await acceptCapture();

            pointer = [400, 300];
            const winActor = {
                get_meta_window: (): FakeWindow => win,
                get_parent: (): null => null,
            };
            __fireClutterFilter(grabEvent(3, 0, 0), winActor);
            assert.equal(__pendingGlue() >= 1, true);
            assert.equal(gjsFake.glueQueue.every((entry) => entry.kind === "idle"), true);
            __flushGlue();
            await flushMicrotasks();
            const body = pendingPlannerBody("DescribeWorld");
            const report = body.report as { cursor?: readonly [number, number] | null };
            assert.deepEqual(report.cursor, [400, 300]);
            assert.equal(gjsFake.glueQueue.every((entry) => entry.kind === "idle"), true);
            booleans["focus-follows-cursor"] = false;
            assert.equal(changeHandlers.length, 1);
            changeHandlers[0]?.();
            assert.equal(__clutterFilterCount(), 0);
            await acceptCapture();
            const update = pendingPlannerBody("DiscoverWorld");
            assert.equal(update.adapter, body.adapter);
            assert.equal(update.rev, "3");
            await acceptPlannerSettings(false);
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("focus-follows-cursor enable applies fullscreen suspension before arming the filter", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans = { "focus-follows-cursor": false };
        const changeHandlers: Array<() => void> = [];
        gjsFake.settings = {
            ...shortcutSettings({}, booleans),
            connect: (signal, handler) => {
                if (signal === "changed::focus-follows-cursor") {
                    changeHandlers.push(() => { handler(); });
                }
                return 1;
            },
        };
        const manager = new FakeManager(1);
        const win = new FakeWindow(84, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        win.fullscreen = true;
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            assert.equal(__clutterFilterCount(), 0);
            booleans["focus-follows-cursor"] = true;
            assert.equal(changeHandlers.length, 1);
            changeHandlers[0]?.();
            // The focused window is fullscreen: enabling FFC must
            // land suspended, so no motion filter arms.
            assert.equal(__clutterFilterCount(), 0);
            await flushMicrotasks();
            if (gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                await acceptCapture();
            }
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("lease gates shortcut binding; presses ride inline in order; failures retire", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        // Super+L proves the protected-chord refusal end to end:
        // the token is never probed and never added.
        gjsFake.settings = shortcutSettings({ "toggle-workspace-tiling": ["<Super>l"] });
        const manager = new FakeManager(1);
        const win = new FakeWindow(85, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __flushGlue();
            await flushMicrotasks();
            // Fail-closed: no bootstrap lease proof yet, no binds.
            assert.equal(gjsFake.wmAddLog.length, 0);
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.wmAddLog.includes("focus-left"), true);
            assert.equal(gjsFake.wmAddLog.includes("toggle-workspace-tiling"), false);
            assert.equal(display.acceleratorChords.length > 0, true);
            assert.equal(__pressWmAction("focus-left"), true);
            __flushGlue();
            await flushMicrotasks();
            const first = pendingPlannerBody("DescribeWorld");
            const inline1 = first.inlineCommands as Array<Record<string, unknown>>;
            assert.equal(inline1.length, 1);
            assert.equal(inline1[0]?.op, "focus-directional");
            assert.deepEqual(inline1[0]?.win, { currentFocus: true });
            // Second press while the first capture is in flight
            // coalesces behind it, preserving press order.
            assert.equal(__pressWmAction("move-right"), true);
            __flushGlue();
            await acceptCapture({
                inlineResults: [{ outcome: "failed", kind: "test", message: "boom" }],
            });
            const second = pendingPlannerBody("DescribeWorld");
            const inline2 = second.inlineCommands as Array<Record<string, unknown>>;
            assert.equal(inline2.length, 1);
            assert.equal(inline2[0]?.op, "move-directional");
            await acceptCapture({ inlineResults: [{ outcome: "ready", result: null }] });

            assert.equal(__pressWmAction("focus-left"), true);
            __flushGlue();
            await flushMicrotasks();
            const timedOut = pendingPlannerBody("DescribeWorld");
            assert.equal(__completeNextPlannerCall(new Error("Timeout was reached"), "DescribeWorld"), true);
            await flushMicrotasks();
            assert.deepEqual(pendingPlannerBody("DescribeWorld"), timedOut);
            assert.equal(__completeNextPlannerCall("not-a-reply", "DescribeWorld"), true);
            await flushMicrotasks();
            display.fire("notify::focus-window");
            await flushMicrotasks();
            assert.equal(pendingPlannerBody("DescribeWorld").inlineCommands, undefined);
            await acceptCapture();

            // Lease loss unbinds synchronously.
            __fireCapturePause(true);
            assert.equal(gjsFake.wmBindings.has("focus-left"), false);
            assert.equal(gjsFake.wmRemoveLog.includes("focus-left"), true);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("adapter converts unreadable ungrab outcomes to binder-retained unknowns, never coercing them", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        // One configured action only, so probe ids and attempts are exact.
        const onlyFocusLeft: Record<string, string[]> = {};
        for (const entry of GNOME_SHORTCUT_CATALOG) {
            onlyFocusLeft[entry.token] = [];
        }
        onlyFocusLeft["focus-left"] = ["<Super>h"];
        gjsFake.settings = shortcutSettings(onlyFocusLeft);
        const manager = new FakeManager(1);
        const win = new FakeWindow(94, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const lines: string[] = [];
        const originalLog = console.log;
        console.log = (...args: unknown[]): void => {
            lines.push(args.map((arg) => String(arg)).join(" "));
        };
        const ungrabFailedLines = (): string[] =>
            lines.filter((line) => line.includes("shortcut ungrab failed"));
        const attemptsFor = (id: number): number =>
            display.ungrabAttempts.filter((attempt) => attempt === id).length;
        const resumeAndFlush = async (): Promise<void> => {
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
        };
        try {
            await bootParked(ext);
            __flushGlue();
            await flushMicrotasks();

            // Missing release surface: the adapter refuses before
            // grabbing, so no probe is acquired and nothing binds.
            Object.defineProperty(display, "ungrab_accelerator", {
                value: undefined,
                configurable: true,
                writable: true,
            });
            await resumeAndFlush();
            assert.deepEqual(display.acceleratorChords, [], "no grab is acquired without a release surface");
            assert.equal(gjsFake.wmAddLog.includes("focus-left"), false);
            assert.equal(display.ungrabAttempts.length, 0);
            assert.equal(
                lines.some((line) => line.includes("shortcut refused token=focus-left status=refused-none")),
                true,
            );
            assert.deepEqual(ungrabFailedLines(), []);

            // Non-boolean result: the adapter throws and the binder
            // collector retains the exact probe id as unknown. A
            // coerced true/false would resolve in one attempt with
            // no warning and no retention blocking the next claim.
            Reflect.deleteProperty(display, "ungrab_accelerator");
            display.ungrabMode = "nonboolean";
            __fireCapturePause(true);
            await resumeAndFlush();
            assert.deepEqual(display.acceleratorChords, ["<Super>h"]);
            assert.equal(
                gjsFake.wmAddLog.filter((name) => name === "focus-left").length,
                1,
                "winner binds before its probe release is attempted",
            );
            const probeId = display.ungrabAttempts[0];
            assert.ok(probeId !== undefined, "release was attempted through the adapter");
            assert.equal(attemptsFor(probeId), 3, "unreadable result stays unknown through bounded retries");
            assert.deepEqual(ungrabFailedLines(), [
                `[omnitiler] warn: shortcut ungrab failed actionId=${probeId}`,
            ]);
            assert.equal(lines.some((line) => line.includes("<Super>h")), false, "ungrab warning logs no chord");

            // Retention blocks a fresh claim on the chord while the
            // release stays unknown; retries warn only once per id.
            __fireCapturePause(true);
            assert.equal(attemptsFor(probeId), 6, "pause retries the retained id");
            assert.equal(ungrabFailedLines().length, 1, "warned once per id");
            await resumeAndFlush();
            assert.equal(attemptsFor(probeId), 9, "bind retries the retained id before probing");
            assert.deepEqual(display.acceleratorChords, ["<Super>h"], "no fresh grab on the retained chord");
            assert.equal(gjsFake.wmAddLog.filter((name) => name === "focus-left").length, 1);
            assert.equal(
                lines.some((line) => line.includes("shortcut refused token=focus-left status=refused-conflict")),
                true,
            );

            // Recovery: a proved release resolves the retention and
            // the chord binds again within this binder instance.
            display.ungrabMode = "true";
            __fireCapturePause(true);
            assert.equal(attemptsFor(probeId), 10, "proved release resolves on the pause retry");
            await resumeAndFlush();
            assert.deepEqual(display.acceleratorChords, ["<Super>h", "<Super>h"]);
            assert.equal(gjsFake.wmAddLog.filter((name) => name === "focus-left").length, 2);
            assert.equal(attemptsFor(probeId + 1), 1, "proved release resolves on the first attempt");
            assert.equal(ungrabFailedLines().length, 1);
            __fireCapturePause(true);
            assert.equal(gjsFake.wmBindings.has("focus-left"), false);
        } finally {
            // Restore a proved surface before disable so its final
            // retry resolves any id still retained on failure paths.
            display.ungrabMode = "true";
            Reflect.deleteProperty(display, "ungrab_accelerator");
            console.log = originalLog;
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("capture-pause subscription precedes the handshake; binder unpauses only after baseline acceptance", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(95, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            ext.enable();
            await flushMicrotasks();
            // No planner at enable: the initial bind is deferred
            // until the transport reports ready, so no handshake
            // is burned against an absent owner.
            assert.equal(gjsFake.plannerCalls.length, 0, "no bind attempt before planner appearance");
            // Appearance is delivered synchronously by the fake
            // watcher, mirroring the transport installing the
            // capture-pause filter before appeared subscribers
            // run: the handshake is already in flight in the
            // same turn, with the pause subscription live.
            __appearPlanner(":1.42");
            assert.equal(pendingPlannerBody("DiscoverWorld").type, "handshake");
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.wmAddLog.length, 0, "baseline unaccepted: shortcuts stay paused despite the lease proof");
            await acceptPlannerBind();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.wmAddLog.includes("focus-left"), true, "acceptance unpauses from the recorded lease proof, no new unicast needed");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("bind exhaustion re-pauses shortcuts and a native event re-arms recovery", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(96, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            await flushMicrotasks();
            __fireCapturePause(false);
            __flushGlue();
            await flushMicrotasks();
            // Exhaust the bounded bind: every handshake reply is
            // malformed, so the baseline never accepts.
            await drainPlannerCalls();
            await flushMicrotasks();
            assert.equal(gjsFake.wmAddLog.length, 0, "settings unaccepted after exhaustion: shortcuts stay paused");
            assert.equal(gjsFake.wmBindings.has("focus-left"), false);
            // Event-driven recovery survives the re-pause: the next
            // native event re-arms one bounded bind, and the
            // already-recorded lease proof unpauses on acceptance.
            display.fire("notify::focus-window");
            await flushMicrotasks();
            await acceptPlannerBind();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.wmAddLog.includes("focus-left"), true, "recovered bind unpauses shortcuts");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("generation teardown discards queued gesture rows; an active grab rides the rebind as barrier only", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(91, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [5, 5];
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            // A finished grab's terminal sits unacknowledged when
            // the generation tears down: it must not replay into
            // the next bind's first capture.
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            gjsFake.currentEvent = grabEvent(7, 1, 0);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            __fireMutterChanged("changed::dynamic-workspaces");
            await acceptPlannerBind();
            const afterTeardown = pendingPlannerBody("DescribeWorld").report as { gestureIngress?: unknown; gesture?: boolean };
            assert.equal(afterTeardown.gestureIngress, undefined);
            assert.equal(afterTeardown.gesture, false);
            await acceptCapture();

            // A grab still in flight across the teardown keeps the
            // native barrier (gesture:true, no ingress row) while
            // its queued started row is discarded.
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            __fireMutterChanged("changed::dynamic-workspaces");
            await acceptPlannerBind();
            const barrier = pendingPlannerBody("DescribeWorld").report as { gestureIngress?: unknown; gesture?: boolean };
            assert.equal(barrier.gesture, true);
            assert.equal(barrier.gestureIngress, undefined);
            await acceptCapture();

            // Ending the stale grab produces no released drop intent.
            gjsFake.currentEvent = grabEvent(7, 1, 0);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const staleEnd = pendingPlannerBody("DescribeWorld").report as { gestureIngress?: unknown; gesture?: boolean };
            assert.equal(staleEnd.gestureIngress, undefined);
            assert.equal(staleEnd.gesture, false);
            await acceptCapture();

            // A fresh grab after the stale one tracks normally.
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            gjsFake.currentEvent = grabEvent(7, 1, 0);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const fresh = pendingPlannerBody("DescribeWorld").report as { gestureIngress?: { phase?: string; id?: string; win?: string } };
            assert.equal(fresh.gestureIngress?.phase, "released");
            assert.equal(fresh.gestureIngress?.id, "3");
            assert.equal(fresh.gestureIngress?.win, "91");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("gesture overflow logs once per episode at capture and recovers after drain", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(92, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [5, 5];
        const ext = new OmnitilerExtension();
        const lines: string[] = [];
        const originalLog = console.log;
        console.log = (...args: unknown[]): void => {
            lines.push(args.map((arg) => String(arg)).join(" "));
        };
        const overflowLines = (): number =>
            lines.filter((line) => line.includes("gesture ingress overflow")).length;
        const fillPastBound = (): void => {
            for (let grab = 0; grab < 9; grab += 1) {
                display.fire("grab-op-begin", display as never, win as never, 1 as never);
                gjsFake.currentEvent = grabEvent(7, 1, 0);
                display.fire("grab-op-end", display as never, win as never, 1 as never);
                gjsFake.currentEvent = null;
            }
        };
        const drainCaptures = async (count: number): Promise<string[]> => {
            const ids: string[] = [];
            for (let index = 0; index < count; index += 1) {
                __flushGlue();
                await flushMicrotasks();
                const report = pendingPlannerBody("DescribeWorld").report as { gestureIngress?: { id?: string } };
                assert.ok(report.gestureIngress?.id !== undefined, `capture ${index} carries a gesture row`);
                ids.push(report.gestureIngress?.id as string);
                await acceptCapture();
            }
            return ids;
        };
        try {
            await bootParked(ext);
            fillPastBound();
            const firstEpisode = await drainCaptures(8);
            assert.deepEqual(firstEpisode, ["1", "2", "3", "4", "5", "6", "7", "8"]);
            assert.equal(overflowLines(), 1);
            fillPastBound();
            const secondEpisode = await drainCaptures(8);
            assert.deepEqual(secondEpisode, ["10", "11", "12", "13", "14", "15", "16", "17"]);
            assert.equal(overflowLines(), 2);
            ext.disable();
        } finally {
            console.log = originalLog;
            cleanGlobal(scope);
        }
    });

    it("focus-follows-cursor diagnostic and transport refusals never block capture; retries are per-event", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans = { "focus-follows-cursor": true };
        gjsFake.settings = shortcutSettings({}, booleans);
        const manager = new FakeManager(1);
        const win = new FakeWindow(93, "App", { x: 0, y: 0, width: 200, height: 200 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        scope.get_pointer = (): [number, number] => [10, 10];
        scope.stage = { get_actor_at_pos: (): null => null };
        const ext = new OmnitilerExtension();
        const ffcSettingsCalls = (): number => gjsFake.plannerCalls
            .filter((call) => call.method === "DiscoverWorld")
            .filter((call) => {
                try {
                    const body = JSON.parse(call.body) as { values?: Record<string, unknown> };
                    return body.values !== undefined && "focusFollowsCursor" in body.values;
                } catch (error) {
                    void error;
                    return false;
                }
            }).length;
        try {
            __appearPlanner(":1.42");
            ext.enable();
            await flushMicrotasks();
            const hs = pendingPlannerBody("DiscoverWorld");
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                type: "handshake-reply", v: 4, adapter: hs.adapter, req: hs.req, gen: "gen-1", ready: false, kind: "",
            }), "DiscoverWorld"), true);
            await acceptBaselineSettings();
            const ffc = pendingPlannerBody("DiscoverWorld");
            assert.deepEqual(ffc.values, { focusFollowsCursor: true });
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                type: "settings-reply", v: 4, adapter: ffc.adapter, gen: ffc.gen, req: ffc.req,
                rev: ffc.rev, status: "accepted",
                diagnostics: [{ key: "focusFollowsCursor", kind: "wrong-type" }],
            }), "DiscoverWorld"), true);
            await flushMicrotasks();
            // Baseline accepted above, so capture proceeds in the
            // same bind flight with the tracker disarmed: no
            // filter installed, no cursor facts sampled.
            const refusedReport = pendingPlannerBody("DescribeWorld").report as { cursor?: unknown; cursorHit?: unknown };
            assert.ok(refusedReport.cursor == null);
            assert.ok(refusedReport.cursorHit == null);
            assert.equal(__clutterFilterCount(), 0);
            assert.equal(ffcSettingsCalls(), 1);
            await acceptCapture();
            pendingPlannerBody("WaitWorldWake");

            // The next native event retries the publication once;
            // a transport refusal there likewise proceeds to capture.
            display.fire("notify::focus-window");
            await flushMicrotasks();
            const retry = pendingPlannerBody("DiscoverWorld");
            assert.deepEqual(retry.values, { focusFollowsCursor: true });
            assert.equal(__completeNextPlannerCall(new Error("Timeout was reached"), "DiscoverWorld"), true);
            await flushMicrotasks();
            const retryReport = pendingPlannerBody("DescribeWorld").report as { cursor?: unknown };
            assert.ok(retryReport.cursor == null);
            assert.equal(__clutterFilterCount(), 0);
            assert.equal(ffcSettingsCalls(), 2);
            await acceptCapture();
            // No timer retries behind the events: idle glue only,
            // and no further publication attempt without an event.
            await flushMicrotasks();
            assert.equal(ffcSettingsCalls(), 2);
            assert.equal(gjsFake.glueQueue.every((entry) => entry.kind === "idle"), true);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("baseline settings refusal blocks capture in bounded attempts, then a later event recovers", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(94, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        const completeHandshake = async (): Promise<void> => {
            await flushMicrotasks();
            const hs = pendingPlannerBody("DiscoverWorld");
            assert.equal(hs.type, "handshake");
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                type: "handshake-reply", v: 4, adapter: hs.adapter, req: hs.req, gen: "gen-1", ready: false, kind: "",
            }), "DiscoverWorld"), true);
            await flushMicrotasks();
        };
        try {
            __appearPlanner(":1.42");
            ext.enable();
            for (let attempt = 0; attempt < 3; attempt += 1) {
                await completeHandshake();
                await acceptBaselineSettings("stale");
            }
            await flushMicrotasks();
            // Bounded exhaustion: no capture was ever issued and
            // no self-retry is queued behind a timer.
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length, 0);
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DiscoverWorld").length, 6);
            assert.equal(gjsFake.glueQueue.every((entry) => entry.kind === "idle"), true);

            // The next native event re-arms one bounded sequence;
            // with the baseline accepted, capture resumes.
            display.fire("notify::focus-window");
            await acceptPlannerBind();
            pendingPlannerBody("DescribeWorld");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("losing the generation during focus-follows-cursor publication captures nothing under it", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        const booleans = { "focus-follows-cursor": true };
        gjsFake.settings = shortcutSettings({}, booleans);
        const manager = new FakeManager(1);
        const win = new FakeWindow(95, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            __appearPlanner(":1.42");
            ext.enable();
            await flushMicrotasks();
            const hs = pendingPlannerBody("DiscoverWorld");
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                type: "handshake-reply", v: 4, adapter: hs.adapter, req: hs.req, gen: "gen-1", ready: false, kind: "",
            }), "DiscoverWorld"), true);
            await acceptBaselineSettings();
            const ffc = pendingPlannerBody("DiscoverWorld");
            assert.deepEqual(ffc.values, { focusFollowsCursor: true });
            // Owner vanishes mid-publication; the accepted reply
            // lands in a lost generation and must not capture.
            __vanishPlanner();
            assert.equal(__completeNextPlannerCall(JSON.stringify({
                type: "settings-reply", v: 4, adapter: ffc.adapter, gen: ffc.gen, req: ffc.req,
                rev: ffc.rev, status: "accepted", diagnostics: [],
            }), "DiscoverWorld"), true);
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length, 0);

            // A later appearance plus event rebinds cleanly.
            __appearPlanner(":1.42");
            display.fire("notify::focus-window");
            await acceptPlannerBind();
            pendingPlannerBody("DescribeWorld");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("unreadable Mutter gates between captures withhold the report (no guessed selector) and resume on recovery", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(96, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            const callsBefore = gjsFake.plannerCalls.length;
            const capturesBefore = gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length;
            gjsFake.mutterBooleansThrow = true;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.length, callsBefore);
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length, capturesBefore);

            gjsFake.mutterBooleansThrow = false;
            display.fire("notify::focus-window");
            await flushMicrotasks();
            pendingPlannerBody("DescribeWorld");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("changed Mutter gates without a signal rebind under the new mode before any capture", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = shortcutSettings();
        const manager = new FakeManager(1);
        const win = new FakeWindow(97, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[0] as WorkspaceLike);
        const display = new FakeDisplay(manager, [win], win);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            const capturesBefore = gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length;
            gjsFake.mutterBooleans.set("dynamic-workspaces", false);
            display.fire("notify::focus-window");
            await flushMicrotasks();
            // No report rides the stale bound mode: the rebind
            // handshake declares the fresh gates first.
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length, capturesBefore);
            const { capabilities } = pendingPlannerBody("DiscoverWorld");
            assert.ok(capabilities && typeof capabilities === "object" && "nativeDynamicRoster" in capabilities);
            assert.equal((capabilities as Record<string, unknown>).nativeDynamicRoster, false);
            await acceptPlannerBind();
            pendingPlannerBody("DescribeWorld");
            await acceptCapture();
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("non-lock disable requests shortcut preimage restore", async () => {
        gjsFake.reset();
        __resetMain();
        __setSessionLocked(false);
        layoutManager.monitors = [{}];
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const display = new FakeDisplay(manager, [], null);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            ext.disable();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.some((call) => call.method === "RestoreShortcutPreimage"), true);
        } finally {
            cleanGlobal(scope);
        }
    });

    it("locked disable does not request shortcut preimage restore", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const display = new FakeDisplay(manager, [], null);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __setSessionLocked(true);
            ext.disable();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.some((call) => call.method === "RestoreShortcutPreimage"), false);
        } finally {
            cleanGlobal(scope);
        }
    });

    it("disable with a throwing lock read does not request shortcut preimage restore", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const display = new FakeDisplay(manager, [], null);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __setSessionLockUnreadable("throw");
            ext.disable();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.some((call) => call.method === "RestoreShortcutPreimage"), false);
        } finally {
            cleanGlobal(scope);
        }
    });

    it("disable with an unknown (non-boolean) lock read does not request shortcut preimage restore", async () => {
        gjsFake.reset();
        __resetMain();
        layoutManager.monitors = [{}];
        gjsFake.settings = fakeSettings();
        const manager = new FakeManager(1);
        const display = new FakeDisplay(manager, [], null);
        const scope = installFakeGlobal(display, manager);
        const ext = new OmnitilerExtension();
        try {
            await bootParked(ext);
            __setSessionLockUnreadable("unknown");
            ext.disable();
            await flushMicrotasks();
            assert.equal(gjsFake.plannerCalls.some((call) => call.method === "RestoreShortcutPreimage"), false);
        } finally {
            cleanGlobal(scope);
        }
    });

    function outputRow(out: string, monitorIndex: number | null, scale: number | null = 1): OutputIdentityRow {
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

    function snapshotWith(outputs: OutputIdentityRow[], primaryOnly: boolean, order: string[] = ["w0"]): ObserveSnapshot {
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

    const emptyRetained = { frames: [], members: [], views: [], states: [], creations: [], focus: [] };

    it("M2: buildReport refuses primary-only single-screen reports without a proved primary", () => {
        const one = [outputRow("o0", 0)];
        assert.equal(buildReport(snapshotWith(one, true), [], emptyRetained, null), null);
        assert.equal(buildReport(snapshotWith(one, true), [], emptyRetained, -1), null);
        assert.equal(buildReport(snapshotWith(one, true), [], emptyRetained, undefined), null);
        assert.notEqual(buildReport(snapshotWith(one, true), [], emptyRetained, 0), null);
    });

    it("M2: two encodable screens are safe undesignated; zero screens refuse everywhere", () => {
        const two = [outputRow("o0", 0), outputRow("o1", 1)];
        assert.notEqual(buildReport(snapshotWith(two, true), [], emptyRetained, null), null);
        const none = [outputRow("o0", 0, null)];
        assert.equal(buildReport(snapshotWith(none, true), [], emptyRetained, 0), null);
        assert.equal(buildReport(snapshotWith(none, false), [], emptyRetained, 0), null);
        assert.equal(buildReport(snapshotWith([], false), [], emptyRetained, 0), null);
    });

    it("L2: creation lane eviction retires the spent-op fence", () => {
        const lane: CreationLaneState = { retained: { creations: [] }, creationSpent: new Set<string>() };
        for (let i = 0; i < 1030; i += 1) {
            mergeCreationAttempt(lane, {
                op: `op-${i}`, ws: "ws", out: "o0", setter: "accepted",
                before: [], after: [], created: null, attemptMs: "1",
            });
        }
        assert.equal(lane.retained.creations.length, 1024);
        assert.equal(lane.creationSpent.size, 1024);
        assert.equal(lane.creationSpent.has("op-0"), false);
        assert.equal(lane.retained.creations[0]?.op, "op-6");
    });

    it("L3: a fresh workspace claimed by two pending creations attributes to neither", () => {
        const single: PendingCreationState = {
            retained: { creations: [] },
            creationSpent: new Set<string>(),
            pendingCreations: [{ op: "op-1", ws: "ws-c", out: "o0", setter: "accepted", before: ["w0"], attemptMs: "1" }],
        };
        completePendingCreations(single, snapshotWith([outputRow("o0", 0)], false, ["w0", "w1"]), 0);
        assert.equal(single.retained.creations[0]?.created, "w1");

        const shared: PendingCreationState = {
            retained: { creations: [] },
            creationSpent: new Set<string>(),
            pendingCreations: [
                { op: "op-1", ws: "ws-c", out: "o0", setter: "accepted", before: ["w0"], attemptMs: "1" },
                { op: "op-2", ws: "ws-d", out: "o0", setter: "accepted", before: ["w0"], attemptMs: "1" },
            ],
        };
        completePendingCreations(shared, snapshotWith([outputRow("o0", 0)], false, ["w0", "w1"]), 0);
        assert.equal(shared.retained.creations.length, 2);
        assert.equal(shared.retained.creations[0]?.created, null);
        assert.equal(shared.retained.creations[1]?.created, null);
    });

    // --- M3 presentation adapter (unit) ---

    class FakeOverlayRenderer implements OverlayRendererLike {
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

        invalidate(): void {
            this.invalidateCount += 1;
        }

        destroy(): void {
            this.destroyed = true;
        }
    }

    interface AdapterHarnessState {
        watermark: string;
        structural: string;
        grab: ActiveGrabFacts | null;
        focused: string | null;
        home: { out: string; ws: string } | null;
        paintable: ((out: string) => boolean) | null;
        joins: Map<string, LiveWindowJoin>;
        currentThrows: boolean;
        tokens: Map<unknown, string>;
        group: unknown;
        warns: string[];
    }

    function makeAdapterHarness(): {
        adapter: GnomePresentationAdapter;
        renderer: FakeOverlayRenderer;
        state: AdapterHarnessState;
        pagerState: { updates: unknown[]; clears: number; disposed: boolean };
    } {
        const renderer = new FakeOverlayRenderer();
        const pagerState = { updates: [] as unknown[], clears: 0, disposed: false };
        const pager = {
            ready: true,
            updatePresentation: (p: unknown): void => { pagerState.updates.push(p); },
            clear: (): void => { pagerState.clears += 1; },
            dispose: (): void => { pagerState.disposed = true; },
        } as unknown as GnomeTopBarPager;
        const state: AdapterHarnessState = {
            watermark: "1",
            structural: "0",
            grab: null,
            focused: "71",
            home: { out: "o-HDMI-1", ws: "w0" },
            paintable: null,
            joins: new Map(),
            currentThrows: false,
            tokens: new Map(),
            group: null,
            warns: [],
        };
        const logger = {
            debug: (): void => undefined,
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
            activeGrab: (): ActiveGrabFacts | null => state.grab,
            focusedWindow: (): string | null => state.focused,
            invalidWatermark: (): string => state.watermark,
            structuralWatermark: (): string => state.structural,
            tokenOfActor: (actor: unknown): string | null => state.tokens.get(actor) ?? null,
            stage: (): unknown => null,
            log: logger,
        };
        const adapter = new GnomePresentationAdapter(port, pager, {
            createRenderer: (): OverlayRendererLike => renderer,
        });
        return { adapter, renderer, state, pagerState };
    }

    function adapterSnapshot(windows: FakeWindow[], focus: FakeWindow | null, manager: FakeManager): ObserveSnapshot {
        const display = new FakeDisplay(manager, windows, focus);
        const snap = captureObservation(shellHost(display), [], readyConfig());
        assert.ok(snap !== null);
        return snap;
    }

    function grabFacts(kind: "move" | "resize", token: string | null, stale = false, id = "g1"): ActiveGrabFacts {
        return { id, token, kind, keyboard: false, stale };
    }

    function visibleBorderPresentation(witness: { win: string; obs: string; frame: readonly [number, number, number, number]; foreground: string }): WorldReply["presentation"] {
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

    it("M3: witness mints only on a stable complete foreground join", () => {
        const { adapter, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null);
        assert.deepEqual(material.witness, { win: "71", obs: "1", frame: [10, 20, 200, 150], foreground: "71" });
        assert.equal(material.fact.hiddenWorkspace, false);
        // Fence break suppresses only the witness.
        const fence = adapter.beginFence();
        state.watermark = "2";
        assert.equal(adapter.deriveIngress(snap, [], fence)?.witness ?? null, null);
        // Closed foreground suppresses.
        assert.equal(adapter.deriveIngress(snap, ["71"], adapter.beginFence())?.witness ?? null, null);
        // Incomplete inventory suppresses.
        assert.equal(adapter.deriveIngress({ ...snap, complete: false }, [], adapter.beginFence())?.witness ?? null, null);
        // Minimized foreground suppresses.
        win.minimized = true;
        const minimizedSnap = adapterSnapshot([win], win, manager);
        assert.equal(adapter.deriveIngress(minimizedSnap, [], adapter.beginFence())?.witness ?? null, null);
    });

    it("M3: hiddenWorkspace and moveWindow derivations fence correctly", () => {
        const manager = new FakeManager(2);
        const win = new FakeWindow(72, "App", { x: 0, y: 0, width: 100, height: 100 }, manager.workspaces[1] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        assert.equal(deriveHiddenWorkspace(snap), true);
        win.alwaysOnAll = true;
        assert.equal(deriveHiddenWorkspace(adapterSnapshot([win], win, manager)), false);
        assert.equal(deriveMoveWindow(snap, grabFacts("move", "72")), "72");
        assert.equal(deriveMoveWindow(snap, grabFacts("resize", "72")), "");
        assert.equal(deriveMoveWindow(snap, grabFacts("move", "72", true)), "");
        assert.equal(deriveMoveWindow(snap, grabFacts("move", "99")), "");
        assert.equal(deriveMoveWindow(snap, null), "");
    });

    it("M3: pager frames null minimized live; order joins emitted top-first", () => {
        const { adapter, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const winA = new FakeWindow(81, "App", { x: 1, y: 2, width: 30, height: 40 }, manager.workspaces[0] as WorkspaceLike);
        const winB = new FakeWindow(82, "App", { x: 5, y: 6, width: 70, height: 80 }, manager.workspaces[0] as WorkspaceLike);
        winB.minimized = true;
        const snap = adapterSnapshot([winA, winB], winA, manager);
        const frames = derivePagerFrames(snap);
        assert.deepEqual(frames.find((f) => f.win === "82")?.live, null);
        assert.deepEqual(frames.find((f) => f.win === "81")?.live, { x: 1, y: 2, w: 30, h: 40 });
        const group = new FakeWindowGroup();
        const actorA = winA.get_compositor_private() as unknown as FakeWindowActor;
        const actorB = winB.get_compositor_private() as unknown as FakeWindowActor;
        group.insert_child_above(actorA, null);
        group.insert_child_above({}, null);
        group.insert_child_above(actorB, null);
        state.group = group;
        state.tokens.set(actorA, "81");
        state.tokens.set(actorB, "82");
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null);
        assert.deepEqual(material.fact.pagerOrder, ["82", "81"]);
        assert.deepEqual(derivePagerOrder(["82", "82", "81", "99"], ["81", "82"]), ["82", "81"]);
        assert.deepEqual(derivePagerOrder(null, ["81"]), []);
        state.group = {
            get_children: (): never => { throw new Error("unreadable"); },
        };
        assert.deepEqual(adapter.deriveIngress(snap, [], adapter.beginFence())?.fact.pagerOrder, []);
    });

    it("M3: border receipt mismatch hides border while pager projects verbatim", () => {
        const { adapter, renderer, pagerState } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        const presentation = visibleBorderPresentation(material.witness);
        adapter.acceptReply(replyShell([], { presentation }));
        assert.equal(renderer.accepts.at(-1)?.presentation.border.visible, true);
        assert.equal(pagerState.updates.length, 1);
        const bad = visibleBorderPresentation({ ...material.witness, obs: "999" });
        adapter.acceptReply(replyShell([], { presentation: bad }));
        assert.equal(renderer.accepts.at(-1)?.presentation.border.visible, false);
        // The pager consumes the core presentation untouched.
        assert.equal(pagerState.updates.length, 2);
        assert.equal((pagerState.updates[1] as WorldReply["presentation"]).border.visible, true);
    });

    it("M3: preview joins drag facts and fences every mismatch", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        adapter.deriveIngress(snap, [], adapter.beginFence());
        const row = snap.windows.find((w) => w.win === "71");
        assert.ok(row !== undefined && row.nativeWs !== null);
        state.home = { out: row.out, ws: row.nativeWs };
        state.grab = grabFacts("move", "71");
        const preview = {
            id: "g1", rev: "1", domainOut: row.out, domainWs: snap.native[0]?.current ?? "",
            sourceOut: row.out, sourceWs: row.nativeWs, rect: [300, 300, 200, 200] as [number, number, number, number],
            hover: null, win: "71",
        };
        adapter.acceptReply(replyShell([], { dragPreview: preview }));
        assert.deepEqual(renderer.accepts.at(-1)?.preview, preview);
        state.grab = grabFacts("move", "71", true);
        adapter.acceptReply(replyShell([], { dragPreview: preview }));
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.grab = grabFacts("resize", "71");
        adapter.acceptReply(replyShell([], { dragPreview: preview }));
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.grab = grabFacts("move", "99");
        adapter.acceptReply(replyShell([], { dragPreview: preview }));
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.grab = grabFacts("move", "71");
        state.home = { out: row.out, ws: "elsewhere" };
        adapter.acceptReply(replyShell([], { dragPreview: preview }));
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        state.home = { out: row.out, ws: row.nativeWs };
        adapter.acceptReply(replyShell([], { dragPreview: { ...preview, domainWs: "missing-ws" } }));
        assert.equal(renderer.accepts.at(-1)?.preview, null);
        // Domain output not paintable fences even with a clean join.
        state.paintable = (out: string): boolean => out !== preview.domainOut;
        adapter.acceptReply(replyShell([], { dragPreview: preview }));
        assert.equal(renderer.accepts.at(-1)?.preview, null);
    });

    it("M3: fullscreen change hides on loss only, never rearms on exit", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        state.joins.set("71", {
            window: win as unknown as LiveWindowJoin["window"],
            actor: {} as LiveWindowJoin["actor"],
            out: "o-HDMI-1",
        });
        renderer.result = { ...renderer.result, borderShown: true };
        adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material.witness) }));
        const acceptsAfterShow = renderer.accepts.length;
        // Exit-side signal (still paintable): no re-accept, no rearm.
        adapter.handleFullscreenChanged();
        assert.equal(renderer.accepts.length, acceptsAfterShow);
        assert.equal(renderer.hideRetiredCalls.length, 0);
        // Loss-side signal: hide-only retirement runs, never accept.
        state.paintable = (out: string): boolean => out !== "o-HDMI-1";
        adapter.handleFullscreenChanged();
        assert.equal(renderer.accepts.length, acceptsAfterShow);
        assert.equal(renderer.hideRetiredCalls.length, 1);
        assert.deepEqual(renderer.hideRetiredCalls.at(-1)?.kinds, ["border"]);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, false);
        // A shape the renderer had not shown stays stripped on loss.
        const second = makeAdapterHarness();
        const material2 = second.adapter.deriveIngress(snap, [], second.adapter.beginFence());
        assert.ok(material2 !== null && material2.witness !== null);
        second.state.joins.set("71", {
            window: win as unknown as LiveWindowJoin["window"],
            actor: {} as LiveWindowJoin["actor"],
            out: "o-HDMI-1",
        });
        second.adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material2.witness) }));
        second.state.paintable = (): boolean => false;
        second.adapter.handleFullscreenChanged();
        assert.equal(second.renderer.accepts.length, 1);
        assert.equal(second.renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, false);
    });

    it("M3: focus change before restack invalidates; delayed overview reply reveals nothing", () => {
        const { adapter, renderer, state, pagerState } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        renderer.result = { ...renderer.result, borderShown: true, previewShown: true, underlayShown: true };
        adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material.witness) }));
        assert.equal(renderer.accepts.at(-1)?.presentation.border.visible, true);
        assert.equal(pagerState.updates.length, 1);
        // Focus moved without any signal reaching the adapter:
        // restack re-reads live foreground and fences instead.
        state.focused = "99";
        const restacksBefore = renderer.restackCount;
        const invalidBefore = renderer.invalidateCount;
        adapter.restack();
        assert.equal(renderer.restackCount, restacksBefore);
        assert.equal(renderer.invalidateCount, invalidBefore + 1);
        // Delayed overview capture: derivation, then overview
        // structural fence + invalidate, then the late reply.
        state.focused = "71";
        const late = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(late !== null && late.witness !== null);
        state.structural = "1";
        adapter.invalidate();
        const updatesBefore = pagerState.updates.length;
        adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(late.witness) }));
        const last = renderer.accepts.at(-1);
        assert.equal(last?.presentation.border.visible, false);
        assert.equal(last?.presentation.underlay.status, "hidden");
        assert.equal(last?.preview, null);
        assert.equal(pagerState.updates.length, updatesBefore);
    });

    it("M3: structural change after derivation fences the border witness", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        const presentation = visibleBorderPresentation(material.witness);
        // Ordinary geometry (structural watermark unchanged) still arms.
        adapter.acceptReply(replyShell([], { presentation }));
        assert.equal(renderer.accepts.at(-1)?.presentation.border.visible, true);
        // Structural change between derivation and reply: no rearm.
        const again = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(again !== null && again.witness !== null);
        state.structural = "1";
        adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(again.witness) }));
        assert.equal(renderer.accepts.at(-1)?.presentation.border.visible, false);
    });

    it("M3: fullscreen loss retires affected shapes; exit and restack never resurrect", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const row = snap.windows.find((w) => w.win === "71");
        assert.ok(row !== undefined && row.nativeWs !== null);
        state.joins.set("71", {
            window: win as unknown as LiveWindowJoin["window"],
            actor: {} as LiveWindowJoin["actor"],
            out: row.out,
        });
        state.home = { out: "o-SRC", ws: row.nativeWs };
        state.grab = grabFacts("move", "71");
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        const preview = {
            id: "g1", rev: "1", domainOut: row.out, domainWs: snap.native[0]?.current ?? "",
            sourceOut: "o-SRC", sourceWs: row.nativeWs, rect: [300, 300, 200, 200] as [number, number, number, number],
            hover: null, win: "71",
        };
        renderer.result = { ...renderer.result, borderShown: true, previewShown: true };
        adapter.acceptReply(replyShell([], {
            presentation: visibleBorderPresentation(material.witness),
            dragPreview: preview,
        }));
        assert.equal(renderer.accepts.at(-1)?.presentation.border.visible, true);
        // Source-only fullscreen loss retires border + preview.
        const acceptsBeforeLoss = renderer.accepts.length;
        state.paintable = (out: string): boolean => out !== "o-SRC" && out !== row.out;
        adapter.handleFullscreenChanged();
        assert.equal(renderer.accepts.length, acceptsBeforeLoss);
        assert.deepEqual(renderer.hideRetiredCalls.at(-1)?.kinds, ["border", "preview"]);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, false);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.preview, null);
        const acceptsAfterLoss = renderer.accepts.length;
        // Native exit: no rearm from the fullscreen path or restack.
        state.paintable = null;
        adapter.handleFullscreenChanged();
        assert.equal(renderer.accepts.length, acceptsAfterLoss);
        // Restack re-pins via renderer.restack (no accept); the
        // retired shapes stay hidden because lastPresentation was
        // rewritten - proven by the hidden descriptor passed last.
        const restacksBefore = renderer.restackCount;
        adapter.restack();
        assert.equal(renderer.restackCount, restacksBefore + 1);
        assert.equal(renderer.accepts.length, acceptsAfterLoss);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, false);
    });

    it("M3: gesture terminal fences a pending drag reply even when nothing was shown", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const row = snap.windows.find((w) => w.win === "71");
        assert.ok(row !== undefined && row.nativeWs !== null);
        state.home = { out: row.out, ws: row.nativeWs };
        state.grab = grabFacts("move", "71");
        // Nothing shown yet (lastResult null): a drag capture is
        // derived, its reply is in flight, and the grab ends.
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        const preview = {
            id: "g1", rev: "1", domainOut: row.out, domainWs: snap.native[0]?.current ?? "",
            sourceOut: row.out, sourceWs: row.nativeWs, rect: [300, 300, 200, 200] as [number, number, number, number],
            hover: null, win: "71",
        };
        const found: WorldReply["presentation"]["underlay"] = {
            status: "found", reason: "", baseRev: "r1", homeOut: row.out, homeWs: row.nativeWs,
            group: "g", leaf: "l", win: "71", union: [0, 0, 10, 10], outer: [0, 0, 10, 10], members: [],
        };
        const invalidBefore = renderer.invalidateCount;
        adapter.noteGestureTerminal();
        assert.equal(renderer.invalidateCount, invalidBefore + 1);
        adapter.acceptReply(replyShell([], {
            presentation: { ...visibleBorderPresentation(material.witness), underlay: found },
            dragPreview: preview,
        }));
        const last = renderer.accepts.at(-1);
        assert.equal(last?.presentation.border.visible, false);
        assert.equal(last?.presentation.underlay.status, "hidden");
        assert.equal(last?.preview, null);
    });

    it("M3: fullscreen change fails closed when the border subject join is unprovable", () => {
        for (const throwing of [false, true]) {
            const { adapter, renderer, state } = makeAdapterHarness();
            const manager = new FakeManager(1);
            const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
            const snap = adapterSnapshot([win], win, manager);
            const material = adapter.deriveIngress(snap, [], adapter.beginFence());
            assert.ok(material !== null && material.witness !== null);
            state.joins.set("71", {
                window: win as unknown as LiveWindowJoin["window"],
                actor: {} as LiveWindowJoin["actor"],
                out: "o-HDMI-1",
            });
            renderer.result = { ...renderer.result, borderShown: true };
            adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material.witness) }));
            const acceptsBefore = renderer.accepts.length;
            // The subject no longer joins (or the join throws):
            // coverage on its output cannot be proved, so the
            // border retires fail-closed, hide-only, never accept.
            if (throwing) {
                state.currentThrows = true;
            } else {
                state.joins.delete("71");
            }
            adapter.handleFullscreenChanged();
            assert.equal(renderer.accepts.length, acceptsBefore);
            assert.equal(renderer.hideRetiredCalls.length, 1);
            assert.deepEqual(renderer.hideRetiredCalls.at(-1)?.kinds, ["border"]);
            assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, false);
        }
    });

    it("M3: fullscreen loss hides only that surface, never re-accepting shapes on another output", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        // Border subject lives on o-B; the found underlay home is o-A.
        state.joins.set("71", {
            window: win as unknown as LiveWindowJoin["window"],
            actor: {} as LiveWindowJoin["actor"],
            out: "o-B",
        });
        const found: WorldReply["presentation"]["underlay"] = {
            status: "found", reason: "", baseRev: "r1", homeOut: "o-A", homeWs: "w0",
            group: "g", leaf: "l", win: "71", union: [0, 0, 10, 10], outer: [0, 0, 10, 10], members: [],
        };
        renderer.result = { ...renderer.result, borderShown: true, underlayShown: true };
        adapter.acceptReply(replyShell([], {
            presentation: { ...visibleBorderPresentation(material.witness), underlay: found },
        }));
        const acceptsBefore = renderer.accepts.length;
        state.paintable = (out: string): boolean => out !== "o-A";
        adapter.handleFullscreenChanged();
        assert.equal(renderer.accepts.length, acceptsBefore);
        assert.equal(renderer.hideRetiredCalls.length, 1);
        assert.deepEqual(renderer.hideRetiredCalls.at(-1)?.kinds, ["underlay"]);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.border.visible, true);
        assert.equal(renderer.hideRetiredCalls.at(-1)?.input.presentation.underlay.status, "hidden");
    });

    it("M3: unrepresentable underlay diagnoses once per episode, transients stay quiet", () => {
        const { adapter, renderer, state } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const base = replyShell([]).presentation;
        const found: WorldReply["presentation"]["underlay"] = {
            status: "found", reason: "", baseRev: "r1", homeOut: "o-HDMI-1", homeWs: "w0",
            group: "g", leaf: "l", win: "71", union: [0, 0, 10, 10], outer: [0, 0, 10, 10], members: [],
        };
        const acceptFound = (underlay: WorldReply["presentation"]["underlay"]): void => {
            adapter.deriveIngress(snap, [], adapter.beginFence());
            adapter.acceptReply(replyShell([], { presentation: { ...base, underlay } }));
        };
        renderer.result = {
            borderShown: false, underlayShown: false, previewShown: false,
            underlay: { status: "hidden", reason: "unrepresentable", baseRev: null }, underlayStackingFailed: true,
        };
        acceptFound(found);
        acceptFound(found);
        assert.equal(state.warns.filter((w) => w.includes("unrepresentable")).length, 1);
        // A shown found resets the episode; the next failure diagnoses again.
        renderer.result = { ...renderer.result, underlayShown: true };
        acceptFound(found);
        renderer.result = {
            borderShown: false, underlayShown: false, previewShown: false,
            underlay: { status: "hidden", reason: "unrepresentable", baseRev: null }, underlayStackingFailed: false,
        };
        acceptFound(found);
        assert.equal(state.warns.filter((w) => w.includes("unrepresentable")).length, 2);
        // Transient suspended descriptor: no diagnostic.
        renderer.result = {
            borderShown: false, underlayShown: false, previewShown: false,
            underlay: { status: "hidden", reason: "suspended", baseRev: null }, underlayStackingFailed: false,
        };
        acceptFound(found);
        assert.equal(state.warns.filter((w) => w.includes("unrepresentable")).length, 2);
    });

    it("M3: restack re-pins via renderer; gesture terminal and generation fences fire", () => {
        const { adapter, renderer, pagerState } = makeAdapterHarness();
        const manager = new FakeManager(1);
        const win = new FakeWindow(71, "App", { x: 10, y: 20, width: 200, height: 150 }, manager.workspaces[0] as WorkspaceLike);
        const snap = adapterSnapshot([win], win, manager);
        const material = adapter.deriveIngress(snap, [], adapter.beginFence());
        assert.ok(material !== null && material.witness !== null);
        adapter.acceptReply(replyShell([], { presentation: visibleBorderPresentation(material.witness) }));
        assert.equal(renderer.accepts.at(-1)?.presentation.border.visible, true);
        // Restack re-pins through the renderer; it does not re-accept.
        const acceptsBeforeRestack = renderer.accepts.length;
        adapter.restack();
        assert.equal(renderer.restackCount, 1);
        assert.equal(renderer.accepts.length, acceptsBeforeRestack);
        // Gesture terminal invalidates retained shapes regardless of
        // which surface was shown (move end hides underlay+preview).
        const invalidBefore = renderer.invalidateCount;
        adapter.noteGestureTerminal();
        assert.equal(renderer.invalidateCount, invalidBefore + 1);
        renderer.result = { ...renderer.result, previewShown: true };
        adapter.acceptReply(replyShell([]));
        adapter.noteGestureTerminal();
        assert.equal(renderer.invalidateCount, invalidBefore + 2);
        // Retained shapes are gone after invalidation.
        const restacksBefore = renderer.restackCount;
        const acceptsBefore = renderer.accepts.length;
        adapter.restack();
        assert.equal(renderer.restackCount, restacksBefore);
        assert.equal(renderer.accepts.length, acceptsBefore);
        adapter.dropGeneration();
        assert.equal(pagerState.clears, 1);
        assert.equal(renderer.invalidateCount, invalidBefore + 3);
    });

    it("M3: actor-unit border values convert to CSS px by stage scale, capability defaults off", () => {
        assert.equal(cssPxFromActorUnits(2, 2), "1px");
        assert.equal(cssPxFromActorUnits(3, 1.5), "2px");
        assert.equal(cssPxFromActorUnits(0, 4), "0px");
        assert.equal(cssPxFromActorUnits(1, 1), "1px");
        // The offline St fake has no ThemeContext surface: factor 1.
        assert.equal(themeScaleFactor(null), 1);
        assert.equal(gnomeCapabilities(false, false, true).nonOverlayPager, true);
        assert.equal(gnomeCapabilities(false, false).nonOverlayPager, false);
    });

    // --- M3 lifecycle through enable() ---

    function m3Setup(winSeq = 71): {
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

    function m3BorderWidget(widgetsBefore: number): FakeStWidget | undefined {
        return FakeStWidget.instances.slice(widgetsBefore).find(
            (w) => typeof w.style === "string" && w.style.includes("-st-accent-color"),
        );
    }

    function m3PreviewWidget(widgetsBefore: number): FakeStWidget | undefined {
        return FakeStWidget.instances.slice(widgetsBefore).find(
            (w) => typeof w.style === "string" && w.style.includes("0.30"),
        );
    }

    function m3ReportWitness(body: Record<string, unknown>): { win: string; obs: string; frame: [number, number, number, number]; foreground: string } {
        const report = body.report as { presentation?: { witness?: unknown } };
        const witness = report.presentation?.witness as { win: string; obs: string; frame: [number, number, number, number]; foreground: string } | null | undefined;
        assert.ok(witness !== null && witness !== undefined, `report witness present: ${JSON.stringify(report.presentation)}`);
        return witness;
    }

    async function m3WakeAndCapture(ext: OmnitilerExtension): Promise<Record<string, unknown>> {
        void ext;
        await flushMicrotasks();
        await flushMicrotasks();
        return pendingPlannerBody("DescribeWorld");
    }

    it("M3 lifecycle: border paints on matching witness, hides on overview/fullscreen/restack, dies on disable", async () => {
        const { win, display, scope, ext, widgetsBefore } = m3Setup();
        let disabled = false;
        try {
            await bootParked(ext);
            assert.ok(display.handlers.has("restacked"));
            assert.ok(display.handlers.has("in-fullscreen-changed"));
            // Complete the recorded GetCurrentState call so captures
            // are complete and the witness can mint.
            const configCall = gjsFake.dbusCalls.find((c) => c.methodName === "GetCurrentState");
            assert.ok(configCall !== undefined && configCall.callback !== null, "display config call recorded");
            configCall.callback(null, {
                deep_unpack: (): unknown => [[], [[["HDMI-1", "ACME", "Mon", "ser"]]]],
            });
            const body = await m3WakeAndCapture(ext);
            const witness = m3ReportWitness(body);
            const base = replyShell([]).presentation;
            await acceptCapture({
                presentation: {
                    ...base, foreground: "71",
                    border: { visible: true, reason: "", subject: "71", outsets: [0, 0, 0, 0], width: 2, radius: 6, witness },
                },
            });
            await flushMicrotasks();
            const border = m3BorderWidget(widgetsBefore);
            assert.ok(border !== undefined, "border widget created");
            assert.equal(border.visible, true);
            assert.equal(border.positionX, 10);
            assert.equal(border.positionY, 20);
            assert.equal(border.widthValue, 200);
            assert.equal(border.heightValue, 150);
            // Overview showing hides strictly; hidden re-captures fresh.
            __fireOverview("showing");
            assert.equal(border.visible, false);
            __fireOverview("hidden");
            const body2 = await m3WakeAndCapture(ext);
            await acceptCapture({
                presentation: {
                    ...base, foreground: "71",
                    border: { visible: true, reason: "", subject: "71", outsets: [0, 0, 0, 0], width: 2, radius: 6, witness: m3ReportWitness(body2) },
                },
            });
            await flushMicrotasks();
            assert.equal(border.visible, true);
            // Fullscreen on the output hides via the live gate; exit
            // never rearms without a fresh covering reply.
            display.monitorFullscreen = true;
            display.fire("in-fullscreen-changed", display as never);
            assert.equal(border.visible, false);
            // The loss signal also schedules a capture; settle it
            // before the exit signal so no stale reply intervenes.
            await m3WakeAndCapture(ext);
            await acceptCapture();
            await flushMicrotasks();
            assert.equal(border.visible, false);
            display.monitorFullscreen = false;
            display.fire("in-fullscreen-changed", display as never);
            assert.equal(border.visible, false);
            const bodyFs = await m3WakeAndCapture(ext);
            await acceptCapture({
                presentation: {
                    ...base, foreground: "71",
                    border: { visible: true, reason: "", subject: "71", outsets: [0, 0, 0, 0], width: 2, radius: 6, witness: m3ReportWitness(bodyFs) },
                },
            });
            await flushMicrotasks();
            assert.equal(border.visible, true);
            // Restacked re-pins the retained border through the renderer.
            display.fire("restacked");
            assert.equal(border.visible, true);
            await m3WakeAndCapture(ext);
            await acceptCapture();
            await flushMicrotasks();
            assert.equal(border.visible, false);
            // Structural focus change hides synchronously; the fresh
            // covering capture re-arms with a fresh witness.
            const focusBody = (): Promise<Record<string, unknown>> => m3WakeAndCapture(ext);
            const wakeBorder = async (): Promise<{ win: string; obs: string; frame: [number, number, number, number]; foreground: string }> => {
                const w = m3ReportWitness(await focusBody());
                await acceptCapture({
                    presentation: {
                        ...base, foreground: "71",
                        border: { visible: true, reason: "", subject: "71", outsets: [0, 0, 0, 0], width: 2, radius: 6, witness: w },
                    },
                });
                await flushMicrotasks();
                return w;
            };
            display.fire("notify::focus-window");
            assert.equal(border.visible, false);
            await wakeBorder();
            assert.equal(border.visible, true);
            // Minimize toggle is structural too.
            win.fire("notify::minimized", win as never);
            assert.equal(border.visible, false);
            await wakeBorder();
            assert.equal(border.visible, true);
            // Unmanaging fences the join: even a fresh witness cannot paint.
            win.fire("unmanaging", win as never);
            assert.equal(border.visible, false);
            // Unmanaging schedules no capture of its own; the
            // focus wake drives the covering capture whose fresh
            // witness still cannot paint the marked join.
            display.fire("notify::focus-window");
            await wakeBorder();
            assert.equal(border.visible, false);
            ext.disable();
            disabled = true;
            assert.equal(border.destroyed, true);
            assert.equal(win.destroyed, false);
        } finally {
            if (!disabled) {
                ext.disable();
            }
            delete scope.window_group;
            cleanGlobal(scope);
        }
    });

    it("M3 lifecycle: unreadable Overview fails the M3 paint gate closed", async () => {
        const { display, scope, ext, widgetsBefore } = m3Setup();
        let disabled = false;
        const restoreOverview = (): void => {
            Object.defineProperty(overview, "visible", {
                value: false, writable: true, configurable: true, enumerable: true,
            });
        };
        try {
            await bootParked(ext);
            const configCall = gjsFake.dbusCalls.find((c) => c.methodName === "GetCurrentState");
            assert.ok(configCall !== undefined && configCall.callback !== null, "display config call recorded");
            configCall.callback(null, {
                deep_unpack: (): unknown => [[], [[["HDMI-1", "ACME", "Mon", "ser"]]]],
            });
            const base = replyShell([]).presentation;
            const acceptBorder = async (): Promise<void> => {
                const body = await m3WakeAndCapture(ext);
                const witness = m3ReportWitness(body);
                await acceptCapture({
                    presentation: {
                        ...base, foreground: "71",
                        border: { visible: true, reason: "", subject: "71", outsets: [0, 0, 0, 0], width: 2, radius: 6, witness },
                    },
                });
                await flushMicrotasks();
            };
            await acceptBorder();
            const border = m3BorderWidget(widgetsBefore);
            assert.ok(border !== undefined, "border widget created");
            assert.equal(border.visible, true);

            // Throwing accessor: the M2 read stays fail-open (capture
            // still mints a witness), but the M3 port must prove
            // `visible === false` and therefore hide the border.
            Object.defineProperty(overview, "visible", {
                configurable: true,
                enumerable: true,
                get(): boolean {
                    throw new Error("fake overview unreadable");
                },
            });
            display.fire("notify::focus-window");
            await acceptBorder();
            assert.equal(border.visible, false);

            // Unknown (non-boolean) value fails closed the same way.
            Object.defineProperty(overview, "visible", {
                value: undefined, writable: true, configurable: true, enumerable: true,
            });
            display.fire("notify::focus-window");
            await acceptBorder();
            assert.equal(border.visible, false);

            // A readable false repaints on the next covering reply.
            restoreOverview();
            display.fire("notify::focus-window");
            await acceptBorder();
            assert.equal(border.visible, true);
            ext.disable();
            disabled = true;
            assert.equal(border.destroyed, true);
        } finally {
            restoreOverview();
            if (!disabled) {
                ext.disable();
            }
            delete scope.window_group;
            cleanGlobal(scope);
        }
    });

    it("M3 lifecycle: grab preview paints joined and hides at the terminal signal", async () => {
        const { win, display, scope, ext, widgetsBefore } = m3Setup();
        const grabEventLocal = (typeValue: number, button: number, keySymbol: number): Record<string, unknown> => ({
            type: (): number => typeValue,
            get_button: (): number => button,
            get_key_symbol: (): number => keySymbol,
            get_flags: (): number => 0,
        });
        try {
            await bootParked(ext);
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            win.fire("position-changed", win as never);
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            const started = pendingPlannerBody("DescribeWorld");
            const sReport = started.report as {
                gestureIngress?: { id?: string; win?: string };
                native?: Array<{ out: string; current: string }>;
            };
            const native0 = sReport.native?.[0];
            assert.ok(native0 !== undefined, "native lane present");
            const grabId = typeof sReport.gestureIngress?.id === "string" ? sReport.gestureIngress.id : "1";
            await acceptCapture({
                dragPreview: {
                    id: grabId, rev: "1", domainOut: native0.out, domainWs: native0.current,
                    sourceOut: native0.out, sourceWs: native0.current,
                    rect: [300, 300, 200, 200], hover: null, win: "71",
                },
            });
            await flushMicrotasks();
            const preview = m3PreviewWidget(widgetsBefore);
            assert.ok(preview !== undefined, "preview widget created");
            assert.equal("style" in preview.params, false);
            assert.equal(preview.visible, true);
            assert.equal(preview.positionX, 300);
            assert.equal(preview.positionY, 300);
            assert.equal(preview.widthValue, 200);
            assert.equal(preview.heightValue, 200);
            // Terminal grab signal hides the preview before any capture settles.
            gjsFake.currentEvent = grabEventLocal(7, 1, 0);
            display.fire("grab-op-end", display as never, win as never, 1 as never);
            gjsFake.currentEvent = null;
            assert.equal(preview.visible, false);
            await m3WakeAndCapture(ext);
            await acceptCapture();
            await flushMicrotasks();
            assert.equal(preview.visible, false);
        } finally {
            ext.disable();
            delete scope.window_group;
            cleanGlobal(scope);
        }
    });

    it("M3 lifecycle: grab-op-end without a window arg still terminates the grab fail-closed", async () => {
        const { win, display, scope, ext, widgetsBefore } = m3Setup();
        const grabEventLocal = (typeValue: number, button: number, keySymbol: number): Record<string, unknown> => ({
            type: (): number => typeValue,
            get_button: (): number => button,
            get_key_symbol: (): number => keySymbol,
            get_flags: (): number => 0,
        });
        const wakePreview = async (): Promise<{ id: string; out: string; ws: string }> => {
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            const started = pendingPlannerBody("DescribeWorld");
            const sReport = started.report as {
                gestureIngress?: { id?: string };
                native?: Array<{ out: string; current: string }>;
            };
            const native0 = sReport.native?.[0];
            assert.ok(native0 !== undefined, "native lane present");
            const grabId = typeof sReport.gestureIngress?.id === "string" ? sReport.gestureIngress.id : "1";
            await acceptCapture({
                dragPreview: {
                    id: grabId, rev: "1", domainOut: native0.out, domainWs: native0.current,
                    sourceOut: native0.out, sourceWs: native0.current,
                    rect: [300, 300, 200, 200], hover: null, win: "71",
                },
            });
            await flushMicrotasks();
            return { id: grabId, out: native0.out, ws: native0.current };
        };
        try {
            await bootParked(ext);
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            win.fire("position-changed", win as never);
            await wakePreview();
            const preview = m3PreviewWidget(widgetsBefore);
            assert.ok(preview !== undefined, "preview widget created");
            assert.equal(preview.visible, true);
            // Terminal signal with no window arg while the grab is
            // active: fail-closed cancel, barrier cleared, preview
            // hidden synchronously - never left armed.
            gjsFake.currentEvent = grabEventLocal(7, 1, 0);
            display.fire("grab-op-end", display as never);
            gjsFake.currentEvent = null;
            assert.equal(preview.visible, false);
            // Settle the cancelled-terminal capture and any followup
            // captures it queued, so the next wake is the fresh grab.
            for (let round = 0; round < 4; round += 1) {
                await flushMicrotasks();
                __flushGlue();
                await flushMicrotasks();
                if (!gjsFake.plannerCalls.some((call) => call.method === "DescribeWorld" && !call.completed)) {
                    break;
                }
                await acceptCapture();
            }
            assert.equal(preview.visible, false);
            // The barrier cleared: a fresh grab begins and paints.
            display.fire("grab-op-begin", display as never, win as never, 1 as never);
            win.fire("position-changed", win as never);
            await wakePreview();
            assert.equal(preview.visible, true);
        } finally {
            ext.disable();
            delete scope.window_group;
            cleanGlobal(scope);
        }
    });

    it("M3 lifecycle: pager surface declares capability, projects rows, clears on session loss", async () => {
        const { display, scope, ext } = m3Setup();
        void display;
        try {
            __setPagerSurfacePresent(true);
            __appearPlanner(":1.42");
            ext.enable();
            await flushMicrotasks();
            const hs = pendingPlannerBody("DiscoverWorld");
            const caps = hs.capabilities as { nonOverlayPager?: boolean };
            assert.equal(caps.nonOverlayPager, true);
            await acceptPlannerBind();
            const pagerRows: WorldReply["presentation"]["pager"] = [{
                out: "o0",
                workspaces: [{
                    id: "ws-a", ordinal: 0, label: "1", current: true, occupied: true,
                    containsFocused: true, trailing: false,
                    windows: [{ win: "71", frame: [10, 20, 200, 150] }],
                }],
            }];
            // Wire format omits trailing when false (parser rejects
            // an explicit false); drop it before the fake reply.
            delete (pagerRows[0]?.workspaces[0] as unknown as Record<string, unknown>)["trailing"];
            await acceptCapture({
                workspaces: replyShell([]).workspaces,
                outputs: replyShell([]).outputs,
                windows: [{
                    win: "71", out: "o0", ws: "ws-a", alloc: null, frame: [10, 20, 200, 150],
                    frame_auth: "untouched", frame_hold: "", member_auth: "untouched", member_hold: "",
                    frame_op: "", floating: false, float_origin: "", cmdSeq: null,
                    visibility: null, visibility_auth: "untouched", visibility_hold: "", state: [],
                }],
                presentation: {
                    ...replyShell([]).presentation,
                    foreground: "71",
                    pager: pagerRows,
                },
            });
            await flushMicrotasks();
            assert.equal(gjsFake.pagerButtonsCreated, 1);
            assert.equal(gjsFake.pagerPanelAdds.length, 1);
            const entry = panel.statusArea["omnitiler-pager"] as { menu: { items: Array<{ label?: { text: string }; text?: string }> } } | undefined;
            assert.ok(entry !== undefined, "pager panel entry present");
            assert.ok(entry.menu.items.length > 0, "pager menu projected");
            __vanishPlanner();
            await flushMicrotasks();
            __flushGlue();
            await flushMicrotasks();
            // Session loss clears projected rows; the settings entry
            // legitimately remains.
            const labels = entry.menu.items.map((i) => i.label?.text ?? i.text ?? "");
            assert.ok(!labels.includes("o0"), `pager header cleared: ${JSON.stringify(labels)}`);
            assert.ok(!labels.includes("1"), `pager workspace cleared: ${JSON.stringify(labels)}`);
            assert.ok(labels.some((l) => l.includes("Settings")), `settings entry remains: ${JSON.stringify(labels)}`);
        } finally {
            ext.disable();
            __setPagerSurfacePresent(false);
            delete scope.window_group;
            cleanGlobal(scope);
        }
    });
});
