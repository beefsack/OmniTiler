import { gjsFake } from "./state";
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
    showCalls = 0;
    hideCalls = 0;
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
        this.showCalls += 1;
        this.visible = true;
    }

    hide(): void {
        this.hideCalls += 1;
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

    set_style(style: string | null): void {
        this.style = style;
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

    fire(signal: string, ...args: unknown[]): void {
        for (const h of [...(this.handlers.get(signal) ?? [])]) {
            (h.cb as (...a: unknown[]) => void)(...args);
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

export interface RecordedCairoCall {
    readonly op: string;
    readonly args: readonly unknown[];
}

// Recording Cairo context mirroring the GJS repaint surface the
// strip paints through: every method appends to `calls`, text
// extents are a stable 6px-per-character approximation with a
// non-zero bearing and height (like `cairo_text_extents`), and
// `$dispose()` counts disposals exactly like the native context
// contract the strip honours.
export class CairoContext {
    readonly calls: RecordedCairoCall[] = [];
    disposedCount = 0;

    private record(op: string, args: readonly unknown[]): void {
        this.calls.push({ op, args });
        if (gjsFake.stripCairoThrows) {
            throw new Error("cairo paint failed");
        }
    }

    save(): void { this.record("save", []); }
    restore(): void { this.record("restore", []); }
    translate(x: number, y: number): void { this.record("translate", [x, y]); }
    setSourceRGBA(r: number, g: number, b: number, a: number): void { this.record("setSourceRGBA", [r, g, b, a]); }
    rectangle(x: number, y: number, w: number, h: number): void { this.record("rectangle", [x, y, w, h]); }
    fill(): void { this.record("fill", []); }
    setLineWidth(w: number): void { this.record("setLineWidth", [w]); }
    newPath(): void { this.record("newPath", []); }
    moveTo(x: number, y: number): void { this.record("moveTo", [x, y]); }
    lineTo(x: number, y: number): void { this.record("lineTo", [x, y]); }
    stroke(): void { this.record("stroke", []); }
    setFontSize(size: number): void { this.record("setFontSize", [size]); }
    selectFontFace(family: string, slant: number, weight: number): void {
        this.record("selectFontFace", [family, slant, weight]);
    }
    textExtents(text: string): {
        xBearing: number; yBearing: number; width: number; height: number; xAdvance: number; yAdvance: number;
    } {
        this.record("textExtents", [text]);
        return {
            xBearing: 1,
            yBearing: -8,
            width: text.length * 6,
            height: 9,
            xAdvance: text.length * 6 + 2,
            yAdvance: 0,
        };
    }
    showText(text: string): void { this.record("showText", [text]); }
    "$dispose"(): void {
        this.disposedCount += 1;
        this.record("$dispose", []);
    }
    dispose(): void { this["$dispose"](); }
}

// Offline St.DrawingArea fake mirroring the GNOME 48 surface
// the strip uses: the repaint signal carries only the actor
// (context pulled via get_context()), queue_repaint emits
// synchronously only when sized, surface size is the test-set
// allocation, mapped is a plain property, and the theme node
// answers the inline accent property from the fake record with
// native Clutter.Color channels.
export class DrawingArea extends Widget {
    static readonly instances: DrawingArea[] = [];

    mapped = false;
    stageX = 0;
    stageY = 0;
    readonly setWidthCalls: number[] = [];
    readonly contexts: CairoContext[] = [];
    readonly themeColorQueries: string[] = [];
    repaintRequests = 0;

    constructor(params: Record<string, unknown> = {}) {
        super(params);
        if (gjsFake.drawingAreaThrows) {
            throw new Error("St.DrawingArea unavailable");
        }
        DrawingArea.instances.push(this);
    }

    setMapped(mapped: boolean): void {
        if (this.mapped !== mapped) {
            this.mapped = mapped;
            this.fire("notify::mapped");
        }
    }

    set_width(width: number): void {
        this.setWidthCalls.push(width);
    }

    get_surface_size(): [number, number] {
        return [this.widthValue, this.heightValue];
    }

    get_context(): CairoContext {
        const cr = new CairoContext();
        this.contexts.push(cr);
        return cr;
    }

    queue_repaint(): void {
        this.repaintRequests += 1;
        if (this.widthValue > 0 && this.heightValue > 0) {
            this.fire("repaint", this);
        }
    }

    transform_stage_point(x: number, y: number): [boolean, number, number] {
        if (gjsFake.stripTransformFails) {
            return [false, 0, 0];
        }
        return [true, x - this.stageX, y - this.stageY];
    }

    get_theme_node(): {
        lookup_color(name: string, inherit: boolean): [boolean, typeof gjsFake.stripAccentColor];
        get_foreground_color(): typeof gjsFake.stripForegroundColor;
    } {
        return {
            lookup_color: (name, inherit) => {
                this.themeColorQueries.push(name);
                const found = !inherit && !gjsFake.stripThemeColorMissing
                    && name === "-omnitiler-accent-color" && this.style === `${name}: -st-accent-color;`;
                return [found, gjsFake.stripAccentColor];
            },
            get_foreground_color: () => gjsFake.stripForegroundColor,
        };
    }
}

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

const StDefault = { Widget, BoxLayout, Icon, Label, DrawingArea };

export default StDefault;
