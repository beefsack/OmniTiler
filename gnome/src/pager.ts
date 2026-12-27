// Non-overlay PanelMenu.Button top-bar pager (M3): the shared
// app menu (app-menu.ts) rendered as a GNOME popup: conflict and
// status rows, current-workspace and new-workspace-default
// toggles, the core presentation `pager` rows grouped by output,
// and the Settings entry (Quit stays absent on GNOME). This
// module owns no workspace policy: rows and active state come
// from the supplied WorldPresentationPagerOutput[] and issuing
// revision, all grouping/active state is core-authored, and no
// occupancy is derived here. Label text, group order and
// separators are minted by the shared app-menu definition from
// structured facts (ordinal, trailing spare, cached monitor
// geometry and the proved primary output when the host wires
// them, so an output group carries the primary tie-break only
// on proof). The wire workspace label is never parsed or shown.
// Workspace rows activate only when the host proves
// the rendered identity bound (accepted-reply bindings) and an
// activator is wired: the item captures the revision actually
// rendered plus the row's exact output/logical identity at rebuild
// time, and activation submits that capture unchanged through the
// bounded inline FIFO as a `select-workspace` command carrying its
// `rendererInput` proof. Nothing dispatches at rebuild time, and a
// later revision is never consulted to retarget a rendered row.
// The Settings entry is unrelated to world selection and stays active.
// Miniatures are not painted: core-suppressed frames (suspended
// outputs publish `windows: []`) must never be invented here, and
// this unit does not consume frame evidence either. No overlay
// actors or timers are installed. Closed-menu replies only
// retain the latest input; the retained rows render on open.

import Gio, { type AppInfoLike } from "gi://Gio";
import { launchSettingsApp, resolveSettingsAppInfo } from "../settings-launcher.js";
import St from "gi://St";
import * as Main from "resource:///org/gnome/shell/ui/main.js";
import * as PanelMenu from "resource:///org/gnome/shell/ui/panelMenu.js";
import * as PopupMenu from "resource:///org/gnome/shell/ui/popupMenu.js";
import type { PopupMenuItemLike, PopupMenuLike } from "resource:///org/gnome/shell/ui/popupMenu.js";
import { pagerHighlightStyle } from "./appearance";
import {
    isCanonicalU64,
    isOpaqueId,
    type WorldCommand,
    type WorldPresentation,
    type WorldPresentationPagerOutput,
} from "../../ts/world-client/src/index";
import { silentLogger, type OmnitilerLogger } from "./log";
import { appMenuRows, type AppMenuHostState, type AppMenuInput } from "./app-menu";
import { type PagerOutputGeometry } from "./pager-layout";

const PANEL_ROLE = "omnitiler-pager";

// Synchronous readiness probe for capability declaration: true only
// when every surface this module touches exists. Callers read this
// before constructing the world client so `nonOverlayPager`
// reflects the real shell, then attach() to mount the button.
export function gnomeTopBarPagerReady(): boolean {
    try {
        if (typeof PanelMenu.Button !== "function" || typeof PopupMenu.PopupMenuItem !== "function") {
            return false;
        }
        if (typeof PopupMenu.PopupSeparatorMenuItem !== "function") {
            return false;
        }
        if (typeof PopupMenu.PopupSubMenuMenuItem !== "function") {
            return false;
        }
        if (typeof St.Icon !== "function" || typeof St.BoxLayout !== "function" || typeof St.Label !== "function") {
            return false;
        }
        if (typeof Main.panel?.addToStatusArea !== "function") {
            return false;
        }
        // DesktopAppInfo gates only the Settings entry, never the
        // pager itself: an uninstalled settings app must not
        // disable the workspace rows or the capability verdict.
        return true;
    } catch (error) {
        void error;
        return false;
    }
}

