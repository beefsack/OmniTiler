// Native presentation adapter (M3): truthful PresentationIngress
// derivation from the same native capture (foreground lifetime,
// active-move window, hidden-workspace verdict, live pager frames
// and stack order, fenced frame witness), the receipt join against
// the submitted witness, the drag-preview join against the input
// tracker's exact active grab, the overlay renderer's host ports
// (live joins, per-output paint gate, St widget factory), and the
// top-bar pager projection. No layout policy lives here:
// core owns eligibility, group geometry and workspace selection,
// and every failure path hides overlays and clears the pager
// projection instead of painting stale shapes.

import St from "gi://St";
import type {
    WorldDragPreview,
    WorldFrameWitnessFact,
    WorldPresentation,
    WorldPresentationUnderlay,
    WorldReply,
    WorldReportPresentationFact,
} from "../../ts/world-client/src/index";
import { incrementU64, isCanonicalU64, isOpaqueId } from "../../ts/world-client/src/index";
import {
    GnomeOverlayRenderer,
    type GnomeOverlayAcceptInput,
    type GnomeOverlayAcceptResult,
    type GnomeOverlayHost,
    type GnomeOverlayKind,
    type LiveWindowJoin,
    type NativeOverlayActorLike,
    type NativeWindowActorLike,
    type NativeWindowGroupLike,
    type NativeWindowLike,
} from "./overlays";
import {
    FALLBACK_APPEARANCE,
    previewStyle,
    underlayStyle,
    type GnomeAppearance,
} from "./appearance";
import type { GnomeTopBarPager } from "./pager";
import type { GnomePagerStrip } from "./pager-strip";
import type { ActiveGrabFacts } from "./input";
import { stableSequenceId, windowLivenessOk, type ObserveSnapshot } from "./observe";
import type { OmnitilerLogger } from "./log";

// Deliberate underlay live-trial gate: default-enabled pending the
// live Overview / `MUTTER_DEBUG=kms` scanout proof in the GNOME live
// guide. Flip to false (single source boolean, no schema) when live
// evidence disproves the insertion route: the renderer then
// strict-hides the underlay as unrepresentable and never allocates
// the underlay widget. Runtime stacking failures are per-capture
// evidence only (diagnosed below, retried on the next fresh
// capture/restack) and never latch this gate off.
export const UNDERLAY_LIVE_TRIAL_ENABLED = true;


// Bounds mirroring the core presentation lanes (KWin precedent):
// stack order truncates at the core order cap, frames at the tighter
// adapter cap that always validates against the inventory bound.
const MAX_PAGER_ORDER = 1024;
const MAX_PAGER_FRAMES = 4096;

// Local structural St widget surface (this module's own seam; the
// shared declarations stay pager-owned). Members are probed with
// typeof because offline fakes and older shells may lack setters.
interface StWidgetLike {
    hide(): void;
    show(): void;
    destroy(): void;
    set_position(x: number, y: number): void;
    set_size(width: number, height: number): void;
    set_reactive?(reactive: boolean): void;
    reactive?: boolean;
    set_style?(style: string | null): void;
    style?: string;
    get_parent(): unknown;
    connect?(signal: string, callback: (...args: never[]) => void): number;
    disconnect?(id: number): void;
}

interface StModuleLike {
    readonly Widget?: new (params?: Record<string, unknown>) => StWidgetLike;
    readonly ThemeContext?: {
        get_for_stage(stage: unknown): unknown;
    };
}

function setWidgetStyle(widget: StWidgetLike, style: string): void {
    try {
        if (typeof widget.set_style === "function") {
            widget.set_style(style);
            return;
        }
    } catch (error) {
        void error;
    }
    try {
        widget.style = style;
    } catch (error) {
        void error;
    }
}

// Lazy St factory for the renderer: a throw here is the honest
// relief valve (renderer strict-hides that kind), never a guess.
function createOverlayWidget(kind: GnomeOverlayKind): NativeOverlayActorLike {
    void kind;
    const st = St as unknown as StModuleLike;
    if (typeof st.Widget !== "function") {
        throw new Error("St.Widget unavailable");
    }
    // No constructor `style` bag and no factory style: the
    // renderer's host kindStyle setter is the only style surface.
    const widget = new st.Widget({ reactive: false });
    return widget as unknown as NativeOverlayActorLike;
}

// Core border width/radius arrive in actor units (scaled once by
// core per output). Inline St CSS px lengths are converted by the
// theme node with the stage scale factor, so expressing actor-unit
// values in CSS px divides by that factor instead of double-scaling.
// An unreadable factor falls back to 1 (unscaled stage).
export function themeScaleFactor(stage: unknown): number {
    try {
        const st = St as unknown as StModuleLike;
        const themeContext = st.ThemeContext;
        if (themeContext === null || themeContext === undefined || typeof themeContext.get_for_stage !== "function") {
            return 1;
        }
        const context: unknown = themeContext.get_for_stage(stage);
        if (context === null || typeof context !== "object" || !("scale_factor" in context)) {
            return 1;
        }
        const factor: unknown = context.scale_factor;
        return typeof factor === "number" && Number.isFinite(factor) && factor > 0 ? factor : 1;
    } catch (error) {
        void error;
        return 1;
    }
}

export function cssPxFromActorUnits(value: number, scaleFactor: number): string {
    return `${Math.round((value / scaleFactor) * 1000) / 1000}px`;
}

function applyBorderStyle(
    actor: NativeOverlayActorLike,
    border: WorldPresentation["border"],
    scaleFactor: number,
    color: string,
): void {
    const widget = actor as unknown as StWidgetLike;
    const width = typeof border.width === "number" && border.width >= 0 ? border.width : 0;
    const radius = typeof border.radius === "number" && border.radius >= 0 ? border.radius : 0;
    // The caller passes the one sample its style key was built
    // from; rendering never resamples the stage scale here.
    setWidgetStyle(
        widget,
        `border: ${cssPxFromActorUnits(width, scaleFactor)} solid ${color}; border-radius: ${cssPxFromActorUnits(radius, scaleFactor)}; background-color: rgba(0, 0, 0, 0);`,
    );
}

