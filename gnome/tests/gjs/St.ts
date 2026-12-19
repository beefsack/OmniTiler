import { FakeLabel } from "./popupMenu";

// Offline St fake mirroring the widget surface pager.ts touches:
// BoxLayout/Icon/Label/Widget constructors taking property bags,
// add_child on containers, and text/style setters on labels.

export class Widget {
    static readonly instances: Widget[] = [];

    readonly children: unknown[] = [];
    destroyed = false;
    parent: unknown = null;
    visible = true;
    reactive = true;
    style: string | null = null;
    positionX = 0;
    positionY = 0;
    widthValue = 0;
    heightValue = 0;
    private readonly handlers = new Map<string, Array<{ id: number; cb: (...args: never[]) => void }>>();
    private nextHandlerId = 1;

    constructor(readonly params: Record<string, unknown> = {}) {
        if (typeof params["style"] === "string") {
            this.style = params["style"] as string;
        }
        Widget.instances.push(this);
    }

    add_child(child: unknown): void {
        this.children.push(child);
    }

    get_parent(): unknown {
        return this.parent;
    }

    show(): void {
        this.visible = true;
    }

    hide(): void {
        this.visible = false;
    }

    set_position(x: number, y: number): void {
        this.positionX = x;
        this.positionY = y;
    }

    set_size(w: number, h: number): void {
        this.widthValue = w;
        this.heightValue = h;
    }

    set_reactive(reactive: boolean): void {
        this.reactive = reactive;
    }

    connect(signal: string, cb: (...args: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        const list = this.handlers.get(signal) ?? [];
        list.push({ id, cb });
        this.handlers.set(signal, list);
        return id;
    }

    disconnect(id: number): void {
        for (const [signal, list] of this.handlers) {
            this.handlers.set(signal, list.filter((h) => h.id !== id));
        }
    }

    fire(signal: string): void {
        for (const h of [...(this.handlers.get(signal) ?? [])]) {
            h.cb();
        }
    }

    handlerCount(): number {
        let total = 0;
        for (const list of this.handlers.values()) {
            total += list.length;
        }
        return total;
    }

    destroy(): void {
        this.destroyed = true;
        this.fire("destroy");
    }
}

export class BoxLayout extends Widget {}

export class Icon {
    destroyed = false;

    constructor(readonly params: Record<string, unknown>) {}

    destroy(): void {
        this.destroyed = true;
    }
}

export class Label extends FakeLabel {
    constructor(params: Record<string, unknown> = {}) {
        super(typeof params["text"] === "string" ? (params["text"] as string) : "");
    }
}

const StDefault = { Widget, BoxLayout, Icon, Label };

export default StDefault;
