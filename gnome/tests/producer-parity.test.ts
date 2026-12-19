// Producer-parity pin (review B1/N1/N5/N8): native observation must
// drive the real shared v4 producer through `captureObservation` ->
// `buildReport` for every MetaWindowType, an unproved monitor, and
// sanitised-connector collisions. Hand-built conformance reports do
// not cover the observe path. No live Shell, no broker.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import Meta from "gi://Meta";
import type { DisplayLike, FrameType, Rectangle, StackLayer, WindowActorLike, WindowType, WindowLike, WorkspaceLike, WorkspaceManagerLike } from "gi://Meta";
import { captureObservation, outputIdForConnector, windowTypeFor, WorkspaceLifetimeIds, type DisplayConfigState, type ShellHost } from "../src/observe";
import { readWindowHints } from "../src/compat";
import { buildReport } from "../src/extension";

const EMPTY_RETAINED = { frames: [], members: [], views: [], states: [], focus: [] };

class FakeWindow implements WindowLike {
    stableSequence: number;
    windowType: number;
    monitor = 0;
    workspace: WorkspaceLike | null;
    frameType: number | null = null;
    minSize: [number, number] | null = null;
    maxSize: [number, number] | null = null;
    minSizeThrows = false;
    destroyed = false;
    // Frame conversion model: client_rect_to_frame_rect adds the
    // frame extents per axis (Mutter constraints.c semantics).
    framePadW = 0;
    framePadH = 0;
    converterAbsent = false;

    constructor(seq: number, windowType: number, workspace: WorkspaceLike | null) {
        this.stableSequence = seq;
        this.windowType = windowType;
        this.workspace = workspace;
    }

    get_stable_sequence(): number { return this.stableSequence; }
    get_frame_rect(): Rectangle { return { x: 0, y: 0, width: 800, height: 600 }; }
    move_resize_frame(_u: boolean, _x: number, _y: number, _w: number, _h: number): void { /* fake */ }
    get_window_type(): WindowType { return this.windowType as WindowType; }
    get_frame_type(): FrameType { return (this.frameType ?? 0) as FrameType; }
    is_hidden(): boolean { return false; }
    allows_resize(): boolean { return true; }
    get_title(): string { return "fake"; }
    get_wm_class(): string | null { return "FakeApp"; }
    get_sandboxed_app_id(): string | null { return "FakeApp"; }
    get_workspace(): WorkspaceLike | null { return this.workspace; }
    get_monitor(): number { return this.monitor; }
    is_fullscreen(): boolean { return false; }
    get_maximize_flags(): number { return 0; }
    get_maximized(): number { return 0; }
    is_maximized(): boolean { return false; }
    get maximized_horizontally(): boolean { return false; }
    set maximized_horizontally(_v: boolean) { /* fake */ }
    get maximized_vertically(): boolean { return false; }
    set maximized_vertically(_v: boolean) { /* fake */ }
    minimized = false;
    above = false;
    skip_taskbar?: boolean;
    get_transient_for(): WindowLike | null { return null; }
    is_on_all_workspaces(): boolean { return false; }
    is_always_on_all_workspaces(): boolean { return false; }
    is_above(): boolean { return false; }
    is_below(): boolean { return false; }
    get_layer(): StackLayer { return 2 as StackLayer; }
    get_pid(): number { return 0; }
    get_compositor_private(): WindowActorLike | null {
        if (this.destroyed) {
            return null;
        }
        const self = this;
        return { is_destroyed: (): boolean => self.destroyed };
    }
    maximize(_f?: number): void { /* fake */ }
    unmaximize(_f?: number): void { /* fake */ }
    set_unmaximize_flags(_f: number): void { /* fake */ }
    make_fullscreen(): void { /* fake */ }
    unmake_fullscreen(): void { /* fake */ }
    stick(): void { /* fake */ }
    unstick(): void { /* fake */ }
    activate(_t: number): void { /* fake */ }
    get_min_size(): unknown {
        if (this.minSizeThrows) {
            throw new Error("no min size");
        }
        if (this.minSize === null) {
            return [false, 0, 0];
        }
        return [true, this.minSize[0], this.minSize[1]];
    }
    get_max_size(): unknown {
        if (this.maxSize === null) {
            return [false, 0, 0];
        }
        return [true, this.maxSize[0], this.maxSize[1]];
    }
    client_rect_to_frame_rect(client: Rectangle): Rectangle {
        if (this.converterAbsent) {
            throw new Error("no converter");
        }
        return {
            x: client.x,
            y: client.y,
            width: client.width === 2147483647 ? client.width : client.width + this.framePadW,
            height: client.height === 2147483647 ? client.height : client.height + this.framePadH,
        };
    }
    connect(_s: string, _cb: (...a: never[]) => void): number { return 1; }
    disconnect(_id: number): void { /* fake */ }
}

