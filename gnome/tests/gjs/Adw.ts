// Offline Adw fake for prefs.js: PreferencesGroup (children) and
// ActionRow (title/subtitle, prefix/suffix widgets) only.

export class PreferencesGroup {
    readonly children: unknown[] = [];
    readonly title: string;
    readonly description: string | null;

    constructor(params: Record<string, unknown> = {}) {
        this.title = typeof params["title"] === "string" ? params["title"] : "";
        this.description = typeof params["description"] === "string" ? params["description"] : null;
    }

    add(child: unknown): void {
        this.children.push(child);
    }
}

export class ActionRow {
    title: string;
    subtitle: string;
    readonly prefixes: unknown[] = [];
    readonly suffixes: unknown[] = [];

    constructor(params: Record<string, unknown> = {}) {
        this.title = typeof params["title"] === "string" ? params["title"] : "";
        this.subtitle = typeof params["subtitle"] === "string" ? params["subtitle"] : "";
    }

    add_prefix(widget: unknown): void {
        this.prefixes.push(widget);
    }

    add_suffix(widget: unknown): void {
        this.suffixes.push(widget);
    }
}

export class PreferencesPage {
    readonly groups: PreferencesGroup[] = [];

    add(group: PreferencesGroup): void {
        if (!(group instanceof PreferencesGroup)) {
            throw new TypeError("preferences page requires an Adw.PreferencesGroup");
        }
        this.groups.push(group);
    }
}

const AdwDefault = { ActionRow, PreferencesGroup, PreferencesPage };

export default AdwDefault;
