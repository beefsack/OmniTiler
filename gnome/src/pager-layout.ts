// Pure GNOME top-bar pager layout: turns core pager rows plus the
// host's monitor geometries into drawing-area-local pixels. This module
// owns no GNOME surface and no workspace policy; the pager renderer
// paints exactly what it returns.
//
// Unlike the macOS pager painter, which aspect-fits the union of the
// window frames into its miniature band, GNOME fits each output's full
// monitor geometry into the same miniature band in every cell, so the
// miniatures carry absolute monitor-relative positions. The band spans
// the cell's full height inside a 1px inset, and the painter centres
// the workspace number over the miniatures. The per-window focus rule
// matches the macOS/Windows painters: a miniature is focused only when
// its workspace contains the focused window AND the reply foreground
// token names exactly that window (a stale or empty token marks
// nothing). Window frames are clipped against their own output;
// unreadable geometry paints no miniatures rather than guessed ones.

import type { WorldPresentationPagerOutput } from "../../ts/world-client/src/index";

// Layout values are actor units. The base cell (48x28) is authored
// at theme scale factor 1 and multiplied by the live factor
// (presentation.ts `themeScaleFactor`: `StThemeContext.scale-factor`
// for the stage, falling back to 1 when unreadable), so at factor 2
// the strip allocates and paints at twice the base size while every
// decision stays identical. GNOME 51.2 (`src/st/st-theme-node.c`
// `get_length_from_term_int`, `src/st/st-drawing-area.c`
// `cairo_surface_set_device_scale`): CSS px lengths round-trip
// through the same factor, and DrawingArea Cairo paints in actor
// units - so CSS lengths divide by the factor
// (`cssPxFromActorUnits`), never the reverse.
export function scaleActorUnits(value: number, scaleFactor: number): number {
    return value * scaleFactor;
}

// Fixed logical cell width: every cell is exactly this wide, so hit
// testing is plain division against the scaled cell width.
export const PAGER_CELL_WIDTH = 48;
// Logical strip height in the same drawing-area pixels.
export const PAGER_HEIGHT = 28;

// The miniature band inside every cell, in drawing-area-local logical
// pixels relative to the cell's left edge: a 1px inset on every side,
// so the band is the full cell height minus the inset (26px).
const MINIATURE_BAND_INSET = 1;

// Icon fit thresholds in base (factor-1) units; actor-unit extents
// scale by the factor at layout.
const MINIATURE_ICON_INSET = 2;
export const PAGER_ICON_MIN_SIDE = 8;
export const PAGER_ICON_MAX_SIDE = 16;

export interface PagerOutputGeometry {
    readonly x: number;
    readonly y: number;
    readonly w: number;
    readonly h: number;
}

export interface PagerMiniatureIconLayout {
    readonly x: number;
    readonly y: number;
    readonly w: number;
    readonly h: number;
}

export interface PagerMiniatureLayout {
    readonly x: number;
    readonly y: number;
    readonly w: number;
    readonly h: number;
    readonly focused: boolean;
    // Stable sequence id of the row window this miniature paints.
    // The strip keys icon resolution and retained actors by it, so
    // miniature identity (not just pixels) reaches equality: two
    // layouts with identical rectangles but different windows carry
    // different artwork.
    readonly win: string;
    // Centred icon rectangle inside the miniature, or null when the
    // miniature cannot fit a legible icon (see
    // pagerIconRectForMiniature).
    readonly icon: PagerMiniatureIconLayout | null;
}

// Windows miniature icon sizing (`pager_icons.rs`
// `icon_rect_for_mini` at 96 DPI, i.e. logical px here): the usable
// area is the miniature minus border plus padding (2px on every
// side); artwork needs at least 8px and caps at 16px. Actor-unit
// extents scale the inset and thresholds by the factor; at factor
// 1 this is the base math verbatim.
export function pagerIconRectForMiniature(
    x: number,
    y: number,
    w: number,
    h: number,
    scaleFactor = 1,
): PagerMiniatureIconLayout | null {
    const inset = MINIATURE_ICON_INSET * scaleActorUnits(1, scaleFactor);
    const minSide = scaleActorUnits(PAGER_ICON_MIN_SIDE, scaleFactor);
    const maxSide = scaleActorUnits(PAGER_ICON_MAX_SIDE, scaleFactor);
    const availW = w - inset * 2;
    const availH = h - inset * 2;
    if (availW < minSide || availH < minSide) {
        return null;
    }
    const side = Math.min(maxSide, availW, availH);
    return {
        x: x + Math.floor((w - side) / 2),
        y: y + Math.floor((h - side) / 2),
        w: side,
        h: side,
    };
}