// The exact activation entry a pager row can produce: the
// select-workspace command carrying its workspace-target proof.
// Hosts consume this typed shape directly; no op/target
// combination beyond it is representable.
export type PagerWorkspaceSelectionEntry = Extract<WorldCommand, { op: "select-workspace" }> & {
    readonly rendererInput: {
        readonly rev: string;
        readonly target: { readonly kind: "workspace"; readonly out: string; readonly ws: string };
    };
};

export interface GnomeTopBarPagerOptions {
    readonly logger?: OmnitilerLogger;
    // Host proof, consulted at render time only: true when the
    // rendered (out, logical workspace id) row is bound by the last
    // accepted reply (live, unambiguous, bound). Absent proof
    // renders every row inert. The callback never chooses the
    // target; the row identity captured at render does.
    readonly workspaceBound?: (out: string, wsId: string) => boolean;
    // Host sink for a captured row activation (the extension's
    // bounded inline FIFO). Returning false refuses the press
    // fail-closed; the pager never queues locally.
    readonly onWorkspaceActivate?: (entry: PagerWorkspaceSelectionEntry) => boolean;
    // Host generation (settings/broker generation counter),
    // captured per row at render and rechecked on activation: a
    // generation change retires every stamp drawn before it, even
    // if the new generation rebinds the same logical identity.
    // Absent provider means no host generation fence.
    readonly generation?: () => number;
    // Cached full monitor geometries by output (the same held
    // state.outputs rows the strip reads; no capture is added).
    // Supplying them lets the shared definition order groups by
    // left-to-right origin; absent or unusable, a group's
    // position is unknown and it sorts by key after known ones.
    readonly outputGeometries?: () => ReadonlyMap<string, PagerOutputGeometry>;
    // Proved primary output id (shell-host `primaryOutput()`:
    // primaryOutputId over the raw primary monitor index, the
    // same join the strip reads). Absent or unusable, no group
    // claims primary.
    readonly primaryOutput?: () => string | undefined;
    // Bundled symbolic icon file (extension dir/icons). When the
    // host supplies it, the panel button paints it via a file icon;
    // absent or unusable, the themed symbolic fallback paints.
    readonly iconPath?: string;
    // Host facts behind the shared menu's non-workspace rows,
    // consulted at every render and refresh: conflict and status
    // labels, current/default tiling states, Settings
    // availability and Quit support. Absent provider renders
    // those rows unknown except Settings availability, which the
    // pager probes itself as before.
    readonly menuState?: () => AppMenuHostState;
    // Host sink for the "Tile current workspace" press. The host
    // re-resolves the press-time target itself (the extension
    // uses the shortcut toggle path); returning false refuses.
    readonly onToggleCurrentWorkspace?: () => boolean;
    // Host sink for a new-workspace default radio press: true
    // when the tiled/floating write landed.
    readonly onSetDefaultTiled?: (tiled: boolean) => boolean;
}

export class GnomeTopBarPager {
    private readonly logger: OmnitilerLogger;
    private readonly workspaceBound: GnomeTopBarPagerOptions["workspaceBound"];
    private readonly onWorkspaceActivate: GnomeTopBarPagerOptions["onWorkspaceActivate"];
    private readonly generation: GnomeTopBarPagerOptions["generation"];
    private readonly outputGeometries: GnomeTopBarPagerOptions["outputGeometries"];
    private readonly primaryOutput: GnomeTopBarPagerOptions["primaryOutput"];
    private readonly iconPath: string | undefined;
    private readonly menuState: GnomeTopBarPagerOptions["menuState"];
    private readonly onToggleCurrentWorkspace: GnomeTopBarPagerOptions["onToggleCurrentWorkspace"];
    private readonly onSetDefaultTiled: GnomeTopBarPagerOptions["onSetDefaultTiled"];
    // Last successfully rendered rows plus the revision they were
    // drawn with, retained so refreshMenu can re-render the same
    // projection against fresh host menu state. The retained
    // revision is the rendered one: a bumped-revision update that
    // skipped its rebuild never replaces it.
    private lastRows: readonly WorldPresentationPagerOutput[] | null = null;
    private lastRev = "";
    // Latest accepted reply, retained undigested while closed
    // and rendered on open; distinct from lastRows/lastRev above,
    // which stay the revision actually drawn (a fingerprint
    // match preserves the drawn stamp). Null after clear/dispose
    // or before any reply, so open renders the skeleton input
    // and stale work cannot re-arm.
    private latestRows: readonly WorldPresentationPagerOutput[] | null = null;
    private latestRev = "";
    private openStateConnection: number | null = null;
    private button: PanelMenu.PanelButtonLike | null = null;
    private fingerprint: string | null = null;
    // Retired-menu fence: bumped on every rebuild, clear and
    // dispose, so a callback captured by a superseded menu can
    // never dispatch against the generation that replaced it.
    private menuGeneration = 0;
    private attached = false;
    private disposed = false;
    private highlightColor: string | null = null;
    // Label widgets of the currently rendered current rows, kept
    // so a stored highlight change repaints them in place (same
    // menu, same click generation) instead of waiting for the
    // next reply-driven update. Reset on every rebuild/clear.
    private currentRowLabels: Array<{ set_style?: (style: string | null) => void }> = [];

