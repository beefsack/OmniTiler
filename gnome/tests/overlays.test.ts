// Offline behaviour of the structural GNOME overlay renderer against
// fakes mirroring the real GJS shapes: Meta.Window get_frame_rect()
// boxed rects, WindowActor transform out-param getters returning
// arrays (Clutter normalized pivot), ClutterActor child-order group
// methods, and St widget actors defaulting visible+reactive. The
// window actor allocation deliberately differs from the Meta frame
// (CSD shadow extents) so geometry-from-frame vs allocation is proven.
import { describe, it } from "node:test";
import assert from "node:assert/strict";

import {
    GnomeOverlayRenderer,
    type GnomeOverlayAcceptInput,
    type GnomeOverlayAcceptResult,
    type GnomeOverlayHost,
    type GnomeOverlayKind,
    type LiveWindowJoin,
    type NativeActorLike,
    type NativeOverlayActorLike,
    type NativeRectLike,
    type NativeWindowActorLike,
    type NativeWindowGroupLike,
    type NativeWindowLike,
} from "../src/overlays";
import type {
    WorldDragPreview,
    WorldPresentationBorder,
    WorldPresentationProjection,
    WorldPresentationUnderlay,
} from "../../ts/world-client/src/index";

class FakeSignalTarget {
    private nextId = 1;
    private readonly handlers = new Map<number, { readonly signal: string; readonly callback: () => void }>();
    connectCalls = 0;
    disconnectCalls = 0;

    connect(signal: string, callback: (...args: never[]) => void): number {
        this.connectCalls += 1;
        const id = this.nextId;
        this.nextId += 1;
        this.handlers.set(id, { signal, callback: callback as () => void });
        return id;
    }

    disconnect(id: number): void {
        this.disconnectCalls += 1;
        this.handlers.delete(id);
    }

    emit(signal: string): void {
        for (const handler of [...this.handlers.values()]) {
            if (handler.signal === signal) {
                handler.callback();
            }
        }
    }

    handlerCount(): number {
        return this.handlers.size;
    }
}

class FakeGroup extends FakeSignalTarget implements NativeWindowGroupLike {
    readonly childrenArr: NativeActorLike[] = [];
    // Models an unreadable/destroyed group uniformly: both the
    // whole-list read and sibling-chain reads fail closed.
    getChildrenThrows = false;
    failBelowPin = false;
    failAbovePin = false;
    pinCalls = 0;
    getChildrenCalls = 0;
    previousSiblingCalls = 0;

    get_children(): readonly NativeActorLike[] {
        this.getChildrenCalls += 1;
        if (this.getChildrenThrows) {
            throw new Error("group unreadable");
        }
        return [...this.childrenArr];
    }

    previousSiblingOf(child: NativeActorLike): NativeActorLike | null {
        this.previousSiblingCalls += 1;
        if (this.getChildrenThrows) {
            throw new Error("group unreadable");
        }
        const index = this.childrenArr.indexOf(child);
        return index > 0 ? (this.childrenArr[index - 1] as NativeActorLike) : null;
    }

    get_parent(): NativeActorLike | null {
        return null;
    }

    detach(child: NativeActorLike): void {
        const index = this.childrenArr.indexOf(child);
        if (index >= 0) {
            this.childrenArr.splice(index, 1);
        }
        if (child instanceof FakeActorBase && child.parent === this) {
            child.parent = null;
        }
    }

    attachAt(child: NativeActorLike, index: number): void {
        // Real Clutter: an actor has one parent; detach from wherever
        // it currently lives before inserting at the clamped index.
        if (child instanceof FakeActorBase && child.parent instanceof FakeGroup) {
            child.parent.detach(child);
        } else {
            this.detach(child);
        }
        const at = Math.max(0, Math.min(index, this.childrenArr.length));
        this.childrenArr.splice(at, 0, child);
        if (child instanceof FakeActorBase) {
            child.parent = this;
        }
    }

    moveToTop(child: NativeActorLike): void {
        this.attachAt(child, this.childrenArr.length);
    }

    insert_child_above(child: NativeActorLike, sibling: NativeActorLike | null): void {
        this.pinCalls += 1;
        if (this.failAbovePin) {
            return;
        }
        if (child instanceof FakeActorBase && child.parent instanceof FakeGroup) {
            child.parent.detach(child);
        } else {
            this.detach(child);
        }
        if (sibling === null) {
            this.childrenArr.push(child);
        } else {
            const index = this.childrenArr.indexOf(sibling);
            this.childrenArr.splice(index < 0 ? this.childrenArr.length : index + 1, 0, child);
        }
        if (child instanceof FakeActorBase) {
            child.parent = this;
        }
    }

    insert_child_below(child: NativeActorLike, sibling: NativeActorLike | null): void {
        this.pinCalls += 1;
        if (this.failBelowPin) {
            return;
        }
        if (child instanceof FakeActorBase && child.parent instanceof FakeGroup) {
            child.parent.detach(child);
        } else {
            this.detach(child);
        }
        if (sibling === null) {
            this.childrenArr.unshift(child);
        } else {
            const index = this.childrenArr.indexOf(sibling);
            this.childrenArr.splice(index < 0 ? 0 : index, 0, child);
        }
        if (child instanceof FakeActorBase) {
            child.parent = this;
        }
    }

    set_child_above_sibling(child: NativeActorLike, sibling: NativeActorLike | null): void {
        this.insert_child_above(child, sibling);
    }

    set_child_below_sibling(child: NativeActorLike, sibling: NativeActorLike | null): void {
        this.insert_child_below(child, sibling);
    }

    remove_child(child: NativeActorLike): void {
        this.detach(child);
    }
}

abstract class FakeActorBase extends FakeSignalTarget implements NativeActorLike {
    parent: NativeActorLike | null = null;
    previousSiblingReads = 0;

    get_parent(): NativeActorLike | null {
        return this.parent;
    }

    // ClutterActor.get_previous_sibling (stable on GNOME 48+):
    // the sibling before this actor in its parent's child list,
    // or null at the bottom / without a group parent.
    get_previous_sibling(): NativeActorLike | null {
        this.previousSiblingReads += 1;
        if (this.parent instanceof FakeGroup) {
            return this.parent.previousSiblingOf(this);
        }
        return null;
    }

    detachFromParent(): void {
        const parent = this.parent;
        if (parent instanceof FakeGroup) {
            parent.detach(this);
        } else {
            this.parent = null;
        }
    }
}

class FakeWindowActor extends FakeActorBase implements NativeWindowActorLike {
    // MetaWindowActor-specific (meta-window-actor.h); plain Clutter
    // actors such as FakeOverlayActor deliberately lack this method.
    destroyedFlag = false;
    translation: readonly [number, number] = [0, 0];
    scale: readonly [number, number] = [1, 1];
    pivotNorm: readonly [number, number] = [0, 0];
    pivotKnown = true;
    translationThrows = false;
    scaleThrows = false;
    allocationKnown = true;
    allocPos: readonly [number, number] = [0, 0];
    allocSize: readonly [number, number] = [0, 0];
    visibleFlag = true;
    positionReads = 0;
    sizeReads = 0;

    get_translation(): readonly number[] {
        if (this.translationThrows) {
            throw new Error("translation unreadable");
        }
        return [...this.translation];
    }

    get_scale(): readonly number[] {
        if (this.scaleThrows) {
            throw new Error("scale unreadable");
        }
        return [...this.scale];
    }

    get_pivot_point(): readonly number[] {
        if (!this.pivotKnown) {
            throw new Error("pivot unreadable");
        }
        return [...this.pivotNorm];
    }

    get_position(): readonly number[] {
        this.positionReads += 1;
        if (!this.allocationKnown) {
            throw new Error("allocation unreadable");
        }
        return [...this.allocPos];
    }

    get_size(): readonly number[] {
        this.sizeReads += 1;
        if (!this.allocationKnown) {
            throw new Error("allocation unreadable");
        }
        return [...this.allocSize];
    }

    get_visible(): boolean {
        return this.visibleFlag;
    }

    is_destroyed(): boolean {
        return this.destroyedFlag;
    }

    destroyWindowActor(): void {
        if (this.destroyedFlag) {
            return;
        }
        this.destroyedFlag = true;
        this.emit("destroy");
        this.detachFromParent();
    }
}

class FakeWindow extends FakeSignalTarget implements NativeWindowLike {
    destroyedFlag = false;
    fullscreenFlag = false;

    constructor(
        public frame: NativeRectLike | null,
        public readonly actor: FakeWindowActor,
    ) {
        super();
    }

    get_frame_rect(): NativeRectLike | null {
        if (this.destroyedFlag) {
            throw new Error("disposed window");
        }
        return this.frame === null ? null : { ...this.frame };
    }

    get_compositor_private(): NativeWindowActorLike | null {
        return this.actor;
    }

    is_fullscreen(): boolean {
        return this.fullscreenFlag;
    }
}

class FakeOverlayActor extends FakeActorBase implements NativeOverlayActorLike {
    destroyedFlag = false;
    readonly events: string[] = [];
    visibleFlag = true;
    reactive = true;
    opacity = 255;
    pos: readonly [number, number] = [0, 0];
    size: readonly [number, number] = [0, 0];
    trans: readonly [number, number, number] = [0, 0, 0];
    scaleV: readonly [number, number] = [1, 1];
    pivotV: readonly [number, number] = [0, 0];
    style: string | null = null;
    styleCalls = 0;
    styleThrows = false;
    hideCalls = 0;
    showCalls = 0;
    showThrows = false;
    destroyCalls = 0;

    set_style(style: string | null): void {
        this.styleCalls += 1;
        if (this.styleThrows) {
            throw new Error("style unreadable");
        }
        this.style = style;
        this.events.push(`style:${String(style)}`);
    }

    hide(): void {
        this.hideCalls += 1;
        this.visibleFlag = false;
        this.events.push("hide");
    }

    show(): void {
        this.showCalls += 1;
        if (this.showThrows) {
            throw new Error("show unreadable");
        }
        this.visibleFlag = true;
        this.events.push("show");
    }

    destroy(): void {
        this.destroyCalls += 1;
        this.destroyedFlag = true;
        this.visibleFlag = false;
        this.events.push("destroy");
        this.emit("destroy");
        this.detachFromParent();
    }

    set_position(x: number, y: number): void {
        this.pos = [x, y];
    }

    set_size(width: number, height: number): void {
        this.size = [width, height];
    }

    set_reactive(reactive: boolean): void {
        this.reactive = reactive;
    }

    set_translation(x: number, y: number, z: number): void {
        this.trans = [x, y, z];
    }

    set_scale(x: number, y: number): void {
        this.scaleV = [x, y];
    }

    set_pivot_point(x: number, y: number): void {
        this.pivotV = [x, y];
    }
}

interface WindowEntry {
    readonly window: FakeWindow;
    readonly actor: FakeWindowActor;
    readonly out: string;
}

interface HarnessOptions {
    readonly underlayMode?: "omit" | "flag" | "fn";
    readonly kindStyles?: Partial<Record<GnomeOverlayKind, string | null>>;
    readonly previewEnabled?: boolean;
}

interface Harness {
    readonly borderHiddenReasons: string[];
    readonly borderShownNotifications: string[];
    readonly renderer: GnomeOverlayRenderer;
    readonly group: FakeGroup;
    readonly otherGroup: FakeGroup;
    readonly tokens: Map<string, WindowEntry>;
    readonly created: Record<GnomeOverlayKind, FakeOverlayActor[]>;
    readonly borderStyles: Array<{ width: number | null; radius: number | null; scaleFactor: number | null }>;
    borderScale: number;
    overview: boolean;
    kindStyles: Record<GnomeOverlayKind, string | null>;
    previewEnabled: boolean;
    overlayShowThrows: boolean;
    kindStyleThrows: Record<GnomeOverlayKind, boolean>;
    styleThrowsOnCreate: Record<GnomeOverlayKind, boolean>;
    underlayAccepted: boolean;
    currentHook: ((win: string) => LiveWindowJoin | null | undefined) | null;
    addWindow(
        token: string,
        out: string,
        frame: NativeRectLike,
        options?: { allocPos?: readonly [number, number]; allocSize?: readonly [number, number]; index?: number },
    ): WindowEntry;
    overlay(kind: GnomeOverlayKind): FakeOverlayActor;
    canPaint(out: string): void;
    setCanPaint(out: string, value: boolean): void;
    setCanPaintBorder(out: string, value: boolean): void;
}

