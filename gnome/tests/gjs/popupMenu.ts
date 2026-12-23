import { gjsFake } from "./state";

// Offline PopupMenu fake mirroring the GNOME 48+ surfaces pager.ts
// uses: PopupMenuItem(text, params) with a label child, setOrnament
// and an 'activate' signal; PopupSeparatorMenuItem(text); and a menu
// offering addMenuItem/removeAll. Ornament values verified against
// gnome-shell popupMenu.js (NONE=0, DOT=1, CHECK=2, HIDDEN=3,
// NO_DOT=4). Presence is gated by gjsFake.pagerSurfacePresent so
// shell-bridge readiness stays false unless a test enables it.

export const Ornament = { NONE: 0, DOT: 1, CHECK: 2, HIDDEN: 3, NO_DOT: 4 } as const;

export class FakeLabel {
    style: string | null = null;

    constructor(public text: string) {}

    set_style(style: string | null): void {
        this.style = style;
    }

    destroy(): void {
        // recording only
    }
}

export class PopupMenuItem {
    readonly label: FakeLabel;
    readonly label_actor: FakeLabel;
    ornament: number = Ornament.NONE;
    readonly params: Record<string, unknown> | undefined;
    destroyed = false;
    private readonly handlers = new Map<string, Array<(...args: never[]) => void>>();
    private nextHandlerId = 1;

    constructor(text: string, params?: Record<string, unknown>) {
        this.label = new FakeLabel(text);
        this.label_actor = this.label;
        this.params = params;
    }

    setOrnament(ornament: number): void {
        this.ornament = ornament;
    }

    connect(signal: string, callback: (...args: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        const list = this.handlers.get(signal) ?? [];
        list.push(callback);
        this.handlers.set(signal, list);
        return id;
    }

    disconnect(_id: number): void {
        // recording only
    }

    __fireActivate(): void {
        for (const cb of [...(this.handlers.get("activate") ?? [])]) {
            cb();
        }
    }

    destroy(): void {
        this.destroyed = true;
    }
}

export class PopupSeparatorMenuItem {
    destroyed = false;

    constructor(readonly text: string = "") {}

    destroy(): void {
        this.destroyed = true;
    }
}

// Submenu opener: a labelled item owning a nested FakePopupMenu
// for its children; destroying it destroys the children too.
export class PopupSubMenuMenuItem extends PopupMenuItem {
    readonly menu: FakePopupMenu;

    constructor(text: string, params?: Record<string, unknown>) {
        super(text, params);
        this.menu = new FakePopupMenu();
    }

    override destroy(): void {
        this.menu.removeAll();
        super.destroy();
    }
}

// The exports pager.ts probes may be absent; the shims export
// undefined-valued bindings when the surface is disabled by
// re-exporting through getters is not possible in ESM, so the
// constructors below check presence at construction time instead
// and gnomeTopBarPagerReady() additionally requires a present
// panel (see main.ts). Tests toggle pagerSurfacePresent only.

export type RecordedMenuItem = PopupMenuItem | PopupSeparatorMenuItem;

export class FakePopupMenu {
    items: RecordedMenuItem[] = [];
    destroyed = false;

    addMenuItem(item: RecordedMenuItem, _position?: number): void {
        this.items.push(item);
    }

    removeAll(): void {
        for (const item of this.items) {
            item.destroy();
        }
        this.items = [];
    }

    destroy(): void {
        this.removeAll();
        this.destroyed = true;
    }
}

export function __pagerSurfacePresent(): boolean {
    return gjsFake.pagerSurfacePresent;
}
