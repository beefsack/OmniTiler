// Live-anchored native overlay renderer: active border, group underlay,
// and gesture (drop) preview as sibling St actors inside the Shell
// window group. Pure structural port: no gi:// imports and no Shell
// state of its own. Production integration supplies the window group,
// the St widget factory, exact live window/actor joins, the per-output
// paint safety gate, and the underlay live-proof verdict; this module
// owns only rendering of already-accepted core shapes.
//
// Geometry rules (GNOME plan M3, corrected for CSD shadows):
// - Border size/position come only from Meta.Window.get_frame_rect()
//   expanded by the core border outsets, re-read on position/size
//   signals. The witness frame is a causal join proof, never geometry.
//   WindowActor bounds (which include invisible shadow extents) are
//   never read for geometry.
// - WindowActor is bound only for compositor transform properties
//   (translation-x/y, scale-x/y, pivot-point): the overlay keeps a
//   zero pivot and mirrors the source scale, with translation built
//   from the same-parent affine (source translation plus
//   (1 - scale) * (source pivot in parent coords - border origin)).
//   The actor allocation (position/size x normalized pivot) is read
//   only to derive that animation origin when scale is non-unit;
//   it never sizes or places the untransformed border. Unknown
//   non-unit transforms drop paint instead of guessing alignment.
//   A readable transform with a zero scale axis (open/close
//   animation) instead parks the border hidden on its live anchor;
//   the next frame signal re-proves every gate before promotion.
// - Underlay `outer` and preview `rect` are core absolutes used
//   verbatim; group/layout/preview geometry is never derived here.
//
// Stacking rules: border pinned above the focused actor, underlay
// below the lowest visible member actor, preview above the higher
// of its required insertion-neighbor actor (preview.win) and a
// live grouped foreground actor, all inside the supplied
// window group and proved from live child order + parent identity
// before any show(). Failed proofs strict-hide the affected overlay;
// a core-found underlay degrades locally (no wire change, baseRev
// preserved) to hidden/unrepresentable only for the explicit host
// live-proof gate, an invalid core rect, or actual stacking failure
// (reported separately per-capture as underlayStackingFailed).
// Transient safety/stale hides (Overview, fullscreen, suspended,
// missing actors) stay suspended/pending per-capture: no stacking
// verdict, no enable-wide latch, next accept/restack re-proves.
//
// Safety: overlays are non-reactive, hidden with strict hide() (never
// opacity=0, never synthetic input), allocated lazily on the first
// paintable accept per kind, and driven by zero timers/polling/motion
// subscriptions. Frame/transform/visibility/parent signal
// connections are owned here and disconnected on re-anchor,
// invalidate/clear, and destroy. A terminal signal (unmanaging or
// actor destroy) fences the anchor: restack() cannot rearm it
// while native lifecycle markers still resolve the old join; the
// next accept() clears the fence. Covering accepts on the same
// exact join keep the live connections and actors (no churn).

import type {
    WorldDragPreview,
    WorldPresentationBorder,
    WorldPresentationProjection,
    WorldPresentationUnderlay,
} from "../../ts/world-client/src/index";
import { applyBorderGeometry, finiteNumber, validRectTuple } from "./overlay-border-geometry";

export type GnomeOverlayKind = "border" | "underlay" | "preview";

export type FoundUnderlay = Extract<WorldPresentationUnderlay, { status: "found" }>;
export type HiddenUnderlay = Extract<WorldPresentationUnderlay, { status: "hidden" }>;

// Local degrade for a core-found underlay whose live proof failed:
// same baseRev provenance, reason unrepresentable (local only).
export function unrepresentableUnderlay(found: FoundUnderlay): HiddenUnderlay {
    return { status: "hidden", reason: "unrepresentable", baseRev: found.baseRev };
}

export interface NativeRectLike {
    x: number;
    y: number;
    width: number;
    height: number;
}

export interface NativeActorLike {
    get_parent(): NativeActorLike | null;
    // ClutterActor.get_previous_sibling: stable since long before
    // GNOME 48 (mutter 48.0 clutter-actor.h), unlike the sibling
    // walk over get_children() marshalling. Optional member so
    // foreign structural values fail border proofs closed below
    // rather than being condemned at the type seam.
    get_previous_sibling?(): NativeActorLike | null;
}

// Meta.WindowActor as GJS exposes it (ClutterActor transform surface).
// is_destroyed() is MetaWindowActor-specific (meta-window-actor.h):
// plain Clutter actors (St widgets, the window group) have no such
// method and must never be required to implement it. Out-param
// getters return arrays in GJS; property reads are the fallback
// spelling for adapters that expose them instead.
export interface NativeWindowActorLike extends NativeActorLike {
    is_destroyed(): boolean;
    connect(signal: string, callback: (...args: never[]) => void): number;
    disconnect(id: number): void;
    get_translation?(): readonly number[];
    get_scale?(): readonly number[];
    get_pivot_point?(): readonly number[];
    translation_x?: number;
    translation_y?: number;
    scale_x?: number;
    scale_y?: number;
    pivot_point?: readonly number[] | { readonly x: number; readonly y: number };
    pivot_point_x?: number;
    pivot_point_y?: number;
    // Animation-origin derivation ONLY, read when scale is non-unit
    // (GJS returns [x, y] / [width, height]). Never border geometry.
    get_position?(): readonly number[];
    get_size?(): readonly number[];
    get_visible?(): boolean;
    visible?: boolean;
}

// Meta.Window structurally. get_frame_rect() may only be called on a
// live window (disposed objects segfault libmutter); every call here
// is preceded by the independent liveness + exact-join checks.
export interface NativeWindowLike {
    get_frame_rect(): NativeRectLike | null;
    get_compositor_private?(): NativeWindowActorLike | null;
    is_fullscreen?(): boolean;
    connect(signal: string, callback: (...args: never[]) => void): number;
    disconnect(id: number): void;
}

// An overlay St widget (ClutterActor surface the renderer drives).
// No is_destroyed(): liveness is the renderer's owned "destroy"
// signal watch plus ownership/parent checks. connect/disconnect are
// optional members used only for that destroy watch when present.
export interface NativeOverlayActorLike extends NativeActorLike {
    hide(): void;
    show(): void;
    destroy(): void;
    set_position(x: number, y: number): void;
    set_size(width: number, height: number): void;
    set_reactive?(reactive: boolean): void;
    reactive?: boolean;
    set_translation?(x: number, y: number, z: number): void;
    set_scale?(x: number, y: number): void;
    set_pivot_point?(x: number, y: number): void;
    connect?(signal: string, callback: (...args: never[]) => void): number;
    disconnect?(id: number): void;
}

// global.window_group structurally (ClutterActor container surface).
// Children are heterogeneous Clutter actors, not all WindowActors.
export interface NativeWindowGroupLike extends NativeActorLike {
    get_children(): readonly NativeActorLike[];
    insert_child_above(child: NativeActorLike, sibling: NativeActorLike | null): void;
    insert_child_below(child: NativeActorLike, sibling: NativeActorLike | null): void;
    set_child_above_sibling(child: NativeActorLike, sibling: NativeActorLike | null): void;
    set_child_below_sibling(child: NativeActorLike, sibling: NativeActorLike | null): void;
    remove_child?(child: NativeActorLike): void;
}

// Exact live join for one window token: the Meta object and its live
// compositor actor, plus the wire output id the safety gate keys on.
export interface LiveWindowJoin {
    readonly window: NativeWindowLike;
    readonly actor: NativeWindowActorLike;
    readonly out: string;
}