// Absence modelled by deleting the own property so the prototype
// method is genuinely unreachable (typeof probe sees absence).
class LegacyFakeWindow extends FakeWindow {
    dropModernGetter(): void {
        const holder = this as unknown as Record<string, unknown>;
        holder["get_window_type"] = undefined;
        Object.defineProperty(this, "get_window_type", { value: undefined, configurable: true });
    }
    dropFrameGetter(): void {
        Object.defineProperty(this, "get_frame_type", { value: undefined, configurable: true });
    }
}

// GJS boxed-helper shapes: get_frame_rect() already reads a returned
// Rectangle while get_min_size reports [ok, w, h] through out-params.
class FakeWorkspace implements WorkspaceLike {
    constructor(readonly idx: number) { /* fake */ }
    index(): number { return this.idx; }
    get_work_area_for_monitor(_m: number): Rectangle { return { x: 0, y: 0, width: 1920, height: 1040 }; }
    get_work_area_all_monitors(): Rectangle { return { x: 0, y: 0, width: 1920, height: 1040 }; }
    list_windows(): WindowLike[] { return []; }
    connect(_s: string, _cb: (...a: never[]) => void): number { return 1; }
    disconnect(_id: number): void { /* fake */ }
}

class FakeManager implements WorkspaceManagerLike {
    readonly workspace = new FakeWorkspace(0);
    get_n_workspaces(): number { return 1; }
    get_workspace_by_index(i: number): WorkspaceLike | null { return i === 0 ? this.workspace : null; }
    get_workspaces(): WorkspaceLike[] { return [this.workspace]; }
    get_active_workspace(): WorkspaceLike | null { return this.workspace; }
    get_active_workspace_index(): number { return 0; }
    connect(_s: string, _cb: (...a: never[]) => void): number { return 1; }
    disconnect(_id: number): void { /* fake */ }
}

class FakeDisplay implements DisplayLike {
    constructor(
        readonly manager: FakeManager,
        readonly windows: WindowLike[],
        readonly monitors: number,
        readonly focus: WindowLike | null,
    ) { /* fake */ }
    get_workspace_manager(): WorkspaceManagerLike { return this.manager; }
    list_all_windows(): WindowLike[] { return this.windows; }
    get_tab_list(_f: number, _w: WorkspaceLike | null): WindowLike[] { return this.windows; }
    get_focus_window(): WindowLike | null { return this.focus; }
    get_n_monitors(): number { return this.monitors; }
    get_monitor_geometry(m: number): Rectangle { return { x: m * 1920, y: 0, width: 1920, height: 1080 }; }
    get_monitor_scale(_m: number): number { return 1; }
    get_primary_monitor(): number { return 0; }
    get_current_monitor(): number { return 0; }
    get_current_time(): number { return 42; }
    get_monitor_in_fullscreen(_m: number): boolean { return false; }
    connect(_s: string, _cb: (...a: never[]) => void): number { return 1; }
    disconnect(_id: number): void { /* fake */ }
}

function makeHost(display: FakeDisplay): ShellHost {
    const ids = new WorkspaceLifetimeIds();
    return {
        display,
        layoutMonitors: Array.from({ length: display.monitors }, () => ({})),
        getOverviewVisible: (): boolean => false,
        monitorForConnector: (): number => -1,
        currentWorkspaces: (): ReadonlyArray<WorkspaceLike> => [display.manager.workspace],
        workspaceIdOf: (ws: WorkspaceLike): string => ids.idFor(ws),
    };
}

function readyConfig(connectors: Array<string | null>): DisplayConfigState {
    return {
        kind: "ready",
        rows: connectors.map((connector, i) => ({
            out: outputIdForConnector(connector, i),
            connector,
            manufacturer: null,
            model: null,
            serial: null,
            full: null,
            work: null,
            scale: null,
            monitorIndex: i,
        })),
    };
}

function windowsOf(json: string | null): Array<Record<string, unknown>> {
    assert.notEqual(json, null, "producer must not refuse the whole report");
    const parsed: unknown = JSON.parse(json as string);
    assert.ok(parsed !== null && typeof parsed === "object" && "windows" in parsed);
    const windows = (parsed as Record<"windows", unknown>).windows;
    assert.ok(Array.isArray(windows), "report carries a windows array");
    return windows as Array<Record<string, unknown>>;
}

