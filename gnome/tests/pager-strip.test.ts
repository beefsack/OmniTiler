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
import { buildPagerLayout, PAGER_CELL_WIDTH, PAGER_HEIGHT } from "../src/pager-layout";
import type { PagerWorkspaceSelectionEntry } from "../src/pager";
import type { OmnitilerLogger } from "../src/log";
import { gjsFake } from "./gjs/state";
import { __fireSessionUpdated, __installShellPanelSessionHandler, __resetMain, __sessionHandlerCount, __setActivitiesContainer, __setPagerSurfacePresent, __setSessionPanel, panel, sessionMode } from "./gjs/main";
import { DrawingArea, Widget, type CairoContext } from "./gjs/St";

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

interface StripRig {
    readonly strip: GnomePagerStrip;
    readonly submitted: PagerWorkspaceSelectionEntry[];
    readonly warns: string[];
    readonly bound: Set<string>;
    readonly generation: { value: number };
    readonly primary: { value: string | undefined };
    readonly primaryOnly: { value: boolean };
    readonly accept: { value: boolean };
    readonly calls: { bound: number; geometries: number; primary: number; primaryOnly: number };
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
    const primaryOnly = { value: false };
    const accept = { value: true };
    const calls = { bound: 0, geometries: 0, primary: 0, primaryOnly: 0 };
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
        primaryOnly: (): boolean => {
            calls.primaryOnly += 1;
            return primaryOnly.value;
        },
        ...overrides,
    });
    return { strip, submitted, warns, bound, generation, primary, primaryOnly, accept, calls };
}

function resetStrip(): void {
    gjsFake.reset();
    __resetMain();
    __setPagerSurfacePresent(true);
    DrawingArea.instances.length = 0;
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
    assert.ok(area !== undefined, "drawing area missing");
    return area;
}

