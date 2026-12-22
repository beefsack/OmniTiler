import { gjsFake } from "./state";
import { FakePopupMenu } from "./popupMenu";

// Offline PanelMenu fake mirroring GNOME 48+ panelMenu.js Button:
// constructed with (menuAlignment, nameText), owns a PopupMenu,
// accepts one child, and exposes get_parent() for panel removal.
// Creation is recorded so enable/disable cycles can be audited.

export class Button {
    readonly menu: FakePopupMenu | null;
    readonly children: unknown[] = [];
    destroyed = false;
    parent: { remove_child(child: unknown): void } | null = null;

    constructor(
        readonly menuAlignment: number,
        readonly nameText: string,
        readonly dontCreateMenu: boolean = false,
    ) {
        gjsFake.pagerButtonsCreated += 1;
        this.menu = dontCreateMenu ? null : new FakePopupMenu();
    }

    add_child(child: unknown): void {
        this.children.push(child);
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
        this.menu?.destroy();
    }
}
