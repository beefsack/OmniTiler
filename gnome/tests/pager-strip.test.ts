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
import { __setPagerSurfacePresent, panel } from "./gjs/main";
import { DrawingArea, type CairoContext } from "./gjs/St";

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
    __setPagerSurfacePresent(true);
    DrawingArea.instances.length = 0;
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

    it("paints accent current cell, highlight focused rect, separators and numbers from layout", () => {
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
        // Focused miniature fills with the highlight colour
        // only, at exactly the rect the layout computed for the
        // full 1280x720 monitor fitted into the cell band.
        const highlightAt = cr.calls.findIndex(
            (call) => call.op === "setSourceRGBA" && call.args[0] === 1 && call.args[1] === 0 && call.args[2] === 0,
        );
        assert.ok(highlightAt >= 0, "highlight fill missing");
        const focusedRect = cr.calls.slice(highlightAt + 1).find((call) => call.op === "rectangle");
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
        assert.deepEqual(focusedRect?.args, [expectedMini.x, expectedMini.y, expectedMini.w, expectedMini.h]);
        // The outline keeps it visible when highlight and accent match.
        assert.ok(callsOf(cr, "rectangle").some((args) =>
            args[0] === expectedMini.x + 0.5 && args[1] === expectedMini.y + 0.5
            && args[2] === expectedMini.w - 1 && args[3] === expectedMini.h - 1));
        // One separator line at the second output group's edge.
        assert.equal(callsOf(cr, "newPath").length, 1);
        assert.ok(callsOf(cr, "moveTo").some((args) => args[0] === 2 * PAGER_CELL_WIDTH + 0.5 && args[1] === 2));
        assert.ok(callsOf(cr, "lineTo").some((args) => args[0] === 2 * PAGER_CELL_WIDTH + 0.5));
        assert.equal(callsOf(cr, "stroke").length, 2);
        // Workspace numbers verbatim from layout ordinals.
        assert.deepEqual(callsOf(cr, "showText").map((args) => args[0]), ["1", "2", "1"]);
        assert.equal(cr.disposedCount, 1);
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
        assert.ok(greenAt >= 0, "new highlight not painted");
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
        // (#2a82da), while the focused rect still uses red.
        const fallbackAt = cr.calls.findIndex(
            (call) => call.op === "setSourceRGBA"
                && call.args[0] === 42 / 255 && call.args[1] === 130 / 255 && call.args[2] === 218 / 255,
        );
        assert.ok(fallbackAt >= 0, "fallback accent fill missing");
        const fallbackRect = cr.calls.slice(fallbackAt + 1).find((call) => call.op === "rectangle");
        assert.deepEqual(fallbackRect?.args, [1, 1, PAGER_CELL_WIDTH - 2, PAGER_HEIGHT - 2]);
        assert.ok(
            cr.calls.some((call) => call.op === "setSourceRGBA" && call.args[0] === 1 && call.args[1] === 0),
            "highlight focused fill missing",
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
});
