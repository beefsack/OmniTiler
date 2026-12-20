// Non-overlay PanelMenu.Button top-bar pager (M3): a read-only,
// grouped rendering of the core presentation `pager` rows plus one
// Settings quick entry. This module owns no workspace policy: rows,
// active state, occupancy and labels are rendered verbatim from the
// supplied WorldPresentationPagerOutput[] and issuing revision, all
// grouping/active state is core-authored, and no occupancy is
// derived here. There is deliberately no workspace selection gesture
// in this unit: the broker DescribeWorld reply cannot yet consume a
// renderer selection (report.command is stamped null; v4 core has no
// rendererInput-with-inlineCommands path), so rows are plain labels
// rather than sensitive controls that imply clickability. The
// Settings entry is unrelated to world selection and stays active.
// Miniatures are not painted: core-suppressed frames (suspended
// outputs publish `windows: []`) must never be invented here, and
// this unit does not consume frame evidence either. No overlay
// actors, timers, motion subscriptions or signal subscriptions are
// installed; the menu is rebuilt only when the visible rows change.

import Gio, { type AppInfoLike } from "gi://Gio";
import GioUnix from "gi://GioUnix";
import St from "gi://St";
import * as Main from "resource:///org/gnome/shell/ui/main.js";
import * as PanelMenu from "resource:///org/gnome/shell/ui/panelMenu.js";
import * as PopupMenu from "resource:///org/gnome/shell/ui/popupMenu.js";
import type { PopupMenuItemLike } from "resource:///org/gnome/shell/ui/popupMenu.js";
import type {
    WorldPresentation,
    WorldPresentationPagerOutput,
} from "../../ts/world-client/src/index";
import { silentLogger, type OmnitilerLogger } from "./log";

const PANEL_ROLE = "omnitiler-pager";
// The one planned desktop identity for the settings app
// (crates/tiler-settings-ui ships no .desktop entry yet).
const SETTINGS_APP_ID = "com.omnitiler.Settings.desktop";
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

export interface GnomeTopBarPagerOptions {
    readonly logger?: OmnitilerLogger;
}

export class GnomeTopBarPager {
    private readonly logger: OmnitilerLogger;
    private button: PanelMenu.PanelButtonLike | null = null;
    private fingerprint: string | null = null;
    private attached = false;
    private disposed = false;

    constructor(options: GnomeTopBarPagerOptions = {}) {
        this.logger = options.logger ?? silentLogger;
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
            this.logger.warn("top-bar pager unavailable: panel menu surface missing");
            return false;
        }
        let button: PanelMenu.PanelButtonLike | null = null;
        try {
            button = new PanelMenu.Button(0.5, "OmniTiler");
            const box = new St.BoxLayout({ style_class: "panel-status-menu-box" });
            const icon = new St.Icon({ icon_name: "view-grid-symbolic", style_class: "system-status-icon" });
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
            this.logger.warn(`top-bar pager attach failed: ${error instanceof Error ? error.message : String(error)}`);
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

    // Passive rendering: redraw only when what actually paints
    // changes. The fingerprint covers exactly the rendered fields
    // (output label, workspace label, current ornament, trailing
    // mark) - never the issuing revision, ids, ordinals, occupancy
    // or frame evidence, so a bumped revision with identical
    // visible rows skips the rebuild. `rev` is accepted for the
    // integration contract but deliberately unused here.
    update(rows: readonly WorldPresentationPagerOutput[], rev: string): void {
        void rev;
        if (this.disposed || !this.attached || this.button === null) {
            return;
        }
        const parts: string[] = [];
        for (const output of rows) {
            parts.push(`out=${output.out}`);
            for (const ws of output.workspaces) {
                parts.push(
                    `ws=${ws.label}|${ws.current ? 1 : 0}|${ws.trailing ? 1 : 0}`,
                );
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
            menu.removeAll();
            const settingsItem = this.buildSettingsItem();
            let firstGroup = true;
            for (const output of rows) {
                if (!firstGroup) {
                    menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
                }
                firstGroup = false;
                const header = new PopupMenu.PopupMenuItem(output.out, { reactive: false, can_focus: false });
                menu.addMenuItem(header);
                for (const ws of output.workspaces) {
                    const item = new PopupMenu.PopupMenuItem(ws.trailing ? `${ws.label}${TRAILING_MARK}` : ws.label, {
                        reactive: false,
                        can_focus: false,
                    });
                    try {
                        item.setOrnament(ws.current ? PopupMenu.Ornament.CHECK : PopupMenu.Ornament.NONE);
                    } catch (error) {
                        void error;
                    }
                    if (ws.current) {
                        try {
                            const styled = item.label ?? item.label_actor;
                            if (styled !== null && styled !== undefined && typeof styled.set_style === "function") {
                                styled.set_style("font-weight: bold;");
                            }
                        } catch (error) {
                            void error;
                        }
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
            this.fingerprint = next;
        } catch (error) {
            this.logger.warn(`top-bar pager update failed: ${error instanceof Error ? error.message : String(error)}`);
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
        // GioUnix first: Gio.DesktopAppInfo is deprecated in favour
        // of the unix-specific namespace. Gio remains the fallback
        // where the unix lookup resolves nothing.
        try {
            if (typeof GioUnix.DesktopAppInfo?.new === "function") {
                const info = GioUnix.DesktopAppInfo.new(SETTINGS_APP_ID);
                if (info !== null) {
                    return info;
                }
            }
        } catch (error) {
            void error;
        }
        try {
            if (typeof Gio.DesktopAppInfo?.new !== "function") {
                return null;
            }
            return Gio.DesktopAppInfo.new(SETTINGS_APP_ID);
        } catch (error) {
            void error;
            return null;
        }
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
            this.logger.warn(`top-bar pager settings entry failed: ${error instanceof Error ? error.message : String(error)}`);
        }
    }

    private launchSettings(): void {
        const info = this.resolveSettingsInfo();
        if (info === null) {
            this.logger.warn("top-bar pager settings unavailable: no installed settings app");
            return;
        }
        try {
            let context: unknown = null;
            try {
                context = new Gio.AppLaunchContext();
            } catch (error) {
                void error;
            }
            info.launch([], context);
        } catch (error) {
            this.logger.warn(`top-bar pager settings launch failed: ${error instanceof Error ? error.message : String(error)}`);
        }
    }
}
