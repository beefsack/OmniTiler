// Producer-parity pin (review B1/N1/N5/N8): native observation must
// drive the real shared v4 producer through `captureObservation` ->
// `buildReport` for every MetaWindowType, an unproved monitor, and
// sanitised-connector collisions. Hand-built conformance reports do
// not cover the observe path. No live Shell, no broker.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import Meta from "gi://Meta";
import type { DisplayLike, FrameType, Rectangle, StackLayer, WindowActorLike, WindowType, WindowLike, WorkspaceLike, WorkspaceManagerLike } from "gi://Meta";
import { captureObservation, nativeStickyOf, outputIdForConnector, windowTypeFor, WorkspaceLifetimeIds, type DisplayConfigState, type ObserveSnapshot, type ShellHost } from "../src/observe";
import { applyWorldReply, type ApplyHost } from "../src/apply";
import { compatAppendWorkspace, compatRemoveWorkspace, listWorkspaces, readWindowHints } from "../src/compat";
import { buildReport } from "../src/report";
import type { WorldReply } from "../../ts/world-client/src/index";

const EMPTY_RETAINED = { frames: [], members: [], views: [], states: [], creations: [], focus: [] };

// Positive closed-owner set for the fake host hook, mirroring
// production state.unmanagedWindows: populated at the start of
// the modelled "unmanaging" dispatch, before roster removal.
const closedFakeWindows = new WeakSet<object>();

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
    alwaysOnAll = false;
    onAllWorkspaces = false;
    hiddenRaw: unknown = false;
    hiddenThrows = false;
    showingRaw: unknown = false;
    showingThrows = false;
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
    windowTypeThrows = false;
    get_window_type(): WindowType {
        if (this.windowTypeThrows) {
            throw new Error("no window type read");
        }
        return this.windowType as WindowType;
    }
    get_frame_type(): FrameType { return (this.frameType ?? 0) as FrameType; }
    is_hidden(): boolean {
        if (this.hiddenThrows) {
            throw new Error("no hidden read");
        }
        return this.hiddenRaw as boolean;
    }
    showing_on_its_workspace(): boolean {
        if (this.showingThrows) {
            throw new Error("no showing read");
        }
        return this.showingRaw as boolean;
    }
    allows_resize(): boolean { return true; }
    get_title(): string { return "fake"; }
    get_wm_class(): string | null { return "FakeApp"; }
    get_sandboxed_app_id(): string | null { return "FakeApp"; }
    get_workspace(): WorkspaceLike | null { return this.workspace; }
    get_monitor(): number { return this.monitor; }
    fullscreen = false;
    fullscreenThrows = false;
    is_fullscreen(): boolean {
        if (this.fullscreenThrows) {
            throw new Error("no fullscreen read");
        }
        return this.fullscreen;
    }
    maximizeFlags = 0;
    maximizeFlagsReads = 0;
    get_maximize_flags(): number { this.maximizeFlagsReads += 1; return this.maximizeFlags; }
    get_maximized(): number { return 0; }
    is_maximized(): boolean { return false; }
    get maximized_horizontally(): boolean { return false; }
    set maximized_horizontally(_v: boolean) { /* fake */ }
    get maximized_vertically(): boolean { return false; }
    set maximized_vertically(_v: boolean) { /* fake */ }
    minimized = false;
    above = false;
    skip_taskbar?: boolean;
    transientForWin: WindowLike | null = null;
    get_transient_for(): WindowLike | null { return this.transientForWin; }
    is_on_all_workspaces(): boolean { return this.onAllWorkspaces; }
    is_always_on_all_workspaces(): boolean { return this.alwaysOnAll; }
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
    signalHandlers = new Map<string, Array<(...a: never[]) => void>>();
    connect(s: string, cb: (...a: never[]) => void): number {
        const handlers = this.signalHandlers.get(s) ?? [];
        handlers.push(cb);
        this.signalHandlers.set(s, handlers);
        return handlers.length;
    }
    disconnect(_id: number): void { /* fake */ }
    // Mutter unmanage sequence for this fixture: the "unmanaging"
    // signal fires first, then the window leaves the roster. Only
    // the closing window's own transient-for pointer is cleared
    // (51.2); a surviving child's pointer to it is retained (51.1).
    emitUnmanaging(): void {
        closedFakeWindows.add(this);
        for (const cb of this.signalHandlers.get("unmanaging") ?? []) {
            cb();
        }
        this.destroyed = true;
        this.transientForWin = null;
    }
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
    activatedAt: number | null = null;
    constructor(readonly idx: number) { /* fake */ }
    index(): number { return this.idx; }
    get_work_area_for_monitor(_m: number): Rectangle { return { x: 0, y: 0, width: 1920, height: 1040 }; }
    get_work_area_all_monitors(): Rectangle { return { x: 0, y: 0, width: 1920, height: 1040 }; }
    list_windows(): WindowLike[] { return []; }
    activate(time: number): void { this.activatedAt = time; }
    connect(_s: string, _cb: (...a: never[]) => void): number { return 1; }
    disconnect(_id: number): void { /* fake */ }
}

class FakeManager implements WorkspaceManagerLike {
    readonly workspace = new FakeWorkspace(0);
    get_n_workspaces(): number { return 1; }
    get_workspace_by_index(i: number): WorkspaceLike | null { return i === 0 ? this.workspace : null; }
    get_active_workspace(): WorkspaceLike | null { return this.workspace; }
    get_active_workspace_index(): number { return 0; }
    connect(_s: string, _cb: (...a: never[]) => void): number { return 1; }
    disconnect(_id: number): void { /* fake */ }
}

class MultiManager implements WorkspaceManagerLike {
    readonly workspaces = [new FakeWorkspace(0), new FakeWorkspace(1)];
    active = 1;
    get_n_workspaces(): number { return this.workspaces.length; }
    get_workspace_by_index(i: number): WorkspaceLike | null { return this.workspaces[i] ?? null; }
    get_active_workspace(): WorkspaceLike | null { return this.workspaces[this.active] ?? null; }
    get_active_workspace_index(): number { return this.active; }
    connect(_s: string, _cb: (...a: never[]) => void): number { return 1; }
    disconnect(_id: number): void { /* fake */ }
}