describe("producer parity: every MetaWindowType encodes", () => {
    it("maps each Meta 51 WindowType to a producer-legal row", () => {
        const manager = new FakeManager();
        // normal0 desktop1 dock2 dialog3 modal4 toolbar5 menu6 utility7
        // splashscreen8 dropdown9 popup10 tooltip11 notification12
        // combo13 dnd14 override_other15, plus unknown 99.
        const types = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 99];
        const wins = types.map((t, i) => new FakeWindow(100 + i, t, manager.workspace));
        const display = new FakeDisplay(manager, wins, 1, wins[0] ?? null);
        const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1"]));
        assert.ok(snap !== null);
        // TOOLTIP/NOTIFICATION (111/112) hold via wantsInput null (no
        // focusability evidence), as do COMBO/DND/OVERRIDE_OTHER
        // (113-115) and the unrecognized 99 (116); eleven encode.
        assert.equal(snap.windows.length, 11);
        assert.equal(snap.complete, false);
        const byWin = new Map(snap.windows.map((w) => [w.win, w]));
        assert.equal(byWin.get("103")?.modal, false);
        assert.equal(byWin.get("104")?.modal, true);
        assert.equal(byWin.get("104")?.windowType, "dialog");
        // Toolbar is a utility-class surface (KWin parity), never "toolbar".
        assert.equal(byWin.get("105")?.windowType, "utility");
        assert.equal(byWin.get("107")?.windowType, "utility");
        assert.equal(byWin.get("108")?.windowType, "splash");
        // Exact wire kinds (KWin/core parity) for the nonfocus family.
        assert.equal(byWin.get("101")?.windowType, "desktop");
        assert.equal(byWin.get("101")?.wantsInput, false);
        assert.equal(byWin.get("102")?.windowType, "dock");
        assert.equal(byWin.get("102")?.wantsInput, false);
        for (const id of ["106", "109", "110"]) {
            assert.equal(byWin.get(id)?.windowType, "menu", id);
            assert.equal(byWin.get(id)?.wantsInput, false, id);
        }
        for (const id of ["111", "112", "113", "114", "115", "116"]) {
            assert.equal(byWin.get(id), undefined, id);
        }

        const json = buildReport(snap, [], { ...EMPTY_RETAINED }, 0);
        const rows = windowsOf(json);
        assert.equal(rows.length, 11);
        const legal: Record<string, true> = {
            normal: true, dialog: true, sheet: true, utility: true,
            desktop: true, dock: true, menu: true, tooltip: true,
            notification: true, splash: true, other: true,
        };
        for (const row of rows) {
            assert.equal(legal[row.type as string], true, `illegal wire type ${String(row.type)}`);
            assert.ok(typeof row.out === "string" && row.out.length > 0);
        }
    });

    it("maps legacy FrameType when get_window_type is absent", () => {
        const manager = new FakeManager();
        // normal0 dialog1 modal_dialog2 utility3 menu4 border5 attached6
        const frameTypes = [0, 1, 2, 3, 4, 5, 6];
        const wins = frameTypes.map((t, i) => {
            const w = new LegacyFakeWindow(200 + i, 0, manager.workspace);
            w.dropModernGetter();
            w.frameType = t;
            return w;
        });
        const display = new FakeDisplay(manager, wins, 1, wins[0] ?? null);
        const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1"]));
        assert.ok(snap !== null);
        // BORDER (205) holds via wantsInput null; the other six encode.
        assert.equal(snap.windows.length, frameTypes.length - 1);
        assert.equal(snap.complete, false);
        const byWin = new Map(snap.windows.map((w) => [w.win, w]));
        assert.equal(byWin.get("202")?.modal, true);
        assert.equal(byWin.get("202")?.windowType, "dialog");
        assert.equal(byWin.get("206")?.windowType, "other");
        assert.equal(byWin.get("206")?.wantsInput, true);
        assert.equal(byWin.get("204")?.wantsInput, false);
        assert.equal(byWin.get("205"), undefined);
        const json = buildReport(snap, [], { ...EMPTY_RETAINED }, 0);
        assert.equal(windowsOf(json).length, frameTypes.length - 1);
    });

    it("agrees windowTypeFor with the GIR table directly", () => {
        const manager = new FakeManager();
        const probe = (t: number): { type: string; wantsInput: boolean | null } => windowTypeFor(new FakeWindow(1, t, manager.workspace));
        const WT = Meta.WindowType;
        assert.deepEqual(probe(WT.NORMAL), { type: "normal", wantsInput: true, modal: false });
        assert.deepEqual(probe(WT.DIALOG), { type: "dialog", wantsInput: true, modal: false });
        assert.deepEqual(probe(WT.MODAL_DIALOG), { type: "dialog", wantsInput: true, modal: true });
        assert.deepEqual(probe(WT.TOOLBAR), { type: "utility", wantsInput: true, modal: false });
        assert.deepEqual(probe(WT.UTILITY), { type: "utility", wantsInput: true, modal: false });
        assert.deepEqual(probe(WT.SPLASHSCREEN), { type: "splash", wantsInput: true, modal: false });
        assert.deepEqual(probe(WT.DESKTOP), { type: "desktop", wantsInput: false, modal: false });
        assert.deepEqual(probe(WT.DOCK), { type: "dock", wantsInput: false, modal: false });
        assert.deepEqual(probe(WT.MENU), { type: "menu", wantsInput: false, modal: false });
        assert.deepEqual(probe(WT.DROPDOWN_MENU), { type: "menu", wantsInput: false, modal: false });
        assert.deepEqual(probe(WT.POPUP_MENU), { type: "menu", wantsInput: false, modal: false });
        assert.deepEqual(probe(WT.TOOLTIP), { type: "tooltip", wantsInput: null, modal: false });
        assert.deepEqual(probe(WT.NOTIFICATION), { type: "notification", wantsInput: null, modal: false });
        assert.deepEqual(probe(WT.OVERRIDE_OTHER), { type: "other", wantsInput: null, modal: false });
        assert.deepEqual(probe(99), { type: "other", wantsInput: null, modal: false });
        // Legacy branch: absent modern getter, frame type decides.
        const legacy = (ft: number): { type: string; wantsInput: boolean | null } => {
            const w = new LegacyFakeWindow(1, 0, manager.workspace);
            w.dropModernGetter();
            w.frameType = ft;
            return windowTypeFor(w);
        };
        const FT = Meta.FrameType;
        assert.deepEqual(legacy(FT.NORMAL), { type: "normal", wantsInput: true, modal: false });
        assert.deepEqual(legacy(FT.MODAL_DIALOG), { type: "dialog", wantsInput: true, modal: true });
        assert.deepEqual(legacy(FT.UTILITY), { type: "utility", wantsInput: true, modal: false });
        assert.deepEqual(legacy(FT.MENU), { type: "menu", wantsInput: false, modal: false });
        assert.deepEqual(legacy(FT.ATTACHED), { type: "other", wantsInput: true, modal: false });
        assert.deepEqual(legacy(FT.BORDER), { type: "other", wantsInput: null, modal: false });
        // A proved modern classification is never overridden by frame type.
        const modern = new FakeWindow(1, WT.NORMAL, manager.workspace);
        modern.frameType = FT.MODAL_DIALOG;
        assert.equal(windowTypeFor(modern).modal, false);
        // Both getters absent holds via wantsInput null.
        const bare = new LegacyFakeWindow(1, 0, manager.workspace);
        bare.dropModernGetter();
        bare.dropFrameGetter();
        assert.deepEqual(windowTypeFor(bare), { type: "other", wantsInput: null, modal: false });
    });
});