function makeHarness(options: HarnessOptions = {}): Harness {
    const group = new FakeGroup();
    const otherGroup = new FakeGroup();
    const tokens = new Map<string, WindowEntry>();
    const created: Record<GnomeOverlayKind, FakeOverlayActor[]> = { border: [], underlay: [], preview: [] };
    const paintGate = new Map<string, boolean>();
    const borderPaintGate = new Map<string, boolean>();
    const borderStyles: Array<{ width: number | null; radius: number | null; scaleFactor: number | null }> = [];
    const state = {
        borderScale: 1,
        overview: false,
        kindStyles: {
            border: options.kindStyles?.border ?? null,
            underlay: options.kindStyles?.underlay ?? null,
            preview: options.kindStyles?.preview ?? null,
        } as Record<GnomeOverlayKind, string | null>,
        previewEnabled: options.previewEnabled ?? true,
        overlayShowThrows: false,
        kindStyleThrows: { border: false, underlay: false, preview: false },
        styleThrowsOnCreate: { border: false, underlay: false, preview: false },
        underlayAccepted: false,
        currentHook: null as Harness["currentHook"],
        borderHiddenReasons: [] as string[],
        borderShownNotifications: [] as string[],
    };
    const mode = options.underlayMode ?? "flag";
    const host: GnomeOverlayHost = {
        windowGroup: group,
        createWidget: (_kind: GnomeOverlayKind): NativeOverlayActorLike => {
            const actor = new FakeOverlayActor();
            actor.showThrows = state.overlayShowThrows;
            actor.styleThrows = state.styleThrowsOnCreate[_kind];
            created[_kind].push(actor);
            return actor;
        },
        current: (win: string): LiveWindowJoin | null => {
            if (state.currentHook !== null) {
                const hooked = state.currentHook(win);
                if (hooked !== undefined) {
                    return hooked;
                }
            }
            const entry = tokens.get(win);
            return entry === undefined ? null : entry;
        },
        canPaint: (out: string): boolean => {
            if (state.overview) {
                return false;
            }
            return paintGate.get(out) !== false;
        },
        canPaintBorder: (out: string): boolean => {
            if (state.overview) {
                return false;
            }
            return borderPaintGate.get(out) !== false;
        },
        ...(mode === "omit"
            ? {}
            : mode === "fn"
              ? {
                    acceptUnderlay: (): boolean => state.underlayAccepted,
                }
              : {
                    // Boolean read live through a getter-backed host in
                    // tests below via setUnderlayAccepted on the harness.
                    acceptUnderlay: true,
                }),
        applyBorderStyle: (_actor: NativeOverlayActorLike, border: WorldPresentationBorder, scaleFactor?: number): void => {
            borderStyles.push({ width: border.width, radius: border.radius, scaleFactor: scaleFactor ?? null });
        },
        borderStyleScale: (): number => state.borderScale,
        kindStyle: (kind: GnomeOverlayKind): string | null => {
            if (state.kindStyleThrows[kind]) {
                throw new Error("kind style unreadable");
            }
            return state.kindStyles[kind];
        },
        previewEnabled: (): boolean => state.previewEnabled,
    };
    // Assigned structurally so this harness compiles against a
    // host interface without the optional notification yet.
    Object.assign(host, {
        onBorderHidden: (reason: string): void => {
            state.borderHiddenReasons.push(reason);
        },
        onBorderShown: (): void => {
            state.borderShownNotifications.push("shown");
        },
    });
    const harness: Harness = {
        borderHiddenReasons: state.borderHiddenReasons,
        borderShownNotifications: state.borderShownNotifications,
        renderer: new GnomeOverlayRenderer(host),
        group,
        otherGroup,
        tokens,
        created,
        borderStyles,
        get borderScale(): number {
            return state.borderScale;
        },
        set borderScale(value: number) {
            state.borderScale = value;
        },
        get overview(): boolean {
            return state.overview;
        },
        get kindStyles(): Record<GnomeOverlayKind, string | null> {
            return state.kindStyles;
        },
        set kindStyles(value: Record<GnomeOverlayKind, string | null>) {
            state.kindStyles = value;
        },
        get previewEnabled(): boolean {
            return state.previewEnabled;
        },
        set previewEnabled(value: boolean) {
            state.previewEnabled = value;
        },
        set overview(value: boolean) {
            state.overview = value;
        },
        get overlayShowThrows(): boolean {
            return state.overlayShowThrows;
        },
        set overlayShowThrows(value: boolean) {
            state.overlayShowThrows = value;
        },
        get kindStyleThrows(): Record<GnomeOverlayKind, boolean> {
            return state.kindStyleThrows;
        },
        set kindStyleThrows(value: Record<GnomeOverlayKind, boolean>) {
            state.kindStyleThrows = value;
        },
        get styleThrowsOnCreate(): Record<GnomeOverlayKind, boolean> {
            return state.styleThrowsOnCreate;
        },
        set styleThrowsOnCreate(value: Record<GnomeOverlayKind, boolean>) {
            state.styleThrowsOnCreate = value;
        },
        get underlayAccepted(): boolean {
            return state.underlayAccepted;
        },
        set underlayAccepted(value: boolean) {
            state.underlayAccepted = value;
            if (mode === "flag") {
                Object.defineProperty(host, "acceptUnderlay", { value, configurable: true });
            }
        },
        get currentHook(): Harness["currentHook"] {
            return state.currentHook;
        },
        set currentHook(value: Harness["currentHook"]) {
            state.currentHook = value;
        },
        addWindow(token, out, frame, opts = {}) {
            const actor = new FakeWindowActor();
            actor.allocPos = opts.allocPos ?? [frame.x - 20, frame.y - 20];
            actor.allocSize = opts.allocSize ?? [frame.width + 40, frame.height + 40];
            const window = new FakeWindow({ ...frame }, actor);
            const entry: WindowEntry = { window, actor, out };
            tokens.set(token, entry);
            const index = opts.index ?? group.childrenArr.length;
            group.attachAt(actor, index);
            return entry;
        },
        overlay(kind: GnomeOverlayKind): FakeOverlayActor {
            const actor = created[kind].at(-1);
            assert.ok(actor !== undefined, `expected a ${kind} overlay actor`);
            return actor;
        },
        canPaint(out: string): void {
            paintGate.set(out, true);
            void out;
        },
        setCanPaint(out: string, value: boolean): void {
            paintGate.set(out, value);
        },
        setCanPaintBorder(out: string, value: boolean): void {
            borderPaintGate.set(out, value);
        },
    };
    void harness.canPaint;
    return harness;
}

function borderDescriptor(overrides: Partial<WorldPresentationBorder> = {}): WorldPresentationBorder {
    return {
        visible: true,
        reason: "",
        subject: "win-a",
        outsets: [6, 6, 6, 6],
        width: 6,
        radius: 4,
        witness: { win: "win-a", obs: "1", frame: [999, 999, 10, 10], foreground: "win-a" },
        ...overrides,
    };
}

function hiddenBorder(): WorldPresentationBorder {
    return { visible: false, reason: "disabled", subject: null, outsets: null, width: null, radius: null, witness: null };
}

function projection(input: {
    foreground?: string;
    border?: WorldPresentationBorder;
    underlay?: WorldPresentationUnderlay;
}): WorldPresentationProjection {
    return {
        foreground: input.foreground ?? "win-a",
        border: input.border ?? borderDescriptor(),
        underlay: input.underlay ?? { status: "hidden", reason: "idle", baseRev: null },
    };
}

function foundUnderlay(members: readonly string[], outer: readonly [number, number, number, number]): WorldPresentationUnderlay {
    return {
        status: "found",
        reason: "",
        baseRev: "7",
        homeOut: "out-1",
        homeWs: "ws-1",
        group: "grp-1",
        leaf: "leaf-win-a",
        win: "win-a",
        union: [100, 100, 800, 600],
        outer: [...outer] as [number, number, number, number],
        members: members.map((win) => ({ leaf: `leaf-${win}`, win, rect: [100, 100, 800, 600] as [number, number, number, number] })),
    };
}

function acceptInput(
    presentation: WorldPresentationProjection,
    preview: WorldDragPreview | null = null,
    suspendedOutput: string | null = null,
): GnomeOverlayAcceptInput {
    return { presentation, preview, suspendedOutput };
}

function validPreview(overrides: Partial<WorldDragPreview> = {}): WorldDragPreview {
    return {
        id: "9",
        rev: "4",
        domainOut: "out-1",
        domainWs: "ws-1",
        sourceOut: "out-1",
        sourceWs: "ws-1",
        rect: [120, 130, 400, 300],
        hover: null,
        win: "win-b",
        ...overrides,
    };
}

const FRAME_A: NativeRectLike = { x: 100, y: 100, width: 800, height: 600 };

