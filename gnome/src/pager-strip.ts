// Non-overlay top-bar pager strip (GNOME top-bar pager decision):
// a menu-less PanelMenu.Button on the left of Main.panel holding
// one St.DrawingArea that paints every output in one strip from
// the accepted core presentation via buildPagerLayout. The
// app-menu icon (pager.ts) is a separate, independent surface.
// The current cell fills with the Shell accent, resolved through
// the theme node from an inline `-omnitiler-accent-color:
// -st-accent-color;` style (never the stored highlight); the
// stored pager highlight colours only focused rectangles.
// Clicks reuse the menu pager's stamp proof: only the painted
// stamp can dispatch, through the captured (out, ws, rev)
// identity and the host bound proof + submit sink. A PrimaryOnly
// static secondary single cell never arms. While unmapped the
// strip retains only the latest presentation reference (painted
// authority is dropped on unmap) and does no other work. No
// timers, subscriptions, or child churn.

import St, { type CairoColorLike, type CairoContextLike, type DrawingAreaLike } from "gi://St";
import type { ClutterEventLike } from "gi://Clutter";
import * as Main from "resource:///org/gnome/shell/ui/main.js";
import * as PanelMenu from "resource:///org/gnome/shell/ui/panelMenu.js";
import {
    isCanonicalU64,
    isOpaqueId,
    type WorldPresentation,
} from "../../ts/world-client/src/index";
import { FALLBACK_APPEARANCE } from "./appearance";
import { silentLogger, type OmnitilerLogger } from "./log";
import type { PagerWorkspaceSelectionEntry } from "./pager";
import {
    buildPagerLayout,
    pagerLayoutsEqual,
    PAGER_CELL_WIDTH,
    type PagerLayout,
    type PagerOutputGeometry,
} from "./pager-layout";

export const PAGER_STRIP_ROLE = "omnitiler-pager-strip";

const ACCENT_PROPERTY = "-omnitiler-accent-color";
const ACCENT_STYLE = `${ACCENT_PROPERTY}: -st-accent-color;`;
const NUMBER_FONT_SIZE = 10;
const FOREGROUND_MINIATURE_ALPHA = 0.55;
const SEPARATOR_ALPHA = 0.35;

interface StripInput {
    readonly rows: WorldPresentation["pager"];
    readonly rev: string;
    readonly foreground: string;
}

// A computed layout plus its stamp. Pending stamps arm clicks
// only once painted; the painted stamp is the only press source.
interface StripStamp {
    readonly layout: PagerLayout;
    readonly rev: string;
    readonly renderGeneration: number;
    readonly actionable: readonly boolean[];
}

interface RgbaColor {
    readonly r: number;
    readonly g: number;
    readonly b: number;
    readonly a: number;
}

const EMPTY_INPUT: StripInput = { rows: [], rev: "", foreground: "" };

export function gnomePagerStripReady(): boolean {
    try {
        return typeof St.DrawingArea === "function"
            && typeof PanelMenu.Button === "function"
            && typeof Main.panel?.addToStatusArea === "function";
    } catch (error) {
        void error;
        return false;
    }
}

export interface GnomePagerStripOptions {
    readonly logger?: OmnitilerLogger;
    // Host bound proof at layout time (same proof as the menu
    // pager); the submit sink re-proves at press time.
    readonly workspaceBound?: (out: string, wsId: string) => boolean;
    readonly onWorkspaceActivate?: (entry: PagerWorkspaceSelectionEntry) => boolean;
    // Host generation captured per layout, rechecked on press.
    readonly generation?: () => number;
    // Full monitor geometries by output (state.outputs[].full).
    readonly outputGeometries?: () => ReadonlyMap<string, PagerOutputGeometry>;
    // Proved primary output id (primaryOutputId join).
    readonly primaryOutput?: () => string | undefined;
    // Proved PrimaryOnly scope from the enable-time gates.
    readonly primaryOnly?: () => boolean;
}

export class GnomePagerStrip {
    private readonly logger: OmnitilerLogger;
    private readonly workspaceBound: GnomePagerStripOptions["workspaceBound"];
    private readonly onWorkspaceActivate: GnomePagerStripOptions["onWorkspaceActivate"];
    private readonly generation: GnomePagerStripOptions["generation"];
    private readonly outputGeometries: GnomePagerStripOptions["outputGeometries"];
    private readonly primaryOutput: GnomePagerStripOptions["primaryOutput"];
    private readonly primaryOnly: GnomePagerStripOptions["primaryOnly"];
    private button: PanelMenu.PanelButtonLike | null = null;
    private area: DrawingAreaLike | null = null;
    private handlerIds: number[] = [];
    private attached = false;
    private disposed = false;
    private highlightColor: string | null = null;
    private retained: StripInput | null = null;
    private pending: StripStamp | null = null;
    private painted: StripStamp | null = null;
    private widthSet: number | null = null;
    private paintedOffsetX = 0;
    private paintedOffsetY = 0;

