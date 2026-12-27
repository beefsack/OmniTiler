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
    mapped = false;
    stageX = 0;
    stageY = 0;
    readonly setWidthCalls: number[] = [];
    readonly setHeightCalls: number[] = [];
    readonly setPositionCalls: Array<readonly [number, number]> = [];
    private readonly handlers = new Map<string, Array<{ id: number; cb: (...args: never[]) => void }>>();
    private nextHandlerId = 1;

    constructor(readonly params: Record<string, unknown> = {}) {
        if (typeof params["style"] === "string") {
            this.style = params["style"] as string;
        }
        if (typeof params["reactive"] === "boolean") {
            this.reactive = params["reactive"] as boolean;
        }
        Widget.instances.push(this);
    }

    add_child(child: unknown): void {
        this.children.push(child);
        if (child !== null && typeof child === "object") {
            (child as { parent: unknown }).parent = this;
        }
    }

    remove_child(child: unknown): void {
        const index = this.children.indexOf(child);
        if (index >= 0) {
            this.children.splice(index, 1);
        }
        if (child !== null && typeof child === "object" && (child as { parent: unknown }).parent === this) {
            (child as { parent: unknown }).parent = null;
        }
    }

    insert_child_above(child: Widget, sibling: Widget): void {
        if (child.parent !== null || sibling.parent !== this) {
            return;
        }
        this.children.splice(this.children.indexOf(sibling) + 1, 0, child);
        child.parent = this;
    }

    set_child_above_sibling(child: Widget, sibling: Widget): void {
        if (child.parent !== this || sibling.parent !== this || child === sibling) {
            return;
        }
        this.children.splice(this.children.indexOf(child), 1);
        this.children.splice(this.children.indexOf(sibling) + 1, 0, child);
    }

    setMapped(mapped: boolean): void {
        if (this.mapped !== mapped) {
            this.mapped = mapped;
            this.fire("notify::mapped");
        }
        // Mapped derives from ancestors in Clutter: toggling a
        // container maps/unmaps its whole subtree.
        for (const child of this.children) {
            if (child instanceof Widget) {
                child.setMapped(mapped && child.visible);
            }
        }
    }

    transform_stage_point(x: number, y: number): [boolean, number, number] {
        if (gjsFake.stripTransformFails) {
            return [false, 0, 0];
        }
        return [true, x - this.stageX, y - this.stageY];
    }

    get_parent(): unknown {
        return this.parent;
    }

    // ClutterActor.get_previous_sibling: the sibling before this
    // actor in its parent's child list (a Widget container's
    // `children` or the window-group fake's `childrenArr`), or
    // null at the bottom / without a parent.
    get_previous_sibling(): unknown {
        const parent = this.parent as { children?: unknown; childrenArr?: unknown } | null;
        const siblings = parent?.childrenArr ?? parent?.children;
        if (!Array.isArray(siblings)) {
            return null;
        }
        const index = siblings.indexOf(this);
        return index > 0 ? siblings[index - 1] : null;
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
        this.setPositionCalls.push([x, y]);
    }

    set_size(w: number, h: number): void {
        this.widthValue = w;
        this.heightValue = h;
    }

    set_width(width: number): void {
        this.widthValue = width;
        this.setWidthCalls.push(width);
    }

    set_height(height: number): void {
        this.heightValue = height;
        this.setHeightCalls.push(height);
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

// St.Bin fake: a plain Widget container. The strip uses it as
// the outer surface receiving the panel allocation; BinLayout
// centring of the viewport child is Shell-side allocation
// behaviour the fake does not reproduce (tests simulate the
// centred origin explicitly).
export class Bin extends Widget {}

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
    arc(x: number, y: number, r: number, start: number, end: number): void { this.record("arc", [x, y, r, start, end]); }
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
// synchronously only when sized, emitStyleChanged fires
// style-changed only while mapped and queues a repaint,
// surface size is the test-set allocation, mapped is a plain
// property, and the theme node answers the inline accent
// property from the fake record with native Clutter.Color
// channels.
export class DrawingArea extends Widget {
    static readonly instances: DrawingArea[] = [];

    readonly contexts: CairoContext[] = [];
    readonly themeColorQueries: string[] = [];
    repaintRequests = 0;
    // When true, queue_repaint records the request without
    // emitting, modelling a pre-allocation repaint that only
    // fires once the surface is sized (st-drawing-area.c returns
    // early on a zero-size surface and re-emits from allocate).
    holdRepaint = false;

    constructor(params: Record<string, unknown> = {}) {
        super(params);
        if (gjsFake.drawingAreaThrows) {
            throw new Error("St.DrawingArea unavailable");
        }
        DrawingArea.instances.push(this);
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
        if (!this.holdRepaint && this.widthValue > 0 && this.heightValue > 0) {
            this.fire("repaint", this);
        }
    }

    // A theme change recomputes the widget style and emits
    // style-changed only while mapped (st-widget.c
    // st_widget_style_changed_internal; st_widget_map ensures
    // the style on map, so an unmapped change is deferred to
    // the mapped edge), and StDrawingArea queues its own
    // repaint from its style-changed handler
    // (st-drawing-area.c). Mirroring both lets tests drive
    // accent changes from the fake theme record.
    emitStyleChanged(): void {
        if (!this.mapped) {
            return;
        }
        this.fire("style-changed", this);
        this.queue_repaint();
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

// St.Icon fake, also returned by the Shell fake's
// create_icon_texture: records the construction bag (gicon /
// icon_size) and every actor mutation the strip drives (opacity,
// scale, pivot, visibility) so tests can assert the fixed-16
// source size and per-miniature scaling without a real texture.
export class Icon {
    static readonly instances: Icon[] = [];

    destroyed = false;
    visible = true;
    opacityValue = 255;
    scaleX = 1;
    scaleY = 1;
    pivotX = 0;
    pivotY = 0;
    positionX = 0;
    positionY = 0;
    reactive = true;
    parent: unknown = null;

    constructor(readonly params: Record<string, unknown> = {}) {
        Icon.instances.push(this);
    }

    get gicon(): unknown {
        return this.params["gicon"] ?? null;
    }

    set gicon(value: unknown) {
        this.params["gicon"] = value;
    }

    get icon_size(): unknown {
        return this.params["icon_size"] ?? null;
    }

    destroy(): void {
        this.destroyed = true;
        // Destroying a Clutter actor detaches it from its parent.
        const parent = this.parent as Widget | null;
        if (parent !== null && typeof parent === "object" && typeof parent.remove_child === "function") {
            parent.remove_child(this);
        }
        this.parent = null;
    }

    set_opacity(opacity: number): void {
        this.opacityValue = opacity;
    }

    set_scale(scaleX: number, scaleY: number): void {
        this.scaleX = scaleX;
        this.scaleY = scaleY;
    }

    set_pivot_point(pivotX: number, pivotY: number): void {
        this.pivotX = pivotX;
        this.pivotY = pivotY;
    }

    set_reactive(reactive: boolean): void {
        this.reactive = reactive;
    }

    set_position(x: number, y: number): void {
        this.positionX = x;
        this.positionY = y;
    }

    show(): void {
        this.visible = true;
    }

    hide(): void {
        this.visible = false;
    }
}

export class Label extends FakeLabel {
    constructor(params: Record<string, unknown> = {}) {
        super(typeof params["text"] === "string" ? (params["text"] as string) : "");
    }
}

// St.ThemeContext fake: a singleton mirroring st-theme-context.c
// (`scale_factor` property, "changed" emitted on factor, font,
// icon-theme and resolution changes). `get_for_stage` returns
// the fake record's context (null when unreadable); production
// converts actor units by this factor alone.
export class FakeThemeContext {
    scale_factor = 1;
    private readonly handlers = new Map<number, () => void>();
    private nextHandlerId = 1;

    connect(_signal: string, callback: () => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        this.handlers.set(id, callback);
        return id;
    }

    disconnect(id: number): void {
        this.handlers.delete(id);
    }

    fireChanged(): void {
        for (const callback of [...this.handlers.values()]) {
            callback();
        }
    }

    handlerCount(): number {
        return this.handlers.size;
    }
}

const themeContext = {
    get_for_stage(_stage: unknown): unknown {
        return gjsFake.themeContext;
    },
};

const StDefault = { Widget, BoxLayout, Bin, Icon, Label, DrawingArea, ThemeContext: themeContext };

export default StDefault;
