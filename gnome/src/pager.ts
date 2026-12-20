// Non-overlay PanelMenu.Button top-bar pager (M3): a grouped
// rendering of the core presentation `pager` rows plus one
// Settings quick entry. This module owns no workspace policy: rows,
// active state, occupancy and labels are rendered verbatim from the
// supplied WorldPresentationPagerOutput[] and issuing revision, all
// grouping/active state is core-authored, and no occupancy is
// derived here. Workspace rows activate only when the host proves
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
// actors, timers, motion subscriptions or signal subscriptions are
// installed; the menu is rebuilt only when the visible rows change.

import Gio, { type AppInfoLike } from "gi://Gio";
import { launchSettingsApp, resolveSettingsAppInfo } from "../settings-launcher.js";
import St from "gi://St";
import * as Main from "resource:///org/gnome/shell/ui/main.js";
import * as PanelMenu from "resource:///org/gnome/shell/ui/panelMenu.js";
import * as PopupMenu from "resource:///org/gnome/shell/ui/popupMenu.js";
import type { PopupMenuItemLike } from "resource:///org/gnome/shell/ui/popupMenu.js";
import { pagerHighlightStyle } from "./appearance";
import {
    isCanonicalU64,
    isOpaqueId,
    type WorldCommand,
    type WorldPresentation,
    type WorldPresentationPagerOutput,
} from "../../ts/world-client/src/index";
import { silentLogger, type OmnitilerLogger } from "./log";

const PANEL_ROLE = "omnitiler-pager";
const SETTINGS_LABEL = "OmniTiler Settings";
const TRAILING_MARK = " (new)";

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
    // Bundled symbolic icon file (extension dir/icons). When the
    // host supplies it, the panel button paints it via a file icon;
    // absent or unusable, the themed symbolic fallback paints.
    readonly iconPath?: string;
}