describe("producer parity: monitor holds", () => {
    it("holds only the -1 monitor row and still encodes the rest", () => {
        const manager = new FakeManager();
        const good = new FakeWindow(301, 0, manager.workspace);
        const lost = new FakeWindow(302, 0, manager.workspace);
        lost.monitor = -1;
        const display = new FakeDisplay(manager, [good, lost], 1, good);
        const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1"]));
        assert.ok(snap !== null);
        assert.equal(snap.complete, false);
        assert.deepEqual(snap.windows.map((w) => w.win), ["301"]);
        const rows = windowsOf(buildReport(snap, [], { ...EMPTY_RETAINED }, 0));
        assert.equal(rows.length, 1);
        assert.equal(rows[0]?.win, "301");
        assert.equal(rows[0]?.out, "o-DP-1");
    });

    it("holds a row whose monitor index has no output row", () => {
        const manager = new FakeManager();
        const good = new FakeWindow(311, 0, manager.workspace);
        const stray = new FakeWindow(312, 0, manager.workspace);
        stray.monitor = 7;
        const display = new FakeDisplay(manager, [good, stray], 1, good);
        const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1"]));
        assert.ok(snap !== null);
        assert.deepEqual(snap.windows.map((w) => w.win), ["311"]);
        assert.equal(snap.complete, false);
        assert.equal(windowsOf(buildReport(snap, [], { ...EMPTY_RETAINED }, 0)).length, 1);
    });
});

