// Pure pager layout: monitor-relative scaling into the shared cell
// band, output ordering, the focus rule, and pixel-only equality.
// Geometry cases use a 1280x720 monitor: the 46x26 band (48x28 cell
// with a 1px inset) fits it at scale 46/1280, so the fitted monitor
// is 46x25.875px centered in the band (fit origin x = cellX + 1,
// y = 1.0625).
import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WorldPresentationPagerOutput } from "../../ts/world-client/src/index";
import {
    buildPagerLayout,
    pagerIconRectForMiniature,
    pagerLayoutsEqual,
    PAGER_CELL_WIDTH,
    PAGER_HEIGHT,
    PAGER_SEPARATOR_GAP,
    type PagerLayout,
    type PagerOutputGeometry,
} from "../src/pager-layout";

type PagerWorkspace = WorldPresentationPagerOutput["workspaces"][number];
type PagerWindow = PagerWorkspace["windows"][number];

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

function win(id: string, frame: [number, number, number, number]): PagerWindow {
    return { win: id, frame };
}

function row(out: string, workspaces: PagerWorkspace[]): WorldPresentationPagerOutput {
    return { out, workspaces };
}

function cellAt(layout: PagerLayout, index: number) {
    const cell = layout.cells[index];
    assert.ok(cell !== undefined, `cell ${index} missing`);
    return cell;
}

function geoMap(entries: Readonly<Record<string, PagerOutputGeometry>>): ReadonlyMap<string, PagerOutputGeometry> {
    return new Map(Object.entries(entries));
}

const MONITOR: PagerOutputGeometry = { x: 100, y: 50, w: 1280, h: 720 };

