// Pure shared app-menu definition (docs/decisions/settings.md,
// "Shared app menu"): the platform-neutral labels, order and
// enabled/checked rules every host renders. This module owns no
// GNOME surface and no actions; the pager renderer consumes these
// rows verbatim and maps each dynamic workspace row back to its
// captured identity, and the parity test compares this output
// against test-fixtures/app-menu.json case by case. Hosts supply
// the conflict, status, output and workspace labels; only the
// conflict label may name the platform.

export interface AppMenuWorkspaceInput {
    readonly label: string;
    readonly active: boolean;
    readonly selectable: boolean;
}

export interface AppMenuOutputInput {
    readonly label: string;
    readonly workspaces: readonly AppMenuWorkspaceInput[];
}

// Everything the shared menu rules need from the host. A null
// conflict omits its row, a null status falls back to
// "Status unavailable", and null current/default tiling states
// disable (and uncheck) their controls.
export interface AppMenuInput {
    readonly conflictLabel: string | null;
    readonly statusLabel: string | null;
    readonly currentTiled: boolean | null;
    readonly defaultTiled: boolean | null;
    readonly outputs: readonly AppMenuOutputInput[];
    readonly settingsAvailable: boolean;
    readonly quitSupported: boolean;
}

// The host-owned slice of AppMenuInput: everything except the
// output groups, which the pager derives from its rendered rows.
export type AppMenuHostState = Omit<AppMenuInput, "outputs">;

export type AppMenuRowKind =
    | "conflict"
    | "status"
    | "current"
    | "default-tiled"
    | "default-floating"
    | "output"
    | "workspace"
    | "settings"
    | "quit";

export interface AppMenuRow {
    readonly kind: AppMenuRowKind;
    readonly label: string;
    readonly enabled: boolean;
    readonly checked: boolean;
}

const STATUS_UNAVAILABLE_LABEL = "Status unavailable";
const CURRENT_LABEL = "Tile current workspace";
const DEFAULT_TILED_LABEL = "New workspaces: Tiled";
const DEFAULT_FLOATING_LABEL = "New workspaces: Floating";
const SETTINGS_LABEL = "Settings...";
const QUIT_LABEL = "Quit";

// Ordered flattened rows: conflict (only when present, enabled
// exactly when Settings is available), the always-disabled status,
// the current-workspace toggle, the new-workspace default pair,
// per-output heading plus workspace rows, Settings, and Quit only
// where the host supports it. Separators between groups are host
// presentation and never rows.
export function appMenuRows(input: AppMenuInput): AppMenuRow[] {
    const rows: AppMenuRow[] = [];
    if (input.conflictLabel !== null && input.conflictLabel !== undefined) {
        rows.push({
            kind: "conflict",
            label: input.conflictLabel,
            enabled: input.settingsAvailable === true,
            checked: false,
        });
    }
    rows.push({
        kind: "status",
        label: input.statusLabel ?? STATUS_UNAVAILABLE_LABEL,
        enabled: false,
        checked: false,
    });
    rows.push({
        kind: "current",
        label: CURRENT_LABEL,
        enabled: input.currentTiled === true || input.currentTiled === false,
        checked: input.currentTiled === true,
    });
    const defaultKnown = input.defaultTiled === true || input.defaultTiled === false;
    rows.push({
        kind: "default-tiled",
        label: DEFAULT_TILED_LABEL,
        enabled: defaultKnown,
        checked: input.defaultTiled === true,
    });
    rows.push({
        kind: "default-floating",
        label: DEFAULT_FLOATING_LABEL,
        enabled: defaultKnown,
        checked: input.defaultTiled === false,
    });
    for (const output of input.outputs) {
        rows.push({ kind: "output", label: output.label, enabled: false, checked: false });
        for (const workspace of output.workspaces) {
            rows.push({
                kind: "workspace",
                label: workspace.label,
                enabled: workspace.selectable === true,
                checked: workspace.active === true,
            });
        }
    }
    rows.push({
        kind: "settings",
        label: SETTINGS_LABEL,
        enabled: input.settingsAvailable === true,
        checked: false,
    });
    if (input.quitSupported === true) {
        rows.push({ kind: "quit", label: QUIT_LABEL, enabled: true, checked: false });
    }
    return rows;
}
