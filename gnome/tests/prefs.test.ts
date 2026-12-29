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
import Gio, { __appearPlanner, __fireMutterChanged, __vanishPlanner } from "./gjs/Gio";
import { ActionRow, PreferencesPage } from "./gjs/Adw";
import { Button, Image, __resetGtkShim } from "./gjs/Gtk";
import { FakePrefsSettings, __firePrefsChanged } from "./gjs/extensionPrefs";

const SETTINGS_ID = "com.omnitiler.Settings.desktop";

class FakeWindow {
    readonly pages: PreferencesPage[] = [];
    private readonly closeHandlers: Array<() => boolean> = [];
    private readonly destroyHandlers: Array<() => void> = [];

    add(page: PreferencesPage): void {
        assert.ok(page instanceof PreferencesPage, "preferences window requires an Adw.PreferencesPage");
        this.pages.push(page);
    }

    connect(signal: string, callback: (() => boolean) | (() => void)): number {
        assert.ok(signal === "close-request" || signal === "destroy", `unexpected window signal ${signal}`);
        if (signal === "close-request") {
            return this.closeHandlers.push(callback as () => boolean);
        }
        this.destroyHandlers.push(callback as () => void);
        return this.destroyHandlers.length;
    }

    close(): void {
        for (const cb of this.closeHandlers) {
            assert.equal(cb(), false, "the close request must reach the default handler");
        }
    }

    destroy(): void {
        for (const cb of [...this.destroyHandlers]) {
            cb();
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
        ["per-display-workspaces", false],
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

interface CleanupCalls {
    unwatched: number[];
    prefsDisconnected: number[];
    mutterDisconnected: number[];
    restore: () => void;
}

function recordCleanupCalls(): CleanupCalls {
    const unwatched: number[] = [];
    const prefsDisconnected: number[] = [];
    const mutterDisconnected: number[] = [];
    const originalUnwatch = Gio.bus_unwatch_name;
    Gio.bus_unwatch_name = (id: number): void => {
        unwatched.push(id);
        originalUnwatch(id);
    };
    const originalPrefsDisconnect = FakePrefsSettings.prototype.disconnect;
    FakePrefsSettings.prototype.disconnect = function (id: number): void {
        prefsDisconnected.push(id);
        originalPrefsDisconnect.call(this, id);
    };
    const originalMutterDisconnect = Gio.Settings.prototype.disconnect;
    Gio.Settings.prototype.disconnect = function (id: number): void {
        mutterDisconnected.push(id);
        originalMutterDisconnect.call(this, id);
    };
    return {
        unwatched,
        prefsDisconnected,
        mutterDisconnected,
        restore: (): void => {
            Gio.bus_unwatch_name = originalUnwatch;
            FakePrefsSettings.prototype.disconnect = originalPrefsDisconnect;
            Gio.Settings.prototype.disconnect = originalMutterDisconnect;
        },
    };
}

function assertCleanupCounts(
    calls: CleanupCalls,
    watchId: number,
): void {
    assert.deepEqual(calls.unwatched, [watchId]);
    assert.deepEqual(gjsFake.watches, []);
    assert.equal(calls.prefsDisconnected.length, 6);
    assert.equal(new Set(calls.prefsDisconnected).size, 6);
    assert.equal(calls.mutterDisconnected.length, 1);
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
        assert.equal(rowByTitle(window, "Workspaces per display (GNOME 50+)").subtitle, "Off");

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

    it("replaces the primary-only wording while workspaces per display is on", () => {
        const window = setupWindow();
        gjsFake.prefsSettingValues.set("per-display-workspaces", true);
        __firePrefsChanged("per-display-workspaces");
        assert.equal(rowByTitle(window, "Workspaces per display (GNOME 50+)").subtitle, "On");
        assert.equal(
            rowByTitle(window, "Workspaces only on primary").subtitle,
            "OmniTiler manages workspaces on each display",
        );
        // The claim also requires Mutter primary-only ON: with it
        // off, the row keeps the ordinary Mutter wording.
        gjsFake.mutterBooleans.set("workspaces-only-on-primary", false);
        __fireMutterChanged("changed::workspaces-only-on-primary");
        assert.equal(rowByTitle(window, "Workspaces only on primary").subtitle, "Off");
        gjsFake.prefsSettingValues.set("per-display-workspaces", false);
        __firePrefsChanged("per-display-workspaces");
        assert.equal(rowByTitle(window, "Workspaces only on primary").subtitle, "Off");
    });

    it("keeps ordinary Mutter wording when GNOME 50+ is not proved", () => {
        for (const version of ["49.8", "50foo", null] as const) {
            const window = setupWindow((): void => {
                gjsFake.shellVersion = version;
            });
            gjsFake.prefsSettingValues.set("per-display-workspaces", true);
            __firePrefsChanged("per-display-workspaces");
            assert.equal(
                rowByTitle(window, "Workspaces only on primary").subtitle,
                "On",
                `ShellVersion ${String(version)} must not claim per-display management`,
            );
            assert.equal(
                rowByTitle(window, "Workspaces per display (GNOME 50+)").subtitle,
                "On",
            );
        }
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

    it("tears down the watch and settings handlers exactly once on destroy", () => {
        for (const signals of [["destroy"], ["close", "destroy"]] as const) {
            const calls = recordCleanupCalls();
            try {
                const window = setupWindow();
                const watch = gjsFake.watches[0];
                assert.ok(watch !== undefined, "planner watch missing");
                assert.equal(gjsFake.watches.length, 1);
                for (const signal of signals) {
                    if (signal === "close") {
                        window.close();
                    } else {
                        window.destroy();
                    }
                }
                assertCleanupCounts(calls, watch.id);
                gjsFake.prefsSettingValues.set("gaps-inner", 33);
                __firePrefsChanged("gaps-inner");
                assert.equal(rowByTitle(window, "Inner gaps").subtitle, "12");
            } finally {
                calls.restore();
            }
        }
    });
});