    constructor(options: GnomeTopBarPagerOptions = {}) {
        this.logger = options.logger ?? silentLogger;
        this.workspaceBound = options.workspaceBound;
        this.onWorkspaceActivate = options.onWorkspaceActivate;
        this.generation = options.generation;
        this.outputGeometries = options.outputGeometries;
        this.primaryOutput = options.primaryOutput;
        this.iconPath = options.iconPath;
        this.menuState = options.menuState;
        this.onToggleCurrentWorkspace = options.onToggleCurrentWorkspace;
        this.onSetDefaultTiled = options.onSetDefaultTiled;
    }

    get ready(): boolean {
        return this.attached && !this.disposed && this.button !== null && gnomeTopBarPagerReady();
    }

    attach(): boolean {
        if (this.disposed) {
            return false;
        }
        if (this.attached) {
            return this.ready;
        }
        if (!gnomeTopBarPagerReady()) {
            this.logger.warn("event=pager-unavailable-panel-missing");
            return false;
        }
        let button: PanelMenu.PanelButtonLike | null = null;
        try {
            button = new PanelMenu.Button(0.5, "OmniTiler");
            const box = new St.BoxLayout({ style_class: "panel-status-menu-box" });
            const iconParams: Record<string, unknown> = { style_class: "system-status-icon" };
            let symbolicIcon = false;
            if (this.iconPath !== undefined) {
                try {
                    iconParams["gicon"] = new Gio.FileIcon({ file: Gio.File.new_for_path(this.iconPath) });
                    symbolicIcon = true;
                } catch (error) {
                    void error;
                }
            }
            if (!symbolicIcon) {
                iconParams["icon_name"] = "view-grid-symbolic";
            }
            const icon = new St.Icon(iconParams);
            box.add_child(icon);
            button.add_child(box);
            const menu = button.menu;
            if (menu === null
                || typeof menu.addMenuItem !== "function"
                || typeof menu.removeAll !== "function"
                || typeof menu.connect !== "function"
                || typeof menu.isOpen !== "boolean") {
                throw new Error("panel menu missing");
            }
            Main.panel.addToStatusArea(PANEL_ROLE, button);
            this.button = button;
            this.attached = true;
            this.openStateConnection = menu.connect("open-state-changed", (_menu, open) => {
                if (open === true) {
                    this.renderLatestOnOpen();
                }
            });
            // Drawn while closed: PopupMenu.open() refuses an
            // empty menu, so this skeleton is what lets open()
            // reach the handler above.
            this.render([], "");
            return true;
        } catch (error) {
            void error;
            this.logger.warn("event=pager-attach-failed");
            if (button !== null) {
                this.disconnectOpenState(button.menu);
                this.removeFromParent(button);
                try {
                    button.destroy();
                } catch (cleanupError) {
                    void cleanupError;
                }
            }
            this.button = null;
            this.attached = false;
            return false;
        }
    }

