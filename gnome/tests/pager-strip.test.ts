// Offline behaviour of the GNOME pager strip against recording
// fakes mirroring GNOME 48+ St.DrawingArea (repaint with a Cairo
// context, queue_repaint emitting synchronously when sized,
// mapped/allocation/theme-node surface) inside a menu-less
// PanelMenu.Button. Layout comes from the real pager-layout
// module; clicks must resolve the painted stamp through the
// host bound proof and submit sink, never an ordinal.
import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WorldPresentation, WorldPresentationPagerOutput } from "../../ts/world-client/src/index";
import { GnomePagerStrip, gnomePagerStripReady, PAGER_STRIP_ROLE, type GnomePagerStripOptions } from "../src/pager-strip";
import { buildPagerLayout, PAGER_CELL_WIDTH, PAGER_HEIGHT, PAGER_SEPARATOR_GAP } from "../src/pager-layout";
import type { PagerWorkspaceSelectionEntry } from "../src/pager";
import type { OmnitilerLogger } from "../src/log";
import { gjsFake } from "./gjs/state";
import { __fireSessionUpdated, __installShellPanelSessionHandler, __resetMain, __sessionHandlerCount, __setActivitiesContainer, __setPagerSurfacePresent, __setSessionPanel, panel, sessionMode } from "./gjs/main";
import { __fireTrackedWindowsChanged, __resetShellTracker, __setWindowApp } from "./gjs/Shell";
import { pagerStripHost } from "../src/shell-host";
import { Bin, DrawingArea, Icon, Widget, type CairoContext } from "./gjs/St";
import ClutterFake from "./gjs/Clutter";
import type { ShellAppLike } from "gi://Shell";
import type { RuntimeState } from "../src/runtime-state";

type PagerWorkspace = WorldPresentationPagerOutput["workspaces"][number];

function ws(
    partial: Partial<PagerWorkspace> & { id: string },
): PagerWorkspace {
    return {
        ordinal: 1,
        label: partial.id,
        current: false,
        occupied: false,
        containsFocused: false,
        trailing: false,
        windows: [],
        ...partial,
    };
}

// Fake Shell.App modelling shell-app.c create_icon_texture: the
// returned St.Icon starts with the app's current icon at the
// requested size, and the SYNC_CREATE binding pushes later app
// icon changes into every created actor's gicon.
class FakeApp {
    iconValue: unknown;
    private readonly bound: Icon[] = [];

    constructor(icon: unknown, private readonly backed = false) {
        this.iconValue = icon;
    }

    get icon(): unknown {
        return this.iconValue;
    }

    is_window_backed(): boolean {
        return this.backed;
    }

    create_icon_texture(size: number): Icon {
        const actor = new Icon({ gicon: this.iconValue, icon_size: size });
        this.bound.push(actor);
        return actor;
    }

    setIcon(icon: unknown): void {
        this.iconValue = icon;
        for (const actor of this.bound) {
            actor.gicon = icon;
        }
    }
}

interface StripRig {
    readonly strip: GnomePagerStrip;
    readonly submitted: PagerWorkspaceSelectionEntry[];
    readonly warns: string[];
    readonly bound: Set<string>;
    readonly generation: { value: number };
    readonly primary: { value: string | undefined };
    readonly accept: { value: boolean };
    readonly calls: { bound: number; geometries: number; primary: number; icon: number };
    readonly apps: Map<string, FakeApp | null>;
    trackedHandler: (() => void) | null;
    trackedUnsubscribed: number;
}

const OUT_A = "HDMI-A-1";
const OUT_B = "DP-1";

function boundKey(out: string, wsId: string): string {
    return `${out}\u0000${wsId}`;
}

function makeStrip(overrides: Partial<GnomePagerStripOptions> = {}): StripRig {
    const submitted: PagerWorkspaceSelectionEntry[] = [];
    const warns: string[] = [];
    const bound = new Set<string>();
    const generation = { value: 0 };
    const primary: { value: string | undefined } = { value: OUT_A };
    const accept = { value: true };
    const calls = { bound: 0, geometries: 0, primary: 0, icon: 0 };
    const apps = new Map<string, FakeApp | null>();
    const rig: { trackedHandler: (() => void) | null; trackedUnsubscribed: number } = {
        trackedHandler: null,
        trackedUnsubscribed: 0,
    };
    const logger = {
        debug: (): void => undefined,
        info: (): void => undefined,
        warn: (message: string): void => { warns.push(message); },
        error: (): void => undefined,
    } as unknown as OmnitilerLogger;
    const strip = new GnomePagerStrip({
        logger,
        workspaceBound: (out: string, wsId: string): boolean => {
            calls.bound += 1;
            return bound.has(boundKey(out, wsId));
        },
        onWorkspaceActivate: (entry: PagerWorkspaceSelectionEntry): boolean => {
            submitted.push(entry);
            return accept.value;
        },
        generation: (): number => generation.value,
        outputGeometries: (): ReadonlyMap<string, { x: number; y: number; w: number; h: number }> => {
            calls.geometries += 1;
            return new Map([
                [OUT_A, { x: 0, y: 0, w: 1280, h: 720 }],
                [OUT_B, { x: 1280, y: 0, w: 1920, h: 1080 }],
            ]);
        },
        primaryOutput: (): string | undefined => {
            calls.primary += 1;
            return primary.value;
        },
        iconAppForWindow: (winId: string): ShellAppLike | null => {
            calls.icon += 1;
            const app = apps.get(winId);
            return app === undefined || app === null ? null : (app as unknown as ShellAppLike);
        },
        onTrackedWindowsChanged: (handler: () => void): (() => void) | null => {
            rig.trackedHandler = handler;
            return (): void => {
                rig.trackedUnsubscribed += 1;
            };
        },
        ...overrides,
    });
    return {
        strip, submitted, warns, bound, generation, primary, accept, calls, apps,
        get trackedHandler(): (() => void) | null {
            return rig.trackedHandler;
        },
        set trackedHandler(handler: (() => void) | null) {
            rig.trackedHandler = handler;
        },
        get trackedUnsubscribed(): number {
            return rig.trackedUnsubscribed;
        },
        set trackedUnsubscribed(value: number) {
            rig.trackedUnsubscribed = value;
        },
    };
}

function resetStrip(): void {
    gjsFake.reset();
    __resetMain();
    __resetShellTracker();
    __setPagerSurfacePresent(true);
    DrawingArea.instances.length = 0;
    Widget.instances.length = 0;
    Icon.instances.length = 0;
}

// Install the fake St.ThemeContext singleton at a live factor;
// flip `scale_factor` and fireChanged() to model a Shell scale
// change through production entry points.
function installThemeContext(factor: number): {
    scale_factor: number;
    fireChanged(): void;
    handlerCount(): number;
} {
    const handlers = new Map<number, () => void>();
    let nextId = 1;
    const context = {
        scale_factor: factor,
        connect(_signal: string, callback: () => void): number {
            const id = nextId;
            nextId += 1;
            handlers.set(id, callback);
            return id;
        },
        disconnect(id: number): void {
            handlers.delete(id);
        },
        fireChanged(): void {
            for (const callback of [...handlers.values()]) {
                callback();
            }
        },
        handlerCount(): number {
            return handlers.size;
        },
    };
    gjsFake.themeContext = context;
    return context;
}

function installActivities(visible: boolean): Widget {
    const container = new Widget();
    container.visible = visible;
    __setActivitiesContainer(container);
    return container;
}

interface StripButtonLike {
    container: { visible: boolean; showCalls: number; hideCalls: number; destroyed: boolean };
    visible: boolean;
    hideCalls: number;
    destroyed: boolean;
    destroy(): void;
}

function buttonOf(strip: GnomePagerStrip): StripButtonLike {
    const button = (strip as unknown as { button: StripButtonLike | null }).button;
    assert.ok(button !== null, "strip button missing");
    return button;
}

class ThrowingContainer {
    visible = true;
    showCalls = 0;
    hideCalls = 0;
    failHide = false;
    failShow = false;

    show(): void {
        this.showCalls += 1;
        if (this.failShow) {
            throw new Error("activities show failed");
        }
        this.visible = true;
    }

    hide(): void {
        this.hideCalls += 1;
        this.visible = false;
        if (this.failHide) {
            throw new Error("activities hide failed");
        }
    }
}

function areaOf(strip: GnomePagerStrip): DrawingArea {
    void strip;
    const area = DrawingArea.instances[0];
    assert.ok(area !== undefined, "base drawing area missing");
    return area;
}

function topOf(strip: GnomePagerStrip): DrawingArea {
    void strip;
    const area = DrawingArea.instances[1];
    assert.ok(area !== undefined, "top drawing area missing");
    return area;
}

function viewportOf(strip: GnomePagerStrip): Widget {
    const viewport = (strip as unknown as { viewport: Widget | null }).viewport;
    assert.ok(viewport !== null, "strip viewport missing");
    return viewport;
}

// Miniature boxes are FixedLayout Widgets between the layers.
function binsOf(strip: GnomePagerStrip): Widget[] {
    return viewportOf(strip).children.filter(
        (child): child is Widget => child instanceof Widget && !(child instanceof DrawingArea),
    );
}

function layersOf(area: DrawingArea): DrawingArea[] {
    const container = area.parent as Widget;
    return container.children.filter((child): child is DrawingArea => child instanceof DrawingArea);
}

function holdPaint(area: DrawingArea, hold: boolean): void {
    for (const layer of layersOf(area)) {
        layer.holdRepaint = hold;
    }
}

function flushPaint(area: DrawingArea): void {
    for (const layer of layersOf(area)) {
        layer.queue_repaint();
    }
}

function surfaceOf(strip: GnomePagerStrip): Widget {
    const surface = viewportOf(strip).parent as Widget;
    assert.ok(surface instanceof Widget, "strip surface missing");
    return surface;
}

// Clutter composed visual rect for a StIcon actor: the actual
// side is the requested icon_size property times the live
// theme factor (51.2 st-icon.c st_icon_update_icon_size: prop
// x scale), then the actor's own scale transform applies;
// allocation origin plus pivot*(1-scale) offset
// (clutter-actor.c pivot transform). Zero pivot composes to
// the fixed origin exactly.
function composedIconRect(icon: Icon): [number, number, number, number] {
    const requested = typeof icon.params["icon_size"] === "number" ? icon.params["icon_size"] : 16;
    const factor = gjsFake.themeContext?.scale_factor ?? 1;
    const actualSide = requested * factor;
    return [
        icon.positionX + icon.pivotX * actualSide * (1 - icon.scaleX),
        icon.positionY + icon.pivotY * actualSide * (1 - icon.scaleY),
        actualSide * icon.scaleX,
        actualSide * icon.scaleY,
    ];
}

function attachMapped(rig: StripRig): DrawingArea {
    assert.equal(rig.strip.attach(), true);
    const area = areaOf(rig.strip);
    // Map through the outer surface, as the panel does: mapped
    // propagates surface -> viewport -> layers in the fake.
    surfaceOf(rig.strip).setMapped(true);
    return area;
}

function presentation(
    rows: WorldPresentationPagerOutput[],
    rev = "101",
    foreground = "",
): WorldPresentation {
    return { pager: rows, rev, foreground } as unknown as WorldPresentation;
}

function twoOutputRows(focusedWindow = false): WorldPresentationPagerOutput[] {
    return [
        {
            out: OUT_A,
            workspaces: [
                ws({
                    id: "ws-a", ordinal: 1, label: "1", current: true, occupied: true,
                    containsFocused: focusedWindow,
                    windows: focusedWindow ? [{ win: "win-9", frame: [0, 0, 1280, 720] }] : [],
                }),
                ws({ id: "ws-b", ordinal: 2, label: "2", occupied: true }),
            ],
        },
        {
            out: OUT_B,
            workspaces: [ws({ id: "ws-c", ordinal: 1, label: "1" })],
        },
    ];
}

function bindAll(rig: StripRig): void {
    rig.bound.add(boundKey(OUT_A, "ws-a"));
    rig.bound.add(boundKey(OUT_A, "ws-b"));
    rig.bound.add(boundKey(OUT_B, "ws-c"));
}

// The container is sized exactly to the layout, so painted
// offsets are zero and stage coords map 1:1 through the
// container transform (plus the container's stage origin).
function pressCell(area: DrawingArea, index: number, button = 1): void {
    const container = area.parent as Widget;
    const x = container.stageX + index * PAGER_CELL_WIDTH + 10;
    const y = container.stageY + 10;
    container.fire("button-press-event", container, { get_button: (): number => button, get_coords: (): [number, number] => [x, y] });
}

function callsOf(cr: CairoContext, op: string): Array<readonly unknown[]> {
    return cr.calls.filter((call) => call.op === op).map((call) => call.args);
}