describe("GnomeOverlayRenderer border", () => {
    it("allocates lazily, strict-hides before show, and stays non-reactive without touching opacity", () => {
        const harness = makeHarness();
        harness.addWindow("win-a", "out-1", FRAME_A);
        const hidden = harness.renderer.accept(acceptInput(projection({ border: hiddenBorder() })));
        assert.deepEqual(
            [hidden.borderShown, hidden.underlayShown, hidden.previewShown],
            [false, false, false],
        );
        assert.equal(harness.created.border.length, 0);
        assert.equal(harness.created.underlay.length, 0);
        assert.equal(harness.created.preview.length, 0);

        const shown = harness.renderer.accept(acceptInput(projection({})));
        const border = harness.overlay("border");
        assert.equal(shown.borderShown, true);
        assert.equal(harness.created.border.length, 1);
        assert.equal(harness.created.underlay.length, 0);
        assert.equal(border.reactive, false);
        assert.equal(border.opacity, 255);
        // Plain St.Widget shape: no is_destroyed expando required.
        assert.equal("is_destroyed" in border, false);
        assert.ok(border.events.indexOf("hide") >= 0 && border.events.indexOf("hide") < border.events.indexOf("show"));
        assert.equal(border.visibleFlag, true);
        assert.deepEqual(harness.borderStyles, [{ width: 6, radius: 4, scaleFactor: 1 }]);
    });

    it("sizes from the live Meta frame (never actor shadow bounds) and follows movement signals", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A, { allocPos: [80, 70], allocSize: [840, 660] });
        const result = harness.renderer.accept(acceptInput(projection({})));
        assert.equal(result.borderShown, true);
        const border = harness.overlay("border");
        assert.deepEqual(border.pos, [94, 94]);
        assert.deepEqual(border.size, [812, 612]);
        assert.equal(border.get_parent(), harness.group);
        assert.ok(harness.group.childrenArr.indexOf(border) > harness.group.childrenArr.indexOf(entry.actor));
        assert.equal(entry.actor.positionReads, 0);
        assert.equal(entry.actor.sizeReads, 0);

        entry.window.frame = { x: 150, y: 120, width: 700, height: 500 };
        entry.window.emit("position-changed");
        assert.deepEqual(border.pos, [144, 114]);
        assert.deepEqual(border.size, [712, 512]);
        assert.equal(border.visibleFlag, true);
        assert.equal(entry.actor.positionReads, 0);
    });

    it("mirrors unit-scale translation with zero pivot and never reads actor allocation", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        entry.actor.translation = [10, -5];
        entry.actor.pivotNorm = [0.5, 0.5];
        harness.renderer.accept(acceptInput(projection({})));
        const border = harness.overlay("border");
        assert.deepEqual(border.trans, [10, -5, 0]);
        assert.deepEqual(border.scaleV, [1, 1]);
        assert.deepEqual(border.pivotV, [0, 0]);
        assert.equal(entry.actor.positionReads, 0);
        assert.equal(entry.actor.sizeReads, 0);

        entry.actor.translation = [20, 3];
        entry.actor.emit("notify::translation-y");
        assert.deepEqual(border.trans, [20, 3, 0]);
    });

    it("builds the same-parent affine for nonzero scales with a shadow-offset allocation", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A, { allocPos: [80, 70], allocSize: [840, 660] });
        entry.actor.translation = [10, -5];
        entry.actor.scale = [2, 0.5];
        entry.actor.pivotNorm = [0.5, 0.5];
        const result = harness.renderer.accept(acceptInput(projection({})));
        assert.equal(result.borderShown, true);
        const border = harness.overlay("border");
        // Untransformed geometry still comes from the Meta frame.
        assert.deepEqual(border.pos, [94, 94]);
        assert.deepEqual(border.size, [812, 612]);
        assert.deepEqual(border.pivotV, [0, 0]);
        assert.deepEqual(border.scaleV, [2, 0.5]);
        // P_parent=(80+.5*840, 70+.5*660)=(500,400); B=(94,94)
        // Tx=10+(1-2)*(500-94)=-396; Ty=-5+(1-.5)*(400-94)=148.
        assert.deepEqual(border.trans, [-396, 148, 0]);
        assert.ok(entry.actor.positionReads > 0 && entry.actor.sizeReads > 0);
        // Painted correspondence for a frame corner under both affines.
        const sourcePainted: readonly [number, number] = [
            500 + 10 + 2 * (100 - 500),
            400 - -5 * 0 + -5 + 0.5 * (100 - 400),
        ];
        const borderPainted: readonly [number, number] = [94 + border.trans[0]! + 2 * (100 - 94), 94 + border.trans[1]! + 0.5 * (100 - 94)];
        assert.deepEqual(borderPainted, sourcePainted);
    });

    it("drops border paint under unknown non-unit transform, then recovers on restack", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        entry.actor.scale = [2, 1];
        entry.actor.allocationKnown = false;
        const failed = harness.renderer.accept(acceptInput(projection({})));
        assert.equal(failed.borderShown, false);
        const border = harness.overlay("border");
        assert.equal(border.visibleFlag, false);
        assert.equal(border.showCalls, 0);

        entry.actor.allocationKnown = true;
        const recovered = harness.renderer.restack();
        assert.equal(recovered.borderShown, true);
        assert.equal(border.visibleFlag, true);
    });

    it("waits at zero scale on either axis, keeping the anchor, then promotes when each axis reaches 1", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        entry.actor.scale = [0, 0];
        const waiting = harness.renderer.accept(acceptInput(projection({})));
        assert.equal(waiting.borderShown, false);
        const border = harness.overlay("border");
        assert.equal(border.visibleFlag, false);
        assert.equal(border.showCalls, 0);
        assert.ok(entry.window.handlerCount() > 0 && entry.actor.handlerCount() > 0);

        // One axis reaching 1 is not enough: the other still waits.
        entry.actor.scale = [1, 0];
        entry.actor.emit("notify::scale-x");
        assert.equal(border.visibleFlag, false);
        assert.equal(border.showCalls, 0);
        assert.ok(entry.actor.handlerCount() > 0);

        entry.actor.scale = [1, 1];
        entry.actor.emit("notify::scale-y");
        assert.equal(border.visibleFlag, true);
        assert.equal(border.showCalls, 1);
        assert.deepEqual(border.pos, [94, 94]);
        assert.deepEqual(border.scaleV, [1, 1]);
        assert.ok(harness.group.childrenArr.indexOf(border) > harness.group.childrenArr.indexOf(entry.actor));
    });

    it("waits at zero height alone and promotes on the y notification without a new accept", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        entry.actor.scale = [1, 0];
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        const border = harness.overlay("border");
        entry.actor.scale = [1, 1];
        entry.actor.emit("notify::scale-y");
        assert.equal(border.visibleFlag, true);
        assert.deepEqual(border.scaleV, [1, 1]);
    });

    it("does not wait at a negative or otherwise unreadable transform", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        entry.actor.scale = [-1, 0];
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        assert.equal(entry.window.handlerCount(), 0);
        assert.equal(entry.actor.handlerCount(), 0);

        entry.actor.scale = [0, 0];
        entry.actor.translationThrows = true;
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        assert.equal(entry.window.handlerCount(), 0);
        assert.equal(entry.actor.handlerCount(), 0);

        // No resurrection from the dead anchor; a fresh accept recovers.
        entry.actor.translationThrows = false;
        entry.actor.scale = [1, 1];
        entry.actor.emit("notify::scale-x");
        assert.equal(harness.overlay("border").visibleFlag, false);
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
    });

    it("fails closed instead of waiting at zero scale with unreadable allocation or unknown pivot", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        const borderless = (): void => {
            assert.equal(entry.window.handlerCount(), 0);
            assert.equal(entry.actor.handlerCount(), 0);
            assert.equal(harness.overlay("border").visibleFlag, false);
            assert.equal(harness.overlay("border").showCalls, 0);
        };

        // Zero is a non-unit scale: an unreadable allocation is
        // invalid geometry, not an otherwise-valid wait.
        entry.actor.scale = [0, 0];
        entry.actor.allocationKnown = false;
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        borderless();
        entry.actor.allocationKnown = true;
        entry.actor.emit("notify::scale-x");
        borderless();

        // Unknown pivot (no getter, no pivot properties) under a
        // zero axis likewise fails closed rather than waiting.
        entry.actor.scale = [0, 1];
        const actorProps = entry.actor as unknown as Record<string, unknown>;
        actorProps.get_pivot_point = undefined;
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        borderless();

        // Recovery is a fresh evaluation once the transform is
        // readable again, not a resurrection of a wait.
        delete actorProps.get_pivot_point;
        entry.actor.scale = [1, 1];
        assert.equal(harness.renderer.restack().borderShown, true);
    });

    it("keeps the exact anchor connected through still-zero frames, restack, and promotion", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        entry.actor.scale = [0, 0];
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        const border = harness.overlay("border");
        const anchorCounts = (): readonly [number, number, number, number] => [
            entry.window.connectCalls,
            entry.window.disconnectCalls,
            entry.actor.connectCalls,
            entry.actor.disconnectCalls,
        ];
        const settled = anchorCounts();
        assert.equal(entry.window.handlerCount(), 3);
        assert.equal(entry.actor.handlerCount(), 10);

        // Still-zero frame signals and a restack re-evaluate
        // without disconnecting/reconnecting the same anchor.
        entry.actor.scale = [1, 0];
        entry.actor.emit("notify::scale-x");
        entry.window.emit("position-changed");
        assert.equal(harness.renderer.restack().borderShown, false);
        assert.deepEqual(anchorCounts(), settled);
        assert.equal(border.visibleFlag, false);

        // Promotion on the same anchor: still no reconnect churn.
        entry.actor.scale = [1, 1];
        entry.actor.emit("notify::scale-y");
        assert.equal(border.visibleFlag, true);
        assert.deepEqual(anchorCounts(), settled);

        // Dropping back to zero mid-animation and re-promoting
        // also keeps the same connections.
        entry.actor.scale = [0, 1];
        entry.actor.emit("notify::scale-x");
        assert.equal(border.visibleFlag, false);
        assert.deepEqual(anchorCounts(), settled);
        entry.actor.scale = [1, 1];
        entry.actor.emit("notify::scale-x");
        assert.equal(border.visibleFlag, true);
        assert.deepEqual(anchorCounts(), settled);
    });

    it("does not substitute a different exact join at zero-scale promotion", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        const substitute = harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 });
        entry.actor.scale = [0, 0];
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        const border = harness.overlay("border");

        // The token now resolves to a different exact
        // window/actor and the anchored actor recovers: promotion
        // must fail closed, not pin/show above the substitute.
        harness.currentHook = () => substitute;
        entry.actor.scale = [1, 1];
        entry.actor.emit("notify::scale-x");
        assert.equal(border.visibleFlag, false);
        assert.equal(border.showCalls, 0);
        assert.equal(entry.window.handlerCount(), 0);
        assert.equal(entry.actor.handlerCount(), 0);
        assert.equal(substitute.window.handlerCount(), 0);
        assert.equal(substitute.actor.handlerCount(), 0);

        // A fresh accept on the original join recovers normally.
        harness.currentHook = null;
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        assert.equal(border.visibleFlag, true);
    });

    it("enters the wait when a shown border's scale drops to zero, then promotes on recovery", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        const border = harness.overlay("border");
        entry.actor.scale = [0, 1];
        entry.actor.emit("notify::scale-x");
        assert.equal(border.visibleFlag, false);
        assert.ok(entry.actor.handlerCount() > 0);
        entry.actor.scale = [1, 1];
        entry.actor.emit("notify::scale-x");
        assert.equal(border.visibleFlag, true);
        assert.deepEqual(border.scaleV, [1, 1]);
    });

    it("re-proves style, paint gate, and z-order at promotion after frame movement while waiting", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        const entryB = harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 });
        entry.actor.scale = [0, 0];
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        const border = harness.overlay("border");
        assert.deepEqual(harness.borderStyles, []);

        // Frame settles while waiting; x/y allocation signals keep arriving.
        entry.window.frame = { x: 150, y: 120, width: 700, height: 500 };
        entry.window.emit("position-changed");
        entry.actor.emit("notify::x");
        entry.actor.emit("notify::y");
        assert.equal(border.visibleFlag, false);
        assert.deepEqual(border.pos, [144, 114]);

        // Another actor rises above the subject while waiting, and the
        // stage scale (a border style input) moves.
        harness.group.set_child_above_sibling(entryB.actor, entry.actor);
        harness.borderScale = 2;
        entry.actor.scale = [1, 1];
        entry.actor.emit("notify::scale-x");
        assert.equal(border.visibleFlag, true);
        assert.deepEqual(border.pos, [144, 114]);
        assert.deepEqual(border.size, [712, 512]);
        assert.deepEqual(harness.borderStyles, [{ width: 6, radius: 4, scaleFactor: 2 }]);
        assert.equal(
            harness.group.childrenArr.indexOf(border),
            harness.group.childrenArr.indexOf(entry.actor) + 1,
        );
    });

    it("does not promote while waiting if a safety gate has since closed", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        entry.actor.scale = [0, 0];
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        const border = harness.overlay("border");
        harness.overview = true;
        entry.actor.scale = [1, 1];
        entry.actor.emit("notify::scale-x");
        assert.equal(border.visibleFlag, false);
        assert.equal(entry.actor.handlerCount(), 0);
        harness.overview = false;
        assert.equal(harness.renderer.restack().borderShown, true);
    });

    it("stays waiting across restack and restyle, and promotes afterwards", () => {
        const harness = makeHarness({ kindStyles: { border: "#111111" } });
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        entry.actor.scale = [0, 0];
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        const border = harness.overlay("border");
        assert.equal(harness.renderer.restack().borderShown, false);
        assert.ok(entry.actor.handlerCount() > 0);
        harness.kindStyles.border = "#222222";
        harness.renderer.restyle();
        assert.equal(border.visibleFlag, false);
        assert.ok(entry.actor.handlerCount() > 0);
        entry.actor.scale = [1, 1];
        entry.actor.emit("notify::scale-y");
        assert.equal(border.visibleFlag, true);
    });

    it("focus loss while waiting tears the anchor down and scale recovery cannot resurrect it", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        entry.actor.scale = [0, 0];
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        const border = harness.overlay("border");
        const lost = harness.renderer.accept(acceptInput(projection({ border: hiddenBorder(), foreground: "" })));
        assert.equal(lost.borderShown, false);
        assert.equal(entry.window.handlerCount(), 0);
        assert.equal(entry.actor.handlerCount(), 0);
        entry.actor.scale = [1, 1];
        entry.actor.emit("notify::scale-x");
        assert.equal(border.visibleFlag, false);
        assert.equal(border.showCalls, 0);
    });

    it("notifies once when a shown border is refused on a frame signal, with the actual check", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        harness.setCanPaintBorder("out-1", false);
        entry.window.emit("position-changed");
        assert.deepEqual(harness.borderHiddenReasons, ["output-unpaintable"]);
        // Anchor torn down: further frame signals stay inert.
        entry.window.emit("position-changed");
        assert.deepEqual(harness.borderHiddenReasons, ["output-unpaintable"]);
    });

    it("notifies terminal-fence when a shown border's window unmanages", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        entry.window.emit("unmanaging");
        assert.deepEqual(harness.borderHiddenReasons, ["terminal-fence"]);
        entry.window.emit("unmanaging");
        assert.deepEqual(harness.borderHiddenReasons, ["terminal-fence"]);
    });

    it("notifies zero-scale disappearance and shown again on frame-signal promotion", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        // The initial accept is itself a hidden->shown transition.
        assert.deepEqual(harness.borderShownNotifications, ["shown"]);
        harness.borderShownNotifications.length = 0;
        const border = harness.overlay("border");
        entry.actor.scale = [0, 0];
        entry.actor.emit("notify::scale-x");
        assert.equal(border.visibleFlag, false);
        assert.deepEqual(harness.borderHiddenReasons, ["zero-scale"]);
        assert.deepEqual(harness.borderShownNotifications, []);
        entry.actor.scale = [1, 1];
        entry.actor.emit("notify::scale-y");
        assert.equal(border.visibleFlag, true);
        assert.deepEqual(harness.borderShownNotifications, ["shown"]);
        // A later collapse is a fresh disappearance, reported again.
        entry.actor.scale = [0, 1];
        entry.actor.emit("notify::scale-x");
        assert.deepEqual(harness.borderHiddenReasons, ["zero-scale", "zero-scale"]);
    });

    it("restyle with an unreadable border colour refuses as restyle-failed", () => {
        const harness = makeHarness();
        harness.addWindow("win-a", "out-1", FRAME_A);
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        harness.kindStyleThrows.border = true;
        const result = harness.renderer.restyle();
        assert.equal(result.borderShown, false);
        assert.equal(result.borderRefusal, "restyle-failed");
        assert.deepEqual(harness.borderHiddenReasons, ["restyle-failed"]);
    });

    it("close while waiting fences the anchor so restack cannot promote it", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        entry.actor.scale = [0, 0];
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        const border = harness.overlay("border");
        entry.window.emit("unmanaging");
        assert.equal(entry.window.handlerCount(), 0);
        assert.equal(entry.actor.handlerCount(), 0);
        entry.actor.scale = [1, 1];
        assert.equal(harness.renderer.restack().borderShown, false);
        assert.equal(border.visibleFlag, false);
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
    });

    it("invalidate, hideRetired, and destroy while waiting all stop any later promotion", () => {
        for (const route of ["invalidate", "hideRetired", "destroy"] as const) {
            const harness = makeHarness();
            const entry = harness.addWindow("win-a", "out-1", FRAME_A);
            entry.actor.scale = [0, 0];
            const input = acceptInput(projection({}));
            assert.equal(harness.renderer.accept(input).borderShown, false);
            const border = harness.overlay("border");
            if (route === "invalidate") {
                harness.renderer.invalidate();
            } else if (route === "hideRetired") {
                harness.renderer.hideRetired(input, ["border"]);
            } else {
                harness.renderer.destroy();
            }
            assert.equal(entry.window.handlerCount(), 0, route);
            assert.equal(entry.actor.handlerCount(), 0, route);
            entry.actor.scale = [1, 1];
            entry.actor.emit("notify::scale-x");
            entry.window.emit("position-changed");
            assert.equal(border.visibleFlag, false, route);
            assert.equal(border.showCalls, 0, route);
            // hideRetired is a transient hide on a retained input, so
            // an explicit restack may re-show; invalidate/destroy may not.
            if (route !== "hideRetired") {
                assert.equal(harness.renderer.restack().borderShown, false, route);
            }
        }
    });

    it("fails closed when a present transform getter throws or is nonfinite without property proof", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);

        entry.actor.translationThrows = true;
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        assert.equal(harness.overlay("border").visibleFlag, false);

        entry.actor.translationThrows = false;
        entry.actor.scale = [Number.NaN, 1];
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        assert.equal(harness.overlay("border").visibleFlag, false);

        entry.actor.scale = [1, 1];
        entry.actor.scaleThrows = true;
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);

        entry.actor.scaleThrows = false;
        entry.actor.pivotKnown = false;
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);

        // A throwing property read is no proof either, and must not escape.
        entry.actor.pivotKnown = true;
        entry.actor.translationThrows = true;
        const throwingProps = entry.actor as unknown as Record<string, number | undefined>;
        throwingProps["translation_y"] = 3;
        Object.defineProperty(entry.actor, "translation_x", {
            configurable: true,
            get(): number {
                throw new Error("translation_x unreadable");
            },
        });
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        Object.defineProperty(entry.actor, "translation_x", {
            configurable: true, writable: true, enumerable: true, value: undefined,
        });
        entry.actor.translationThrows = false;
        throwingProps["translation_y"] = undefined;

        const recovered = harness.renderer.accept(acceptInput(projection({})));
        assert.equal(recovered.borderShown, true);
        assert.equal(harness.overlay("border").visibleFlag, true);
    });

    it("uses valid native properties when a present getter throws and retains frame-only identity without any surface", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);

        const props = entry.actor as unknown as Record<string, number | undefined>;
        entry.actor.translationThrows = true;
        props["translation_x"] = 7;
        props["translation_y"] = -3;
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        const border = harness.overlay("border");
        assert.deepEqual(border.trans, [7, -3, 0]);
        assert.deepEqual(border.scaleV, [1, 1]);

        // A valid getter result wins over stale properties (no read on the hot path).
        entry.actor.translationThrows = false;
        entry.actor.translation = [4, 5];
        entry.actor.scaleThrows = true;
        props["scale_x"] = 1;
        props["scale_y"] = 1;
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        assert.deepEqual(border.trans, [4, 5, 0]);
        assert.deepEqual(border.scaleV, [1, 1]);

        entry.actor.scaleThrows = false;
        entry.actor.pivotKnown = false;
        props["pivot_point_x"] = 0;
        props["pivot_point_y"] = 0;
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);

        // No usable surface for any component: frame-only identity fallback.
        const actorRecord = entry.actor as unknown as Record<string, unknown>;
        actorRecord["get_translation"] = undefined;
        actorRecord["get_scale"] = undefined;
        actorRecord["get_pivot_point"] = undefined;
        props["translation_x"] = undefined;
        props["translation_y"] = undefined;
        props["scale_x"] = undefined;
        props["scale_y"] = undefined;
        props["pivot_point_x"] = undefined;
        props["pivot_point_y"] = undefined;
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        assert.deepEqual(border.pos, [94, 94]);
        assert.deepEqual(border.size, [812, 612]);
        assert.deepEqual(border.trans, [0, 0, 0]);
        assert.deepEqual(border.scaleV, [1, 1]);
        assert.equal(entry.actor.positionReads, 0);
        assert.equal(entry.actor.sizeReads, 0);
    });

    it("enforces exact foreground joins and safety gates, recovering transiently without latching", () => {
        const harness = makeHarness();
        const entryA = harness.addWindow("win-a", "out-1", FRAME_A);
        const entryX = harness.addWindow("win-x", "out-1", { x: 0, y: 0, width: 100, height: 100 });

        const badWitness = harness.renderer.accept(
            acceptInput(projection({ border: borderDescriptor({ witness: { win: "win-a", obs: "1", frame: [0, 0, 1, 1], foreground: "win-x" } }) })),
        );
        assert.equal(badWitness.borderShown, false);

        const badSubject = harness.renderer.accept(
            acceptInput(projection({ border: borderDescriptor({ subject: "win-x" }) })),
        );
        assert.equal(badSubject.borderShown, false);

        // Foreground and subject resolutions for the same token
        // must agree on the exact window/actor objects within one
        // accept: a join that flips between calls fails closed
        // instead of painting above the wrong window.
        let calls = 0;
        harness.currentHook = (win: string): LiveWindowJoin | null | undefined => {
            if (win !== "win-a") {
                return undefined;
            }
            calls += 1;
            return calls === 1 ? entryX : undefined;
        };
        const mismatched = harness.renderer.accept(acceptInput(projection({})));
        assert.equal(mismatched.borderShown, false);
        harness.currentHook = null;

        harness.tokens.delete("win-a");
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        harness.tokens.set("win-a", entryA);

        entryA.window.fullscreenFlag = true;
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        entryA.window.fullscreenFlag = false;

        harness.overview = true;
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, false);
        harness.overview = false;
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
    });

    it("disconnects the old anchor on re-anchor and ignores its later movement", () => {
        const harness = makeHarness();
        const entryA = harness.addWindow("win-a", "out-1", FRAME_A);
        const entryB = harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 });
        harness.renderer.accept(acceptInput(projection({})));
        const border = harness.overlay("border");
        assert.ok(entryA.window.handlerCount() > 0);

        const reanchored = harness.renderer.accept(
            acceptInput(
                projection({
                    foreground: "win-b",
                    border: borderDescriptor({
                        subject: "win-b",
                        witness: { win: "win-b", obs: "2", frame: [0, 0, 1, 1], foreground: "win-b" },
                    }),
                }),
            ),
        );
        assert.equal(reanchored.borderShown, true);
        assert.equal(entryA.window.handlerCount(), 0);
        assert.equal(entryA.actor.handlerCount(), 0);
        assert.ok(entryB.window.handlerCount() > 0);
        assert.deepEqual(border.pos, [294, 294]);

        entryA.window.frame = { x: 0, y: 0, width: 50, height: 50 };
        entryA.window.emit("position-changed");
        assert.deepEqual(border.pos, [294, 294]);
    });

    it("F13: adjacent sibling proof tracks geometry synchronously with zero whole-list reads", () => {
        const harness = makeHarness();
        const entryA = harness.addWindow("win-a", "out-1", FRAME_A);
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        const border = harness.overlay("border");

        harness.group.getChildrenCalls = 0;
        harness.group.previousSiblingCalls = 0;
        entryA.window.frame = { x: 150, y: 120, width: 700, height: 500 };
        entryA.window.emit("position-changed");
        assert.equal(border.visibleFlag, true);
        assert.deepEqual(border.pos, [144, 114]);
        assert.equal(harness.group.getChildrenCalls, 0);
        assert.equal(harness.group.previousSiblingCalls, 1);
    });

    it("F13: intervening covering actor hides synchronously; restack re-pins directly above the subject", () => {
        const harness = makeHarness();
        const entryA = harness.addWindow("win-a", "out-1", FRAME_A);
        const entryB = harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 });
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        const border = harness.overlay("border");
        assert.deepEqual(border.pos, [94, 94]);

        // Unannounced between geometry signals: B is raised directly
        // above the subject, between subject and border, covering it.
        harness.group.set_child_above_sibling(entryB.actor, entryA.actor);
        entryA.window.frame = { x: 150, y: 120, width: 700, height: 500 };
        harness.group.getChildrenCalls = 0;
        harness.group.previousSiblingCalls = 0;
        entryA.window.emit("position-changed");
        assert.equal(border.visibleFlag, false);
        assert.deepEqual(border.pos, [94, 94]);
        assert.equal(harness.group.getChildrenCalls, 0);
        assert.equal(harness.group.previousSiblingCalls, 1);
        assert.equal(entryA.window.handlerCount(), 0);
        assert.equal(entryA.actor.handlerCount(), 0);

        // Restack re-pins directly above the subject (not merely
        // somewhere above it) and lands the live frame.
        const recovered = harness.renderer.restack();
        assert.equal(recovered.borderShown, true);
        assert.deepEqual(border.pos, [144, 114]);
        assert.equal(
            harness.group.childrenArr.indexOf(border),
            harness.group.childrenArr.indexOf(entryA.actor) + 1,
        );

        // Subject raised above the border likewise hides on signal.
        harness.group.moveToTop(entryA.actor);
        entryA.window.frame = { x: 160, y: 130, width: 700, height: 500 };
        entryA.window.emit("position-changed");
        assert.equal(border.visibleFlag, false);
        assert.deepEqual(border.pos, [144, 114]);
        assert.equal(harness.renderer.restack().borderShown, true);
        assert.equal(
            harness.group.childrenArr.indexOf(border),
            harness.group.childrenArr.indexOf(entryA.actor) + 1,
        );
    });

    it("F13: owned preview between subject and border survives frame signals; a real window either side of it hides", () => {
        const harness = makeHarness();
        // Target below foreground, so the preview lane anchors on the
        // foreground and pins between subject and border.
        harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 });
        const entryA = harness.addWindow("win-a", "out-1", FRAME_A);
        const entryC = harness.addWindow("win-c", "out-1", { x: 100, y: 100, width: 800, height: 600 });
        const accepted = harness.renderer.accept(acceptInput(projection({}), validPreview({ win: "win-b" })));
        assert.equal(accepted.borderShown, true);
        assert.equal(accepted.previewShown, true);
        const border = harness.overlay("border");
        const preview = harness.overlay("preview");
        const children = harness.group.childrenArr;
        assert.equal(children.indexOf(preview), children.indexOf(entryA.actor) + 1);
        assert.equal(children.indexOf(border), children.indexOf(preview) + 1);

        // Frame signal: preview exception costs one extra read, the
        // border tracks synchronously, and no child list is read.
        harness.group.getChildrenCalls = 0;
        harness.group.previousSiblingCalls = 0;
        entryA.window.frame = { x: 150, y: 120, width: 700, height: 500 };
        entryA.window.emit("position-changed");
        assert.equal(border.visibleFlag, true);
        assert.deepEqual(border.pos, [144, 114]);
        assert.equal(harness.group.getChildrenCalls, 0);
        assert.equal(harness.group.previousSiblingCalls, 2);

        // Real window between subject and preview: hide on signal.
        harness.group.set_child_above_sibling(entryC.actor, entryA.actor);
        entryA.window.frame = { x: 160, y: 130, width: 700, height: 500 };
        harness.group.getChildrenCalls = 0;
        harness.group.previousSiblingCalls = 0;
        entryA.window.emit("position-changed");
        assert.equal(border.visibleFlag, false);
        assert.deepEqual(border.pos, [144, 114]);
        assert.equal(harness.group.getChildrenCalls, 0);
        assert.equal(harness.group.previousSiblingCalls, 2);

        // Re-pin both lanes (preview between again), then a real
        // window between preview and border: hide on signal.
        assert.equal(harness.renderer.restack().borderShown, true);
        harness.group.set_child_above_sibling(preview, entryA.actor);
        harness.group.set_child_above_sibling(entryC.actor, preview);
        entryA.window.frame = { x: 170, y: 140, width: 700, height: 500 };
        harness.group.getChildrenCalls = 0;
        harness.group.previousSiblingCalls = 0;
        entryA.window.emit("position-changed");
        assert.equal(border.visibleFlag, false);
        assert.deepEqual(border.pos, [154, 124]);
        assert.equal(harness.group.getChildrenCalls, 0);
        assert.equal(harness.group.previousSiblingCalls, 1);
    });
});

