import { gjsFake } from "./state";
import { FakePopupMenu } from "./popupMenu";

// Offline PanelMenu fake mirroring GNOME 48+ panelMenu.js Button:
// constructed with (menuAlignment, nameText), owns a PopupMenu,
// accepts one child, and exposes get_parent() for panel removal.
// Creation is recorded so enable/disable cycles can be audited.
// Like ButtonBox, the button lives inside a `container` Bin: the
// container is the actor Shell places in the panel box, so hiding
// it unmaps the DrawingArea child (notify::mapped) and showing it
// maps the child again, exactly as Clutter derives mapped from
// ancestor visibility. The button's own visibility is untouched
// by container show/hide.
interface MappableChild {
    mapped: boolean;
    visible?: unknown;
    setMapped(mapped: boolean): void;
}

function asMappableChild(child: unknown): MappableChild | null {
    if (child === null || typeof child !== "object") {
        return null;
    }
    const record = child as { mapped?: unknown; setMapped?: unknown };
    return typeof record.setMapped === "function" && typeof record.mapped === "boolean"
        ? child as MappableChild
        : null;
}

export class ButtonContainer {
    visible = true;
    showCalls = 0;
    hideCalls = 0;
    destroyed = false;
    child: unknown = null;
    private area: MappableChild | null = null;

    setArea(area: MappableChild): void {
        this.area = area;
    }

    show(): void {
        this.showCalls += 1;
        this.visible = true;
        this.syncMapped();
    }

    hide(): void {
        this.hideCalls += 1;
        this.visible = false;
        this.syncMapped();
    }

    destroy(): void {
        this.destroyed = true;
        this.area = null;
    }

    private syncMapped(): void {
        const area = this.area;
        if (area === null) {
            return;
        }
        const shouldMap = this.visible && area.visible !== false;
        if (area.mapped !== shouldMap) {
            area.setMapped(shouldMap);
        }
    }
}

export class Button {
    readonly menu: FakePopupMenu | null;
    readonly container: ButtonContainer;
    readonly children: unknown[] = [];
    // Mirrors Shell's Button constructor (track_hover: true);
    // a strip attach must switch its own button off.
    track_hover = true;
    destroyed = false;
    visible = true;
    showCalls = 0;
    hideCalls = 0;
    parent: { remove_child(child: unknown): void } | null = null;

    constructor(
        readonly menuAlignment: number,
        readonly nameText: string,
        readonly dontCreateMenu: boolean = false,
    ) {
        gjsFake.pagerButtonsCreated += 1;
        this.menu = dontCreateMenu ? null : new FakePopupMenu();
        this.container = new ButtonContainer();
        this.container.child = this;
    }

    add_child(child: unknown): void {
        this.children.push(child);
        const area = asMappableChild(child);
        if (area !== null) {
            this.container.setArea(area);
        }
    }

    show(): void {
        this.showCalls += 1;
        this.visible = true;
    }

    hide(): void {
        this.hideCalls += 1;
        this.visible = false;
    }

    get_parent(): { remove_child(child: unknown): void } | null {
        return this.parent;
    }

    connect(_signal: string, _callback: (...args: never[]) => void): number {
        return 1;
    }

    disconnect(_id: number): void {
        // recording only
    }

    destroy(): void {
        this.destroyed = true;
        this.container.destroy();
        this.menu?.destroy();
    }
}