export interface GnomeOverlayHost {
    readonly windowGroup: NativeWindowGroupLike;
    readonly createWidget: (kind: GnomeOverlayKind) => NativeOverlayActorLike;
    readonly current: (win: string) => LiveWindowJoin | null;
    readonly canPaint: (out: string) => boolean;
    // Border-only gate: an ordinary focused window may keep its
    // border over an unfocused fullscreen window on its output.
    readonly canPaintBorder: (out: string) => boolean;
    // Underlay live-proof verdict (Overview/scanout proof owned by
    // integration). Omitted means unproven: fail closed.
    readonly acceptUnderlay?: boolean | ((underlay: FoundUnderlay) => boolean);
    // The renderer samples the stage scale once per border style
    // decision and passes that exact sample to applyBorderStyle,
    // so the style key and the rendered CSS lengths always agree.
    // Omitted/invalid samples resolve to the unscaled factor 1,
    // matching the presentation host's themeScaleFactor fallback.
    readonly borderStyleScale?: () => number;
    readonly applyBorderStyle?: (actor: NativeOverlayActorLike, border: WorldPresentationBorder, scaleFactor: number) => void;
    // Stored-colour style for underlay/preview actors, read fresh
    // at creation and on restyle(). Omitted means unstyled. For
    // "border" this returns only the resolved border colour,
    // used as the border style key; a border actor's own style
    // is always the full declaration applied through
    // applyBorderStyle, never this bare colour.
    readonly kindStyle?: (kind: GnomeOverlayKind) => string | null;
    // Drag-preview master switch, read live on every evaluation:
    // false strict-hides the preview even when core carries one.
    readonly previewEnabled?: () => boolean;
    // Observational only: a border that was shown is being hidden
    // by a frame/terminal refusal (no capture is in flight to
    // carry the verdict). Fired once per shown->hidden transition,
    // before the hide; the host dedupes episodes itself. It must
    // never drive native calls or wakes.
    readonly onBorderHidden?: (reason: GnomeBorderRefusalReason) => void;
    // Observational counterpart: a hidden->shown transition (in
    // practice frame-signal promotion out of a zero-scale or
    // refused wait, with no capture in flight). Lets the host
    // clear its refusal episode so a later identical refusal is
    // a fresh disappearance, not a suppressed repeat.
    readonly onBorderShown?: () => void;
}

export interface GnomeOverlayAcceptInput {
    readonly presentation: WorldPresentationProjection & { readonly suspendedOutput?: string | null };
    readonly preview: WorldDragPreview | null;
    readonly suspendedOutput?: string | null;
}

// Closed in-process vocabulary naming the exact check that last
// refused the border in the renderer. Never on the wire: the
// presentation adapter logs it (episode-deduped) and nothing else
// consumes it. Null while the border is shown or not applicable.
export type GnomeBorderRefusalReason =
    | "terminal-fence"
    | "not-applicable"
    | "invalid-shape"
    | "foreground-mismatch"
    | "witness-mismatch"
    | "join-unavailable"
    | "subject-hidden"
    | "subject-fullscreen"
    | "output-suspended"
    | "output-unpaintable"
    | "anchor-mismatch"
    | "frame-unreadable"
    | "style-failed"
    | "actor-unavailable"
    | "zero-scale"
    | "geometry-failed"
    | "stacking-failed"
    | "anchor-connect-failed"
    | "show-failed"
    | "restyle-failed"
    | "fullscreen-retired";

export interface GnomeOverlayAcceptResult {
    readonly borderShown: boolean;
    readonly borderRefusal?: GnomeBorderRefusalReason | null;
    readonly underlayShown: boolean;
    readonly previewShown: boolean;
    readonly underlay: WorldPresentationUnderlay;
    // Per-capture evidence only: true solely when actual native
    // stacking failed (pin/prove/parent/order in the window group).
    // Transient safety/stale hides (Overview, fullscreen, suspended,
    // temporarily missing actors) and the host live-proof gate leave
    // this false. Never an enable-wide latch: the next accept/restack
    // re-proves from fresh joins.
    readonly underlayStackingFailed: boolean;
}

const WINDOW_FRAME_SIGNALS: ReadonlyArray<string> = ["position-changed", "size-changed"];
const WINDOW_TERMINAL_SIGNALS: ReadonlyArray<string> = ["unmanaging"];
const ACTOR_FRAME_SIGNALS: ReadonlyArray<string> = [
    "notify::x",
    "notify::y",
    "notify::translation-x",
    "notify::translation-y",
    "notify::scale-x",
    "notify::scale-y",
    "notify::pivot-point",
    // Prompt hide when the subject actor is hidden or reparented
    // out of the window group (e.g. Overview); revalidation in the
    // frame handler re-proves joins/order and fails closed.
    "notify::visible",
    "parent-set",
];
const ACTOR_TERMINAL_SIGNALS: ReadonlyArray<string> = ["destroy"];
const OVERLAY_KINDS: ReadonlyArray<GnomeOverlayKind> = ["border", "underlay", "preview"];

interface BorderAnchor {
    readonly token: string;
    readonly window: NativeWindowLike;
    readonly actor: NativeWindowActorLike;
    windowIds: number[];
    actorIds: number[];
}

interface AcceptedInput {
    readonly presentation: WorldPresentationProjection;
    readonly preview: WorldDragPreview | null;
    readonly suspendedOutput: string | null;
}

function previewProducerProven(preview: WorldDragPreview): boolean {
    return preview.id.length > 0 && preview.rev.length > 0;
}

function indexMapOf(children: readonly NativeActorLike[]): Map<NativeActorLike, number> {
    const indices = new Map<NativeActorLike, number>();
    for (let index = 0; index < children.length; index += 1) {
        const child = children[index] as NativeActorLike;
        if (!indices.has(child)) {
            indices.set(child, index);
        }
    }
    return indices;
}

function suspendedOutputOf(presentation: GnomeOverlayAcceptInput["presentation"]): string | null {
    const raw = presentation.suspendedOutput;
    return typeof raw === "string" && raw.length > 0 ? raw : null;
}

export class GnomeOverlayRenderer {
    private readonly host: GnomeOverlayHost;
    private readonly actors: Record<GnomeOverlayKind, NativeOverlayActorLike | null> = {
        border: null,
        underlay: null,
        preview: null,
    };
    private borderShownState = false;
    private borderRefusalState: GnomeBorderRefusalReason | null = null;
    private underlayShownState = false;
    private previewShownState = false;
    private underlayStackingFailedState = false;
    private readonly overlayWatchIds: Record<GnomeOverlayKind, number[]> = { border: [], underlay: [], preview: [] };
    private readonly appliedRects: Record<GnomeOverlayKind, readonly [number, number, number, number] | null> = {
        border: null,
        underlay: null,
        preview: null,
    };
    // Set by the border terminal callback (unmanaging/destroy).
    // While fenced, restack() strict-hides and cannot rearm even if
    // native lifecycle markers still resolve the old join; the next
    // accept() clears it. Frame-signal failures do not fence.
    private borderTerminalFence = false;
    // Zero-scale wait: the anchored subject's transform is readable
    // but a scale axis is exactly 0 (open/close animation). The
    // border stays hidden with its anchor connected; the next frame
    // signal re-runs the full border evaluation (foreground, style,
    // paint gates, geometry, z-order) before anything shows. Any
    // anchor teardown (fail, terminal fence, invalidate,
    // hideRetired, destroy, re-anchor) clears this with the anchor.
    private borderZeroScaleWait = false;
    private appliedBorderStyleKey: string | null = null;
    private readonly appliedKindStyles: Record<GnomeOverlayKind, string | null> = {
        border: null,
        underlay: null,
        preview: null,
    };
    private destroyedState = false;
    private lastInput: AcceptedInput | null = null;
    private anchor: BorderAnchor | null = null;
    private effectiveUnderlay: WorldPresentationUnderlay = { status: "hidden", reason: "idle", baseRev: null };