describe("GnomeOverlayRenderer underlay", () => {
    function underlayHarness(mode: "omit" | "flag" | "fn" = "flag"): Harness {
        const harness = makeHarness({ underlayMode: mode });
        harness.addWindow("win-x", "out-1", { x: 0, y: 0, width: 900, height: 700 }, { index: 0 });
        harness.addWindow("win-b", "out-1", { x: 110, y: 110, width: 500, height: 400 }, { index: 1 });
        harness.addWindow("win-a", "out-1", FRAME_A, { index: 2 });
        harness.addWindow("win-c", "out-1", { x: 200, y: 200, width: 300, height: 300 }, { index: 3 });
        return harness;
    }

    it("pins below the lowest visible member with the core outer rect verbatim", () => {
        const harness = underlayHarness();
        harness.underlayAccepted = true;
        const found = foundUnderlay(["win-a", "win-b", "win-c"], [90, 90, 900, 700]);
        const result = harness.renderer.accept(acceptInput(projection({ underlay: found })));
        assert.equal(result.underlayShown, true);
        assert.equal(result.underlayStackingFailed, false);
        assert.deepEqual(result.underlay, found);
        const actor = harness.overlay("underlay");
        assert.deepEqual(actor.pos, [90, 90]);
        assert.deepEqual(actor.size, [900, 700]);
        assert.equal(actor.get_parent(), harness.group);
        const underlayIndex = harness.group.childrenArr.indexOf(actor);
        for (const token of ["win-a", "win-b", "win-c"]) {
            const member = harness.tokens.get(token);
            assert.ok(member !== undefined);
            assert.ok(underlayIndex < harness.group.childrenArr.indexOf(member.actor), `${token} above underlay`);
        }
        // Member frames moved: restack still paints the accepted outer verbatim.
        const entryB = harness.tokens.get("win-b");
        assert.ok(entryB !== undefined);
        entryB.window.frame = { x: 500, y: 500, width: 10, height: 10 };
        const restacked = harness.renderer.restack();
        assert.equal(restacked.underlayShown, true);
        assert.deepEqual(actor.pos, [90, 90]);
        assert.deepEqual(actor.size, [900, 700]);
    });

    it("stays hidden under the monitor-wide gate while the border uses the border gate", () => {
        const harness = underlayHarness();
        harness.underlayAccepted = true;
        harness.setCanPaint("out-1", false);
        harness.setCanPaintBorder("out-1", true);
        const found = foundUnderlay(["win-a", "win-b"], [90, 90, 900, 700]);
        const result = harness.renderer.accept(acceptInput(projection({ underlay: found })));
        assert.equal(result.borderShown, true);
        assert.equal(result.underlayShown, false);
        assert.equal(harness.created.underlay.length, 0);
    });

    it("degrades to unrepresentable under the explicit failed-live-proof host gate, without latching", () => {
        const omitted = underlayHarness("omit");
        const found = foundUnderlay(["win-a", "win-b"], [90, 90, 900, 700]);
        const gated = omitted.renderer.accept(acceptInput(projection({ underlay: found })));
        assert.equal(gated.underlayShown, false);
        assert.equal(gated.borderShown, true);
        assert.equal(gated.underlayStackingFailed, false);
        assert.deepEqual(gated.underlay, { status: "hidden", reason: "unrepresentable", baseRev: "7" });
        assert.equal(omitted.created.underlay.length, 0);

        const flagged = underlayHarness("fn");
        assert.equal(flagged.renderer.accept(acceptInput(projection({ underlay: found }))).underlayShown, false);
        flagged.underlayAccepted = true;
        const proven = flagged.renderer.accept(acceptInput(projection({ underlay: found })));
        assert.equal(proven.underlayShown, true);
        assert.deepEqual(proven.underlay, found);
    });

    it("reports actual stacking failure separately and recovers per-capture on restack", () => {
        const harness = underlayHarness();
        harness.underlayAccepted = true;
        const found = foundUnderlay(["win-a", "win-b"], [90, 90, 900, 700]);
        assert.equal(harness.renderer.accept(acceptInput(projection({ underlay: found }))).underlayShown, true);

        harness.group.moveToTop(harness.overlay("underlay"));
        harness.group.failBelowPin = true;
        const failed = harness.renderer.restack();
        assert.equal(failed.underlayShown, false);
        assert.equal(failed.underlayStackingFailed, true);
        assert.deepEqual(failed.underlay, { status: "hidden", reason: "unrepresentable", baseRev: "7" });
        assert.equal(harness.overlay("underlay").visibleFlag, false);

        harness.group.failBelowPin = false;
        const recovered = harness.renderer.restack();
        assert.equal(recovered.underlayShown, true);
        assert.equal(recovered.underlayStackingFailed, false);
    });

    it("keeps Overview and stale-member hides transient (suspended/pending), never stacking failures", () => {
        const harness = underlayHarness();
        harness.underlayAccepted = true;
        const found = foundUnderlay(["win-a", "win-b"], [90, 90, 900, 700]);
        assert.equal(harness.renderer.accept(acceptInput(projection({ underlay: found }))).underlayShown, true);

        harness.overview = true;
        const overviewHidden = harness.renderer.restack();
        assert.equal(overviewHidden.underlayShown, false);
        assert.equal(overviewHidden.underlayStackingFailed, false);
        assert.deepEqual(overviewHidden.underlay, { status: "hidden", reason: "suspended", baseRev: "7" });
        harness.overview = false;
        assert.equal(harness.renderer.restack().underlayShown, true);

        const entryA = harness.tokens.get("win-a");
        assert.ok(entryA !== undefined);
        harness.tokens.delete("win-a");
        const stale = harness.renderer.restack();
        assert.equal(stale.underlayShown, false);
        assert.equal(stale.underlayStackingFailed, false);
        assert.deepEqual(stale.underlay, { status: "hidden", reason: "pending", baseRev: "7" });
        harness.tokens.set("win-a", entryA);
        assert.equal(harness.renderer.restack().underlayShown, true);
    });

    it("treats a reparented focused actor as stacking failure, then recovers when restored", () => {
        const harness = underlayHarness();
        harness.underlayAccepted = true;
        const found = foundUnderlay(["win-a", "win-b"], [90, 90, 900, 700]);
        harness.renderer.accept(acceptInput(projection({ underlay: found })));
        const entryA = harness.tokens.get("win-a");
        assert.ok(entryA !== undefined);

        harness.otherGroup.attachAt(entryA.actor, 0);
        const displaced = harness.renderer.restack();
        assert.equal(displaced.borderShown, false);
        assert.equal(displaced.underlayShown, false);
        assert.equal(displaced.underlayStackingFailed, true);
        assert.deepEqual(displaced.underlay, { status: "hidden", reason: "unrepresentable", baseRev: "7" });

        harness.group.attachAt(entryA.actor, 2);
        const restored = harness.renderer.restack();
        assert.equal(restored.underlayShown, true);
        assert.equal(restored.borderShown, true);
    });

    it("fails closed on a visible non-focused member reparented out of the group, then recovers", () => {
        const harness = underlayHarness();
        harness.underlayAccepted = true;
        const found = foundUnderlay(["win-a", "win-b"], [90, 90, 900, 700]);
        assert.equal(harness.renderer.accept(acceptInput(projection({ underlay: found }))).underlayShown, true);
        const entryB = harness.tokens.get("win-b");
        assert.ok(entryB !== undefined);

        harness.otherGroup.attachAt(entryB.actor, 0);
        const displaced = harness.renderer.restack();
        assert.equal(displaced.underlayShown, false);
        assert.equal(displaced.underlayStackingFailed, true);
        assert.deepEqual(displaced.underlay, { status: "hidden", reason: "unrepresentable", baseRev: "7" });
        assert.equal(harness.overlay("underlay").visibleFlag, false);
        assert.equal(displaced.borderShown, true);

        harness.group.attachAt(entryB.actor, 1);
        assert.equal(harness.renderer.restack().underlayShown, true);
    });

    it("fails closed as pending (never falsely proven) when a non-focused member join is unreadable", () => {
        const harness = underlayHarness();
        harness.underlayAccepted = true;
        const found = foundUnderlay(["win-a", "win-b"], [90, 90, 900, 700]);
        assert.equal(harness.renderer.accept(acceptInput(projection({ underlay: found }))).underlayShown, true);
        const entryB = harness.tokens.get("win-b");
        assert.ok(entryB !== undefined);
        harness.tokens.delete("win-b");

        const stale = harness.renderer.restack();
        assert.equal(stale.underlayShown, false);
        assert.equal(stale.underlayStackingFailed, false);
        assert.deepEqual(stale.underlay, { status: "hidden", reason: "pending", baseRev: "7" });

        harness.tokens.set("win-b", entryB);
        assert.equal(harness.renderer.restack().underlayShown, true);
    });

    it("skips only positively invisible members, even when reparented out of the group", () => {
        const harness = underlayHarness();
        harness.underlayAccepted = true;
        const found = foundUnderlay(["win-a", "win-b"], [90, 90, 900, 700]);
        assert.equal(harness.renderer.accept(acceptInput(projection({ underlay: found }))).underlayShown, true);
        const entryA = harness.tokens.get("win-a");
        const entryB = harness.tokens.get("win-b");
        assert.ok(entryA !== undefined && entryB !== undefined);

        entryB.actor.visibleFlag = false;
        harness.otherGroup.attachAt(entryB.actor, 0);
        const result = harness.renderer.restack();
        assert.equal(result.underlayShown, true);
        assert.equal(result.underlayStackingFailed, false);
        assert.ok(harness.group.childrenArr.indexOf(harness.overlay("underlay")) < harness.group.childrenArr.indexOf(entryA.actor));
    });

    it("reads window-group children once per underlay pass (plus one post-pin snapshot)", () => {
        const harness = makeHarness();
        harness.underlayAccepted = true;
        harness.addWindow("win-a", "out-1", FRAME_A, { index: 0 });
        harness.addWindow("win-b", "out-1", { x: 200, y: 200, width: 300, height: 300 }, { index: 1 });
        harness.addWindow("win-c", "out-1", { x: 300, y: 300, width: 200, height: 200 }, { index: 2 });
        const found = foundUnderlay(["win-a", "win-b", "win-c"], [90, 90, 900, 700]);
        const input = acceptInput(projection({ border: hiddenBorder(), underlay: found }));

        harness.group.getChildrenCalls = 0;
        assert.equal(harness.renderer.accept(input).underlayShown, true);
        assert.equal(harness.group.getChildrenCalls, 2);

        harness.group.getChildrenCalls = 0;
        assert.equal(harness.renderer.restack().underlayShown, true);
        assert.equal(harness.group.getChildrenCalls, 1);
    });
});

