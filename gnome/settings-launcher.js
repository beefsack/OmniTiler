// Shared launcher for the full OmniTiler Settings app, used by the
// Shell pager (bundled into extension.js) and by prefs.js (shipped
// as plain ESM next to this file). Only Gio and GioUnix are touched,
// so neither process pulls the other's surface in: the pager never
// loads GTK/Adwaita and prefs never loads Shell modules.

import Gio from "gi://Gio";
import GioUnix from "gi://GioUnix";

// The one desktop identity of the settings app. Absent entry means
// the app is not installed; callers keep their entry insensitive.
export const SETTINGS_APP_ID = "com.omnitiler.Settings.desktop";

export function resolveSettingsAppInfo() {
    // GioUnix first: Gio.DesktopAppInfo is deprecated in favour of
    // the unix-specific namespace. Gio remains the fallback where
    // the unix lookup resolves nothing.
    try {
        if (typeof GioUnix?.DesktopAppInfo?.new === "function") {
            const info = GioUnix.DesktopAppInfo.new(SETTINGS_APP_ID);
            if (info !== null && info !== undefined) {
                return info;
            }
        }
    } catch (error) {
        void error;
    }
    try {
        if (typeof Gio?.DesktopAppInfo?.new !== "function") {
            return null;
        }
        return Gio.DesktopAppInfo.new(SETTINGS_APP_ID) ?? null;
    } catch (error) {
        void error;
        return null;
    }
}

// "launched" only on a true launch reply; a false reply, a throw, or
// a missing entry never propagate: callers stay usable and say so.
export function launchSettingsApp() {
    const info = resolveSettingsAppInfo();
    if (info === null) {
        return "unavailable";
    }
    try {
        let context = null;
        try {
            context = new Gio.AppLaunchContext();
        } catch (error) {
            void error;
        }
        return info.launch([], context) === true ? "launched" : "failed";
    } catch (error) {
        void error;
        return "failed";
    }
}