    constructor(host: GnomeOverlayHost) {
        this.host = host;
    }

    accept(input: GnomeOverlayAcceptInput): GnomeOverlayAcceptResult {
        if (this.destroyedState) {
            return this.result();
        }
        this.borderTerminalFence = false;
        const suspended = input.suspendedOutput ?? suspendedOutputOf(input.presentation);
        this.lastInput = { presentation: input.presentation, preview: input.preview, suspendedOutput: suspended };
        return this.evaluateAll("accept");
    }

    // Hide-only retirement (fullscreen loss): rewrite the retained
    // input, strict-hide only the named kinds, and return the live
    // shown state. Never evaluates or re-shows a surface, and never
    // clears borderTerminalFence - only a fresh covering accept()
    // may do that - so a border the renderer fenced internally on a
    // terminal signal cannot be re-armed here.
    hideRetired(input: GnomeOverlayAcceptInput, kinds: readonly GnomeOverlayKind[]): GnomeOverlayAcceptResult {
        if (this.destroyedState) {
            return this.result();
        }
        const suspended = input.suspendedOutput ?? suspendedOutputOf(input.presentation);
        this.lastInput = { presentation: input.presentation, preview: input.preview, suspendedOutput: suspended };
        for (const kind of kinds) {
            if (kind === "border") {
                this.borderRefusalState = "fullscreen-retired";
                this.disconnectAnchor();
                this.hideKind("border");
            } else if (kind === "underlay") {
                const underlay = input.presentation.underlay;
                this.effectiveUnderlay = underlay.status === "found"
                    ? { status: "hidden", reason: "suspended", baseRev: underlay.baseRev }
                    : underlay;
                this.underlayStackingFailedState = false;
                this.hideKind("underlay");
            } else {
                this.hideKind("preview");
            }
        }
        return this.result();
    }

    // Live appearance restyle: paint-only. Re-applies the current
    // stored colours to the actors that are already shown; it
    // never re-evaluates joins/geometry/stacking, never pins,
    // proves or shows, and cannot make a hidden surface visible.
    // A hidden actor keeps its old style: re-show and fast paths must
    // re-apply the current style and fail closed before painting.
    // The one structural act is preview retirement: with the
    // preview switch off, the retained preview input drops and
    // only the preview hides (border/underlay paint untouched),
    // so re-enabling cannot resurrect it through restack - only
    // a fresh accept() carrying a preview re-arms the lane.
    // No-op on destroyed/idle renderers (nothing accepted yet).
    // Runs only on stored-change signals, never per frame.
    restyle(): GnomeOverlayAcceptResult {
        if (this.destroyedState || this.lastInput === null) {
            return this.result();
        }
        let previewSwitch = true;
        try {
            previewSwitch = this.host.previewEnabled?.() !== false;
        } catch (error) {
            void error;
            previewSwitch = false;
        }
        if (!previewSwitch && this.lastInput.preview !== null) {
            this.lastInput = { ...this.lastInput, preview: null };
        }
        if (!previewSwitch) {
            this.hideKind("preview");
        }
        if (this.borderShownState) {
            this.restyleBorderStyle();
        }
        if (this.underlayShownState) {
            const existing = this.actors.underlay;
            if (existing === null || !this.overlayAlive(existing) || !this.applyKindStyle("underlay", existing)) {
                if (this.effectiveUnderlay.status === "found") {
                    this.effectiveUnderlay = unrepresentableUnderlay(this.effectiveUnderlay);
                }
                this.hideKind("underlay");
            }
        }
        if (previewSwitch && this.previewShownState) {
            const existing = this.actors.preview;
            if (existing === null || !this.overlayAlive(existing) || !this.applyKindStyle("preview", existing)) {
                this.hideKind("preview");
            }
        }
        return this.result();
    }

    // Border leg of the paint-only restyle: re-apply the full
    // border declaration only when an actual style input moved
    // (width, radius, colour, or the sampled stage scale).
    // A throwing colour read or style application fails this
    // kind closed (anchor dropped, border hidden); other kinds
    // are untouched. Reads retained shape fields only.
    private restyleBorderStyle(): void {
        const fail = (reason: GnomeBorderRefusalReason): void => {
            this.borderRefusalState = reason;
            this.notifyBorderHidden(reason);
            this.disconnectAnchor();
            this.hideKind("border");
        };
        const border = this.lastInput?.presentation.border;
        const existing = this.actors.border;
        if (border === undefined || !border.visible || border.subject === null
            || border.width === null || border.radius === null || border.outsets === null) {
            fail("not-applicable");
            return;
        }
        if (existing === null || !this.overlayAlive(existing)) {
            fail("actor-unavailable");
            return;
        }
        let borderColor = "";
        try {
            borderColor = this.host.kindStyle?.("border") ?? "";
        } catch (error) {
            void error;
            fail("restyle-failed");
            return;
        }
        const scaleFactor = this.borderStyleScaleFactor();
        const styleKey = this.borderStyleKey(border, borderColor, scaleFactor);
        if (styleKey === this.appliedBorderStyleKey) {
            this.borderRefusalState = null;
            return;
        }
        try {
            this.host.applyBorderStyle?.(existing, border, scaleFactor);
        } catch (error) {
            void error;
            fail("restyle-failed");
            return;
        }
        this.appliedBorderStyleKey = styleKey;
        this.borderRefusalState = null;
    }

    restack(): GnomeOverlayAcceptResult {
        if (this.destroyedState || this.lastInput === null) {
            this.hideAll();
            return this.result();
        }
        // Mutter syncs its stack before restacked fires: when the
        // current order already satisfies placement, restack only
        // verifies parent/order (and refreshes border geometry from
        // the live frame in place) - no stack setter, no hide/show,
        // no signal re-connect. Anchor callbacks key on anchor
        // identity, so they stay valid across covering accepts on
        // the same exact join.
        return this.evaluateAll("restack");
    }

    invalidate(): void {
        if (this.destroyedState) {
            return;
        }
        this.disconnectAnchor();
        this.hideAll();
        this.borderRefusalState = null;
        this.underlayStackingFailedState = false;
        this.fenceUnderlayDescriptor();
        this.lastInput = null;
    }

    clear(): void {
        this.invalidate();
    }

    // Structural invalidation is a transient fence, not a stacking
    // verdict: a previously found/shown underlay becomes locally
    // suspended-hidden (baseRev preserved) so restack cannot
    // resurrect it, while a prior unrepresentable verdict stands
    // as last-capture evidence until the next accept.
    private fenceUnderlayDescriptor(): void {
        const lastFound = this.lastInput?.presentation.underlay.status === "found" ? this.lastInput.presentation.underlay : null;
        if (this.effectiveUnderlay.status === "hidden" && this.effectiveUnderlay.reason === "unrepresentable") {
            return;
        }
        const effectiveFound = this.effectiveUnderlay.status === "found" ? this.effectiveUnderlay : null;
        const found = lastFound ?? effectiveFound;
        if (found !== null) {
            this.effectiveUnderlay = { status: "hidden", reason: "suspended", baseRev: found.baseRev };
        }
    }