// Host ports the extension fills from live Shell state. Every port
// is a fresh read at call time: no retained window, workspace or
// actor object is ever cached by this module.
export interface PresentationAdapterPort {
    // global.window_group as an unknown structural value (cast at
    // the seam; null/foreign reads fail renderer proofs closed).
    readonly windowGroup: () => unknown;
    // Exact live join for one wire token, or null when dead,
    // unlisted, out of scope, or its output is unproven.
    readonly current: (win: string) => LiveWindowJoin | null;
    // Live {out, ws} home for one wire token, or null when unproven.
    readonly liveHome: (win: string) => { readonly out: string; readonly ws: string } | null;
    // Monitor-wide paint permission (underlay + drop preview):
    // false while the Overview is visible/unproven or any window
    // is fullscreen on that monitor; unknown reads fail closed.
    readonly outputPaintable: (out: string) => boolean;
    // Border-only permission: as above, but an ordinary live
    // focused window on that output also proves paint over an
    // unfocused fullscreen window there. Unknown focus fails closed.
    readonly borderPaintable: (out: string) => boolean;
    // The input tracker's exact in-flight grab facts, or null.
    readonly activeGrab: () => ActiveGrabFacts | null;
    // Live foreground token right now ("" for known-none, null for
    // unproven/foreign): preview joins require the exact dragged
    // window, read live rather than from a possibly stale reply.
    readonly focusedWindow: () => string | null;
    // The extension's monotonic native-invalidation watermark.
    readonly invalidWatermark: () => string;
    // Monotonic structural-change watermark (focus/view/
    // eligibility/membership): a capture whose reply arrives after
    // a structural change since its derivation must not re-arm
    // its frame witness. Ordinary geometry does not advance it.
    readonly structuralWatermark: () => string;
    // Window-group child actor -> bound wire token, or null.
    readonly tokenOfActor: (actor: unknown) => string | null;
    // Live Shell stage for St theme scale reads, or null.
    readonly stage: () => unknown;
    // Stored-colour appearance, seeded before first paint and
    // refreshed only by stored-change signals; read fresh at
    // paint/restyle time. Always present: unreadable storage
    // resolves to the single fallback tier in appearance.ts.
    readonly appearance: () => GnomeAppearance;
    // Live owned-mode fact: the only licence for the owned preview
    // arm, since native replies also carry unbound workspace rows.
    readonly ownedMode: () => boolean;
    readonly log: OmnitilerLogger;
}

// Host getters behind the native port: the extension supplies thin
// closures over live runtime state; every native probe and fence
// lives in createNativePresentationPort below.
export interface PresentationPortHost {
    readonly windowGroup: () => unknown;
    readonly stage: () => unknown;
    readonly resolveWindow: (winId: string) => unknown;
    readonly isUnmanaged: (win: unknown) => boolean;
    readonly inScope: (win: unknown) => boolean;
    readonly liveHome: (winId: string) => { readonly out: string; readonly ws: string } | null;
    readonly outputs: () => readonly { readonly out: string; readonly monitorIndex: number | null }[];
    // Overview proof tri-state for the M3 paint gate only: true
    // (visible), false (proved hidden), or null (unknown). A
    // boolean reading cannot be used here: the M2 host read
    // collapses unknown/throwing reads to false, which must not
    // count as hidden proof for M3 paint.
    readonly overviewVisible: () => boolean | null;
    readonly monitorFullscreen: (monitorIndex: number) => boolean | null;
    readonly activeGrab: () => ActiveGrabFacts | null;
    readonly focusedWindowObject: () => unknown;
    readonly invalidWatermark: () => string;
    readonly structuralWatermark: () => string;
    readonly appearance: () => GnomeAppearance;
    readonly ownedMode: () => boolean;
    readonly log: OmnitilerLogger;
}

// Tri-state fullscreen read: only a boolean proves state;
// missing/throwing/non-boolean is unknown (null). The renderer's
// boolean probe maps missing to not-fullscreen, which would fail open.
function liveFullscreenState(win: object): boolean | null {
    const rec = win as { is_fullscreen?: unknown };
    if (typeof rec.is_fullscreen !== "function") {
        return null;
    }
    try {
        const value: unknown = (rec.is_fullscreen as () => unknown).call(win);
        return value === true ? true : value === false ? false : null;
    } catch (error) {
        void error;
        return null;
    }
}