describe("GnomeOverlayRenderer preview and restack", () => {
    it("renders the validated preview verbatim above its insertion neighbor, hiding unproven or gated previews only", () => {
        const harness = makeHarness();
        // Foreground (win-a) sits below the neighbor here, so the
        // neighbor is the higher anchor for the shown preview.
        harness.addWindow("win-a", "out-1", FRAME_A, { index: 0 });
        const entryB = harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 }, { index: 1 });
        const withPreview = harness.renderer.accept(acceptInput(projection({}), validPreview()));
        assert.equal(withPreview.previewShown, true);
        const preview = harness.overlay("preview");
        assert.deepEqual(preview.pos, [120, 130]);
        assert.deepEqual(preview.size, [400, 300]);
        assert.ok(harness.group.childrenArr.indexOf(preview) > harness.group.childrenArr.indexOf(entryB.actor));

        const unproven = harness.renderer.accept(
            acceptInput(projection({}), validPreview({ id: "" })),
        );
        assert.equal(unproven.previewShown, false);
        assert.equal(unproven.borderShown, true);
        assert.equal(preview.visibleFlag, false);

        harness.setCanPaint("out-2", false);
        const gated = harness.renderer.accept(
            acceptInput(projection({}), validPreview({ sourceOut: "out-2", rect: [1, 2, 30, 40] })),
        );
        assert.equal(gated.previewShown, false);
        assert.equal(gated.borderShown, true);

        harness.setCanPaint("out-2", true);
        const crossOutput = acceptInput(projection({}), validPreview({ domainOut: "out-2" }));
        assert.equal(harness.renderer.accept(crossOutput).previewShown, true);
        harness.setCanPaint("out-2", false);
        assert.equal(harness.renderer.restack().previewShown, false);
        assert.equal(preview.visibleFlag, false);
    });

    it("stays hidden on a fullscreen monitor under the monitor-wide gate, same- and cross-output, while the border paints", () => {
        const harness = makeHarness();
        harness.addWindow("win-a", "out-1", FRAME_A, { index: 0 });
        harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 }, { index: 1 });
        harness.setCanPaint("out-1", false);
        harness.setCanPaintBorder("out-1", true);
        const same = harness.renderer.accept(acceptInput(projection({}), validPreview()));
        assert.equal(same.previewShown, false);
        assert.equal(same.borderShown, true);
        // Cross-output: source paintable, domain on the fullscreen
        // monitor (border gate open there too) still hides it.
        harness.setCanPaint("out-1", true);
        harness.setCanPaint("out-2", false);
        harness.setCanPaintBorder("out-2", true);
        const cross = harness.renderer.accept(acceptInput(projection({}), validPreview({ domainOut: "out-2" })));
        assert.equal(cross.previewShown, false);
        assert.equal(cross.borderShown, true);
        assert.equal(harness.created.preview.length, 0);
    });

    it("pins the preview above preview.win when the foreground join is unavailable", () => {
        const harness = makeHarness();
        harness.addWindow("win-a", "out-1", FRAME_A, { index: 0 });
        const entryB = harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 }, { index: 1 });
        harness.tokens.delete("win-a");
        const result = harness.renderer.accept(acceptInput(projection({}), validPreview({ rect: [10, 20, 300, 200] })));
        assert.equal(result.previewShown, true);
        assert.equal(result.borderShown, false);
        assert.deepEqual(harness.overlay("preview").pos, [10, 20]);
        assert.deepEqual(harness.overlay("preview").size, [300, 200]);
        assert.ok(harness.group.childrenArr.indexOf(harness.overlay("preview")) > harness.group.childrenArr.indexOf(entryB.actor));
    });

    it("pins the preview above the higher of a live grouped foreground and its insertion neighbor, in both orders", () => {
        // Foreground higher than the neighbor: above both, on
        // first paint and on retained restack.
        const fgHigh = makeHarness();
        const fgHighNeighbor = fgHigh.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 }, { index: 0 });
        const fgHighForeground = fgHigh.addWindow("win-a", "out-1", FRAME_A, { index: 1 });
        assert.equal(fgHigh.renderer.accept(acceptInput(projection({}), validPreview())).previewShown, true);
        const fgHighPreview = fgHigh.overlay("preview");
        assert.ok(fgHigh.group.childrenArr.indexOf(fgHighPreview) > fgHigh.group.childrenArr.indexOf(fgHighForeground.actor));
        assert.ok(fgHigh.group.childrenArr.indexOf(fgHighPreview) > fgHigh.group.childrenArr.indexOf(fgHighNeighbor.actor));
        assert.equal(fgHigh.renderer.restack().previewShown, true);
        assert.ok(fgHigh.group.childrenArr.indexOf(fgHighPreview) > fgHigh.group.childrenArr.indexOf(fgHighForeground.actor));

        // Neighbor higher than the foreground: above both, with
        // the neighbor as the higher anchor.
        const nbHigh = makeHarness();
        const nbHighForeground = nbHigh.addWindow("win-a", "out-1", FRAME_A, { index: 0 });
        const nbHighNeighbor = nbHigh.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 }, { index: 1 });
        assert.equal(nbHigh.renderer.accept(acceptInput(projection({}), validPreview())).previewShown, true);
        const nbHighPreview = nbHigh.overlay("preview");
        assert.ok(nbHigh.group.childrenArr.indexOf(nbHighPreview) > nbHigh.group.childrenArr.indexOf(nbHighNeighbor.actor));
        assert.ok(nbHigh.group.childrenArr.indexOf(nbHighPreview) > nbHigh.group.childrenArr.indexOf(nbHighForeground.actor));

        // Foreground resolved but outside the group: not a live
        // grouped higher anchor, so the neighbor alone anchors.
        const fgOut = makeHarness();
        const fgOutForeground = fgOut.addWindow("win-a", "out-1", FRAME_A, { index: 0 });
        const fgOutNeighbor = fgOut.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 }, { index: 1 });
        fgOut.otherGroup.attachAt(fgOutForeground.actor, 0);
        assert.equal(fgOut.renderer.accept(acceptInput(projection({}), validPreview())).previewShown, true);
        assert.ok(fgOut.group.childrenArr.indexOf(fgOut.overlay("preview")) > fgOut.group.childrenArr.indexOf(fgOutNeighbor.actor));
    });

    it("rejects the preview when its insertion neighbor is missing, ungrouped, or its join is lost, without falling back to the foreground", () => {
        const harness = makeHarness();
        harness.addWindow("win-a", "out-1", FRAME_A, { index: 0 });
        // Missing neighbor join: the live foreground cannot substitute.
        const missing = harness.renderer.accept(acceptInput(projection({}), validPreview()));
        assert.equal(missing.previewShown, false);
        assert.equal(missing.borderShown, true);
        assert.equal(harness.created.preview.length, 0);

        const entryB = harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 }, { index: 1 });
        const shown = harness.renderer.accept(acceptInput(projection({}), validPreview()));
        assert.equal(shown.previewShown, true);
        assert.equal(shown.borderShown, true);
        const preview = harness.overlay("preview");
        assert.ok(harness.group.childrenArr.indexOf(preview) > harness.group.childrenArr.indexOf(entryB.actor));

        // Join loss hides the retained preview on accept and restack.
        harness.tokens.delete("win-b");
        const lost = harness.renderer.accept(acceptInput(projection({}), validPreview()));
        assert.equal(lost.previewShown, false);
        assert.equal(lost.borderShown, true);
        assert.equal(preview.visibleFlag, false);
        assert.equal(harness.renderer.restack().previewShown, false);
        assert.equal(preview.visibleFlag, false);

        harness.tokens.set("win-b", entryB);
        assert.equal(harness.renderer.accept(acceptInput(projection({}), validPreview())).previewShown, true);
        assert.ok(harness.group.childrenArr.indexOf(preview) > harness.group.childrenArr.indexOf(entryB.actor));

        // A resolved join whose actor is outside the window group
        // is not a proven anchor either.
        harness.otherGroup.attachAt(entryB.actor, 0);
        const ungrouped = harness.renderer.accept(acceptInput(projection({}), validPreview()));
        assert.equal(ungrouped.previewShown, false);
        assert.equal(ungrouped.borderShown, true);
        assert.equal(preview.visibleFlag, false);

        harness.group.attachAt(entryB.actor, 0);
        assert.equal(harness.renderer.accept(acceptInput(projection({}), validPreview())).previewShown, true);
        assert.ok(harness.group.childrenArr.indexOf(preview) > harness.group.childrenArr.indexOf(entryB.actor));
    });

    it("fails the preview closed when it cannot be pinned above its insertion neighbor, then recovers above it", () => {
        const harness = makeHarness();
        harness.addWindow("win-a", "out-1", FRAME_A, { index: 0 });
        const entryB = harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 }, { index: 1 });
        assert.equal(harness.renderer.accept(acceptInput(projection({}), validPreview())).previewShown, true);
        const preview = harness.overlay("preview");

        // Displaced below the neighbor, the retained prove-above
        // fails and the re-pin is refused: hidden, not shown
        // above an unrelated actor.
        harness.group.attachAt(preview, 0);
        harness.group.failAbovePin = true;
        const rejected = harness.renderer.accept(acceptInput(projection({}), validPreview()));
        assert.equal(rejected.previewShown, false);
        assert.equal(rejected.borderShown, true);
        assert.equal(preview.visibleFlag, false);
        assert.ok(harness.group.childrenArr.indexOf(preview) < harness.group.childrenArr.indexOf(entryB.actor));

        harness.group.failAbovePin = false;
        const recovered = harness.renderer.accept(acceptInput(projection({}), validPreview()));
        assert.equal(recovered.previewShown, true);
        assert.equal(preview.visibleFlag, true);
        assert.ok(harness.group.childrenArr.indexOf(preview) > harness.group.childrenArr.indexOf(entryB.actor));
    });

    it("restack verifies placement without stack setters or hide/show when order already satisfies", () => {
        const harness = makeHarness();
        harness.underlayAccepted = true;
        const entryA = harness.addWindow("win-a", "out-1", FRAME_A, { index: 0 });
        harness.addWindow("win-b", "out-1", { x: 200, y: 200, width: 300, height: 300 }, { index: 1 });
        const found = foundUnderlay(["win-a", "win-b"], [90, 90, 900, 700]);
        harness.renderer.accept(acceptInput(projection({ underlay: found }), validPreview()));
        const actors = [harness.overlay("border"), harness.overlay("underlay"), harness.overlay("preview")];
        const pins = harness.group.pinCalls;
        const hideShows = actors.map((actor) => [actor.hideCalls, actor.showCalls]);
        const handlerCounts = [entryA.window.handlerCount(), entryA.actor.handlerCount()];

        const settled = harness.renderer.restack();
        assert.deepEqual([settled.borderShown, settled.underlayShown, settled.previewShown], [true, true, true]);
        assert.equal(harness.group.pinCalls, pins);
        assert.deepEqual(actors.map((actor) => [actor.hideCalls, actor.showCalls]), hideShows);
        assert.deepEqual([entryA.window.handlerCount(), entryA.actor.handlerCount()], handlerCounts);

        // Live frame refresh still happens in place, without churn.
        entryA.window.frame = { x: 400, y: 80, width: 200, height: 200 };
        const moved = harness.renderer.restack();
        assert.equal(moved.borderShown, true);
        assert.deepEqual(harness.overlay("border").pos, [394, 74]);
        assert.equal(harness.group.pinCalls, pins);
        assert.deepEqual(actors.map((actor) => [actor.hideCalls, actor.showCalls]), hideShows);
    });

    it("re-pins displaced border and underlay actors on restack", () => {
        const harness = makeHarness();
        harness.underlayAccepted = true;
        const entryA = harness.addWindow("win-a", "out-1", FRAME_A, { index: 0 });
        harness.addWindow("win-b", "out-1", { x: 200, y: 200, width: 300, height: 300 }, { index: 1 });
        const found = foundUnderlay(["win-a", "win-b"], [90, 90, 900, 700]);
        harness.renderer.accept(acceptInput(projection({ underlay: found }), validPreview()));
        const border = harness.overlay("border");
        const underlay = harness.overlay("underlay");

        harness.group.moveToTop(underlay);
        harness.group.attachAt(border, 0);
        const restacked = harness.renderer.restack();
        assert.equal(restacked.borderShown, true);
        assert.equal(restacked.underlayShown, true);
        assert.ok(harness.group.childrenArr.indexOf(border) > harness.group.childrenArr.indexOf(entryA.actor));
        assert.ok(harness.group.childrenArr.indexOf(underlay) < harness.group.childrenArr.indexOf(entryA.actor));
    });

    it("hides on suspended output and a destroyed group without throwing", () => {
        const harness = makeHarness();
        harness.underlayAccepted = true;
        harness.addWindow("win-a", "out-1", FRAME_A);
        harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 });
        const found = foundUnderlay(["win-a"], [90, 90, 900, 700]);
        const suspended = harness.renderer.accept(acceptInput(projection({ underlay: found }), validPreview(), "out-1"));
        assert.deepEqual([suspended.borderShown, suspended.underlayShown, suspended.previewShown], [false, false, false]);
        assert.equal(suspended.underlayStackingFailed, false);

        const unsuspended = harness.renderer.accept(acceptInput(projection({ underlay: found }), validPreview()));
        assert.equal(unsuspended.underlayShown, true);
        assert.equal(unsuspended.previewShown, true);
        harness.group.getChildrenThrows = true;
        const deadGroupRestack = harness.renderer.restack();
        assert.equal(deadGroupRestack.borderShown, false);
        assert.equal(deadGroupRestack.underlayStackingFailed, true);
    });

    it("keeps the same connections, actors, and stacking across an unchanged covering accept", () => {
        const harness = makeHarness();
        harness.underlayAccepted = true;
        const entryA = harness.addWindow("win-a", "out-1", FRAME_A, { index: 0 });
        harness.addWindow("win-b", "out-1", { x: 200, y: 200, width: 300, height: 300 }, { index: 1 });
        const found = foundUnderlay(["win-a", "win-b"], [90, 90, 900, 700]);
        const input = acceptInput(projection({ underlay: found }), validPreview());
        const first = harness.renderer.accept(input);
        assert.deepEqual([first.borderShown, first.underlayShown, first.previewShown], [true, true, true]);
        const actors = [harness.overlay("border"), harness.overlay("underlay"), harness.overlay("preview")];
        const pins = harness.group.pinCalls;
        const hideShows = actors.map((actor) => [actor.hideCalls, actor.showCalls]);
        const windowHandlers = [entryA.window.handlerCount(), entryA.window.connectCalls, entryA.window.disconnectCalls];
        const actorHandlers = [entryA.actor.handlerCount(), entryA.actor.connectCalls, entryA.actor.disconnectCalls];
        const styles = harness.borderStyles.length;
        const created = [harness.created.border.length, harness.created.underlay.length, harness.created.preview.length];

        const second = harness.renderer.accept(input);
        assert.deepEqual([second.borderShown, second.underlayShown, second.previewShown], [true, true, true]);
        assert.equal(harness.group.pinCalls, pins);
        assert.deepEqual(actors.map((actor) => [actor.hideCalls, actor.showCalls]), hideShows);
        assert.deepEqual([entryA.window.handlerCount(), entryA.window.connectCalls, entryA.window.disconnectCalls], windowHandlers);
        assert.deepEqual([entryA.actor.handlerCount(), entryA.actor.connectCalls, entryA.actor.disconnectCalls], actorHandlers);
        assert.equal(harness.borderStyles.length, styles);
        assert.deepEqual([harness.created.border.length, harness.created.underlay.length, harness.created.preview.length], created);
    });

    it("fences the border anchor on terminal signals so restack cannot rearm before lifecycle markers update", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        const input = acceptInput(projection({}));
        assert.equal(harness.renderer.accept(input).borderShown, true);
        const border = harness.overlay("border");

        entry.window.emit("unmanaging");
        assert.equal(border.visibleFlag, false);
        assert.equal(entry.window.handlerCount(), 0);
        assert.equal(entry.actor.handlerCount(), 0);

        // The join still resolves (native markers lag the terminal
        // signal): restack must not resurrect the fenced anchor.
        const fenced = harness.renderer.restack();
        assert.equal(fenced.borderShown, false);
        assert.equal(border.visibleFlag, false);

        const fresh = harness.renderer.accept(input);
        assert.equal(fresh.borderShown, true);
        assert.equal(entry.window.handlerCount(), 3);
        assert.equal(entry.actor.handlerCount(), 10);
    });

    it("disconnects the border anchor when showing the border actor fails", () => {
        const harness = makeHarness();
        harness.overlayShowThrows = true;
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        const result = harness.renderer.accept(acceptInput(projection({})));
        assert.equal(result.borderShown, false);
        assert.equal(harness.overlay("border").visibleFlag, false);
        // The failed show routes through the same fail() cleanup as
        // every other border failure: no anchor stays connected.
        assert.equal(entry.window.handlerCount(), 0);
        assert.equal(entry.actor.handlerCount(), 0);
    });

    it("hideRetired hides only named kinds and never clears the border terminal fence", () => {
        const harness = makeHarness();
        const entryA = harness.addWindow("win-a", "out-1", FRAME_A, { index: 0 });
        harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 }, { index: 1 });
        const input = acceptInput(projection({}), validPreview());
        const shown = harness.renderer.accept(input);
        assert.deepEqual([shown.borderShown, shown.previewShown], [true, true]);
        const border = harness.overlay("border");
        const preview = harness.overlay("preview");

        // Terminal signal fences the border anchor internally.
        entryA.window.emit("unmanaging");
        assert.equal(border.visibleFlag, false);

        // A hide-only retirement for the preview surface must not
        // re-show the border or clear its fence, even though the
        // retired input still carries the border as visible.
        const retired = harness.renderer.hideRetired(acceptInput(projection({}), null), ["preview"]);
        assert.equal(retired.previewShown, false);
        assert.equal(preview.visibleFlag, false);
        assert.equal(retired.borderShown, false);
        assert.equal(border.visibleFlag, false);

        const restacked = harness.renderer.restack();
        assert.equal(restacked.borderShown, false);
        assert.equal(border.visibleFlag, false);

        // Only a fresh covering accept legitimately clears the fence.
        assert.equal(harness.renderer.accept(input).borderShown, true);
    });

    it("hides promptly on subject visibility and parent changes without fencing restack", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        const border = harness.overlay("border");

        entry.actor.visibleFlag = false;
        entry.actor.emit("notify::visible");
        assert.equal(border.visibleFlag, false);
        assert.equal(entry.window.handlerCount(), 0);
        assert.equal(harness.renderer.restack().borderShown, false);
        assert.equal(border.visibleFlag, false);

        entry.actor.visibleFlag = true;
        assert.equal(harness.renderer.restack().borderShown, true);

        harness.otherGroup.attachAt(entry.actor, 0);
        entry.actor.emit("parent-set");
        assert.equal(border.visibleFlag, false);

        harness.group.attachAt(entry.actor, 0);
        assert.equal(harness.renderer.restack().borderShown, true);
        assert.ok(harness.group.childrenArr.indexOf(border) > harness.group.childrenArr.indexOf(entry.actor));
    });
});

