// Type surface for prefs.js, the plain-ESM preferences entry the
// bundle ships unbuilt. Runtime code is the .js file; this
// declaration only lets the offline tests import its default class.
declare class OmnitilerPreferences {
    fillPreferencesWindow(window: unknown): void;
}

declare const prefsDefault: new () => OmnitilerPreferences;

export default prefsDefault;