    constructor(options: GnomePagerStripOptions = {}) {
        this.logger = options.logger ?? silentLogger;
        this.workspaceBound = options.workspaceBound;
        this.onWorkspaceActivate = options.onWorkspaceActivate;
        this.generation = options.generation;
        this.outputGeometries = options.outputGeometries;
        this.primaryOutput = options.primaryOutput;
        this.primaryOnly = options.primaryOnly;
    }

    get ready(): boolean {
        return this.attached && !this.disposed && this.button !== null && gnomePagerStripReady();
    }

    attach(): boolean {
        if (this.disposed) {
            return false;
        }
        if (this.attached) {
            return this.ready;
        }
        if (!gnomePagerStripReady()) {
            this.logger.warn("event=pager-strip-unavailable-panel-missing");
            return false;
        }
        let button: PanelMenu.PanelButtonLike | null = null;
        let area: DrawingAreaLike | null = null;
        const handlerIds: number[] = [];
        try {
            button = new PanelMenu.Button(0.5, "OmniTiler Workspaces", true);
            area = new St.DrawingArea({ reactive: true });
            area.set_style(ACCENT_STYLE);
            handlerIds.push(area.connect("repaint", (): void => {
                this.onRepaint();
            }));
            handlerIds.push(area.connect("button-press-event", (_area, event): boolean => {
                return this.onPress(event);
            }));
            handlerIds.push(area.connect("notify::mapped", (): void => {
                this.onMapped();
            }));
            button.add_child(area);
            Main.panel.addToStatusArea(PAGER_STRIP_ROLE, button, 0, "left");
            this.button = button;
            this.area = area;
            this.handlerIds = handlerIds;
            this.attached = true;
            return true;
        } catch (error) {
            void error;
            this.logger.warn("event=pager-strip-attach-failed");
            if (area !== null) {
                for (const id of handlerIds) {
                    try {
                        area.disconnect(id);
                    } catch (disconnectError) {
                        void disconnectError;
                    }
                }
            }
            if (button !== null) {
                try {
                    button.destroy();
                } catch (cleanupError) {
                    void cleanupError;
                }
            }
            this.button = null;
            this.area = null;
            this.handlerIds = [];
            this.attached = false;
            return false;
        }
    }

    updatePresentation(presentation: WorldPresentation): void {
        if (this.disposed || !this.attached || this.area === null) {
            return;
        }
        this.retained = {
            rows: presentation.pager,
            rev: presentation.rev,
            foreground: typeof presentation.foreground === "string" ? presentation.foreground : "",
        };
        if (this.area.mapped) {
            this.process(this.retained);
        }
    }

    // Stored highlight push: identical values are no-ops; a
    // change queues a repaint only when a focused rectangle
    // would change colour (and only once mapped).
    setHighlightStyle(color: string): void {
        if (this.disposed || this.highlightColor === color) {
            return;
        }
        this.highlightColor = color;
        const stamp = this.pending ?? this.painted;
        if (stamp === null || !stamp.layout.cells.some((cell) => cell.miniatures.some((mini) => mini.focused))) {
            return;
        }
        if (this.pending === null) {
            this.pending = this.painted;
        }
        this.queueRepaint();
    }

    clear(): void {
        if (this.disposed || !this.attached || this.area === null) {
            return;
        }
        this.retained = EMPTY_INPUT;
        this.pending = null;
        this.painted = null;
        if (this.area.mapped) {
            this.process(EMPTY_INPUT);
        }
    }

    dispose(): void {
        if (this.disposed) {
            return;
        }
        this.disposed = true;
        this.attached = false;
        this.retained = null;
        this.pending = null;
        this.painted = null;
        const area = this.area;
        const button = this.button;
        const handlerIds = this.handlerIds;
        this.area = null;
        this.button = null;
        this.handlerIds = [];
        if (area !== null) {
            for (const id of handlerIds) {
                try {
                    area.disconnect(id);
                } catch (error) {
                    void error;
                }
            }
        }
        if (button !== null) {
            try {
                button.destroy();
            } catch (error) {
                void error;
            }
        }
    }