    destroy(): void {
        if (this.destroyedState) {
            return;
        }
        this.disconnectAnchor();
        this.hideAll();
        this.borderRefusalState = null;
        this.underlayStackingFailedState = false;
        this.fenceUnderlayDescriptor();
        this.lastInput = null;
        this.borderTerminalFence = false;
        this.appliedBorderStyleKey = null;
        this.appliedKindStyles.border = null;
        this.appliedKindStyles.underlay = null;
        this.appliedKindStyles.preview = null;
        for (const kind of OVERLAY_KINDS) {
            this.appliedRects[kind] = null;
            const actor = this.actors[kind];
            this.actors[kind] = null;
            if (actor === null) {
                continue;
            }
            this.disconnectOverlayWatch(kind, actor);
            try {
                if (actor.get_parent() === this.host.windowGroup && typeof this.host.windowGroup.remove_child === "function") {
                    this.host.windowGroup.remove_child(actor);
                }
            } catch (error) {
                void error;
            }
            try {
                actor.destroy();
            } catch (error) {
                void error;
            }
        }
        this.destroyedState = true;
    }

    private notifyBorderShownTransition(wasShown: boolean): void {
        if (wasShown) {
            return;
        }
        try {
            this.host.onBorderShown?.();
        } catch (error) {
            void error;
        }
    }

    private notifyBorderHidden(reason: GnomeBorderRefusalReason, wasShown: boolean = this.borderShownState): void {
        if (!wasShown) {
            return;
        }
        try {
            this.host.onBorderHidden?.(reason);
        } catch (error) {
            void error;
        }
    }

    private result(): GnomeOverlayAcceptResult {
        return {
            borderShown: this.borderShownState,
            borderRefusal: this.borderRefusalState,
            underlayShown: this.underlayShownState,
            previewShown: this.previewShownState,
            underlay: this.effectiveUnderlay,
            underlayStackingFailed: this.underlayStackingFailedState,
        };
    }

    private evaluateAll(mode: "accept" | "restack" = "accept"): GnomeOverlayAcceptResult {
        const input = this.lastInput;
        if (input === null) {
            this.hideAll();
            return this.result();
        }
        this.evaluateUnderlay(input);
        this.evaluateBorder(input, mode);
        this.evaluatePreview(input);
        return this.result();
    }

    // --- liveness / join helpers -----------------------------------

    // MetaWindowActor-only liveness (plain Clutter actors have no
    // is_destroyed). Owned St widgets use ownership + destroy watch.
    private windowActorAlive(actor: NativeWindowActorLike): boolean {
        try {
            return actor.is_destroyed() === false;
        } catch (error) {
            void error;
            return false;
        }
    }

    private overlayAlive(actor: NativeOverlayActorLike): boolean {
        return OVERLAY_KINDS.some((kind) => this.actors[kind] === actor);
    }

    private clearShown(kind: GnomeOverlayKind): void {
        if (kind === "border") {
            this.borderShownState = false;
        } else if (kind === "underlay") {
            this.underlayShownState = false;
        } else {
            this.previewShownState = false;
        }
    }

    private disconnectOverlayWatch(kind: GnomeOverlayKind, actor: NativeOverlayActorLike | null): void {
        const ids = this.overlayWatchIds[kind];
        this.overlayWatchIds[kind] = [];
        if (actor === null || typeof actor.disconnect !== "function") {
            return;
        }
        for (const id of [...ids].reverse()) {
            try {
                actor.disconnect(id);
            } catch (error) {
                void error;
            }
        }
    }

    private watchOverlayDestroy(kind: GnomeOverlayKind, actor: NativeOverlayActorLike): void {
        if (typeof actor.connect !== "function") {
            return;
        }
        let id: number;
        try {
            id = actor.connect("destroy", (() => {
                if (this.actors[kind] === actor) {
                    this.actors[kind] = null;
                }
                this.appliedRects[kind] = null;
                if (kind === "border") {
                    // External border destroy detaches every anchor
                    // signal synchronously and drops the style key:
                    // the dead actor's declaration must never be
                    // skipped on a replacement actor.
                    this.appliedBorderStyleKey = null;
                    this.disconnectAnchor();
                }
                this.clearShown(kind);
                this.disconnectOverlayWatch(kind, actor);
            }) as (...args: never[]) => void);
        } catch (error) {
            void error;
            return;
        }
        if (typeof id === "number" && Number.isFinite(id)) {
            this.overlayWatchIds[kind].push(id);
        }
    }

    private joinAlive(join: LiveWindowJoin | null): join is LiveWindowJoin {
        if (join === null || typeof join !== "object") {
            return false;
        }
        if (join.window === null || join.window === undefined || join.actor === null || join.actor === undefined) {
            return false;
        }
        if (!this.windowActorAlive(join.actor)) {
            return false;
        }
        if (typeof join.window.get_compositor_private === "function") {
            let compositor: NativeWindowActorLike | null;
            try {
                compositor = join.window.get_compositor_private();
            } catch (error) {
                void error;
                return false;
            }
            if (compositor !== join.actor) {
                return false;
            }
        }
        return true;
    }

    private currentJoin(token: string): LiveWindowJoin | null {
        if (token.length === 0) {
            return null;
        }
        let join: LiveWindowJoin | null;
        try {
            join = this.host.current(token);
        } catch (error) {
            void error;
            return null;
        }
        return this.joinAlive(join) ? join : null;
    }

    private canPaint(out: string): boolean {
        if (out.length === 0) {
            return false;
        }
        try {
            return this.host.canPaint(out) === true;
        } catch (error) {
            void error;
            return false;
        }
    }

    private canPaintBorder(out: string): boolean {
        if (out.length === 0) {
            return false;
        }
        try {
            return this.host.canPaintBorder(out) === true;
        } catch (error) {
            void error;
            return false;
        }
    }

    private readFrame(win: NativeWindowLike): NativeRectLike | null {
        let rect: NativeRectLike | null;
        try {
            rect = win.get_frame_rect();
        } catch (error) {
            void error;
            return null;
        }
        if (rect === null || typeof rect !== "object") {
            return null;
        }
        const x = finiteNumber(rect.x);
        const y = finiteNumber(rect.y);
        const width = finiteNumber(rect.width);
        const height = finiteNumber(rect.height);
        if (x === null || y === null || width === null || height === null || width <= 0 || height <= 0) {
            return null;
        }
        return { x, y, width, height };
    }

    private windowFullscreen(win: NativeWindowLike): boolean {
        if (typeof win.is_fullscreen !== "function") {
            return false;
        }
        try {
            return win.is_fullscreen() === true;
        } catch (error) {
            void error;
            return true;
        }
    }

    // Three-state visibility: only a positive "invisible" read may
    // skip a member or drop the border; unknown (no getter, throwing
    // getter, non-boolean) counts as visible and must be verified.
    private actorVisibilityState(actor: NativeWindowActorLike): "visible" | "invisible" | "unknown" {
        try {
            if (typeof actor.get_visible === "function") {
                const visible: unknown = actor.get_visible();
                return visible === true ? "visible" : visible === false ? "invisible" : "unknown";
            }
        } catch (error) {
            void error;
            return "unknown";
        }
        if ("visible" in actor && actor.visible !== undefined) {
            return actor.visible === true ? "visible" : actor.visible === false ? "invisible" : "unknown";
        }
        return "unknown";
    }

    // --- group / stacking helpers ----------------------------------

    private groupAlive(): boolean {
        const group = this.host.windowGroup;
        return group !== null && group !== undefined;
    }

    private groupChildren(): readonly NativeActorLike[] | null {
        if (!this.groupAlive() || typeof this.host.windowGroup.get_children !== "function") {
            return null;
        }
        let children: readonly NativeActorLike[];
        try {
            children = this.host.windowGroup.get_children();
        } catch (error) {
            void error;
            return null;
        }
        return Array.isArray(children) ? children : null;
    }

    private pinAbove(actor: NativeOverlayActorLike, sibling: NativeActorLike): boolean {
        const group = this.host.windowGroup;
        const children = this.groupChildren();
        if (children === null || typeof group.set_child_above_sibling !== "function" || typeof group.insert_child_above !== "function") {
            return false;
        }
        const alreadyChild = this.isGroupChild(actor, children);
        try {
            if (alreadyChild) {
                group.set_child_above_sibling(actor, sibling);
            } else {
                group.insert_child_above(actor, sibling);
            }
        } catch (error) {
            void error;
            return false;
        }
        return true;
    }

