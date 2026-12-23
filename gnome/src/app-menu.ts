// Pure shared app-menu definition (docs/decisions/settings.md,
// "Shared app menu"): the platform-neutral labels, order and
// enabled/checked rules every host renders. This module owns no
// GNOME surface and no actions; the pager renderer consumes these
// rows verbatim and maps each dynamic workspace row back to its
// captured identity, and the parity test compares this output
// against test-fixtures/app-menu.json case by case. Hosts supply
// structured facts only (conflict/status text, output
// key/origin/primary, workspace target/occupancy/spare/active/
// selectable); the shared definition alone mints heading and
// workspace label text, so no host shows a native output key or
// parses a label back into a fact. Only the conflict label may
// name the platform.

export type AppMenuWorkspaceTarget = number | "append" | "fullscreen";

export interface AppMenuWorkspaceInput {
    readonly target: AppMenuWorkspaceTarget;
    readonly occupancyUnknown: boolean;
    readonly spare: boolean;
    readonly active: boolean;
    readonly selectable: boolean;
}

export interface AppMenuOutputInput {
    readonly key: string;
    readonly origin: readonly [number, number] | null;
    readonly primary: boolean;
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
    | "default"
    | "output"
    | "workspace"
    | "settings"
    | "quit";

// One Tiled/Floating choice inside the "default" row's submenu.
// Only the default parent carries children: the Tiled then
// Floating choices with exactly one checked when the default is
// known, and none when it is unknown.
export interface AppMenuChild {
    readonly label: string;
    readonly checked: boolean;
}

export interface AppMenuRow {
    readonly kind: AppMenuRowKind;
    readonly label: string;
    readonly enabled: boolean;
    readonly checked: boolean;
    // Hosts render one separator before this row when true (and
    // the row is not first). True for the current row, the first
    // row of each shown output group (its heading, or its first
    // workspace when the heading is omitted), and the settings
    // row.
    readonly separatorBefore: boolean;
    // Workspace rows only: the original input group index and the
    // row's index within that group, before any sorting or
    // empty-group suppression. Null on every other kind.
    readonly workspaceIndex: readonly [number, number] | null;
    // Submenu children: non-empty only on the "default" parent.
    readonly children: readonly AppMenuChild[];
}

const STATUS_UNAVAILABLE_LABEL = "Status unavailable";
const CURRENT_LABEL = "Tile current workspace";
const DEFAULT_LABEL = "New workspaces";
const DEFAULT_TILED_LABEL = "Tiled";
const DEFAULT_FLOATING_LABEL = "Floating";
const SETTINGS_LABEL = "Settings...";
const QUIT_LABEL = "Quit";

// Minted workspace text. Numbered rows use the true ordinal;
// unknown occupancy takes precedence over the spare suffix. The
// append action carries no number, and a fullscreen slot is plain.
function workspaceLabel(workspace: AppMenuWorkspaceInput): string {
    if (typeof workspace.target === "number") {
        const base = `Workspace ${workspace.target}`;
        if (workspace.occupancyUnknown === true) {
            return `${base} (occupancy unknown)`;
        }
        if (workspace.spare === true) {
            return `${base} (spare)`;
        }
        return base;
    }
    if (workspace.target === "append") {
        return workspace.occupancyUnknown === true
            ? "New workspace (occupancy unknown)"
            : "New workspace";
    }
    return "Fullscreen";
}

// Checked, enabled and label stay independent: an unknown numbered
// row keeps its selectable verdict, but an uncertain append action
// is always disabled.
function workspaceEnabled(workspace: AppMenuWorkspaceInput): boolean {
    if (workspace.target === "append" && workspace.occupancyUnknown === true) {
        return false;
    }
    return workspace.selectable === true;
}

// Ordered rows: conflict (only when present, enabled
// exactly when Settings is available), the always-disabled status,
// the current-workspace toggle, the single new-workspace default
// submenu parent, the shown output groups, Settings, and Quit only where the host
// supports it. Shown groups are the nonempty ones, ordered by
// known origin (x, then y, then primary first, then stable key)
// with unknown positions last by key alone; with two or more shown
// groups each gets a `Display N` heading in that order, and with
// one the heading is omitted while its rows and the separator
// before them stay. Workspace rows keep their original input
// indices in `workspaceIndex` whatever the sorted order, so label
// text is never identity. Separators themselves are host
// presentation flagged by `separatorBefore`, never rows.
export function appMenuRows(input: AppMenuInput): AppMenuRow[] {
    const rows: AppMenuRow[] = [];
    if (input.conflictLabel !== null && input.conflictLabel !== undefined) {
        rows.push({
            kind: "conflict",
            label: input.conflictLabel,
            enabled: input.settingsAvailable === true,
            checked: false,
            separatorBefore: false,
            workspaceIndex: null,
            children: [],
        });
    }
    rows.push({
        kind: "status",
        label: input.statusLabel ?? STATUS_UNAVAILABLE_LABEL,
        enabled: false,
        checked: false,
        separatorBefore: false,
        workspaceIndex: null,
        children: [],
    });
    rows.push({
        kind: "current",
        label: CURRENT_LABEL,
        enabled: input.currentTiled === true || input.currentTiled === false,
        checked: input.currentTiled === true,
        separatorBefore: true,
        workspaceIndex: null,
        children: [],
    });
    const defaultKnown = input.defaultTiled === true || input.defaultTiled === false;
    rows.push({
        kind: "default",
        label: defaultKnown
            ? `New workspaces: ${input.defaultTiled === true ? DEFAULT_TILED_LABEL : DEFAULT_FLOATING_LABEL}`
            : DEFAULT_LABEL,
        enabled: defaultKnown,
        checked: false,
        separatorBefore: false,
        workspaceIndex: null,
        children: defaultKnown
            ? [
                  { label: DEFAULT_TILED_LABEL, checked: input.defaultTiled === true },
                  { label: DEFAULT_FLOATING_LABEL, checked: input.defaultTiled === false },
              ]
            : [],
    });
    const shown = input.outputs
        .map((output, index) => ({ output, index }))
        .filter(({ output }) => output.workspaces.length > 0);
    shown.sort((a, b) => {
        const aOrigin = a.output.origin;
        const bOrigin = b.output.origin;
        if (aOrigin !== null && bOrigin !== null) {
            if (aOrigin[0] !== bOrigin[0]) {
                return aOrigin[0] - bOrigin[0];
            }
            if (aOrigin[1] !== bOrigin[1]) {
                return aOrigin[1] - bOrigin[1];
            }
            if (a.output.primary !== b.output.primary) {
                return a.output.primary ? -1 : 1;
            }
            return a.output.key < b.output.key ? -1 : a.output.key > b.output.key ? 1 : 0;
        }
        if (aOrigin !== null) {
            return -1;
        }
        if (bOrigin !== null) {
            return 1;
        }
        return a.output.key < b.output.key ? -1 : a.output.key > b.output.key ? 1 : 0;
    });
    shown.forEach(({ output, index }, displayIndex) => {
        if (shown.length >= 2) {
            rows.push({
                kind: "output",
                label: `Display ${displayIndex + 1}`,
                enabled: false,
                checked: false,
                separatorBefore: true,
                workspaceIndex: null,
                children: [],
            });
        }
        output.workspaces.forEach((workspace, rowIndex) => {
            rows.push({
                kind: "workspace",
                label: workspaceLabel(workspace),
                enabled: workspaceEnabled(workspace),
                checked: workspace.active === true,
                separatorBefore: shown.length < 2 && rowIndex === 0,
                workspaceIndex: [index, rowIndex],
                children: [],
            });
        });
    });
    rows.push({
        kind: "settings",
        label: SETTINGS_LABEL,
        enabled: input.settingsAvailable === true,
        checked: false,
        separatorBefore: true,
        workspaceIndex: null,
        children: [],
    });
    if (input.quitSupported === true) {
        rows.push({
            kind: "quit",
            label: QUIT_LABEL,
            enabled: true,
            checked: false,
            separatorBefore: false,
            workspaceIndex: null,
            children: [],
        });
    }
    return rows;
}