describe("buildPagerLayout miniatures", () => {
    it("scales and offsets frames relative to their own monitor, clips to it, and drops invalid frames", () => {
        const layout = buildPagerLayout(
            [
                row("out-a", [
                    ws({
                        id: "ws-a",
                        windows: [
                            win("inside", [100, 50, 640, 360]),
                            win("partial", [1200, 600, 400, 300]),
                            win("outside", [5000, 50, 100, 100]),
                            win("degenerate", [200, 100, 0, 80]),
                        ],
                    }),
                ]),
                // Same relative frame on a monitor at a different origin:
                // only the cell x moves it.
                row("out-b", [
                    ws({ id: "ws-b", windows: [win("inside-b", [5000, -200, 640, 360])] }),
                ]),
                // No geometry at all: the cell paints, no miniatures.
                row("out-c", [
                    ws({ id: "ws-c", windows: [win("orphan", [0, 0, 800, 600])] }),
                ]),
            ],
            "",
            geoMap({
                "out-a": MONITOR,
                "out-b": { x: 5000, y: -200, w: 1280, h: 720 },
            }),
            undefined,
        );

        assert.equal(layout.height, PAGER_HEIGHT);
        assert.equal(layout.width, 3 * PAGER_CELL_WIDTH + 2 * PAGER_SEPARATOR_GAP);
        assert.deepEqual(layout.separators, [PAGER_CELL_WIDTH, 2 * PAGER_CELL_WIDTH + PAGER_SEPARATOR_GAP]);
        assert.deepEqual(
            layout.cells.map((cell) => [cell.out, cell.ws, cell.x, cell.number, cell.current]),
            [
                ["out-a", "ws-a", 0, 1, false],
                ["out-b", "ws-b", PAGER_CELL_WIDTH + PAGER_SEPARATOR_GAP, 1, false],
                ["out-c", "ws-c", 2 * PAGER_CELL_WIDTH + 2 * PAGER_SEPARATOR_GAP, 1, false],
            ],
        );
        // Inside frame: relative (0,0,640,360) at scale 46/1280 from
        // the fit origin (1, 1.0625) rounds outward to a 23x13 rect.
        // Partial frame: relative (1100,550) scaled, then clipped to
        // the fitted monitor's right/bottom edges (47, 26.9375).
        assert.deepEqual(cellAt(layout, 0).miniatures, [
            { x: 1, y: 1, w: 23, h: 13, focused: false, win: "inside", icon: { x: 8, y: 3, w: 9, h: 9 } },
            { x: 40, y: 20, w: 7, h: 7, focused: false, win: "partial", icon: null },
        ]);
        assert.deepEqual(cellAt(layout, 1).miniatures, [
            { x: 1 + PAGER_CELL_WIDTH + PAGER_SEPARATOR_GAP, y: 1, w: 23, h: 13, focused: false, win: "inside-b", icon: { x: 8 + PAGER_CELL_WIDTH + PAGER_SEPARATOR_GAP, y: 3, w: 9, h: 9 } },
        ]);
        assert.deepEqual(cellAt(layout, 2).miniatures, []);
    });

    it("fits a full 16:9 monitor to the full-height band inside the 1px inset", () => {
        assert.equal(PAGER_CELL_WIDTH, 48);
        assert.equal(PAGER_HEIGHT, 28);
        const layout = buildPagerLayout(
            [row("out-a", [ws({ id: "ws-a", windows: [win("full", [100, 50, 1280, 720])] })])],
            "",
            geoMap({ "out-a": MONITOR }),
            undefined,
        );
        // Scale 46/1280: the fitted monitor is 46x25.875 centred in
        // the 46x26 band at (1, 1), so the full frame rounds outward
        // to the whole band interior on every side.
        assert.deepEqual(cellAt(layout, 0).miniatures, [
            { x: 1, y: 1, w: 46, h: 26, focused: false, win: "full", icon: { x: 16, y: 6, w: 16, h: 16 } },
        ]);
    });

    it("centres a portrait monitor in the band and scales its frames into it", () => {
        const layout = buildPagerLayout(
            [
                row("portrait", [
                    ws({
                        id: "ws-p",
                        windows: [
                            win("full", [0, 0, 720, 1280]),
                            win("quarter", [360, 640, 360, 640]),
                        ],
                    }),
                ]),
            ],
            "",
            geoMap({ portrait: { x: 0, y: 0, w: 720, h: 1280 } }),
            undefined,
        );
        // Scale 26/1280 (height-bound): the fitted monitor is
        // 14.625x26, centred horizontally in the 46px band at
        // x = 16.6875, y = 1, so the full frame rounds to x 16..32.
        assert.deepEqual(cellAt(layout, 0).miniatures, [
            { x: 16, y: 1, w: 16, h: 26, focused: false, win: "full", icon: { x: 18, y: 8, w: 12, h: 12 } },
            { x: 24, y: 14, w: 8, h: 13, focused: false, win: "quarter", icon: null },
        ]);
    });

    it("paints no miniatures for unreadable geometry", () => {
        const layout = buildPagerLayout(
            [
                row("zero-width", [ws({ id: "ws-z", windows: [win("w", [0, 0, 100, 100])] })]),
                row("nan", [ws({ id: "ws-n", windows: [win("w", [0, 0, 100, 100])] })]),
            ],
            "w",
            geoMap({
                "zero-width": { x: 0, y: 0, w: 0, h: 600 },
                nan: { x: Number.NaN, y: 0, w: 800, h: 600 },
            }),
            undefined,
        );
        assert.deepEqual(layout.cells.map((cell) => cell.miniatures), [[], []]);
    });

    it("lays out an empty strip for no rows", () => {
        const layout = buildPagerLayout([], "", geoMap({}), undefined);
        assert.deepEqual(layout, { width: 0, height: PAGER_HEIGHT, cells: [], separators: [] });
    });

    it("scales every extent by the theme factor at factor 2, identities unchanged", () => {
        const rows = [
            row("b", [ws({ id: "ws-b1", windows: [win("win-b", [0, 0, 1920, 1080])] })]),
            row("a", [
                ws({
                    id: "ws-a1", current: true, containsFocused: true,
                    windows: [win("win-a", [100, 50, 1280, 720])],
                }),
                ws({ id: "ws-a2" }),
            ]),
        ];
        const geometries = geoMap({
            a: MONITOR,
            b: { x: 1380, y: 50, w: 1920, h: 1080 },
        });
        const base = buildPagerLayout(rows, "win-a", geometries, "a");
        const scaled = buildPagerLayout(rows, "win-a", geometries, "a", 2);
        assert.equal(scaled.width, base.width * 2);
        assert.equal(scaled.height, base.height * 2);
        assert.deepEqual(scaled.separators, base.separators.map((x) => x * 2));
        assert.deepEqual(
            scaled.cells.map((cell) => [cell.out, cell.ws, cell.x, cell.number, cell.current]),
            base.cells.map((cell) => [cell.out, cell.ws, cell.x * 2, cell.number, cell.current]),
        );
        // Miniature pixel extents double; focus identity and window
        // identity are factor-invariant.
        for (const [index, cell] of scaled.cells.entries()) {
            const baseCell = base.cells[index] as (typeof base.cells)[number];
            assert.equal(cell.miniatures.length, baseCell.miniatures.length);
            for (const [miniIndex, mini] of cell.miniatures.entries()) {
                const baseMini = baseCell.miniatures[miniIndex] as (typeof baseCell.miniatures)[number];
                assert.equal(mini.x, baseMini.x * 2);
                assert.equal(mini.y, baseMini.y * 2);
                assert.equal(mini.w, baseMini.w * 2);
                assert.equal(mini.h, baseMini.h * 2);
                assert.equal(mini.focused, baseMini.focused);
                assert.equal(mini.win, baseMini.win);
                if (baseMini.icon !== null) {
                    assert.notEqual(mini.icon, null);
                    assert.equal(mini.icon?.x, baseMini.icon.x * 2);
                    assert.equal(mini.icon?.y, baseMini.icon.y * 2);
                    assert.equal(mini.icon?.w, baseMini.icon.w * 2);
                    assert.equal(mini.icon?.h, baseMini.icon.h * 2);
                } else {
                    assert.equal(mini.icon, null, "below-fit stays below-fit at factor 2");
                }
            }
        }
        assert.equal(pagerLayoutsEqual(base, scaled), false, "factor change is a visible change");
    });
});