    private pinBelow(actor: NativeOverlayActorLike, sibling: NativeActorLike, alreadyChild?: boolean): boolean {
        const group = this.host.windowGroup;
        if (typeof group.set_child_below_sibling !== "function" || typeof group.insert_child_below !== "function") {
            return false;
        }
        let knownChild = alreadyChild;
        if (knownChild === undefined) {
            const children = this.groupChildren();
            if (children === null) {
                return false;
            }
            knownChild = this.isGroupChild(actor, children);
        }
        try {
            if (knownChild) {
                group.set_child_below_sibling(actor, sibling);
            } else {
                group.insert_child_below(actor, sibling);
            }
        } catch (error) {
            void error;
            return false;
        }
        return true;
    }

    private isGroupChild(actor: NativeActorLike, children: readonly NativeActorLike[]): boolean {
        if (!children.includes(actor)) {
            return false;
        }
        try {
            return actor.get_parent() === this.host.windowGroup;
        } catch (error) {
            void error;
            return false;
        }
    }

    private proveAbove(actor: NativeOverlayActorLike, sibling: NativeActorLike, required?: NativeActorLike): boolean {
        if (!this.overlayAlive(actor)) {
            return false;
        }
        const children = this.groupChildren();
        if (children === null || !this.isGroupChild(actor, children)) {
            return false;
        }
        const childIndex = children.indexOf(actor);
        const siblingIndex = children.indexOf(sibling);
        const requiredIndex = required === undefined || required === sibling ? siblingIndex : children.indexOf(required);
        return siblingIndex >= 0 && requiredIndex >= 0 && childIndex > Math.max(siblingIndex, requiredIndex);
    }

    // Border-only adjacency proof: actor and subject are live
    // group members and the subject is the actor's immediate
    // previous sibling, or the owned preview actor is (one extra
    // read: the preview lane pins above the foreground after the
    // border lane, so it legitimately sits between them). Any
    // other intervening actor fails closed. Synchronous, no
    // whole-list read.
    private proveBorderAbove(actor: NativeOverlayActorLike, sibling: NativeActorLike): boolean {
        if (!this.overlayAlive(actor) || sibling === actor || !this.groupAlive()) {
            return false;
        }
        const group = this.host.windowGroup;
        try {
            if (actor.get_parent() !== group || sibling.get_parent() !== group) {
                return false;
            }
        } catch (error) {
            void error;
            return false;
        }
        const previousSibling = actor.get_previous_sibling;
        if (typeof previousSibling !== "function") {
            return false;
        }
        try {
            const previous = previousSibling.call(actor);
            if (previous === sibling) {
                return true;
            }
            const preview = this.actors.preview;
            if (previous === null || previous !== preview) {
                return false;
            }
            if (preview.get_parent() !== group) {
                return false;
            }
            const previewPrevious = preview.get_previous_sibling;
            if (typeof previewPrevious !== "function") {
                return false;
            }
            return previewPrevious.call(preview) === sibling;
        } catch (error) {
            void error;
            return false;
        }
    }

    // Order proof against an existing child-order snapshot: no
    // native get_children() read. The underlay verifies every member
    // against one snapshot/index pass, plus one post-pin snapshot.
    private proveBelowIn(
        actor: NativeOverlayActorLike,
        sibling: NativeActorLike,
        children: readonly NativeActorLike[],
        indices: Map<NativeActorLike, number>,
    ): boolean {
        if (!this.overlayAlive(actor) || !this.isGroupChild(actor, children)) {
            return false;
        }
        const childIndex = indices.get(actor);
        const siblingIndex = indices.get(sibling);
        return childIndex !== undefined && siblingIndex !== undefined && childIndex < siblingIndex;
    }

    // --- actor allocation / visibility -----------------------------

    private setShown(kind: GnomeOverlayKind): void {
        if (kind === "border") {
            this.borderShownState = true;
        } else if (kind === "underlay") {
            this.underlayShownState = true;
        } else {
            this.previewShownState = true;
        }
    }

    private hideKind(kind: GnomeOverlayKind): void {
        this.clearShown(kind);
        const actor = this.actors[kind];
        if (actor === null) {
            return;
        }
        try {
            actor.hide();
        } catch (error) {
            void error;
        }
    }

    private hideAll(): void {
        for (const kind of OVERLAY_KINDS) {
            this.hideKind(kind);
        }
    }

    private ensureActor(kind: GnomeOverlayKind): NativeOverlayActorLike | null {
        const existing = this.actors[kind];
        if (existing !== null) {
            if (this.overlayAlive(existing)) {
                return existing;
            }
            this.disconnectOverlayWatch(kind, existing);
            this.actors[kind] = null;
        }
        let created: NativeOverlayActorLike;
        try {
            created = this.host.createWidget(kind);
        } catch (error) {
            void error;
            return null;
        }
        if (created === null || created === undefined) {
            return null;
        }
        // Strict hide + non-reactive before any display, always. The
        // parent probe proves a live Clutter actor (no is_destroyed
        // exists on St widgets); the destroy watch tracks later death.
        try {
            created.hide();
            if (typeof created.set_reactive === "function") {
                created.set_reactive(false);
            } else {
                created.reactive = false;
            }
            created.get_parent();
        } catch (error) {
            void error;
            try {
                created.destroy();
            } catch (destroyError) {
                void destroyError;
            }
            return null;
        }
        this.actors[kind] = created;
        this.appliedRects[kind] = null;
        this.watchOverlayDestroy(kind, created);
        this.appliedKindStyles[kind] = null;
        if (kind === "border") {
            // A fresh actor has no declaration yet: never skip its
            // first style application on the predecessor's key.
            this.appliedBorderStyleKey = null;
        }
        // Underlay/preview styling is gated by the evaluate full paths.
        return created;
    }

    // One sampled stage scale per border style decision, shared
    // by the style key and the apply call below. Unreadable or
    // invalid samples resolve to 1, the presentation host's
    // established unscaled-stage fallback.
    private borderStyleScaleFactor(): number {
        let raw: number | undefined;
        try {
            raw = this.host.borderStyleScale?.();
        } catch (error) {
            void error;
            return 1;
        }
        return typeof raw === "number" && Number.isFinite(raw) && raw > 0 ? raw : 1;
    }

    // Only the declaration's actual inputs: width, radius, the
    // resolved colour, and the sampled scale. Subject identity and
    // outsets steer geometry/anchoring, never the CSS text.
    private borderStyleKey(border: WorldPresentationBorder, color: string, scaleFactor: number): string {
        return `${border.width}|${border.radius}|${color}|${scaleFactor}`;
    }

    // Apply the host's current stored-colour style when it differs
    // from the last applied one. A throwing host read or setter
    // fails the paint closed (hide) rather than guessing.
    private applyKindStyle(kind: GnomeOverlayKind, actor: NativeOverlayActorLike): boolean {
        let style: string | null = null;
        try {
            style = this.host.kindStyle?.(kind) ?? null;
        } catch (error) {
            void error;
            return false;
        }
        if (style === this.appliedKindStyles[kind]) {
            return true;
        }
        const widget = actor as unknown as {
            set_style?(style: string | null): void;
            style?: string | null;
        };
        try {
            if (typeof widget.set_style === "function") {
                widget.set_style(style);
            } else {
                widget.style = style;
            }
        } catch (error) {
            void error;
            return false;
        }
        this.appliedKindStyles[kind] = style;
        return true;
    }