const FIRST_KIND_STYLES = {
    underlay: "background-color: rgba(1, 2, 3, 0.4);",
    preview: "background-color: rgba(4, 5, 6, 0.25);",
} as const;
const SECOND_KIND_STYLES = {
    underlay: "background-color: rgba(7, 8, 9, 0.4);",
    preview: "background-color: rgba(10, 11, 12, 0.25);",
} as const;

function assertStyledBeforeShow(actor: FakeOverlayActor, style: string): void {
    const marker = `style:${style}`;
    const styleIndex = actor.events.lastIndexOf(marker);
    const showIndex = actor.events.lastIndexOf("show");
    assert.ok(styleIndex >= 0, `expected ${marker} in events: ${actor.events.join(", ")}`);
    assert.ok(showIndex > styleIndex, `expected show after ${marker} in events: ${actor.events.join(", ")}`);
    assert.equal(actor.style, style);
}

function assertSingleStyleWrite(actor: FakeOverlayActor, style: string): void {
    const marker = `style:${style}`;
    assert.equal(actor.events.filter((event) => event === marker).length, 1, `events: ${actor.events.join(", ")}`);
}

function makeStyleFixture(): { readonly harness: Harness; readonly input: GnomeOverlayAcceptInput } {
    const harness = makeHarness({ kindStyles: { ...FIRST_KIND_STYLES } });
    harness.underlayAccepted = true;
    harness.addWindow("win-a", "out-1", FRAME_A);
    harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 });
    const input = acceptInput(projection({ underlay: foundUnderlay(["win-a"], [90, 90, 900, 700]) }), validPreview());
    return { harness, input };
}