describe("buildPagerLayout output order", () => {
    it("sorts by geometry x then y, primary first on a tie, then code-unit id; unreadable last by id", () => {
        const single = (out: string): WorldPresentationPagerOutput =>
            row(out, [ws({ id: `${out}-ws` })]);
        const layout = buildPagerLayout(
            [
                single("unknown-b"),
                single("b"),
                single("right"),
                single("below"),
                single("A"),
                single("unknown-A"),
                single("z-primary"),
            ],
            "",
            geoMap({
                // Same (0,0) tie: primary first despite its id, then
                // code-unit order ("A" < "b").
                "z-primary": { x: 0, y: 0, w: 800, h: 600 },
                A: { x: 0, y: 0, w: 800, h: 600 },
                b: { x: 0, y: 0, w: 800, h: 600 },
                below: { x: 0, y: 600, w: 800, h: 600 },
                right: { x: 800, y: 0, w: 800, h: 600 },
                // unknown-A / unknown-b have no geometry: after every
                // known output, code-unit order ("A" < "b").
            }),
            "z-primary",
        );
        assert.deepEqual(layout.cells.map((cell) => cell.out), [
            "z-primary",
            "A",
            "b",
            "below",
            "right",
            "unknown-A",
            "unknown-b",
        ]);
        assert.deepEqual(
            layout.cells.map((cell) => cell.x),
            layout.cells.map((_, index) => index * (PAGER_CELL_WIDTH + PAGER_SEPARATOR_GAP)),
        );
        assert.deepEqual(
            layout.separators,
            [1, 2, 3, 4, 5, 6].map((index) => index * (PAGER_CELL_WIDTH + PAGER_SEPARATOR_GAP) - PAGER_SEPARATOR_GAP),
        );
    });

    it("empty output groups place no cells and introduce no orphan separator", () => {
        const layout = buildPagerLayout(
            [
                row("out-a", [ws({ id: "ws-a" })]),
                row("out-empty", []),
                row("out-b", [ws({ id: "ws-b" })]),
            ],
            "",
            geoMap({
                "out-a": { x: 0, y: 0, w: 800, h: 600 },
                "out-empty": { x: 400, y: 0, w: 800, h: 600 },
                "out-b": { x: 800, y: 0, w: 800, h: 600 },
            }),
            undefined,
        );
        assert.equal(layout.width, 2 * PAGER_CELL_WIDTH + PAGER_SEPARATOR_GAP);
        assert.deepEqual(layout.cells.map((cell) => cell.out), ["out-a", "out-b"]);
        assert.deepEqual(layout.separators, [PAGER_CELL_WIDTH]);
    });

    it("a single output group has no separator gap and no uncovered interior", () => {
        const layout = buildPagerLayout(
            [row("out-a", [ws({ id: "ws-a" }), ws({ id: "ws-b" })])],
            "",
            geoMap({ "out-a": { x: 0, y: 0, w: 800, h: 600 } }),
            undefined,
        );
        assert.deepEqual(layout.separators, []);
        assert.equal(layout.width, 2 * PAGER_CELL_WIDTH);
        // Every x in [0, width) lies inside some cell: no gap.
        for (let x = 0; x < layout.width; x += 1) {
            assert.ok(
                layout.cells.some((cell) => x >= cell.x && x < cell.x + PAGER_CELL_WIDTH),
                `x ${x} uncovered`,
            );
        }
    });

    it("the separator gap between groups is covered by no cell", () => {
        const layout = buildPagerLayout(
            [
                row("out-a", [ws({ id: "ws-a" })]),
                row("out-b", [ws({ id: "ws-b" })]),
            ],
            "",
            geoMap({
                "out-a": { x: 0, y: 0, w: 800, h: 600 },
                "out-b": { x: 800, y: 0, w: 800, h: 600 },
            }),
            undefined,
        );
        assert.deepEqual(layout.separators, [PAGER_CELL_WIDTH]);
        const gapStart = PAGER_CELL_WIDTH;
        for (let x = gapStart; x < gapStart + PAGER_SEPARATOR_GAP; x += 1) {
            assert.equal(
                layout.cells.some((cell) => x >= cell.x && x < cell.x + PAGER_CELL_WIDTH),
                false,
                `gap x ${x} covered by a cell`,
            );
        }
        assert.equal(layout.cells[1]?.x, gapStart + PAGER_SEPARATOR_GAP);
    });
});