describe("producer parity: connector collision", () => {
    it("keeps ordinary connector tokens unchanged", () => {
        // Generated IDs for unique connectors are stable host identity:
        // no index suffix, no churn on monitor reorder.
        assert.equal(outputIdForConnector("DP-1", 0), "o-DP-1");
        assert.equal(outputIdForConnector("DP-1", 2), "o-DP-1");
        assert.equal(outputIdForConnector(null, 3), "o3");
    });

    it("holds both colliding rows and keeps the unaffected monitor", () => {
        const manager = new FakeManager();
        const a = new FakeWindow(401, 0, manager.workspace);
        a.monitor = 0;
        const b = new FakeWindow(402, 0, manager.workspace);
        b.monitor = 1;
        const c = new FakeWindow(403, 0, manager.workspace);
        c.monitor = 2;
        const display = new FakeDisplay(manager, [a, b, c], 3, c);
        const snap = captureObservation(makeHost(display), [], readyConfig(["DP 1", "DP-1", "HDMI-1"]));
        assert.ok(snap !== null);
        assert.equal(snap.complete, false);
        // Neither colliding monitor keeps the shared token.
        assert.deepEqual(snap.outputs.map((r) => r.monitorIndex), [2]);
        assert.equal(snap.outputs[0]?.out, "o-HDMI-1");
        assert.deepEqual(snap.windows.map((w) => w.win), ["403"]);
        assert.equal(snap.windows[0]?.out, "o-HDMI-1");
        const rows = windowsOf(buildReport(snap, [], { ...EMPTY_RETAINED }, 0));
        assert.equal(rows.length, 1);
        assert.equal(rows[0]?.win, "403");
        assert.equal(rows[0]?.out, "o-HDMI-1");
    });
});

describe("size hints via compat probe (N1)", () => {
    it("converts client bounds to frame bounds per axis", () => {
        const manager = new FakeManager();
        const w = new FakeWindow(501, 0, manager.workspace);
        w.minSize = [640, 480];
        w.maxSize = [1920, 1080];
        w.framePadW = 8;
        w.framePadH = 28;
        assert.deepEqual(readWindowHints(w), { minW: 648, minH: 508, maxW: 1928, maxH: 1108 });
    });

    it("holds bounds when conversion is unavailable or unbounded", () => {
        const manager = new FakeManager();
        const w = new FakeWindow(506, 0, manager.workspace);
        w.minSize = [2147483647, 100];
        w.maxSize = [1920, 1080];
        w.converterAbsent = true;
        assert.deepEqual(readWindowHints(w), { minW: null, minH: null, maxW: null, maxH: null });
        const unbounded = new FakeWindow(507, 0, manager.workspace);
        unbounded.maxSize = [2147483647, 50];
        unbounded.framePadW = 8;
        unbounded.framePadH = 28;
        assert.deepEqual(readWindowHints(unbounded), { minW: null, minH: null, maxW: null, maxH: 78 });
    });

    it("treats false, absent and throwing probes as null hints", () => {
        const manager = new FakeManager();
        const unset = new FakeWindow(502, 0, manager.workspace);
        assert.deepEqual(readWindowHints(unset), { minW: null, minH: null, maxW: null, maxH: null });
        const throwing = new FakeWindow(503, 0, manager.workspace);
        throwing.minSizeThrows = true;
        assert.deepEqual(readWindowHints(throwing), { minW: null, minH: null, maxW: null, maxH: null });
        const bare = new FakeWindow(504, 0, manager.workspace);
        const bareHolder = bare as unknown as Record<string, unknown>;
        bareHolder["get_min_size"] = undefined;
        bareHolder["get_max_size"] = undefined;
        assert.deepEqual(readWindowHints(bare), { minW: null, minH: null, maxW: null, maxH: null });
        // Malformed shapes (non-array, negative, non-integer) fall null.
        const malformed = new FakeWindow(505, 0, manager.workspace);
        (malformed as unknown as Record<string, unknown>)["get_min_size"] = (): unknown => [true, -1, 10];
        (malformed as unknown as Record<string, unknown>)["get_max_size"] = (): unknown => 42;
        assert.deepEqual(readWindowHints(malformed), { minW: null, minH: null, maxW: null, maxH: null });
    });

    it("rides converted hints into the encoded report", () => {
        const manager = new FakeManager();
        const w = new FakeWindow(511, 0, manager.workspace);
        w.minSize = [100, 50];
        w.maxSize = [400, 300];
        w.framePadW = 4;
        w.framePadH = 10;
        const display = new FakeDisplay(manager, [w], 1, w);
        const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1"]));
        assert.ok(snap !== null);
        const rows = windowsOf(buildReport(snap, [], { ...EMPTY_RETAINED }, 0));
        assert.deepEqual(rows[0]?.hints, { minW: 104, minH: 60, maxW: 404, maxH: 310 });
    });
});