export interface PagerCellLayout {
    readonly out: string;
    readonly ws: string;
    readonly x: number;
    readonly number: number;
    readonly current: boolean;
    readonly miniatures: readonly PagerMiniatureLayout[];
}

export interface PagerLayout {
    readonly width: number;
    readonly height: number;
    readonly cells: readonly PagerCellLayout[];
    readonly separators: readonly number[];
}

interface DecoratedRow {
    readonly row: WorldPresentationPagerOutput;
    readonly geometry: PagerOutputGeometry | undefined;
}

// Code-unit string order (never locale-aware): the deterministic
// fallback for every tie the geometry and the primary rank leave open.
function compareIds(a: string, b: string): number {
    return a < b ? -1 : a > b ? 1 : 0;
}

// A geometry is readable only when every extent is finite and the
// monitor has positive area; anything else sorts after the known
// geometries and paints no miniatures.
function readableGeometry(
    geometry: PagerOutputGeometry | undefined,
): PagerOutputGeometry | undefined {
    if (geometry === undefined) {
        return undefined;
    }
    const { x, y, w, h } = geometry;
    return Number.isFinite(x) && Number.isFinite(y) && Number.isFinite(w) && Number.isFinite(h) && w > 0 && h > 0
        ? geometry
        : undefined;
}

function compareRows(a: DecoratedRow, b: DecoratedRow, primary: string | undefined): number {
    if (a.geometry !== undefined && b.geometry !== undefined) {
        if (a.geometry.x !== b.geometry.x) {
            return a.geometry.x - b.geometry.x;
        }
        if (a.geometry.y !== b.geometry.y) {
            return a.geometry.y - b.geometry.y;
        }
        const aPrimary = a.row.out === primary ? 0 : 1;
        const bPrimary = b.row.out === primary ? 0 : 1;
        if (aPrimary !== bPrimary) {
            return aPrimary - bPrimary;
        }
        return compareIds(a.row.out, b.row.out);
    }
    if (a.geometry !== undefined) {
        return -1;
    }
    if (b.geometry !== undefined) {
        return 1;
    }
    return compareIds(a.row.out, b.row.out);
}

function pagerIconRectsEqual(
    a: PagerMiniatureIconLayout | null,
    b: PagerMiniatureIconLayout | null,
): boolean {
    if (a === null || b === null) {
        return a === b;
    }
    return a.x === b.x && a.y === b.y && a.w === b.w && a.h === b.h;
}

function layoutMiniatures(
    workspace: WorldPresentationPagerOutput["workspaces"][number],
    geometry: PagerOutputGeometry | undefined,
    foreground: string,
    cellX: number,
    scaleFactor: number,
): readonly PagerMiniatureLayout[] {
    if (geometry === undefined || workspace.windows.length === 0) {
        return [];
    }
    const inset = scaleActorUnits(MINIATURE_BAND_INSET, scaleFactor);
    const bandX = cellX + inset;
    const bandY = inset;
    const bandW = scaleActorUnits(PAGER_CELL_WIDTH, scaleFactor) - inset * 2;
    const bandH = scaleActorUnits(PAGER_HEIGHT, scaleFactor) - inset * 2;
    // Aspect-fit the full monitor geometry, centered, into the band.
    const scale = Math.min(bandW / geometry.w, bandH / geometry.h);
    const fitW = geometry.w * scale;
    const fitH = geometry.h * scale;
    const fitX = bandX + (bandW - fitW) / 2;
    const fitY = bandY + (bandH - fitH) / 2;
    const fitRight = fitX + fitW;
    const fitBottom = fitY + fitH;
    const miniatures: PagerMiniatureLayout[] = [];
    for (const window of workspace.windows) {
        const [frameX, frameY, frameW, frameH] = window.frame;
        if (
            !Number.isFinite(frameX) || !Number.isFinite(frameY)
            || !Number.isFinite(frameW) || !Number.isFinite(frameH)
            || frameW <= 0 || frameH <= 0
        ) {
            continue;
        }
        const scaledLeft = fitX + (frameX - geometry.x) * scale;
        const scaledTop = fitY + (frameY - geometry.y) * scale;
        const left = Math.max(scaledLeft, fitX);
        const right = Math.min(scaledLeft + frameW * scale, fitRight);
        const top = Math.max(scaledTop, fitY);
        const bottom = Math.min(scaledTop + frameH * scale, fitBottom);
        if (right <= left || bottom <= top) {
            continue;
        }
        // Round the final pixel extents outward, then clip to the band:
        // every surviving positive-area intersection paints at least 1px.
        const x = Math.max(bandX, Math.floor(left));
        const y = Math.max(bandY, Math.floor(top));
        const rightPx = Math.min(bandX + bandW, Math.ceil(right));
        const bottomPx = Math.min(bandY + bandH, Math.ceil(bottom));
        if (rightPx <= x || bottomPx <= y) {
            continue;
        }
        const miniW = rightPx - x;
        const miniH = bottomPx - y;
        miniatures.push({
            x,
            y,
            w: miniW,
            h: miniH,
            focused: workspace.containsFocused && foreground !== "" && window.win === foreground,
            win: window.win,
            icon: pagerIconRectForMiniature(x, y, miniW, miniH, scaleFactor),
        });
    }
    return miniatures;
}