describe("buildPagerLayout focus", () => {
    const rows: WorldPresentationPagerOutput[] = [
        row("out-a", [
            ws({ id: "token-only", windows: [win("fg-win", [100, 50, 320, 180])] }),
            ws({
                id: "flag-only",
                containsFocused: true,
                windows: [win("other-win", [100, 50, 320, 180])],
            }),
            ws({
                id: "both",
                containsFocused: true,
                windows: [win("fg-win", [100, 50, 320, 180]), win("empty-win", [100, 50, 320, 180])],
            }),
        ]),
    ];
    const geometries = geoMap({ "out-a": MONITOR });

    it("requires containsFocused plus an exact non-empty foreground token", () => {
        const layout = buildPagerLayout(rows, "fg-win", geometries, undefined);
        assert.deepEqual(
            layout.cells.map((cell) => cell.miniatures.map((mini) => mini.focused)),
            [[false], [false], [true, false]],
        );
    });

    it("an empty foreground token focuses nothing, not even an empty window id", () => {
        const layout = buildPagerLayout(rows, "", geometries, undefined);
        assert.deepEqual(
            layout.cells.map((cell) => cell.miniatures.map((mini) => mini.focused)),
            [[false], [false], [false, false]],
        );
        const emptyTokenRow: WorldPresentationPagerOutput[] = [
            row("out-a", [
                ws({
                    id: "both",
                    containsFocused: true,
                    windows: [win("", [100, 50, 320, 180])],
                }),
            ]),
        ];
        const emptyLayout = buildPagerLayout(emptyTokenRow, "", geometries, undefined);
        assert.deepEqual(
            emptyLayout.cells.map((cell) => cell.miniatures.map((mini) => mini.focused)),
            [[false]],
        );
    });
});