    // Layout + stamp for one mapped input. Pixel-identical
    // layouts queue nothing: a pending stamp adopts the new
    // identity for the owed paint; a painted stamp adopts it in
    // place because the screen already shows those pixels.
    private process(input: StripInput): void {
        const primary = this.readPrimary();
        const layout = buildPagerLayout(input.rows, input.foreground, this.readGeometries(), primary);
        const primaryOnly = this.readPrimaryOnly();
        const renderGeneration = this.readGeneration();
        const generationReadable = this.generation === undefined || renderGeneration >= 0;
        const revValid = isCanonicalU64(input.rev);
        const cellCounts = new Map<string, number>();
        for (const cell of layout.cells) {
            cellCounts.set(cell.out, (cellCounts.get(cell.out) ?? 0) + 1);
        }
        const actionable = layout.cells.map((cell) => {
            // PrimaryOnly static secondary: a non-primary output
            // with one cell has no switchable workspace. An
            // unproved primary proves no single-cell group.
            const staticSecondary = primaryOnly
                && cellCounts.get(cell.out) === 1
                && (primary === undefined || cell.out !== primary);
            return revValid
                && !staticSecondary
                && this.onWorkspaceActivate !== undefined
                && generationReadable
                && isOpaqueId(cell.out)
                && isOpaqueId(cell.ws)
                && this.workspaceIsBound(cell.out, cell.ws);
        });
        const stamp: StripStamp = { layout, rev: input.rev, renderGeneration, actionable };
        const base = this.pending ?? this.painted;
        if (base !== null && pagerLayoutsEqual(base.layout, layout)) {
            if (this.pending !== null) {
                this.pending = stamp;
            } else {
                this.painted = stamp;
            }
            return;
        }
        this.pending = stamp;
        this.requestWidth(layout.width);
        this.queueRepaint();
    }

    private onMapped(): void {
        const area = this.area;
        if (this.disposed || !this.attached || area === null) {
            return;
        }
        if (!area.mapped) {
            // The buffer is gone while hidden: drop painted
            // authority so no stale stamp can dispatch on reshow.
            this.painted = null;
            this.paintedOffsetX = 0;
            this.paintedOffsetY = 0;
            return;
        }
        if (this.retained !== null) {
            this.process(this.retained);
        }
        // Owed paints (retained layout, highlight-only changes
        // made while hidden) paint now that a buffer exists.
        if (this.pending !== null) {
            this.queueRepaint();
        }
    }

    // The repaint signal carries only the actor; pull the
    // context. A failed paint fails closed: painted authority
    // is dropped, never armed over a cleared buffer.
    private onRepaint(): void {
        const area = this.area;
        if (this.disposed || area === null || !area.mapped) {
            return;
        }
        const stamp = this.pending ?? this.painted;
        let cr: CairoContextLike | null = null;
        let paintedOk = false;
        try {
            cr = area.get_context();
            this.paint(area, cr, stamp);
            paintedOk = true;
        } catch (error) {
            void error;
            this.logger.warn("event=pager-strip-paint-failed");
            this.painted = null;
            this.paintedOffsetX = 0;
            this.paintedOffsetY = 0;
        } finally {
            if (cr !== null) {
                try {
                    cr.$dispose();
                } catch (error) {
                    void error;
                }
            }
        }
        if (paintedOk && stamp !== null && stamp === this.pending) {
            this.painted = stamp;
            this.pending = null;
        }
    }