    // Host-local stored-colour push (border theme switch never
    // reaches here): remember the resolved highlight and repaint
    // the already-rendered current rows in place - same menu,
    // same items, same activation generation. The pager is text
    // rows only (no miniatures are painted), so the current-row
    // highlight is the whole repaint surface. Runs only on
    // stored-change signals, never per frame; when nothing is
    // rendered yet the colour simply rides the next rebuild. The
    // fingerprint carries no highlight segment: the in-place
    // repaint already matches what a rebuild would paint, and a
    // later update with otherwise identical rows skips - a
    // rebuild would reapply this same colour anyway.
    setHighlightStyle(color: string): void {
        if (this.disposed || this.highlightColor === color) {
            return;
        }
        this.highlightColor = color;
        const style = `font-weight: bold; ${pagerHighlightStyle(color)}`;
        for (const label of this.currentRowLabels) {
            try {
                if (typeof label.set_style === "function") {
                    label.set_style(style);
                }
            } catch (error) {
                void error;
            }
        }
    }

    // Queue/input authority: every accepted update becomes the
    // latest retained input. Closed menus stop there (no host
    // reads, derivation or fingerprint); open menus render now.
    update(rows: readonly WorldPresentationPagerOutput[], rev: string): void {
        if (this.disposed || !this.attached || this.button === null) {
            return;
        }
        this.latestRows = rows;
        this.latestRev = rev;
        if (this.button.menu?.isOpen !== true) {
            return;
        }
        this.render(rows, rev);
    }

    // Runs inside PopupMenu.open(): Shell sets isOpen before
    // emitting, and the emit is synchronous within open() (the
    // show/emit order varies across 48-51), so this render lands
    // before open() returns and before first paint.
    private renderLatestOnOpen(): void {
        if (this.disposed || !this.attached || this.button === null) {
            return;
        }
        this.render(this.latestRows ?? [], this.latestRows === null ? "" : this.latestRev);
    }

    private disconnectOpenState(menu: PopupMenuLike | null): void {
        const connection = this.openStateConnection;
        this.openStateConnection = null;
        if (connection === null || menu === null) {
            return;
        }
        try {
            menu.disconnect(connection);
        } catch (error) {
            void error;
        }
    }