// The one static-secondary verdict both pager surfaces share:
// under PrimaryOnly scope a non-primary output holding exactly
// one workspace has no switchable workspace, so its single row
// stays listed but inert. An unproved primary proves no
// single-cell group primary (no guessed primary); a proved
// primary or a multi-workspace group is never static on this
// ground. The strip counts layout cells per output and the
// menu counts projected workspaces; the verdict is identical.
export function isStaticSecondaryWorkspace(
    primaryOnly: boolean,
    primary: string | undefined,
    out: string,
    workspaceCount: number,
): boolean {
    return primaryOnly === true
        && workspaceCount === 1
        && (primary === undefined || out !== primary);
}

// Lay out one complete strip: outputs ordered left to right by monitor
// geometry (known x, then y, then primary, then code-unit output id;
// unreadable geometries last in code-unit id order), workspaces in the
// core's given order with their 1-based ordinals verbatim, and one
// separator x at the first cell of each output group after the first.
// Empty output groups place no cells and introduce no separator.
export function buildPagerLayout(
    rows: readonly WorldPresentationPagerOutput[],
    foreground: string,
    geometries: ReadonlyMap<string, PagerOutputGeometry>,
    primary: string | undefined,
    scaleFactor = 1,
): PagerLayout {
    const decorated = rows
        .map((row) => ({ row, geometry: readableGeometry(geometries.get(row.out)) }))
        .sort((a, b) => compareRows(a, b, primary));
    const cells: PagerCellLayout[] = [];
    const separators: number[] = [];
    let x = 0;
    let placedGroup = false;
    for (const { row, geometry } of decorated) {
        if (row.workspaces.length === 0) {
            continue;
        }
        if (placedGroup) {
            separators.push(x);
        }
        placedGroup = true;
        for (const workspace of row.workspaces) {
            cells.push({
                out: row.out,
                ws: workspace.id,
                x,
                number: workspace.ordinal,
                current: workspace.current,
                miniatures: layoutMiniatures(workspace, geometry, foreground, x, scaleFactor),
            });
            x += scaleActorUnits(PAGER_CELL_WIDTH, scaleFactor);
        }
    }
    return { width: x, height: scaleActorUnits(PAGER_HEIGHT, scaleFactor), cells, separators };
}

// Equality for the repaint fence: compares what paints (strip size,
// separator and cell positions, workspace numbers, current marks, and
// miniature geometry/focus/icon rect) plus miniature window identity,
// because the retained icon actor for a miniature is keyed by its
// window - identical pixels under a different window carry different
// artwork and must repaint. Output and workspace identities and the
// issuing revision never reach this comparison, so an identity-only
// respelling or a sub-pixel change that rounds to the same extents
// repaints nothing.
export function pagerLayoutsEqual(a: PagerLayout, b: PagerLayout): boolean {
    if (a.width !== b.width || a.height !== b.height || a.separators.length !== b.separators.length) {
        return false;
    }
    for (const [index, separator] of a.separators.entries()) {
        if (separator !== b.separators[index]) {
            return false;
        }
    }
    if (a.cells.length !== b.cells.length) {
        return false;
    }
    for (const [index, left] of a.cells.entries()) {
        const right = b.cells[index];
        if (right === undefined) {
            return false;
        }
        if (left.x !== right.x || left.number !== right.number || left.current !== right.current) {
            return false;
        }
        if (left.miniatures.length !== right.miniatures.length) {
            return false;
        }
        for (const [miniIndex, aMini] of left.miniatures.entries()) {
            const bMini = right.miniatures[miniIndex];
            if (bMini === undefined) {
                return false;
            }
            if (
                aMini.x !== bMini.x || aMini.y !== bMini.y
                || aMini.w !== bMini.w || aMini.h !== bMini.h
                || aMini.focused !== bMini.focused
                || aMini.win !== bMini.win
                || !pagerIconRectsEqual(aMini.icon, bMini.icon)
            ) {
                return false;
            }
        }
    }
    return true;
}
