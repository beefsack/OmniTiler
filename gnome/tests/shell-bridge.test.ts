// Shell-bridge offline tests: observe/apply/compat/log against honest
// fake Meta shapes, plus enable/disable sequencing through the Node
// GJS shims (tests/gjs). No live Shell, no broker. The fakes mirror
// the gnome/src/gjs.d.ts structural surface (canonical decimal
// stable-sequence identity, boxed-rect returns, workspace roster
// membership).

import { describe, it } from "node:test";
import assert from "node:assert/strict";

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
import OmnitilerExtension, { gnomeCapabilities, gnomeIdentity, nextEmittedTracking, parseDisplayConfigMonitors, primaryOutputId } from "../src/extension";
import { parseWorldReply, type WorldReply } from "../../ts/world-client/src/index";
import { gjsFake } from "./gjs/state";
import { __appearPlanner, __completeNextPlannerCall } from "./gjs/Gio";
import { __resetMain, layoutManager } from "./gjs/main";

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
    is_on_all_workspaces(): boolean { return false; }
    is_always_on_all_workspaces(): boolean { return false; }
    is_above(): boolean { return this._above; }
    get_layer(): import("gi://Meta").StackLayer { return 2 as import("gi://Meta").StackLayer; }
    get_pid(): number { return 0; }
    get_compositor_private(): import("gi://Meta").WindowActorLike | null {
        if (this.destroyed) {
            return null;
        }
        const self = this;
        return { is_destroyed: (): boolean => self.destroyed } as import("gi://Meta").WindowActorLike;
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
}

class FakeWorkspace implements WorkspaceLike {
    idx: number;
    manager: FakeManager | null = null;
    windows: WindowLike[] = [];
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
    get_workspaces(): WorkspaceLike[] { return this.workspaces; }
    get_active_workspace(): WorkspaceLike | null { return this.workspaces[0] ?? null; }
    get_active_workspace_index(): number { return 0; }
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
    get_monitor_in_fullscreen(_m: number): boolean { return false; }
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
        readLiveFullscreen: (win: WindowLike): boolean | null => win.is_fullscreen(),
        readLiveMaximized: (win: WindowLike): boolean | null => readMaximized(win),
        readLiveSticky: (win: WindowLike): boolean | null => win.is_always_on_all_workspaces(),
        resolveWindow: (winId: string): WindowLike | null => opts.windows.get(winId) ?? null,
        focusedWinId: (): string | null => opts.focused,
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

function observedFact(win: string, rect: { x: number; y: number; w: number; h: number }): import("../src/observe").ObservedWindowFact {
    return {
        win, out: "o0", rect, nativeWs: "w0",
        minimized: false, hidden: false, fullScreen: false, maximized: false, maximizeFlags: 0,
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
            connect: (): number => 1,
            disconnect: (): void => undefined,
        };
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

    async function acceptPlannerBind(): Promise<void> {
        await flushMicrotasks();
        const hs = pendingPlannerBody("DiscoverWorld");
        assert.equal(hs.type, "handshake");
        assert.equal(__completeNextPlannerCall(JSON.stringify({
            type: "handshake-reply", v: 4, adapter: hs.adapter, req: hs.req, gen: "gen-1", ready: false, kind: "",
        }), "DiscoverWorld"), true);
        await flushMicrotasks();
        const settings = pendingPlannerBody("DiscoverWorld");
        assert.equal(settings.type, "settings");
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
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DiscoverWorld").length, 2);
        } finally {
            ext.disable();
            cleanGlobal(scope);
        }
    });

    it("delivers a member no-call once immediately and stands down when the transfer reappears", async () => {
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
                op: "op-held", disposition: { kind: "refused-before-call" }, pre: null,
                post: { kind: "native", out: "o0", ws: "w0" },
            }]);
            await acceptCapture(transferReply);
            assert.equal(gjsFake.plannerCalls.filter((call) => call.method === "DescribeWorld").length, 2);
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
});
