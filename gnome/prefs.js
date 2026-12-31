// Report-only preferences (M4 part 2, D6.1): live broker status,
// current GSettings values, and a launcher for the full Settings
// app. Never writes settings, spawns processes, or calls the
// planner wire; values refresh live on changed signals.

import Adw from "gi://Adw?version=1";
import Gio from "gi://Gio";
import GLib from "gi://GLib";
import Gtk from "gi://Gtk?version=4.0";
import { ExtensionPreferences } from "resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js";
import { launchSettingsApp, resolveSettingsAppInfo } from "./settings-launcher.js";

// Same well-known name the Shell client watches (dbus-client.ts);
// watching it is the whole status surface here, no wire calls.
const PLANNER_SERVICE = "com.omnitiler.Planner";
const MUTTER_SCHEMA = "org.gnome.mutter";
const SHELL_BUS_NAME = "org.gnome.Shell";
const SHELL_OBJECT_PATH = "/org/gnome/Shell";
const SHELL_PROPERTIES_INTERFACE = "org.freedesktop.DBus.Properties";
const SHELL_VERSION_TIMEOUT_MS = 500;
const PER_DISPLAY_MIN_MAJOR = 50;
const NO_VALUE = "Unavailable";
const SETTINGS_SUBTITLE = {
    launched: "Full settings app",
    unavailable: "Not installed",
    failed: "Could not open OmniTiler Settings",
};

// One tri-state read: null (absent reader, throw, wrong type) shows
// as Unavailable instead of failing the window.
function readValue(settings, key, kind) {
    try {
        const getter = settings?.[kind === "bool" ? "get_boolean" : "get_int"];
        if (typeof getter !== "function") {
            return null;
        }
        const value = getter.call(settings, key);
        if (kind === "bool") {
            return typeof value === "boolean" ? (value ? "On" : "Off") : null;
        }
        return typeof value === "number" && Number.isSafeInteger(value) ? String(value) : null;
    } catch (error) {
        void error;
        return null;
    }
}

// Strict major parse: the whole string must be dot-separated
// numeric components, so "50foo" proves nothing.
function parseShellMajor(version) {
    if (typeof version !== "string") {
        return null;
    }
    const match = /^([0-9]+)(?:\.[0-9]+)*$/.exec(version);
    return match === null ? null : Number.parseInt(match[1], 10);
}

function readShellMajor() {
    try {
        const connection = Gio.bus_get_sync(Gio.BusType.SESSION, null);
        const result = connection.call_sync(
            SHELL_BUS_NAME,
            SHELL_OBJECT_PATH,
            SHELL_PROPERTIES_INTERFACE,
            "Get",
            new GLib.Variant("(ss)", [SHELL_BUS_NAME, "ShellVersion"]),
            null,
            Gio.DBusCallFlags?.NO_AUTO_START ?? 0,
            SHELL_VERSION_TIMEOUT_MS,
            null,
        );
        const unpacked = typeof result?.deep_unpack === "function" ? result.deep_unpack() : null;
        const version = Array.isArray(unpacked) ? unpacked[0] : unpacked;
        return parseShellMajor(version);
    } catch (error) {
        void error;
        return null;
    }
}