describe("pagerIconRectForMiniature", () => {
    it("caps at 16, floors the centred offsets, and omits below the 8px fit", () => {
        // Border+padding 2px per side: usable area is w-4 by h-4.
        // 46x26: side caps at 16, centred with floor offsets.
        assert.deepEqual(pagerIconRectForMiniature(1, 1, 46, 26), { x: 16, y: 6, w: 16, h: 16 });
        // Odd slack floors toward the top-left (Windows integer
        // centring): (23-9)/2 = 7, (13-9)/2 = 2.
        assert.deepEqual(pagerIconRectForMiniature(0, 0, 23, 13), { x: 7, y: 2, w: 9, h: 9 });
        // Exactly at the fit: 12x12 leaves 8x8 usable.
        assert.deepEqual(pagerIconRectForMiniature(5, 5, 12, 12), { x: 7, y: 7, w: 8, h: 8 });
        // One pixel under the fit in either dimension omits the icon.
        assert.equal(pagerIconRectForMiniature(0, 0, 11, 26), null);
        assert.equal(pagerIconRectForMiniature(0, 0, 26, 11), null);
        assert.equal(pagerIconRectForMiniature(0, 0, 1, 1), null);
        // Height-bound and width-bound sides follow the short axis.
        assert.deepEqual(pagerIconRectForMiniature(0, 0, 40, 14), { x: 15, y: 2, w: 10, h: 10 });
        assert.deepEqual(pagerIconRectForMiniature(0, 0, 14, 40), { x: 2, y: 15, w: 10, h: 10 });
    });

    it("scales inset and thresholds by the factor", () => {
        // 24x24 actor units at factor 2 is the 12x12 base fit:
        // usable 16x16, side 16, centred.
        assert.deepEqual(pagerIconRectForMiniature(0, 0, 24, 24, 2), { x: 4, y: 4, w: 16, h: 16 });
        assert.deepEqual(pagerIconRectForMiniature(10, 10, 92, 52, 2), { x: 40, y: 20, w: 32, h: 32 });
        // One actor unit under the scaled fit still omits.
        assert.equal(pagerIconRectForMiniature(0, 0, 22, 52, 2), null);
        assert.equal(pagerIconRectForMiniature(0, 0, 52, 22, 2), null);
    });
});