function attachMapped(rig: StripRig, width = 300, height = 36): DrawingArea {
    assert.equal(rig.strip.attach(), true);
    const area = areaOf(rig.strip);
    area.set_size(width, height);
    area.setMapped(true);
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

// Default allocation 300x36 with a 3-cell strip: the painted
// offset centers the logical strip in the allocation.
const PAINTED_OFFSET_X = Math.floor((300 - 3 * PAGER_CELL_WIDTH) / 2);
const PAINTED_OFFSET_Y = Math.floor((36 - PAGER_HEIGHT) / 2);

function pressCell(area: DrawingArea, index: number, button = 1): void {
    const x = PAINTED_OFFSET_X + index * PAGER_CELL_WIDTH + 10;
    const y = PAINTED_OFFSET_Y + 10;
    area.fire("button-press-event", area, { get_button: (): number => button, get_coords: (): [number, number] => [x, y] });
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
        assert.equal(DrawingArea.instances.length, 1);
        const button = (rig.strip as unknown as { button: { dontCreateMenu: boolean; menu: unknown; children: unknown[] } | null }).button;
        assert.ok(button !== null);
        assert.equal(button.dontCreateMenu, true);
        assert.equal(button.menu, null);
        assert.equal(button.children.length, 1);
        // Second attach is a no-op re-report, never a new actor.
        assert.equal(rig.strip.attach(), true);
        assert.equal(gjsFake.pagerButtonsCreated, 1);
        assert.equal(DrawingArea.instances.length, 1);
        rig.strip.dispose();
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

    it("paints accent current cell, dimmed focused fill under a full border, separators and haloed numbers from layout", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.setHighlightStyle("#ff0000");
        rig.strip.updatePresentation(presentation(twoOutputRows(true), "101", "win-9"));
        assert.equal(area.contexts.length, 1);
        const cr = area.contexts[0] as CairoContext;
        // Center-fit into the 300x36 allocation.
        assert.deepEqual(callsOf(cr, "translate")[0], [PAINTED_OFFSET_X, PAINTED_OFFSET_Y]);
        // Current cell fill is the theme-node accent (17, 34, 204
        // over 255), independent of the red highlight override,
        // resolved through the inline accent property style.
        assert.equal(area.style, "-omnitiler-accent-color: -st-accent-color;");
        assert.ok(area.themeColorQueries.includes("-omnitiler-accent-color"));
        const accentAt = cr.calls.findIndex(
            (call) => call.op === "setSourceRGBA"
                && call.args[0] === 17 / 255 && call.args[1] === 34 / 255 && call.args[2] === 204 / 255,
        );
        assert.ok(accentAt >= 0, "accent fill missing");
        const accentRect = cr.calls.slice(accentAt + 1).find((call) => call.op === "rectangle");
        assert.deepEqual(accentRect?.args, [1, 1, PAGER_CELL_WIDTH - 2, PAGER_HEIGHT - 2]);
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
        // Focused miniature: the whole rect filled with the
        // full-strength highlight border colour (red), then the
        // dimmed fill (red 255 at 0x66/255 = 102) inset 1px, at
        // exactly the rect the layout computed for the full
        // 1280x720 monitor fitted into the cell band. No stroked
        // zero-size border anywhere.
        const borderAt = cr.calls.findIndex(
            (call) => call.op === "setSourceRGBA"
                && call.args[0] === 1 && call.args[1] === 0 && call.args[2] === 0 && call.args[3] === 1,
        );
        assert.ok(borderAt >= 0, "full-strength highlight border missing");
        const borderRect = cr.calls.slice(borderAt + 1).find((call) => call.op === "rectangle");
        assert.deepEqual(borderRect?.args, [expectedMini.x, expectedMini.y, expectedMini.w, expectedMini.h]);
        assert.equal(cr.calls[borderAt + 2]?.op, "fill");
        const dimAt = cr.calls.findIndex(
            (call, index) => index > borderAt && call.op === "setSourceRGBA"
                && call.args[0] === 102 / 255 && call.args[1] === 0 && call.args[2] === 0,
        );
        assert.ok(dimAt > borderAt, "dimmed highlight fill missing");
        const dimRect = cr.calls.slice(dimAt + 1).find((call) => call.op === "rectangle");
        assert.deepEqual(dimRect?.args, [
            expectedMini.x + 1, expectedMini.y + 1, expectedMini.w - 2, expectedMini.h - 2,
        ]);
        assert.ok(callsOf(cr, "rectangle").every((args) => (args[2] as number) > 0 && (args[3] as number) > 0));
        // Highlight (red) differs from the accent, so no foreground
        // halo is painted outside this focused miniature.
        assert.ok(!cr.calls.some((call) => call.op === "setSourceRGBA"
            && call.args[0] === 238 / 255 && call.args[1] === 238 / 255 && call.args[2] === 238 / 255 && call.args[3] === 1));
        // One separator line at the second output group's edge;
        // miniature borders are filled, never stroked.
        assert.equal(callsOf(cr, "newPath").length, 1);
        assert.ok(callsOf(cr, "moveTo").some((args) => args[0] === 2 * PAGER_CELL_WIDTH + 0.5 && args[1] === 2));
        assert.ok(callsOf(cr, "lineTo").some((args) => args[0] === 2 * PAGER_CELL_WIDTH + 0.5));
        assert.equal(callsOf(cr, "stroke").length, 1);
        // Each workspace number verbatim from its layout ordinal:
        // eight black halo copies plus the final white glyph.
        assert.deepEqual(
            callsOf(cr, "showText").map((args) => args[0]),
            ["1", "2", "1"].flatMap((label) => Array<string>(9).fill(label)),
        );
        assert.equal(cr.disposedCount, 1);
        rig.strip.dispose();
    });

    it("borders every miniature: unfocused gray pair, focused dim fill under a full border", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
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
        const cr = area.contexts[0] as CairoContext;
        const sourceBeforeRect = (rect: readonly unknown[]): readonly unknown[] | undefined => {
            const rectAt = cr.calls.findIndex(
                (call) => call.op === "rectangle" && call.args.every((arg, i) => arg === rect[i]),
            );
            assert.ok(rectAt > 0, `miniature rect ${rect.join(",")} missing`);
            for (let index = rectAt - 1; index >= 0; index -= 1) {
                if (cr.calls[index]?.op === "setSourceRGBA") {
                    return cr.calls[index]?.args;
                }
            }
            return undefined;
        };
        // Focused miniature (top-left half of the fitted monitor):
        // the whole rect filled full-strength #bd93f9, then the
        // Windows `pager_dim_accent` fill (76, 59, 100) inset 1px.
        assert.deepEqual(sourceBeforeRect([1, 1, 23, 13]), [189 / 255, 147 / 255, 249 / 255, 1]);
        assert.deepEqual(sourceBeforeRect([2, 2, 21, 11]), [76 / 255, 59 / 255, 100 / 255, 1]);
        // Unfocused miniature (bottom-right half): the whole rect
        // filled gray 215, then gray 168 inset 1px.
        assert.deepEqual(sourceBeforeRect([24, 14, 23, 13]), [215 / 255, 215 / 255, 215 / 255, 1]);
        assert.deepEqual(sourceBeforeRect([25, 15, 21, 11]), [168 / 255, 168 / 255, 168 / 255, 1]);
        // The focused inset fill paints after its border fill.
        const focusedBorderAt = cr.calls.findIndex(
            (call) => call.op === "rectangle" && call.args[0] === 1 && call.args[1] === 1,
        );
        const focusedFillAt = cr.calls.findIndex(
            (call, index) => index > focusedBorderAt
                && call.op === "rectangle" && call.args[0] === 2 && call.args[1] === 2,
        );
        assert.ok(focusedBorderAt >= 0 && focusedFillAt > focusedBorderAt);
        rig.strip.dispose();
    });

    it("centres the bold number on the cell using real text extents, black halo first", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        const cr = area.contexts[0] as CairoContext;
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
        // The separator moveTo (96.5, 2) is the only other moveTo.
        const haloOffsets: Array<readonly [number, number]> = [
            [-1, 0], [1, 0], [0, -1], [0, 1],
            [-1, -1], [-1, 1], [1, -1], [1, 1],
        ];
        const expectedMoveTos: Array<readonly unknown[]> = [];
        for (const cellX of [0, PAGER_CELL_WIDTH, 2 * PAGER_CELL_WIDTH]) {
            const originX = cellX + 20;
            for (const [dx, dy] of haloOffsets) {
                expectedMoveTos.push([originX + dx, 17.5 + dy]);
            }
            expectedMoveTos.push([originX, 17.5]);
        }
        assert.deepEqual(
            callsOf(cr, "moveTo").filter((args) => !(args[0] === 2 * PAGER_CELL_WIDTH + 0.5 && args[1] === 2)),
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
        const area = attachMapped(rig);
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
        const foreground = 238 / 255;
        const hasForegroundOutline = (cr: CairoContext, rect: readonly unknown[]): boolean => {
            const rectAt = cr.calls.findIndex(
                (call, index) => index > 0
                    && call.op === "rectangle"
                    && call.args.every((arg, i) => arg === rect[i])
                    && cr.calls[index - 2]?.op === "setSourceRGBA"
                    && cr.calls[index - 2]?.args[0] === foreground
                    && cr.calls[index - 2]?.args[3] === 1,
            );
            return rectAt >= 0;
        };
        const hasFullBorderFill = (cr: CairoContext, rect: readonly unknown[]): boolean => {
            const rectAt = cr.calls.findIndex(
                (call, index) => index > 0
                    && call.op === "rectangle"
                    && call.args.every((arg, i) => arg === rect[i])
                    && cr.calls[index - 1]?.op === "setSourceRGBA"
                    && cr.calls[index - 1]?.args[0] === 10 / 255
                    && cr.calls[index - 1]?.args[1] === 10 / 255
                    && cr.calls[index - 1]?.args[2] === 20 / 255
                    && cr.calls[index - 1]?.args[3] === 1
                    && cr.calls[index + 1]?.op === "fill",
            );
            return rectAt >= 0;
        };
        // Normal-size focused miniature: the foreground halo is
        // stroked outside the rectangle (miniature x/y minus 0.5,
        // size plus 1) so it never replaces the full-strength
        // highlight border fill inside it; the dim fill stays
        // inset. Both are near-black on the equally dark accent
        // fill, so the halo is what keeps the miniature visible.
        rig.strip.updatePresentation(presentation(focusedRow([0, 0, 1280, 720]), "101", "win-9"));
        const normal = area.contexts.at(-1) as CairoContext;
        assert.ok(
            normal.calls.some((call) => call.op === "setSourceRGBA"
                && call.args[0] === foreground && call.args[3] === 1),
            "foreground halo colour missing for dark equal accent",
        );
        assert.ok(hasForegroundOutline(normal, [0.5, 0.5, 47, 27]), "normal focused outside halo missing");
        assert.ok(hasFullBorderFill(normal, [1, 1, 46, 26]), "normal full-strength border fill missing");
        // Order: halo stroke first, then the border fill, then the
        // inset dim fill, so the border survives over the halo's
        // straight edges.
        const haloAt = normal.calls.findIndex(
            (call) => call.op === "rectangle" && call.args[0] === 0.5 && call.args[1] === 0.5,
        );
        const borderAt = normal.calls.findIndex(
            (call, index) => index > haloAt
                && call.op === "rectangle" && call.args[0] === 1 && call.args[1] === 1
                && call.args[2] === 46 && call.args[3] === 26,
        );
        const insetAt = normal.calls.findIndex(
            (call, index) => index > borderAt
                && call.op === "rectangle" && call.args[0] === 2 && call.args[1] === 2
                && call.args[2] === 44 && call.args[3] === 24,
        );
        assert.ok(haloAt >= 0 && borderAt > haloAt && insetAt > borderAt, "halo/border/fill order wrong");
        // Tiny focused 1x1 miniature: the whole rect filled with
        // the border colour (so it still has a border), no inset
        // fill, halo still outside.
        rig.strip.updatePresentation(presentation(focusedRow([0, 0, 20, 20]), "102", "win-9"));
        const tiny = area.contexts.at(-1) as CairoContext;
        assert.deepEqual(
            callsOf(tiny, "rectangle").filter((args) => args[0] === 1 && args[1] === 1 && args[2] === 1 && args[3] === 1),
            [[1, 1, 1, 1]],
        );
        assert.ok(hasFullBorderFill(tiny, [1, 1, 1, 1]), "tiny focused border fill missing");
        assert.ok(hasForegroundOutline(tiny, [0.5, 0.5, 2, 2]), "tiny focused outside halo missing");
        assert.ok(!tiny.calls.some((call) => call.op === "rectangle"
            && call.args[0] === 2 && call.args[1] === 2), "tiny miniature must have no inset fill");
        // Tiny unfocused 1x1 miniature: likewise the whole rect
        // filled gray 215 (its border), no inset gray fill, and
        // no halo (halo is focused/current/equal only).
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
        const tinyPlain = area.contexts.at(-1) as CairoContext;
        const plainBorderAt = tinyPlain.calls.findIndex(
            (call) => call.op === "rectangle" && call.args[0] === 1 && call.args[1] === 1
                && call.args[2] === 1 && call.args[3] === 1,
        );
        assert.ok(plainBorderAt > 0, "tiny unfocused miniature rect missing");
        assert.deepEqual(tinyPlain.calls[plainBorderAt - 1]?.args, [215 / 255, 215 / 255, 215 / 255, 1]);
        assert.equal(tinyPlain.calls[plainBorderAt + 1]?.op, "fill");
        assert.ok(!tinyPlain.calls.some((call) => call.op === "rectangle" && call.args[0] === 2 && call.args[1] === 2));
        assert.ok(!tinyPlain.calls.some((call) => call.op === "rectangle"
            && call.args[0] === 0.5 && call.args[1] === 0.5));
        rig.strip.dispose();
    });

    it("does no geometry, proof, or paint work while unmapped, then processes the retained projection on remap", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        assert.equal(rig.strip.attach(), true);
        const area = areaOf(rig.strip);
        area.set_size(300, 36);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        assert.equal(rig.calls.geometries, 0);
        assert.equal(rig.calls.primary, 0);
        assert.equal(rig.calls.primaryOnly, 0);
        assert.equal(rig.calls.bound, 0);
        assert.equal(area.repaintRequests, 0);
        assert.equal(area.contexts.length, 0);
        area.setMapped(true);
        assert.ok(rig.calls.geometries > 0);
        assert.ok(rig.calls.bound > 0);
        assert.equal(area.contexts.length, 1);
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
        area.setMapped(true);
        // Zero allocation: queue_repaint cannot emit, so the
        // computed layout stays unpainted and presses are inert.
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 0);
        // A second, pixel-different projection replaces the
        // pending stamp before any paint happens.
        const moved = twoOutputRows();
        (moved[0]?.workspaces[0] as PagerWorkspace).current = false;
        (moved[0]?.workspaces[1] as PagerWorkspace).current = true;
        rig.strip.updatePresentation(presentation(moved, "102"));
        area.set_size(300, 36);
        area.queue_repaint();
        assert.equal(area.contexts.length, 1);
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

    it("repaints a focused-rectangle highlight change exactly once per change", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.setHighlightStyle("#ff0000");
        rig.strip.updatePresentation(presentation(twoOutputRows(true), "101", "win-9"));
        const requests = area.repaintRequests;
        rig.strip.setHighlightStyle("#00ff00");
        assert.equal(area.repaintRequests, requests + 1);
        const cr = area.contexts.at(-1) as CairoContext;
        const greenAt = cr.calls.findIndex(
            (call) => call.op === "setSourceRGBA" && call.args[0] === 0 && call.args[1] === 1 && call.args[2] === 0,
        );
        assert.ok(greenAt >= 0, "new highlight border not painted");
        assert.ok(
            cr.calls.some((call) => call.op === "setSourceRGBA"
                && call.args[0] === 0 && call.args[1] === 102 / 255 && call.args[2] === 0),
            "new highlight dimmed fill not painted",
        );
        rig.strip.setHighlightStyle("#00ff00");
        assert.equal(area.repaintRequests, requests + 1);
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

    it("keeps a PrimaryOnly static secondary single cell inert while primary cells stay live", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        rig.primaryOnly.value = true;
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        pressCell(area, 2);
        assert.equal(rig.submitted.length, 0, "static secondary must not select");
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        assert.equal(rig.submitted[0]?.out, OUT_A);
        // Dropping the PrimaryOnly scope (same pixels, new stamp)
        // arms the formerly static cell through its own identity.
        rig.primaryOnly.value = false;
        rig.strip.updatePresentation(presentation(twoOutputRows(), "102"));
        pressCell(area, 2);
        assert.equal(rig.submitted.length, 2);
        assert.equal(rig.submitted[1]?.out, OUT_B);
        assert.equal(rig.submitted[1]?.ws, "ws-c");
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
        assert.ok(
            cr.calls.some((call) => call.op === "setSourceRGBA" && call.args[0] === 1 && call.args[1] === 0),
            "highlight focused border missing",
        );
        assert.ok(
            cr.calls.some((call) => call.op === "setSourceRGBA"
                && call.args[0] === 102 / 255 && call.args[1] === 0 && call.args[2] === 0),
            "highlight focused dimmed fill missing",
        );
        rig.strip.dispose();
    });

    it("transforms stage coords at a nonzero origin and rejects failed transforms and non-primary buttons", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        area.stageX = 100;
        area.stageY = 50;
        const stageX = 100 + PAINTED_OFFSET_X + PAGER_CELL_WIDTH + 10;
        const stageY = 50 + PAINTED_OFFSET_Y + 10;
        area.fire("button-press-event", area, {
            get_button: (): number => 1,
            get_coords: (): [number, number] => [stageX, stageY],
        });
        assert.equal(rig.submitted.length, 1);
        assert.equal(rig.submitted[0]?.ws, "ws-b");
        // Non-primary buttons never dispatch, even at cell coords.
        area.fire("button-press-event", area, {
            get_button: (): number => 3,
            get_coords: (): [number, number] => [stageX, stageY],
        });
        assert.equal(rig.submitted.length, 1);
        // A failed stage transform is inert even at cell coords.
        gjsFake.stripTransformFails = true;
        area.fire("button-press-event", area, {
            get_button: (): number => 1,
            get_coords: (): [number, number] => [stageX, stageY],
        });
        assert.equal(rig.submitted.length, 1);
        rig.strip.dispose();
    });

    it("drops painted authority on unmap and repaints a hidden highlight change on remap", () => {
        resetStrip();
        const rig = makeStrip();
        bindAll(rig);
        const area = attachMapped(rig);
        rig.strip.setHighlightStyle("#ff0000");
        rig.strip.updatePresentation(presentation(twoOutputRows(true), "101", "win-9"));
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        area.setMapped(false);
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1, "stale painted stamp must not dispatch after unmap");
        const requestsAtUnmap = area.repaintRequests;
        const contextsAtUnmap = area.contexts.length;
        rig.strip.setHighlightStyle("#00ff00");
        assert.equal(area.repaintRequests, requestsAtUnmap, "no repaint work while unmapped");
        assert.equal(area.contexts.length, contextsAtUnmap);
        area.setMapped(true);
        const cr = area.contexts.at(-1) as CairoContext;
        assert.ok(
            cr.calls.some((call) => call.op === "setSourceRGBA" && call.args[0] === 0 && call.args[1] === 1),
            "remap repaint must carry the hidden highlight change",
        );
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
        // The owed layout repaints cleanly next time and arms.
        area.queue_repaint();
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 2);
        assert.equal(rig.submitted[1]?.rendererInput.rev, "102");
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
        const cr = area.contexts.at(-1) as CairoContext;
        assert.equal(callsOf(cr, "rectangle").length, 0);
        assert.equal(callsOf(cr, "showText").length, 0);
        assert.equal(area.setWidthCalls.at(-1), 0);
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 1);
        rig.strip.dispose();
        assert.equal(panel.statusArea[PAGER_STRIP_ROLE], undefined);
        assert.equal(area.handlerCount(), 0);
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
        area.setMapped(true);
        rig.strip.updatePresentation(presentation(twoOutputRows(), "101"));
        assert.equal(area.contexts.length, 0, "zero allocation: layout stays pending");
        pressCell(area, 1);
        assert.equal(rig.submitted.length, 0);
        rig.strip.setVisibility(false, false);
        const requests = area.repaintRequests;
        rig.strip.clear();
        assert.equal(area.repaintRequests, requests, "clear does no repaint work while hidden");
        assert.equal(area.contexts.length, 0);
        area.set_size(300, 36);
        rig.strip.setVisibility(true, false);
        assert.equal(area.contexts.length, 1, "re-show paints the cleared (empty) retained input");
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
        area.set_size(300, 36);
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

    it("Activities already hidden at opt-in stays hidden on restore even after Shell shows it during the episode", () => {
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
        // again, but the first observation for this episode -
        // hidden at opt-in - still governs restore.
        rig.strip.setVisibility(true, true);
        __setSessionPanel({ left: ["activities"], center: [], right: [] });
        __fireSessionUpdated();
        assert.equal(activities.visible, false, "strip re-hides after Shell's show");
        assert.ok(activities.hideCalls > hidesAtAttach);
        const showsAtHide = activities.showCalls;
        rig.strip.setVisibility(true, false);
        assert.equal(activities.visible, false, "Shell's re-show is not authority to show an actor hidden at opt-in");
        assert.equal(activities.showCalls, showsAtHide);
        rig.strip.dispose();
        assert.equal(activities.showCalls, showsAtHide, "dispose does not show it either");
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
});