// Native PresentationAdapterPort over opaque live Meta objects:
// exact live joins (never retained objects), O(1) unmanaging fence
// via the host WeakSet mark, scope fence, per-output paint gate.
export function createNativePresentationPort(host: PresentationPortHost): PresentationAdapterPort {
    // Shared foundation: only a proved-hidden Overview and a
    // proved output row may paint; unknown/throwing reads fail closed.
    const provedMonitorIndex = (out: string): number | null => {
        try {
            if (host.overviewVisible() !== false) {
                return null;
            }
        } catch (error) {
            void error;
            return null;
        }
        let row: { readonly out: string; readonly monitorIndex: number | null } | undefined;
        try {
            row = host.outputs().find((o) => o.out === out);
        } catch (error) {
            void error;
            return null;
        }
        return row?.monitorIndex ?? null;
    };
    type WindowArg = Parameters<typeof stableSequenceId>[0];
    return {
        windowGroup: (): unknown => {
            try {
                return host.windowGroup();
            } catch (error) {
                void error;
                return null;
            }
        },
        current: (winId: string): LiveWindowJoin | null => {
            let win: unknown = null;
            try {
                win = host.resolveWindow(winId);
            } catch (error) {
                void error;
                return null;
            }
            if (win === null || win === undefined || typeof win !== "object") {
                return null;
            }
            try {
                if (host.isUnmanaged(win) || !host.inScope(win)) {
                    return null;
                }
            } catch (error) {
                void error;
                return null;
            }
            const winRec = win as { get_compositor_private?: unknown; get_monitor?: unknown };
            if (typeof winRec.get_compositor_private !== "function") {
                return null;
            }
            let actor: unknown = null;
            try {
                actor = (winRec.get_compositor_private as () => unknown).call(win);
            } catch (error) {
                void error;
                return null;
            }
            if (actor === null || actor === undefined || typeof actor !== "object") {
                return null;
            }
            // MetaWindowActor-only liveness, probed optionally:
            // plain actors without the method are not condemned by
            // its absence, but a present method must prove alive.
            if ("is_destroyed" in actor && typeof actor.is_destroyed === "function") {
                try {
                    if (actor.is_destroyed() !== false) {
                        return null;
                    }
                } catch (error) {
                    void error;
                    return null;
                }
            }
            if (typeof winRec.get_monitor !== "function") {
                return null;
            }
            let monitor: unknown = null;
            try {
                monitor = (winRec.get_monitor as () => unknown).call(win);
            } catch (error) {
                void error;
                return null;
            }
            if (typeof monitor !== "number" || !Number.isSafeInteger(monitor) || monitor < 0) {
                return null;
            }
            let row: { readonly out: string; readonly monitorIndex: number | null } | undefined;
            try {
                row = host.outputs().find((o) => o.monitorIndex === monitor);
            } catch (error) {
                void error;
                return null;
            }
            if (row === undefined) {
                return null;
            }
            // Boundary casts: the live Meta objects carry the exact
            // structural surface the renderer probes member-wise.
            const nativeWindow: NativeWindowLike = win as unknown as NativeWindowLike;
            const nativeActor: NativeWindowActorLike = actor as unknown as NativeWindowActorLike;
            return { window: nativeWindow, actor: nativeActor, out: row.out };
        },
        liveHome: (winId: string): { out: string; ws: string } | null => {
            try {
                return host.liveHome(winId);
            } catch (error) {
                void error;
                return null;
            }
        },
        outputPaintable: (out: string): boolean => {
            const monitorIndex = provedMonitorIndex(out);
            if (monitorIndex === null) {
                return false;
            }
            try {
                // Native per-monitor proof (covers background and
                // unmanaged fullscreen windows identically); any
                // non-false read fails closed.
                return host.monitorFullscreen(monitorIndex) === false;
            } catch (error) {
                void error;
                return false;
            }
        },
        borderPaintable: (out: string): boolean => {
            const monitorIndex = provedMonitorIndex(out);
            if (monitorIndex === null) {
                return false;
            }
            // No fullscreen anywhere on the monitor: paint as on
            // HEAD, whatever the focus state.
            let monitorFullscreen: boolean | null = null;
            try {
                monitorFullscreen = host.monitorFullscreen(monitorIndex);
            } catch (error) {
                void error;
            }
            if (monitorFullscreen === false) {
                return true;
            }
            // Otherwise only a live ordinary focused window on
            // this monitor proves paint; null/throwing focus,
            // another monitor, or unreadable state fail closed.
            let focus: unknown;
            try {
                focus = host.focusedWindowObject();
            } catch (error) {
                void error;
                return false;
            }
            if (focus === null || focus === undefined || typeof focus !== "object") {
                return false;
            }
            const focusRec = focus as { get_monitor?: unknown };
            if (typeof focusRec.get_monitor !== "function") {
                return false;
            }
            let monitor: unknown;
            try {
                monitor = (focusRec.get_monitor as () => unknown).call(focus);
            } catch (error) {
                void error;
                return false;
            }
            if (monitor !== monitorIndex) {
                return false;
            }
            return liveFullscreenState(focus) === false;
        },
        activeGrab: (): ActiveGrabFacts | null => host.activeGrab(),
        focusedWindow: (): string | null => {
            let focus: unknown = null;
            try {
                focus = host.focusedWindowObject();
            } catch (error) {
                void error;
                return null;
            }
            if (focus === null || focus === undefined) {
                return "";
            }
            if (typeof focus !== "object") {
                return null;
            }
            try {
                if (!windowLivenessOk(focus as WindowArg)) {
                    return null;
                }
                if (!host.inScope(focus)) {
                    return null;
                }
                return stableSequenceId(focus as WindowArg);
            } catch (error) {
                void error;
                return null;
            }
        },
        ownedMode: (): boolean => {
            try {
                return host.ownedMode() === true;
            } catch (error) {
                void error;
                return false;
            }
        },
        invalidWatermark: (): string => host.invalidWatermark(),
        structuralWatermark: (): string => host.structuralWatermark(),
        stage: (): unknown => {
            try {
                return host.stage();
            } catch (error) {
                void error;
                return null;
            }
        },
        tokenOfActor: (actor: unknown): string | null => {
            if (actor === null || actor === undefined || typeof actor !== "object") {
                return null;
            }
            if (!("get_meta_window" in actor) || typeof actor.get_meta_window !== "function") {
                return null;
            }
            let win: unknown = null;
            try {
                win = actor.get_meta_window();
            } catch (error) {
                void error;
                return null;
            }
            if (win === null || win === undefined || typeof win !== "object") {
                return null;
            }
            try {
                return stableSequenceId(win as WindowArg);
            } catch (error) {
                void error;
                return null;
            }
        },
        appearance: host.appearance,
        log: host.log,
    };
}

export interface BuildReportPresentationMaterial {
    readonly fact: WorldReportPresentationFact;
    readonly witness: WorldFrameWitnessFact | null;
}

// Minimal renderer surface the adapter drives (the real
// GnomeOverlayRenderer satisfies it; tests inject a recording fake).
export interface OverlayRendererLike {
    accept(input: GnomeOverlayAcceptInput): GnomeOverlayAcceptResult;
    hideRetired(input: GnomeOverlayAcceptInput, kinds: readonly GnomeOverlayKind[]): GnomeOverlayAcceptResult;
    restack(): GnomeOverlayAcceptResult;
    restyle?(): GnomeOverlayAcceptResult;
    invalidate(): void;
    destroy(): void;
}

export interface GnomePresentationAdapterOptions {
    readonly createRenderer?: (host: GnomeOverlayHost) => OverlayRendererLike;
    // Second pager surface (pager-strip.ts) projected alongside
    // the menu pager; either may be absent or unready without
    // affecting the other.
    readonly strip?: GnomePagerStrip | null;
}

// --- pure ingress derivations (snapshot-only, unit-testable) -------

export function deriveHiddenWorkspace(snapshot: ObserveSnapshot): boolean {
    const focused = snapshot.focusedGlobal;
    if (focused === "") {
        return false;
    }
    const row = snapshot.windows.find((w) => w.win === focused);
    if (row === undefined) {
        return false;
    }
    // Sticky windows are visible on every workspace.
    if (row.alwaysOnAllWorkspaces === true) {
        return false;
    }
    // An unproven home cannot prove the foreground is shown:
    // fail closed toward hidden (core also hides on unknown lanes).
    if (row.nativeWs === null) {
        return true;
    }
    const currents = new Set<string>();
    for (const fact of snapshot.native) {
        if (fact.current !== "") {
            currents.add(fact.current);
        }
    }
    return !currents.has(row.nativeWs);
}

export function deriveMoveWindow(snapshot: ObserveSnapshot, facts: ActiveGrabFacts | null): string {
    if (facts === null || facts.stale || facts.kind !== "move" || facts.token === null) {
        return "";
    }
    // Core arms the underlay move trigger only when the moving
    // window is the staged foreground itself.
    return facts.token === snapshot.focusedGlobal && facts.token !== "" ? facts.token : "";
}

export function derivePagerFrames(snapshot: ObserveSnapshot): WorldReportPresentationFact["pagerFrames"] {
    return snapshot.windows.slice(0, MAX_PAGER_FRAMES).map((w) => ({
        win: w.win,
        // A minimized window has no visible frame: null, never a
        // stale last geometry (the core keeps no miniature for it).
        live: w.minimized ? null : { x: w.rect.x, y: w.rect.y, w: w.rect.w, h: w.rect.h },
    }));
}

// Stack order joins the live window-group child order (topmost
// first) against the emitted window set only: unknown/foreign
// children drop, duplicates keep first occurrence, and an
// unprovable walk rides empty (core renders no members rather
// than a fabricated order). List order is never stacking proof.
export function derivePagerOrder(
    stackTopFirst: readonly string[] | null,
    emitted: readonly string[],
): string[] {
    if (stackTopFirst === null) {
        return [];
    }
    const emittedSet = new Set(emitted);
    const seen = new Set<string>();
    const order: string[] = [];
    for (const token of stackTopFirst) {
        if (order.length >= MAX_PAGER_ORDER) {
            break;
        }
        if (!emittedSet.has(token) || seen.has(token)) {
            continue;
        }
        seen.add(token);
        order.push(token);
    }
    return order;
}