    private showKind(kind: GnomeOverlayKind, actor: NativeOverlayActorLike): boolean {
        try {
            actor.show();
        } catch (error) {
            void error;
            this.hideKind(kind);
            return false;
        }
        if (!this.overlayAlive(actor)) {
            this.hideKind(kind);
            return false;
        }
        this.setShown(kind);
        return true;
    }

    // Rect placement skipped when the applied tuple is unchanged:
    // stable across covering accepts/restacks on the same join.
    private applyRect(kind: GnomeOverlayKind, actor: NativeOverlayActorLike, rect: readonly [number, number, number, number]): boolean {
        const applied = this.appliedRects[kind];
        if (applied !== null && applied[0] === rect[0] && applied[1] === rect[1] && applied[2] === rect[2] && applied[3] === rect[3]) {
            return true;
        }
        if (!this.placeRectValues(actor, rect)) {
            return false;
        }
        this.appliedRects[kind] = [rect[0], rect[1], rect[2], rect[3]];
        return true;
    }

    private placeRectValues(actor: NativeOverlayActorLike, rect: readonly [number, number, number, number]): boolean {
        const [x, y, width, height] = rect;
        try {
            actor.set_position(x, y);
            actor.set_size(width, height);
        } catch (error) {
            void error;
            return false;
        }
        return true;
    }

    // --- border ------------------------------------------------------

    private disconnectAnchor(): void {
        this.borderZeroScaleWait = false;
        const anchor = this.anchor;
        if (anchor === null) {
            return;
        }
        this.anchor = null;
        for (const id of [...anchor.windowIds].reverse()) {
            try {
                anchor.window.disconnect(id);
            } catch (error) {
                void error;
            }
        }
        for (const id of [...anchor.actorIds].reverse()) {
            try {
                anchor.actor.disconnect(id);
            } catch (error) {
                void error;
            }
        }
    }

    private connectOne(
        target: { connect(signal: string, callback: (...args: never[]) => void): number },
        signal: string,
        callback: () => void,
        bag: number[],
    ): boolean {
        let id: number;
        try {
            id = target.connect(signal, callback as (...args: never[]) => void);
        } catch (error) {
            void error;
            return false;
        }
        if (typeof id !== "number" || !Number.isFinite(id)) {
            return false;
        }
        bag.push(id);
        return true;
    }

    private connectAnchor(join: LiveWindowJoin, token: string): boolean {
        const anchor: BorderAnchor = {
            token,
            window: join.window,
            actor: join.actor,
            windowIds: [],
            actorIds: [],
        };
        // Callbacks key on anchor identity, never a generation
        // counter: covering accepts on the same exact join keep
        // these connections live (no stale-generation teardown).
        const onFrame = (): void => {
            this.onBorderFrameSignal(anchor);
        };
        const onTerminal = (): void => {
            if (this.destroyedState || this.anchor !== anchor) {
                return;
            }
            // Terminal fence: unmanaging/destroy means this anchor
            // must never rearm via restack(), even while native
            // lifecycle markers still resolve the old join. The
            // next accept() clears the fence.
            this.borderTerminalFence = true;
            this.borderRefusalState = "terminal-fence";
            this.notifyBorderHidden("terminal-fence");
            this.disconnectAnchor();
            this.hideKind("border");
        };
        for (const signal of WINDOW_FRAME_SIGNALS) {
            if (!this.connectOne(join.window, signal, onFrame, anchor.windowIds)) {
                this.anchor = anchor;
                this.disconnectAnchor();
                return false;
            }
        }
        for (const signal of WINDOW_TERMINAL_SIGNALS) {
            if (!this.connectOne(join.window, signal, onTerminal, anchor.windowIds)) {
                this.anchor = anchor;
                this.disconnectAnchor();
                return false;
            }
        }
        for (const signal of ACTOR_FRAME_SIGNALS) {
            if (!this.connectOne(join.actor, signal, onFrame, anchor.actorIds)) {
                this.anchor = anchor;
                this.disconnectAnchor();
                return false;
            }
        }
        for (const signal of ACTOR_TERMINAL_SIGNALS) {
            if (!this.connectOne(join.actor, signal, onTerminal, anchor.actorIds)) {
                this.anchor = anchor;
                this.disconnectAnchor();
                return false;
            }
        }
        this.anchor = anchor;
        return true;
    }

    private onBorderFrameSignal(anchor: BorderAnchor): void {
        if (this.destroyedState || this.anchor !== anchor) {
            return;
        }
        const input = this.lastInput;
        const actor = this.actors.border;
        if (input === null || actor === null) {
            this.borderRefusalState = actor === null ? "actor-unavailable" : "not-applicable";
            this.notifyBorderHidden(this.borderRefusalState);
            this.disconnectAnchor();
            this.hideKind("border");
            return;
        }
        if (this.borderZeroScaleWait) {
            // Promotion attempt: re-run the whole border evaluation
            // (exact foreground join, fullscreen/suspended/paint
            // gates, frame, style inputs, pin + z-order proof)
            // rather than trusting this signal. Still-zero resolves
            // back into the wait inside evaluateBorder; any other
            // failed gate tears the anchor down there. Restack mode
            // keeps the terminal fence authoritative.
            this.evaluateBorder(input, "restack");
            return;
        }
        if (!this.borderShownState) {
            this.disconnectAnchor();
            this.hideKind("border");
            return;
        }
        const border = input.presentation.border;
        const fail = (reason: GnomeBorderRefusalReason): void => {
            this.borderRefusalState = reason;
            this.notifyBorderHidden(reason);
            this.disconnectAnchor();
            this.hideKind("border");
        };
        if (!border.visible || border.subject === null || border.outsets === null) {
            fail("not-applicable");
            return;
        }
        const subjectJoin = this.currentJoin(border.subject);
        if (border.subject !== input.presentation.foreground) {
            fail("foreground-mismatch");
            return;
        }
        if (subjectJoin === null
            || subjectJoin.window !== anchor.window
            || subjectJoin.actor !== anchor.actor) {
            fail("join-unavailable");
            return;
        }
        if (this.windowFullscreen(subjectJoin.window)) {
            fail("subject-fullscreen");
            return;
        }
        if (input.suspendedOutput === subjectJoin.out) {
            fail("output-suspended");
            return;
        }
        if (this.actorVisibilityState(subjectJoin.actor) === "invisible") {
            fail("subject-hidden");
            return;
        }
        if (!this.canPaintBorder(subjectJoin.out)) {
            fail("output-unpaintable");
            return;
        }
        const frame = this.readFrame(subjectJoin.window);
        if (frame === null) {
            fail("frame-unreadable");
            return;
        }
        if (!this.overlayAlive(actor)) {
            fail("actor-unavailable");
            return;
        }
        if (!this.proveBorderAbove(actor, subjectJoin.actor)) {
            fail("stacking-failed");
            return;
        }
        const outcome = applyBorderGeometry(actor, frame, border.outsets, subjectJoin.actor);
        if (outcome === "zero-scale") {
            // Scale collapsed to zero mid-animation: hide and wait
            // on the live anchor instead of tearing it down. The
            // next frame signal promotes via evaluateBorder above.
            this.borderZeroScaleWait = true;
            this.borderRefusalState = "zero-scale";
            this.notifyBorderHidden("zero-scale");
            this.hideKind("border");
        } else if (outcome !== "applied") {
            fail("geometry-failed");
        } else {
            this.borderRefusalState = null;
        }
    }