    // Passive rendering: redraw only when what actually paints or
    // acts changes. The fingerprint covers the host generation
    // and the visible shared rows (kind/label/enabled/checked/
    // separatorBefore), with each workspace row represented by
    // its exact original (output, workspace id) identity - never
    // the raw input geometry/indices or the issuing revision, so
    // a geometry shift that leaves the rendered order, paint and
    // routes untouched keeps the drawn rows and their stamps,
    // while an identity, binding or host-state change rebuilds
    // even under the same label. A workspace row
    // is actionable (reactive, focusable, activation-wired) only
    // when the rendered revision is a canonical counter, both ids
    // are opaque, the host proves the identity bound, the host
    // generation is readable, and an activator sink exists;
    // anything else renders inert, and that verdict is the row's
    // selectable input to the shared definition (row.enabled).
    // The host generation is part of the fingerprint, so a
    // generation change rebuilds rows with fresh stamps. No
    // activation dispatches here: handlers fire only on a press.
    private render(rows: readonly WorldPresentationPagerOutput[], rev: string): void {
        const revValid = isCanonicalU64(rev);
        const renderGeneration = this.readGeneration();
        const hostState = this.readMenuState();
        const geometries = this.readGeometries();
        const primary = this.readPrimary();
        const outputsInput: AppMenuInput["outputs"][number][] = [];
        for (const output of rows) {
            const workspacesInput: Array<AppMenuInput["outputs"][number]["workspaces"][number]> = [];
            for (const ws of output.workspaces) {
                const actionable = revValid
                    && this.onWorkspaceActivate !== undefined
                    && (this.generation === undefined || renderGeneration >= 0)
                    && isOpaqueId(output.out)
                    && isOpaqueId(ws.id)
                    // A static secondary's single row stays
                    // actionable: clicking it makes that display
                    // active in core, with no view write.
                    && this.workspaceIsBound(output.out, ws.id);
                // The wire carries occupied as a known boolean (no
                // unknown state at this source), so occupancy is
                // never claimed unknown here; label text mints
                // from ordinal + trailing, never from ws.label.
                workspacesInput.push({
                    target: ws.ordinal,
                    occupancyUnknown: false,
                    spare: ws.trailing === true,
                    active: ws.current === true,
                    selectable: actionable,
                });
            }
            const geometry = geometries.get(output.out);
            outputsInput.push({
                key: output.out,
                origin: geometry !== undefined && Number.isSafeInteger(geometry.x) && Number.isSafeInteger(geometry.y)
                    ? [geometry.x, geometry.y]
                    : null,
                // Ordering tie-break only, on the proved join:
                // a group is primary exactly when its output is
                // the proved primary.
                primary: primary !== undefined && output.out === primary,
                workspaces: workspacesInput,
            });
        }
        const appInput: AppMenuInput = { ...hostState, outputs: outputsInput };
        const appRows = appMenuRows(appInput);
        // Fingerprint the visible rows only, representing each
        // workspace row by its exact original (output.out, ws.id)
        // identity resolved from `rows` via workspaceIndex - not
        // the raw geometry/indices in the input, so a shifted
        // geometry that changes neither order nor paint skips.
        const visible = appRows.map((row) => {
            let identity: readonly [string, string] | null = null;
            if (row.kind === "workspace" && row.workspaceIndex !== null) {
                const group = rows[row.workspaceIndex[0]];
                const ws = group?.workspaces[row.workspaceIndex[1]];
                if (group !== undefined && ws !== undefined) {
                    identity = [group.out, ws.id];
                }
            }
            return {
                kind: row.kind,
                label: row.label,
                enabled: row.enabled,
                checked: row.checked,
                children: row.children.map((child) => ({
                    label: child.label,
                    checked: child.checked,
                })),
                separatorBefore: row.separatorBefore,
                identity,
            };
        });
        const next = [
            `gen=${renderGeneration}`,
            JSON.stringify(visible),
        ].join("\n");
        if (next === this.fingerprint) {
            return;
        }
        const menu = this.button?.menu ?? null;
        if (menu === null) {
            return;
        }
        try {
            // Invalidate every armed callback and drop the
            // obsolete fingerprint BEFORE touching the menu, so
            // no old or partially replaced handler can dispatch
            // during or after a failed rebuild. New callbacks arm
            // only after the replacement menu is fully built.
            this.menuGeneration += 1;
            this.fingerprint = null;
            this.currentRowLabels = [];
            menu.removeAll();
            const pending: Array<{ readonly item: PopupMenuItemLike; readonly out: string; readonly wsId: string }> = [];
            const pendingActions: Array<{ readonly item: PopupMenuItemLike; readonly fire: () => void }> = [];
            // Separators come from the shared rows'
            // separatorBefore flags: before the current row, the
            // first row of each shown output group (heading, or
            // first workspace when the single heading is omitted),
            // and the settings row. No separator leads the menu.
            let renderedAny = false;
            for (const row of appRows) {
                if (row.separatorBefore && renderedAny) {
                    menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
                }
                // The new-workspaces default renders as one submenu
                // parent naming the current value, opening Tiled /
                // Floating choices with the current one dotted. The
                // unknown childless parent stays a plain inert item.
                // Children arm through pendingActions under the same
                // menu fence as every other action.
                if (row.kind === "default") {
                    const wired = row.enabled && row.children.length > 0 && this.onSetDefaultTiled !== undefined;
                    if (row.children.length > 0) {
                        const submenu = new PopupMenu.PopupSubMenuMenuItem(row.label, {
                            reactive: wired,
                            can_focus: wired,
                        });
                        // The shared definition mints exactly
                        // [Tiled, Floating], so position is the choice.
                        for (const [childIndex, child] of row.children.entries()) {
                            const tiled = childIndex === 0;
                            const childItem = new PopupMenu.PopupMenuItem(child.label, {
                                reactive: wired,
                                can_focus: wired,
                            });
                            if (child.checked) {
                                try {
                                    childItem.setOrnament(PopupMenu.Ornament.DOT);
                                } catch (error) {
                                    void error;
                                }
                            }
                            if (wired) {
                                pendingActions.push({
                                    item: childItem,
                                    fire: (): void => {
                                        let accepted = false;
                                        try {
                                            accepted = this.onSetDefaultTiled?.(tiled) === true;
                                        } catch (error) {
                                            void error;
                                        }
                                        if (!accepted) {
                                            this.logger.warn("event=pager-default-tiled-refused");
                                        }
                                    },
                                });
                            }
                            submenu.menu.addMenuItem(childItem);
                        }
                        menu.addMenuItem(submenu);
                    } else {
                        menu.addMenuItem(new PopupMenu.PopupMenuItem(row.label, {
                            reactive: false,
                            can_focus: false,
                        }));
                    }
                    renderedAny = true;
                    continue;
                }
                // One construction path for every actionable row
                // kind: reactivity comes from the shared row's
                // enabled verdict plus this host's sink wiring
                // (output/status carry no sink, so they stay
                // inert), ornament is DOT for the default radios
                // and CHECK elsewhere, and the press callback is
                // armed after the rebuild under the menu fence.
                const routeGroup = row.kind === "workspace" && row.workspaceIndex !== null
                    ? rows[row.workspaceIndex[0]]
                    : undefined;
                const routeWs = routeGroup !== undefined && row.workspaceIndex !== null
                    ? routeGroup.workspaces[row.workspaceIndex[1]]
                    : undefined;
                const identity = routeGroup !== undefined && routeWs !== undefined
                    ? { out: routeGroup.out, wsId: routeWs.id }
                    : undefined;
                let fire: (() => void) | undefined;
                if (row.kind === "conflict" || row.kind === "settings") {
                    fire = (): void => {
                        this.launchSettings();
                    };
                } else if (row.kind === "current" && this.onToggleCurrentWorkspace !== undefined) {
                    fire = (): void => {
                        let accepted = false;
                        try {
                            accepted = this.onToggleCurrentWorkspace?.() === true;
                        } catch (error) {
                            void error;
                        }
                        if (!accepted) {
                            this.logger.warn("event=pager-toggle-refused");
                        }
                    };
                }
                // Quit has no host sink on GNOME (generic hosts
                // keep their own); the shared row still renders.
                // Workspace rows arm through `pending` below so
                // the armed generation exists when they connect.
                const actionable = row.kind === "workspace" && row.enabled && identity !== undefined;
                const wired = actionable || (row.enabled && fire !== undefined);
                const item = new PopupMenu.PopupMenuItem(row.label, {
                    reactive: wired,
                    can_focus: wired,
                });
                const ornament = row.checked ? PopupMenu.Ornament.CHECK : PopupMenu.Ornament.NONE;
                if (ornament !== PopupMenu.Ornament.NONE) {
                    try {
                        item.setOrnament(ornament);
                    } catch (error) {
                        void error;
                    }
                }
                if (row.kind === "workspace" && row.checked) {
                    try {
                        const styled = item.label ?? item.label_actor;
                        const highlight = this.highlightColor !== null
                            ? pagerHighlightStyle(this.highlightColor)
                            : null;
                        if (styled !== null && styled !== undefined && typeof styled.set_style === "function") {
                            styled.set_style(highlight !== null ? `font-weight: bold; ${highlight}` : "font-weight: bold;");
                            this.currentRowLabels.push(styled);
                        }
                    } catch (error) {
                        void error;
                    }
                }
                if (actionable && identity !== undefined) {
                    pending.push({ item, out: identity.out, wsId: identity.wsId });
                } else if (row.enabled && fire !== undefined) {
                    pendingActions.push({ item, fire });
                }
                menu.addMenuItem(item);
                renderedAny = true;
            }
            // Rebuild succeeded: arm the new callbacks under a
            // fresh generation. A failure while arming retires
            // even the just-armed handlers (and the fingerprint
            // stays cleared, so the next update retries whole).
            const armedGeneration = ++this.menuGeneration;
            try {
                for (const row of pending) {
                    const { item, out, wsId } = row;
                    item.connect("activate", (): void => {
                        this.activateWorkspace(armedGeneration, renderGeneration, rev, out, wsId);
                    });
                }
                for (const action of pendingActions) {
                    const { item, fire } = action;
                    item.connect("activate", (): void => {
                        if (!this.disposed && armedGeneration === this.menuGeneration) {
                            fire();
                        }
                    });
                }
            } catch (armError) {
                this.menuGeneration += 1;
                throw armError;
            }
            this.fingerprint = next;
            this.lastRows = rows;
            this.lastRev = rev;
        } catch (error) {
            void error;
            this.logger.warn("event=pager-update-failed");
        }
    }

