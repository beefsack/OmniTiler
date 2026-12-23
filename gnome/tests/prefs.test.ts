// Offline behaviour of the report-only preferences window
// (prefs.js) against recording fakes mirroring the GTK4/Adwaita and
// GJS surfaces it touches. Broker status is the watched well-known
// name only; values come from fake GSettings reads and refresh on
// changed signals; the Settings launcher resolves GioUnix first
// with Gio fallback and stays inert when the entry is missing.
import { describe, it } from "node:test";
import assert from "node:assert/strict";

import OmnitilerPreferences from "../prefs.js";
import { gjsFake } from "./gjs/state";
import { __appearPlanner, __fireMutterChanged, __vanishPlanner } from "./gjs/Gio";
import { ActionRow, PreferencesPage } from "./gjs/Adw";
import { Button, Image, __resetGtkShim } from "./gjs/Gtk";
import { __firePrefsChanged } from "./gjs/extensionPrefs";

const SETTINGS_ID = "com.omnitiler.Settings.desktop";

class FakeWindow {
    readonly pages: PreferencesPage[] = [];
    private readonly closeHandlers: Array<() => boolean> = [];

    add(page: PreferencesPage): void {
        assert.ok(page instanceof PreferencesPage, "preferences window requires an Adw.PreferencesPage");
        this.pages.push(page);
    }

    connect(signal: string, callback: () => boolean): number {
        assert.equal(signal, "close-request");
        return this.closeHandlers.push(callback);
    }

    close(): void {
        for (const cb of this.closeHandlers) {
            assert.equal(cb(), false, "the close request must reach the default handler");
        }
    }
}

function setupWindow(configure?: () => void): FakeWindow {
    gjsFake.reset();
    __resetGtkShim();
    configure?.();
    gjsFake.prefsSettingValues = new Map<string, boolean | number>([
        ["gaps-inner", 12],
        ["gaps-outer", 4],
        ["border-enabled", false],
        ["debug-logging", true],
        ["focus-follows-cursor", false],
    ]);
    gjsFake.mutterBooleans.set("workspaces-only-on-primary", true);
    const window = new FakeWindow();
    new OmnitilerPreferences().fillPreferencesWindow(window);
    return window;
}

function rowByTitle(window: FakeWindow, title: string): ActionRow {
    const rows = window.pages.flatMap((page) => page.groups.flatMap((group) =>
        group.children.filter((child): child is ActionRow => child instanceof ActionRow),
    ));
    const row = rows.find((candidate) => candidate.title === title);
    assert.ok(row !== undefined, `row ${title} missing`);
    return row;
}

function openButton(): Button {
    const button = Button.instances[0];
    assert.ok(button !== undefined, "settings button missing");
    return button;
}