class FakeDisplay implements DisplayLike {
    primaryMonitor = 0;
    constructor(
        readonly manager: WorkspaceManagerLike,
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
    scaleByMonitor = new Map<number, number>();
    scaleThrowsMonitors = new Set<number>();
    get_monitor_scale(m: number): number {
        if (this.scaleThrowsMonitors.has(m)) {
            throw new Error("no monitor scale read");
        }
        return this.scaleByMonitor.get(m) ?? 1;
    }
    get_primary_monitor(): number { return this.primaryMonitor; }
    get_current_monitor(): number { return 0; }
    get_current_time(): number { return 42; }
    get_monitor_in_fullscreen(_m: number): boolean { return false; }
    connect(_s: string, _cb: (...a: never[]) => void): number { return 1; }
    disconnect(_id: number): void { /* fake */ }
}

function makeHost(display: FakeDisplay, primaryOnly = false, ownedMode = false): ShellHost {
    const ids = new WorkspaceLifetimeIds();
    return {
        display,
        layoutMonitors: Array.from({ length: display.monitors }, () => ({})),
        getOverviewVisible: (): boolean => false,
        monitorForConnector: (): number => -1,
        currentWorkspaces: (): ReadonlyArray<WorkspaceLike> | null => listWorkspaces(display.manager),
        workspaceIdOf: (ws: WorkspaceLike): string => ids.idFor(ws),
        isWindowClosed: (win: WindowLike): boolean => closedFakeWindows.has(win),
        workspacesOnlyOnPrimary: primaryOnly,
        ...(ownedMode ? { ownedMode: true } : {}),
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

// Test-only view flip: buildReport reads primaryOnly off the snapshot;
// the collision test reuses one capture for both selector modes.
function snapHackAllOutputs(snap: { primaryOnly: boolean }): void {
    Object.assign(snap, { primaryOnly: false });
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
        // TOOLTIP/NOTIFICATION (111/112) are readable non-candidates
        // (no proven native focusability discriminator), as are
        // COMBO/DND/OVERRIDE_OTHER (113-115) and the unrecognized
        // 99 (116): excluded before completeness, eleven encode.
        assert.equal(snap.windows.length, 11);
        assert.equal(snap.complete, true);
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

    it("reports fullscreen exitability from the readable native state", () => {
        const manager = new FakeManager();
        const win = new FakeWindow(300, 0, manager.workspace);
        win.fullscreen = true;
        const display = new FakeDisplay(manager, [win], 1, win);
        const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1"]));
        assert.ok(snap !== null);
        assert.equal(snap.windows.length, 1);
        assert.equal(snap.windows[0]?.fullScreen, true);
        // Mutter can unfullscreen every managed (non-override-redirect)
        // window, so a readable fullscreen row reports exitable true:
        // core's exit gate requires exactly this fact.
        const rows = windowsOf(buildReport(snap, [], { ...EMPTY_RETAINED }, 0));
        assert.equal(rows.length, 1);
        assert.equal(rows[0]?.fullscreenExitable, true, JSON.stringify(rows[0]));

        // Unreadable fullscreen state never reports exitable: the row
        // holds out of the capture instead of proving an exit.
        const blind = new FakeWindow(301, 0, manager.workspace);
        blind.fullscreenThrows = true;
        const blindDisplay = new FakeDisplay(manager, [blind], 0, null);
        const blindSnap = captureObservation(makeHost(blindDisplay), [], readyConfig(["DP-1"]));
        assert.ok(blindSnap !== null);
        assert.equal(blindSnap.windows.length, 0);
        assert.equal(blindSnap.complete, false);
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
        // BORDER (205) is a readable non-candidate frame value and is
        // excluded without holding inventory; the other six encode.
        assert.equal(snap.windows.length, frameTypes.length - 1);
        assert.equal(snap.complete, true);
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
        const probe = (t: number): unknown => windowTypeFor(new FakeWindow(1, t, manager.workspace));
        const WT = Meta.WindowType;
        assert.deepEqual(probe(WT.NORMAL), { type: "normal", wantsInput: true, modal: false, candidate: true });
        assert.deepEqual(probe(WT.DIALOG), { type: "dialog", wantsInput: true, modal: false, candidate: true });
        assert.deepEqual(probe(WT.MODAL_DIALOG), { type: "dialog", wantsInput: true, modal: true, candidate: true });
        assert.deepEqual(probe(WT.TOOLBAR), { type: "utility", wantsInput: true, modal: false, candidate: true });
        assert.deepEqual(probe(WT.UTILITY), { type: "utility", wantsInput: true, modal: false, candidate: true });
        assert.deepEqual(probe(WT.SPLASHSCREEN), { type: "splash", wantsInput: true, modal: false, candidate: true });
        assert.deepEqual(probe(WT.DESKTOP), { type: "desktop", wantsInput: false, modal: false, candidate: true });
        assert.deepEqual(probe(WT.DOCK), { type: "dock", wantsInput: false, modal: false, candidate: true });
        assert.deepEqual(probe(WT.MENU), { type: "menu", wantsInput: false, modal: false, candidate: true });
        assert.deepEqual(probe(WT.DROPDOWN_MENU), { type: "menu", wantsInput: false, modal: false, candidate: true });
        assert.deepEqual(probe(WT.POPUP_MENU), { type: "menu", wantsInput: false, modal: false, candidate: true });
        assert.deepEqual(probe(WT.TOOLTIP), { type: "tooltip", wantsInput: null, modal: false, candidate: false });
        assert.deepEqual(probe(WT.NOTIFICATION), { type: "notification", wantsInput: null, modal: false, candidate: false });
        assert.deepEqual(probe(WT.OVERRIDE_OTHER), { type: "other", wantsInput: null, modal: false, candidate: false });
        assert.deepEqual(probe(99), { type: "other", wantsInput: null, modal: false, candidate: false });
        // Legacy branch: absent modern getter, frame type decides.
        const legacy = (ft: number): unknown => {
            const w = new LegacyFakeWindow(1, 0, manager.workspace);
            w.dropModernGetter();
            w.frameType = ft;
            return windowTypeFor(w);
        };
        const FT = Meta.FrameType;
        assert.deepEqual(legacy(FT.NORMAL), { type: "normal", wantsInput: true, modal: false, candidate: true });
        assert.deepEqual(legacy(FT.MODAL_DIALOG), { type: "dialog", wantsInput: true, modal: true, candidate: true });
        assert.deepEqual(legacy(FT.UTILITY), { type: "utility", wantsInput: true, modal: false, candidate: true });
        assert.deepEqual(legacy(FT.MENU), { type: "menu", wantsInput: false, modal: false, candidate: true });
        assert.deepEqual(legacy(FT.ATTACHED), { type: "other", wantsInput: true, modal: false, candidate: true });
        assert.deepEqual(legacy(FT.BORDER), { type: "other", wantsInput: null, modal: false, candidate: false });
        // A proved modern classification is never overridden by frame type.
        const modern = new FakeWindow(1, WT.NORMAL, manager.workspace);
        modern.frameType = FT.MODAL_DIALOG;
        assert.equal(windowTypeFor(modern).modal, false);
        // Both getters absent is unreadable and holds (candidate null).
        const bare = new LegacyFakeWindow(1, 0, manager.workspace);
        bare.dropModernGetter();
        bare.dropFrameGetter();
        assert.deepEqual(windowTypeFor(bare), { type: "other", wantsInput: null, modal: false, candidate: null });
    });

    it("re-reads the transient parent live across a close and a retarget", () => {
        const manager = new FakeManager();
        const parentA = new FakeWindow(400, 0, manager.workspace);
        const parentB = new FakeWindow(401, 0, manager.workspace);
        // MODAL_DIALOG (4): modal stays true across the close below.
        const child = new FakeWindow(402, 4, manager.workspace);
        const wins: WindowLike[] = [parentA, parentB, child];
        const display = new FakeDisplay(manager, wins, 1, child);
        child.transientForWin = parentA;
        const row = (): { transient: boolean; transientFor: string | null; modal: boolean; complete: boolean } => {
            const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1"]));
            assert.ok(snap !== null);
            const found = snap.windows.find((w) => w.win === "402");
            assert.ok(found !== undefined);
            return { transient: found.transient, transientFor: found.transientFor, modal: found.modal, complete: snap.complete };
        };
        assert.deepEqual(row(), { transient: true, transientFor: "400", modal: true, complete: true });
        // Parent A closes: "unmanaging" fires, A leaves the roster,
        // and only A's own transient-for pointer is cleared (51.2).
        // The surviving child's native pointer to A is retained
        // (51.1), so get_transient_for() still returns the closed A.
        // The world contract's owner is a known-live relationship:
        // a closed parent must encode owner null (modal/transient
        // facts preserved), never the dead window's identity.
        let unmanagingFired = false;
        parentA.connect("unmanaging", () => { unmanagingFired = true; });
        parentA.emitUnmanaging();
        assert.equal(unmanagingFired, true, "parent unmanaging signal fired");
        wins.splice(wins.indexOf(parentA), 1);
        assert.equal(child.transientForWin, parentA, "fixture: child retains its closed-parent pointer");
        assert.deepEqual(row(), { transient: true, transientFor: null, modal: true, complete: true });
        // A later retarget to a live parent is read live, never cached.
        child.transientForWin = parentB;
        assert.deepEqual(row(), { transient: true, transientFor: "401", modal: true, complete: true });
    });

    it("drops owner identity when the middle of a nested modal chain closes", () => {
        const manager = new FakeManager();
        const root = new FakeWindow(410, 0, manager.workspace);
        const middle = new FakeWindow(411, 4, manager.workspace);
        const leaf = new FakeWindow(412, 4, manager.workspace);
        const wins: WindowLike[] = [root, middle, leaf];
        const display = new FakeDisplay(manager, wins, 1, leaf);
        middle.transientForWin = root;
        leaf.transientForWin = middle;
        const row = (win: string): { transient: boolean; transientFor: string | null; modal: boolean; complete: boolean } => {
            const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1"]));
            assert.ok(snap !== null);
            const found = snap.windows.find((w) => w.win === win);
            assert.ok(found !== undefined, `window ${win} captured`);
            return { transient: found.transient, transientFor: found.transientFor, modal: found.modal, complete: snap.complete };
        };
        assert.deepEqual(row("411"), { transient: true, transientFor: "410", modal: true, complete: true });
        assert.deepEqual(row("412"), { transient: true, transientFor: "411", modal: true, complete: true });
        // Middle closes: unmanaging fires, only middle's own pointer
        // (to root) is cleared, and leaf's pointer to middle is
        // retained. Middle leaves the roster, so leaf has no live
        // owner to encode: owner null, transient/modal preserved.
        middle.emitUnmanaging();
        wins.splice(wins.indexOf(middle), 1);
        assert.equal(middle.transientForWin, null, "fixture: unmanage cleared only middle's own pointer");
        assert.equal(leaf.transientForWin, middle, "fixture: leaf retains its pointer to closed middle");
        assert.deepEqual(row("412"), { transient: true, transientFor: null, modal: true, complete: true });
        assert.deepEqual(row("410"), { transient: false, transientFor: null, modal: false, complete: true });
    });

    it("keeps a live parent identity even when the parent is outside the roster", () => {
        const manager = new FakeManager();
        // Live but never admitted to this capture's roster: roster
        // absence is not closed knowledge, so the owner identity
        // must still encode.
        const outsideLive = new FakeWindow(403, 0, manager.workspace);
        const child = new FakeWindow(404, 4, manager.workspace);
        const wins: WindowLike[] = [child];
        const display = new FakeDisplay(manager, wins, 1, child);
        child.transientForWin = outsideLive;
        const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1"]));
        assert.ok(snap !== null);
        const found = snap.windows.find((w) => w.win === "404");
        assert.ok(found !== undefined);
        assert.equal(found.transient, true);
        assert.equal(found.transientFor, "403");
        assert.equal(found.modal, true);
        assert.equal(snap.complete, true);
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
        const snap = captureObservation(makeHost(display, true), [], readyConfig(["DP 1", "DP-1", "HDMI-1"]));
        assert.ok(snap !== null);
        assert.equal(snap.complete, false);
        // Neither colliding monitor keeps the shared token.
        assert.deepEqual(snap.outputs.map((r) => r.monitorIndex), [2]);
        assert.equal(snap.outputs[0]?.out, "o-HDMI-1");
        assert.deepEqual(snap.windows.map((w) => w.win), ["403"]);
        assert.equal(snap.windows[0]?.out, "o-HDMI-1");
        // A proved primary index (0) whose row collided away refuses
        // the whole report (note 5). With no proved primary, the
        // lone surviving screen would be promoted by core's
        // lone-valid fallback, so the same refusal applies whatever
        // the reason the index is unproved (M2 guard widened);
        // in all-outputs mode the lone screen still encodes.
        assert.equal(buildReport(snap, [], { ...EMPTY_RETAINED }, 0), null);
        assert.equal(buildReport(snap, [], { ...EMPTY_RETAINED }, -1), null);
        snapHackAllOutputs(snap);
        const rows = windowsOf(buildReport(snap, [], { ...EMPTY_RETAINED }, -1));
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

describe("capture hot path (F16.6)", () => {
    it("reads maximise flags once per window and derives the boolean from that sample", () => {
        const manager = new FakeManager();
        const both = new FakeWindow(701, 0, manager.workspace);
        both.maximizeFlags = 3;
        const half = new FakeWindow(702, 0, manager.workspace);
        half.maximizeFlags = 1;
        const plain = new FakeWindow(703, 0, manager.workspace);
        const display = new FakeDisplay(manager, [both, half, plain], 1, both);
        const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1"]));
        assert.ok(snap !== null);
        assert.equal(both.maximizeFlagsReads, 1, "both-maximised window reads flags once");
        assert.equal(half.maximizeFlagsReads, 1, "half-maximised window reads flags once");
        assert.equal(plain.maximizeFlagsReads, 1, "plain window reads flags once");
        const byWin = new Map(snap.windows.map((w) => [w.win, w]));
        assert.equal(byWin.get("701")?.maximized, true);
        assert.equal(byWin.get("701")?.maximizeFlags, 3);
        assert.equal(byWin.get("702")?.maximized, true);
        assert.equal(byWin.get("702")?.maximizeFlags, 1);
        assert.equal(byWin.get("703")?.maximized, false);
        assert.equal(byWin.get("703")?.maximizeFlags, 0);
    });

    it("builds no occupancy rows in owned mode while preserving roster and current (all-outputs)", () => {
        const manager = new MultiManager();
        const ws0 = manager.workspaces[0] as WorkspaceLike;
        const ws1 = manager.workspaces[1] as WorkspaceLike;
        const a = new FakeWindow(711, 0, ws1);
        a.monitor = 0;
        const b = new FakeWindow(712, 0, ws0);
        b.monitor = 0;
        const c = new FakeWindow(713, 0, ws1);
        c.monitor = 1;
        const display = new FakeDisplay(manager, [a, b, c], 2, a);
        const config = readyConfig(["DP-1", "HDMI-1"]);
        const nativeSnap = captureObservation(makeHost(display, false), [], config);
        assert.ok(nativeSnap !== null);
        assert.deepEqual(nativeSnap.native.find((n) => n.out === "o-DP-1")?.occupancy, [
            { native: "w0", count: 1 },
            { native: "w1", count: 1 },
        ]);
        assert.deepEqual(nativeSnap.native.find((n) => n.out === "o-HDMI-1")?.occupancy, [
            { native: "w0", count: 0 },
            { native: "w1", count: 1 },
        ]);
        const ownedSnap = captureObservation(makeHost(display, false, true), [], config);
        assert.ok(ownedSnap !== null);
        assert.equal(ownedSnap.native.length, 2);
        assert.equal(
            ownedSnap.native.reduce((total, row) => total + row.occupancy.length, 0),
            0,
            "owned mode builds zero occupancy rows",
        );
        for (const row of ownedSnap.native) {
            assert.deepEqual(row.order, ["w0", "w1"]);
            assert.equal(row.current, "w1");
            assert.deepEqual(row.occupancy, []);
        }
        // The owned report discards the native array outright; the
        // native report over the same layout keeps the exact counts.
        const ownedJson = buildReport(ownedSnap, [], { ...EMPTY_RETAINED }, 0, { ownedMode: true });
        assert.ok(ownedJson !== null);
        assert.deepEqual((JSON.parse(ownedJson) as Record<string, unknown>).native, []);
        const nativeJson = buildReport(nativeSnap, [], { ...EMPTY_RETAINED }, 0);
        assert.ok(nativeJson !== null);
        const nativeRows = (JSON.parse(nativeJson) as Record<string, unknown>).native as Array<Record<string, unknown>>;
        assert.deepEqual(nativeRows.find((n) => n.out === "o-DP-1")?.occupancy, [
            { native: "w0", count: 1 },
            { native: "w1", count: 1 },
        ]);
    });

    it("builds no occupancy rows in owned mode under primary-only, preserving the static secondary", () => {
        const manager = new MultiManager();
        const ws0 = manager.workspaces[0] as WorkspaceLike;
        const ws1 = manager.workspaces[1] as WorkspaceLike;
        const a = new FakeWindow(721, 0, ws1);
        a.monitor = 0;
        const stuck = new FakeWindow(722, 0, ws1);
        stuck.monitor = 0;
        stuck.onAllWorkspaces = true;
        const sec = new FakeWindow(723, 0, ws0);
        sec.monitor = 1;
        sec.onAllWorkspaces = true;
        const display = new FakeDisplay(manager, [a, stuck, sec], 2, a);
        const config = readyConfig(["DP-1", "HDMI-1"]);
        const nativeSnap = captureObservation(makeHost(display, true), [], config);
        assert.ok(nativeSnap !== null);
        assert.deepEqual(nativeSnap.native.find((n) => n.out === "o-DP-1")?.occupancy, [
            { native: "w0", count: 0 },
            { native: "w1", count: 2 },
        ]);
        assert.deepEqual(nativeSnap.native.find((n) => n.out === "o-HDMI-1")?.occupancy, [
            { native: "w0", count: 1 },
        ]);
        const ownedSnap = captureObservation(makeHost(display, true, true), [], config);
        assert.ok(ownedSnap !== null);
        const primary = ownedSnap.native.find((n) => n.out === "o-DP-1");
        assert.deepEqual(primary?.order, ["w0", "w1"]);
        assert.equal(primary?.current, "w1");
        assert.deepEqual(primary?.occupancy, []);
        const secondary = ownedSnap.native.find((n) => n.out === "o-HDMI-1");
        assert.deepEqual(secondary?.order, ["w0"]);
        assert.equal(secondary?.current, "w0");
        assert.deepEqual(secondary?.occupancy, []);
    });
});

describe("primary-only producer (M2)", () => {
    function nativeOf(json: string | null): Array<Record<string, unknown>> {
        assert.notEqual(json, null, "producer must not refuse the whole report");
        const parsed = JSON.parse(json as string) as Record<string, unknown>;
        const native = parsed.native;
        assert.ok(Array.isArray(native), "report carries a native array");
        return native as Array<Record<string, unknown>>;
    }

    it("projects the global roster on the primary and a static secondary", () => {
        const manager = new MultiManager();
        const ws0 = manager.workspaces[0] as WorkspaceLike;
        const ws1 = manager.workspaces[1] as WorkspaceLike;
        const a = new FakeWindow(601, 0, ws1);
        a.monitor = 0;
        const stuck = new FakeWindow(602, 0, ws1);
        stuck.monitor = 0;
        stuck.onAllWorkspaces = true;
        const sec = new FakeWindow(603, 0, ws0);
        sec.monitor = 1;
        sec.onAllWorkspaces = true;
        const display = new FakeDisplay(manager, [a, stuck, sec], 2, a);
        const snap = captureObservation(makeHost(display, true), [], readyConfig(["DP-1", "HDMI-1"]));
        assert.ok(snap !== null);
        assert.equal(snap.primaryOnly, true);
        // The secondary window's sticky is ambiguous (pin vs policy):
        // it rides as an explicit null. Completeness is inventory
        // completeness (identity/home/roster all proved), so the
        // capture stays complete; readiness is pinned end-to-end in
        // conformance against the real broker evaluator.
        assert.equal(snap.complete, true);
        const byWin = new Map(snap.windows.map((w) => [w.win, w]));
        assert.equal(byWin.get("602")?.alwaysOnAllWorkspaces, true);
        assert.equal(byWin.get("603")?.alwaysOnAllWorkspaces, null);
        const primary = snap.native.find((n) => n.out === "o-DP-1");
        assert.deepEqual(primary?.order, ["w0", "w1"]);
        assert.equal(primary?.current, "w1");
        assert.deepEqual(primary?.occupancy, [
            { native: "w0", count: 0 },
            { native: "w1", count: 2 },
        ]);
        // Complete singleton secondary binds its one logical
        // workspace (inventory complete; sticky null is only a
        // classification hold on that row).
        const secondary = snap.native.find((n) => n.out === "o-HDMI-1");
        assert.deepEqual(secondary?.order, ["w0"]);
        assert.equal(secondary?.current, "w0");
        assert.deepEqual(secondary?.occupancy, [{ native: "w0", count: 1 }]);
        const json = buildReport(snap, [], { ...EMPTY_RETAINED }, 0);
        const parsed = JSON.parse(json as string) as Record<string, unknown>;
        assert.equal(parsed.primary, "o-DP-1");
        const paint = parsed.presentation as Record<string, unknown>;
        assert.deepEqual(paint.pagerOrder, []);
        assert.deepEqual(paint.pagerFrames, []);
        const secondaryRow = nativeOf(json).find((n) => n.out === "o-HDMI-1");
        assert.deepEqual(secondaryRow?.order, ["w0"]);
        const rows = windowsOf(json);
        assert.equal(rows.find((r) => r.win === "603")?.sticky, null);
        assert.equal(rows.find((r) => r.win === "602")?.sticky, true);
    });

    it("keeps the shared global roster on every output in all-outputs mode", () => {
        const manager = new MultiManager();
        const ws1 = manager.workspaces[1] as WorkspaceLike;
        const a = new FakeWindow(601, 0, ws1);
        a.monitor = 0;
        const display = new FakeDisplay(manager, [a], 2, a);
        const snap = captureObservation(makeHost(display, false), [], readyConfig(["DP-1", "HDMI-1"]));
        assert.ok(snap !== null);
        assert.equal(snap.primaryOnly, false);
        const first = snap.native.find((n) => n.out === "o-DP-1");
        const second = snap.native.find((n) => n.out === "o-HDMI-1");
        assert.deepEqual(first?.order, ["w0", "w1"]);
        assert.deepEqual(second?.order, ["w0", "w1"]);
        assert.equal(second?.current, "w1");
    });

    it("pins effective sticky where provenance is clear and encodes ambiguous secondaries null", () => {
        const manager = new MultiManager();
        const ws0 = manager.workspaces[0] as WorkspaceLike;
        const ws1 = manager.workspaces[1] as WorkspaceLike;
        const sec = new FakeWindow(603, 0, ws0);
        sec.monitor = 1;
        sec.onAllWorkspaces = true;
        const pri = new FakeWindow(604, 0, ws1);
        pri.monitor = 0;
        pri.onAllWorkspaces = true;
        const display = new FakeDisplay(manager, [sec, pri], 2, pri);
        // All-outputs: provenance clear everywhere, effective true.
        const all = captureObservation(makeHost(display, false), [], readyConfig(["DP-1", "HDMI-1"]));
        assert.ok(all !== null);
        assert.equal(all.windows.find((w) => w.win === "603")?.alwaysOnAllWorkspaces, true);
        assert.equal(all.windows.find((w) => w.win === "604")?.alwaysOnAllWorkspaces, true);
        // Primary-only: primary pins effective true; the ambiguous
        // secondary rides with sticky null, never coerced false, and
        // inventory completeness is unaffected (classification hold).
        const only = captureObservation(makeHost(display, true), [], readyConfig(["DP-1", "HDMI-1"]));
        assert.ok(only !== null);
        assert.equal(only.complete, true);
        assert.equal(only.windows.find((w) => w.win === "604")?.alwaysOnAllWorkspaces, true);
        assert.equal(only.windows.find((w) => w.win === "603")?.alwaysOnAllWorkspaces, null);
        const rows = windowsOf(buildReport(only, [], { ...EMPTY_RETAINED }, 0));
        assert.equal(rows.length, 2);
        assert.equal(rows.find((r) => r.win === "603")?.sticky, null);
        assert.equal(rows.find((r) => r.win === "604")?.sticky, true);
        // Always-sticky surfaces (desktop/dock/override-redirect)
        // read true outright on a secondary; a false effective read
        // there is clear provenance too (policy only forces true).
        const always = new FakeWindow(605, 0, ws0);
        always.monitor = 1;
        always.onAllWorkspaces = true;
        always.alwaysOnAll = true;
        assert.equal(nativeStickyOf(always, true, false), true);
        assert.equal(nativeStickyOf(sec, true, false), null);
        assert.equal(nativeStickyOf(pri, true, true), true);
        assert.equal(nativeStickyOf(sec, false, false), true);
        const unpinned = new FakeWindow(606, 0, ws0);
        unpinned.monitor = 1;
        assert.equal(nativeStickyOf(unpinned, true, false), false);
    });

    it("binds a complete singleton secondary and never one from a partial capture", () => {
        const manager = new MultiManager();
        const ws0 = manager.workspaces[0] as WorkspaceLike;
        const only = new FakeWindow(631, 0, ws0);
        only.monitor = 1;
        const display = new FakeDisplay(manager, [only], 2, only);
        const snap = captureObservation(makeHost(display, true), [], readyConfig(["DP-1", "HDMI-1"]));
        assert.ok(snap !== null);
        assert.equal(snap.complete, true);
        const secondary = snap.native.find((n) => n.out === "o-HDMI-1");
        assert.deepEqual(secondary?.order, ["w0"]);
        assert.equal(secondary?.current, "w0");
        // Incomplete (focused window held): no singleton guess.
        const lost = new FakeWindow(632, 0, null);
        lost.monitor = 1;
        const display2 = new FakeDisplay(manager, [only, lost], 2, only);
        const snap2 = captureObservation(makeHost(display2, true), [], readyConfig(["DP-1", "HDMI-1"]));
        assert.ok(snap2 !== null);
        assert.equal(snap2.complete, false);
        assert.equal(snap2.native.find((n) => n.out === "o-HDMI-1")?.current, "");
    });

    it("leaves a multi-home secondary unbound instead of guessing a singleton", () => {
        const manager = new MultiManager();
        const ws0 = manager.workspaces[0] as WorkspaceLike;
        const ws1 = manager.workspaces[1] as WorkspaceLike;
        const s1 = new FakeWindow(611, 0, ws0);
        s1.monitor = 1;
        const s2 = new FakeWindow(612, 0, ws1);
        s2.monitor = 1;
        const display = new FakeDisplay(manager, [s1, s2], 2, s1);
        const snap = captureObservation(makeHost(display, true), [], readyConfig(["DP-1", "HDMI-1"]));
        assert.ok(snap !== null);
        const secondary = snap.native.find((n) => n.out === "o-HDMI-1");
        assert.deepEqual(secondary?.order, ["w0", "w1"]);
        assert.equal(secondary?.current, "");
    });

    it("refuses the whole report when the proved primary output is held (note 5)", () => {
        const manager = new FakeManager();
        const c = new FakeWindow(403, 0, manager.workspace);
        c.monitor = 2;
        const display = new FakeDisplay(manager, [c], 3, c);
        const snap = captureObservation(makeHost(display, true), [], readyConfig(["DP 1", "DP-1", "HDMI-1"]));
        assert.ok(snap !== null);
        // Monitors 0/1 collide and drop; the proved primary (0) is gone.
        assert.equal(snap.outputs.some((r) => r.monitorIndex === 0), false);
        assert.equal(buildReport(snap, [], { ...EMPTY_RETAINED }, 0), null);
    });

    it("calls static setters with GIR arity and evidence-fenced timestamps", () => {
        const created = new FakeWorkspace(9);
        const appendCalls: Array<readonly [boolean, number]> = [];
        const appendMgr = {
            append_new_workspace: (activate: boolean, timestamp: number): WorkspaceLike => {
                appendCalls.push([activate, timestamp] as const);
                return created;
            },
        } as unknown as WorkspaceManagerLike;
        assert.equal(compatAppendWorkspace(appendMgr, 4242), created);
        assert.deepEqual(appendCalls, [[false, 4242]]);
        const bareMgr = {} as WorkspaceManagerLike;
        assert.equal(compatAppendWorkspace(bareMgr, 1), null);
        const removed: Array<readonly [WorkspaceLike, number]> = [];
        const removeMgr = {
            remove_workspace: (workspace: WorkspaceLike, timestamp: number): void => {
                removed.push([workspace, timestamp] as const);
            },
        } as unknown as WorkspaceManagerLike;
        assert.equal(compatRemoveWorkspace(removeMgr, created, 777), true);
        assert.deepEqual(removed, [[created, 777]]);
        assert.equal(compatRemoveWorkspace(bareMgr, created, 1), false);
    });

    it("refuses member/view/creation/removal setters without fresh roster evidence", () => {
        const manager = new MultiManager();
        const target = manager.workspaces[0] as WorkspaceLike;
        const calls: string[] = [];
        const win = new FakeWindow(641, 0, manager.workspaces[1] as WorkspaceLike);
        const host: ApplyHost = {
            provedForeground: (): undefined => undefined,
            sessionLocked: (): boolean => true,
            focusClearSpent: (): boolean => false,
            markFocusClearSpent: (): void => {},
            displayLastUserTime: (): number => 42,
            isStillListed: (w: WindowLike): boolean => w === win,
            overviewVisible: (): boolean => false,
            readLiveFrame: (w: WindowLike): { x: number; y: number; w: number; h: number } => {
                const r = w.get_frame_rect();
                return { x: r.x, y: r.y, w: r.width, h: r.height };
            },
            readLiveMembership: (): { out: string; ws: string } => ({ out: "o-DP-1", ws: "w1" }),
            readLiveFullscreen: (): boolean => false,
            readLiveMaximized: (): boolean => false,
            readLiveSticky: (): boolean => false,
            resolveWorkspaceByNativeId: (): WorkspaceLike | null => null,
            readLiveView: (): { out: string; ws: string } => ({ out: "o-DP-1", ws: "w1" }),
            primaryOutputId: (): string | null => "o-DP-1",
            workspacesOnlyOnPrimary: (): boolean => true,
            monitorIndexOfOut: (out: string): number | null => (out === "o-DP-1" ? 0 : out === "o-HDMI-1" ? 1 : null),
            nativeDynamicRoster: (): boolean => false,
            inventoryComplete: (): boolean => true,
            creationSpent: (): boolean => false,
            rosterNativeIds: (): string[] | null => null,
            createNativeWorkspace: (): WorkspaceLike | null => { calls.push("append"); return target; },
            removeNativeWorkspace: (): boolean => { calls.push("remove"); return true; },
            workspaceWindowCount: (): number => 0,
            resolveWindow: (winId: string): WindowLike | null => (winId === "641" ? win : null),
            focusedWinId: (): string | null => null,
            inScope: (): boolean => true,
            nowMs: (): string => "100",
            nextFrameAttemptId: (): string => "1",
        };
        const base = {
            adapter: "a", gen: "1", req: "1", obs: "1", rev: "1", ready: true, consumed: true,
            scopes: [], outputs: [], focusRequest: null, dragPreview: null,
            gestureSettled: null, gestureAssoc: null, gestureSettledAssoc: null,
            operationSettled: [], switchSettled: [], diagnostics: [], nativeCreations: [],
            windows: [], transfers: [], workspaces: [],
        } as unknown as WorldReply;
        const fact = {
            win: "641", out: "o-DP-1", rect: { x: 0, y: 0, w: 800, h: 600 }, nativeWs: "w1",
            minimized: false, hidden: false, fullScreen: false, maximized: false, maximizeFlags: 0,
            alwaysOnAllWorkspaces: false, above: false, below: null, modal: false, fullScreenable: true,
            transient: false, transientFor: null, resizable: null,
            hints: { minW: null, minH: null, maxW: null, maxH: null },
            title: "t", appId: "App", windowType: "normal", wantsInput: true,
        };
        const reply = {
            ...base,
            workspaces: [
                { id: "L0", out: "o-DP-1", bind: "w0", scope: "controlled", order: 0, mode: "tiled", exist: true, hold: "", trailing: false },
                { id: "L1", out: "o-DP-1", bind: "w1", scope: "controlled", order: 1, mode: "tiled", exist: false, hold: "", trailing: false },
                { id: "L2", out: "o-DP-1", bind: "", scope: "controlled", order: 2, mode: "tiled", exist: true, hold: "", trailing: false },
            ],
            transfers: [
                { kind: "window", op: "op-m", win: "641", out: "o-DP-1", ws: "L0" },
                { kind: "view", op: "op-v", win: "", out: "o-DP-1", ws: "L0" },
            ],
            nativeCreations: [{ op: "op-c", ws: "L2", out: "o-DP-1" }],
            windows: [],
        } as unknown as WorldReply;
        const outcome = applyWorldReply(host, reply, new Map([["641", fact]]), false);
        assert.deepEqual(calls, []);
        assert.equal(outcome.members.length, 1);
        assert.equal(outcome.members[0]?.disposition.kind, "refused-before-call");
        assert.equal(outcome.views.length, 0);
        assert.equal(outcome.creations.length, 0);
    });

    it("holds a null-workspace window homeless in both modes (null guard)", () => {
        for (const primaryOnly of [false, true]) {
            const manager = new FakeManager();
            const lost = new FakeWindow(701, 0, null);
            lost.monitor = 0;
            const display = new FakeDisplay(manager, [lost], 1, lost);
            const snap = captureObservation(makeHost(display, primaryOnly), [], readyConfig(["DP-1"]));
            assert.ok(snap !== null);
            assert.equal(snap.complete, false);
            assert.equal(snap.windows.length, 1);
            assert.equal(snap.windows[0]?.nativeWs, null);
            const rows = windowsOf(buildReport(snap, [], { ...EMPTY_RETAINED }, 0));
            assert.equal(rows.length, 1);
            assert.equal("nativeWs" in (rows[0] as Record<string, unknown>), false);
        }
    });
});

describe("off-workspace hidden normalisation (producer)", () => {
    function setMinimizedRaw(win: FakeWindow, value: unknown): void {
        // The fake declares the GIR boolean type; a live GJS property can still carry a non-boolean, which the declared type cannot express.
        const mutable = win as unknown as { minimized: unknown };
        mutable.minimized = value;
    }

    function rawHiddenWindow(seq: number, workspace: WorkspaceLike | null): FakeWindow {
        const win = new FakeWindow(seq, 0, workspace);
        win.hiddenRaw = true;
        win.showingRaw = true;
        return win;
    }

    function captureHidden(
        win: FakeWindow,
        manager: MultiManager,
        opts: {
            readonly primaryOnly?: boolean;
            readonly monitors?: number;
            readonly connectors?: Array<string | null>;
            readonly primaryMonitor?: number;
        } = {},
    ): ObserveSnapshot {
        const monitors = opts.monitors ?? 1;
        const display = new FakeDisplay(manager, [win], monitors, win);
        display.primaryMonitor = opts.primaryMonitor ?? 0;
        const snap = captureObservation(
            makeHost(display, opts.primaryOnly ?? false),
            [],
            readyConfig(opts.connectors ?? ["DP-1"]),
        );
        assert.ok(snap !== null);
        return snap;
    }

    function reportRow(snap: ObserveSnapshot, win: string, primaryIndex: unknown = 0): Record<string, unknown> {
        const rows = windowsOf(buildReport(snap, [], { ...EMPTY_RETAINED }, primaryIndex));
        const row = rows.find((r) => r.win === win);
        assert.ok(row !== undefined, `report row for ${win}`);
        return row;
    }

    function visibilityOf(row: Record<string, unknown>): unknown {
        const visibility = row.visibility as Record<string, unknown>;
        return visibility.visible;
    }

    it("normalises a raw-hidden inactive resident on a switching output and encodes visible null", () => {
        const manager = new MultiManager();
        const win = rawHiddenWindow(801, manager.workspaces[0] as WorkspaceLike);
        const snap = captureHidden(win, manager);
        assert.equal(snap.windows[0]?.hidden, false);
        assert.equal(snap.windows[0]?.nativeWs, "w0");
        const row = reportRow(snap, "801");
        assert.equal(row.hostHidden, false);
        assert.equal(visibilityOf(row), null);
    });

    it("normalises on the proved primary under primary-only and on a secondary in all-outputs mode", () => {
        const primaryManager = new MultiManager();
        const onPrimary = rawHiddenWindow(802, primaryManager.workspaces[0] as WorkspaceLike);
        onPrimary.monitor = 0;
        const primarySnap = captureHidden(onPrimary, primaryManager, {
            primaryOnly: true, monitors: 2, connectors: ["DP-1", "HDMI-1"], primaryMonitor: 0,
        });
        assert.equal(primarySnap.windows[0]?.hidden, false);
        assert.equal(reportRow(primarySnap, "802").hostHidden, false);
        assert.equal(visibilityOf(reportRow(primarySnap, "802")), null);

        const allManager = new MultiManager();
        const onSecondary = rawHiddenWindow(803, allManager.workspaces[0] as WorkspaceLike);
        onSecondary.monitor = 1;
        const allSnap = captureHidden(onSecondary, allManager, {
            primaryOnly: false, monitors: 2, connectors: ["DP-1", "HDMI-1"],
        });
        assert.equal(allSnap.windows[0]?.hidden, false);
        assert.equal(visibilityOf(reportRow(allSnap, "803")), null);
    });

    it("keeps the snapshot hide but reports minimization separately from host hiding", () => {
        const manager = new MultiManager();
        const win = rawHiddenWindow(804, manager.workspaces[0] as WorkspaceLike);
        setMinimizedRaw(win, true);
        const snap = captureHidden(win, manager);
        assert.equal(snap.windows[0]?.hidden, true);
        const row = reportRow(snap, "804");
        assert.equal(row.minimized, true);
        assert.equal(row.hostHidden, false);
        assert.notEqual(visibilityOf(row), true);
    });

    it("retains host hiding for a minimized window under owned suppression", () => {
        const manager = new MultiManager();
        const win = rawHiddenWindow(804, manager.workspaces[0] as WorkspaceLike);
        setMinimizedRaw(win, true);
        const snap = captureHidden(win, manager);
        const [window] = snap.windows;
        assert.ok(window);
        const row = reportRow({ ...snap, windows: [{ ...window, suppressedByUs: true }] }, "804");
        assert.equal(row.minimized, true);
        assert.equal(row.hostHidden, true);
        assert.notEqual(visibilityOf(row), true);
    });

    it("keeps genuine hides when minimized is unknown or non-boolean", () => {
        for (const minimized of [undefined, null, 1]) {
            const manager = new MultiManager();
            const win = rawHiddenWindow(804, manager.workspaces[0] as WorkspaceLike);
            setMinimizedRaw(win, minimized);
            const snap = captureHidden(win, manager);
            assert.equal(snap.windows[0]?.hidden, true, `minimized=${String(minimized)}`);
            assert.equal(reportRow(snap, "804").hostHidden, true);
        }
    });

    it("keeps genuine hides for sticky and ambiguous-sticky windows", () => {
        const stickyManager = new MultiManager();
        const sticky = rawHiddenWindow(805, stickyManager.workspaces[0] as WorkspaceLike);
        sticky.onAllWorkspaces = true;
        const stickySnap = captureHidden(sticky, stickyManager);
        assert.equal(stickySnap.windows[0]?.alwaysOnAllWorkspaces, true);
        assert.equal(stickySnap.windows[0]?.hidden, true);
        assert.equal(reportRow(stickySnap, "805").hostHidden, true);

        const ambManager = new MultiManager();
        const amb = rawHiddenWindow(806, ambManager.workspaces[0] as WorkspaceLike);
        amb.monitor = 1;
        amb.onAllWorkspaces = true;
        const ambSnap = captureHidden(amb, ambManager, {
            primaryOnly: true, monitors: 2, connectors: ["DP-1", "HDMI-1"], primaryMonitor: 0,
        });
        assert.equal(ambSnap.windows[0]?.alwaysOnAllWorkspaces, null);
        assert.equal(ambSnap.windows[0]?.hidden, true);
        // Deferred-show candidate facts (static secondary, raw
        // hidden, not minimized, showing on its workspace) stay
        // truthful at observe level: no GN4 expansion normalises
        // them; the capture lane parks for one settle pass instead.
        assert.equal(reportRow(ambSnap, "806").hostHidden, true);
        assert.equal(visibilityOf(reportRow(ambSnap, "806")), false);
    });

    it("keeps genuine hides on a static secondary and under an unproved primary", () => {
        const secManager = new MultiManager();
        const sec = rawHiddenWindow(807, secManager.workspaces[0] as WorkspaceLike);
        sec.monitor = 1;
        const secSnap = captureHidden(sec, secManager, {
            primaryOnly: true, monitors: 2, connectors: ["DP-1", "HDMI-1"], primaryMonitor: 0,
        });
        assert.equal(secSnap.windows[0]?.alwaysOnAllWorkspaces, false);
        assert.equal(secSnap.windows[0]?.hidden, true);
        assert.equal(reportRow(secSnap, "807").hostHidden, true);

        const unprovedManager = new MultiManager();
        const unproved = rawHiddenWindow(808, unprovedManager.workspaces[0] as WorkspaceLike);
        unproved.monitor = 0;
        const unprovedSnap = captureHidden(unproved, unprovedManager, {
            primaryOnly: true, monitors: 2, connectors: ["DP-1", "HDMI-1"], primaryMonitor: -1,
        });
        assert.equal(unprovedSnap.windows[0]?.alwaysOnAllWorkspaces, false);
        assert.equal(unprovedSnap.windows[0]?.hidden, true);
        assert.equal(reportRow(unprovedSnap, "808", -1).hostHidden, true);
    });

    it("keeps genuine hides without a roster-verified inactive home", () => {
        const activeManager = new MultiManager();
        const onActive = rawHiddenWindow(809, activeManager.workspaces[1] as WorkspaceLike);
        const activeSnap = captureHidden(onActive, activeManager);
        assert.equal(activeSnap.windows[0]?.nativeWs, "w1");
        assert.equal(activeSnap.windows[0]?.hidden, true);
        assert.equal(reportRow(activeSnap, "809").hostHidden, true);

        const strayManager = new MultiManager();
        const stray = rawHiddenWindow(810, new FakeWorkspace(9));
        const straySnap = captureHidden(stray, strayManager);
        assert.equal(straySnap.windows[0]?.nativeWs, null);
        assert.equal(straySnap.windows[0]?.hidden, true);

        const nullManager = new MultiManager();
        const homeless = rawHiddenWindow(811, null);
        const nullSnap = captureHidden(homeless, nullManager);
        assert.equal(nullSnap.windows[0]?.nativeWs, null);
        assert.equal(nullSnap.windows[0]?.hidden, true);

        const blindManager = new MultiManager();
        blindManager.active = 99;
        const blind = rawHiddenWindow(812, blindManager.workspaces[0] as WorkspaceLike);
        const blindSnap = captureHidden(blind, blindManager);
        assert.equal(blindSnap.windows[0]?.hidden, true);
    });

    it("keeps genuine hides when showing_on_its_workspace is missing, throws, or returns non-true", () => {
        const mutations: Array<(win: FakeWindow) => void> = [
            (win) => { Object.defineProperty(win, "showing_on_its_workspace", { value: undefined, configurable: true }); },
            (win) => { win.showingThrows = true; },
            (win) => { win.showingRaw = false; },
            (win) => { win.showingRaw = 1; },
            (win) => { win.showingRaw = undefined; },
        ];
        for (const mutate of mutations) {
            const manager = new MultiManager();
            const win = rawHiddenWindow(813, manager.workspaces[0] as WorkspaceLike);
            mutate(win);
            const snap = captureHidden(win, manager);
            assert.equal(snap.windows[0]?.hidden, true);
            const row = reportRow(snap, "813");
            assert.equal(row.hostHidden, true);
            assert.equal(visibilityOf(row), false);
        }
    });

    it("holds the row when raw hidden is missing, throws, or is not a boolean", () => {
        const mutations: Array<(win: FakeWindow) => void> = [
            (win) => { Object.defineProperty(win, "is_hidden", { value: undefined, configurable: true }); },
            (win) => { win.hiddenThrows = true; },
            (win) => { win.hiddenRaw = 0; },
        ];
        for (const mutate of mutations) {
            const manager = new MultiManager();
            const win = rawHiddenWindow(814, manager.workspaces[0] as WorkspaceLike);
            mutate(win);
            const snap = captureHidden(win, manager);
            assert.equal(snap.windows.length, 0);
            assert.equal(snap.complete, false);
        }
    });
});

describe("producer parity: non-candidate window types (O3)", () => {
    function parsedReport(json: string | null): Record<string, unknown> {
        assert.notEqual(json, null, "producer must not refuse the whole report");
        return JSON.parse(json as string) as Record<string, unknown>;
    }

    it("excludes TOOLTIP/NOTIFICATION and readable unknown types without poisoning completeness", () => {
        const manager = new FakeManager();
        const good = new FakeWindow(901, 0, manager.workspace);
        // Non-candidates need not expose usable identity/geometry or a
        // proved monitor (KWin candidate boundary): a tooltip with an
        // unreadable sequence and a notification on an unproved monitor
        // must not hold the ordinary candidate.
        const tooltip = new FakeWindow(902, Meta.WindowType.TOOLTIP, manager.workspace);
        tooltip.stableSequence = -1;
        const notification = new FakeWindow(903, Meta.WindowType.NOTIFICATION, manager.workspace);
        notification.monitor = -1;
        const others = [
            new FakeWindow(904, Meta.WindowType.COMBO, manager.workspace),
            new FakeWindow(905, Meta.WindowType.DND, manager.workspace),
            new FakeWindow(906, Meta.WindowType.OVERRIDE_OTHER, manager.workspace),
            new FakeWindow(907, 99, manager.workspace),
        ];
        const wins = [good, tooltip, notification, ...others];
        const display = new FakeDisplay(manager, wins, 1, good);
        const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1"]));
        assert.ok(snap !== null);
        assert.equal(snap.complete, true);
        assert.deepEqual(snap.windows.map((w) => w.win), ["901"]);
        const parsed = parsedReport(buildReport(snap, [], { ...EMPTY_RETAINED }, 0));
        assert.equal(parsed.complete, true);
        assert.deepEqual((parsed.windows as Array<Record<string, unknown>>).map((w) => w.win), ["901"]);
        // Classifier boundary: readable non-candidates are excluded,
        // candidates ride, unreadable types hold.
        assert.equal(windowTypeFor(tooltip).candidate, false);
        assert.equal(windowTypeFor(notification).candidate, false);
        assert.equal(windowTypeFor(others[3] as FakeWindow).candidate, false);
        assert.equal(windowTypeFor(good).candidate, true);
    });

    it("retains the inventory hold for an unreadable window type", () => {
        const manager = new FakeManager();
        const good = new FakeWindow(911, 0, manager.workspace);
        const throwing = new FakeWindow(912, 0, manager.workspace);
        throwing.windowTypeThrows = true;
        const bare = new LegacyFakeWindow(913, 0, manager.workspace);
        bare.dropModernGetter();
        bare.dropFrameGetter();
        // Malformed (non-integer) getter returns are unreadable, never
        // readable unknowns: only a proved integer enum value excludes.
        const malformedModern = new FakeWindow(914, 0, manager.workspace);
        Object.defineProperty(malformedModern, "get_window_type", { value: (): unknown => undefined, configurable: true });
        const nanModern = new FakeWindow(915, 0, manager.workspace);
        Object.defineProperty(nanModern, "get_window_type", { value: (): unknown => Number.NaN, configurable: true });
        const malformedLegacy = new LegacyFakeWindow(916, 0, manager.workspace);
        malformedLegacy.dropModernGetter();
        Object.defineProperty(malformedLegacy, "get_frame_type", { value: (): unknown => 1.5, configurable: true });
        const display = new FakeDisplay(manager, [good, throwing, bare, malformedModern, nanModern, malformedLegacy], 1, good);
        const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1"]));
        assert.ok(snap !== null);
        assert.equal(snap.complete, false);
        assert.deepEqual(snap.windows.map((w) => w.win), ["911"]);
        assert.equal(windowTypeFor(throwing).candidate, null);
        assert.equal(windowTypeFor(bare).candidate, null);
        assert.equal(windowTypeFor(malformedModern).candidate, null);
        assert.equal(windowTypeFor(nanModern).candidate, null);
        assert.equal(windowTypeFor(malformedLegacy).candidate, null);
        const parsed = parsedReport(buildReport(snap, [], { ...EMPTY_RETAINED }, 0));
        assert.equal(parsed.complete, false);
        assert.deepEqual((parsed.windows as Array<Record<string, unknown>>).map((w) => w.win), ["911"]);
    });
});

describe("producer parity: null monitor scale hold (O4)", () => {
    const RETAINED_OP = {
        creations: [{
            op: "op-1", ws: "w0", out: "o-DP-1", setter: "accepted" as const,
            before: [], after: [], created: null, attemptMs: "1",
        }],
        frames: [], members: [], views: [], states: [], focus: [],
    };

    function parsedReport(json: string | null): Record<string, unknown> {
        assert.notEqual(json, null, "producer must not refuse the whole report");
        return JSON.parse(json as string) as Record<string, unknown>;
    }

    it("carries the bad-scale monitor as a held row beside healthy siblings and retains creation feedback", () => {
        const manager = new FakeManager();
        const good = new FakeWindow(921, 0, manager.workspace);
        good.monitor = 0;
        const bad = new FakeWindow(922, 0, manager.workspace);
        bad.monitor = 1;
        const display = new FakeDisplay(manager, [good, bad], 2, good);
        display.scaleThrowsMonitors.add(1);
        const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1", "HDMI-1"]));
        assert.ok(snap !== null);
        // The identified bad row rides with its out/native/windows and
        // a null scale (decoder-held narrowly in core); the window
        // inventory itself is complete, so healthy scopes stay live.
        assert.equal(snap.complete, true);
        assert.deepEqual(snap.outputs.map((r) => r.out), ["o-DP-1", "o-HDMI-1"]);
        assert.deepEqual(snap.windows.map((w) => w.win), ["921", "922"]);
        const parsed = parsedReport(buildReport(snap, [], RETAINED_OP, 0));
        assert.equal(parsed.complete, true);
        const screens = parsed.screens as Array<Record<string, unknown>>;
        assert.deepEqual(screens.map((s) => s.out), ["o-DP-1", "o-HDMI-1"]);
        assert.equal(screens[0]?.scale, 1);
        assert.equal(screens[1]?.scale, null);
        assert.equal(screens[1]?.complete, false);
        assert.deepEqual((parsed.windows as Array<Record<string, unknown>>).map((w) => w.win), ["921", "922"]);
        assert.deepEqual((parsed.native as Array<Record<string, unknown>>).map((n) => n.out), ["o-DP-1", "o-HDMI-1"]);
        const creations = parsed.creationAttempts as Array<Record<string, unknown>>;
        assert.equal(creations.length, 1);
        assert.equal(creations[0]?.op, "op-1");
    });

    it("carries a null-scale row already in the snapshot instead of refusing the whole report", () => {
        const manager = new FakeManager();
        const good = new FakeWindow(931, 0, manager.workspace);
        good.monitor = 0;
        const other = new FakeWindow(932, 0, manager.workspace);
        other.monitor = 1;
        const display = new FakeDisplay(manager, [good, other], 2, good);
        const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1", "HDMI-1"]));
        assert.ok(snap !== null);
        assert.equal(snap.complete, true);
        const badRow = snap.outputs[1];
        assert.ok(badRow !== undefined);
        Object.assign(badRow, { scale: null });
        const parsed = parsedReport(buildReport(snap, [], RETAINED_OP, 0));
        assert.equal(parsed.complete, true);
        const screens = parsed.screens as Array<Record<string, unknown>>;
        assert.deepEqual(screens.map((s) => s.out), ["o-DP-1", "o-HDMI-1"]);
        assert.equal(screens[1]?.scale, null);
        assert.deepEqual((parsed.windows as Array<Record<string, unknown>>).map((w) => w.win), ["931", "932"]);
        assert.deepEqual((parsed.native as Array<Record<string, unknown>>).map((n) => n.out), ["o-DP-1", "o-HDMI-1"]);
        const creations = parsed.creationAttempts as Array<Record<string, unknown>>;
        assert.equal(creations.length, 1);
        assert.equal(creations[0]?.op, "op-1");
    });

    it("submits a held-primary report under primary-only instead of promoting the lone secondary", () => {
        const manager = new FakeManager();
        const secondary = new FakeWindow(941, 0, manager.workspace);
        secondary.monitor = 0;
        const primary = new FakeWindow(942, 0, manager.workspace);
        primary.monitor = 1;
        const display = new FakeDisplay(manager, [secondary, primary], 2, primary);
        display.primaryMonitor = 1;
        display.scaleThrowsMonitors.add(1);
        const snap = captureObservation(makeHost(display, true), [], readyConfig(["DP-1", "HDMI-1"]));
        assert.ok(snap !== null);
        assert.equal(snap.complete, true);
        const parsed = parsedReport(buildReport(snap, [], RETAINED_OP, 1));
        assert.equal(parsed.complete, true);
        // The held primary still designates: core authority resolves
        // only designated valid screens and lone-valid fallback solely
        // when no held row rides, so the secondary is never promoted.
        assert.equal(parsed.primary, "o-HDMI-1");
        const screens = parsed.screens as Array<Record<string, unknown>>;
        assert.deepEqual(screens.map((s) => s.out), ["o-DP-1", "o-HDMI-1"]);
        assert.equal(screens[1]?.scale, null);
        assert.deepEqual((parsed.windows as Array<Record<string, unknown>>).map((w) => w.win), ["941", "942"]);
    });

    it("carries a lone held output and its facts, while empty outputs still refuse", () => {
        const manager = new FakeManager();
        const only = new FakeWindow(961, 0, manager.workspace);
        only.monitor = 0;
        const display = new FakeDisplay(manager, [only], 1, only);
        display.scaleThrowsMonitors.add(0);
        const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1"]));
        assert.ok(snap !== null);
        assert.equal(snap.complete, true);
        assert.deepEqual(snap.outputs.map((r) => r.out), ["o-DP-1"]);
        const parsed = parsedReport(buildReport(snap, [], RETAINED_OP, 0));
        assert.equal(parsed.complete, true);
        const screens = parsed.screens as Array<Record<string, unknown>>;
        assert.equal(screens.length, 1);
        assert.equal(screens[0]?.out, "o-DP-1");
        assert.equal(screens[0]?.scale, null);
        assert.equal(screens[0]?.complete, false);
        assert.deepEqual((parsed.windows as Array<Record<string, unknown>>).map((w) => w.win), ["961"]);
        assert.deepEqual((parsed.native as Array<Record<string, unknown>>).map((n) => n.out), ["o-DP-1"]);
        const creations = parsed.creationAttempts as Array<Record<string, unknown>>;
        assert.equal(creations.length, 1);
        assert.equal(creations[0]?.op, "op-1");
        // Held-only under primary-only with the held row designated
        // primary also submits (no lone secondary exists to promote).
        const primarySnap = captureObservation(makeHost(display, true), [], readyConfig(["DP-1"]));
        assert.ok(primarySnap !== null);
        const primaryParsed = parsedReport(buildReport(primarySnap, [], RETAINED_OP, 0));
        assert.equal(primaryParsed.primary, "o-DP-1");
        // Genuinely empty outputs still refuse in every mode.
        const emptyDisplay = new FakeDisplay(manager, [], 0, null);
        const emptySnap = captureObservation(makeHost(emptyDisplay), [], readyConfig([]));
        assert.ok(emptySnap !== null);
        assert.equal(emptySnap.outputs.length, 0);
        assert.equal(buildReport(emptySnap, [], RETAINED_OP, 0), null);
    });

    it("normalizes a partial geometry pair and rejects non-null invalid scales", () => {
        const manager = new FakeManager();
        const good = new FakeWindow(951, 0, manager.workspace);
        good.monitor = 0;
        const other = new FakeWindow(952, 0, manager.workspace);
        other.monitor = 1;
        const display = new FakeDisplay(manager, [good, other], 2, good);
        const partial = captureObservation(makeHost(display), [], readyConfig(["DP-1", "HDMI-1"]));
        assert.ok(partial !== null);
        const partialRow = partial.outputs[1];
        assert.ok(partialRow !== undefined);
        Object.assign(partialRow, { full: null });
        const parsed = parsedReport(buildReport(partial, [], RETAINED_OP, 0));
        const screens = parsed.screens as Array<Record<string, unknown>>;
        // Partial pair normalizes to both-null (protocol topology gate)
        // while the real scale rides and inventory stays complete.
        assert.equal(screens[1]?.full, null);
        assert.equal(screens[1]?.work, null);
        assert.equal(screens[1]?.complete, false);
        assert.equal(screens[1]?.scale, 1);
        assert.equal(parsed.complete, true);
        for (const badScale of [Number.NaN, Number.POSITIVE_INFINITY, 0, -1, undefined]) {
            const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1", "HDMI-1"]));
            assert.ok(snap !== null);
            const row = snap.outputs[1];
            assert.ok(row !== undefined);
            Object.assign(row, { scale: badScale });
            assert.equal(buildReport(snap, [], RETAINED_OP, 0), null, `scale ${String(badScale)} must refuse`);
        }
    });

    it("holds only the screen with invalid monitor/work bounds and recovers when valid again", () => {
        const manager = new FakeManager();
        const good = new FakeWindow(961, 0, manager.workspace);
        good.monitor = 0;
        const other = new FakeWindow(962, 0, manager.workspace);
        other.monitor = 1;
        const display = new FakeDisplay(manager, [good, other], 2, good);
        const origGeometry = display.get_monitor_geometry.bind(display);
        const origWorkArea = manager.workspace.get_work_area_for_monitor.bind(manager.workspace);
        const captureParsed = (): Record<string, unknown> => {
            const snap = captureObservation(makeHost(display), [], readyConfig(["DP-1", "HDMI-1"]));
            assert.ok(snap !== null);
            return parsedReport(buildReport(snap, [], RETAINED_OP, 0));
        };
        const assertHeld = (parsed: Record<string, unknown>, label: string): void => {
            const screens = parsed.screens as Array<Record<string, unknown>>;
            // Bad screen holds as both-null + complete=false (the
            // existing unreadable-geometry hold); the neighbour and
            // the window inventory ride untouched.
            assert.equal(screens[1]?.full, null, label);
            assert.equal(screens[1]?.work, null, label);
            assert.equal(screens[1]?.complete, false, label);
            assert.equal(screens[1]?.scale, 1, label);
            assert.deepEqual(screens[0]?.full, [0, 0, 1920, 1080], label);
            assert.deepEqual(screens[0]?.work, [0, 0, 1920, 1040], label);
            assert.equal(screens[0]?.complete, true, label);
            assert.equal(parsed.complete, true, label);
            const wins = (parsed.windows as Array<Record<string, unknown>>).map((w) => w.win).sort();
            assert.deepEqual(wins, ["961", "962"], label);
        };
        const badFulls = [
            { x: 1920, y: 0, width: 0, height: 1080 },
            { x: 1920, y: 0, width: 1920, height: -5 },
            { x: 1920, y: 0, width: 20000, height: 1080 },
            { x: 30000, y: 0, width: 5000, height: 1080 },
            { x: 1920, y: 0, width: 1920.5, height: 1080 },
        ];
        for (const bad of badFulls) {
            display.get_monitor_geometry = (m: number) => m === 1 ? bad : origGeometry(m);
            assertHeld(captureParsed(), `full ${JSON.stringify(bad)}`);
        }
        display.get_monitor_geometry = origGeometry;
        const badWorks = [
            { x: 0, y: 0, width: 1920, height: 0 },
            { x: 0, y: 30000, width: 1920, height: 5000 },
        ];
        for (const bad of badWorks) {
            manager.workspace.get_work_area_for_monitor = (m: number) => m === 1 ? bad : origWorkArea(m);
            assertHeld(captureParsed(), `work ${JSON.stringify(bad)}`);
        }
        manager.workspace.get_work_area_for_monitor = origWorkArea;
        // Recovery: valid bounds again ride complete next capture.
        const recovered = captureParsed();
        const screens = recovered.screens as Array<Record<string, unknown>>;
        assert.deepEqual(screens[1]?.full, [1920, 0, 1920, 1080]);
        assert.deepEqual(screens[1]?.work, [0, 0, 1920, 1040]);
        assert.equal(screens[1]?.complete, true);
    });
});