    private workspaceIsBound(out: string, wsId: string): boolean {
        if (this.workspaceBound === undefined) {
            return false;
        }
        try {
            return this.workspaceBound(out, wsId) === true;
        } catch (error) {
            void error;
            return false;
        }
    }


    private readPrimary(): string | undefined {
        if (this.primaryOutput === undefined) {
            return undefined;
        }
        try {
            const primary = this.primaryOutput();
            return typeof primary === "string" && primary.length > 0 ? primary : undefined;
        } catch (error) {
            void error;
            return undefined;
        }
    }

    private readGeometries(): ReadonlyMap<string, PagerOutputGeometry> {
        if (this.outputGeometries === undefined) {
            return new Map();
        }
        try {
            const geometries = this.outputGeometries();
            return geometries instanceof Map ? geometries : new Map();
        } catch (error) {
            void error;
            return new Map();
        }
    }

    private readGeneration(): number {
        if (this.generation === undefined) {
            return 0;
        }
        try {
            const value = this.generation();
            return typeof value === "number" && Number.isSafeInteger(value) ? value : -1;
        } catch (error) {
            void error;
            return -1;
        }
    }

    // Dispatch the stamp captured when this row was rendered. The
    // menu-generation fence rejects callbacks from retired menus,
    // the host-generation fence rejects stamps drawn before a
    // generation change (even when the same logical identity is
    // rebound), and the captured rev/identity are submitted
    // verbatim: no later revision, ordinal or re-resolution
    // retargets the press.
    private activateWorkspace(
        menuGeneration: number,
        renderGeneration: number,
        rev: string,
        out: string,
        wsId: string,
    ): void {
        if (this.disposed
            || menuGeneration !== this.menuGeneration
            || this.readGeneration() !== renderGeneration
            || this.onWorkspaceActivate === undefined) {
            return;
        }
        const entry: PagerWorkspaceSelectionEntry = {
            op: "select-workspace",
            out,
            ws: wsId,
            rendererInput: {
                rev,
                target: { kind: "workspace", out, ws: wsId },
            },
        };
        let accepted = false;
        try {
            accepted = this.onWorkspaceActivate(entry) === true;
        } catch (error) {
            void error;
        }
        if (!accepted) {
            this.logger.warn(`event=pager-activation-refused out=${out} ws=${wsId}`);
        }
    }