    private evaluateBorder(input: AcceptedInput, mode: "accept" | "restack"): boolean {
        const shownAtEntry = this.borderShownState;
        const fail = (reason: GnomeBorderRefusalReason): boolean => {
            this.borderRefusalState = reason;
            this.notifyBorderHidden(reason, shownAtEntry);
            this.disconnectAnchor();
            this.hideKind("border");
            return false;
        };
        if (mode === "restack" && this.borderTerminalFence) {
            return fail("terminal-fence");
        }
        const presentation = input.presentation;
        const border = presentation.border;
        if (
            !border.visible ||
            border.reason !== "" ||
            border.subject === null ||
            border.subject.length === 0 ||
            border.outsets === null ||
            border.width === null ||
            border.radius === null ||
            border.witness === null
        ) {
            return fail("not-applicable");
        }
        if (!validRectTuple(border.outsets) || !validRectTuple(border.witness.frame)) {
            return fail("invalid-shape");
        }
        if (finiteNumber(border.width) === null || border.width < 0 || finiteNumber(border.radius) === null || border.radius < 0) {
            return fail("invalid-shape");
        }
        // Exact foreground guard: subject, witness, and presentation
        // foreground must name the same live window object + actor.
        if (presentation.foreground.length === 0 || border.subject !== presentation.foreground) {
            return fail("foreground-mismatch");
        }
        if (border.witness.win !== border.subject || border.witness.foreground !== presentation.foreground) {
            return fail("witness-mismatch");
        }
        // The foreground and subject resolutions for this token
        // must agree on the exact window/actor objects: a join
        // that flips between the two calls fails closed instead
        // of painting above the wrong window. The invisible check
        // keeps hidden subjects from painting or rearming via
        // restack, and the fullscreen/suspended/paint gates stay
        // fail-closed on every accept and restack.
        const foregroundJoin = this.currentJoin(presentation.foreground);
        const subjectJoin = this.currentJoin(border.subject);
        if (foregroundJoin === null
            || subjectJoin === null
            || foregroundJoin.window !== subjectJoin.window
            || foregroundJoin.actor !== subjectJoin.actor) {
            return fail("join-unavailable");
        }
        if (this.actorVisibilityState(subjectJoin.actor) === "invisible") {
            return fail("subject-hidden");
        }
        if (this.windowFullscreen(subjectJoin.window)) {
            return fail("subject-fullscreen");
        }
        if (input.suspendedOutput === subjectJoin.out) {
            return fail("output-suspended");
        }
        if (!this.canPaintBorder(subjectJoin.out)) {
            return fail("output-unpaintable");
        }
        // The live anchor, if it already names this exact join.
        // Keeping it avoids disconnect/reconnect churn on every
        // still-zero frame and at promotion; a mismatch is only
        // replaced by the full path below.
        const matchingAnchor = this.anchor !== null
            && this.anchor.token === border.subject
            && this.anchor.window === subjectJoin.window
            && this.anchor.actor === subjectJoin.actor
            ? this.anchor
            : null;
        // A zero-scale promotion (frame signal or restack while
        // waiting) must never substitute a different exact
        // window/actor for the waiting anchor: the fresh joins
        // above proved the current foreground, but if they no
        // longer name the anchored objects this evaluation fails
        // closed and tears the wait down. An explicit accept is
        // new evidence and may re-anchor below.
        if (mode === "restack" && this.borderZeroScaleWait && this.anchor !== null && matchingAnchor === null) {
            return fail("anchor-mismatch");
        }
        const frame = this.readFrame(subjectJoin.window);
        if (frame === null) {
            return fail("frame-unreadable");
        }
        let borderColor = "";
        try {
            borderColor = this.host.kindStyle?.("border") ?? "";
        } catch (error) {
            void error;
            return fail("style-failed");
        }
        const scaleFactor = this.borderStyleScaleFactor();
        const styleKey = this.borderStyleKey(border, borderColor, scaleFactor);
        // Stable fast path (accept or restack): same exact join,
        // order already proves - keep the live anchor connections
        // and actor, refresh geometry in place, no stack setter,
        // no hide/show, no disconnect/reconnect.
        if (
            this.borderShownState &&
            this.anchor !== null &&
            this.anchor.token === border.subject &&
            this.anchor.window === subjectJoin.window &&
            this.anchor.actor === subjectJoin.actor
        ) {
            const existing = this.actors.border;
            if (
                existing !== null &&
                this.overlayAlive(existing) &&
                this.proveBorderAbove(existing, subjectJoin.actor) &&
                applyBorderGeometry(existing, frame, border.outsets, subjectJoin.actor) === "applied"
            ) {
                if (this.appliedBorderStyleKey !== styleKey) {
                    try {
                        this.host.applyBorderStyle?.(existing, border, scaleFactor);
                    } catch (error) {
                        void error;
                        return fail("style-failed");
                    }
                    this.appliedBorderStyleKey = styleKey;
                }
                this.borderZeroScaleWait = false;
                this.borderRefusalState = null;
                return true;
            }
            // Placement no longer satisfies (or geometry unproven):
            // fall through to the full hide/pin/show path below,
            // keeping a matching anchor connected throughout.
        }
        if (matchingAnchor === null) {
            this.disconnectAnchor();
        }
        this.hideKind("border");
        const actor = this.ensureActor("border");
        if (actor === null) {
            return fail("actor-unavailable");
        }
        const outcome = applyBorderGeometry(actor, frame, border.outsets, subjectJoin.actor);
        if (outcome === "zero-scale") {
            // Readable transform, zero scale axis: wait hidden on a
            // live anchor. No style, pin, or show happens here;
            // promotion re-proves all of them. A matching anchor
            // stays connected as-is (no churn on still-zero
            // frames); a fresh one is connected only when there
            // was none. A terminal signal, invalidate,
            // hideRetired, or destroy tears the anchor (and the
            // wait) down via disconnectAnchor.
            if (matchingAnchor === null && !this.connectAnchor(subjectJoin, border.subject)) {
                return fail("anchor-connect-failed");
            }
            this.borderZeroScaleWait = true;
            this.borderRefusalState = "zero-scale";
            this.notifyBorderHidden("zero-scale", shownAtEntry);
            this.hideKind("border");
            return false;
        }
        if (outcome !== "applied") {
            return fail("geometry-failed");
        }
        // Same reused actor with unchanged style inputs keeps its
        // declaration across subjects and hide/show cycles; a new
        // actor had its key reset in ensureActor, so it is styled.
        if (this.appliedBorderStyleKey !== styleKey) {
            try {
                this.host.applyBorderStyle?.(actor, border, scaleFactor);
            } catch (error) {
                void error;
                return fail("style-failed");
            }
            this.appliedBorderStyleKey = styleKey;
        }
        if (!this.pinAbove(actor, subjectJoin.actor) || !this.proveBorderAbove(actor, subjectJoin.actor)) {
            return fail("stacking-failed");
        }
        if (matchingAnchor === null && !this.connectAnchor(subjectJoin, border.subject)) {
            return fail("anchor-connect-failed");
        }
        // Promotion (or a fresh show) ends any zero-scale wait;
        // failures below tear the anchor down via fail(), which
        // clears the wait with it.
        this.borderZeroScaleWait = false;
        if (!this.showKind("border", actor)) {
            return fail("show-failed");
        }
        this.borderRefusalState = null;
        this.notifyBorderShownTransition(shownAtEntry);
        return true;
    }

    // --- underlay ----------------------------------------------------

    private underlayAccepted(found: FoundUnderlay): boolean {
        const verdict = this.host.acceptUnderlay;
        if (typeof verdict === "boolean") {
            return verdict;
        }
        if (typeof verdict === "function") {
            try {
                return verdict(found) === true;
            } catch (error) {
                void error;
                return false;
            }
        }
        return false;
    }