function shownOf(kind: "underlay" | "preview", result: GnomeOverlayAcceptResult): boolean {
    return kind === "underlay" ? result.underlayShown : result.previewShown;
}

function otherShownOf(kind: "underlay" | "preview", result: GnomeOverlayAcceptResult): boolean {
    return kind === "underlay" ? result.previewShown : result.underlayShown;
}

function armStyleThrow(
    harness: Harness,
    kind: "underlay" | "preview",
    mode: "kindStyle" | "set_style",
    actor: FakeOverlayActor | null,
    on: boolean,
): void {
    if (mode === "kindStyle") {
        harness.kindStyleThrows[kind] = on;
    } else if (actor !== null) {
        actor.styleThrows = on;
    }
}

// Shown fast path: a throwing style read/write on a covering
// accept must fail this kind closed (hidden, old style kept),
// never fall through to the full path and re-show unstyled
// or stale. Recovery re-styles exactly once before show.
function exerciseFastPathStyleThrow(kind: "underlay" | "preview", mode: "kindStyle" | "set_style"): void {
    const { harness, input } = makeStyleFixture();
    assert.equal(shownOf(kind, harness.renderer.accept(input)), true);
    const actor = harness.overlay(kind);
    assert.equal(actor.style, FIRST_KIND_STYLES[kind]);

    harness.kindStyles = { border: null, underlay: SECOND_KIND_STYLES.underlay, preview: SECOND_KIND_STYLES.preview };
    armStyleThrow(harness, kind, mode, actor, true);
    const thrown = harness.renderer.accept(input);
    assert.equal(shownOf(kind, thrown), false);
    assert.equal(otherShownOf(kind, thrown), true);
    assert.equal(actor.visibleFlag, false);
    assert.equal(actor.style, FIRST_KIND_STYLES[kind]);

    armStyleThrow(harness, kind, mode, actor, false);
    const recovered = harness.renderer.accept(input);
    assert.equal(shownOf(kind, recovered), true);
    assertStyledBeforeShow(actor, SECOND_KIND_STYLES[kind]);
    assertSingleStyleWrite(actor, SECOND_KIND_STYLES[kind]);
}

// First creation: the creation accept and a subsequent accept
// both fail closed while the throw persists (no unstyled show
// from the cached actor), then recover once styling succeeds.
function exerciseFirstCreationStyleThrow(kind: "underlay" | "preview", mode: "kindStyle" | "set_style"): void {
    const { harness, input } = makeStyleFixture();
    if (mode === "kindStyle") {
        harness.kindStyleThrows[kind] = true;
    } else {
        harness.styleThrowsOnCreate[kind] = true;
    }
    const first = harness.renderer.accept(input);
    assert.equal(shownOf(kind, first), false);
    assert.equal(otherShownOf(kind, first), true);
    const actor = harness.overlay(kind);
    assert.equal(actor.style, null);
    assert.equal(actor.visibleFlag, false);

    const again = harness.renderer.accept(input);
    assert.equal(shownOf(kind, again), false);
    assert.equal(actor.visibleFlag, false);
    assert.equal(actor.style, null);

    armStyleThrow(harness, kind, mode, actor, false);
    const recovered = harness.renderer.accept(input);
    assert.equal(shownOf(kind, recovered), true);
    assertStyledBeforeShow(actor, FIRST_KIND_STYLES[kind]);
    assertSingleStyleWrite(actor, FIRST_KIND_STYLES[kind]);
}

function exerciseHiddenReshow(route: "invalidate" | "hideRetired" | "preview-disable"): void {
    const { harness, input } = makeStyleFixture();
    const first = harness.renderer.accept(input);
    assert.deepEqual([first.underlayShown, first.previewShown], [true, true]);
    const underlay = harness.overlay("underlay");
    const preview = harness.overlay("preview");
    assert.equal(underlay.style, FIRST_KIND_STYLES.underlay);
    assert.equal(preview.style, FIRST_KIND_STYLES.preview);

    // Colour changes land while the preview (and, except on the
    // preview-disable route, the underlay) is hidden: the next
    // accept must restyle the cached actors before re-showing
    // them, never paint the stale style. Preview disable retires
    // only the preview lane, so its underlay is restyled in
    // place by the next accept instead of re-shown.
    switch (route) {
        case "invalidate":
            harness.renderer.invalidate();
            break;
        case "hideRetired":
            // Fullscreen hide-only retirement.
            harness.renderer.hideRetired(input, ["underlay", "preview"]);
            break;
        case "preview-disable":
            harness.previewEnabled = false;
            harness.renderer.restyle();
            break;
    }
    const underlayHidden = route !== "preview-disable";
    assert.equal(underlay.visibleFlag, !underlayHidden);
    assert.equal(preview.visibleFlag, false);
    harness.kindStyles = { border: null, underlay: SECOND_KIND_STYLES.underlay, preview: SECOND_KIND_STYLES.preview };
    harness.previewEnabled = true;

    const again = harness.renderer.accept(input);
    assert.equal(again.underlayShown, true);
    assert.equal(again.previewShown, true);
    assert.equal(harness.created.underlay.length, 1);
    assert.equal(harness.created.preview.length, 1);
    if (underlayHidden) {
        assertStyledBeforeShow(underlay, SECOND_KIND_STYLES.underlay);
    }
    assert.equal(underlay.style, SECOND_KIND_STYLES.underlay);
    assertSingleStyleWrite(underlay, SECOND_KIND_STYLES.underlay);
    assertStyledBeforeShow(preview, SECOND_KIND_STYLES.preview);
    assertSingleStyleWrite(preview, SECOND_KIND_STYLES.preview);
}