// Adapter-local frame witness (KWin deriveLocalFrameWitness shape):
// the extension's invalidation watermark fences the whole capture;
// any reentrant invalidation, incomplete inventory, unknown or
// unjoined foreground, closure, minimized row or unreadable frame
// suppresses only witness/paint while the report stays alive.
// Core joins identity only, so exactness here is the adapter
// boundary: mint only when the same-capture row joins exactly.
export function mintFrameWitness(
    snapshot: ObserveSnapshot,
    closed: readonly string[],
    fenceStart: string | null,
    fenceEnd: string | null,
): WorldFrameWitnessFact | null {
    if (typeof fenceStart !== "string" || fenceStart === "" || fenceStart !== fenceEnd) {
        return null;
    }
    if (!isCanonicalU64(fenceStart) || incrementU64(fenceStart) === null) {
        return null;
    }
    if (snapshot.complete !== true || snapshot.foregroundKnown !== true) {
        return null;
    }
    const foreground = snapshot.focusedGlobal;
    if (foreground === "" || !isOpaqueId(foreground)) {
        return null;
    }
    if (closed.includes(foreground)) {
        return null;
    }
    const row = snapshot.windows.find((w) => w.win === foreground);
    if (row === undefined || row.minimized) {
        return null;
    }
    const { x, y, w, h } = row.rect;
    if (!Number.isInteger(x) || !Number.isInteger(y) || !Number.isInteger(w) || !Number.isInteger(h)
        || w <= 0 || h <= 0) {
        return null;
    }
    return { win: foreground, obs: fenceStart, frame: [x, y, w, h], foreground };
}

// Receipt join: the reply border witness must be the exact tuple
// this adapter submitted for the capture that produced the reply
// (broker stamps only top-level fields, so the presentation
// witness survives verbatim; anything else is unproven paint).
export function witnessReceiptMatches(
    submitted: WorldFrameWitnessFact | null,
    echoed: WorldFrameWitnessFact | null,
): boolean {
    if (submitted === null || echoed === null) {
        return false;
    }
    return submitted.win === echoed.win
        && submitted.obs === echoed.obs
        && submitted.foreground === echoed.foreground
        && submitted.frame.length === 4
        && echoed.frame.length === 4
        && submitted.frame[0] === echoed.frame[0]
        && submitted.frame[1] === echoed.frame[1]
        && submitted.frame[2] === echoed.frame[2]
        && submitted.frame[3] === echoed.frame[3];
}

// --- adapter ---------------------------------------------------------

type BoundPreview = {
    readonly kind: "native";
    readonly row: WorldDragPreview;
    readonly sourceBind: string | null;
    readonly domainBind: string;
} | {
    readonly kind: "owned";
    readonly row: WorldDragPreview;
};

function previewWorkspaceBind(workspaces: WorldReply["workspaces"], out: string, logical: string): string | null {
    const match = workspaces.find((row) => row.out === out && row.id === logical && row.exist);
    if (match === undefined || match.bind === "") {
        return null;
    }
    return workspaces.some((row) => row.out === out && row.bind === match.bind && row.id !== logical && row.exist)
        ? null
        : match.bind;
}

function bindPreview(reply: WorldReply, ownedMode: boolean): BoundPreview | null {
    const row = reply.dragPreview;
    if (row === null) {
        return null;
    }
    // The preview carries logical workspaces; Shell reports native ids.
    // The destination bind must always resolve. The source bind may
    // be empty once the source workspace empties (its sole window
    // rehomed cross-output); validatePreview then only accepts via
    // the crossed-output arm against the proved domain bind.
    const sourceBind = previewWorkspaceBind(reply.workspaces, row.sourceOut, row.sourceWs);
    const domainBind = row.sourceOut === row.domainOut && row.sourceWs === row.domainWs
        ? sourceBind
        : previewWorkspaceBind(reply.workspaces, row.domainOut, row.domainWs);
    if (domainBind !== null) {
        return { kind: "native", row, sourceBind, domainBind };
    }
    // Owned arm, licensed only by the explicit owned-mode read: an
    // empty bind alone cannot discriminate, since native replies
    // also carry unbound rows (trailing spares, native-free and
    // migrated logicals publish None bindings beside bound ones).
    // Core's publish prune already guarantees a live preview's
    // domain is its output's shown view and a distinct target is
    // homed there, so no reply rows are rechecked here; the live
    // fences in validatePreview carry the safety proof.
    return ownedMode ? { kind: "owned", row } : null;
}

export class GnomePresentationAdapter {
    private readonly port: PresentationAdapterPort;
    private readonly pager: GnomeTopBarPager | null;
    private readonly strip: GnomePagerStrip | null;
    private readonly renderer: OverlayRendererLike;
    private disposed = false;
    private pendingWitness: WorldFrameWitnessFact | null = null;
    private pendingStructural: string | null = null;
    private lastSnapshot: ObserveSnapshot | null = null;
    private lastPresentation: WorldPresentation | null = null;
    private lastPreview: BoundPreview | null = null;
    private lastResult: GnomeOverlayAcceptResult | null = null;
    private suspendedOutput: string | null = null;
    private underlayDiagEpisode = false;
    // First determining border refusal per focused-window/reason
    // episode, for comparison only (never logged): repeats stay
    // silent until success, no applicable border, or teardown
    // clears it. Subject ids are held solely to key the episode.
    // Single slot by design: a reason transition replaces the
    // episode and logs again, since a different determining check
    // is a new first refusal, not a repeat of the old one.
    private borderRefusalEpisode: { readonly subject: string; readonly reason: string } | null = null;
    // Style strings memoised per resolved appearance object:
    // the host returns the same object until a stored-change
    // signal refreshes it, so accept/restack evaluations reuse
    // the strings instead of rebuilding them per call.
    private cachedAppearance: GnomeAppearance | null = null;
    private cachedUnderlayStyle = "";
    private cachedPreviewStyle = "";
    // Scale changes arrive here and enter the paint-only restyle.
    private themeContext: unknown = null;
    private themeContextHandlerId: number | null = null;