describe("pagerLayoutsEqual", () => {
    const geometries = geoMap({ a: MONITOR, b: MONITOR });

    function baseLayout(): PagerLayout {
        return buildPagerLayout(
            [
                row("a", [
                    ws({
                        id: "ws-1",
                        ordinal: 2,
                        current: true,
                        containsFocused: true,
                        windows: [win("win-1", [228, 122, 640, 360])],
                    }),
                ]),
                row("b", [ws({ id: "ws-2", ordinal: 3 })]),
            ],
            "win-1",
            geometries,
            undefined,
        );
    }

    it("ignores identity-only respellings: output and workspace ids", () => {
        const base = baseLayout();
        const renamed = buildPagerLayout(
            [
                row("a-renamed", [
                    ws({
                        id: "ws-other",
                        ordinal: 2,
                        current: true,
                        containsFocused: true,
                        windows: [win("win-1", [228, 122, 640, 360])],
                    }),
                ]),
                row("b-renamed", [ws({ id: "ws-other-2", ordinal: 3 })]),
            ],
            "win-1",
            geoMap({ "a-renamed": MONITOR, "b-renamed": MONITOR }),
            undefined,
        );
        assert.notDeepEqual(renamed.cells, base.cells);
        assert.equal(pagerLayoutsEqual(base, renamed), true);
    });

    it("sees a window change under identical pixels (different artwork)", () => {
        const base = baseLayout();
        const swapped = buildPagerLayout(
            [
                row("a", [
                    ws({
                        id: "ws-1",
                        ordinal: 2,
                        current: true,
                        containsFocused: true,
                        windows: [win("win-other", [228, 122, 640, 360])],
                    }),
                ]),
                row("b", [ws({ id: "ws-2", ordinal: 3 })]),
            ],
            "win-other",
            geometries,
            undefined,
        );
        assert.deepEqual(
            swapped.cells.map((cell) => cell.miniatures.map((mini) => [mini.x, mini.y, mini.w, mini.h])),
            base.cells.map((cell) => cell.miniatures.map((mini) => [mini.x, mini.y, mini.w, mini.h])),
        );
        assert.equal(pagerLayoutsEqual(base, swapped), false);
    });

    it("ignores equivalent quantised movement that rounds to the same extents", () => {
        const base = baseLayout();
        const shifted = buildPagerLayout(
            [
                row("a", [
                    ws({
                        id: "ws-1",
                        ordinal: 2,
                        current: true,
                        containsFocused: true,
                        // One source pixel on each axis: still inside the
                        // same rounded pixel extents.
                        windows: [win("win-1", [229, 123, 640, 360])],
                    }),
                ]),
                row("b", [ws({ id: "ws-2", ordinal: 3 })]),
            ],
            "win-1",
            geometries,
            undefined,
        );
        assert.equal(pagerLayoutsEqual(base, shifted), true);
    });

    it("sees number, current, focus, miniature, separator and position changes", () => {
        const base = baseLayout();
        const variants: Array<[string, WorldPresentationPagerOutput[], string]> = [
            [
                "number",
                [
                    row("a", [
                        ws({
                            id: "ws-1",
                            ordinal: 9,
                            current: true,
                            containsFocused: true,
                            windows: [win("win-1", [228, 122, 640, 360])],
                        }),
                    ]),
                    row("b", [ws({ id: "ws-2", ordinal: 3 })]),
                ],
                "win-1",
            ],
            [
                "current",
                [
                    row("a", [
                        ws({
                            id: "ws-1",
                            ordinal: 2,
                            current: false,
                            containsFocused: true,
                            windows: [win("win-1", [228, 122, 640, 360])],
                        }),
                    ]),
                    row("b", [ws({ id: "ws-2", ordinal: 3 })]),
                ],
                "win-1",
            ],
            [
                "focus",
                [
                    row("a", [
                        ws({
                            id: "ws-1",
                            ordinal: 2,
                            current: true,
                            containsFocused: true,
                            windows: [win("win-1", [228, 122, 640, 360])],
                        }),
                    ]),
                    row("b", [ws({ id: "ws-2", ordinal: 3 })]),
                ],
                "someone-else",
            ],
            [
                "miniature moved",
                [
                    row("a", [
                        ws({
                            id: "ws-1",
                            ordinal: 2,
                            current: true,
                            containsFocused: true,
                            windows: [win("win-1", [500, 300, 640, 360])],
                        }),
                    ]),
                    row("b", [ws({ id: "ws-2", ordinal: 3 })]),
                ],
                "win-1",
            ],
            [
                "separator added",
                [
                    row("a", [
                        ws({
                            id: "ws-1",
                            ordinal: 2,
                            current: true,
                            containsFocused: true,
                            windows: [win("win-1", [228, 122, 640, 360])],
                        }),
                        ws({ id: "ws-2", ordinal: 3 }),
                    ]),
                ],
                "win-1",
            ],
        ];
        for (const [name, variantRows, foreground] of variants) {
            const variant = buildPagerLayout(variantRows, foreground, geometries, undefined);
            assert.equal(pagerLayoutsEqual(base, variant), false, name);
        }
        // Identical rebuilds stay equal.
        assert.equal(pagerLayoutsEqual(base, baseLayout()), true);
    });
});