    private paint(area: DrawingAreaLike, cr: CairoContextLike, stamp: StripStamp | null): void {
        const layout = stamp?.layout ?? null;
        const width = layout?.width ?? 0;
        const height = layout?.height ?? 0;
        const [surfaceW, surfaceH] = area.get_surface_size();
        const offsetX = surfaceW > 0 ? Math.max(0, Math.floor((surfaceW - width) / 2)) : 0;
        const offsetY = surfaceH > 0 ? Math.max(0, Math.floor((surfaceH - height) / 2)) : 0;
        const accent = this.accentColor(area);
        const highlight = this.concreteHighlight() ?? accent;
        const foreground = this.foregroundColor(area, accent);
        cr.save();
        try {
            cr.translate(offsetX, offsetY);
            if (layout !== null) {
                if (layout.separators.length > 0) {
                    cr.setSourceRGBA(foreground.r, foreground.g, foreground.b, foreground.a * SEPARATOR_ALPHA);
                    cr.setLineWidth(1);
                    cr.newPath();
                    for (const x of layout.separators) {
                        cr.moveTo(x + 0.5, 2);
                        cr.lineTo(x + 0.5, Math.max(2, height - 2));
                    }
                    cr.stroke();
                }
                for (const cell of layout.cells) {
                    if (cell.current) {
                        cr.setSourceRGBA(accent.r, accent.g, accent.b, accent.a);
                        cr.rectangle(cell.x + 1, 1, PAGER_CELL_WIDTH - 2, height - 2);
                        cr.fill();
                    }
                    for (const mini of cell.miniatures) {
                        if (mini.focused) {
                            cr.setSourceRGBA(highlight.r, highlight.g, highlight.b, highlight.a);
                        } else {
                            cr.setSourceRGBA(foreground.r, foreground.g, foreground.b, foreground.a * FOREGROUND_MINIATURE_ALPHA);
                        }
                        cr.rectangle(mini.x, mini.y, mini.w, mini.h);
                        cr.fill();
                        // The highlight defaults to the accent that
                        // fills the current cell, so the fill alone
                        // would vanish there: outline it.
                        if (mini.focused) {
                            cr.setSourceRGBA(foreground.r, foreground.g, foreground.b, foreground.a);
                            cr.setLineWidth(1);
                            cr.rectangle(mini.x + 0.5, mini.y + 0.5, mini.w - 1, mini.h - 1);
                            cr.stroke();
                        }
                    }
                    const label = String(cell.number);
                    cr.setSourceRGBA(foreground.r, foreground.g, foreground.b, foreground.a);
                    cr.setFontSize(NUMBER_FONT_SIZE);
                    let textWidth = label.length * NUMBER_FONT_SIZE * 0.6;
                    try {
                        const extents = cr.textExtents(label);
                        if (extents !== null && typeof extents === "object"
                            && Number.isFinite(extents.width) && extents.width >= 0) {
                            textWidth = extents.width;
                        }
                    } catch (error) {
                        void error;
                    }
                    cr.moveTo(cell.x + Math.max(0, (PAGER_CELL_WIDTH - textWidth) / 2), NUMBER_FONT_SIZE);
                    cr.showText(label);
                }
            }
        } finally {
            cr.restore();
        }
        this.paintedOffsetX = offsetX;
        this.paintedOffsetY = offsetY;
    }

    // Presses resolve against the painted stamp only. Event
    // coords are stage coords: transform into actor coords and
    // reject failed transforms and non-primary buttons.
    private onPress(event: ClutterEventLike): boolean {
        const area = this.area;
        const stamp = this.painted;
        if (this.disposed || area === null || stamp === null) {
            return false;
        }
        if (event.get_button() !== 1) {
            return false;
        }
        let pressX: number;
        let pressY: number;
        try {
            const [stageX, stageY] = event.get_coords();
            const [ok, x, y] = area.transform_stage_point(stageX, stageY);
            if (ok !== true || !Number.isFinite(x) || !Number.isFinite(y)) {
                return true;
            }
            pressX = x;
            pressY = y;
        } catch (error) {
            void error;
            return true;
        }
        const localX = pressX - this.paintedOffsetX;
        const localY = pressY - this.paintedOffsetY;
        if (localX < 0 || localY < 0 || localX >= stamp.layout.width || localY >= stamp.layout.height) {
            return true;
        }
        const index = Math.floor(localX / PAGER_CELL_WIDTH);
        const cell = stamp.layout.cells[index];
        if (cell === undefined || localX < cell.x || localX >= cell.x + PAGER_CELL_WIDTH) {
            return true;
        }
        if (stamp.actionable[index] !== true || this.onWorkspaceActivate === undefined) {
            return true;
        }
        if (this.readGeneration() !== stamp.renderGeneration) {
            return true;
        }
        const entry: PagerWorkspaceSelectionEntry = {
            op: "select-workspace",
            out: cell.out,
            ws: cell.ws,
            rendererInput: {
                rev: stamp.rev,
                target: { kind: "workspace", out: cell.out, ws: cell.ws },
            },
        };
        let accepted = false;
        try {
            accepted = this.onWorkspaceActivate(entry) === true;
        } catch (error) {
            void error;
        }
        if (!accepted) {
            this.logger.warn(`event=pager-strip-activation-refused out=${cell.out} ws=${cell.ws}`);
        }
        return true;
    }

    private requestWidth(width: number): void {
        const area = this.area;
        if (area === null || this.widthSet === width) {
            return;
        }
        this.widthSet = width;
        try {
            area.set_width(width);
        } catch (error) {
            void error;
        }
    }

    private queueRepaint(): void {
        const area = this.area;
        if (area === null || !area.mapped) {
            return;
        }
        try {
            area.queue_repaint();
        } catch (error) {
            void error;
            this.logger.warn("event=pager-strip-repaint-failed");
        }
    }