    constructor(
        port: PresentationAdapterPort,
        pager: GnomeTopBarPager | null,
        options: GnomePresentationAdapterOptions = {},
    ) {
        this.port = port;
        this.pager = pager;
        this.strip = options.strip ?? null;
        // Both host gates share the disposed/suspended safeguards;
        // only the port read differs (monitor-wide vs border-only).
        const paintGate = (read: (out: string) => boolean): ((out: string) => boolean) => {
            return (out: string): boolean => {
                if (this.disposed || out.length === 0) {
                    return false;
                }
                if (this.suspendedOutput !== null && out === this.suspendedOutput) {
                    return false;
                }
                try {
                    return read(out) === true;
                } catch (error) {
                    void error;
                    return false;
                }
            };
        };
        const host: GnomeOverlayHost = {
            get windowGroup(): NativeWindowGroupLike {
                // Boundary cast: the port returns the live Shell
                // window group untyped; the renderer probes every
                // member with typeof before trusting it.
                const group: unknown = port.windowGroup();
                return group as NativeWindowGroupLike;
            },
            createWidget: createOverlayWidget,
            current: (win: string): LiveWindowJoin | null => {
                if (this.disposed) {
                    return null;
                }
                try {
                    return port.current(win);
                } catch (error) {
                    void error;
                    return null;
                }
            },
            canPaint: paintGate((out: string): boolean => port.outputPaintable(out)),
            canPaintBorder: paintGate((out: string): boolean => port.borderPaintable(out)),
            acceptUnderlay: (): boolean => UNDERLAY_LIVE_TRIAL_ENABLED,
            borderStyleScale: (): number => {
                let stage: unknown = null;
                try {
                    stage = port.stage();
                } catch (error) {
                    void error;
                    stage = null;
                }
                return themeScaleFactor(stage);
            },
            applyBorderStyle: (actor, border, scaleFactor): void => {
                applyBorderStyle(actor, border, scaleFactor, this.currentAppearance().colors.border);
            },
            kindStyle: (kind: GnomeOverlayKind): string | null => {
                const appearance = this.currentAppearance();
                if (kind === "border") {
                    return appearance.colors.border;
                }
                if (kind === "underlay" || kind === "preview") {
                    if (this.cachedAppearance !== appearance) {
                        this.cachedAppearance = appearance;
                        this.cachedUnderlayStyle = underlayStyle(appearance.colors);
                        this.cachedPreviewStyle = previewStyle(appearance.colors);
                    }
                    return kind === "underlay" ? this.cachedUnderlayStyle : this.cachedPreviewStyle;
                }
                return null;
            },
            previewEnabled: (): boolean => this.currentAppearance().dragPreviewEnabled,
            onBorderHidden: (reason): void => {
                if (this.disposed) {
                    return;
                }
                // Frame-signal transitions land between replies:
                // keep the retained result truthful for the
                // fullscreen retirement read, not just the log.
                if (this.lastResult !== null) {
                    this.lastResult = { ...this.lastResult, borderShown: false, borderRefusal: reason };
                }
                if (reason === "zero-scale") {
                    return;
                }
                const border = this.lastPresentation?.border;
                if (border === undefined || !border.visible) {
                    return;
                }
                this.noteBorderRefusal(border.subject, reason);
            },
            onBorderShown: (): void => {
                if (this.disposed) {
                    return;
                }
                if (this.lastResult !== null) {
                    this.lastResult = { ...this.lastResult, borderShown: true, borderRefusal: null };
                }
                this.clearBorderRefusal();
            },
        };
        this.renderer = options.createRenderer !== undefined
            ? options.createRenderer(host)
            : new GnomeOverlayRenderer(host);
        this.connectThemeContext();
    }

    isDisposed(): boolean {
        return this.disposed;
    }

    // Capture fence open: read before captureObservation so any
    // invalidation landing during the snapshot breaks the witness.
    beginFence(): string {
        try {
            return this.port.invalidWatermark();
        } catch (error) {
            void error;
            return "";
        }
    }

    // Truthful ingress material for one capture round. Called by
    // the entry right after the snapshot lands; the fence end is
    // read here so the witness covers snapshot + derivation.
    deriveIngress(
        snapshot: ObserveSnapshot,
        closed: readonly string[],
        fenceStart: string | null,
    ): BuildReportPresentationMaterial {
        this.lastSnapshot = snapshot;
        let fenceEnd: string | null = null;
        if (fenceStart !== null) {
            try {
                fenceEnd = this.port.invalidWatermark();
            } catch (error) {
                void error;
                fenceEnd = null;
            }
        }
        const witness = mintFrameWitness(snapshot, closed, fenceStart, fenceEnd);
        this.pendingWitness = witness;
        try {
            this.pendingStructural = this.port.structuralWatermark();
        } catch (error) {
            void error;
            this.pendingStructural = null;
        }
        let grabFacts: ActiveGrabFacts | null = null;
        try {
            grabFacts = this.port.activeGrab();
        } catch (error) {
            void error;
            grabFacts = null;
        }
        return {
            fact: {
                foreground: snapshot.focusedGlobal,
                moveWindow: deriveMoveWindow(snapshot, grabFacts),
                hiddenWorkspace: deriveHiddenWorkspace(snapshot),
                // GNOME has no modifier-chord source in this lane;
                // the underlay move arm above is the live trigger.
                chordHeld: false,
                pagerOrder: derivePagerOrder(
                    this.walkStackTokensTopFirst(),
                    snapshot.windows.map((w) => w.win),
                ),
                pagerFrames: derivePagerFrames(snapshot),
            },
            witness,
        };
    }