    private evaluateUnderlay(input: AcceptedInput): boolean {
        this.underlayStackingFailedState = false;
        const underlay = input.presentation.underlay;
        if (underlay.status === "hidden") {
            this.effectiveUnderlay = underlay;
            this.hideKind("underlay");
            return false;
        }
        // Unrepresentable is reserved for the explicit host
        // live-proof gate, an invalid core rect, and actual native
        // stacking failure (flagged separately). Transient safety
        // and stale hides stay suspended/pending below: per-capture
        // only, never a stacking verdict and never a latch.
        const degrade = (stackingFailed: boolean): boolean => {
            this.effectiveUnderlay = unrepresentableUnderlay(underlay);
            this.underlayStackingFailedState = stackingFailed;
            this.hideKind("underlay");
            return false;
        };
        const transient = (reason: "suspended" | "pending"): boolean => {
            this.effectiveUnderlay = { status: "hidden", reason, baseRev: underlay.baseRev };
            this.hideKind("underlay");
            return false;
        };
        if (!this.underlayAccepted(underlay)) {
            return degrade(false);
        }
        if (input.suspendedOutput === underlay.homeOut || !this.canPaint(underlay.homeOut)) {
            return transient("suspended");
        }
        if (!validRectTuple(underlay.outer) || underlay.outer[2] <= 0 || underlay.outer[3] <= 0) {
            return degrade(false);
        }
        // One child-order snapshot + one index pass for the whole
        // member set (plus one post-pin snapshot on the full path).
        // Every member needs a readable join; only positively
        // invisible members are skipped. A visible (or
        // visibility-unknown) member whose actor is not a verified
        // window-group child fails closed: skipping it could falsely
        // prove paint over the true lowest stack member.
        const children = this.groupChildren();
        if (children === null) {
            return degrade(true);
        }
        const indices = indexMapOf(children);
        interface VisibleMember {
            readonly win: string;
            readonly actor: NativeWindowActorLike;
            readonly index: number;
        }
        const visible: VisibleMember[] = [];
        let focusedInvisible = false;
        for (const member of underlay.members) {
            const join = this.currentJoin(member.win);
            if (join === null) {
                return transient("pending");
            }
            if (this.actorVisibilityState(join.actor) === "invisible") {
                if (member.win === underlay.win) {
                    focusedInvisible = true;
                }
                continue;
            }
            const index = indices.get(join.actor);
            if (index === undefined || !this.isGroupChild(join.actor, children)) {
                return degrade(true);
            }
            visible.push({ win: member.win, actor: join.actor, index });
        }
        const focused = visible.find((member) => member.win === underlay.win);
        if (focused === undefined) {
            if (focusedInvisible) {
                return transient("pending");
            }
            return degrade(false);
        }
        let lowest = visible[0] as VisibleMember;
        for (const member of visible) {
            if (member.index < lowest.index) {
                lowest = member;
            }
        }
        // Stable fast path (accept or restack): the snapshot already
        // proves order under every member and the rect is unchanged
        // - no pin setter, no hide/show, no rect mutator.
        if (this.underlayShownState) {
            const existing = this.actors.underlay;
            const existingIndex = existing !== null ? indices.get(existing) : undefined;
            if (
                existing !== null &&
                existingIndex !== undefined &&
                this.applyKindStyle("underlay", existing) &&
                this.proveBelowIn(existing, lowest.actor, children, indices) &&
                visible.every((member) => existingIndex < member.index) &&
                this.applyRect("underlay", existing, underlay.outer)
            ) {
                this.effectiveUnderlay = underlay;
                return true;
            }
            // Displaced/failed verify: full path below re-pins.
        }
        this.hideKind("underlay");
        const actor = this.ensureActor("underlay");
        if (actor === null) {
            return degrade(false);
        }
        if (!this.applyKindStyle("underlay", actor)) {
            return degrade(false);
        }
        if (!this.applyRect("underlay", actor, underlay.outer)) {
            return degrade(false);
        }
        const alreadyChild = indices.get(actor) !== undefined && this.isGroupChild(actor, children);
        if (!this.pinBelow(actor, lowest.actor, alreadyChild)) {
            return degrade(true);
        }
        const postChildren = this.groupChildren();
        if (postChildren === null) {
            return degrade(true);
        }
        const postIndices = indexMapOf(postChildren);
        if (!this.proveBelowIn(actor, lowest.actor, postChildren, postIndices)) {
            return degrade(true);
        }
        const actorIndex = postIndices.get(actor) as number;
        for (const member of visible) {
            const memberIndex = postIndices.get(member.actor);
            if (memberIndex === undefined || !(actorIndex < memberIndex)) {
                return degrade(true);
            }
        }
        this.effectiveUnderlay = underlay;
        return this.showKind("underlay", actor);
    }

    // --- preview -----------------------------------------------------

    private evaluatePreview(input: AcceptedInput): boolean {
        let previewSwitch = true;
        try {
            previewSwitch = this.host.previewEnabled?.() !== false;
        } catch (error) {
            void error;
            previewSwitch = false;
        }
        if (!previewSwitch) {
            // Retire the lane: drop the retained preview so a
            // later re-enable + restack cannot resurrect it
            // without a fresh accept carrying a new preview.
            if (input.preview !== null) {
                this.lastInput = { ...input, preview: null };
            }
            this.hideKind("preview");
            return false;
        }
        const preview = input.preview;
        if (preview === null || !previewProducerProven(preview)) {
            this.hideKind("preview");
            return false;
        }
        if (!validRectTuple(preview.rect) || preview.rect[2] <= 0 || preview.rect[3] <= 0) {
            this.hideKind("preview");
            return false;
        }
        if (input.suspendedOutput === preview.sourceOut || !this.canPaint(preview.sourceOut)
            || (preview.domainOut !== preview.sourceOut
                && (input.suspendedOutput === preview.domainOut || !this.canPaint(preview.domainOut)))) {
            this.hideKind("preview");
            return false;
        }
        // The target must join. Keep the preview above the mover too,
        // since its native frame can cover the proposed rectangle.
        const targetJoin = this.currentJoin(preview.win);
        if (targetJoin === null) {
            this.hideKind("preview");
            return false;
        }
        const children = this.groupChildren();
        if (children === null) {
            this.hideKind("preview");
            return false;
        }
        const targetIndex = children.indexOf(targetJoin.actor);
        if (targetIndex < 0) {
            this.hideKind("preview");
            return false;
        }
        let anchorJoin = targetJoin;
        if (preview.win !== input.presentation.foreground) {
            const foregroundJoin = this.currentJoin(input.presentation.foreground);
            if (foregroundJoin !== null && children.indexOf(foregroundJoin.actor) > targetIndex) {
                anchorJoin = foregroundJoin;
            }
        }
        // Stable fast path (accept or restack): order already proves
        // and the rect is unchanged - no pin setter/hide/show.
        if (this.previewShownState) {
            const existing = this.actors.preview;
            if (
                existing !== null &&
                this.overlayAlive(existing) &&
                this.applyKindStyle("preview", existing) &&
                this.proveAbove(existing, anchorJoin.actor, targetJoin.actor) &&
                this.applyRect("preview", existing, preview.rect)
            ) {
                return true;
            }
            // Displaced: full path below re-pins.
        }
        this.hideKind("preview");
        const actor = this.ensureActor("preview");
        if (actor === null) {
            return false;
        }
        if (!this.applyKindStyle("preview", actor)) {
            this.hideKind("preview");
            return false;
        }
        if (!this.applyRect("preview", actor, preview.rect)) {
            this.hideKind("preview");
            return false;
        }
        if (!this.pinAbove(actor, anchorJoin.actor) || !this.proveAbove(actor, anchorJoin.actor, targetJoin.actor)) {
            this.hideKind("preview");
            return false;
        }
        return this.showKind("preview", actor);
    }
}