describe("GnomeOverlayRenderer lifecycle", () => {
    it("strict-hides and fences on invalidate; restack cannot resurrect, fresh accept can", () => {
        const harness = makeHarness();
        harness.underlayAccepted = true;
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 });
        const found = foundUnderlay(["win-a"], [90, 90, 900, 700]);
        harness.renderer.accept(acceptInput(projection({ underlay: found }), validPreview()));
        const border = harness.overlay("border");
        const underlay = harness.overlay("underlay");
        const preview = harness.overlay("preview");
        const showsBefore = border.showCalls + underlay.showCalls + preview.showCalls;

        harness.renderer.invalidate();
        for (const actor of [border, underlay, preview]) {
            assert.equal(actor.visibleFlag, false);
            assert.equal(actor.opacity, 255);
            assert.ok(actor.hideCalls > 0);
        }
        assert.equal(entry.window.handlerCount(), 0);
        assert.equal(entry.actor.handlerCount(), 0);
        assert.deepEqual(harness.renderer.restack().underlay, { status: "hidden", reason: "suspended", baseRev: "7" });

        entry.window.frame = { x: 0, y: 0, width: 10, height: 10 };
        entry.window.emit("position-changed");
        const fenced = harness.renderer.restack();
        assert.deepEqual([fenced.borderShown, fenced.underlayShown, fenced.previewShown], [false, false, false]);
        assert.equal(border.showCalls + underlay.showCalls + preview.showCalls, showsBefore);

        const fresh = harness.renderer.accept(acceptInput(projection({ underlay: found }), validPreview()));
        assert.equal(fresh.borderShown, true);
        assert.equal(harness.created.border.length, 1);
    });

    it("reallocates after external actor destruction and handles parent destruction on signals", () => {
        const harness = makeHarness();
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        harness.renderer.accept(acceptInput(projection({})));
        const first = harness.overlay("border");
        first.destroy();
        entry.window.emit("position-changed");
        assert.equal(first.visibleFlag, false);

        const restacked = harness.renderer.restack();
        assert.equal(restacked.borderShown, true);
        assert.equal(harness.created.border.length, 2);
        assert.notEqual(harness.overlay("border"), first);

        entry.actor.destroyWindowActor();
        // The WindowActor destroy signal itself strict-hides.
        assert.equal(harness.overlay("border").visibleFlag, false);
        entry.window.emit("position-changed");
        assert.equal(entry.window.handlerCount(), 0);
    });

    it("F16.2: external border destroy synchronously detaches all anchor signals and resets the style key", () => {
        const harness = makeHarness({ kindStyles: { border: "#111111" } });
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        const first = harness.overlay("border");
        assert.deepEqual(harness.borderStyles, [{ width: 6, radius: 4, scaleFactor: 1 }]);
        assert.equal(entry.window.handlerCount(), 3);
        assert.equal(entry.actor.handlerCount(), 10);

        // External destroy: every anchor signal is gone in the
        // same synchronous dispatch, before any later signal.
        first.destroy();
        assert.equal(entry.window.handlerCount(), 0);
        assert.equal(entry.actor.handlerCount(), 0);
        assert.equal(first.visibleFlag, false);

        entry.window.frame = { x: 150, y: 120, width: 700, height: 500 };
        entry.window.emit("position-changed");
        assert.equal(first.visibleFlag, false);
        assert.deepEqual(first.pos, [94, 94]);

        // The replacement actor carries no style yet: even with
        // unchanged style inputs it is styled on restack.
        const restacked = harness.renderer.restack();
        assert.equal(restacked.borderShown, true);
        assert.equal(harness.created.border.length, 2);
        assert.notEqual(harness.overlay("border"), first);
        assert.deepEqual(harness.overlay("border").pos, [144, 114]);
        assert.equal(harness.borderStyles.length, 2);
        assert.deepEqual(harness.borderStyles.at(-1), { width: 6, radius: 4, scaleFactor: 1 });
    });

    it("restyle repaints stored kind styles in place without a new accept", () => {
        const harness = makeHarness({
            kindStyles: {
                underlay: "background-color: rgba(1, 2, 3, 0.4);",
                preview: "background-color: rgba(4, 5, 6, 0.25);",
            },
        });
        harness.underlayAccepted = true;
        harness.addWindow("win-a", "out-1", FRAME_A);
        harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 });
        const found = foundUnderlay(["win-a"], [90, 90, 900, 700]);
        const accepted = harness.renderer.accept(acceptInput(projection({ underlay: found }), validPreview()));
        assert.equal(accepted.underlayShown, true);
        assert.equal(accepted.previewShown, true);
        const underlay = harness.overlay("underlay");
        const preview = harness.overlay("preview");
        assert.equal(underlay.style, "background-color: rgba(1, 2, 3, 0.4);");
        assert.equal(preview.style, "background-color: rgba(4, 5, 6, 0.25);");

        harness.kindStyles = {
            border: null,
            underlay: "background-color: rgba(7, 8, 9, 0.4);",
            preview: "background-color: rgba(10, 11, 12, 0.25);",
        };
        const restyled = harness.renderer.restyle();
        assert.equal(restyled.underlayShown, true);
        assert.equal(restyled.previewShown, true);
        assert.equal(underlay.style, "background-color: rgba(7, 8, 9, 0.4);");
        assert.equal(preview.style, "background-color: rgba(10, 11, 12, 0.25);");
        assert.equal(underlay.visibleFlag, true);
        assert.equal(preview.visibleFlag, true);

        // Unchanged styles are not re-pushed.
        const underlayCalls = underlay.styleCalls;
        const previewCalls = preview.styleCalls;
        harness.renderer.restyle();
        assert.equal(underlay.styleCalls, underlayCalls);
        assert.equal(preview.styleCalls, previewCalls);
    });

    it("previewEnabled gates at evaluate; paint-only restyle never shows; disable retires only the preview lane", () => {
        const harness = makeHarness({ previewEnabled: false });
        harness.underlayAccepted = true;
        harness.addWindow("win-a", "out-1", FRAME_A);
        harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 });
        const found = foundUnderlay(["win-a"], [90, 90, 900, 700]);
        const input = acceptInput(projection({ underlay: found }), validPreview());
        const accepted = harness.renderer.accept(input);
        assert.equal(accepted.previewShown, false);
        assert.equal(accepted.borderShown, true);
        assert.equal(accepted.underlayShown, true);
        assert.equal(harness.created.preview.length, 0);

        // Paint-only restyle after re-enable must not show or
        // allocate the preview: only a fresh accept can.
        harness.previewEnabled = true;
        const restyled = harness.renderer.restyle();
        assert.equal(restyled.previewShown, false);
        assert.equal(restyled.borderShown, true);
        assert.equal(restyled.underlayShown, true);
        assert.equal(harness.created.preview.length, 0);

        const shown = harness.renderer.accept(input);
        assert.equal(shown.previewShown, true);
        assert.equal(harness.overlay("preview").visibleFlag, true);

        // Disable: restyle retires only the preview; the valid
        // border and underlay keep their paint untouched.
        harness.previewEnabled = false;
        const retired = harness.renderer.restyle();
        assert.equal(retired.previewShown, false);
        assert.equal(retired.borderShown, true);
        assert.equal(retired.underlayShown, true);
        assert.equal(harness.overlay("preview").visibleFlag, false);
        assert.equal(harness.overlay("border").visibleFlag, true);
        assert.equal(harness.overlay("underlay").visibleFlag, true);

        // Re-enable + restyle and re-enable + restack both stay
        // hidden: the retained preview was retired, so no path
        // revives it without a fresh accepted preview.
        harness.previewEnabled = true;
        assert.equal(harness.renderer.restyle().previewShown, false);
        const restacked = harness.renderer.restack();
        assert.equal(restacked.previewShown, false);
        assert.equal(restacked.borderShown, true);
        assert.equal(restacked.underlayShown, true);
        assert.equal(harness.overlay("preview").visibleFlag, false);

        // A fresh accept carrying a preview re-arms the lane.
        const rearmed = harness.renderer.accept(input);
        assert.equal(rearmed.previewShown, true);
        assert.equal(harness.overlay("preview").visibleFlag, true);
    });

    it("border actor never receives the raw border colour as its stylesheet", () => {
        const harness = makeHarness({ kindStyles: { border: "#aabbcc" } });
        harness.addWindow("win-a", "out-1", FRAME_A);
        const accepted = harness.renderer.accept(acceptInput(projection({})));
        assert.equal(accepted.borderShown, true);
        const border = harness.overlay("border");
        // The bare colour is a style key only; the actor style
        // comes solely from the full applyBorderStyle declaration.
        assert.equal(border.styleCalls, 0);
        assert.equal(border.style, null);
        assert.ok(harness.borderStyles.length > 0);
    });

    it("F16.1: keys border style on width, radius, colour and sampled scale only", () => {
        const harness = makeHarness({ kindStyles: { border: "#111111" } });
        harness.borderScale = 1;
        harness.addWindow("win-a", "out-1", FRAME_A);
        harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 });

        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        assert.deepEqual(harness.borderStyles, [{ width: 6, radius: 4, scaleFactor: 1 }]);

        // Covering accept with identical style inputs: no reapply.
        assert.equal(harness.renderer.accept(acceptInput(projection({}))).borderShown, true);
        assert.equal(harness.borderStyles.length, 1);

        // Stage scale change, same subject, no focus change: the
        // paint-only restyle lane reapplies with the new sample.
        harness.borderScale = 2;
        const restyled = harness.renderer.restyle();
        assert.equal(restyled.borderShown, true);
        assert.equal(harness.borderStyles.length, 2);
        assert.deepEqual(harness.borderStyles.at(-1), { width: 6, radius: 4, scaleFactor: 2 });
        // Unchanged inputs again: restyle writes nothing more.
        harness.renderer.restyle();
        assert.equal(harness.borderStyles.length, 2);

        // Subject and outsets change (geometry), style inputs do
        // not: the reused actor keeps its declaration, no reapply.
        const border = harness.overlay("border");
        const onB = harness.renderer.accept(acceptInput(projection({
            foreground: "win-b",
            border: borderDescriptor({
                subject: "win-b",
                outsets: [2, 2, 2, 2],
                witness: { win: "win-b", obs: "2", frame: [0, 0, 1, 1], foreground: "win-b" },
            }),
        })));
        assert.equal(onB.borderShown, true);
        assert.deepEqual(border.pos, [298, 298]);
        assert.equal(harness.borderStyles.length, 2);

        // Width is an actual style input: reapply once, sampled scale.
        const narrower = harness.renderer.accept(acceptInput(projection({
            foreground: "win-b",
            border: borderDescriptor({
                subject: "win-b",
                outsets: [2, 2, 2, 2],
                width: 3,
                witness: { win: "win-b", obs: "3", frame: [0, 0, 1, 1], foreground: "win-b" },
            }),
        })));
        assert.equal(narrower.borderShown, true);
        assert.equal(harness.borderStyles.length, 3);
        assert.deepEqual(harness.borderStyles.at(-1), { width: 3, radius: 4, scaleFactor: 2 });

        // Colour is an actual style input, refreshed paint-only.
        harness.kindStyles = { border: "#222222", underlay: null, preview: null };
        harness.renderer.restyle();
        assert.equal(harness.borderStyles.length, 4);
        assert.deepEqual(harness.borderStyles.at(-1), { width: 3, radius: 4, scaleFactor: 2 });
    });

    it("re-shows cached underlay/preview with the current colour after invalidate()", () => {
        exerciseHiddenReshow("invalidate");
    });

    it("re-shows cached underlay/preview with the current colour after fullscreen hideRetired()", () => {
        exerciseHiddenReshow("hideRetired");
    });

    it("re-shows the cached preview with the current colour after preview disable", () => {
        exerciseHiddenReshow("preview-disable");
    });

    it("covering accept with unchanged kind styles writes no style and stays shown", () => {
        const { harness, input } = makeStyleFixture();
        const first = harness.renderer.accept(input);
        assert.deepEqual([first.underlayShown, first.previewShown], [true, true]);
        const underlay = harness.overlay("underlay");
        const preview = harness.overlay("preview");
        const calls = [underlay.styleCalls, preview.styleCalls];

        const again = harness.renderer.accept(input);
        assert.deepEqual([again.underlayShown, again.previewShown], [true, true]);
        assert.deepEqual([underlay.styleCalls, preview.styleCalls], calls);
        assert.equal(underlay.style, FIRST_KIND_STYLES.underlay);
        assert.equal(preview.style, FIRST_KIND_STYLES.preview);
    });

    for (const kind of ["underlay", "preview"] as const) {
        for (const mode of ["kindStyle", "set_style"] as const) {
            it(`style throw (${mode}) fails the shown ${kind} closed on fast-path fallthrough, then recovers`, () => {
                exerciseFastPathStyleThrow(kind, mode);
            });
            it(`style throw (${mode}) fails the first-created ${kind} closed on creation and subsequent accept, then recovers`, () => {
                exerciseFirstCreationStyleThrow(kind, mode);
            });
        }
    }

    it("tears down every connection and actor on destroy and stays inert afterwards", () => {
        const harness = makeHarness();
        harness.underlayAccepted = true;
        const entry = harness.addWindow("win-a", "out-1", FRAME_A);
        harness.addWindow("win-b", "out-1", { x: 300, y: 300, width: 400, height: 300 });
        const found = foundUnderlay(["win-a"], [90, 90, 900, 700]);
        harness.renderer.accept(acceptInput(projection({ underlay: found }), validPreview()));
        const actors = [harness.overlay("border"), harness.overlay("underlay"), harness.overlay("preview")];

        harness.renderer.destroy();
        harness.renderer.destroy();
        for (const actor of actors) {
            assert.equal(actor.destroyedFlag, true);
            assert.equal(actor.visibleFlag, false);
            assert.equal(actor.get_parent(), null);
            assert.equal(actor.opacity, 255);
        }
        assert.equal(harness.group.childrenArr.includes(actors[0] as FakeOverlayActor), false);
        assert.equal(entry.window.handlerCount(), 0);
        assert.equal(entry.actor.handlerCount(), 0);

        const showCounts = actors.map((actor) => actor.showCalls);
        entry.window.emit("position-changed");
        entry.actor.emit("notify::translation-x");
        const after = harness.renderer.accept(acceptInput(projection({ underlay: found }), validPreview()));
        assert.deepEqual([after.borderShown, after.underlayShown, after.previewShown], [false, false, false]);
        assert.deepEqual(actors.map((actor) => actor.showCalls), showCounts);
        assert.equal(harness.created.border.length, 1);
    });
});