    // Accept one ready, non-stale reply: receipt-join the border
    // witness, join the preview to the exact active grab, render,
    // then project the pager rows verbatim. The pager consumes the
    // core presentation untouched by the local border veto.
    acceptReply(reply: WorldReply): GnomeOverlayAcceptResult | null {
        if (this.disposed) {
            return null;
        }
        const presentation = reply.presentation;
        // A capture derived before a structural change (or whose
        // pending fence was invalidated away) must not re-arm ANY
        // old shape: border, underlay, preview all reject, and the
        // pager projection is not refreshed from the stale view.
        let structuralMismatch = false;
        if (this.pendingStructural === null) {
            structuralMismatch = true;
        } else {
            try {
                structuralMismatch = this.port.structuralWatermark() !== this.pendingStructural;
            } catch (error) {
                void error;
                structuralMismatch = true;
            }
        }
        let effectiveBorder = presentation.border;
        let preRefusal: string | null = null;
        if (presentation.border.visible && structuralMismatch) {
            preRefusal = "structural";
            effectiveBorder = { ...presentation.border, visible: false };
        } else if (presentation.border.visible
            && !witnessReceiptMatches(this.pendingWitness, presentation.border.witness)) {
            preRefusal = "witness-mismatch";
            effectiveBorder = { ...presentation.border, visible: false };
        }
        if (preRefusal !== null) {
            this.noteBorderRefusal(presentation.border.subject, preRefusal);
        } else if (!presentation.border.visible || presentation.border.subject === null) {
            this.clearBorderRefusal();
        }
        const effectiveUnderlay: WorldPresentationUnderlay = structuralMismatch
            ? { status: "hidden", reason: "suspended", baseRev: null }
            : presentation.underlay;
        const adjusted: WorldPresentation = effectiveBorder === presentation.border
            && effectiveUnderlay === presentation.underlay
            ? presentation
            : { ...presentation, border: effectiveBorder, underlay: effectiveUnderlay };
        if (structuralMismatch) {
            this.port.log.debug("event=presentation-structurally-fenced-hidden");
        }
        this.suspendedOutput = presentation.suspendedOutput;
        // Only a fresh accepted reply can arm a preview, including
        // its logical-to-native bindings, after invalidation or disable.
        const boundPreview = structuralMismatch || !this.previewEnabled() ? null : bindPreview(reply, this.port.ownedMode() === true);
        const preview = this.validatePreview(boundPreview);
        this.lastPresentation = adjusted;
        // Retain only a preview that passed its join; a rejected one was never
        // shown and must not make a later restack invalidate other overlays.
        this.lastPreview = preview !== null ? boundPreview : null;
        let result: GnomeOverlayAcceptResult;
        try {
            result = this.renderer.accept({
                presentation: adjusted,
                preview,
                suspendedOutput: presentation.suspendedOutput,
            });
        } catch (error) {
            void error;
            this.port.log.warn("event=overlay-accept-failed");
            return null;
        }
        this.lastResult = result;
        if (preRefusal === null && effectiveBorder.visible && effectiveBorder.subject !== null) {
            if (result.borderShown) {
                this.clearBorderRefusal();
            } else if (result.borderRefusal !== "zero-scale") {
                // Zero-scale is a transient animation wait on a
                // live anchor, not a refusal: the next frame
                // signal re-proves or refuses for a real reason.
                this.noteBorderRefusal(effectiveBorder.subject, result.borderRefusal ?? "renderer-refused");
            }
        }
        this.observeUnderlay(result, effectiveUnderlay);
        if (!structuralMismatch) {
            this.projectPager(presentation);
        }
        return result;
    }

    private noteBorderRefusal(subject: string | null, reason: string): void {
        if (subject === null || subject.length === 0) {
            return;
        }
        const episode = this.borderRefusalEpisode;
        if (episode !== null && episode.subject === subject && episode.reason === reason) {
            return;
        }
        this.borderRefusalEpisode = { subject, reason };
        try {
            // Ordinary desktop events (fullscreen entry, focused
            // close, animation waits) are expected refusals: debug
            // only. A witness mismatch means the border almost
            // painted on stale evidence - the one warn.
            const line = `event=presentation-border-refused reason=${reason}`;
            if (reason === "witness-mismatch") {
                this.port.log.warn(line);
            } else {
                this.port.log.debug(line);
            }
        } catch (error) {
            void error;
        }
    }

    private clearBorderRefusal(): void {
        this.borderRefusalEpisode = null;
    }

    // Stored appearance changed: repaint resolved colours in
    // place from retained shapes (no fresh reply, no capture).
    // Disabling the drag preview retires only the preview lane
    // (renderer strict-hides it and drops its retained input;
    // the raw copy drops here too) while border/underlay keep
    // their valid paint; re-enabling never resurrects it
    // without a fresh accepted reply.
    restyleAppearance(): void {
        if (this.disposed) {
            return;
        }
        if (this.pager !== null) {
            try {
                this.pager.setHighlightStyle?.(this.currentAppearance().colors.pagerHighlight);
            } catch (error) {
                void error;
            }
        }
        if (this.strip !== null) {
            try {
                this.strip.setHighlightStyle(this.currentAppearance().colors.pagerHighlight);
            } catch (error) {
                void error;
            }
        }
        if (!this.previewEnabled()) {
            this.lastPreview = null;
        }
        if (typeof this.renderer.restyle !== "function" || this.lastPresentation === null) {
            return;
        }
        let result: GnomeOverlayAcceptResult;
        try {
            result = this.renderer.restyle();
        } catch (error) {
            void error;
            return;
        }
        this.lastResult = result;
        if (this.lastPresentation.border.visible && this.lastPresentation.border.subject !== null) {
            if (result.borderShown) {
                this.clearBorderRefusal();
            } else if (result.borderRefusal !== "zero-scale") {
                this.noteBorderRefusal(this.lastPresentation.border.subject, result.borderRefusal ?? "renderer-refused");
            }
        }
        this.observeUnderlay(result, this.lastPresentation.underlay);
    }

    // Display 'restacked': re-pin/re-prove from the retained input.
    // The renderer re-reads every join live; nothing is resurrected
    // after invalidate() because the retained input is dropped there.
    // Stale anchors are fenced by the real invalidations (focus,
    // view, eligibility, overview, capture fences) that clear the
    // retained input first, so the renderer may re-pin the shapes
    // its retained presentation still legitimately carries.
    restack(): GnomeOverlayAcceptResult | null {
        if (this.disposed || this.lastPresentation === null) {
            return null;
        }
        // Live foreground re-read before any re-pin: a missed or
        // out-of-order focus change must not paint retained shapes
        // for the old foreground. An accepted preview is likewise
        // revalidated against the live grab or fenced.
        let liveForeground: string | null = null;
        try {
            liveForeground = this.port.focusedWindow();
        } catch (error) {
            void error;
            liveForeground = null;
        }
        if (liveForeground === null || liveForeground !== this.lastPresentation.foreground) {
            this.invalidate();
            return null;
        }
        if (this.lastPreview !== null && this.validatePreview(this.lastPreview) === null) {
            this.invalidate();
            return null;
        }
        let result: GnomeOverlayAcceptResult;
        try {
            result = this.renderer.restack();
        } catch (error) {
            void error;
            return null;
        }
        this.lastResult = result;
        if (this.lastPresentation.border.visible && result.borderShown) {
            this.clearBorderRefusal();
        } else if (this.lastPresentation.border.visible && !result.borderShown && result.borderRefusal !== "zero-scale") {
            this.noteBorderRefusal(this.lastPresentation.border.subject, result.borderRefusal ?? "renderer-refused");
        } else if (!this.lastPresentation.border.visible) {
            this.clearBorderRefusal();
        }
        this.observeUnderlay(result, this.lastPresentation.underlay);
        return result;
    }