    updatePresentation(presentation: WorldPresentation): void {
        this.update(presentation.pager, presentation.rev);
    }

    // Re-render the retained projection against fresh host menu
    // state (status, conflict, tiling facts) with the revision
    // the rows were drawn with. The fingerprint decides: nothing
    // visible changed means no rebuild and no retired stamps.
    // While closed this does no derivation: the next open renders
    // the latest retained input against host state read then,
    // which already includes whatever this refresh would paint.
    // It renders the drawn projection directly (never through
    // update()), so a newer retained reply is not overwritten.
    refreshMenu(): void {
        if (this.disposed || !this.attached || this.button === null || this.lastRows === null) {
            return;
        }
        if (this.button.menu?.isOpen !== true) {
            return;
        }
        this.render(this.lastRows, this.lastRev);
    }

    // Host menu facts for one render: the provider's answer when
    // wired, coerced fail-closed field by field; otherwise the
    // unknown state with Settings availability probed here (the
    // historical pager behaviour for hosts that wire no menu).
    private readMenuState(): AppMenuHostState {
        if (this.menuState === undefined) {
            return {
                conflictLabel: null,
                statusLabel: null,
                currentTiled: null,
                defaultTiled: null,
                settingsAvailable: this.resolveSettingsInfo() !== null,
                quitSupported: false,
            };
        }
        try {
            const state = this.menuState();
            return {
                conflictLabel: typeof state.conflictLabel === "string" ? state.conflictLabel : null,
                statusLabel: typeof state.statusLabel === "string" ? state.statusLabel : null,
                currentTiled: state.currentTiled === true ? true : state.currentTiled === false ? false : null,
                defaultTiled: state.defaultTiled === true ? true : state.defaultTiled === false ? false : null,
                settingsAvailable: state.settingsAvailable === true,
                quitSupported: state.quitSupported === true,
            };
        } catch (error) {
            void error;
            return {
                conflictLabel: null,
                statusLabel: null,
                currentTiled: null,
                defaultTiled: null,
                settingsAvailable: false,
                quitSupported: false,
            };
        }
    }