describe("gnome pager strip", () => {
    it("attaches one menu-less button on the left under its own role", () => {
        resetStrip();
        assert.equal(gnomePagerStripReady(), true);
        const rig = makeStrip();
        assert.equal(rig.strip.attach(), true);
        assert.equal(rig.strip.ready, true);
        assert.deepEqual(gjsFake.pagerPanelAdds, [
            { role: PAGER_STRIP_ROLE, position: 0, box: "left" },
        ]);
        assert.equal(PAGER_STRIP_ROLE, "omnitiler-pager-strip");
        // Button -> outer Bin surface -> centred FixedLayout
        // viewport -> two Cairo layers (base + top).
        assert.equal(DrawingArea.instances.length, 2);
        const button = (rig.strip as unknown as { button: { dontCreateMenu: boolean; menu: unknown; children: unknown[]; track_hover: boolean } | null }).button;
        assert.ok(button !== null);
        assert.equal(button.dontCreateMenu, true);
        assert.equal(button.track_hover, false, "strip button must not track hover (no whole-button hover pill)");
        assert.equal(button.menu, null);
        assert.equal(button.children.length, 1);
        const surface = button.children[0] as Widget;
        assert.ok(surface instanceof Bin, "outer surface must be the panel-allocated Bin");
        const viewport = viewportOf(rig.strip);
        assert.deepEqual(surface.children, [viewport]);
        assert.equal(viewport.reactive, true);
        assert.ok(viewport.params["layout_manager"] !== undefined, "fixed layout manager missing");
        assert.equal(viewport.params["x_expand"], false);
        assert.equal(viewport.params["y_expand"], false);
        assert.equal(viewport.params["clip_to_allocation"], true);
        assert.deepEqual(viewport.children, [areaOf(rig.strip), topOf(rig.strip)]);
        assert.equal(areaOf(rig.strip).reactive, false);
        assert.equal(topOf(rig.strip).reactive, false);
        assert.equal(rig.trackedHandler !== null, true);
        // Second attach is a no-op re-report, never a new actor.
        assert.equal(rig.strip.attach(), true);
        assert.equal(gjsFake.pagerButtonsCreated, 1);
        assert.equal(DrawingArea.instances.length, 2);
        rig.strip.dispose();
        assert.equal(rig.trackedUnsubscribed, 1);
    });

    it("refuses attach without the panel surface or with a broken DrawingArea, creating nothing", () => {
        resetStrip();
        __setPagerSurfacePresent(false);
        assert.equal(gnomePagerStripReady(), false);
        const absent = makeStrip();
        assert.equal(absent.strip.attach(), false);
        assert.equal(absent.strip.ready, false);
        assert.equal(DrawingArea.instances.length, 0);
        assert.equal(gjsFake.pagerPanelAdds.length, 0);
        absent.strip.dispose();

        resetStrip();
        gjsFake.drawingAreaThrows = true;
        const broken = makeStrip();
        assert.equal(broken.strip.attach(), false);
        assert.equal(broken.strip.ready, false);
        // The button was created but never registered, and its
        // destroy ran during cleanup: no panel role survives.
        assert.equal(gjsFake.pagerPanelAdds.length, 0);
        assert.equal(panel.statusArea[PAGER_STRIP_ROLE], undefined);
        broken.strip.dispose();
    });

    it("mounts on a late attach once the panel surface appears and detaches terminally on dispose", () => {
        resetStrip();
        __setPagerSurfacePresent(false);
        const rig = makeStrip();
        assert.equal(rig.strip.attach(), false);
        assert.equal(rig.strip.ready, false);
        // A fresh attach after the surface appears mounts for
        // real; readiness tracks the mount from that point.
        __setPagerSurfacePresent(true);
        assert.equal(rig.strip.attach(), true);
        assert.equal(rig.strip.ready, true);
        assert.deepEqual(gjsFake.pagerPanelAdds, [
            { role: PAGER_STRIP_ROLE, position: 0, box: "left" },
        ]);
        // Dispose is the terminal detach within this lifetime.
        rig.strip.dispose();
        assert.equal(rig.strip.ready, false);
        assert.equal(rig.strip.attach(), false);
    });

    it("paints accent current cell, dimmed focused fill under a full border, separators and haloed numbers from layout", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        const top = topOf(rig.strip);
        rig.strip.setHighlightStyle("#ff0000");
        rig.strip.updatePresentation(presentation(twoOutputRows(true), "101", "win-9"));
        assert.equal(area.contexts.length, 1);
        assert.equal(top.contexts.length, 1);
        const cr = area.contexts[0] as CairoContext;
        const topCr = top.contexts[0] as CairoContext;
        // Layers are sized exactly to the layout inside the
        // viewport: paints use no centring translate at all.
        assert.equal(callsOf(cr, "translate").length, 0);
        assert.equal(callsOf(topCr, "translate").length, 0);
        assert.equal(area.widthValue, 3 * PAGER_CELL_WIDTH + PAGER_SEPARATOR_GAP);
        assert.equal(area.heightValue, PAGER_HEIGHT);
        assert.equal(viewportOf(rig.strip).setWidthCalls.length, 0);
        assert.equal(viewportOf(rig.strip).setHeightCalls.length, 0);
        assert.equal(viewportOf(rig.strip).setPositionCalls.length, 0);
        // Current cell fill is the theme-node accent (17, 34, 204
        // over 255), independent of the red highlight override,
        // resolved through the inline accent property style on
        // the base layer only.
        assert.equal(area.style, "-omnitiler-accent-color: -st-accent-color;");
        assert.ok(area.themeColorQueries.includes("-omnitiler-accent-color"));
        const accentAt = cr.calls.findIndex(
            (call) => call.op === "setSourceRGBA"
                && call.args[0] === 17 / 255 && call.args[1] === 34 / 255 && call.args[2] === 204 / 255,
        );
        assert.ok(accentAt >= 0, "accent fill missing");
        const accentRect = cr.calls.slice(accentAt + 1).find((call) => call.op === "rectangle");
        assert.deepEqual(accentRect?.args, [1, 1, PAGER_CELL_WIDTH - 2, PAGER_HEIGHT - 2]);
        // Base paints no miniature boxes and no numbers: those
        // live in the bins and the top layer respectively.
        assert.equal(callsOf(cr, "showText").length, 0);
        assert.deepEqual(callsOf(cr, "rectangle"), [[1, 1, PAGER_CELL_WIDTH - 2, PAGER_HEIGHT - 2]]);
        const expectedLayout = buildPagerLayout(
            twoOutputRows(true),
            "win-9",
            new Map([
                [OUT_A, { x: 0, y: 0, w: 1280, h: 720 }],
                [OUT_B, { x: 1280, y: 0, w: 1920, h: 1080 }],
            ]),
            OUT_A,
        );
        const expectedMini = expectedLayout.cells[0]?.miniatures[0];
        assert.ok(expectedMini !== undefined, "layout focused miniature missing");
        assert.equal(expectedMini.focused, true);
        assert.deepEqual([expectedMini.x, expectedMini.y, expectedMini.w, expectedMini.h], [1, 1, 46, 26]);
        // Focused miniature box is the bin's CSS: dimmed red fill
        // (255 at 0x66/255 = 102) under a full-strength red 1px
        // border, at exactly the layout rect. Highlight (red)
        // differs from the accent, so no box-shadow halo.
        const bins = binsOf(rig.strip);
        assert.equal(bins.length, 1);
        const bin = bins[0] as Widget;
        assert.deepEqual([bin.positionX, bin.positionY, bin.widthValue, bin.heightValue], [1, 1, 46, 26]);
        assert.equal(bin.style, "background-color: rgb(102, 0, 0); border: 1px solid rgb(255, 0, 0);");
        assert.equal(bin.reactive, false);
        // One rounded pill centred in the separator gap before
        // the second output group (gap x 96, centre 100, radius
        // 2, insets 4..24) on the base layer: capsule arcs plus a
        // fill, never a stroked line.
        assert.equal(callsOf(cr, "newPath").length, 1);
        assert.deepEqual(callsOf(cr, "arc"), [
            [100, 6, 2, Math.PI, 2 * Math.PI],
            [100, 22, 2, 0, Math.PI],
        ]);
        assert.ok(callsOf(cr, "moveTo").some((args) => args[0] === 98 && args[1] === 6));
        assert.equal(callsOf(cr, "stroke").length, 0);
        assert.equal(callsOf(cr, "setLineWidth").length, 0);
        assert.equal(callsOf(cr, "fill").length, 2, "pill fill plus current-cell fill");
        // Each workspace number verbatim from its layout ordinal
        // on the top layer: eight black halo copies plus the
        // final white glyph; no rectangles there.
        assert.deepEqual(
            callsOf(topCr, "showText").map((args) => args[0]),
            ["1", "2", "1"].flatMap((label) => Array<string>(9).fill(label)),
        );
        assert.equal(callsOf(topCr, "rectangle").length, 0);
        assert.equal(cr.disposedCount, 1);
        assert.equal(topCr.disposedCount, 1);
        rig.strip.dispose();
    });

    it("borders every miniature: unfocused gray pair, focused dim fill under a full border", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        attachMapped(rig);
        rig.strip.setHighlightStyle("#bd93f9");
        const rows: WorldPresentationPagerOutput[] = [
            {
                out: OUT_A,
                workspaces: [
                    ws({
                        id: "ws-a", ordinal: 1, label: "1", current: true, occupied: true,
                        containsFocused: true,
                        windows: [
                            { win: "win-9", frame: [0, 0, 640, 360] },
                            { win: "win-8", frame: [640, 360, 640, 360] },
                        ],
                    }),
                ],
            },
        ];
        rig.strip.updatePresentation(presentation(rows, "101", "win-9"));
        // Bins in layout order: focused top-left half gets the
        // dimmed #bd93f9 fill (76, 59, 100) under a full-strength
        // #bd93f9 1px border; unfocused bottom-right half gets
        // the gray pair (fill 168, border 215).
        const bins = binsOf(rig.strip);
        assert.equal(bins.length, 2);
        const [focusedBin, unfocusedBin] = bins as [Bin, Bin];
        assert.deepEqual(
            [focusedBin.positionX, focusedBin.positionY, focusedBin.widthValue, focusedBin.heightValue],
            [1, 1, 23, 13],
        );
        assert.equal(focusedBin.style, "background-color: rgb(76, 59, 100); border: 1px solid rgb(189, 147, 249);");
        assert.deepEqual(
            [unfocusedBin.positionX, unfocusedBin.positionY, unfocusedBin.widthValue, unfocusedBin.heightValue],
            [24, 14, 23, 13],
        );
        assert.equal(unfocusedBin.style, "background-color: rgb(168, 168, 168); border: 1px solid rgb(215, 215, 215);");
        rig.strip.dispose();
    });

    it("centres the bold number on the cell using real text extents, black halo first", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        void area;
        const cr = topOf(rig.strip).contexts[0] as CairoContext;
        // Bold face and size selected once (Sans, slant normal 0,
        // weight bold 1) before measuring any number, not per cell.
        assert.deepEqual(callsOf(cr, "setFontSize"), [[10]]);
        assert.deepEqual(callsOf(cr, "selectFontFace"), [["Sans", 0, 1]]);
        const fontAt = cr.calls.findIndex((call) => call.op === "selectFontFace");
        const firstMeasureAt = cr.calls.findIndex((call) => call.op === "textExtents");
        assert.ok(fontAt >= 0 && firstMeasureAt > fontAt);
        // The fake extents (xBearing 1, yBearing -8, width 6,
        // height 9 for a one-digit label) centre the ink box on
        // the cell: origin x = cellX + 24 - 1 - 3, y = 14 + 8 - 4.5.
        // The separator pill moveTo (98, 6) is the only other moveTo.
        const haloOffsets: Array<readonly [number, number]> = [
            [-1, 0], [1, 0], [0, -1], [0, 1],
            [-1, -1], [-1, 1], [1, -1], [1, 1],
        ];
        const expectedMoveTos: Array<readonly unknown[]> = [];
        for (const cellX of [0, PAGER_CELL_WIDTH, 2 * PAGER_CELL_WIDTH + PAGER_SEPARATOR_GAP]) {
            const originX = cellX + 20;
            for (const [dx, dy] of haloOffsets) {
                expectedMoveTos.push([originX + dx, 17.5 + dy]);
            }
            expectedMoveTos.push([originX, 17.5]);
        }
        assert.deepEqual(
            callsOf(cr, "moveTo").filter((args) => !(args[0] === 98 && args[1] === 6)),
            expectedMoveTos,
        );
        // First number's full call chunk: measured under the once-
        // selected bold face, eight black halo copies at the
        // offsets, then the final white glyph; no other colour
        // intervenes.
        const chunkStart = cr.calls.findIndex((call) => call.op === "textExtents");
        const chunkEnd = cr.calls.findIndex(
            (call, index) => index > chunkStart && call.op === "textExtents",
        );
        const chunk = cr.calls.slice(chunkStart, chunkEnd === -1 ? undefined : chunkEnd);
        const expectedChunk: Array<readonly unknown[]> = [
            ["textExtents", "1"],
            ["setSourceRGBA", 0, 0, 0, 1],
        ];
        for (const [dx, dy] of haloOffsets) {
            expectedChunk.push(["moveTo", 20 + dx, 17.5 + dy], ["showText", "1"]);
        }
        expectedChunk.push(["setSourceRGBA", 1, 1, 1, 1], ["moveTo", 20, 17.5], ["showText", "1"]);
        assert.deepEqual(
            chunk.map((call) => [call.op, ...call.args]),
            expectedChunk,
        );
        rig.strip.dispose();
    });

    it("keeps a focused miniature visible on the current cell when a dark highlight equals the accent, tiny included", () => {
        resetStrip();
        gjsFake.stripAccentColor = { red: 10, green: 10, blue: 20, alpha: 255 };
        const rig = makeStrip();
        bindAll(rig);
        attachMapped(rig);
        rig.strip.setHighlightStyle("#0a0a14");
        const focusedRow = (frame: [number, number, number, number]): WorldPresentationPagerOutput[] => [
            {
                out: OUT_A,
                workspaces: [
                    ws({
                        id: "ws-a", ordinal: 1, label: "1", current: true, occupied: true,
                        containsFocused: true,
                        windows: [{ win: "win-9", frame }],
                    }),
                ],
            },
        ];
        // Normal-size focused miniature on the current cell with
        // highlight equal to the accent: the bin CSS carries a
        // 1px foreground outer box-shadow halo outside the box,
        // so the near-black border stays visible on the equally
        // dark accent fill. Dim fill of (10,10,20) is (4,4,8).
        rig.strip.updatePresentation(presentation(focusedRow([0, 0, 1280, 720]), "101", "win-9"));
        let bins = binsOf(rig.strip);
        assert.equal(bins.length, 1);
        assert.deepEqual(
            [(bins[0] as Widget).positionX, (bins[0] as Widget).positionY, (bins[0] as Widget).widthValue, (bins[0] as Widget).heightValue],
            [1, 1, 46, 26],
        );
        assert.equal(
            (bins[0] as Widget).style,
            "background-color: rgb(4, 4, 8); border: 1px solid rgb(10, 10, 20); box-shadow: 0px 0px 0px 1px rgb(238, 238, 238);",
        );
        // Tiny focused 1x1 miniature: the bin is still 1x1 with
        // the same halo style (St shadows paint outside the box).
        rig.strip.updatePresentation(presentation(focusedRow([0, 0, 20, 20]), "102", "win-9"));
        bins = binsOf(rig.strip);
        assert.equal(bins.length, 1);
        assert.deepEqual([(bins[0] as Widget).widthValue, (bins[0] as Widget).heightValue], [1, 1]);
        assert.ok(((bins[0] as Widget).style ?? "").includes("box-shadow: 0px 0px 0px 1px rgb(238, 238, 238);"));
        assert.ok(((bins[0] as Widget).style ?? "").includes("border: 1px solid rgb(10, 10, 20);"));
        // Tiny unfocused 1x1 miniature: gray pair, no halo (halo
        // is focused/current/equal-highlight only).
        const tinyRows: WorldPresentationPagerOutput[] = [
            {
                out: OUT_A,
                workspaces: [
                    ws({
                        id: "ws-a", ordinal: 1, label: "1", current: true, occupied: true,
                        windows: [{ win: "win-8", frame: [0, 0, 20, 20] }],
                    }),
                ],
            },
        ];
        rig.strip.updatePresentation(presentation(tinyRows, "103", ""));
        bins = binsOf(rig.strip);
        assert.equal(bins.length, 1);
        assert.equal(
            (bins[0] as Widget).style,
            "background-color: rgb(168, 168, 168); border: 1px solid rgb(215, 215, 215);",
        );
        rig.strip.dispose();
    });

    it("does no geometry, proof, or paint work while unmapped, then processes the retained projection on remap", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        assert.equal(rig.strip.attach(), true);
        const area = areaOf(rig.strip);
        const container = viewportOf(rig.strip);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        assert.equal(rig.calls.geometries, 0);
        assert.equal(rig.calls.primary, 0);
        assert.equal(rig.calls.bound, 0);
        assert.equal(rig.calls.icon, 0);
        assert.equal(area.repaintRequests, 0);
        assert.equal(area.contexts.length, 0);
        container.setMapped(true);
        assert.ok(rig.calls.geometries > 0);
        assert.ok(rig.calls.bound > 0);
        assert.equal(area.contexts.length, 1);
        assert.equal(topOf(rig.strip).contexts.length, 1);
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        assert.equal(rig.submitted[0]?.ws, "ws-b");
        rig.strip.dispose();
    });

    it("arms clicks only after the layout paints; a newer pending layout replaces the older", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        assert.equal(rig.strip.attach(), true);
        const area = areaOf(rig.strip);
        viewportOf(rig.strip).setMapped(true);
        // Held repaints: queue_repaint cannot emit, so the
        // computed layout stays unpainted and presses are inert.
        holdPaint(area, true);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 0);
        // A second, pixel-different projection replaces the
        // pending stamp before any paint happens.
        const moved = twoOutputRows();
        (moved[0]?.workspaces[0] as PagerWorkspace).current = false;
        (moved[0]?.workspaces[1] as PagerWorkspace).current = true;
        rig.strip.updatePresentation(presentation(moved, "102"));
        holdPaint(area, false);
        flushPaint(area);
        assert.equal(area.contexts.length, 1);
        assert.equal(topOf(rig.strip).contexts.length, 1);
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        assert.equal(rig.submitted[0]?.rendererInput.rev, "102");
        rig.strip.dispose();
    });

    it("queues no repaint on identical appearance/layout and adopts identity-only respellings in place", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        assert.equal(area.contexts.length, 1);
        const requests = area.repaintRequests;
        // Same pixels, bumped revision: no repaint, and the
        // press stamps the newest revision.
        rig.strip.updatePresentation(presentation(twoOutputRows(), "102"));
        assert.equal(area.repaintRequests, requests);
        assert.equal(area.contexts.length, 1);
        pressCell(area, 1);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "102");
        // A binding flip under identical pixels re-arms inert
        // without repainting.
        rig.bound.delete(boundKey(OUT_A, "ws-b"));
        rig.strip.updatePresentation(presentation(twoOutputRows(), "103"));
        assert.equal(area.repaintRequests, requests);
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        // Identical highlight pushes never repaint; with no
        // focused rectangle a changed highlight paints nothing.
        rig.strip.setHighlightStyle("#123456");
        rig.strip.setHighlightStyle("#123456");
        rig.strip.setHighlightStyle("#654321");
        assert.equal(area.repaintRequests, requests);
        rig.strip.dispose();
    });

    it("restyles focused bins on a highlight change with no Cairo repaint", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        const top = topOf(rig.strip);
        rig.strip.setHighlightStyle("#ff0000");
        rig.strip.updatePresentation(presentation(twoOutputRows(true), "101", "win-9"));
        const requests = area.repaintRequests;
        const topRequests = top.repaintRequests;
        const contexts = area.contexts.length;
        const topContexts = top.contexts.length;
        rig.strip.setHighlightStyle("#00ff00");
        // Neither Cairo layer consumes the stored highlight
        // (the base accent is the native theme colour): the
        // change queues and paints nothing on either layer.
        assert.equal(area.repaintRequests, requests, "highlight queues no base repaint");
        assert.equal(top.repaintRequests, topRequests, "highlight queues no top repaint");
        assert.equal(area.contexts.length, contexts);
        assert.equal(top.contexts.length, topContexts);
        // The focused bin restyles in place: green border under
        // the dimmed green fill; no Cairo colour carries it.
        const bins = binsOf(rig.strip);
        assert.equal(bins.length, 1);
        assert.equal((bins[0] as Widget).style, "background-color: rgb(0, 102, 0); border: 1px solid rgb(0, 255, 0);");
        // The displayed stamp is untouched: presses still
        // carry its revision.
        pressCell(area, 1);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "101");
        rig.strip.setHighlightStyle("#00ff00");
        assert.equal(area.repaintRequests, requests, "identical highlight stays a no-op");
        assert.equal(top.repaintRequests, topRequests);
        rig.strip.dispose();
    });

    it("restyles bins for a highlight change while a stamp is pending, queueing no repaint", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        const top = topOf(rig.strip);
        rig.strip.setHighlightStyle("#ff0000");
        holdPaint(area, true);
        rig.strip.updatePresentation(presentation(twoOutputRows(true), "101", "win-9"));
        assert.equal(area.contexts.length, 0, "held repaint: stamp pending");
        const requests = area.repaintRequests;
        const topRequests = top.repaintRequests;
        rig.strip.setHighlightStyle("#00ff00");
        assert.equal(area.repaintRequests, requests, "pending highlight change queues no base repaint");
        assert.equal(top.repaintRequests, topRequests, "pending highlight change queues no top repaint");
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.equal(bin.style, "background-color: rgb(0, 102, 0); border: 1px solid rgb(0, 255, 0);", "pending layout bins restyle at once");
        holdPaint(area, false);
        flushPaint(area);
        pressCell(area, 1);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "101", "pending stamp promotes under its own revision");
        rig.strip.dispose();
    });

    it("refuses stale, uncanonical, and unbound presses fail-closed", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        // Generation moves after paint: the stamp retires.
        rig.generation.value = 7;
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 0);
        rig.generation.value = 0;
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        assert.deepEqual(rig.submitted[0], {
            op: "select-workspace",
            out: OUT_A,
            ws: "ws-b",
            rendererInput: { rev: "101", target: { kind: "workspace", out: OUT_A, ws: "ws-b" } },
        });
        // A pixel-different layout under a non-canonical revision
        // paints but arms nothing.
        const moved = twoOutputRows();
        (moved[0]?.workspaces[1] as PagerWorkspace).current = true;
        rig.strip.updatePresentation(presentation(moved, "rev-x"));
        pressCell(area, 0);
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        // Sink refusal is reported, never retried locally.
        rig.generation.value = 0;
        rig.strip.updatePresentation(presentation(twoOutputRows(), "104"));
        rig.accept.value = false;
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 2);
        assert.ok(rig.warns.some((message) => message.includes("event=pager-strip-activation-refused")));
        rig.strip.dispose();
    });

    it("keeps a PrimaryOnly static secondary single cell actionable while primary cells stay live", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        pressCell(area, 2);
        assert.equal(rig.submitted.length, 1, "static secondary selects");
        assert.equal(rig.submitted[0]?.out, OUT_B);
        assert.equal(rig.submitted[0]?.ws, "ws-c");
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 2);
        assert.equal(rig.submitted[1]?.out, OUT_A);
        // A fresh stamp re-arms the same cell through its own
        // identity.
        rig.strip.updatePresentation(presentation(twoOutputRows(), "102"));
        pressCell(area, 2);
        assert.equal(rig.submitted.length, 3);
        assert.equal(rig.submitted[2]?.out, OUT_B);
        assert.equal(rig.submitted[2]?.ws, "ws-c");
        rig.strip.dispose();
    });

    it("dispatches nothing for a press in the separator gap, and the cell after the gap still acts", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        const container = area.parent as Widget;
        // Gap spans layout x 96..104 (after the second cell of
        // the first group, before the second group's cell).
        for (const gapX of [96, 100, 103]) {
            container.fire("button-press-event", container, {
                get_button: (): number => 1,
                get_coords: (): [number, number] => [container.stageX + gapX, container.stageY + 10],
            });
            assert.equal(rig.submitted.length, 0, `gap press at x=${gapX} must not dispatch`);
        }
        pressCell(area, 2);
        assert.equal(rig.submitted.length, 1, "cell after the gap still acts");
        assert.equal(rig.submitted[0]?.out, OUT_B);
        assert.equal(rig.submitted[0]?.ws, "ws-c");
        rig.strip.dispose();
    });

    it("acts on single cells under PrimaryOnly with or without a primary proof", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        const singleRows: WorldPresentationPagerOutput[] = [
            {
                out: OUT_A,
                workspaces: [ws({ id: "ws-a", ordinal: 1, label: "1", current: true, occupied: true })],
            },
            {
                out: OUT_B,
                workspaces: [ws({ id: "ws-c", ordinal: 1, label: "1" })],
            },
        ];
        rig.strip.updatePresentation(presentation(singleRows, "101"));
        pressCell(area, 0);
        assert.equal(rig.submitted.length, 1, "proved primary singleton acts");
        assert.equal(rig.submitted[0]?.ws, "ws-a");
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 2, "secondary singleton acts");
        assert.equal(rig.submitted[1]?.ws, "ws-c");
        // With the primary unproved both singletons still act: a
        // click needs no primary proof, only a proved binding.
        rig.primary.value = undefined;
        rig.strip.updatePresentation(presentation(singleRows, "102"));
        pressCell(area, 0);
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 4, "both singletons act without a primary proof");
        // A multi-cell group acts the same, proved or not.
        rig.strip.updatePresentation(presentation(twoOutputRows(), "103"));
        pressCell(area, 1);
        assert.equal(rig.submitted.at(-1)?.ws, "ws-b");
        pressCell(area, 2);
        assert.equal(rig.submitted.length, 6);
        rig.strip.dispose();
    });

    it("never substitutes the stored highlight for a missing theme accent", () => {
        resetStrip();
        gjsFake.stripThemeColorMissing = true;
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.setHighlightStyle("#ff0000");
        rig.strip.updatePresentation(presentation(twoOutputRows(true), "101", "win-9"));
        const cr = area.contexts[0] as CairoContext;
        // Current cell falls back to the catalog colour
        // (#2a82da), while the focused miniature still uses red.
        const fallbackAt = cr.calls.findIndex(
            (call) => call.op === "setSourceRGBA"
                && call.args[0] === 42 / 255 && call.args[1] === 130 / 255 && call.args[2] === 218 / 255,
        );
        assert.ok(fallbackAt >= 0, "fallback accent fill missing");
        const fallbackRect = cr.calls.slice(fallbackAt + 1).find((call) => call.op === "rectangle");
        assert.deepEqual(fallbackRect?.args, [1, 1, PAGER_CELL_WIDTH - 2, PAGER_HEIGHT - 2]);
        // Focused miniature still uses the stored red highlight
        // in its bin CSS.
        const bins = binsOf(rig.strip);
        assert.equal(bins.length, 1);
        assert.equal((bins[0] as Widget).style, "background-color: rgb(102, 0, 0); border: 1px solid rgb(255, 0, 0);");
        rig.strip.dispose();
    });

    it("transforms stage coords at a nonzero origin and rejects failed transforms and non-primary buttons", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        const container = viewportOf(rig.strip);
        container.stageX = 100;
        container.stageY = 50;
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        assert.equal(rig.submitted[0]?.ws, "ws-b");
        // Non-primary buttons never dispatch, even at cell coords.
        pressCell(area, 1, 3);
        assert.equal(rig.submitted.length, 1);
        // A failed stage transform is inert even at cell coords.
        gjsFake.stripTransformFails = true;
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        rig.strip.dispose();
    });

    it("drops painted authority on unmap and restyles a hidden highlight change on remap", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.setHighlightStyle("#ff0000");
        rig.strip.updatePresentation(presentation(twoOutputRows(true), "101", "win-9"));
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        const container = viewportOf(rig.strip);
        container.setMapped(false);
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1, "stale painted stamp must not dispatch after unmap");
        const requestsAtUnmap = area.repaintRequests;
        const contextsAtUnmap = area.contexts.length;
        const topContextsAtUnmap = topOf(rig.strip).contexts.length;
        rig.strip.setHighlightStyle("#00ff00");
        assert.equal(area.repaintRequests, requestsAtUnmap, "no repaint work while unmapped");
        assert.equal(area.contexts.length, contextsAtUnmap);
        container.setMapped(true);
        // The remap restyles the focused bin with the hidden
        // highlight change and repaints both layers from the
        // retained projection (unmap dropped the buffers, so
        // no displayed-layer proof survives the edge).
        const bins = binsOf(rig.strip);
        assert.equal(bins.length, 1);
        assert.equal((bins[0] as Widget).style, "background-color: rgb(0, 102, 0); border: 1px solid rgb(0, 255, 0);");
        assert.ok(area.contexts.length > contextsAtUnmap, "remap repaints the base layer");
        assert.ok(topOf(rig.strip).contexts.length > topContextsAtUnmap, "remap repaints the top layer");
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 2);
        rig.strip.dispose();
    });

    it("fails closed on paint error: no armed stamp over a cleared buffer, disposed context", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        const moved = twoOutputRows();
        (moved[0]?.workspaces[1] as PagerWorkspace).current = true;
        gjsFake.stripCairoThrows = true;
        rig.strip.updatePresentation(presentation(moved, "102"));
        const failed = area.contexts.at(-1) as CairoContext;
        assert.ok(failed.disposedCount >= 1, "failed context must still be disposed");
        gjsFake.stripCairoThrows = false;
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1, "no stamp may dispatch after a failed paint");
        // The next valid (pixel-equivalent) update retries the
        // owed paint with no timer or self-queue loop, and arms
        // under its fresher revision.
        rig.strip.updatePresentation(presentation(moved, "103"));
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 2);
        assert.equal(rig.submitted[1]?.rendererInput.rev, "103");
        rig.strip.dispose();
    });

    it("clear retires every stamp and paints the empty strip; dispose removes role and handlers", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        rig.strip.clear();
        // The strip shrinks to zero width; no repaint emits at
        // zero width, so force a surface and flush to observe
        // the empty paint.
        assert.equal(area.setWidthCalls.at(-1), 0);
        assert.equal(topOf(rig.strip).setWidthCalls.at(-1), 0);
        for (const layer of layersOf(area)) {
            layer.set_size(3 * PAGER_CELL_WIDTH, PAGER_HEIGHT);
        }
        flushPaint(area);
        const cr = area.contexts.at(-1) as CairoContext;
        assert.equal(callsOf(cr, "rectangle").length, 0);
        assert.equal(callsOf(cr, "showText").length, 0);
        assert.equal(callsOf(topOf(rig.strip).contexts.at(-1) as CairoContext, "showText").length, 0);
        assert.equal(binsOf(rig.strip).length, 0);
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        const container = viewportOf(rig.strip);
        rig.strip.dispose();
        assert.equal(panel.statusArea[PAGER_STRIP_ROLE], undefined);
        assert.equal(area.handlerCount(), 0);
        assert.equal(topOf(rig.strip).handlerCount(), 0);
        assert.equal(container.handlerCount(), 0);
        const contexts = area.contexts.length;
        rig.strip.updatePresentation(presentation(twoOutputRows(), "105"));
        pressCell(area, 1);
        assert.equal(area.contexts.length, contexts);
        assert.equal(rig.submitted.length, 1);
        rig.strip.dispose();
    });

    it("opt-out hides the strip container (not its child), fences all work, and re-show repaints only the retained projection", () => {
        resetStrip();
        const activities = installActivities(true);
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        const button = buttonOf(rig.strip);
        rig.strip.setVisibility(false, false);
        // The container (Shell's padding actor) hides; the button
        // and DrawingArea visibility are untouched, the strip
        // stays attached under its role, and `ready` (the stable
        // nonOverlayPager verdict) does not move.
        assert.equal(button.container.visible, false);
        assert.equal(button.visible, true);
        assert.equal(button.hideCalls, 0);
        assert.equal(area.visible, true);
        assert.equal(rig.strip.ready, true);
        assert.equal(panel.statusArea[PAGER_STRIP_ROLE], button);
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1, "painted stamp must be fenced synchronously on opt-out");
        // Edges only: repeating the opted-out state (even with a
        // replacement flip) touches neither the strip container
        // nor Activities.
        const containerCallsAtOptOut = { show: button.container.showCalls, hide: button.container.hideCalls };
        rig.strip.setVisibility(false, true);
        rig.strip.setVisibility(false, false);
        assert.equal(button.container.showCalls, containerCallsAtOptOut.show);
        assert.equal(button.container.hideCalls, containerCallsAtOptOut.hide);
        const callsAtOptOut = { ...rig.calls };
        const contextsAtOptOut = area.contexts.length;
        const requestsAtOptOut = area.repaintRequests;
        rig.strip.updatePresentation(presentation(twoOutputRows(true), "102", "win-9"));
        rig.strip.setHighlightStyle("#00ff00");
        assert.deepEqual({ ...rig.calls }, callsAtOptOut, "no geometry/proof reads while opted out");
        assert.equal(area.contexts.length, contextsAtOptOut, "no paint while opted out");
        assert.equal(area.repaintRequests, requestsAtOptOut, "no repaint queued while opted out");
        rig.strip.setVisibility(true, false);
        assert.equal(button.container.visible, true);
        assert.equal(area.contexts.length, contextsAtOptOut + 1, "re-show paints the retained projection");
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 2);
        assert.equal(rig.submitted[1]?.rendererInput.rev, "102", "re-show uses the latest accepted state");
        rig.strip.dispose();
        assert.equal(activities.showCalls, 0);
        assert.equal(activities.hideCalls, 0);
    });

    it("opt-out fences a pending (unpainted) stamp and clear paints nothing while hidden", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        assert.equal(rig.strip.attach(), true);
        const area = areaOf(rig.strip);
        viewportOf(rig.strip).setMapped(true);
        holdPaint(area, true);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        assert.equal(area.contexts.length, 0, "held repaint: layout stays pending");
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 0);
        rig.strip.setVisibility(false, false);
        const requests = area.repaintRequests;
        rig.strip.clear();
        assert.equal(area.repaintRequests, requests, "clear does no repaint work while hidden");
        assert.equal(area.contexts.length, 0);
        holdPaint(area, false);
        rig.strip.setVisibility(true, false);
        // Re-show processes the cleared (empty) retained input:
        // zero width, so no paint emits until a surface exists.
        assert.equal(area.contexts.length, 0);
        for (const layer of layersOf(area)) {
            layer.set_size(3 * PAGER_CELL_WIDTH, PAGER_HEIGHT);
        }
        flushPaint(area);
        assert.equal(area.contexts.length, 1, "forced flush paints the empty strip");
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 0);
        rig.strip.dispose();
    });

    it("startup opt-out attaches hidden and hands-off, then enabling paints and replaces Activities", () => {
        resetStrip();
        const activities = installActivities(true);
        const rig = makeStrip({ enabled: false, replaceActivities: true });
        bindAll(rig);
        assert.equal(rig.strip.attach(), true);
        assert.equal(rig.strip.ready, true, "attach verdict holds while opted out");
        const button = buttonOf(rig.strip);
        assert.equal(button.container.visible, false);
        assert.equal(activities.visible, true, "replacement needs an enabled strip");
        assert.equal(activities.hideCalls, 0);
        const area = areaOf(rig.strip);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        assert.equal(rig.calls.geometries, 0);
        assert.equal(area.contexts.length, 0);
        rig.strip.setVisibility(true, true);
        assert.equal(button.container.visible, true);
        assert.equal(area.contexts.length, 1, "enabling processes the retained projection");
        assert.equal(activities.visible, false, "enabling with replacement hides Activities");
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        rig.strip.dispose();
        assert.equal(activities.visible, true, "dispose restores Activities");
    });

    it("replacement re-hides after Shell's own session handler, restores on opt-out, and disconnects on dispose", () => {
        resetStrip();
        const activities = installActivities(true);
        // Shell's panel handler connects (and runs) before the
        // extension exists, so it always fires first.
        __installShellPanelSessionHandler();
        const rig = makeStrip({ replaceActivities: true });
        assert.equal(rig.strip.attach(), true);
        assert.equal(activities.visible, false, "attach hides Activities");
        const showsAfterAttach = activities.showCalls;
        const hidesAfterAttach = activities.hideCalls;
        __setSessionPanel({ left: ["activities"], center: [], right: [] });
        __fireSessionUpdated();
        assert.equal(activities.showCalls, showsAfterAttach + 1, "Shell showed it for the mode first");
        assert.ok(activities.hideCalls > hidesAfterAttach, "strip re-hid it after Shell");
        assert.equal(activities.visible, false);
        const stripContainer = buttonOf(rig.strip).container;
        const containerCalls = { show: stripContainer.showCalls, hide: stripContainer.hideCalls };
        rig.strip.setVisibility(true, false);
        assert.equal(activities.visible, true, "replacement opt-out restores Activities");
        rig.strip.setVisibility(true, true);
        assert.equal(activities.visible, false);
        assert.equal(stripContainer.showCalls, containerCalls.show, "replacement-only edits never touch the strip container");
        assert.equal(stripContainer.hideCalls, containerCalls.hide);
        rig.strip.dispose();
        assert.equal(activities.visible, true, "dispose restores Activities");
        assert.equal(__sessionHandlerCount(), 1, "only Shell's handler remains connected");
        const showsAfterDispose = activities.showCalls;
        __fireSessionUpdated();
        assert.equal(activities.visible, true, "disposed strip never re-hides");
        assert.equal(activities.showCalls, showsAfterDispose + 1, "Shell's own show still lands");
    });

    it("Activities hidden while unlisted at opt-in: the first listed observation governs restore", () => {
        resetStrip();
        const activities = installActivities(false);
        __setSessionPanel({ left: [], center: [], right: [] });
        __installShellPanelSessionHandler();
        const rig = makeStrip({ replaceActivities: true });
        assert.equal(rig.strip.attach(), true);
        assert.equal(activities.visible, false);
        const hidesAtAttach = activities.hideCalls;
        rig.strip.setVisibility(true, false);
        assert.equal(activities.visible, false, "never positively visible: opt-out must not show it");
        assert.equal(activities.showCalls, 0);
        // Shell switches to a mode listing Activities and shows
        // the container; the strip (replacement back on) hides it
        // again. The unlisted observations above recorded
        // nothing, so this first listed observation - visible,
        // as Shell just showed it - is the one that governs.
        rig.strip.setVisibility(true, true);
        __setSessionPanel({ left: ["activities"], center: [], right: [] });
        __fireSessionUpdated();
        assert.equal(activities.visible, false, "strip re-hides after Shell's show");
        assert.ok(activities.hideCalls > hidesAtAttach);
        const showsAtHide = activities.showCalls;
        rig.strip.setVisibility(true, false);
        assert.equal(activities.visible, true, "opt-out restores the first listed observation");
        assert.equal(activities.showCalls, showsAtHide + 1);
        rig.strip.dispose();
        assert.equal(activities.showCalls, showsAtHide + 1, "dispose after restore does not show it again");
    });

    it("does not hide Activities when the session-mode connection cannot be established", () => {
        resetStrip();
        const activities = installActivities(true);
        const originalConnect = sessionMode.connect;
        sessionMode.connect = (): number => {
            throw new Error("session connect failed");
        };
        try {
            const rig = makeStrip({ replaceActivities: true });
            assert.equal(rig.strip.attach(), true);
            assert.equal(activities.visible, true, "no established handler, no hide");
            assert.equal(activities.hideCalls, 0);
            rig.strip.setVisibility(true, false);
            rig.strip.setVisibility(true, true);
            assert.equal(activities.visible, true);
            assert.equal(activities.hideCalls, 0);
            rig.strip.dispose();
            assert.equal(activities.showCalls, 0);
        } finally {
            sessionMode.connect = originalConnect;
        }
    });

    it("restore stands down while the session mode does not list Activities", () => {
        resetStrip();
        const activities = installActivities(true);
        __installShellPanelSessionHandler();
        const rig = makeStrip({ replaceActivities: true });
        assert.equal(rig.strip.attach(), true);
        assert.equal(activities.visible, false);
        __setSessionPanel({ left: [], center: ["dateMenu"], right: [] });
        __fireSessionUpdated();
        assert.equal(activities.visible, false, "Shell hid it and did not show it back");
        const shows = activities.showCalls;
        rig.strip.setVisibility(true, false);
        assert.equal(activities.visible, false, "mode without the role: restore must not show it");
        assert.equal(activities.showCalls, shows);
        __setSessionPanel({ left: ["activities"], center: [], right: [] });
        __fireSessionUpdated();
        assert.equal(activities.visible, true, "Shell's own show stands once the mode lists it");
        rig.strip.dispose();
        assert.equal(activities.visible, true);
    });

    it("a replaced Activities container is hidden/restored by current identity only; the stale actor is never touched", () => {
        resetStrip();
        const first = installActivities(true);
        __installShellPanelSessionHandler();
        const rig = makeStrip({ replaceActivities: true });
        assert.equal(rig.strip.attach(), true);
        assert.equal(first.visible, false);
        const firstShows = first.showCalls;
        const firstHides = first.hideCalls;
        const second = installActivities(true);
        __setSessionPanel({ left: ["activities"], center: [], right: [] });
        __fireSessionUpdated();
        assert.equal(second.visible, false, "replacement container hidden after Shell's update");
        assert.equal(first.showCalls, firstShows, "stale container never shown");
        assert.equal(first.hideCalls, firstHides, "stale container never re-hidden");
        rig.strip.setVisibility(true, false);
        assert.equal(second.visible, true);
        assert.equal(first.visible, false);
        assert.equal(first.showCalls, firstShows);
        rig.strip.dispose();
        assert.equal(first.showCalls, firstShows);
    });

    it("missing or malformed Activities actors are left untouched on every path", () => {
        resetStrip();
        const missing = makeStrip({ replaceActivities: true });
        assert.equal(missing.strip.attach(), true);
        __fireSessionUpdated();
        missing.strip.setVisibility(true, false);
        missing.strip.setVisibility(true, true);
        missing.strip.dispose();
        assert.equal(__sessionHandlerCount(), 0);

        resetStrip();
        __setActivitiesContainer({ visible: true });
        const malformed = makeStrip({ replaceActivities: true });
        assert.equal(malformed.strip.attach(), true);
        __fireSessionUpdated();
        malformed.strip.setVisibility(true, false);
        malformed.strip.dispose();
        assert.equal(__sessionHandlerCount(), 0);
    });

    it("attach failure never touches Activities and connects no session handler", () => {
        resetStrip();
        __setPagerSurfacePresent(false);
        const activities = installActivities(true);
        const rig = makeStrip({ replaceActivities: true });
        rig.strip.setVisibility(true, true);
        assert.equal(rig.strip.attach(), false);
        assert.equal(rig.strip.ready, false);
        assert.equal(activities.visible, true);
        assert.equal(activities.hideCalls, 0);
        assert.equal(__sessionHandlerCount(), 0);
        rig.strip.dispose();
        assert.equal(activities.showCalls, 0);

        resetStrip();
        const second = installActivities(true);
        gjsFake.drawingAreaThrows = true;
        const broken = makeStrip({ replaceActivities: true });
        assert.equal(broken.strip.attach(), false);
        assert.equal(second.visible, true);
        assert.equal(second.hideCalls, 0);
        assert.equal(__sessionHandlerCount(), 0);
        broken.strip.dispose();
        assert.equal(second.showCalls, 0);
    });

    it("throwing Activities hide/show never break attach, toggles, or dispose", () => {
        resetStrip();
        const container = new ThrowingContainer();
        container.failHide = true;
        __setActivitiesContainer(container);
        const rig = makeStrip({ replaceActivities: true });
        assert.equal(rig.strip.attach(), true, "hide failure is absorbed");
        assert.equal(container.visible, false, "the throwing hide still flipped visibility first");
        rig.strip.setVisibility(true, false);
        assert.equal(container.visible, true, "restore shows it again");
        rig.strip.dispose();

        resetStrip();
        const stubborn = new ThrowingContainer();
        __setActivitiesContainer(stubborn);
        const second = makeStrip({ replaceActivities: true });
        assert.equal(second.strip.attach(), true);
        assert.equal(stubborn.visible, false);
        stubborn.failShow = true;
        second.strip.setVisibility(true, false);
        second.strip.dispose();
        assert.equal(panel.statusArea[PAGER_STRIP_ROLE], undefined, "dispose completes despite the throwing show");
    });

    it("dispose restores Activities even when the strip button destroy throws", () => {
        resetStrip();
        const activities = installActivities(true);
        const rig = makeStrip({ replaceActivities: true });
        assert.equal(rig.strip.attach(), true);
        assert.equal(activities.visible, false);
        buttonOf(rig.strip).destroy = (): void => {
            throw new Error("button destroy failed");
        };
        rig.strip.dispose();
        assert.equal(activities.visible, true);
        assert.equal(__sessionHandlerCount(), 0);
        assert.equal(areaOf(rig.strip).handlerCount(), 0);
    });

    const iconRows = (
        frames: Array<[string, [number, number, number, number]]>,
        focusedWin = "",
    ): WorldPresentationPagerOutput[] => [
        {
            out: OUT_A,
            workspaces: [
                ws({
                    id: "ws-a", ordinal: 1, label: "1", current: true, occupied: true,
                    containsFocused: focusedWin !== "",
                    windows: frames.map(([win, frame]) => ({ win, frame })),
                }),
            ],
        },
    ];

    it("creates one 16px app icon per miniature slot at half opacity, centred on the icon rect", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const app = new FakeApp("icon-a");
        rig.apps.set("win-1", app);
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]], "win-1"), "101", "win-1"));
        assert.equal(rig.calls.icon, 1);
        const bins = binsOf(rig.strip);
        assert.equal(bins.length, 1);
        const bin = bins[0] as Widget;
        assert.equal(bin.children.length, 1);
        const icon = bin.children[0] as Icon;
        assert.equal(icon.gicon, "icon-a");
        assert.equal(icon.icon_size, 16);
        assert.equal(icon.opacityValue, 128);
        assert.deepEqual([icon.pivotX, icon.pivotY], [0, 0]);
        // Miniature (1,1,46,26): icon rect origin (16,6) in
        // layout coords, i.e. bin-relative (15,5), scale 1.
        assert.deepEqual([icon.positionX, icon.positionY], [15, 5]);
        assert.deepEqual([icon.scaleX, icon.scaleY], [1, 1]);
        assert.equal(icon.visible, true);
        // The app's own icon binding updates the actor in place
        // with no re-resolution and no new actor.
        app.setIcon("icon-a2");
        assert.equal(icon.gicon, "icon-a2");
        assert.equal(rig.calls.icon, 1);
        assert.equal(Icon.instances.length, 1);
        void area;
        rig.strip.dispose();
    });

    it("keeps CSS-only bins with unchanged geometry when no app resolves", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        attachMapped(rig);
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]], "win-1"), "101", "win-1"));
        assert.equal(rig.calls.icon, 1, "resolution attempted once per membership");
        const bins = binsOf(rig.strip);
        assert.equal(bins.length, 1);
        const bin = bins[0] as Widget;
        assert.deepEqual([bin.positionX, bin.positionY, bin.widthValue, bin.heightValue], [1, 1, 46, 26]);
        assert.equal(bin.children.length, 0);
        assert.equal(Icon.instances.length, 0);
        rig.strip.dispose();
    });

    it("host resolution rejects window-backed, icon-less, and unknown windows while subscribing to tracker changes", () => {
        resetStrip();
        const winObj = {
            get_compositor_private: (): unknown => ({ is_destroyed: (): boolean => false }),
        };
        const state = {
            liveIndex: new Map<string, unknown>([["win-1", winObj]]),
        } as unknown as RuntimeState;
        const host = pagerStripHost(state);
        // Unknown window id: no resolution.
        assert.equal(host.iconAppForWindow("win-9"), null);
        // Window-backed apps are the generic fallback class: rejected.
        __setWindowApp(winObj, new FakeApp("icon-x", true));
        assert.equal(host.iconAppForWindow("win-1"), null);
        // Null app icon: rejected (create_icon_texture would inject
        // the application-x-executable fallback).
        __setWindowApp(winObj, new FakeApp(null));
        assert.equal(host.iconAppForWindow("win-1"), null);
        // Untracked window (null app): rejected.
        __setWindowApp(winObj, null);
        assert.equal(host.iconAppForWindow("win-1"), null);
        // A real app resolves.
        const good = new FakeApp("icon-good");
        __setWindowApp(winObj, good);
        assert.equal(host.iconAppForWindow("win-1"), good as unknown as ShellAppLike);
        // Tracker subscription wires and unwires.
        let fired = 0;
        const unsubscribe = host.onTrackedWindowsChanged((): void => {
            fired += 1;
        });
        assert.ok(unsubscribe !== null);
        __fireTrackedWindowsChanged();
        assert.equal(fired, 1);
        (unsubscribe as () => void)();
        __fireTrackedWindowsChanged();
        assert.equal(fired, 1);
    });

    it("reuses the icon actor across drags, hiding it below the fit threshold and restoring it after", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        attachMapped(rig);
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 300, 720]]]), "100"));
        const bin = binsOf(rig.strip)[0] as Widget;
        const icon = bin.children[0] as Icon;
        assert.equal(icon.visible, false, "an icon starts hidden when the first frame is too small");
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "101"));
        assert.equal(icon.visible, true);
        assert.equal(rig.calls.icon, 1);
        // Drag: same window, narrower frame. Membership is
        // unchanged, so no re-resolution and no new actors; the
        // bin and icon follow the new miniature/icon rects.
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 640, 720]]]), "102"));
        assert.equal(rig.calls.icon, 1);
        assert.equal(Icon.instances.length, 1);
        assert.equal(binsOf(rig.strip)[0], bin);
        assert.equal(bin.children[0], icon);
        assert.deepEqual([bin.widthValue, bin.heightValue], [23, 26]);
        assert.deepEqual([icon.positionX, icon.positionY], [3, 5]);
        assert.equal(icon.visible, true);
        // Shrink below the fit threshold: icon rect null, actor
        // hidden but retained.
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 300, 720]]]), "103"));
        assert.equal(rig.calls.icon, 1);
        assert.equal(Icon.instances.length, 1);
        assert.equal(icon.destroyed, false);
        assert.equal(icon.visible, false);
        // Grow back: the same actor reappears.
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "104"));
        assert.equal(icon.visible, true);
        assert.deepEqual([icon.positionX, icon.positionY], [15, 5]);
        assert.equal(Icon.instances.length, 1);
        rig.strip.dispose();
    });

    it("replaces the slot icon when identical pixels arrive under a different window", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        rig.apps.set("win-2", new FakeApp("icon-b"));
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]], "win-1"), "101", "win-1"));
        const oldBin = binsOf(rig.strip)[0] as Widget;
        const oldIcon = oldBin.children[0] as Icon;
        const contexts = area.contexts.length;
        const requests = area.repaintRequests;
        const topRequests = topOf(rig.strip).repaintRequests;
        rig.strip.updatePresentation(presentation(iconRows([["win-2", [0, 0, 1280, 720]]], "win-2"), "102", "win-2"));
        // Same Cairo inputs, new window: neither layer consumes
        // miniature identity (the bins carry the artwork), so
        // no repaint happens - the new stamp adopts in place
        // under the new revision and the old slot is destroyed.
        assert.equal(area.contexts.length, contexts, "window identity reaches no Cairo layer");
        assert.equal(area.repaintRequests, requests);
        assert.equal(topOf(rig.strip).repaintRequests, topRequests);
        assert.equal(oldBin.destroyed, true);
        assert.equal(oldIcon.destroyed, true);
        const bins = binsOf(rig.strip);
        assert.equal(bins.length, 1);
        const bin = bins[0] as Widget;
        assert.deepEqual([bin.positionX, bin.positionY, bin.widthValue, bin.heightValue], [1, 1, 46, 26]);
        assert.equal((bin.children[0] as Icon).gicon, "icon-b");
        pressCell(area, 0);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "102");
        rig.strip.dispose();
    });

    it("re-resolves icons on tracked-windows-changed only while live, and revalidates on remap", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        attachMapped(rig);
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "101"));
        assert.equal(rig.calls.icon, 1);
        const bin = binsOf(rig.strip)[0] as Widget;
        const firstIcon = bin.children[0] as Icon;
        // Live: the tracker change re-resolves in place.
        rig.apps.set("win-1", new FakeApp("icon-b"));
        assert.ok(rig.trackedHandler !== null);
        (rig.trackedHandler as () => void)();
        assert.equal(rig.calls.icon, 2);
        assert.equal(firstIcon.destroyed, true);
        assert.equal(binsOf(rig.strip)[0], bin);
        assert.equal((bin.children[0] as Icon).gicon, "icon-b");
        // Hidden: no resolution work at all.
        const container = viewportOf(rig.strip);
        container.setMapped(false);
        rig.apps.set("win-1", new FakeApp("icon-c"));
        (rig.trackedHandler as () => void)();
        assert.equal(rig.calls.icon, 2);
        assert.equal(Icon.instances.length, 2);
        // Remap revalidates resolutions against the tracker.
        container.setMapped(true);
        assert.equal(rig.calls.icon, 3);
        assert.equal((bin.children[0] as Icon).gicon, "icon-c");
        rig.strip.dispose();
    });

    it("orders bins between the layers in layout order, letting a later icon-less bin occlude an earlier icon", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        attachMapped(rig);
        const rows = iconRows([
            ["win-1", [0, 0, 1280, 720]],
            ["win-2", [0, 0, 1280, 720]],
        ]);
        rig.strip.updatePresentation(presentation(rows, "101"));
        const container = viewportOf(rig.strip);
        const bins = binsOf(rig.strip);
        assert.equal(bins.length, 2);
        assert.deepEqual(container.children, [areaOf(rig.strip), bins[0], bins[1], topOf(rig.strip)]);
        assert.equal((bins[0] as Widget).children.length, 1, "first window keeps its icon");
        assert.equal((bins[1] as Widget).children.length, 0, "icon-less second window is CSS-only");
        // Swap the stacking order: bins reorder, actors retained.
        const swapped = iconRows([
            ["win-2", [0, 0, 1280, 720]],
            ["win-1", [0, 0, 1280, 720]],
        ]);
        rig.strip.updatePresentation(presentation(swapped, "102"));
        const reordered = binsOf(rig.strip);
        assert.deepEqual(reordered, [bins[1], bins[0]]);
        assert.deepEqual(container.children, [areaOf(rig.strip), bins[1], bins[0], topOf(rig.strip)]);
        assert.equal(rig.calls.icon, 2, "restacking does not resolve either window again");
        assert.equal(Icon.instances.length, 1);
        assert.equal((Icon.instances[0] as Icon).destroyed, false);
        rig.strip.dispose();
    });

    it("dispose destroys icon actors and bins and unsubscribes from the tracker", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        attachMapped(rig);
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "101"));
        const bin = binsOf(rig.strip)[0] as Widget;
        const icon = bin.children[0] as Icon;
        const container = viewportOf(rig.strip);
        const base = areaOf(rig.strip);
        const top = topOf(rig.strip);
        rig.strip.dispose();
        assert.equal(icon.destroyed, true);
        assert.equal(bin.destroyed, true);
        assert.equal(rig.trackedUnsubscribed, 1);
        assert.equal(container.handlerCount(), 0);
        assert.equal(base.handlerCount(), 0);
        assert.equal(top.handlerCount(), 0);
    });

    it("scales a sub-16 icon about the zero pivot onto the exact layout icon rect", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        attachMapped(rig);
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 640, 360]]]), "101"));
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.deepEqual([bin.positionX, bin.positionY, bin.widthValue, bin.heightValue], [1, 1, 23, 13]);
        assert.ok(bin.params["layout_manager"] !== undefined, "miniature must be a FixedLayout widget, not a Bin");
        const icon = bin.children[0] as Icon;
        assert.deepEqual([icon.pivotX, icon.pivotY], [0, 0]);
        assert.deepEqual([icon.scaleX, icon.scaleY], [9 / 16, 9 / 16]);
        // Layout truth: mini (1,1,23,13) -> icon rect side 9 at
        // (8,3). Composed (pivot/scale/allocation) rect inside
        // the bin is bin-relative (7,2,9,9), exact at sub-16.
        const expectedLayout = buildPagerLayout(
            iconRows([["win-1", [0, 0, 640, 360]]]),
            "",
            new Map([[OUT_A, { x: 0, y: 0, w: 1280, h: 720 }]]),
            OUT_A,
        );
        const mini = expectedLayout.cells[0]?.miniatures[0];
        assert.deepEqual(mini?.icon, { x: 8, y: 3, w: 9, h: 9 });
        assert.deepEqual(composedIconRect(icon), [7, 2, 9, 9]);
        rig.strip.dispose();
    });

    it("centres the layout in a taller panel allocation and clamps when the allocation is smaller", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        const viewport = viewportOf(rig.strip);
        // PanelMenu.ButtonBox allocates the surface the full
        // panel box; BinLayout centres the non-expanding
        // viewport (factor 0.5, floored, clamped to available:
        // clutter_actor_allocate_align_fill). A 320x40 surface
        // with a 144x28 layout puts the viewport origin at
        // (88, 6); presses transform against the viewport.
        viewport.stageX = 88;
        viewport.stageY = 6;
        pressCell(area, 1);
        assert.equal(rig.submitted.at(-1)?.ws, "ws-b");
        // Allocation smaller than the layout: origin clamps to
        // the surface origin and the viewport clips overflow.
        viewport.stageX = 0;
        viewport.stageY = 0;
        pressCell(area, 0);
        assert.equal(rig.submitted.at(-1)?.ws, "ws-a");
        assert.equal(rig.submitted.length, 2);
        assert.equal(viewport.params["clip_to_allocation"], true);
        rig.strip.dispose();
    });

    it("carries a completed layer proof across an equivalent revision and retries only the owed layer", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        const top = topOf(rig.strip);
        top.holdRepaint = true;
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        assert.equal(area.contexts.length, 1, "base painted");
        assert.equal(top.contexts.length, 0, "top held");
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 0, "partial paint arms nothing");
        const baseRequests = area.repaintRequests;
        const topRequests = top.repaintRequests;
        // Equivalent revision: the base layer already displays
        // this stamp's base inputs, so its proof carries without
        // a repaint; only the owed top is queued, and it still
        // cannot paint while held.
        rig.strip.updatePresentation(presentation(twoOutputRows(), "102"));
        assert.equal(area.contexts.length, 1, "completed base layer is not repainted under the new stamp");
        assert.equal(area.repaintRequests, baseRequests, "no base repaint queued for the carried layer");
        assert.equal(top.repaintRequests, topRequests + 1, "only the owed top layer is queued");
        assert.equal(top.contexts.length, 0, "top still held");
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 0);
        top.holdRepaint = false;
        top.queue_repaint();
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        assert.equal(rig.submitted[0]?.rendererInput.rev, "102");
        rig.strip.dispose();
    });

    it("pre-creates slots for clipped row windows so clip-in creates no actor", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        rig.apps.set("win-2", new FakeApp("icon-b"));
        attachMapped(rig);
        // win-2's frame sits wholly outside the 1280-wide monitor:
        // clipped out of the band, but still a row member.
        rig.strip.updatePresentation(presentation(iconRows([
            ["win-1", [0, 0, 1280, 720]],
            ["win-2", [2000, 0, 640, 360]],
        ]), "101"));
        assert.equal(binsOf(rig.strip).length, 1, "clipped window emits no miniature");
        assert.equal(rig.calls.icon, 2, "both row windows resolved once");
        assert.equal(Icon.instances.length, 2, "clipped slot's icon actor already exists");
        // Dragging win-2 into view emits its miniature from the
        // retained slot: no resolution, no new actor.
        rig.strip.updatePresentation(presentation(iconRows([
            ["win-1", [0, 0, 1280, 720]],
            ["win-2", [640, 360, 640, 360]],
        ]), "102"));
        assert.equal(binsOf(rig.strip).length, 2);
        assert.equal(rig.calls.icon, 2);
        assert.equal(Icon.instances.length, 2);
        assert.equal(((binsOf(rig.strip)[1] as Widget).children[0] as Icon).gicon, "icon-b");
        rig.strip.dispose();
    });

    it("refreshes miniature styles on a theme redraw, not on unchanged projections", () => {
        resetStrip();
        gjsFake.stripAccentColor = { red: 255, green: 0, blue: 0, alpha: 255 };
        const rig = makeStrip();
        bindAll(rig);
        attachMapped(rig);
        rig.strip.setHighlightStyle("#ff0000");
        const rows = iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        rig.strip.updatePresentation(presentation(rows, "101", "win-1"));
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.ok((bin.style ?? "").includes("box-shadow"), "highlight equals accent: halo present");
        // Accent changes underneath; an unchanged projection does
        // not reread the theme, so styles stay.
        gjsFake.stripAccentColor = { red: 0, green: 0, blue: 255, alpha: 255 };
        rig.strip.updatePresentation(presentation(rows, "102", "win-1"));
        assert.ok((bin.style ?? "").includes("box-shadow"), "no reread on unchanged projection");
        // Shell's theme change emits style-changed on the
        // styled base layer (which queues its own repaint);
        // that event refreshes miniature styles (halo gone:
        // the highlight no longer equals the accent).
        areaOf(rig.strip).emitStyleChanged();
        assert.equal(bin.style, "background-color: rgb(102, 0, 0); border: 1px solid rgb(255, 0, 0);");
        rig.strip.dispose();
    });

    it("refreshes miniature styles after an accent change while unmapped, on remap", () => {
        resetStrip();
        gjsFake.stripAccentColor = { red: 255, green: 0, blue: 0, alpha: 255 };
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.setHighlightStyle("#ff0000");
        const rows = iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        rig.strip.updatePresentation(presentation(rows, "101", "win-1"));
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.ok((bin.style ?? "").includes("box-shadow"), "highlight equals accent: halo present");
        // Unmapped: Shell defers the style recomputation to
        // the mapped edge, so no style-changed reaches the
        // strip while hidden.
        surfaceOf(rig.strip).setMapped(false);
        gjsFake.stripAccentColor = { red: 0, green: 0, blue: 255, alpha: 255 };
        area.emitStyleChanged();
        assert.ok((bin.style ?? "").includes("box-shadow"), "no restyle while unmapped");
        // Remap drops the cached palette before processing
        // the retained projection (halo gone: the highlight
        // no longer equals the accent).
        surfaceOf(rig.strip).setMapped(true);
        assert.equal(bin.style, "background-color: rgb(102, 0, 0); border: 1px solid rgb(255, 0, 0);");
        rig.strip.dispose();
    });

    it("refreshes miniature styles after an accent change while the pager is off, on re-show", () => {
        resetStrip();
        gjsFake.stripAccentColor = { red: 255, green: 0, blue: 0, alpha: 255 };
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.setHighlightStyle("#ff0000");
        const rows = iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        rig.strip.updatePresentation(presentation(rows, "101", "win-1"));
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.ok((bin.style ?? "").includes("box-shadow"), "highlight equals accent: halo present");
        rig.strip.setVisibility(false, false);
        gjsFake.stripAccentColor = { red: 0, green: 0, blue: 255, alpha: 255 };
        area.emitStyleChanged();
        assert.ok((bin.style ?? "").includes("box-shadow"), "no restyle while the pager is off");
        rig.strip.setVisibility(true, false);
        assert.equal(bin.style, "background-color: rgb(102, 0, 0); border: 1px solid rgb(255, 0, 0);");
        rig.strip.dispose();
    });

    it("refreshes miniature styles on an accent change while a stamp is pending", () => {
        resetStrip();
        gjsFake.stripAccentColor = { red: 255, green: 0, blue: 0, alpha: 255 };
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.setHighlightStyle("#ff0000");
        holdPaint(area, true);
        const rows = iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        rig.strip.updatePresentation(presentation(rows, "101", "win-1"));
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.ok((bin.style ?? "").includes("box-shadow"), "highlight equals accent: halo present");
        // The stamp is pending (its repaint is held): the
        // style-changed handler restyles from the pending
        // layout immediately, before any paint lands.
        gjsFake.stripAccentColor = { red: 0, green: 0, blue: 255, alpha: 255 };
        area.emitStyleChanged();
        assert.equal(bin.style, "background-color: rgb(102, 0, 0); border: 1px solid rgb(255, 0, 0);");
        holdPaint(area, false);
        flushPaint(area);
        assert.equal(bin.style, "background-color: rgb(102, 0, 0); border: 1px solid rgb(255, 0, 0);");
        rig.strip.dispose();
    });

    it("dispose disconnects the base style-changed handler", () => {
        resetStrip();
        gjsFake.stripAccentColor = { red: 255, green: 0, blue: 0, alpha: 255 };
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.setHighlightStyle("#ff0000");
        const rows = iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        rig.strip.updatePresentation(presentation(rows, "101", "win-1"));
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.ok((bin.style ?? "").includes("box-shadow"), "highlight equals accent: halo present");
        assert.equal(area.handlerCount(), 2, "repaint and style-changed handlers connected");
        rig.strip.dispose();
        assert.equal(area.handlerCount(), 0, "dispose disconnects both base handlers");
        gjsFake.stripAccentColor = { red: 0, green: 0, blue: 255, alpha: 255 };
        area.emitStyleChanged();
        assert.ok((bin.style ?? "").includes("box-shadow"), "disposed strip does not restyle");
    });

    it("destroys icon actors on unmap and opt-out while retaining boxes, recreating on show", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        attachMapped(rig);
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "101"));
        const bin = binsOf(rig.strip)[0] as Widget;
        const firstIcon = bin.children[0] as Icon;
        const surface = surfaceOf(rig.strip);
        surface.setMapped(false);
        assert.equal(firstIcon.destroyed, true, "unmap destroys the icon actor");
        assert.equal(bin.destroyed, false, "box retained");
        assert.deepEqual(binsOf(rig.strip), [bin], "box retained in the viewport");
        assert.equal(Icon.instances.length, 1);
        // No resolution or icon work while hidden.
        rig.apps.set("win-1", new FakeApp("icon-b"));
        assert.ok(rig.trackedHandler !== null);
        (rig.trackedHandler as () => void)();
        assert.equal(rig.calls.icon, 1);
        assert.equal(Icon.instances.length, 1);
        // Remap recreates the icon from the retained slot.
        surface.setMapped(true);
        const secondIcon = bin.children[0] as Icon;
        assert.equal(secondIcon.destroyed, false);
        assert.equal(secondIcon.gicon, "icon-b");
        assert.equal(Icon.instances.length, 2);
        // Opt-out destroys again; re-show recreates.
        rig.strip.setVisibility(false, false);
        assert.equal(secondIcon.destroyed, true);
        assert.equal(bin.destroyed, false);
        rig.strip.setVisibility(true, false);
        const thirdIcon = bin.children[0] as Icon;
        assert.equal(thirdIcon.destroyed, false);
        assert.equal(thirdIcon.gicon, "icon-b");
        assert.equal(Icon.instances.length, 3);
        rig.strip.dispose();
    });

    it("paints and hit-tests in actor units at theme factor 2 (CSS divides, Cairo and icons scale)", () => {
        resetStrip();
        installThemeContext(2);
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        const area = attachMapped(rig);
        const rows: WorldPresentationPagerOutput[] = [
            {
                out: OUT_A,
                workspaces: [
                    ws({
                        id: "ws-a", ordinal: 1, label: "1", current: true, occupied: true,
                        containsFocused: true,
                        windows: [{ win: "win-1", frame: [0, 0, 1280, 720] }],
                    }),
                    ws({ id: "ws-b", ordinal: 2, label: "2", occupied: true }),
                ],
            },
            { out: OUT_B, workspaces: [ws({ id: "ws-c", ordinal: 1, label: "1" })] },
        ];
        rig.strip.updatePresentation(presentation(rows, "101", "win-1"));
        // Strip and layers allocate at twice the base size.
        assert.equal(area.widthValue, (3 * PAGER_CELL_WIDTH + PAGER_SEPARATOR_GAP) * 2);
        assert.equal(area.heightValue, PAGER_HEIGHT * 2);
        // Separator pill arcs and number font scale in Cairo
        // actor units (device scale handles rasterisation).
        const baseCr = area.contexts.at(-1) as CairoContext;
        assert.deepEqual(callsOf(baseCr, "arc"), [
            [200, 12, 4, Math.PI, 2 * Math.PI],
            [200, 44, 4, 0, Math.PI],
        ]);
        const topCr = topOf(rig.strip).contexts.at(-1) as CairoContext;
        assert.deepEqual(callsOf(topCr, "setFontSize"), [[20]]);
        // Miniature bin sits at doubled actor-unit coords; its
        // CSS border divides by the factor (1 actor unit = 0.5px).
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.deepEqual([bin.positionX, bin.positionY, bin.widthValue, bin.heightValue], [2, 2, 92, 52]);
        assert.ok((bin.style ?? "").includes("border: 0.5px solid"), `bin CSS divides by factor: ${bin.style}`);
        // Icon creation requests the fixed property 16; the
        // actor's actual side is 16 x factor 2 = 32 (StIcon
        // prop x theme scale), and the production transform
        // (planned 32 / (16 x 2) = 1) composes it onto the
        // doubled layout rect.
        const icon = bin.children[0] as Icon;
        assert.equal(icon.params["icon_size"], 16);
        assert.equal(icon.scaleX, 1);
        // Composed visual rect at factor 2: bin (2,2,92,52),
        // layout icon side 32 at bin-relative (30, 10).
        assert.deepEqual(composedIconRect(icon), [30, 10, 32, 32]);
        // Hit testing divides stage coords by the scaled cell:
        // cell 1 spans stage x 96..192 at factor 2.
        const viewport = viewportOf(rig.strip);
        rig.submitted.length = 0;
        viewport.fire("button-press-event", viewport, {
            get_button: (): number => 1,
            get_coords: (): [number, number] => [116, 20],
        });
        assert.equal(rig.submitted.length, 1);
        assert.equal(rig.submitted[0]?.ws, "ws-b");
        rig.strip.dispose();
    });

    it("re-lays out at the new factor on a live theme-context change, resizing live icons in place", () => {
        resetStrip();
        const live = installThemeContext(1);
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "101"));
        const bin = binsOf(rig.strip)[0] as Widget;
        const firstIcon = bin.children[0] as Icon;
        assert.equal(firstIcon.params["icon_size"], 16);
        assert.equal(rig.calls.icon, 1);
        live.scale_factor = 2;
        live.fireChanged();
        // StIcon resizes the live actor itself (actual side
        // 16 x new factor): no destruction and no
        // re-resolution; the reprocess only re-scales the
        // retained actor from the new actual side.
        assert.equal(firstIcon.destroyed, false, "live icon survives the factor change");
        assert.equal(rig.calls.icon, 1, "factor change does not re-resolve icons");
        assert.equal(area.widthValue, PAGER_CELL_WIDTH * 2);
        assert.equal(area.heightValue, PAGER_HEIGHT * 2);
        const secondIcon = bin.children[0] as Icon;
        assert.equal(secondIcon, firstIcon, "same actor retained across the factor change");
        assert.equal(secondIcon.params["icon_size"], 16);
        // Actual side 16 x 2 = 32 at scale 32 / (16 x 2) = 1,
        // composed onto the doubled layout rect bin-relative.
        assert.deepEqual(composedIconRect(secondIcon), [30, 10, 32, 32]);
        assert.ok((bin.style ?? "").includes("border: 0.5px solid"));
        // Presses now hit the doubled cell.
        const viewport = viewportOf(rig.strip);
        rig.submitted.length = 0;
        viewport.fire("button-press-event", viewport, {
            get_button: (): number => 1,
            get_coords: (): [number, number] => [20, 20],
        });
        assert.equal(rig.submitted.length, 1);
        rig.strip.dispose();
        assert.equal(live.handlerCount(), 0, "dispose disconnects the theme-context handler");
    });

    it("falls back to factor 1 actor units when the theme context is unreadable", () => {
        resetStrip();
        // No context installed: production falls back to 1.
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "101"));
        assert.equal(area.widthValue, PAGER_CELL_WIDTH);
        const bin = binsOf(rig.strip)[0] as Widget;
        const icon = bin.children[0] as Icon;
        assert.equal(icon.params["icon_size"], 16);
        assert.ok((bin.style ?? "").includes("border: 1px solid"));
        rig.strip.dispose();
    });

    it("captures Activities visibility only when the session lists it, keeping the same actor", () => {
        resetStrip();
        // Shell-side hidden in a mode without the role. The same
        // actor object stays installed across every transition.
        const activities = installActivities(false);
        __setSessionPanel({ left: [], center: [], right: [] });
        const rig = makeStrip({ replaceActivities: true });
        assert.equal(rig.strip.attach(), true);
        assert.equal(activities.hideCalls, 0, "unlisted: attach observes and touches nothing");
        assert.equal(activities.showCalls, 0);
        rig.strip.setVisibility(true, false);
        assert.equal(activities.showCalls, 0, "unlisted opt-out: nothing recorded, nothing restored");
        // Listed again: Shell shows the same actor. Re-opt-in
        // captures this first listed observation and hides it.
        __setSessionPanel({ left: ["activities"], center: [], right: [] });
        activities.show();
        rig.strip.setVisibility(true, true);
        assert.equal(activities.visible, false, "listed: strip hides the actor it captured visible");
        // Opt-out restores the captured choice on the same actor.
        rig.strip.setVisibility(true, false);
        assert.equal(activities.visible, true, "opt-out restores the listed capture");
        // A record captured while listed survives an unlisted
        // transition: re-capture, drop the role (the session
        // update re-enters hideActivities), list it again and
        // let Shell show the same actor; the strip hides it
        // again and the final opt-out still restores.
        rig.strip.setVisibility(true, true);
        assert.equal(activities.visible, false);
        __setSessionPanel({ left: [], center: [], right: [] });
        __fireSessionUpdated();
        assert.equal(activities.visible, false, "unlisted transition touches nothing");
        __setSessionPanel({ left: ["activities"], center: [], right: [] });
        activities.show();
        __fireSessionUpdated();
        assert.equal(activities.visible, false, "listed again: strip re-hides the same actor");
        rig.strip.setVisibility(true, false);
        assert.equal(activities.visible, true, "record survived the unlisted transition");
        rig.strip.dispose();
    });

    it("marks resolutions dirty when slot icons are destroyed, re-resolving on the next process", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        attachMapped(rig);
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "101"));
        assert.equal(rig.calls.icon, 1);
        const bin = binsOf(rig.strip)[0] as Widget;
        // Opt-out destroys the icon actor; no remap or tracker
        // event follows, so only the dirty mark can re-resolve.
        rig.strip.setVisibility(false, false);
        rig.apps.set("win-1", new FakeApp("icon-b"));
        rig.strip.setVisibility(true, false);
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "102"));
        assert.equal(rig.calls.icon, 2, "destroyed icon forces re-resolution on next process");
        assert.equal((bin.children[0] as Icon).gicon, "icon-b");
        rig.strip.dispose();
    });

    it("destroys a created icon when add_child throws, leaving the slot iconless", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        attachMapped(rig);
        const originalAddChild = Widget.prototype.add_child;
        Widget.prototype.add_child = function (child: unknown): void {
            if (child instanceof Icon) {
                throw new Error("add_child failed");
            }
            originalAddChild.call(this, child);
        };
        try {
            rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "101"));
        } finally {
            Widget.prototype.add_child = originalAddChild;
        }
        assert.equal(Icon.instances.length, 1);
        assert.equal((Icon.instances[0] as Icon).destroyed, true, "created icon destroyed when add_child throws");
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.equal(bin.children.length, 0, "slot stays iconless");
        rig.strip.dispose();
    });

    it("skips bin sync work on equal inputs while adopting fresh stamp identity", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        const area = attachMapped(rig);
        const rows = (): WorldPresentationPagerOutput[] =>
            iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        rig.strip.updatePresentation(presentation(rows(), "101", "win-1"));
        assert.equal(rig.calls.icon, 1);
        const bin = binsOf(rig.strip)[0] as Widget;
        const binStyle = bin.style;
        const requests = area.repaintRequests;
        const contexts = area.contexts.length;
        const geometries = rig.calls.geometries;
        const themeQueries = area.themeColorQueries.length;
        const widgets = Widget.instances.length;
        const icons = Icon.instances.length;
        // Equal pixels under a bumped revision and host
        // generation, as fresh row objects: the layout is built
        // and membership re-walked, but no bin sync follows - no
        // new actors, styles or repaint. The generation move
        // first retires the painted stamp.
        rig.generation.value = 7;
        pressCell(area, 0);
        assert.equal(rig.submitted.length, 0, "generation move retired the painted stamp");
        rig.strip.updatePresentation(presentation(rows(), "102", "win-1"));
        assert.equal(rig.calls.geometries, geometries + 1, "geometry supplier read for the layout build");
        assert.equal(rig.calls.icon, 1, "equal inputs re-resolve no icons");
        assert.equal(area.themeColorQueries.length, themeQueries, "equal inputs skip style setup");
        assert.equal(Widget.instances.length, widgets, "no new miniature actors");
        assert.equal(Icon.instances.length, icons, "no new icon actors");
        assert.equal(bin.style, binStyle);
        assert.equal(area.repaintRequests, requests, "no repaint queued");
        assert.equal(area.contexts.length, contexts);
        // The fresh revision and generation are adopted in
        // place: the press stamps rev 102 with no repaint.
        pressCell(area, 0);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "102");
        // Actionability stays fresh under identical pixels: a
        // binding flip disarms the cell with no repaint.
        rig.bound.delete(boundKey(OUT_A, "ws-a"));
        rig.strip.updatePresentation(presentation(rows(), "103", "win-1"));
        assert.equal(area.repaintRequests, requests);
        assert.equal(rig.calls.geometries, geometries + 2, "geometry supplier read for the layout build");
        pressCell(area, 0);
        assert.equal(rig.submitted.length, 1, "binding flip disarmed the adopted stamp");
        rig.strip.dispose();
    });

    it("still resolves an appearing clipped window and destroys a departed clipped slot when emitted pixels are unchanged", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        rig.apps.set("win-2", new FakeApp("icon-b"));
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "101"));
        assert.equal(rig.calls.icon, 1);
        const requests = area.repaintRequests;
        const contexts = area.contexts.length;
        // win-2 sits wholly outside the 1280-wide monitor: the
        // emitted layout is unchanged, but membership grew, so
        // its slot and icon resolve now (for a later clip-in).
        rig.strip.updatePresentation(presentation(iconRows([
            ["win-1", [0, 0, 1280, 720]],
            ["win-2", [2000, 0, 640, 360]],
        ]), "102"));
        assert.equal(rig.calls.icon, 2, "clipped arrival resolves its app");
        assert.equal(Icon.instances.length, 2, "clipped slot pre-creates its icon actor");
        assert.equal(binsOf(rig.strip).length, 1, "clipped window still emits no miniature");
        assert.equal(area.repaintRequests, requests, "clipped-only change queues no repaint");
        assert.equal(area.contexts.length, contexts);
        const clippedIcon = Icon.instances[1] as Icon;
        // Departure cleans the clipped slot up under unchanged
        // emitted pixels, resolving nothing.
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "103"));
        assert.equal(clippedIcon.destroyed, true, "departed clipped slot is destroyed");
        assert.equal(rig.calls.icon, 2, "departure re-resolves nothing");
        assert.equal(area.repaintRequests, requests);
        pressCell(area, 0);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "103");
        // The next unchanged update re-resolves nothing either:
        // destroying the departed slot must not dirty the
        // retained resolutions.
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "104"));
        assert.equal(rig.calls.icon, 2, "departure keeps valid resolutions for the next unchanged update");
        assert.equal(area.repaintRequests, requests);
        pressCell(area, 0);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "104");
        rig.strip.dispose();
    });

    it("still lands tracked-window icon changes and theme scale changes after equal-input updates", () => {
        resetStrip();
        const live = installThemeContext(1);
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        const area = attachMapped(rig);
        const rows = (): WorldPresentationPagerOutput[] =>
            iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        rig.strip.updatePresentation(presentation(rows(), "101", "win-1"));
        // Equal update first, so the lanes below land on a strip
        // whose last process saw these exact inputs.
        rig.strip.updatePresentation(presentation(rows(), "102", "win-1"));
        assert.equal(rig.calls.icon, 1);
        const bin = binsOf(rig.strip)[0] as Widget;
        // App-identity lane: the tracker change re-resolves the
        // retained slot in place despite equal rows.
        rig.apps.set("win-1", new FakeApp("icon-b"));
        assert.ok(rig.trackedHandler !== null);
        (rig.trackedHandler as () => void)();
        assert.equal(rig.calls.icon, 2, "tracked change re-resolves after an equal update");
        assert.equal(((bin.children[0] as Icon).gicon), "icon-b");
        assert.equal(binsOf(rig.strip)[0], bin);
        // Scale lane: a theme-context factor change re-lays the
        // retained projection without re-resolving icons.
        live.scale_factor = 2;
        live.fireChanged();
        assert.equal(area.widthValue, PAGER_CELL_WIDTH * 2);
        assert.equal(area.heightValue, PAGER_HEIGHT * 2);
        assert.equal(rig.calls.icon, 2, "scale change does not re-resolve icons");
        rig.strip.dispose();
        assert.equal(live.handlerCount(), 0);
    });

    it("re-lays out and re-routes clicks on a geometry-only change under byte-identical rows", () => {
        resetStrip();
        type Geo = { x: number; y: number; w: number; h: number };
        const liveGeometries: { current: ReadonlyMap<string, Geo> } = {
            current: new Map<string, Geo>([
                [OUT_A, { x: 0, y: 0, w: 1280, h: 720 }],
                [OUT_B, { x: 1280, y: 0, w: 1920, h: 1080 }],
            ]),
        };
        let supplierCalls = 0;
        const rig = makeStrip({
            outputGeometries: (): ReadonlyMap<string, Geo> => {
                supplierCalls += 1;
                return liveGeometries.current;
            },
        });
        bindAll(rig);
        const area = attachMapped(rig);
        const rows = (): WorldPresentationPagerOutput[] => [
            {
                out: OUT_A,
                workspaces: [ws({ id: "ws-a", ordinal: 1, label: "1", current: true, occupied: true })],
            },
            {
                out: OUT_B,
                workspaces: [ws({ id: "ws-c", ordinal: 1, label: "1" })],
            },
        ];
        rig.strip.updatePresentation(presentation(rows(), "101"));
        assert.equal(supplierCalls, 1);
        const requests = area.repaintRequests;
        const contexts = area.contexts.length;
        pressCell(area, 0);
        assert.equal(rig.submitted.at(-1)?.out, OUT_A);
        pressCell(area, 1);
        assert.equal(rig.submitted.at(-1)?.out, OUT_B);
        // Equal fresh rows, same geometries: the layout is
        // rebuilt, but no repaint lands; the fresh rev adopts.
        rig.strip.updatePresentation(presentation(rows(), "102"));
        assert.equal(supplierCalls, 2, "geometry supplier read on the equal update");
        assert.equal(area.repaintRequests, requests, "no repaint queued");
        assert.equal(area.contexts.length, contexts);
        assert.equal(rig.calls.icon, 0);
        pressCell(area, 0);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "102");
        assert.equal(rig.submitted.at(-1)?.out, OUT_A);
        // Geometry-only swap: monitor order flips while the rows
        // stay byte-identical in value. The strip must re-lay
        // out and route the same cell clicks to the swapped
        // outputs under the fresh revision.
        liveGeometries.current = new Map<string, Geo>([
            [OUT_A, { x: 1280, y: 0, w: 1280, h: 720 }],
            [OUT_B, { x: 0, y: 0, w: 1920, h: 1080 }],
        ]);
        rig.strip.updatePresentation(presentation(rows(), "103"));
        pressCell(area, 0);
        assert.equal(rig.submitted.at(-1)?.out, OUT_B, "cell 0 now routes to the left display");
        assert.equal(rig.submitted.at(-1)?.ws, "ws-c");
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "103");
        pressCell(area, 1);
        assert.equal(rig.submitted.at(-1)?.out, OUT_A);
        assert.equal(rig.submitted.at(-1)?.ws, "ws-a");
        rig.strip.dispose();
    });

    it("re-scales miniatures on a display-size-only geometry change under identical rows", () => {
        resetStrip();
        const liveGeometries: { current: ReadonlyMap<string, { x: number; y: number; w: number; h: number }> } = {
            current: new Map([[OUT_A, { x: 0, y: 0, w: 1280, h: 720 }]]),
        };
        const rig = makeStrip({
            outputGeometries: (): ReadonlyMap<string, { x: number; y: number; w: number; h: number }> =>
                liveGeometries.current,
        });
        bindAll(rig);
        const area = attachMapped(rig);
        const rows = (): WorldPresentationPagerOutput[] =>
            iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        rig.strip.updatePresentation(presentation(rows(), "101", "win-1"));
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.deepEqual([bin.widthValue, bin.heightValue], [46, 26]);
        // Same rows, same absolute frame; the display shrinks to
        // 640 wide, so the aspect-fit band and the clipped
        // miniature shrink with it.
        liveGeometries.current = new Map([[OUT_A, { x: 0, y: 0, w: 640, h: 720 }]]);
        rig.strip.updatePresentation(presentation(rows(), "102", "win-1"));
        assert.deepEqual([bin.widthValue, bin.heightValue], [24, 26], "miniature follows the new display geometry");
        pressCell(area, 0);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "102");
        rig.strip.dispose();
    });

    it("retries bin sync on the next equal update when the first sync fails", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        const area = attachMapped(rig);
        const rows = (): WorldPresentationPagerOutput[] =>
            iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        const originalSetPosition = Widget.prototype.set_position;
        Widget.prototype.set_position = function (): never {
            throw new Error("bin position failed");
        };
        try {
            rig.strip.updatePresentation(presentation(rows(), "101", "win-1"));
        } finally {
            Widget.prototype.set_position = originalSetPosition;
        }
        // The failed sync inserted no bin, even though the Cairo
        // layers painted and the stamp armed.
        assert.deepEqual(binsOf(rig.strip), [], "failed sync placed no bin");
        assert.equal(rig.calls.icon, 1);
        // A failed sync clears the last-successful-sync record:
        // the next equal update retries the sync (resolutions
        // stay cached).
        rig.strip.updatePresentation(presentation(rows(), "102", "win-1"));
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.deepEqual(bin.setPositionCalls, [[1, 1]], "retry positions the bin");
        assert.equal(rig.calls.icon, 1, "retry resyncs without re-resolving");
        pressCell(area, 0);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "102");
        rig.strip.dispose();
    });

    it("lands same-app artwork and theme-colour updates after an equal-input update", () => {
        resetStrip();
        gjsFake.stripAccentColor = { red: 255, green: 0, blue: 0, alpha: 255 };
        const rig = makeStrip();
        bindAll(rig);
        const app = new FakeApp("icon-a");
        rig.apps.set("win-1", app);
        const area = attachMapped(rig);
        rig.strip.setHighlightStyle("#ff0000");
        const rows = (): WorldPresentationPagerOutput[] =>
            iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        rig.strip.updatePresentation(presentation(rows(), "101", "win-1"));
        const bin = binsOf(rig.strip)[0] as Widget;
        const icon = bin.children[0] as Icon;
        assert.ok((bin.style ?? "").includes("box-shadow"), "highlight equals accent: halo present");
        // Equal update: the fast path candidate.
        rig.strip.updatePresentation(presentation(rows(), "102", "win-1"));
        assert.equal(rig.calls.icon, 1);
        assert.equal(bin.children[0], icon, "equal update keeps the live icon actor");
        // Same-app artwork update rides the app's own icon
        // binding into the retained actor: no recreation, no
        // re-resolution.
        app.setIcon("icon-a2");
        assert.equal(icon.gicon, "icon-a2");
        assert.equal(Icon.instances.length, 1);
        assert.equal(rig.calls.icon, 1);
        // Theme-colour lane: the accent moves off the stored
        // highlight, and style-changed restyles the bins under
        // the unchanged layout.
        gjsFake.stripAccentColor = { red: 0, green: 0, blue: 255, alpha: 255 };
        areaOf(rig.strip).emitStyleChanged();
        assert.equal(bin.style, "background-color: rgb(102, 0, 0); border: 1px solid rgb(255, 0, 0);");
        void area;
        rig.strip.dispose();
    });

    // Count `safeSyncBins` invocations on one strip. The public
    // surface often cannot distinguish a skipped sync from a
    // ran-but-suppressed one: `syncSlot` suppresses identical
    // set_style/position/icon calls and `miniaturePalette`
    // returns the cached palette without theme reads, so when
    // those lanes below assert a spy count, the count IS the
    // observable for the skip decision in `process`.
    function spySafeSyncBins(strip: GnomePagerStrip): { calls: number } {
        const counter = { calls: 0 };
        const priv = strip as unknown as { safeSyncBins: (layout: unknown, scaleFactor: number) => void };
        const original = priv.safeSyncBins.bind(strip);
        priv.safeSyncBins = (layout: unknown, scaleFactor: number): void => {
            counter.calls += 1;
            original(layout, scaleFactor);
        };
        return counter;
    }

    it("failed bin sync clears the last-successful record so the same layout retries on the next equal update", () => {
        resetStrip();
        gjsFake.stripAccentColor = { red: 255, green: 0, blue: 0, alpha: 255 };
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        attachMapped(rig);
        rig.strip.setHighlightStyle("#ff0000");
        const rows = (): WorldPresentationPagerOutput[] =>
            iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        rig.strip.updatePresentation(presentation(rows(), "101", "win-1"));
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.ok((bin.style ?? "").includes("box-shadow"), "highlight equals accent: halo present");
        const syncSpy = spySafeSyncBins(rig.strip);
        // The accent moves and the style-changed lane restyles
        // the bins under the SAME layout; make that restyle fail
        // in the bin write. A failed sync must clear the
        // last-successful record: retaining the pre-failure
        // record would let the next equal update skip against a
        // layout whose bins were never restyled.
        gjsFake.stripAccentColor = { red: 0, green: 0, blue: 255, alpha: 255 };
        const originalSetStyle = Widget.prototype.set_style;
        Widget.prototype.set_style = function (): never {
            throw new Error("bin style failed");
        };
        try {
            areaOf(rig.strip).emitStyleChanged();
        } finally {
            Widget.prototype.set_style = originalSetStyle;
        }
        assert.ok((bin.style ?? "").includes("box-shadow"), "failed restyle left the old style");
        assert.ok(rig.warns.includes("event=pager-strip-icon-sync-failed"));
        syncSpy.calls = 0;
        // Same layout again: the cleared record defeats the
        // skip, the retry syncs, and the new palette lands.
        rig.strip.updatePresentation(presentation(rows(), "102", "win-1"));
        assert.equal(syncSpy.calls, 1, "equal update after a failed sync retries the sync");
        assert.equal(bin.style, "background-color: rgb(102, 0, 0); border: 1px solid rgb(255, 0, 0);");
        rig.strip.dispose();
    });

    it("app icon replaced under unchanged geometry refreshes (new actor shown and placed, not just swapped in)", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        attachMapped(rig);
        const rows = (): WorldPresentationPagerOutput[] =>
            iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        rig.strip.updatePresentation(presentation(rows(), "101", "win-1"));
        const bin = binsOf(rig.strip)[0] as Widget;
        const firstIcon = bin.children[0] as Icon;
        assert.equal(firstIcon.visible, true);
        assert.deepEqual([firstIcon.positionX, firstIcon.positionY], [15, 5]);
        const syncSpy = spySafeSyncBins(rig.strip);
        // The tracker lands a different app for the same window
        // with byte-identical rows/geometry. Re-resolution swaps
        // the icon actor, but only the defeated skip lets
        // `syncSlot` show and place that new actor: asserting
        // the gicon alone would pass even if the sync were
        // skipped, because the swap happens during membership
        // resolution, before the skip decision.
        rig.apps.set("win-1", new FakeApp("icon-b"));
        assert.ok(rig.trackedHandler !== null);
        (rig.trackedHandler as () => void)();
        assert.equal(syncSpy.calls, 1, "membership change defeats the skip");
        assert.equal(rig.calls.icon, 2, "replaced app re-resolved");
        assert.equal(firstIcon.destroyed, true);
        const newIcon = bin.children[0] as Icon;
        assert.equal(newIcon.gicon, "icon-b");
        assert.equal(newIcon.visible, true, "replacement icon shown by the sync");
        assert.deepEqual([newIcon.positionX, newIcon.positionY], [15, 5], "replacement icon placed by the sync");
        assert.deepEqual([newIcon.scaleX, newIcon.scaleY], [1, 1]);
        assert.equal(binsOf(rig.strip)[0], bin);
        rig.strip.dispose();
    });

    it("palette dropped by a same-scale theme-context change restyles on the next equal update", () => {
        resetStrip();
        gjsFake.stripAccentColor = { red: 255, green: 0, blue: 0, alpha: 255 };
        const live = installThemeContext(1);
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        const area = attachMapped(rig);
        rig.strip.setHighlightStyle("#ff0000");
        const rows = (): WorldPresentationPagerOutput[] =>
            iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        rig.strip.updatePresentation(presentation(rows(), "101", "win-1"));
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.ok((bin.style ?? "").includes("box-shadow"), "highlight equals accent: halo present");
        const syncSpy = spySafeSyncBins(rig.strip);
        // A theme-context change at the SAME scale (font, icon
        // theme or resolution spelling) drops the cached
        // palette and returns without syncing. The next equal
        // process can only restyle if the null palette defeats
        // the skip (no style-changed lane fires in this test).
        gjsFake.stripAccentColor = { red: 0, green: 0, blue: 255, alpha: 255 };
        live.fireChanged();
        assert.equal(syncSpy.calls, 0, "same-scale theme change syncs nothing itself");
        assert.ok((bin.style ?? "").includes("box-shadow"), "palette dropped, bins not yet restyled");
        syncSpy.calls = 0;
        const themeQueries = area.themeColorQueries.length;
        rig.strip.updatePresentation(presentation(rows(), "102", "win-1"));
        assert.equal(syncSpy.calls, 1, "null palette defeats the skip on the equal update");
        assert.ok(area.themeColorQueries.length > themeQueries, "palette re-read from the theme node");
        assert.equal(bin.style, "background-color: rgb(102, 0, 0); border: 1px solid rgb(255, 0, 0);");
        rig.strip.dispose();
    });

    it("scale-factor change re-lays and restyles the bins", () => {
        resetStrip();
        const live = installThemeContext(1);
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        const area = attachMapped(rig);
        const rows = (): WorldPresentationPagerOutput[] =>
            iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        rig.strip.updatePresentation(presentation(rows(), "101", "win-1"));
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.deepEqual([bin.widthValue, bin.heightValue], [46, 26]);
        assert.ok((bin.style ?? "").includes("border: 1px solid"), "actor-unit border at factor 1");
        const syncSpy = spySafeSyncBins(rig.strip);
        // The theme-context lane reprocesses the retained
        // projection at the new factor. (The rebuilt layout's
        // height is 28 x factor, so layout equality alone also
        // defeats the skip here; this asserts the refresh, the
        // scaleFactor conjunct is backed by that equality.)
        live.scale_factor = 2;
        live.fireChanged();
        assert.equal(syncSpy.calls, 1, "scale change syncs the re-laid bins");
        assert.equal(area.widthValue, PAGER_CELL_WIDTH * 2);
        assert.equal(area.heightValue, PAGER_HEIGHT * 2);
        assert.ok(bin.widthValue > 46 && bin.heightValue > 26, "miniature re-laid at factor 2");
        assert.ok((bin.style ?? "").includes("border: 0.5px solid"), "CSS border re-expressed at factor 2");
        assert.equal(rig.calls.icon, 1, "scale change re-resolves no icons");
        rig.strip.dispose();
    });

    it("clipped membership change defeats the skip even though emitted pixels are unchanged", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        rig.apps.set("win-2", new FakeApp("icon-b"));
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "101"));
        assert.equal(rig.calls.icon, 1);
        const syncSpy = spySafeSyncBins(rig.strip);
        const requests = area.repaintRequests;
        // win-2 sits wholly outside the 1280-wide monitor: the
        // emitted layout is unchanged, but membership grew and
        // its slot/icon resolve now. Resolution creating the
        // clipped slot happens before the skip decision, and a
        // sync of the emitted win-1 writes nothing (identical
        // rect/style suppressed) while the clipped slot has no
        // bin writes at all, so the spy count is the observable
        // that the skip was defeated.
        rig.strip.updatePresentation(presentation(iconRows([
            ["win-1", [0, 0, 1280, 720]],
            ["win-2", [2000, 0, 640, 360]],
        ]), "102"));
        assert.equal(syncSpy.calls, 1, "membership growth defeats the skip");
        assert.equal(rig.calls.icon, 2, "clipped arrival resolves its app");
        assert.equal(Icon.instances.length, 2, "clipped slot pre-creates its icon actor");
        assert.equal(binsOf(rig.strip).length, 1, "clipped window still emits no miniature");
        assert.equal(area.repaintRequests, requests, "clipped-only change queues no repaint");
        // Departure is a membership change too: the clipped
        // slot is destroyed and the sync runs again.
        syncSpy.calls = 0;
        const clippedIcon = Icon.instances[1] as Icon;
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "103"));
        assert.equal(syncSpy.calls, 1, "membership departure defeats the skip");
        assert.equal(clippedIcon.destroyed, true, "departed clipped slot is destroyed");
        assert.equal(area.repaintRequests, requests);
        rig.strip.dispose();
    });

    it("unchanged layout really skips the bin sync (spy observable: suppressed writes cannot show it)", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        const area = attachMapped(rig);
        const rows = (): WorldPresentationPagerOutput[] =>
            iconRows([["win-1", [0, 0, 1280, 720]]], "win-1");
        rig.strip.updatePresentation(presentation(rows(), "101", "win-1"));
        const bin = binsOf(rig.strip)[0] as Widget;
        const binStyle = bin.style;
        const syncSpy = spySafeSyncBins(rig.strip);
        const positions = bin.setPositionCalls.length;
        const themeQueries = area.themeColorQueries.length;
        const requests = area.repaintRequests;
        const geometries = rig.calls.geometries;
        // Equal pixels under a fresh revision: `process` runs
        // (geometry supplier read, membership re-walked) but
        // the sync is skipped. No bin-write observable can
        // prove the skip - a ran sync would suppress every
        // identical set_position/set_style/icon call and read
        // no theme colours (cached palette) - so the
        // safeSyncBins spy is the direct observable, here and
        // in the sibling guard tests above.
        rig.strip.updatePresentation(presentation(rows(), "102", "win-1"));
        assert.equal(syncSpy.calls, 0, "unchanged layout skips safeSyncBins");
        assert.equal(rig.calls.geometries, geometries + 1, "process still built the layout");
        assert.equal(rig.calls.icon, 1, "equal inputs re-resolve no icons");
        assert.equal(bin.style, binStyle);
        assert.equal(bin.setPositionCalls.length, positions, "no bin position writes");
        assert.equal(area.themeColorQueries.length, themeQueries, "no theme colour reads");
        assert.equal(area.repaintRequests, requests, "no repaint queued");
        rig.strip.dispose();
    });

    it("slot whose creation failed is retried by the sync on the next equal update", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        attachMapped(rig);
        const rows = (): WorldPresentationPagerOutput[] =>
            iconRows([["win-1", [0, 0, 1280, 720]]]);
        // Slot widgets are FixedLayout Widgets: make that
        // construction fail for the first process only
        // (transient actor allocation failure; the viewport
        // already exists). Creation fails in membership
        // resolution and again in the sync, which records a
        // successful sync of an empty layout, yet the missing
        // slot must defeat the skip on the next equal update -
        // resolution will not recreate it (cached), so only the
        // slot-presence guard retries it.
        const originalFixedLayout = ClutterFake["FixedLayout"];
        ClutterFake["FixedLayout"] = class {
            constructor() {
                throw new Error("slot allocation failed");
            }
        };
        try {
            rig.strip.updatePresentation(presentation(rows(), "101"));
        } finally {
            ClutterFake["FixedLayout"] = originalFixedLayout;
        }
        assert.deepEqual(binsOf(rig.strip), [], "failed slot creation placed no bin");
        assert.equal(rig.calls.icon, 1, "resolution attempted and cached");
        const syncSpy = spySafeSyncBins(rig.strip);
        rig.strip.updatePresentation(presentation(rows(), "102"));
        assert.equal(syncSpy.calls, 1, "missing slot defeats the skip");
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.deepEqual([bin.positionX, bin.positionY, bin.widthValue, bin.heightValue], [1, 1, 46, 26]);
        assert.equal((bin.children[0] as Icon).gicon, "icon-a");
        assert.equal((bin.children[0] as Icon).visible, true);
        rig.strip.dispose();
    });

    it("queues no Cairo repaint for miniature-only or focused-only changes, tagging presses with the new revision", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        rig.apps.set("win-2", new FakeApp("icon-b"));
        const area = attachMapped(rig);
        const top = topOf(rig.strip);
        const frames = (win2Frame: [number, number, number, number]): Array<[string, [number, number, number, number]]> => [
            ["win-1", [0, 0, 1280, 720]],
            ["win-2", win2Frame],
        ];
        rig.strip.updatePresentation(presentation(iconRows(frames([0, 0, 640, 360]), "win-1"), "101", "win-1"));
        assert.equal(rig.calls.icon, 2);
        assert.equal(binsOf(rig.strip).length, 2);
        const baseRequests = area.repaintRequests;
        const topRequests = top.repaintRequests;
        const baseContexts = area.contexts.length;
        const topContexts = top.contexts.length;
        // Miniature-only: win-2's frame moves, so its miniature
        // and icon rects change while every Cairo input (cells,
        // separators, size, scale, theme colours) stays put.
        rig.strip.updatePresentation(presentation(iconRows(frames([640, 0, 640, 360]), "win-1"), "102", "win-1"));
        assert.equal(area.repaintRequests, baseRequests, "miniature move queues no base repaint");
        assert.equal(top.repaintRequests, topRequests, "miniature move queues no top repaint");
        assert.equal(area.contexts.length, baseContexts);
        assert.equal(top.contexts.length, topContexts);
        assert.equal(rig.calls.icon, 2, "miniature move re-resolves nothing");
        const movedBin = binsOf(rig.strip)[1] as Widget;
        assert.deepEqual([movedBin.positionX, movedBin.positionY, movedBin.widthValue, movedBin.heightValue], [24, 1, 23, 13], "bin follows the moved miniature");
        pressCell(area, 0);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "102", "press carries the newly displayed revision");
        // Focused-only: the foreground token empties, unfocusing
        // win-1's miniature (bin CSS only).
        rig.strip.updatePresentation(presentation(iconRows(frames([640, 0, 640, 360]), "win-1"), "103", ""));
        assert.equal(area.repaintRequests, baseRequests, "focus change queues no base repaint");
        assert.equal(top.repaintRequests, topRequests, "focus change queues no top repaint");
        assert.equal(area.contexts.length, baseContexts);
        assert.equal(top.contexts.length, topContexts);
        assert.equal(rig.calls.icon, 2);
        assert.equal((binsOf(rig.strip)[0] as Widget).style, "background-color: rgb(168, 168, 168); border: 1px solid rgb(215, 215, 215);", "unfocused bin restyles to the gray pair");
        pressCell(area, 0);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "103");
        rig.strip.dispose();
    });

    it("repaints only the base layer for a current-only change and only the top layer for a number-only change", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        const top = topOf(rig.strip);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        assert.equal(area.contexts.length, 1);
        assert.equal(top.contexts.length, 1);
        // Current-only: the current mark moves from ws-a to
        // ws-b. Cell x/number, separators and size are unchanged,
        // so only the base layer (current fills) repaints.
        const moved = twoOutputRows();
        (moved[0]?.workspaces[0] as PagerWorkspace).current = false;
        (moved[0]?.workspaces[1] as PagerWorkspace).current = true;
        rig.strip.updatePresentation(presentation(moved, "102"));
        assert.equal(area.repaintRequests, 2, "current change queues the base layer");
        assert.equal(area.contexts.length, 2, "current change repaints the base layer");
        assert.equal(top.repaintRequests, 1, "current change queues no top repaint");
        assert.equal(top.contexts.length, 1, "current change paints no top layer");
        pressCell(area, 0);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "102", "base-only repaint promotes the new revision");
        // Number-only: ws-b's ordinal moves. Cell x/current and
        // separators are unchanged, so only the top layer
        // (workspace numbers) repaints.
        const renumbered = twoOutputRows();
        (renumbered[0]?.workspaces[0] as PagerWorkspace).current = false;
        (renumbered[0]?.workspaces[1] as PagerWorkspace).current = true;
        (renumbered[0]?.workspaces[1] as PagerWorkspace).ordinal = 7;
        (renumbered[0]?.workspaces[1] as PagerWorkspace).label = "7";
        rig.strip.updatePresentation(presentation(renumbered, "103"));
        assert.equal(top.repaintRequests, 2, "number change queues the top layer");
        assert.equal(top.contexts.length, 2, "number change repaints the top layer");
        assert.equal(area.repaintRequests, 2, "number change queues no base repaint");
        assert.equal(area.contexts.length, 2, "number change paints no base layer");
        pressCell(area, 1);
        assert.equal(rig.submitted.at(-1)?.ws, "ws-b");
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "103", "top-only repaint promotes the new revision");
        rig.strip.dispose();
    });

    it("repaints only the base layer on a native style change, not on a theme-context palette drop alone", () => {
        resetStrip();
        gjsFake.stripAccentColor = { red: 255, green: 0, blue: 0, alpha: 255 };
        const live = installThemeContext(1);
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        const top = topOf(rig.strip);
        rig.strip.setHighlightStyle("#ff0000");
        const rows = (): WorldPresentationPagerOutput[] => twoOutputRows(true);
        rig.strip.updatePresentation(presentation(rows(), "101", "win-9"));
        const bin = binsOf(rig.strip)[0] as Widget;
        assert.ok((bin.style ?? "").includes("box-shadow"), "highlight equals accent: halo present");
        assert.equal(area.contexts.length, 1);
        assert.equal(top.contexts.length, 1);
        // Same-scale theme-context change: the palette drops
        // and the lane itself queues nothing. The next equal
        // update restyles the bins from the fresh palette but
        // queues no Cairo repaint: native accent/foreground
        // changes reach the base through the style-changed
        // lane (StDrawingArea queues its own base repaint),
        // not through a second theme sampling protocol here.
        gjsFake.stripAccentColor = { red: 0, green: 0, blue: 255, alpha: 255 };
        live.fireChanged();
        assert.equal(area.repaintRequests, 1, "theme-context lane queues no base repaint itself");
        assert.equal(top.repaintRequests, 1);
        rig.strip.updatePresentation(presentation(rows(), "102", "win-9"));
        assert.equal(area.repaintRequests, 1, "palette drop alone queues no base repaint");
        assert.equal(top.repaintRequests, 1, "palette drop alone queues no top repaint");
        assert.equal(area.contexts.length, 1);
        assert.equal(top.contexts.length, 1);
        assert.equal(bin.style, "background-color: rgb(102, 0, 0); border: 1px solid rgb(255, 0, 0);", "halo gone: highlight no longer equals the accent");
        pressCell(area, 1);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "102", "adopted stamp arms under its revision");
        // The native style change: Shell restyles the base area
        // and queues its own base repaint only. That callback
        // paints the current stamp with the new accent; the top
        // layer is never queued.
        area.emitStyleChanged();
        assert.equal(area.repaintRequests, 2, "style lane queues the base layer");
        assert.equal(area.contexts.length, 2, "style lane repaints the base layer");
        assert.equal(top.repaintRequests, 1, "style lane queues no top repaint");
        assert.equal(top.contexts.length, 1, "style lane paints no top layer");
        pressCell(area, 1);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "102");
        rig.strip.dispose();
    });

    it("does not reuse a painted layer signature overwritten by an intermediate pending draw", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        const top = topOf(rig.strip);
        const rows = (frame: [number, number, number, number]): WorldPresentationPagerOutput[] => {
            const next = twoOutputRows(true);
            (next[0]?.workspaces[0]?.windows[0] as { frame: [number, number, number, number] }).frame = frame;
            return next;
        };
        rig.strip.updatePresentation(presentation(rows([0, 0, 1280, 720]), "101", "win-9"));
        assert.equal(area.contexts.length, 1);
        assert.equal(top.contexts.length, 1);
        top.holdRepaint = true;
        // Rev 102 changes both Cairo layers (current mark and
        // ws-b number): its base lands while the top is held,
        // overwriting the painted base framebuffer.
        const intermediate = rows([0, 0, 1280, 720]);
        (intermediate[0]?.workspaces[0] as PagerWorkspace).current = false;
        (intermediate[0]?.workspaces[1] as PagerWorkspace).current = true;
        (intermediate[0]?.workspaces[1] as PagerWorkspace).ordinal = 7;
        rig.strip.updatePresentation(presentation(intermediate, "102", "win-9"));
        assert.equal(area.contexts.length, 2, "intermediate base draw lands");
        assert.equal(top.contexts.length, 1, "intermediate top draw is held");
        pressCell(area, 1);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "101", "partially painted rev 102 arms nothing new");
        const baseRequests = area.repaintRequests;
        const topRequests = top.repaintRequests;
        // Rev 103 reverts both Cairo inputs to rev 101's (only
        // the miniature frame moves). The top framebuffer still
        // shows rev 101's matching top, so that proof carries;
        // the base framebuffer shows rev 102's draw, so the old
        // painted base signature must not be reused.
        rig.strip.updatePresentation(presentation(rows([0, 0, 640, 720]), "103", "win-9"));
        assert.equal(area.repaintRequests, baseRequests + 1, "overwritten base layer is requeued");
        assert.equal(top.repaintRequests, topRequests, "carried top layer is not requeued");
        assert.equal(area.contexts.length, 3, "base repaints under rev 103");
        assert.equal(top.contexts.length, 1, "top still shows the matching painted numbers");
        pressCell(area, 1);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "103", "presses carry the newly displayed revision");
        rig.strip.dispose();
    });

    it("adopts a superseding stamp matching the displayed layers when no intermediate draw landed", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        const top = topOf(rig.strip);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        assert.equal(area.contexts.length, 1);
        assert.equal(top.contexts.length, 1);
        holdPaint(area, true);
        // Rev 102 (current moves) is queued but held: no draw
        // lands, so both framebuffers still show rev 101.
        const moved = twoOutputRows();
        (moved[0]?.workspaces[0] as PagerWorkspace).current = false;
        (moved[0]?.workspaces[1] as PagerWorkspace).current = true;
        rig.strip.updatePresentation(presentation(moved, "102"));
        assert.equal(area.repaintRequests, 2, "held rev 102 queues the base layer");
        assert.equal(top.repaintRequests, 1, "held rev 102 queues no top layer");
        assert.equal(area.contexts.length, 1, "held draw lands nothing");
        // Rev 103 reverts the current mark to rev 101's inputs:
        // both displayed layers already match, so the stamp
        // adopts in place with nothing queued.
        rig.strip.updatePresentation(presentation(twoOutputRows(), "103"));
        assert.equal(area.repaintRequests, 2, "reverted stamp queues no base repaint");
        assert.equal(top.repaintRequests, 1, "reverted stamp queues no top repaint");
        assert.equal(area.contexts.length, 1);
        assert.equal(top.contexts.length, 1);
        pressCell(area, 1);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "103", "adopted stamp arms under its revision before the held draw lands");
        holdPaint(area, false);
        flushPaint(area);
        assert.equal(area.contexts.length, 2, "late held draw repaints the matching base harmlessly");
        assert.equal(top.contexts.length, 2, "late held draw repaints the matching top harmlessly");
        pressCell(area, 1);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "103");
        rig.strip.dispose();
    });

    it("keeps retained icon resolutions valid after an emitted window departs", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.apps.set("win-1", new FakeApp("icon-a"));
        rig.apps.set("win-2", new FakeApp("icon-b"));
        const area = attachMapped(rig);
        const top = topOf(rig.strip);
        rig.strip.updatePresentation(presentation(iconRows([
            ["win-1", [0, 0, 1280, 720]],
            ["win-2", [640, 360, 640, 360]],
        ]), "101"));
        assert.equal(rig.calls.icon, 2, "both emitted windows resolved once");
        assert.equal(binsOf(rig.strip).length, 2);
        const departedIcon = Icon.instances[1] as Icon;
        const baseRequests = area.repaintRequests;
        const topRequests = top.repaintRequests;
        // win-2 departs: its slot and icon are destroyed, the
        // remaining resolution stays valid, and the miniature
        // removal reaches no Cairo layer.
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "102"));
        assert.equal(departedIcon.destroyed, true, "departed slot icon destroyed");
        assert.equal(rig.calls.icon, 2, "departure re-resolves nothing");
        assert.equal(binsOf(rig.strip).length, 1);
        assert.equal(area.repaintRequests, baseRequests, "miniature removal queues no base repaint");
        assert.equal(top.repaintRequests, topRequests, "miniature removal queues no top repaint");
        // The next unchanged update resolves nothing: the
        // departed icon's destruction must not have dirtied
        // the retained win-1 resolution.
        rig.strip.updatePresentation(presentation(iconRows([["win-1", [0, 0, 1280, 720]]]), "103"));
        assert.equal(rig.calls.icon, 2, "next unchanged update re-resolves nothing");
        pressCell(area, 0);
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "103");
        rig.strip.dispose();
    });

    it("settles the requested size when a held narrower stamp is superseded back to the displayed width", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        const top = topOf(rig.strip);
        const wideWidth = 3 * PAGER_CELL_WIDTH + PAGER_SEPARATOR_GAP;
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        assert.equal(area.widthValue, wideWidth, "rev 101 allocates the wide strip");
        assert.equal(top.widthValue, wideWidth);
        assert.equal(area.contexts.length, 1);
        assert.equal(top.contexts.length, 1);
        holdPaint(area, true);
        // Rev 102 drops the second output: a narrower strip.
        // Its size request lands (held repaints cannot emit),
        // but no draw overwrites either framebuffer.
        const narrow: WorldPresentationPagerOutput[] = [twoOutputRows()[0] as WorldPresentationPagerOutput];
        rig.strip.updatePresentation(presentation(narrow, "102"));
        assert.equal(area.widthValue, 2 * PAGER_CELL_WIDTH, "held rev 102 requested the narrow width");
        assert.equal(top.widthValue, 2 * PAGER_CELL_WIDTH);
        assert.equal(area.contexts.length, 1, "held rev 102 drew no base");
        assert.equal(top.contexts.length, 1, "held rev 102 drew no top");
        const baseRequests = area.repaintRequests;
        const topRequests = top.repaintRequests;
        // Rev 103 returns to rev 101's inputs: both displayed
        // layers match, so no Cairo layer is queued - but the
        // requested size must still settle back to the wide
        // allocation the adopted stamp lays out at.
        rig.strip.updatePresentation(presentation(twoOutputRows(), "103"));
        assert.equal(area.widthValue, wideWidth, "adopted rev 103 settles the wide base width");
        assert.equal(top.widthValue, wideWidth, "adopted rev 103 settles the wide top width");
        assert.equal(area.heightValue, PAGER_HEIGHT);
        assert.equal(area.repaintRequests, baseRequests, "returning to displayed inputs queues no base repaint");
        assert.equal(top.repaintRequests, topRequests, "returning to displayed inputs queues no top repaint");
        assert.equal(area.contexts.length, 1, "no base draw landed");
        assert.equal(top.contexts.length, 1, "no top draw landed");
        pressCell(area, 2);
        assert.equal(rig.submitted.at(-1)?.out, OUT_B, "adopted wide stamp routes the third cell");
        assert.equal(rig.submitted.at(-1)?.rendererInput.rev, "103");
        holdPaint(area, false);
        flushPaint(area);
        assert.equal(area.contexts.length, 2, "late held draw repaints the matching base harmlessly");
        assert.equal(top.contexts.length, 2, "late held draw repaints the matching top harmlessly");
        rig.strip.dispose();
    });
});