    // Native fullscreen occupancy changed on some output (the
    // display signal carries no monitor argument). Hide-only with
    // retirement: a safety LOSS on a retained surface's output
    // (border subject, preview source OR domain, underlay home)
    // irreversibly revokes that shape from the retained input -
    // the hide-only retirement passes it hidden/absent and the
    // retained copy is rewritten, so a later restack (even after
    // native exit) cannot resurrect it; only a fresh covering
    // reply re-arms. Unaffected outputs keep their paint. An exit
    // (paintable again, no loss) does nothing here. Retirement
    // never re-enters renderer.accept(): accept would clear the
    // renderer's border terminal fence and could re-show a border
    // the renderer already fenced internally on a terminal signal.
    handleFullscreenChanged(): GnomeOverlayAcceptResult | null {
        if (this.disposed || this.lastPresentation === null) {
            return null;
        }
        const retained = this.lastPresentation;
        const shown = this.lastResult;
        // Cached per output, fail-closed on throw. Border reads
        // the focused-window gate; underlay/preview stay monitor-wide.
        const cachedGate = (read: (out: string) => boolean): ((out: string) => boolean) => {
            const cache = new Map<string, boolean>();
            return (out: string): boolean => {
                const cached = cache.get(out);
                if (cached !== undefined) {
                    return cached;
                }
                let value = false;
                try {
                    value = read(out) === true;
                } catch (error) {
                    void error;
                    value = false;
                }
                cache.set(out, value);
                return value;
            };
        };
        const paintable = cachedGate((out: string): boolean => this.port.outputPaintable(out));
        const borderPaintable = cachedGate((out: string): boolean => this.port.borderPaintable(out));
        let borderOut: string | null = null;
        if (retained.border.subject !== null) {
            try {
                const join = this.port.current(retained.border.subject);
                if (join !== null) {
                    borderOut = join.out;
                }
            } catch (error) {
                void error;
            }
        }
        const previewRow = this.lastPreview?.row;
        // Fail closed: a visible border whose subject cannot be
        // joined (unjoined, throwing, or subjectless) has no
        // provable output coverage, so it retires exactly like an
        // unpaintable one instead of staying up on stale state.
        const borderLoss = retained.border.visible && (borderOut === null || !borderPaintable(borderOut));
        const previewLoss = previewRow !== undefined
            && (!paintable(previewRow.domainOut) || !paintable(previewRow.sourceOut));
        const underlayLoss = retained.underlay.status === "found"
            && !paintable(retained.underlay.homeOut);
        if (!borderLoss && !previewLoss && !underlayLoss) {
            return null;
        }
        const borderRetired = borderLoss || (retained.border.visible && shown?.borderShown !== true);
        const underlayRetired = underlayLoss
            || (retained.underlay.status === "found" && shown?.underlayShown !== true);
        const border = borderRetired
            ? { ...retained.border, visible: false }
            : retained.border;
        const underlay: WorldPresentationUnderlay = underlayRetired
            ? { status: "hidden", reason: "suspended", baseRev: null }
            : retained.underlay;
        const presentation: WorldPresentation = border === retained.border && underlay === retained.underlay
            ? retained
            : { ...retained, border, underlay };
        this.lastPresentation = presentation;
        if (previewLoss) {
            this.lastPreview = null;
        }
        const preview = !previewLoss && shown?.previewShown === true
            ? this.validatePreview(this.lastPreview)
            : null;
        this.suspendedOutput = retained.suspendedOutput;
        const kinds: GnomeOverlayKind[] = [];
        if (borderRetired) {
            kinds.push("border");
        }
        if (underlayRetired) {
            kinds.push("underlay");
        }
        if (previewLoss) {
            kinds.push("preview");
        }
        let result: GnomeOverlayAcceptResult;
        try {
            result = this.renderer.hideRetired({
                presentation,
                preview,
                suspendedOutput: retained.suspendedOutput,
            }, kinds);
        } catch (error) {
            void error;
            return null;
        }
        this.lastResult = result;
        if (borderRetired && retained.border.visible) {
            this.noteBorderRefusal(retained.border.subject, "fullscreen-retired");
        } else if (result.borderShown) {
            this.clearBorderRefusal();
        }
        this.observeUnderlay(result, retained.underlay);
        return result;
    }

    // The native grab just terminated: preview and underlay must
    // not outlive the gesture for even one capture round, whether
    // or not the preview was the shown surface. Border and
    // underlay re-accept from the terminal capture that follows.
    // (Stale replies during a drag deliberately replay nothing:
    // the already-painted preview stays until a fresh covering
    // reply, never a broad stale re-accept.)
    noteGestureTerminal(): void {
        if (this.disposed) {
            return;
        }
        // Always invalidate, even when nothing was ever shown: a
        // drag capture may be in flight (pending fence armed) while
        // lastResult is null, and its late reply must not paint the
        // stale move-triggered shapes after the grab ended.
        this.invalidate();
    }

    // Freshness loss (overview showing, encode/transport failure,
    // stale reply, gesture terminal): strict-hide every overlay
    // and drop all retained shapes so nothing can resurrect them
    // without a fresh accepted reply. The pager projection is a
    // panel surface, not a window overlay, and survives this.
    invalidate(): void {
        if (this.disposed) {
            return;
        }
        try {
            this.renderer.invalidate();
        } catch (error) {
            void error;
        }
        this.lastPresentation = null;
        this.lastPreview = null;
        this.lastResult = null;
        this.pendingWitness = null;
        this.pendingStructural = null;
        this.suspendedOutput = null;
        this.underlayDiagEpisode = false;
        this.clearBorderRefusal();
    }

    // Generation loss (session lost, settings rebind, bind
    // exhaustion): overlays invalidate and the pager projection
    // clears so no stale row survives into the next generation.
    dropGeneration(): void {
        if (this.disposed) {
            return;
        }
        this.invalidate();
        if (this.pager !== null) {
            try {
                this.pager.clear();
            } catch (error) {
                void error;
            }
        }
        if (this.strip !== null) {
            try {
                this.strip.clear();
            } catch (error) {
                void error;
            }
        }
    }

    dispose(): void {
        if (this.disposed) {
            return;
        }
        this.disconnectThemeContext();
        this.disposed = true;
        try {
            this.renderer.destroy();
        } catch (error) {
            void error;
        }
        if (this.pager !== null) {
            try {
                this.pager.dispose();
            } catch (error) {
                void error;
            }
        }
        if (this.strip !== null) {
            try {
                this.strip.dispose();
            } catch (error) {
                void error;
            }
        }
        this.lastPresentation = null;
        this.lastPreview = null;
        this.lastResult = null;
        this.pendingWitness = null;
        this.suspendedOutput = null;
        this.clearBorderRefusal();
    }

    // Pager-strip precedent: one "changed" subscription, silent
    // when the stage/context surface is unreadable. A scale change
    // repaints the retained border via the paint-only restyle.
    private connectThemeContext(): void {
        if (this.disposed || this.themeContextHandlerId !== null) {
            return;
        }
        try {
            const stage = this.port.stage();
            const themeContext = (St as unknown as StModuleLike).ThemeContext;
            if (stage === null || stage === undefined
                || themeContext === null || themeContext === undefined
                || typeof themeContext.get_for_stage !== "function") {
                return;
            }
            const context: unknown = themeContext.get_for_stage(stage);
            const connect = context !== null
                && (typeof context === "object" || typeof context === "function")
                && "connect" in context
                ? context.connect
                : undefined;
            if (typeof connect !== "function") {
                return;
            }
            const id = (connect as (signal: string, callback: () => void) => unknown).call(context, "changed", (): void => {
                if (!this.disposed) {
                    this.restyleAppearance();
                }
            });
            if (typeof id === "number" && Number.isSafeInteger(id)) {
                this.themeContext = context;
                this.themeContextHandlerId = id;
            }
        } catch (error) {
            void error;
            this.themeContext = null;
            this.themeContextHandlerId = null;
        }
    }

