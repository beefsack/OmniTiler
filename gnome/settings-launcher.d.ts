// Type surface for settings-launcher.js, the plain-ESM helper the
// pager bundles and prefs.js imports directly. Runtime code is the
// .js file; this declaration only serves the TypeScript pager.
import type { AppInfoLike } from "gi://Gio";

export const SETTINGS_APP_ID: string;

export type SettingsLaunchOutcome = "launched" | "unavailable" | "failed";

export function resolveSettingsAppInfo(): AppInfoLike | null;

export function launchSettingsApp(): SettingsLaunchOutcome;