export class GnomeTopBarPager {
    private readonly logger: OmnitilerLogger;
    private readonly workspaceBound: GnomeTopBarPagerOptions["workspaceBound"];
    private readonly onWorkspaceActivate: GnomeTopBarPagerOptions["onWorkspaceActivate"];
    private readonly generation: GnomeTopBarPagerOptions["generation"];
    private readonly iconPath: string | undefined;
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
        this.iconPath = options.iconPath;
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
            if (menu === null || typeof menu.addMenuItem !== "function" || typeof menu.removeAll !== "function") {
                throw new Error("panel menu missing");
            }
            Main.panel.addToStatusArea(PANEL_ROLE, button);
            this.button = button;
            this.attached = true;
            this.appendSettingsEntry();
            return true;
        } catch (error) {
            void error;
            this.logger.warn("event=pager-attach-failed");
            if (button !== null) {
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
    // same items, same activation generation; the fingerprint's
    // highlight segment moves with the colour so the next update
    // does not rebuild for this change alone. The pager is text
    // rows only (no miniatures are painted), so the current-row
    // highlight is the whole repaint surface. Runs only on
    // stored-change signals, never per frame; when nothing is
    // rendered yet the colour simply rides the next rebuild.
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
        if (this.fingerprint !== null) {
            const lines = this.fingerprint.split("\n");
            lines[1] = `highlight=${JSON.stringify(color)}`;
            this.fingerprint = lines.join("\n");
        }
    }

    // Passive rendering: redraw only when what actually paints or
    // acts changes. The fingerprint covers the rendered fields
    // (output, workspace identity, label, current ornament,
    // trailing mark) plus the row's actionability verdict - never
    // the issuing revision itself, ordinals, occupancy or frame
    // evidence - so a bumped revision with identical visible rows
    // and identical identity skips the rebuild and the rendered
    // rows keep the stamp they were drawn with, while an identity
    // or binding change rebuilds even under the same label. A row
    // is actionable (reactive, focusable, activation-wired) only
    // when the rendered revision is a canonical counter, both ids
    // are opaque, the host proves the identity bound, the host
    // generation is readable, and an activator sink exists;
    // anything else renders inert. The host generation is part
    // of the fingerprint, so a generation change rebuilds rows
    // with fresh stamps. No activation dispatches here: handlers
    // fire only on a press.
    update(rows: readonly WorldPresentationPagerOutput[], rev: string): void {
        if (this.disposed || !this.attached || this.button === null) {
            return;
        }
        const revValid = isCanonicalU64(rev);
        const renderGeneration = this.readGeneration();
        const parts: string[] = [
            `gen=${renderGeneration}`,
            `highlight=${JSON.stringify(this.highlightColor ?? "")}`,
        ];
        const plan: boolean[] = [];
        for (const output of rows) {
            parts.push(`out=${JSON.stringify(output.out)}`);
            for (const ws of output.workspaces) {
                const actionable = revValid
                    && this.onWorkspaceActivate !== undefined
                    && (this.generation === undefined || renderGeneration >= 0)
                    && isOpaqueId(output.out)
                    && isOpaqueId(ws.id)
                    && this.workspaceIsBound(output.out, ws.id);
                parts.push(JSON.stringify([
                    ws.id, actionable ? 1 : 0, ws.label, ws.current ? 1 : 0, ws.trailing ? 1 : 0,
                ]));
                plan.push(actionable);
            }
        }
        const next = parts.join("\n");
        if (next === this.fingerprint) {
            return;
        }
        const menu = this.button.menu;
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
            const settingsItem = this.buildSettingsItem();
            let firstGroup = true;
            let index = 0;
            for (const output of rows) {
                if (!firstGroup) {
                    menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
                }
                firstGroup = false;
                const header = new PopupMenu.PopupMenuItem(output.out, { reactive: false, can_focus: false });
                menu.addMenuItem(header);
                for (const ws of output.workspaces) {
                    const actionable = plan[index] === true;
                    index += 1;
                    const item = new PopupMenu.PopupMenuItem(ws.trailing ? `${ws.label}${TRAILING_MARK}` : ws.label, {
                        reactive: actionable,
                        can_focus: actionable,
                    });
                    try {
                        item.setOrnament(ws.current ? PopupMenu.Ornament.CHECK : PopupMenu.Ornament.NONE);
                    } catch (error) {
                        void error;
                    }
                    if (ws.current) {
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
                    if (actionable) {
                        pending.push({ item, out: output.out, wsId: ws.id });
                    }
                    menu.addMenuItem(item);
                }
            }
            // No leading separator on an empty pager: the settings
            // separator only divides existing rows from the entry.
            if (rows.length > 0) {
                menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
            }
            menu.addMenuItem(settingsItem);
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
            } catch (armError) {
                this.menuGeneration += 1;
                throw armError;
            }
            this.fingerprint = next;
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

    clear(): void {
        if (this.disposed || this.button === null) {
            return;
        }
        this.menuGeneration += 1;
        this.currentRowLabels = [];
        const menu = this.button.menu;
        if (menu === null) {
            this.fingerprint = null;
            return;
        }
        try {
            menu.removeAll();
            this.appendSettingsEntry();
        } catch (error) {
            void error;
        }
        this.fingerprint = null;
    }

    dispose(): void {
        if (this.disposed) {
            return;
        }
        this.menuGeneration += 1;
        this.currentRowLabels = [];
        this.disposed = true;
        this.attached = false;
        const button = this.button;
        this.button = null;
        this.fingerprint = null;
        if (button !== null) {
            this.removeFromParent(button);
            try {
                button.destroy();
            } catch (error) {
                void error;
            }
        }
    }

    private buildSettingsItem(): PopupMenuItemLike {
        const resolved = this.resolveSettingsInfo() !== null;
        const item = new PopupMenu.PopupMenuItem(resolved ? SETTINGS_LABEL : `${SETTINGS_LABEL} (unavailable)`, {
            reactive: resolved,
            can_focus: resolved,
        });
        if (resolved) {
            item.connect("activate", (): void => {
                this.launchSettings();
            });
        }
        return item;
    }

    private resolveSettingsInfo(): AppInfoLike | null {
        // Shared with prefs.js (settings-launcher.js): GioUnix
        // first, Gio fallback, missing entry resolves null.
        return resolveSettingsAppInfo();
    }

    private appendSettingsEntry(): void {
        const menu = this.button?.menu;
        if (menu === null || menu === undefined) {
            return;
        }
        try {
            // Both call sites (attach, clear) reach here with an
            // empty menu, so the settings entry never takes a
            // leading separator.
            menu.addMenuItem(this.buildSettingsItem());
        } catch (error) {
            void error;
            this.logger.warn("event=pager-settings-entry-failed");
        }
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
