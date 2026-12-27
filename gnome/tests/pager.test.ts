// Offline behaviour of the non-overlay top-bar pager against
// recording fakes mirroring GNOME 48+ PanelMenu.Button / PopupMenu
// surface shapes (panelMenu.js Button with menu + add_child,
// popupMenu.js PopupMenuItem/PopupSeparatorMenuItem/Ornament, and
// Main.panel.addToStatusArea). Rows render verbatim from core
// presentation rows; a row is reactive only when the host proves
// its identity bound and the rendered revision is canonical, and
// activation submits the stamp captured at render time. The
// Settings quick entry stays separately interactive.
import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WorldPresentationPagerOutput } from "../../ts/world-client/src/index";
import { GnomeTopBarPager, gnomeTopBarPagerReady, type PagerWorkspaceSelectionEntry } from "../src/pager";
import { gjsFake } from "./gjs/state";
import { __setPagerSurfacePresent } from "./gjs/main";
import { FakeFileIcon } from "./gjs/Gio";
import { Button as PanelButton } from "./gjs/panelMenu";
import { BoxLayout, Icon as StIcon } from "./gjs/St";
import { FakePopupMenu, PopupMenuItem, PopupSubMenuMenuItem } from "./gjs/popupMenu";

function resetPager(): void {
    gjsFake.reset();
    __setPagerSurfacePresent(false);
}

function enablePagerSurface(): void {
    resetPager();
    __setPagerSurfacePresent(true);
}