export default class OmnitilerPreferences extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        const page = new Adw.PreferencesPage();
        window.add(page);
        const handlerIds = [];
        let watchId = 0;
        let closed = false;
        const cleanup = () => {
            if (closed) {
                return;
            }
            closed = true;
            if (watchId !== 0) {
                try { Gio.bus_unwatch_name(watchId); } catch (error) { void error; }
                watchId = 0;
            }
            for (const [settings, id] of handlerIds) {
                try { settings.disconnect(id); } catch (error) { void error; }
            }
            handlerIds.length = 0;
        };
        window.connect("close-request", () => {
            cleanup();
            return false;
        });
        window.connect("destroy", () => {
            cleanup();
        });

        const statusRow = new Adw.ActionRow({ title: "Planner service", subtitle: "Checking..." });
        const icon = this._loadIcon();
        if (icon !== null) {
            try { statusRow.add_prefix?.(icon); } catch (error) { void error; }
        }
        try {
            if (typeof Gio.bus_watch_name === "function") {
                watchId = Gio.bus_watch_name(
                    Gio.BusType.SESSION, PLANNER_SERVICE, Gio.BusNameWatcherFlags.NONE,
                    () => { if (!closed) statusRow.subtitle = "Running"; },
                    () => { if (!closed) statusRow.subtitle = "Not running"; },
                );
            } else {
                statusRow.subtitle = NO_VALUE;
            }
        } catch (error) {
            void error;
            statusRow.subtitle = NO_VALUE;
        }
        const statusGroup = new Adw.PreferencesGroup({ title: "Status" });
        statusGroup.add(statusRow);
        page.add(statusGroup);

        let settings = null;
        try { settings = this.getSettings(); } catch (error) { void error; }
        let mutterSettings = null;
        try { mutterSettings = new Gio.Settings({ schema_id: MUTTER_SCHEMA }); } catch (error) { void error; }

        const addValueRow = (group, title, source, key, kind, afterRefresh) => {
            const row = new Adw.ActionRow({ title, subtitle: NO_VALUE });
            const refresh = () => {
                row.subtitle = readValue(source, key, kind) ?? NO_VALUE;
                afterRefresh?.();
            };
            if (source !== null && typeof source.connect === "function") {
                try { handlerIds.push([source, source.connect(`changed::${key}`, refresh)]); }
                catch (error) { void error; }
            }
            refresh();
            group.add(row);
            return row;
        };

        const prefsGroup = new Adw.PreferencesGroup({
            title: "Current preferences",
            description: "Read-only. Change these in OmniTiler Settings.",
        });
        addValueRow(prefsGroup, "Inner gaps", settings, "gaps-inner", "int");
        addValueRow(prefsGroup, "Outer gaps", settings, "gaps-outer", "int");
        addValueRow(prefsGroup, "Border enabled", settings, "border-enabled", "bool");
        addValueRow(prefsGroup, "Debug logging", settings, "debug-logging", "bool");
        addValueRow(prefsGroup, "Focus follows cursor", settings, "focus-follows-cursor", "bool");
        page.add(prefsGroup);

        const scopeGroup = new Adw.PreferencesGroup({ title: "Workspace scope" });
        const shellMajor = readShellMajor();
        const perDisplayProved = shellMajor !== null && shellMajor >= PER_DISPLAY_MIN_MAJOR;
        let primaryRow = null;
        const refreshPrimaryRow = () => {
            if (primaryRow === null) {
                return;
            }
            const mutterValue = readValue(mutterSettings, "workspaces-only-on-primary", "bool");
            // The management claim needs all three: proved GNOME
            // 50+, the per-display key on, and Mutter primary-only
            // on. Otherwise the row keeps the ordinary Mutter value.
            primaryRow.subtitle = perDisplayProved
                && mutterValue === "On"
                && readValue(settings, "per-display-workspaces", "bool") === "On"
                ? "OmniTiler manages workspaces on each display"
                : mutterValue ?? NO_VALUE;
        };
        primaryRow = addValueRow(scopeGroup, "Workspaces only on primary", mutterSettings, "workspaces-only-on-primary", "bool", refreshPrimaryRow);
        refreshPrimaryRow();
        const perDisplayTitle = "Workspaces per display (GNOME 50+)";
        if (perDisplayProved) {
            addValueRow(scopeGroup, perDisplayTitle, settings, "per-display-workspaces", "bool", refreshPrimaryRow);
        } else {
            const subtitle = shellMajor === null ? NO_VALUE : "Needs GNOME 50";
            scopeGroup.add(new Adw.ActionRow({ title: perDisplayTitle, subtitle }));
        }
        page.add(scopeGroup);

        const installed = resolveSettingsAppInfo() !== null;
        const settingsRow = new Adw.ActionRow({
            title: "OmniTiler Settings",
            subtitle: installed ? SETTINGS_SUBTITLE.launched : SETTINGS_SUBTITLE.unavailable,
        });
        const button = new Gtk.Button({ label: "Open Full OmniTiler Settings", sensitive: installed });
        button.connect("clicked", () => {
            const outcome = launchSettingsApp();
            button.sensitive = outcome !== "unavailable";
            settingsRow.subtitle = SETTINGS_SUBTITLE[outcome];
        });
        try { settingsRow.add_suffix?.(button); } catch (error) { void error; }
        const settingsGroup = new Adw.PreferencesGroup({ title: "Full settings" });
        settingsGroup.add(settingsRow);
        page.add(settingsGroup);
    }

    _loadIcon() {
        try {
            const dirPath = typeof this.dir?.get_path === "function" ? this.dir.get_path() : null;
            if (typeof dirPath !== "string" || dirPath.length === 0) {
                return null;
            }
            const image = Gtk.Image.new_from_file(`${dirPath}/icons/omnitiler.svg`);
            image.set_pixel_size?.(48);
            return image;
        } catch (error) {
            void error;
            return null;
        }
    }
}
