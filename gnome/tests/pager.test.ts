// Offline behaviour of the non-overlay top-bar pager against
// recording fakes mirroring GNOME 48+ PanelMenu.Button / PopupMenu
// surface shapes (panelMenu.js Button with menu + add_child,
// popupMenu.js PopupMenuItem/PopupSeparatorMenuItem/Ornament, and
// Main.panel.addToStatusArea). Rows are read-only labels rendered
// verbatim from core presentation rows; the only interactive item
// is the Settings quick entry. No workspace selection gesture is
// wired in this unit (broker cannot yet consume rendererInput).
import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { WorldPresentationPagerOutput } from "../../ts/world-client/src/index";
import { GnomeTopBarPager, gnomeTopBarPagerReady } from "../src/pager";
import { gjsFake } from "./gjs/state";
import { __setPagerSurfacePresent } from "./gjs/main";
import { PopupMenuItem } from "./gjs/popupMenu";
import type { FakePopupMenu } from "./gjs/popupMenu";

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

function settingsItem(menu: FakePopupMenu): PopupMenuItem {
    const item = menu.items.find(
        (candidate): candidate is PopupMenuItem =>
            candidate instanceof PopupMenuItem && candidate.label.text.startsWith("OmniTiler Settings"),
    );
    assert.ok(item !== undefined, "settings item missing");
    return item;
}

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

    it("renders core rows grouped by output with current ornament, read-only", () => {
        enablePagerSurface();
        assert.equal(gnomeTopBarPagerReady(), true);
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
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
        assert.deepEqual(labels(menu), [
            "HDMI-A-1",
            "1",
            "2",
            "(separator)",
            "DP-1",
            "1",
            "2 (new)",
            "(separator)",
            "OmniTiler Settings (unavailable)",
        ]);
        const current = menu.items[1] as PopupMenuItem;
        assert.equal(current.ornament, 2);
        assert.equal(current.label.style, "font-weight: bold;");
        assert.equal(current.params?.["reactive"], false);
        assert.equal(current.params?.["can_focus"], false);
        const inactive = menu.items[2] as PopupMenuItem;
        assert.equal(inactive.ornament, 0);
        assert.equal(inactive.label.style, null);
        const trailing = menu.items[6] as PopupMenuItem;
        assert.equal(trailing.label.text, "2 (new)");
        pager.dispose();
    });

    it("skips rebuild for identical visible rows even when the revision bumps", () => {
        enablePagerSurface();
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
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
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "Renamed", current: true })] },
        ];
        pager.update(changed, "rev-2");
        assert.deepEqual(labels(menu), ["HDMI-A-1", "Renamed", "(separator)", "OmniTiler Settings (unavailable)"]);
        assert.notEqual(menu.items[1], firstItems[1]);
        pager.dispose();
    });

    it("renders suspended-output rows verbatim with no invented miniatures", () => {
        enablePagerSurface();
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
        const rows: WorldPresentationPagerOutput[] = [
            {
                out: "HDMI-A-1",
                workspaces: [
                    ws({ id: "ws-a", label: "1", windows: [] }),
                    ws({ id: "ws-b", label: "2", windows: [] }),
                ],
            },
        ];
        pager.update(rows, "rev-suspended");
        assert.deepEqual(labels(menuOf(pager)), [
            "HDMI-A-1",
            "1",
            "2",
            "(separator)",
            "OmniTiler Settings (unavailable)",
        ]);
        pager.dispose();
    });

    it("clears workspace rows, keeps Settings, and rebuilds on next update", () => {
        enablePagerSurface();
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1" })] },
        ];
        pager.update(rows, "rev-1");
        pager.clear();
        assert.deepEqual(labels(menuOf(pager)), ["OmniTiler Settings (unavailable)"]);
        pager.update(rows, "rev-1");
        assert.deepEqual(labels(menuOf(pager)), ["HDMI-A-1", "1", "(separator)", "OmniTiler Settings (unavailable)"]);
        pager.dispose();
    });

    it("launches the installed settings app, refuses cleanly when absent", () => {
        enablePagerSurface();
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
        settingsItem(menuOf(pager)).__fireActivate();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, []);
        const unavailableAtAttach = settingsItem(menuOf(pager));
        assert.equal(unavailableAtAttach.label.text, "OmniTiler Settings (unavailable)");
        assert.equal(unavailableAtAttach.params?.["reactive"], false);

        gjsFake.pagerSettingsDesktop = "com.omnitiler.Settings.desktop";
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
        pager.update([], "rev-empty");
        assert.deepEqual(labels(menuOf(pager)), ["OmniTiler Settings (unavailable)"]);
        pager.dispose();
    });

    it("probes GioUnix before Gio for the settings launcher and falls back to Gio", () => {
        enablePagerSurface();
        const pager = new GnomeTopBarPager();
        assert.equal(pager.attach(), true);
        const rows: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "1" })] },
        ];
        // GioUnix present: resolved and launched through it first.
        gjsFake.pagerSettingsUnixDesktop = "com.omnitiler.Settings.desktop";
        pager.update(rows, "rev-1");
        assert.equal(settingsItem(menuOf(pager)).label.text, "OmniTiler Settings");
        gjsFake.pagerSettingsProbes.length = 0;
        settingsItem(menuOf(pager)).__fireActivate();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, [
            { id: "com.omnitiler.Settings.desktop", uris: [] },
        ]);
        assert.equal(gjsFake.pagerSettingsProbes[0], "gio-unix");
        // GioUnix absent (null there): the Gio fallback still resolves
        // and launches, probing GioUnix first.
        gjsFake.pagerSettingsUnixDesktop = null;
        gjsFake.pagerSettingsDesktop = "com.omnitiler.Settings.desktop";
        gjsFake.pagerSettingsLaunches.length = 0;
        gjsFake.pagerSettingsProbes.length = 0;
        const changed: WorldPresentationPagerOutput[] = [
            { out: "HDMI-A-1", workspaces: [ws({ id: "ws-a", label: "Renamed", current: true })] },
        ];
        pager.update(changed, "rev-2");
        assert.equal(settingsItem(menuOf(pager)).label.text, "OmniTiler Settings");
        assert.deepEqual(gjsFake.pagerSettingsProbes.slice(0, 2), ["gio-unix", "gio"]);
        settingsItem(menuOf(pager)).__fireActivate();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, [
            { id: "com.omnitiler.Settings.desktop", uris: [] },
        ]);
        pager.dispose();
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
});