function ws(
    partial: Partial<WorldPresentationPagerOutput["workspaces"][number]> & { id: string },
): WorldPresentationPagerOutput["workspaces"][number] {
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

function menuOf(pager: GnomeTopBarPager): FakePopupMenu {
    const button = (pager as unknown as { button: { menu: FakePopupMenu } | null }).button;
    assert.ok(button !== null, "pager button missing");
    return button.menu;
}

function labels(menu: FakePopupMenu): string[] {
    return menu.items.map((item) =>
        item instanceof PopupMenuItem ? item.label.text : "(separator)",
    );
}

// Fixtures inspect drawn rows, so open the menu (the attach
// skeleton is nonempty, which is what lets open() succeed) and
// keep it open: replies then render immediately, as they did
// when every update rendered unconditionally. Closed-menu
// retention is covered by dedicated tests below.
function openMenu(pager: GnomeTopBarPager): FakePopupMenu {
    const menu = menuOf(pager);
    menu.open();
    assert.equal(menu.isOpen, true, "pager menu should open");
    return menu;
}

function boundKey(out: string, wsId: string): string {
    return `${out}\u0000${wsId}`;
}

// A pager whose bound set the test can flip between updates and
// whose activations record every submitted entry verbatim.
function recordingPager(
    bound: Set<string>,
    submitted: PagerWorkspaceSelectionEntry[],
    accept = true,
    generation?: () => number,
): GnomeTopBarPager {
    return new GnomeTopBarPager({
        workspaceBound: (out: string, wsId: string): boolean => bound.has(boundKey(out, wsId)),
        onWorkspaceActivate: (entry: PagerWorkspaceSelectionEntry): boolean => {
            submitted.push(entry);
            return accept;
        },
        ...(generation !== undefined ? { generation } : {}),
    });
}

function rowItem(menu: FakePopupMenu, label: string): PopupMenuItem {
    const item = menu.items.find(
        (candidate): candidate is PopupMenuItem =>
            candidate instanceof PopupMenuItem && candidate.label.text === label,
    );
    assert.ok(item !== undefined, `pager row ${label} missing`);
    return item;
}

function submenuItem(menu: FakePopupMenu, label: string): PopupSubMenuMenuItem {
    const item = menu.items.find(
        (candidate): candidate is PopupSubMenuMenuItem =>
            candidate instanceof PopupSubMenuMenuItem && candidate.label.text === label,
    );
    assert.ok(item !== undefined, `pager submenu ${label} missing`);
    return item;
}

function childItem(parent: PopupSubMenuMenuItem, label: string): PopupMenuItem {
    const item = parent.menu.items.find(
        (candidate): candidate is PopupMenuItem =>
            candidate instanceof PopupMenuItem && candidate.label.text === label,
    );
    assert.ok(item !== undefined, `submenu child ${label} missing`);
    return item;
}

function settingsItem(menu: FakePopupMenu): PopupMenuItem {
    const item = menu.items.find(
        (candidate): candidate is PopupMenuItem =>
            candidate instanceof PopupMenuItem && candidate.label.text.startsWith("Settings..."),
    );
    assert.ok(item !== undefined, "settings item missing");
    return item;
}

// The skeleton rows every rendered menu carries before any
// output group (provider absent: unknown tiling state).
const SKELETON_LABELS = [
    "Status unavailable",
    "(separator)",
    "Tile current workspace",
    "New workspaces",
    "(separator)",
];

describe("gnome top-bar pager", () => {
    it("reports not ready without the panel surface and refuses attach", () => {
        resetPager();
        assert.equal(gnomeTopBarPagerReady(), false);
        const pager = new GnomeTopBarPager();
        assert.equal(pager.ready, false);
        assert.equal(pager.attach(), false);
        assert.equal(gjsFake.pagerPanelAdds.length, 0);
        pager.dispose();
    });

    it("mounts on a late attach once the panel surface appears and detaches terminally on dispose", () => {
        resetPager();
        const pager = recordingPager(new Set(), []);
        assert.equal(pager.attach(), false);
        assert.equal(pager.ready, false);
        // The surface appears after the first refused attach: a
        // fresh attach mounts for real (no polling involved).
        __setPagerSurfacePresent(true);
        assert.equal(pager.attach(), true);
        assert.equal(pager.ready, true);
        assert.deepEqual(gjsFake.pagerPanelAdds, [
            { role: "omnitiler-pager", position: undefined, box: undefined },
        ]);
        // Dispose is the terminal detach within this lifetime:
        // the surface never reattaches without a new pager.
        pager.dispose();
        assert.equal(pager.ready, false);
        assert.equal(pager.attach(), false);
    });

    it("renders core rows grouped by output with current ornament, inert without activation wiring", () => {
        enablePagerSurface();
        assert.equal(gnomeTopBarPagerReady(), true);
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
        openMenu(pager);
        assert.equal(pager.ready, true);
        assert.deepEqual(gjsFake.pagerPanelAdds, [
            { role: "omnitiler-pager", position: undefined, box: undefined },
        ]);

        const rows: WorldPresentationPagerOutput[] = [
            {
                out: "HDMI-A-1",
                workspaces: [
                    ws({ id: "ws-a", ordinal: 1, label: "1", current: true, occupied: true, containsFocused: true }),
                    ws({ id: "ws-b", ordinal: 2, label: "2" }),
                ],
            },
            {
                out: "DP-1",
                workspaces: [
                    ws({ id: "ws-c", ordinal: 1, label: "1" }),
                    ws({ id: "ws-d", ordinal: 2, label: "2", trailing: true }),
                ],
            },
        ];
        pager.update(rows, "rev-1");
        const menu = menuOf(pager);
        // No geometry is wired here, so both groups sort by key
        // (DP-1 before HDMI-A-1), headings mint as Display N, and
        // labels mint from ordinal + trailing spare - never the
        // wire output id or workspace label.
        assert.deepEqual(labels(menu), [
            ...SKELETON_LABELS,
            "Display 1",
            "Workspace 1",
            "Workspace 2 (spare)",
            "(separator)",
            "Display 2",
            "Workspace 1",
            "Workspace 2",
            "(separator)",
            "Settings...",
        ]);
        // Unknown host state: the current/default rows and the
        // (always-labelled) Settings row render disabled.
        for (const label of ["Status unavailable", "Tile current workspace", "New workspaces", "Settings..."]) {
            const row = rowItem(menu, label);
            assert.equal(row.params?.["reactive"], false, `${label} reactive`);
            assert.equal(row.params?.["can_focus"], false, `${label} can_focus`);
        }
        const current = menu.items[10] as PopupMenuItem;
        assert.equal(current.label.text, "Workspace 1");
        assert.equal(current.ornament, 2);
        assert.equal(current.label.style, "font-weight: bold;");
        assert.equal(current.params?.["reactive"], false);
        assert.equal(current.params?.["can_focus"], false);
        const inactive = menu.items[11] as PopupMenuItem;
        assert.equal(inactive.ornament, 0);
        assert.equal(inactive.label.style, null);
        const trailing = menu.items[7] as PopupMenuItem;
        assert.equal(trailing.label.text, "Workspace 2 (spare)");
        pager.dispose();
    });

    it("orders groups by wired origin and routes sorted rows to their original captured identity", () => {
        enablePagerSurface();
        const bound = new Set([boundKey("HDMI-A-1", "ws-b"), boundKey("DP-1", "ws-c")]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const pager = new GnomeTopBarPager({
            workspaceBound: (out: string, wsId: string): boolean => bound.has(boundKey(out, wsId)),
            onWorkspaceActivate: (entry: PagerWorkspaceSelectionEntry): boolean => {
                submitted.push(entry);
                return true;
            },
            outputGeometries: (): ReadonlyMap<string, { x: number; y: number; w: number; h: number }> => new Map([
                ["HDMI-A-1", { x: 1920, y: 0, w: 1920, h: 1080 }],
                ["DP-1", { x: 0, y: 0, w: 1920, h: 1080 }],
            ]),
        });
        assert.equal(pager.attach(), true);
        openMenu(pager);
        // Input order is HDMI first; wired origins sort DP-1
        // (x=0) to Display 1 and HDMI-A-1 to Display 2.
        const rows: WorldPresentationPagerOutput[] = [
            {
                out: "HDMI-A-1",
                workspaces: [
                    ws({ id: "ws-a", ordinal: 1 }),
                    ws({ id: "ws-b", ordinal: 2 }),
                ],
            },
            {
                out: "DP-1",
                workspaces: [
                    ws({ id: "ws-c", ordinal: 1 }),
                    ws({ id: "ws-d", ordinal: 2, trailing: true }),
                ],
            },
        ];
        pager.update(rows, "9");
        const menu = menuOf(pager);
        assert.deepEqual(labels(menu), [
            ...SKELETON_LABELS,
            "Display 1",
            "Workspace 1",
            "Workspace 2 (spare)",
            "(separator)",
            "Display 2",
            "Workspace 1",
            "Workspace 2",
            "(separator)",
            "Settings...",
        ]);
        // No dispatch at rebuild time, and the unbound spare row
        // stays inert under its sorted position.
        assert.deepEqual(submitted, []);
        assert.equal((menu.items[7] as PopupMenuItem).params?.["reactive"], false);
        // Display 2's Workspace 2 is the second input group's
        // second row (HDMI ws-b): sorted order must not retarget
        // its route onto a render-order cursor neighbour.
        const hdmiRow = menu.items[11] as PopupMenuItem;
        assert.equal(hdmiRow.label.text, "Workspace 2");
        assert.equal(hdmiRow.params?.["reactive"], true);
        hdmiRow.__fireActivate();
        const dpRow = menu.items[6] as PopupMenuItem;
        assert.equal(dpRow.label.text, "Workspace 1");
        dpRow.__fireActivate();
        assert.deepEqual(submitted, [
            {
                op: "select-workspace",
                out: "HDMI-A-1",
                ws: "ws-b",
                rendererInput: { rev: "9", target: { kind: "workspace", out: "HDMI-A-1", ws: "ws-b" } },
            },
            {
                op: "select-workspace",
                out: "DP-1",
                ws: "ws-c",
                rendererInput: { rev: "9", target: { kind: "workspace", out: "DP-1", ws: "ws-c" } },
            },
        ]);
        pager.dispose();
    });

    it("keeps drawn rows and callbacks when geometry shifts without changing rendered order", () => {
        enablePagerSurface();
        const bound = new Set([boundKey("HDMI-A-1", "ws-a")]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        let geometries = new Map<string, { x: number; y: number; w: number; h: number }>([
            ["HDMI-A-1", { x: 0, y: 0, w: 1920, h: 1080 }],
            ["DP-1", { x: 1920, y: 0, w: 1920, h: 1080 }],
        ]);
        const pager = new GnomeTopBarPager({
            workspaceBound: (out: string, wsId: string): boolean => bound.has(boundKey(out, wsId)),
            onWorkspaceActivate: (entry: PagerWorkspaceSelectionEntry): boolean => {
                submitted.push(entry);
                return true;
            },
            outputGeometries: (): ReadonlyMap<string, { x: number; y: number; w: number; h: number }> => geometries,
        });
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", ordinal: 1 })] },
            { out: "DP-1", workspaces: [ws({ id: "ws-c", ordinal: 1 })] },
        ];
        pager.update(rows, "9");
        const menu = menuOf(pager);
        const drawnItems = [...menu.items];
        const drawn = menu.items[6] as PopupMenuItem;
        assert.equal(drawn.label.text, "Workspace 1");
        // Both origins shift by the same offset: rendered order,
        // paint and routes are unchanged, so the drawn rows (and
        // their rev-9 stamps) survive even under a bumped revision.
        geometries = new Map<string, { x: number; y: number; w: number; h: number }>([
            ["HDMI-A-1", { x: 100, y: 0, w: 1920, h: 1080 }],
            ["DP-1", { x: 2020, y: 0, w: 1920, h: 1080 }],
        ]);
        pager.update(rows, "10");
        assert.equal(menu.items.length, drawnItems.length);
        for (let i = 0; i < drawnItems.length; i += 1) {
            assert.equal(menu.items[i], drawnItems[i]);
        }
        drawn.__fireActivate();
        assert.deepEqual(submitted, [{
            op: "select-workspace",
            out: "HDMI-A-1",
            ws: "ws-a",
            rendererInput: { rev: "9", target: { kind: "workspace", out: "HDMI-A-1", ws: "ws-a" } },
        }]);
        pager.dispose();
    });

    it("setHighlightStyle repaints only the current row colour without retiring its activation proof", () => {
        enablePagerSurface();
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const pager = recordingPager(new Set([boundKey("HDMI-A-1", "ws-a")]), submitted);
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", ordinal: 1, current: true }), ws({ id: "ws-b", ordinal: 2 })] },
        ];
        pager.update(rows, "7");
        const menu = menuOf(pager);
        const current = rowItem(menu, "Workspace 1");
        assert.equal(current.label.style, "font-weight: bold;");
        pager.setHighlightStyle("#123456");
        // Immediate in-place repaint: same item, same menu, no
        // new reply/update needed, and no rebuild follows.
        assert.equal(rowItem(menu, "Workspace 1"), current);
        assert.equal(current.label.style, "font-weight: bold; color: #123456;");
        assert.equal(rowItem(menu, "Workspace 2").label.style, null);
        assert.deepEqual(submitted, []);
        current.__fireActivate();
        assert.deepEqual(submitted, [{
            op: "select-workspace",
            out: "HDMI-A-1",
            ws: "ws-a",
            rendererInput: { rev: "7", target: { kind: "workspace", out: "HDMI-A-1", ws: "ws-a" } },
        }]);
        const afterFirst = [...menu.items];
        pager.update(rows, "7");
        for (let i = 0; i < afterFirst.length; i += 1) {
            assert.equal(menu.items[i], afterFirst[i]);
        }
        // Same colour again: no repaint churn, identity preserved.
        pager.setHighlightStyle("#123456");
        pager.update(rows, "7");
        for (let i = 0; i < afterFirst.length; i += 1) {
            assert.equal(menu.items[i], afterFirst[i]);
        }
        // Theme token passes through verbatim for St to resolve,
        // again in place on the same item.
        pager.setHighlightStyle("-st-accent-color");
        assert.equal(rowItem(menu, "Workspace 1"), current);
        assert.equal(current.label.style, "font-weight: bold; color: -st-accent-color;");
        pager.update(rows, "7");
        assert.equal(rowItem(menu, "Workspace 1"), current);
        pager.dispose();
    });

    it("skips rebuild for identical visible rows even when the revision bumps", () => {
        enablePagerSurface();
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1", current: true })] },
        ];
        pager.update(rows, "rev-1");
        const menu = menuOf(pager);
        const firstItems = [...menu.items];
        const firstLabels = labels(menu);
        pager.update(rows, "rev-1");
        assert.deepEqual(labels(menu), firstLabels);
        for (let i = 0; i < firstItems.length; i += 1) {
            assert.equal(menu.items[i], firstItems[i]);
        }
        // Bumped revision, identical visible rows: still no rebuild.
        pager.update(rows, "rev-2");
        assert.deepEqual(labels(menu), firstLabels);
        for (let i = 0; i < firstItems.length; i += 1) {
            assert.equal(menu.items[i], firstItems[i]);
        }
        // Changed rendered rows rebuild even at the same revision.
        const changed: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", ordinal: 2, current: true })] },
        ];
        pager.update(changed, "rev-2");
        // One shown group: heading omitted, rows and the
        // separator before them kept.
        assert.deepEqual(labels(menu), [...SKELETON_LABELS, "Workspace 2", "(separator)", "Settings..."]);
        assert.notEqual(rowItem(menu, "Workspace 2"), firstItems[6]);
        pager.dispose();
    });

    it("renders suspended-output rows verbatim with no invented miniatures", () => {
        enablePagerSurface();
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            {
                out: "HDMI-A-1",
                workspaces: [
                    ws({ id: "ws-a", label: "1", windows: [] }),
                    ws({ id: "ws-b", ordinal: 2, windows: [] }),
                ],
            },
        ];
        pager.update(rows, "rev-suspended");
        assert.deepEqual(labels(menuOf(pager)), [
            ...SKELETON_LABELS,
            "Workspace 1",
            "Workspace 2",
            "(separator)",
            "Settings...",
        ]);
        pager.dispose();
    });

    it("clears workspace rows, keeps Settings, and rebuilds on next update", () => {
        enablePagerSurface();
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1" })] },
        ];
        pager.update(rows, "rev-1");
        pager.clear();
        assert.deepEqual(labels(menuOf(pager)), [...SKELETON_LABELS, "Settings..."]);
        pager.update(rows, "rev-1");
        assert.deepEqual(labels(menuOf(pager)), [...SKELETON_LABELS, "Workspace 1", "(separator)", "Settings..."]);
        pager.dispose();
    });

    it("launches the installed settings app, refuses cleanly when absent", () => {
        enablePagerSurface();
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
        openMenu(pager);
        settingsItem(menuOf(pager)).__fireActivate();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, []);
        const unavailableAtAttach = settingsItem(menuOf(pager));
        assert.equal(unavailableAtAttach.label.text, "Settings...");
        assert.equal(unavailableAtAttach.params?.["reactive"], false);

        gjsFake.pagerSettingsUnixDesktop = "com.omnitiler.Settings.desktop";
        pager.update(
            [{ out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1" })] }],
            "rev-1",
        );
        settingsItem(menuOf(pager)).__fireActivate();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, [
            { id: "com.omnitiler.Settings.desktop", uris: [] },
        ]);
        pager.dispose();
    });

    it("renders no leading separator when there are no pager rows", () => {
        enablePagerSurface();
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
        openMenu(pager);
        pager.update([], "rev-empty");
        assert.deepEqual(labels(menuOf(pager)), [...SKELETON_LABELS, "Settings..."]);
        pager.dispose();
    });

    it("probes GioUnix first for the settings launcher and only falls back to Gio when its member is missing", () => {
        enablePagerSurface();
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1" })] },
        ];
        // GioUnix present: resolved and launched through it first.
        gjsFake.pagerSettingsUnixDesktop = "com.omnitiler.Settings.desktop";
        pager.update(rows, "rev-1");
        assert.equal(settingsItem(menuOf(pager)).label.text, "Settings...");
        gjsFake.pagerSettingsProbes.length = 0;
        settingsItem(menuOf(pager)).__fireActivate();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, [
            { id: "com.omnitiler.Settings.desktop", uris: [] },
        ]);
        assert.deepEqual(gjsFake.pagerSettingsProbes, ["gio-unix"]);
        // Entry absent everywhere: a null GioUnix reply is the
        // answer. Gio is not probed (its DesktopAppInfo name warns
        // on current GJS) even with an entry only Gio can see.
        gjsFake.pagerSettingsUnixDesktop = null;
        gjsFake.pagerSettingsDesktop = "com.omnitiler.Settings.desktop";
        gjsFake.pagerSettingsLaunches.length = 0;
        gjsFake.pagerSettingsProbes.length = 0;
        const changed: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", ordinal: 2, current: true })] },
        ];
        pager.update(changed, "rev-2");
        assert.equal(settingsItem(menuOf(pager)).label.text, "Settings...");
        assert.deepEqual(gjsFake.pagerSettingsProbes, ["gio-unix"]);
        // GioUnix member missing entirely: the Gio fallback resolves
        // and launches instead.
        gjsFake.pagerSettingsUnixMember = false;
        gjsFake.pagerSettingsProbes.length = 0;
        const renamed: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", ordinal: 3, current: true })] },
        ];
        pager.update(renamed, "rev-3");
        assert.equal(settingsItem(menuOf(pager)).label.text, "Settings...");
        assert.deepEqual(gjsFake.pagerSettingsProbes, ["gio"]);
        settingsItem(menuOf(pager)).__fireActivate();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, [
            { id: "com.omnitiler.Settings.desktop", uris: [] },
        ]);
        pager.dispose();
    });

    it("stays unavailable without probing Gio when the GioUnix lookup throws", () => {
        enablePagerSurface();
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
        openMenu(pager);
        gjsFake.pagerSettingsUnixThrows = true;
        // attach() already probed once; scope to the update window.
        gjsFake.pagerSettingsProbes.length = 0;
        gjsFake.pagerSettingsDesktop = "com.omnitiler.Settings.desktop";
        pager.update([], "rev-throw");
        assert.equal(settingsItem(menuOf(pager)).label.text, "Settings...");
        assert.deepEqual(gjsFake.pagerSettingsProbes, ["gio-unix"]);
        pager.dispose();
    });

    it("warns pager-settings-launch-failed when launch replies false", () => {
        enablePagerSurface();
        const warnings: string[] = [];
        const pager = new GnomeTopBarPager({
            logger: {
                info: (): void => undefined,
                warn: (message: string): void => {
                    warnings.push(message);
                },
                debug: (): void => undefined,
            },
        });
        assert.equal(pager.attach(), true);
        openMenu(pager);
        gjsFake.pagerSettingsUnixDesktop = "com.omnitiler.Settings.desktop";
        gjsFake.pagerSettingsLaunchResult = false;
        pager.update([], "rev-1");
        settingsItem(menuOf(pager)).__fireActivate();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, [
            { id: "com.omnitiler.Settings.desktop", uris: [] },
        ]);
        assert.deepEqual(warnings, ["event=pager-settings-launch-failed"]);
        pager.dispose();
    });

    it("paints the bundled symbolic icon from iconPath, else the themed fallback", () => {
        const iconParamsOf = (candidate: GnomeTopBarPager): Record<string, unknown> => {
            const holder = candidate as unknown as { button: PanelButton | null };
            assert.ok(holder.button instanceof PanelButton, "pager button missing");
            const box = holder.button.children[0];
            assert.ok(box instanceof BoxLayout, "pager icon box missing");
            const icon = box.children[0];
            assert.ok(icon instanceof StIcon, "pager icon missing");
            return icon.params;
        };
        enablePagerSurface();
        const withIcon = new GnomeTopBarPager({ iconPath: "/ext/icons/omnitiler-symbolic.svg" });
        assert.equal(withIcon.attach(), true);
        const supplied = iconParamsOf(withIcon);
        assert.ok(supplied["gicon"] instanceof FakeFileIcon);
        assert.equal((supplied["gicon"] as FakeFileIcon).params.file.pathValue, "/ext/icons/omnitiler-symbolic.svg");
        assert.equal(supplied["icon_name"], undefined);
        assert.equal(supplied["style_class"], "system-status-icon");
        withIcon.dispose();

        const plain = new GnomeTopBarPager();
        assert.equal(plain.attach(), true);
        const fallback = iconParamsOf(plain);
        assert.equal(fallback["icon_name"], "view-grid-symbolic");
        assert.equal(fallback["gicon"], undefined);
        plain.dispose();
    });

    it("dispose removes from the panel, destroys the button, and ends updates", () => {
        enablePagerSurface();
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1" })] },
        ];
        pager.update(rows, "rev-1");
        const button = (pager as unknown as { button: { destroyed: boolean } | null }).button;
        assert.ok(button !== null);
        pager.dispose();
        assert.equal(button.destroyed, true);
        assert.deepEqual(gjsFake.pagerPanelRemoves, ["omnitiler-pager"]);
        assert.equal(pager.ready, false);
        pager.update(rows, "rev-2");
        pager.dispose();
    });

    it("activates a proved-bound row with its rendered stamp and leaves unproved rows inert", () => {
        enablePagerSurface();
        const bound = new Set([boundKey("HDMI-A-1", "ws-b")]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const pager = recordingPager(bound, submitted);
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            {
                out: "HDMI-A-1",
                workspaces: [
                    ws({ id: "ws-a", label: "1", current: true }),
                    ws({ id: "ws-b", ordinal: 2 }),
                ],
            },
        ];
        pager.update(rows, "7");
        const menu = menuOf(pager);
        // No dispatch at rebuild time.
        assert.deepEqual(submitted, []);
        const unproved = rowItem(menu, "Workspace 1");
        assert.equal(unproved.params?.["reactive"], false);
        assert.equal(unproved.params?.["can_focus"], false);
        const proved = rowItem(menu, "Workspace 2");
        assert.equal(proved.params?.["reactive"], true);
        assert.equal(proved.params?.["can_focus"], true);
        unproved.__fireActivate();
        assert.deepEqual(submitted, []);
        proved.__fireActivate();
        assert.deepEqual(submitted, [{
            op: "select-workspace",
            out: "HDMI-A-1",
            ws: "ws-b",
            rendererInput: { rev: "7", target: { kind: "workspace", out: "HDMI-A-1", ws: "ws-b" } },
        }]);
        pager.dispose();
    });

    it("fails closed on a non-canonical revision even for a bound row", () => {
        enablePagerSurface();
        const bound = new Set([boundKey("HDMI-A-1", "ws-a")]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const pager = recordingPager(bound, submitted);
        assert.equal(pager.attach(), true);
        openMenu(pager);
        pager.update([{ out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1" })] }], "rev-1");
        const item = rowItem(menuOf(pager), "Workspace 1");
        assert.equal(item.params?.["reactive"], false);
        assert.equal(item.params?.["can_focus"], false);
        item.__fireActivate();
        assert.deepEqual(submitted, []);
        pager.dispose();
    });

    it("retains the original rendered stamp on identical rows under a bumped revision", () => {
        enablePagerSurface();
        const bound = new Set([boundKey("HDMI-A-1", "ws-a")]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const pager = recordingPager(bound, submitted);
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1" })] },
        ];
        pager.update(rows, "1");
        const menu = menuOf(pager);
        const rendered = rowItem(menu, "Workspace 1");
        // Identical display and identity at a newer revision: no
        // rebuild, no submission, and the drawn stamp is kept.
        pager.update(rows, "2");
        assert.equal(rowItem(menu, "Workspace 1"), rendered);
        assert.deepEqual(submitted, []);
        rendered.__fireActivate();
        assert.deepEqual(submitted, [{
            op: "select-workspace",
            out: "HDMI-A-1",
            ws: "ws-a",
            rendererInput: { rev: "1", target: { kind: "workspace", out: "HDMI-A-1", ws: "ws-a" } },
        }]);
        pager.dispose();
    });

    it("rebuilds on binding loss under the same label and rejects the retired row", () => {
        enablePagerSurface();
        const bound = new Set([boundKey("HDMI-A-1", "ws-a")]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const pager = recordingPager(bound, submitted);
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1" })] },
        ];
        pager.update(rows, "1");
        const retired = rowItem(menuOf(pager), "Workspace 1");
        assert.equal(retired.params?.["reactive"], true);
        // Same visible row, binding gone: rebuild inert, and the
        // retired item's callback submits nothing.
        bound.delete(boundKey("HDMI-A-1", "ws-a"));
        pager.update(rows, "2");
        const current = rowItem(menuOf(pager), "Workspace 1");
        assert.notEqual(current, retired);
        assert.equal(current.params?.["reactive"], false);
        assert.deepEqual(submitted, []);
        retired.__fireActivate();
        current.__fireActivate();
        assert.deepEqual(submitted, []);
        pager.dispose();
    });

    it("rebuilds on identity replacement under the same label without retargeting", () => {
        enablePagerSurface();
        const bound = new Set([boundKey("HDMI-A-1", "ws-a"), boundKey("HDMI-A-1", "ws-b")]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const pager = recordingPager(bound, submitted);
        assert.equal(pager.attach(), true);
        openMenu(pager);
        pager.update([{ out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1" })] }], "1");
        const retired = rowItem(menuOf(pager), "Workspace 1");
        // The row at this position disappears and is replaced by a
        // different identity under the same label: the old item
        // must not dispatch its stamp onto the replacement.
        pager.update([{ out: "HDMI-A-1", workspaces: [ws({ id: "ws-b", label: "1" })] }], "2");
        const current = rowItem(menuOf(pager), "Workspace 1");
        assert.notEqual(current, retired);
        assert.deepEqual(submitted, []);
        retired.__fireActivate();
        assert.deepEqual(submitted, []);
        current.__fireActivate();
        assert.deepEqual(submitted, [{
            op: "select-workspace",
            out: "HDMI-A-1",
            ws: "ws-b",
            rendererInput: { rev: "2", target: { kind: "workspace", out: "HDMI-A-1", ws: "ws-b" } },
        }]);
        pager.dispose();
    });

    it("rejects callbacks after clear and dispose with no extra submissions", () => {
        enablePagerSurface();
        const bound = new Set([boundKey("HDMI-A-1", "ws-a")]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const pager = recordingPager(bound, submitted);
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1" })] },
        ];
        pager.update(rows, "1");
        const beforeClear = rowItem(menuOf(pager), "Workspace 1");
        pager.clear();
        beforeClear.__fireActivate();
        assert.deepEqual(submitted, []);
        pager.update(rows, "1");
        const afterClear = rowItem(menuOf(pager), "Workspace 1");
        assert.notEqual(afterClear, beforeClear);
        afterClear.__fireActivate();
        assert.equal(submitted.length, 1);
        pager.dispose();
        afterClear.__fireActivate();
        beforeClear.__fireActivate();
        assert.equal(submitted.length, 1);
    });

    it("rejects a stamp drawn before a host generation change even when the identity rebinds", () => {
        enablePagerSurface();
        const bound = new Set([boundKey("HDMI-A-1", "ws-a")]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        let generation = 1;
        const pager = recordingPager(bound, submitted, true, (): number => generation);
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1" })] },
        ];
        pager.update(rows, "1");
        const before = rowItem(menuOf(pager), "Workspace 1");
        // The generation changes and the same logical identity is
        // bound again there: the pre-change stamp must not submit
        // into the new generation.
        generation = 2;
        before.__fireActivate();
        assert.deepEqual(submitted, []);
        // The covering projection in the new generation rebuilds
        // the row (generation is in the fingerprint) and its fresh
        // stamp submits normally.
        pager.update(rows, "1");
        const after = rowItem(menuOf(pager), "Workspace 1");
        assert.notEqual(after, before);
        assert.equal(after.params?.["reactive"], true);
        after.__fireActivate();
        assert.deepEqual(submitted, [{
            op: "select-workspace",
            out: "HDMI-A-1",
            ws: "ws-a",
            rendererInput: { rev: "1", target: { kind: "workspace", out: "HDMI-A-1", ws: "ws-a" } },
        }]);
        pager.dispose();
    });

    it("a failed rebuild retires old handlers, clears the fingerprint, and retries whole", () => {
        enablePagerSurface();
        const bound = new Set([boundKey("HDMI-A-1", "ws-a")]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const pager = recordingPager(bound, submitted);
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1" })] },
        ];
        pager.update(rows, "1");
        const menu = menuOf(pager);
        const first = rowItem(menu, "Workspace 1");
        first.__fireActivate();
        assert.equal(submitted.length, 1);
        // Force the replacement rebuild to fail midway: the old
        // handler stays retired (invalidated before removeAll)
        // and nothing new is armed.
        const originalAdd = menu.addMenuItem.bind(menu);
        menu.addMenuItem = (): void => {
            throw new Error("menu add failed");
        };
        const changed: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", ordinal: 2 })] },
        ];
        pager.update(changed, "2");
        first.__fireActivate();
        assert.equal(submitted.length, 1);
        // The fingerprint was cleared before the attempt, so the
        // same update retries the whole rebuild once the menu
        // works again, and its freshly armed row submits.
        menu.addMenuItem = originalAdd;
        pager.update(changed, "2");
        const second = rowItem(menu, "Workspace 2");
        assert.notEqual(second, first);
        second.__fireActivate();
        assert.equal(submitted.length, 2);
        assert.deepEqual(submitted[1], {
            op: "select-workspace",
            out: "HDMI-A-1",
            ws: "ws-a",
            rendererInput: { rev: "2", target: { kind: "workspace", out: "HDMI-A-1", ws: "ws-a" } },
        });
        pager.dispose();
    });

    it("renders host menu state and fires toggle, default radios, conflict and Settings", () => {
        enablePagerSurface();
        gjsFake.pagerSettingsUnixDesktop = "com.omnitiler.Settings.desktop";
        const toggles: string[] = [];
        const defaults: boolean[] = [];
        const pager = new GnomeTopBarPager({
            menuState: () => ({
                conflictLabel: "Conflicting GNOME settings...",
                statusLabel: "Status: Running",
                currentTiled: true,
                defaultTiled: false,
                settingsAvailable: true,
                quitSupported: false,
            }),
            onToggleCurrentWorkspace: (): boolean => {
                toggles.push("toggle");
                return true;
            },
            onSetDefaultTiled: (tiled: boolean): boolean => {
                defaults.push(tiled);
                return true;
            },
        });
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const menu = menuOf(pager);
        assert.deepEqual(labels(menu), [
            "Conflicting GNOME settings...",
            "Status: Running",
            "(separator)",
            "Tile current workspace",
            "New workspaces: Floating",
            "(separator)",
            "Settings...",
        ]);
        const current = rowItem(menu, "Tile current workspace");
        assert.equal(current.ornament, 2);
        assert.equal(current.params?.["reactive"], true);
        const defaultsSubmenu = submenuItem(menu, "New workspaces: Floating");
        assert.equal(defaultsSubmenu.params?.["reactive"], true);
        assert.equal(childItem(defaultsSubmenu, "Tiled").ornament, 0);
        assert.equal(childItem(defaultsSubmenu, "Floating").ornament, 1);
        assert.equal(labels(menu).includes("Quit"), false);
        current.__fireActivate();
        assert.deepEqual(toggles, ["toggle"]);
        childItem(defaultsSubmenu, "Tiled").__fireActivate();
        assert.deepEqual(defaults, [true]);
        rowItem(menu, "Conflicting GNOME settings...").__fireActivate();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, [
            { id: "com.omnitiler.Settings.desktop", uris: [] },
        ]);
        settingsItem(menu).__fireActivate();
        assert.equal(gjsFake.pagerSettingsLaunches.length, 2);
        pager.dispose();
    });

    it("disables tiling controls and Settings when host state is unknown", () => {
        enablePagerSurface();
        const toggles: string[] = [];
        const defaults: boolean[] = [];
        const pager = new GnomeTopBarPager({
            menuState: () => ({
                conflictLabel: null,
                statusLabel: null,
                currentTiled: null,
                defaultTiled: null,
                settingsAvailable: false,
                quitSupported: false,
            }),
            onToggleCurrentWorkspace: (): boolean => {
                toggles.push("toggle");
                return true;
            },
            onSetDefaultTiled: (tiled: boolean): boolean => {
                defaults.push(tiled);
                return true;
            },
        });
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const menu = menuOf(pager);
        assert.deepEqual(labels(menu), [...SKELETON_LABELS, "Settings..."]);
        for (const label of ["Tile current workspace", "New workspaces", "Settings..."]) {
            const row = rowItem(menu, label);
            assert.equal(row.params?.["reactive"], false, label);
            row.__fireActivate();
        }
        assert.deepEqual(toggles, []);
        assert.deepEqual(defaults, []);
        assert.deepEqual(gjsFake.pagerSettingsLaunches, []);
        pager.dispose();
    });

    it("refreshMenu rebuilds on host state change keeping the rendered stamp and retiring old rows", () => {
        enablePagerSurface();
        const bound = new Set([boundKey("HDMI-A-1", "ws-a")]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const toggles: string[] = [];
        let hostState = {
            conflictLabel: null,
            statusLabel: "Status: Running" as string | null,
            currentTiled: true as boolean | null,
            defaultTiled: true as boolean | null,
            settingsAvailable: true,
            quitSupported: false,
        };
        const pager = new GnomeTopBarPager({
            workspaceBound: (out: string, wsId: string): boolean => bound.has(boundKey(out, wsId)),
            onWorkspaceActivate: (entry: PagerWorkspaceSelectionEntry): boolean => {
                submitted.push(entry);
                return true;
            },
            menuState: () => hostState,
            onToggleCurrentWorkspace: (): boolean => {
                toggles.push("toggle");
                return true;
            },
            onSetDefaultTiled: (): boolean => true,
        });
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1", current: true })] },
        ];
        pager.update(rows, "7");
        const menu = menuOf(pager);
        const oldRow = rowItem(menu, "Workspace 1");
        oldRow.__fireActivate();
        assert.equal(submitted.length, 1);
        assert.equal(submitted[0]?.rendererInput.rev, "7");
        // Host state flips with no new presentation: refresh
        // re-renders it, retires the old row handler, and the
        // replacement row keeps the rendered revision stamp.
        hostState = { ...hostState, statusLabel: "Status: Paused", currentTiled: false, defaultTiled: false };
        pager.refreshMenu();
        const newRow = rowItem(menu, "Workspace 1");
        assert.notEqual(newRow, oldRow);
        assert.equal(rowItem(menu, "Tile current workspace").ornament, 0);
        const flippedSubmenu = submenuItem(menu, "New workspaces: Floating");
        assert.equal(childItem(flippedSubmenu, "Tiled").ornament, 0);
        assert.equal(childItem(flippedSubmenu, "Floating").ornament, 1);
        oldRow.__fireActivate();
        assert.equal(submitted.length, 1);
        newRow.__fireActivate();
        assert.equal(submitted.length, 2);
        assert.equal(submitted[1]?.rendererInput.rev, "7");
        rowItem(menu, "Tile current workspace").__fireActivate();
        assert.deepEqual(toggles, ["toggle"]);
        pager.dispose();
    });

    it("orders same-origin groups primary-first only on the proved primary", () => {
        enablePagerSurface();
        const bound = new Set([
            boundKey("HDMI-A-1", "ws-a"),
            boundKey("DP-1", "ws-c"),
        ]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const primary = { value: "HDMI-A-1" as string | undefined };
        const pager = new GnomeTopBarPager({
            workspaceBound: (out: string, wsId: string): boolean => bound.has(boundKey(out, wsId)),
            onWorkspaceActivate: (entry: PagerWorkspaceSelectionEntry): boolean => {
                submitted.push(entry);
                return true;
            },
            // Identical origins leave the primary tie-break as
            // the deciding key (code-unit order would put
            // "DP-1" first), so the proved primary must win.
            outputGeometries: (): ReadonlyMap<string, { x: number; y: number; w: number; h: number }> => new Map([
                ["HDMI-A-1", { x: 0, y: 0, w: 1920, h: 1080 }],
                ["DP-1", { x: 0, y: 0, w: 1920, h: 1080 }],
            ]),
            primaryOutput: (): string | undefined => primary.value,
        });
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "DP-1", workspaces: [ws({ id: "ws-c", ordinal: 1 })] },
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", ordinal: 1 })] },
        ];
        pager.update(rows, "9");
        const menu = menuOf(pager);
        const displayIndexes = menu.items
            .map((item, index) => {
                const label = (item as PopupMenuItem).label;
                return label !== null && label !== undefined && label.text.startsWith("Display") ? index : -1;
            })
            .filter((index) => index >= 0);
        assert.equal(displayIndexes.length, 2);
        // Display order follows the primary proof: HDMI-A-1
        // (proved primary) first, DP-1 second; routes stay exact.
        submitted.length = 0;
        (menu.items[displayIndexes[0]! + 1] as PopupMenuItem).__fireActivate();
        (menu.items[displayIndexes[1]! + 1] as PopupMenuItem).__fireActivate();
        assert.deepEqual(submitted.map((entry) => entry.out), ["HDMI-A-1", "DP-1"]);
        pager.dispose();
    });

    it("keeps a PrimaryOnly static secondary workspace listed and actionable in the menu", () => {
        enablePagerSurface();
        const bound = new Set([
            boundKey("HDMI-A-1", "ws-a"),
            boundKey("HDMI-A-1", "ws-b"),
            boundKey("DP-1", "ws-c"),
        ]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const pager = new GnomeTopBarPager({
            workspaceBound: (out: string, wsId: string): boolean => bound.has(boundKey(out, wsId)),
            onWorkspaceActivate: (entry: PagerWorkspaceSelectionEntry): boolean => {
                submitted.push(entry);
                return true;
            },
            outputGeometries: (): ReadonlyMap<string, { x: number; y: number; w: number; h: number }> => new Map([
                ["HDMI-A-1", { x: 0, y: 0, w: 1920, h: 1080 }],
                ["DP-1", { x: 1920, y: 0, w: 1920, h: 1080 }],
            ]),
            primaryOutput: (): string => "HDMI-A-1",
        });
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const rows: WorldPresentationPagerOutput[] = [
            {
                out: "HDMI-A-1",
                workspaces: [
                    ws({ id: "ws-a", ordinal: 1, current: true }),
                    ws({ id: "ws-b", ordinal: 2 }),
                ],
            },
            {
                out: "DP-1",
                workspaces: [ws({ id: "ws-c", ordinal: 1 })],
            },
        ];
        pager.update(rows, "11");
        const menu = menuOf(pager);
        // The static secondary workspace stays listed under its
        // display heading, exactly as core projected it.
        assert.deepEqual(labels(menu), [
            ...SKELETON_LABELS,
            "Display 1",
            "Workspace 1",
            "Workspace 2",
            "(separator)",
            "Display 2",
            "Workspace 1",
            "(separator)",
            "Settings...",
        ]);
        const secondary = menu.items[10] as PopupMenuItem;
        assert.equal(secondary.label.text, "Workspace 1");
        assert.equal(secondary.params?.["reactive"], true, "static secondary row actionable");
        assert.equal(secondary.params?.["can_focus"], true, "static secondary row focusable");
        secondary.__fireActivate();
        assert.deepEqual(submitted, [{
            op: "select-workspace",
            out: "DP-1",
            ws: "ws-c",
            rendererInput: { rev: "11", target: { kind: "workspace", out: "DP-1", ws: "ws-c" } },
        }]);
        const primaryRow = menu.items[7] as PopupMenuItem;
        assert.equal(primaryRow.params?.["reactive"], true, "primary row stays live");
        primaryRow.__fireActivate();
        assert.equal(submitted.length, 2);
        assert.equal(submitted[1]?.out, "HDMI-A-1");
        assert.equal(submitted[1]?.ws, "ws-b");
        pager.dispose();
    });

    it("acts on a positively proved single-cell primary and on multi-cell groups without a primary proof", () => {
        enablePagerSurface();
        const bound = new Set([
            boundKey("HDMI-A-1", "ws-a"),
            boundKey("HDMI-A-1", "ws-b"),
            boundKey("DP-1", "ws-c"),
        ]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const primary = { value: "HDMI-A-1" as string | undefined };
        const pager = new GnomeTopBarPager({
            workspaceBound: (out: string, wsId: string): boolean => bound.has(boundKey(out, wsId)),
            onWorkspaceActivate: (entry: PagerWorkspaceSelectionEntry): boolean => {
                submitted.push(entry);
                return true;
            },
            outputGeometries: (): ReadonlyMap<string, { x: number; y: number; w: number; h: number }> => new Map([
                ["HDMI-A-1", { x: 0, y: 0, w: 1920, h: 1080 }],
                ["DP-1", { x: 1920, y: 0, w: 1920, h: 1080 }],
            ]),
            primaryOutput: (): string | undefined => primary.value,
        });
        assert.equal(pager.attach(), true);
        openMenu(pager);
        const singleRows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", ordinal: 1, current: true })] },
            { out: "DP-1", workspaces: [ws({ id: "ws-c", ordinal: 1 })] },
        ];
        pager.update(singleRows, "21");
        const menu = menuOf(pager);
        // Indices: skeleton 0-4, Display 1 at 5, its row at 6,
        // separator 7, Display 2 at 8, its row at 9.
        const provedPrimary = menu.items[6] as PopupMenuItem;
        assert.equal(provedPrimary.params?.["reactive"], true, "proved primary singleton acts");
        provedPrimary.__fireActivate();
        assert.deepEqual(submitted.map((entry) => entry.ws), ["ws-a"]);
        assert.equal((menu.items[9] as PopupMenuItem).params?.["reactive"], true, "secondary singleton acts");
        (menu.items[9] as PopupMenuItem).__fireActivate();
        assert.equal(submitted.length, 2);
        assert.equal(submitted.at(-1)?.ws, "ws-c");
        // With the primary unproved both singletons still act: a
        // click needs no primary proof, only a proved binding.
        primary.value = undefined;
        pager.update(singleRows, "22");
        assert.equal((menu.items[6] as PopupMenuItem).params?.["reactive"], true);
        assert.equal((menu.items[9] as PopupMenuItem).params?.["reactive"], true);
        (menu.items[6] as PopupMenuItem).__fireActivate();
        (menu.items[9] as PopupMenuItem).__fireActivate();
        assert.equal(submitted.length, 4, "both singletons act without a primary proof");
        // A multi-cell group is never static, even unproved.
        const multiRows: WorldPresentationPagerOutput[] = [
            {
                out: "HDMI-A-1",
                workspaces: [
                    ws({ id: "ws-a", ordinal: 1, current: true }),
                    ws({ id: "ws-b", ordinal: 2 }),
                ],
            },
            { out: "DP-1", workspaces: [ws({ id: "ws-c", ordinal: 1 })] },
        ];
        pager.update(multiRows, "23");
        const multiRow = menu.items[7] as PopupMenuItem;
        assert.equal(multiRow.params?.["reactive"], true, "multi-cell group acts without primary proof");
        multiRow.__fireActivate();
        assert.equal(submitted.at(-1)?.ws, "ws-b");
        assert.equal(submitted.at(-1)?.rendererInput.rev, "23");
        assert.equal((menu.items[10] as PopupMenuItem).params?.["reactive"], true);
        pager.dispose();
    });

    it("surfaces a refused submission without throwing", () => {
        enablePagerSurface();
        const bound = new Set([boundKey("HDMI-A-1", "ws-a")]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const pager = recordingPager(bound, submitted, false);
        assert.equal(pager.attach(), true);
        openMenu(pager);
        pager.update([{ out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1" })] }], "3");
        rowItem(menuOf(pager), "Workspace 1").__fireActivate();
        assert.equal(submitted.length, 1);
        pager.dispose();
    });

    it("retains replies without host reads while closed, renders the latest on open, and updates immediately while open", () => {
        enablePagerSurface();
        const bound = new Set([boundKey("HDMI-A-1", "ws-a"), boundKey("HDMI-A-1", "ws-b")]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const reads = { bound: 0, generation: 0, geometries: 0, primary: 0, menuState: 0 };
        const lastEntry = (): PagerWorkspaceSelectionEntry | undefined => submitted[submitted.length - 1];
        let statusLabel: string | null = "Status: Closed";
        const pager = new GnomeTopBarPager({
            workspaceBound: (out: string, wsId: string): boolean => {
                reads.bound += 1;
                return bound.has(boundKey(out, wsId));
            },
            onWorkspaceActivate: (entry: PagerWorkspaceSelectionEntry): boolean => {
                submitted.push(entry);
                return true;
            },
            generation: (): number => {
                reads.generation += 1;
                return 1;
            },
            outputGeometries: (): ReadonlyMap<string, { x: number; y: number; w: number; h: number }> => {
                reads.geometries += 1;
                return new Map([["HDMI-A-1", { x: 0, y: 0, w: 1920, h: 1080 }]]);
            },
            primaryOutput: (): string => {
                reads.primary += 1;
                return "HDMI-A-1";
            },
            menuState: () => {
                reads.menuState += 1;
                return {
                    conflictLabel: null,
                    statusLabel,
                    currentTiled: null,
                    defaultTiled: null,
                    settingsAvailable: true,
                    quitSupported: false,
                };
            },
        });
        assert.equal(pager.attach(), true);
        const menu = menuOf(pager);
        // The nonempty attach skeleton is drawn while closed,
        // which is what lets a later open() succeed at all.
        const skeletonClosed = [
            "Status: Closed",
            "(separator)",
            "Tile current workspace",
            "New workspaces",
            "(separator)",
            "Settings...",
        ];
        assert.deepEqual(labels(menu), skeletonClosed);
        const afterAttach = { ...reads };
        const rebuildsAfterAttach = menu.removeAllCalls;
        const v1: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", ordinal: 1 })] },
        ];
        const v2: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-b", ordinal: 2 })] },
        ];
        pager.update(v1, "1");
        pager.update(v2, "2");
        pager.refreshMenu();
        // Closed replies only retain the latest input: no host
        // reads, no derivation and no actual rebuild ran, and
        // the drawn skeleton is untouched.
        assert.deepEqual(reads, afterAttach);
        assert.equal(menu.removeAllCalls, rebuildsAfterAttach);
        assert.deepEqual(labels(menu), skeletonClosed);
        assert.deepEqual(submitted, []);
        // Open renders synchronously inside open(): by the time
        // open() returns, the latest retained reply (v2, not v1)
        // is drawn against host state read at open time.
        statusLabel = "Status: Opened";
        menu.open();
        assert.equal(menu.isOpen, true);
        assert.deepEqual(labels(menu), [
            "Status: Opened",
            "(separator)",
            "Tile current workspace",
            "New workspaces",
            "(separator)",
            "Workspace 2",
            "(separator)",
            "Settings...",
        ]);
        assert.equal(reads.menuState, afterAttach.menuState + 1);
        assert.equal(reads.generation, afterAttach.generation + 1);
        assert.equal(reads.geometries, afterAttach.geometries + 1);
        assert.equal(reads.primary, afterAttach.primary + 1);
        assert.equal(reads.bound, afterAttach.bound + 1);
        assert.equal(menu.removeAllCalls, rebuildsAfterAttach + 1);
        rowItem(menu, "Workspace 2").__fireActivate();
        assert.deepEqual(submitted, [{
            op: "select-workspace",
            out: "HDMI-A-1",
            ws: "ws-b",
            rendererInput: { rev: "2", target: { kind: "workspace", out: "HDMI-A-1", ws: "ws-b" } },
        }]);
        // While open, the next reply renders immediately.
        const v3: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-b", ordinal: 3 })] },
        ];
        const readsAtV2 = { ...reads };
        const rebuildsAtV2 = menu.removeAllCalls;
        pager.update(v3, "3");
        assert.ok(labels(menu).includes("Workspace 3"));
        assert.equal(reads.menuState, readsAtV2.menuState + 1);
        assert.equal(menu.removeAllCalls, rebuildsAtV2 + 1);
        rowItem(menu, "Workspace 3").__fireActivate();
        assert.equal(lastEntry()?.rendererInput.rev, "3");
        pager.dispose();
    });

    it("clear and dispose drop retained closed-menu replies so neither re-arms stale work", () => {
        enablePagerSurface();
        const bound = new Set([boundKey("HDMI-A-1", "ws-a"), boundKey("HDMI-A-1", "ws-b")]);
        const submitted: PagerWorkspaceSelectionEntry[] = [];
        const reads = { bound: 0, generation: 0, menuState: 0 };
        const pager = new GnomeTopBarPager({
            workspaceBound: (out: string, wsId: string): boolean => {
                reads.bound += 1;
                return bound.has(boundKey(out, wsId));
            },
            onWorkspaceActivate: (entry: PagerWorkspaceSelectionEntry): boolean => {
                submitted.push(entry);
                return true;
            },
            generation: (): number => {
                reads.generation += 1;
                return 1;
            },
            menuState: () => {
                reads.menuState += 1;
                return {
                    conflictLabel: null,
                    statusLabel: "Status: Running",
                    currentTiled: null,
                    defaultTiled: null,
                    settingsAvailable: true,
                    quitSupported: false,
                };
            },
        });
        assert.equal(pager.attach(), true);
        const menu = openMenu(pager);
        const v1: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", ordinal: 1 })] },
        ];
        pager.update(v1, "1");
        const drawn = rowItem(menu, "Workspace 1");
        menu.close();
        const v2: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-b", ordinal: 2 })] },
        ];
        pager.update(v2, "2");
        assert.equal(rowItem(menu, "Workspace 1"), drawn);
        // Clear while closed drops the retained rev-2 reply and
        // derives nothing; the next open draws the skeleton.
        const readsBeforeClear = { ...reads };
        pager.clear();
        assert.deepEqual(reads, readsBeforeClear);
        drawn.__fireActivate();
        assert.deepEqual(submitted, []);
        menu.open();
        assert.deepEqual(labels(menu), [
            "Status: Running",
            "(separator)",
            "Tile current workspace",
            "New workspaces",
            "(separator)",
            "Settings...",
        ]);
        drawn.__fireActivate();
        assert.deepEqual(submitted, []);
        // A reply accepted after the clear renders normally.
        menu.close();
        pager.update(v2, "2");
        menu.open();
        assert.ok(labels(menu).includes("Workspace 2"));
        rowItem(menu, "Workspace 2").__fireActivate();
        assert.equal(submitted.length, 1);
        assert.deepEqual(submitted, [{
            op: "select-workspace",
            out: "HDMI-A-1",
            ws: "ws-b",
            rendererInput: { rev: "2", target: { kind: "workspace", out: "HDMI-A-1", ws: "ws-b" } },
        }]);
        // Dispose drops the retained rev-3 reply and disconnects
        // the open handler, so no open attempt can re-arm it.
        menu.close();
        const v3: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-b", ordinal: 3 })] },
        ];
        pager.update(v3, "3");
        const readsBeforeDispose = { ...reads };
        pager.dispose();
        assert.equal(menu.destroyed, true);
        menu.open();
        assert.equal(menu.isOpen, false);
        assert.deepEqual(reads, readsBeforeDispose);
        assert.equal(submitted.length, 1);
        pager.update(v3, "4");
        assert.deepEqual(reads, readsBeforeDispose);
    });
});