    private removeFromParent(button: PanelMenu.PanelButtonLike): void {
        try {
            if (typeof button.get_parent !== "function") {
                return;
            }
            const parent = button.get_parent();
            if (parent !== null && parent !== undefined && typeof parent.remove_child === "function") {
                parent.remove_child(button);
            }
        } catch (error) {
            void error;
        }
    }

    // Generation loss drops the workspace projection and any
    // retained closed-menu reply, so neither can re-arm stale
    // work: a later open renders the skeleton input (or a reply
    // accepted after this clear), never a pre-clear one. Every
    // pre-clear stamp is retired by the generation bump before
    // any rebuild. While open the fallback skeleton renders
    // immediately from current host state; while closed no
    // derivation runs and the next open performs it.
    clear(): void {
        if (this.disposed || this.button === null) {
            return;
        }
        this.menuGeneration += 1;
        this.currentRowLabels = [];
        this.lastRows = null;
        this.lastRev = "";
        this.latestRows = null;
        this.latestRev = "";
        this.fingerprint = null;
        if (this.button.menu?.isOpen === true) {
            this.render([], "");
        }
    }

    dispose(): void {
        if (this.disposed) {
            return;
        }
        this.menuGeneration += 1;
        this.currentRowLabels = [];
        this.lastRows = null;
        this.lastRev = "";
        this.latestRows = null;
        this.latestRev = "";
        this.disposed = true;
        this.attached = false;
        const button = this.button;
        this.button = null;
        this.fingerprint = null;
        if (button !== null) {
            this.disconnectOpenState(button.menu);
            this.removeFromParent(button);
            try {
                button.destroy();
            } catch (error) {
                void error;
            }
        }
    }

    private resolveSettingsInfo(): AppInfoLike | null {
        // Shared with prefs.js (settings-launcher.js): GioUnix
        // first, Gio fallback, missing entry resolves null.
        return resolveSettingsAppInfo();
    }

    private launchSettings(): void {
        const outcome = launchSettingsApp();
        if (outcome === "unavailable") {
            this.logger.warn("event=pager-settings-unavailable");
        } else if (outcome === "failed") {
            this.logger.warn("event=pager-settings-launch-failed");
        }
    }
}