    private nativeColor(color: CairoColorLike | null | undefined): RgbaColor | null {
        if (color === null || color === undefined || typeof color !== "object") {
            return null;
        }
        const { red, green, blue, alpha } = color;
        if (![red, green, blue, alpha].every((v) => typeof v === "number" && Number.isFinite(v))) {
            return null;
        }
        const channel = (v: number): number => Math.min(255, Math.max(0, v)) / 255;
        return { r: channel(red), g: channel(green), b: channel(blue), a: channel(alpha) };
    }

    // Shell accent via the theme node property the inline style
    // defines. The stored highlight never substitutes for it.
    private accentColor(area: DrawingAreaLike): RgbaColor {
        try {
            const [found, color] = area.get_theme_node().lookup_color(ACCENT_PROPERTY, false);
            if (found) {
                return this.nativeColor(color) ?? this.fallbackColor();
            }
        } catch (error) {
            void error;
        }
        return this.fallbackColor();
    }

    private foregroundColor(area: DrawingAreaLike, accent: RgbaColor): RgbaColor {
        try {
            const color = this.nativeColor(area.get_theme_node().get_foreground_color());
            if (color !== null) {
                return color;
            }
        } catch (error) {
            void error;
        }
        return accent;
    }

    // Stored highlight as a concrete colour; the theme token
    // and absent/unparseable values return null (accent rides).
    private concreteHighlight(): RgbaColor | null {
        const color = this.highlightColor;
        if (color === null || color === "" || color === "-st-accent-color") {
            return null;
        }
        const hex = /^#([0-9a-f]{6})([0-9a-f]{2})?$/i.exec(color);
        if (hex !== null) {
            const parsed = Number.parseInt(hex[1] as string, 16);
            return {
                r: ((parsed >> 16) & 0xff) / 255,
                g: ((parsed >> 8) & 0xff) / 255,
                b: (parsed & 0xff) / 255,
                a: hex[2] !== undefined ? Number.parseInt(hex[2], 16) / 255 : 1,
            };
        }
        const rgba = /^rgba\(\s*(\d{1,3})\s*,\s*(\d{1,3})\s*,\s*(\d{1,3})(?:\s*,\s*([0-9.]+))?\s*\)$/i.exec(color);
        if (rgba !== null) {
            const channel = (v: string): number => Math.min(255, Math.max(0, Number(v))) / 255;
            const alpha = rgba[4] !== undefined ? Number(rgba[4]) : 1;
            return {
                r: channel(rgba[1] as string),
                g: channel(rgba[2] as string),
                b: channel(rgba[3] as string),
                a: Number.isFinite(alpha) ? Math.min(1, Math.max(0, alpha)) : 1,
            };
        }
        return null;
    }

    private fallbackColor(): RgbaColor {
        const parsed = /^#([0-9a-f]{6})$/i.exec(FALLBACK_APPEARANCE.colors.pagerHighlight);
        if (parsed === null) {
            return { r: 0.5, g: 0.5, b: 0.5, a: 1 };
        }
        const value = Number.parseInt(parsed[1] as string, 16);
        return {
            r: ((value >> 16) & 0xff) / 255,
            g: ((value >> 8) & 0xff) / 255,
            b: (value & 0xff) / 255,
            a: 1,
        };
    }

    private readGeometries(): ReadonlyMap<string, PagerOutputGeometry> {
        if (this.outputGeometries === undefined) {
            return new Map();
        }
        try {
            const geometries = this.outputGeometries();
            return geometries instanceof Map ? geometries : new Map();
        } catch (error) {
            void error;
            return new Map();
        }
    }

    private readPrimary(): string | undefined {
        if (this.primaryOutput === undefined) {
            return undefined;
        }
        try {
            const primary = this.primaryOutput();
            return typeof primary === "string" && primary.length > 0 ? primary : undefined;
        } catch (error) {
            void error;
            return undefined;
        }
    }

    private readPrimaryOnly(): boolean {
        if (this.primaryOnly === undefined) {
            return false;
        }
        try {
            return this.primaryOnly() === true;
        } catch (error) {
            void error;
            return false;
        }
    }

    private workspaceIsBound(out: string, wsId: string): boolean {
        if (this.workspaceBound === undefined) {
            return false;
        }
        try {
            return this.workspaceBound(out, wsId) === true;
        } catch (error) {
            void error;
            return false;
        }
    }

    private readGeneration(): number {
        if (this.generation === undefined) {
            return 0;
        }
        try {
            const value = this.generation();
            return typeof value === "number" && Number.isSafeInteger(value) ? value : -1;
        } catch (error) {
            void error;
            return -1;
        }
    }
}