describe("preferences window", () => {
    it("determines broker status asynchronously from the watched name", () => {
        const window = setupWindow();
        const status = rowByTitle(window, "Planner service");
        assert.equal(status.subtitle, "Checking...");
        __appearPlanner(":1.42");
        assert.equal(status.subtitle, "Running");
        __vanishPlanner();
        assert.equal(status.subtitle, "Not running");
    });

    it("shows current values read-only, canonical icon, and live refresh", () => {
        const window = setupWindow();
        assert.equal(rowByTitle(window, "Inner gaps").subtitle, "12");
        assert.equal(rowByTitle(window, "Outer gaps").subtitle, "4");
        assert.equal(rowByTitle(window, "Border enabled").subtitle, "Off");
        assert.equal(rowByTitle(window, "Debug logging").subtitle, "On");
        assert.equal(rowByTitle(window, "Focus follows cursor").subtitle, "Off");
        assert.equal(rowByTitle(window, "Workspaces only on primary").subtitle, "On");

        const image = Image.instances[0];
        assert.ok(image !== undefined, "icon image missing");
        assert.equal(image.filePath, "/fake/omnitiler@omnitiler.com/icons/omnitiler.svg");
        assert.equal(image.pixelSize, 48);
        assert.equal(rowByTitle(window, "Planner service").prefixes[0], image);

        gjsFake.prefsSettingValues.set("gaps-inner", 20);
        __firePrefsChanged("gaps-inner");
        assert.equal(rowByTitle(window, "Inner gaps").subtitle, "20");

        // A full-Settings write to a boolean key refreshes its row
        // the same way, without disturbing the int rows.
        gjsFake.prefsSettingValues.set("border-enabled", true);
        __firePrefsChanged("border-enabled");
        assert.equal(rowByTitle(window, "Border enabled").subtitle, "On");
        assert.equal(rowByTitle(window, "Inner gaps").subtitle, "20");

        // A key that becomes unreadable after a change (the fake
        // throws, as a wrong-typed read would) shows Unavailable
        // rather than padding the previous value; a later readable
        // value takes over again.
        gjsFake.prefsSettingValues.delete("debug-logging");
        __firePrefsChanged("debug-logging");
        assert.equal(rowByTitle(window, "Debug logging").subtitle, "Unavailable");
        gjsFake.prefsSettingValues.set("debug-logging", false);
        __firePrefsChanged("debug-logging");
        assert.equal(rowByTitle(window, "Debug logging").subtitle, "Off");

        gjsFake.mutterBooleans.set("workspaces-only-on-primary", false);
        __fireMutterChanged("changed::workspaces-only-on-primary");
        assert.equal(rowByTitle(window, "Workspaces only on primary").subtitle, "Off");
    });

    it("keeps the launcher insensitive and silent when no desktop entry exists", () => {
        const window = setupWindow();
        const button = openButton();
        assert.equal(button.sensitive, false);
        assert.equal(rowByTitle(window, "OmniTiler Settings").subtitle, "Not installed");
        button.__fireClicked();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, []);
    });

    it("launches through GioUnix first when the entry is installed there", () => {
        const window = setupWindow((): void => {
            gjsFake.pagerSettingsUnixDesktop = SETTINGS_ID;
        });
        const button = openButton();
        assert.equal(button.sensitive, true);
        assert.equal(rowByTitle(window, "OmniTiler Settings").subtitle, "Full settings app");
        gjsFake.pagerSettingsProbes.length = 0;
        button.__fireClicked();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, [{ id: SETTINGS_ID, uris: [] }]);
        assert.deepEqual(gjsFake.pagerSettingsProbes, ["gio-unix"]);
    });

    it("falls back to Gio and permits a successful retry after launch replies false", () => {
        const window = setupWindow((): void => {
            gjsFake.pagerSettingsUnixMember = false;
            gjsFake.pagerSettingsDesktop = SETTINGS_ID;
            gjsFake.pagerSettingsLaunchResult = false;
        });
        const button = openButton();
        assert.equal(button.sensitive, true);
        gjsFake.pagerSettingsProbes.length = 0;
        button.__fireClicked();
        const row = rowByTitle(window, "OmniTiler Settings");
        assert.deepEqual(gjsFake.pagerSettingsProbes, ["gio"]);
        assert.deepEqual(gjsFake.pagerSettingsLaunches, [{ id: SETTINGS_ID, uris: [] }]);
        assert.equal(button.sensitive, true);
        assert.equal(row.subtitle, "Could not open OmniTiler Settings");
        gjsFake.pagerSettingsLaunchResult = true;
        button.__fireClicked();
        assert.equal(gjsFake.pagerSettingsLaunches.length, 2);
        assert.equal(button.sensitive, true);
        assert.equal(row.subtitle, "Full settings app");
    });

    it("stays insensitive without probing Gio when GioUnix reports the entry absent", () => {
        const window = setupWindow((): void => {
            // An entry only the Gio fake can see must not resurrect
            // the launcher: a null GioUnix reply means absent, and
            // probing Gio would warn on current GJS.
            gjsFake.pagerSettingsDesktop = SETTINGS_ID;
        });
        const button = openButton();
        assert.equal(button.sensitive, false);
        assert.equal(rowByTitle(window, "OmniTiler Settings").subtitle, "Not installed");
        assert.deepEqual(gjsFake.pagerSettingsProbes, ["gio-unix"]);
        button.__fireClicked();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, []);
    });

    it("stays insensitive without probing Gio when the GioUnix lookup throws", () => {
        const window = setupWindow((): void => {
            gjsFake.pagerSettingsUnixThrows = true;
            gjsFake.pagerSettingsDesktop = SETTINGS_ID;
        });
        const button = openButton();
        assert.equal(button.sensitive, false);
        assert.equal(rowByTitle(window, "OmniTiler Settings").subtitle, "Not installed");
        assert.deepEqual(gjsFake.pagerSettingsProbes, ["gio-unix"]);
        button.__fireClicked();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, []);
    });

    it("reports a thrown launch attempt without disabling the launcher", () => {
        const window = setupWindow((): void => {
            gjsFake.pagerSettingsUnixDesktop = SETTINGS_ID;
            gjsFake.pagerSettingsLaunchThrows = true;
        });
        const button = openButton();
        assert.equal(button.sensitive, true);
        button.__fireClicked();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, []);
        assert.equal(button.sensitive, true);
        assert.equal(rowByTitle(window, "OmniTiler Settings").subtitle, "Could not open OmniTiler Settings");
    });

    it("disables the launcher if the desktop entry disappears while preferences is open", () => {
        const window = setupWindow((): void => {
            gjsFake.pagerSettingsUnixDesktop = SETTINGS_ID;
        });
        const button = openButton();
        gjsFake.pagerSettingsUnixDesktop = null;
        button.__fireClicked();
        assert.deepEqual(gjsFake.pagerSettingsLaunches, []);
        assert.equal(button.sensitive, false);
        assert.equal(rowByTitle(window, "OmniTiler Settings").subtitle, "Not installed");
    });

    it("tears down the watch and settings handlers when the window closes", () => {
        const window = setupWindow();
        const status = rowByTitle(window, "Planner service");
        window.close();
        assert.deepEqual(gjsFake.watches, []);
        __appearPlanner(":1.99");
        assert.equal(status.subtitle, "Checking...");
        gjsFake.prefsSettingValues.set("gaps-inner", 33);
        __firePrefsChanged("gaps-inner");
        assert.equal(rowByTitle(window, "Inner gaps").subtitle, "12");
    });
});