    private disconnectThemeContext(): void {
        const context = this.themeContext;
        const id = this.themeContextHandlerId;
        this.themeContext = null;
        this.themeContextHandlerId = null;
        if (context !== null && id !== null && (typeof context === "object" || typeof context === "function") && "disconnect" in context) {
            try {
                const disconnect: unknown = context.disconnect;
                if (typeof disconnect === "function") {
                    (disconnect as (handlerId: number) => void).call(context, id);
                }
            } catch (error) {
                void error;
            }
        }
    }

    private currentAppearance(): GnomeAppearance {
        try {
            return this.port.appearance();
        } catch (error) {
            void error;
            return FALLBACK_APPEARANCE;
        }
    }

    private previewEnabled(): boolean {
        // currentAppearance already absorbs a throwing port read
        // into the fallback tier, so no second catch lives here.
        return this.currentAppearance().dragPreviewEnabled === true;
    }

    private projectPager(presentation: WorldPresentation): void {
        // Both pager surfaces project the same accepted
        // presentation independently: either surviving surface
        // receives the projection even when the other is absent,
        // unready, or throws.
        if (this.pager !== null) {
            try {
                if (this.pager.ready) {
                    this.pager.updatePresentation(presentation);
                }
            } catch (error) {
                void error;
            }
        }
        if (this.strip !== null) {
            try {
                if (this.strip.ready) {
                    this.strip.updatePresentation(presentation);
                }
            } catch (error) {
                void error;
            }
        }
    }

    // One diagnostic per unrepresentable episode: a core-found
    // underlay the renderer could not prove locally. Transient
    // suspended/pending descriptors are ordinary safety hides and
    // stay quiet; the next shown found (or core-hidden) reset the
    // episode so a later failure diagnoses again. No latch: the
    // next accept/restack re-proves from fresh joins.
    private observeUnderlay(result: GnomeOverlayAcceptResult, core: WorldPresentationUnderlay): void {
        if (core.status !== "found" || result.underlayShown) {
            this.underlayDiagEpisode = false;
            return;
        }
        const local = result.underlay;
        if (local.status === "hidden" && local.reason === "unrepresentable" && !this.underlayDiagEpisode) {
            this.underlayDiagEpisode = true;
            this.port.log.warn(
                `event=group-underlay-unrepresentable stackingFailed=${result.underlayStackingFailed}`,
            );
        }
    }

    // `hover.win` is the mover. Top-level `win` is the insertion
    // neighbour in the destination domain (the mover for a singleton).
    private validatePreview(
        bound: BoundPreview | null,
    ): WorldDragPreview | null {
        if (bound === null || bound.row.hover === null) {
            return null;
        }
        const preview = bound.row;
        const mover = bound.row.hover.win;
        let facts: ActiveGrabFacts | null = null;
        try {
            facts = this.port.activeGrab();
        } catch (error) {
            void error;
            return null;
        }
        if (facts === null || facts.stale || facts.kind !== "move" || facts.token === null) {
            return null;
        }
        if (preview.id !== facts.id || mover !== facts.token) {
            return null;
        }
        // One shared live validation for both arms. The native arm
        // additionally joins the live workspace ids against the
        // reply binds; the owned arm has no binds, so its live join
        // is presence plus output only.
        const native = bound.kind === "native" ? bound : null;
        try {
            if (this.port.focusedWindow() !== mover) {
                return null;
            }
            const moverHome = this.port.liveHome(mover);
            if (moverHome === null) {
                return null;
            }
            // Core retains the grab's source home. Mutter may already
            // report the mover on the destination output before release.
            const atSource = moverHome.out === preview.sourceOut
                && (native === null || (native.sourceBind !== null && moverHome.ws === native.sourceBind));
            const crossedToDomain = preview.domainOut !== preview.sourceOut
                && moverHome.out === preview.domainOut
                && (native === null || moverHome.ws === native.domainBind);
            if (!atSource && !crossedToDomain) {
                return null;
            }
            // A distinct target must live in the domain. A singleton
            // target is the mover itself, whose home the at-source /
            // crossed arms above already joined: core shields its
            // homing to the source until release, so an empty
            // cross-output destination previews while the mover is
            // still live on the source output.
            if (preview.win !== mover) {
                const targetHome = this.port.liveHome(preview.win);
                if (targetHome === null || targetHome.out !== preview.domainOut
                    || (native !== null && targetHome.ws !== native.domainBind)) {
                    return null;
                }
            }
        } catch (error) {
            void error;
            return null;
        }
        const snapshot = this.lastSnapshot;
        if (snapshot === null) {
            return null;
        }
        if (native !== null) {
            const targetRow = snapshot.native.find((n) => n.out === preview.domainOut);
            if (targetRow === undefined || !targetRow.order.includes(native.domainBind)) {
                return null;
            }
        }
        // The preview rect paints on the domain output, so
        // integration gates that output (monitor-wide veto).
        let domainPaintable = false;
        try {
            domainPaintable = this.port.outputPaintable(preview.domainOut) === true;
        } catch (error) {
            void error;
            return null;
        }
        if (!domainPaintable) {
            return null;
        }
        return preview;
    }

    // Live window-group child order, topmost first, as wire tokens.
    // Any unreadable surface returns null (unknown stack), never a
    // guessed order from the window list.
    private walkStackTokensTopFirst(): string[] | null {
        let group: unknown;
        try {
            group = this.port.windowGroup();
        } catch (error) {
            void error;
            return null;
        }
        if (group === null || typeof group !== "object" || !("get_children" in group)) {
            return null;
        }
        const getChildren: unknown = group.get_children;
        if (typeof getChildren !== "function") {
            return null;
        }
        let children: readonly unknown[];
        try {
            const raw = (getChildren as () => unknown).call(group);
            if (!Array.isArray(raw)) {
                return null;
            }
            children = raw;
        } catch (error) {
            void error;
            return null;
        }
        const bottomFirst: string[] = [];
        for (const child of children) {
            let token: string | null = null;
            try {
                token = this.port.tokenOfActor(child);
            } catch (error) {
                void error;
                token = null;
            }
            if (token !== null && token !== "") {
                bottomFirst.push(token);
            }
        }
        bottomFirst.reverse();
        return bottomFirst;
    }
}

// Re-exported for the entry's host-port typing convenience; the
// renderer types stay owned by overlays.ts.
export type { GnomeOverlayAcceptResult, LiveWindowJoin, NativeWindowActorLike, NativeWindowLike };
