// Non-overlay top-bar pager strip (GNOME top-bar pager decision):
// a menu-less PanelMenu.Button on the left of Main.panel holding
// an outer Bin surface (the panel-allocated box) whose centred,
// clipped FixedLayout viewport paints every output in one strip
// from the accepted core presentation via buildPagerLayout.
// Inside the viewport, in paint order: a base St.DrawingArea
// (separators and current-cell fills), one FixedLayout miniature
// widget per miniature in layout order (CSS box plus centred
// app icon, interleaved exactly like the Windows painter so a
// later miniature - iconless included - occludes earlier
// artwork), and a final non-reactive St.DrawingArea (workspace
// numbers with their halo above every icon). The app-menu icon
// (pager.ts) is a separate, independent surface.
// The current cell fills with the Shell accent, resolved through
// the theme node from an inline `-omnitiler-accent-color:
// -st-accent-color;` style (never the stored highlight); the
// stored pager highlight colours only focused rectangles.
// Clicks reuse the menu pager's stamp proof: only the painted
// stamp can dispatch, through the captured (out, ws, rev)
// identity and the host bound proof + submit sink. A PrimaryOnly
// static secondary single cell never arms. While unmapped the
// strip retains only the latest presentation reference, the
// miniature boxes and the icon resolutions: painted authority
// and icon actors are dropped on the unmap/opt-out edge (a
// staged StIcon can start loads with no mapped check) and icons
// recreate from cache on remap, with no other work while hidden.
// No timers or polls; the only subscription is the WindowTracker
// invalidation lane below, detached at dispose.

import St, {
    type CairoColorLike,
    type CairoContextLike,
    type DrawingAreaLike,
    type StBinLike,
    type StWidgetLike,
} from "gi://St";
import Clutter, { type ClutterEventLike } from "gi://Clutter";
import type { ShellAppIconActorLike, ShellAppLike } from "gi://Shell";
import * as Main from "resource:///org/gnome/shell/ui/main.js";
import * as PanelMenu from "resource:///org/gnome/shell/ui/panelMenu.js";
import {
    isCanonicalU64,
    isOpaqueId,
    type WorldPresentation,
} from "../../ts/world-client/src/index";
import { FALLBACK_APPEARANCE } from "./appearance";
import { silentLogger, type OmnitilerLogger } from "./log";
import type { PagerWorkspaceSelectionEntry } from "./pager";
import {
    buildPagerLayout,
    pagerLayoutsEqual,
    scaleActorUnits,
    PAGER_CELL_WIDTH,
    PAGER_ICON_MAX_SIDE,
    PAGER_SEPARATOR_GAP,
    type PagerLayout,
    type PagerMiniatureLayout,
    type PagerOutputGeometry,
} from "./pager-layout";
import { cssPxFromActorUnits, themeScaleFactor } from "./presentation";

export const PAGER_STRIP_ROLE = "omnitiler-pager-strip";

const ACCENT_PROPERTY = "-omnitiler-accent-color";
const ACCENT_STYLE = `${ACCENT_PROPERTY}: -st-accent-color;`;
const NUMBER_FONT_SIZE = 10;
// Cairo toy-API font selection (modules/cairo-context.cpp
// `selectFontFace`): family, slant 0 (normal), weight 1 (bold).
const NUMBER_FONT_FAMILY = "Sans";
const NUMBER_FONT_SLANT_NORMAL = 0;
const NUMBER_FONT_WEIGHT_BOLD = 1;
// Windows pager miniature palette (`pager_icons.rs` MINI_GRAY and
// the `ffi/pager.rs` painter): unfocused fill 168 grey under a 215
// grey border. Focused miniatures use the dimmed highlight fill
// (`pager_dim_accent`, each channel at 0x66/255) under a
// full-strength highlight border.
const MINIATURE_GRAY = 168 / 255;
const MINIATURE_BORDER_GRAY = 215 / 255;
// Eight halo offsets at 1 logical px, in the Windows painter's
// order (`pager_halo_offsets` at radius 1): black copies first,
// then the final white glyph at the centred origin.
const NUMBER_HALO_OFFSETS: readonly (readonly [number, number])[] = [
    [-1, 0], [1, 0], [0, -1], [0, 1],
    [-1, -1], [-1, 1], [1, -1], [1, 1],
];
const SEPARATOR_ALPHA = 0.35;
// Rounded vertical pill centred in each separator gap: 4px wide
// (semicircular ends) with a 4px inset at both strip edges, in
// base units scaled by the stamp's factor at paint time.
const SEPARATOR_PILL_WIDTH = 4;
const SEPARATOR_PILL_INSET = 4;
// App artwork is created once at the logical icon side (16px)
// and scaled on the actor to each miniature's icon rect;
// icon_size never changes during drags/resizes, so the shared
// StTextureCache artwork is loaded once per app. The requested
// property is always 16: StIcon multiplies it by the live theme
// factor for the actor's actual side (51.2 st-icon.c
// st_icon_update_icon_size: prop x scale, refreshed on
// style_changed/resource_scale_changed), so the actual side is
// 16 x factor and tracks theme changes with no recreation;
// syncSlot scales from that actual side. Opacity 128/255
// matches the Windows global icon translucency.
const ICON_SOURCE_SIZE = PAGER_ICON_MAX_SIDE;
const ICON_OPACITY = 128;

interface StripInput {
    readonly rows: WorldPresentation["pager"];
    readonly rev: string;
    readonly foreground: string;
}

// A computed layout plus its stamp. Pending stamps arm clicks
// only once painted; the painted stamp is the only press source.
// The scale factor is stamped with its layout: paints and hit
// tests read the factor the pixels were laid out at, never a
// live re-read, so a factor change mid-flight cannot rescale
// one layer against the other.
interface StripStamp {
    readonly layout: PagerLayout;
    readonly rev: string;
    readonly renderGeneration: number;
    readonly actionable: readonly boolean[];
    readonly scaleFactor: number;
}

interface RgbaColor {
    readonly r: number;
    readonly g: number;
    readonly b: number;
    readonly a: number;
}

// Windows `pager_dim_accent`: each opaque channel scaled by
// 0x66/255 (0.4) with the same rounded byte math, so the focused
// fill reads dimmer than its full-strength border beside it.
function dimAccent(color: RgbaColor): RgbaColor {
    const channel = (value: number): number => {
        const byte = Math.min(255, Math.max(0, Math.round(value * 255)));
        return Math.floor((byte * 0x66 + 127) / 255) / 255;
    };
    return { r: channel(color.r), g: channel(color.g), b: channel(color.b), a: color.a };
}

const EMPTY_INPUT: StripInput = { rows: [], rev: "", foreground: "" };

// Panel containers (the strip ButtonBox container and the
// Activities indicator container) use the declared Main panel
// actor surface; runtime validation still applies at the
// Activities boundary, where the status-area shape is unknown.
function isPanelContainerLike(value: unknown): value is Main.PanelActorLike {
    if (value === null || typeof value !== "object") {
        return false;
    }
    const record = value as { show?: unknown; hide?: unknown };
    return typeof record.show === "function" && typeof record.hide === "function";
}

export function gnomePagerStripReady(): boolean {
    try {
        return typeof St.DrawingArea === "function"
            && typeof St.Widget === "function"
            && typeof St.Bin === "function"
            && typeof Clutter.FixedLayout === "function"
            && typeof PanelMenu.Button === "function"
            && typeof Main.panel?.addToStatusArea === "function";
    } catch (error) {
        void error;
        return false;
    }
}

export interface GnomePagerStripOptions {
    readonly logger?: OmnitilerLogger;
    // Initial top-bar-pager preference (schema default true). An
    // explicit false attaches hidden; live changes arrive through
    // setVisibility.
    readonly enabled?: boolean;
    // Initial replace-activities-button preference. The strip only
    // touches the Activities container while successfully attached
    // and enabled; default false keeps a bare strip hands-off.
    readonly replaceActivities?: boolean;
    // Host bound proof at layout time (same proof as the menu
    // pager); the submit sink re-proves at press time.
    readonly workspaceBound?: (out: string, wsId: string) => boolean;
    readonly onWorkspaceActivate?: (entry: PagerWorkspaceSelectionEntry) => boolean;
    // Host generation captured per layout, rechecked on press.
    readonly generation?: () => number;
    // Full monitor geometries by output (state.outputs[].full).
    readonly outputGeometries?: () => ReadonlyMap<string, PagerOutputGeometry>;
    // Proved primary output id (primaryOutputId join).
    readonly primaryOutput?: () => string | undefined;
    // Window -> Shell.App icon resolution: the host resolves the
    // window live (resolveWindowLive only), asks the public
    // Shell.WindowTracker for its app, and returns the app only
    // when it is not window-backed and carries a non-null icon;
    // anything else (unknown window/app, miss, throw) is null and
    // the miniature keeps its plain box. Called only for the
    // presentation rows' membership on membership change or
    // invalidation - never per drag frame.
    readonly iconAppForWindow?: (winId: string) => ShellAppLike | null;
    // WindowTracker "tracked-windows-changed" subscription: the
    // host connects and returns an unsubscribe function. The
    // strip handler does no work while hidden/unmapped/off; the
    // invalidation lands on the next remap process instead.
    readonly onTrackedWindowsChanged?: (handler: () => void) => (() => void) | null;
}

// One retained miniature actor pair: the CSS box is the bin, the
// artwork (when the window's app resolved) is its single child.
// Slots are keyed by row window id and retained across layouts
// while membership is unchanged; a slot whose miniature stops
// fitting an icon hides its actor at the fixed source size
// instead of destroying it.
interface MiniatureSlot {
    readonly win: string;
    readonly bin: StWidgetLike;
    icon: ShellAppIconActorLike | null;
    iconApp: ShellAppLike | null;
    iconFailedFor: ShellAppLike | null;
    lastStyle: string | null;
    lastRect: string | null;
    lastScale: number | null;
    lastIconPos: string | null;
    iconShown: boolean;
    binShown: boolean;
    inContainer: boolean;
}

interface MiniaturePalette {
    readonly accent: RgbaColor;
    readonly highlight: RgbaColor;
    readonly focusedFill: RgbaColor;
    readonly foreground: RgbaColor;
    readonly highlightIsAccent: boolean;
}

export class GnomePagerStrip {
    private readonly logger: OmnitilerLogger;
    private readonly workspaceBound: GnomePagerStripOptions["workspaceBound"];
    private readonly onWorkspaceActivate: GnomePagerStripOptions["onWorkspaceActivate"];
    private readonly generation: GnomePagerStripOptions["generation"];
    private readonly outputGeometries: GnomePagerStripOptions["outputGeometries"];
    private readonly primaryOutput: GnomePagerStripOptions["primaryOutput"];
    private readonly iconAppForWindow: GnomePagerStripOptions["iconAppForWindow"];
    private readonly onTrackedWindowsChangedOption: GnomePagerStripOptions["onTrackedWindowsChanged"];
    private pagerEnabled: boolean;
    private replaceActivitiesRequested: boolean;
    private activitiesContainer: Main.PanelActorLike | null = null;
    private activitiesIndicator: unknown = null;
    private activitiesWasVisible = false;
    private sessionEmitter: Main.SessionModeLike | null = null;
    private sessionHandlerId: number | null = null;
    private themeContext: unknown = null;
    private themeContextHandlerId: number | null = null;
    private themeScaleFactorCache: number | null = null;
    private button: PanelMenu.PanelButtonLike | null = null;
    // Outer Bin receives the panel allocation; the viewport is
    // its non-expanding, non-fixed FixedLayout child, centred by
    // BinLayout and clipped to its allocation. Layers and
    // miniature bins are viewport children at layout coords.
    private viewport: StWidgetLike | null = null;
    private base: DrawingAreaLike | null = null;
    private top: DrawingAreaLike | null = null;
    private viewportHandlerIds: number[] = [];
    private baseHandlerIds: number[] = [];
    private topHandlerIds: number[] = [];
    private trackedUnsubscribe: (() => void) | null = null;
    // Retained miniature actors and their cached app resolutions,
    // keyed by row window id. Resolutions (null = cached miss) are
    // rebuilt only when the rows' window membership changes or
    // invalidation lands; drags/resizes reuse both untouched.
    private slots = new Map<string, MiniatureSlot>();
    private readonly iconResolutions = new Map<string, ShellAppLike | null>();
    private iconResolutionsDirty = true;
    private emittedOrder: readonly string[] = [];
    private layerBaseDone: StripStamp | null = null;
    private layerTopDone: StripStamp | null = null;
    // The last stamp each Cairo layer successfully painted,
    // written only in its repaint callback (never at queue
    // time): a merely queued intermediate draw cannot stale
    // a carried proof, while a landed one replaces the record
    // it overwrote. Native base colours are not sampled for
    // gating - a theme/style change makes the base area queue
    // its own repaint (st-drawing-area.c), and that callback
    // paints the current stamp; allocate/resource-scale and
    // the mapped invalidation (which clears these records)
    // likewise repaint upstream, so no surface reads happen
    // here: width/height ride in the layout comparison.
    private displayedBase: StripStamp | null = null;
    private displayedTop: StripStamp | null = null;
    private attached = false;
    private disposed = false;
    private highlightColor: string | null = null;
    private retained: StripInput | null = null;
    private pending: StripStamp | null = null;
    private painted: StripStamp | null = null;
    private sizeSet: { readonly width: number; readonly height: number } | null = null;
    private cachedPalette: MiniaturePalette | null = null;
    // Layout and scale factor of the last successful bin sync.
    private lastSuccessfulSync: { readonly layout: PagerLayout; readonly scaleFactor: number } | null = null;

    constructor(options: GnomePagerStripOptions = {}) {
        this.logger = options.logger ?? silentLogger;
        this.workspaceBound = options.workspaceBound;
        this.onWorkspaceActivate = options.onWorkspaceActivate;
        this.generation = options.generation;
        this.outputGeometries = options.outputGeometries;
        this.primaryOutput = options.primaryOutput;
        this.iconAppForWindow = options.iconAppForWindow;
        this.onTrackedWindowsChangedOption = options.onTrackedWindowsChanged;
        this.pagerEnabled = options.enabled === undefined ? true : options.enabled === true;
        this.replaceActivitiesRequested = options.replaceActivities === true;
    }

    get ready(): boolean {
        return this.attached && !this.disposed && this.button !== null && gnomePagerStripReady();
    }

    attach(): boolean {
        if (this.disposed) {
            return false;
        }
        if (this.attached) {
            return this.ready;
        }
        if (!gnomePagerStripReady()) {
            this.logger.warn("event=pager-strip-unavailable-panel-missing");
            return false;
        }
        let button: PanelMenu.PanelButtonLike | null = null;
        let surface: StBinLike | null = null;
        let viewport: StWidgetLike | null = null;
        let base: DrawingAreaLike | null = null;
        let top: DrawingAreaLike | null = null;
        const viewportHandlerIds: number[] = [];
        const baseHandlerIds: number[] = [];
        const topHandlerIds: number[] = [];
        try {
            button = new PanelMenu.Button(0.5, "OmniTiler Workspaces", true);
            // No whole-button hover pill: Shell's Button enables
            // track_hover, which adds the `:hover` pseudo-class the
            // panel-button theme paints on entry. The viewport
            // child stays reactive and owns presses; nothing here
            // is sensitive-gated, so nothing re-enables tracking
            // (only Button.setSensitive(true) would, and this
            // strip never calls it). The app-icon button in
            // pager.ts is a separate actor and keeps its hover.
            button.track_hover = false;
            surface = new St.Bin({ reactive: false });
            // Non-expanding and non-fixed: BinLayout centres it
            // (factor 0.5) and clamps it to the available box;
            // clip keeps overflow inside that allocation. Never
            // set_position/set_width on the viewport: a fixed
            // position would defeat centring.
            viewport = new St.Widget({
                layout_manager: new Clutter.FixedLayout(),
                reactive: true,
                x_expand: false,
                y_expand: false,
                clip_to_allocation: true,
            });
            base = new St.DrawingArea({ reactive: false });
            base.set_style(ACCENT_STYLE);
            base.set_position(0, 0);
            top = new St.DrawingArea({ reactive: false });
            top.set_position(0, 0);
            const baseArea = base;
            const topArea = top;
            baseHandlerIds.push(baseArea.connect("repaint", (): void => {
                this.onLayerRepaint("base", baseArea);
            }));
            baseHandlerIds.push(baseArea.connect("style-changed", (): void => {
                this.onBaseStyleChanged();
            }));
            topHandlerIds.push(topArea.connect("repaint", (): void => {
                this.onLayerRepaint("top", topArea);
            }));
            viewportHandlerIds.push(viewport.connect("button-press-event", (_actor, event): boolean => {
                return this.onPress(event);
            }));
            viewportHandlerIds.push(viewport.connect("notify::mapped", (): void => {
                this.onMapped();
            }));
            viewport.add_child(base);
            viewport.add_child(top);
            surface.add_child(viewport);
            button.add_child(surface);
            Main.panel.addToStatusArea(PAGER_STRIP_ROLE, button, 0, "left");
            this.button = button;
            this.viewport = viewport;
            this.base = base;
            this.top = top;
            this.viewportHandlerIds = viewportHandlerIds;
            this.baseHandlerIds = baseHandlerIds;
            this.topHandlerIds = topHandlerIds;
            this.attached = true;
            this.connectThemeContext();
            this.subscribeTrackedWindows();
            // Session connection first (Shell's panel handler was
            // connected at Panel construction, long before any
            // extension enable, so ours always runs after it),
            // then the initial visibility state. A failed attach
            // above never reaches here and never touches Activities.
            this.connectSessionMode();
            if (!this.pagerEnabled) {
                this.setStripContainerVisible(false);
            }
            if (this.replacementActive()) {
                this.hideActivities();
            }
            return true;
        } catch (error) {
            void error;
            this.logger.warn("event=pager-strip-attach-failed");
            this.unsubscribeTrackedWindows();
            const disconnectAll = (actor: { disconnect(id: number): void } | null, ids: number[]): void => {
                if (actor === null) {
                    return;
                }
                for (const id of ids) {
                    try {
                        actor.disconnect(id);
                    } catch (disconnectError) {
                        void disconnectError;
                    }
                }
            };
            disconnectAll(viewport, viewportHandlerIds);
            disconnectAll(base, baseHandlerIds);
            disconnectAll(top, topHandlerIds);
            if (button !== null) {
                try {
                    button.destroy();
                } catch (cleanupError) {
                    void cleanupError;
                }
            }
            this.button = null;
            this.viewport = null;
            this.base = null;
            this.top = null;
            this.viewportHandlerIds = [];
            this.baseHandlerIds = [];
            this.topHandlerIds = [];
            this.attached = false;
            this.disconnectThemeContext();
            this.disconnectSessionMode();
            this.clearActivitiesRecord();
            return false;
        }
    }

    // Live top-bar-pager / replace-activities-button preferences,
    // applied synchronously from the extension's own-settings
    // changed signals. Container transitions happen only on pager
    // visibility edges: opt-out fences painted and pending stamps
    // before the container hides, so no press can dispatch and no
    // layout, proof, or repaint work runs while hidden; re-show
    // shows the container and the mapped notification that follows
    // owns remap processing of the retained projection (as under
    // the unmapped fence), with no capture or handshake. The strip
    // stays attached either way, so the negotiated
    // nonOverlayPager verdict never moves. Replacement-only edits
    // touch Activities alone.
    setVisibility(pagerEnabled: boolean, replaceActivities: boolean): void {
        if (this.disposed) {
            return;
        }
        const wasEnabled = this.pagerEnabled;
        this.pagerEnabled = pagerEnabled === true;
        this.replaceActivitiesRequested = replaceActivities === true;
        if (!this.attached) {
            return;
        }
        if (this.pagerEnabled !== wasEnabled) {
            if (!this.pagerEnabled) {
                this.painted = null;
                this.pending = null;
                this.layerBaseDone = null;
                this.layerTopDone = null;
                this.displayedBase = null;
                this.displayedTop = null;
                // Hidden gate: no icon actor stays alive in the
                // stage-attached subtree while off (StIcon can
                // start loads on theme changes without a mapped
                // check). Boxes and resolutions are retained.
                this.destroySlotIcons();
                this.setStripContainerVisible(false);
            } else {
                this.setStripContainerVisible(true);
            }
        }
        if (this.replacementActive()) {
            this.connectSessionMode();
            this.hideActivities();
        } else {
            this.restoreActivities();
        }
    }

    // Top-bar scale: the theme context for the stage
    // (presentation.ts `themeScaleFactor` convention: the
    // context `scale_factor`, falling back to 1 when unreadable),
    // cached and refreshed by the context "changed" signal
    // (st-theme-context.c emits it on scale-factor, font, icon
    // theme and resolution changes). Shell 51.2 top-bar icons
    // (`_panel.scss` `.system-status-icon` `icon-size:
    // $scalable_icon_size`) resolve through the same factor.
    private readStage(): unknown {
        try {
            const viewport: unknown = this.viewport;
            if (viewport !== null && typeof viewport === "object" && "get_stage" in viewport) {
                const getStage: unknown = viewport.get_stage;
                if (typeof getStage === "function") {
                    return (getStage as () => unknown).call(viewport);
                }
            }
        } catch (error) {
            void error;
        }
        return null;
    }

    private readThemeScaleFactor(): number {
        if (this.themeScaleFactorCache !== null) {
            return this.themeScaleFactorCache;
        }
        const factor = themeScaleFactor(this.readStage());
        this.themeScaleFactorCache = factor;
        return factor;
    }

    private connectThemeContext(): void {
        if (this.disposed || this.themeContextHandlerId !== null) {
            return;
        }
        this.themeScaleFactorCache = null;
        try {
            const st = St as unknown as {
                ThemeContext?: { get_for_stage?: (stage: unknown) => unknown } | null;
            };
            const getForStage = st.ThemeContext?.get_for_stage;
            if (typeof getForStage !== "function") {
                return;
            }
            const context: unknown = getForStage(this.readStage());
            if (context === null || (typeof context !== "object" && typeof context !== "function") || !("connect" in context)) {
                return;
            }
            const connect: unknown = context.connect;
            if (typeof connect !== "function") {
                return;
            }
            const id: unknown = (connect as (signal: string, callback: () => void) => unknown).call(
                context,
                "changed",
                (): void => {
                    this.onThemeContextChanged();
                },
            );
            if (typeof id !== "number" || !Number.isSafeInteger(id)) {
                return;
            }
            this.themeContext = context;
            this.themeContextHandlerId = id;
        } catch (error) {
            void error;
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

    // A factor change re-lays the retained projection at the new
    // scale (which restyles the miniature bins and repaints both
    // layers); while hidden or unmapped the cache drop alone
    // lands it on the next remap process, with no other work.
    private onThemeContextChanged(): void {
        if (this.disposed) {
            return;
        }
        this.cachedPalette = null;
        this.themeScaleFactorCache = null;
        const next = this.readThemeScaleFactor();
        const stamp = this.pending ?? this.painted;
        if (stamp !== null && stamp.scaleFactor === next) {
            return;
        }
        // Live icons need no recreation: StIcon resizes its
        // actual side with the factor on its own, and the
        // reprocess below re-scales each actor from the new
        // actual side onto the re-laid icon rect.
        const viewport = this.viewport;
        if (!this.pagerEnabled || !this.attached || viewport === null || !viewport.mapped || this.retained === null) {
            return;
        }
        this.process(this.retained);
    }

    private replacementActive(): boolean {
        return this.attached && !this.disposed && this.pagerEnabled && this.replaceActivitiesRequested;
    }

    private stripContainer(): Main.PanelActorLike | null {
        const container: unknown = this.button?.container;
        return isPanelContainerLike(container) ? container : null;
    }

    private setStripContainerVisible(visible: boolean): void {
        const container = this.stripContainer();
        if (container === null) {
            return;
        }
        try {
            if (visible) {
                container.show();
            } else {
                container.hide();
            }
        } catch (error) {
            void error;
        }
    }

    private connectSessionMode(): void {
        if (this.disposed || this.sessionHandlerId !== null) {
            return;
        }
        const emitter = Main.sessionMode;
        if (emitter === null || typeof emitter.connect !== "function" || typeof emitter.disconnect !== "function") {
            return;
        }
        try {
            const id: unknown = emitter.connect("updated", (): void => {
                this.onSessionModeUpdated();
            });
            if (typeof id !== "number" || !Number.isSafeInteger(id)) {
                return;
            }
            this.sessionEmitter = emitter;
            this.sessionHandlerId = id;
        } catch (error) {
            void error;
        }
    }

    private disconnectSessionMode(): void {
        const emitter = this.sessionEmitter;
        const id = this.sessionHandlerId;
        this.sessionEmitter = null;
        this.sessionHandlerId = null;
        if (emitter !== null && id !== null) {
            try {
                emitter.disconnect(id);
            } catch (error) {
                void error;
            }
        }
    }

    private onSessionModeUpdated(): void {
        if (this.disposed || !this.attached) {
            return;
        }
        // Shell's panel handler already hid/shown every indicator
        // for the new mode before this runs; re-hide Activities
        // when replacement is active. When it is not, the mode's
        // own listing already decided visibility and we stand down.
        if (this.replacementActive()) {
            this.hideActivities();
        }
    }

    private currentActivities(): { indicator: unknown; container: Main.PanelActorLike } | null {
        try {
            const statusArea: unknown = (Main.panel as unknown as { statusArea?: unknown } | null)?.statusArea;
            if (statusArea === null || typeof statusArea !== "object") {
                return null;
            }
            const indicator: unknown = (statusArea as Record<string, unknown>)["activities"];
            if (indicator === null || (typeof indicator !== "object" && typeof indicator !== "function")) {
                return null;
            }
            const container: unknown = (indicator as { container?: unknown }).container;
            if (!isPanelContainerLike(container)) {
                return null;
            }
            return { indicator, container };
        } catch (error) {
            void error;
            return null;
        }
    }

    private hideActivities(): void {
        if (this.sessionHandlerId === null) {
            return;
        }
        // A mode that does not list Activities proves nothing
        // about the actor (Shell already hid it before any
        // observation of ours), so observe nothing and touch
        // nothing: a record captured while listed survives an
        // unlisted transition untouched, and the first listed
        // observation of this actor - whenever it lands - is
        // the one recorded.
        if (!this.sessionListsActivities()) {
            return;
        }
        const now = this.currentActivities();
        if (now === null) {
            return;
        }
        let visibleNow: boolean;
        try {
            visibleNow = now.container.visible === true;
        } catch (error) {
            void error;
            return;
        }
        if (this.activitiesContainer !== now.container || this.activitiesIndicator !== now.indicator) {
            // First observation for this actor in this replacement
            // episode governs restore. A later Shell re-show is not
            // authority to show an actor that was hidden at opt-in.
            this.activitiesContainer = now.container;
            this.activitiesIndicator = now.indicator;
            // Listed (the guard above): this observation proves
            // the choice restore must honour.
            this.activitiesWasVisible = visibleNow;
        }
        // Same identity: the recorded first observation stands.
        // Already hidden (by us or by Shell): nothing to hide.
        if (!visibleNow) {
            return;
        }
        try {
            now.container.hide();
        } catch (error) {
            void error;
        }
    }

    private restoreActivities(): void {
        const container = this.activitiesContainer;
        const indicator = this.activitiesIndicator;
        if (container === null || indicator === null) {
            return;
        }
        if (this.activitiesWasVisible !== true) {
            this.clearActivitiesRecord();
            return;
        }
        const now = this.currentActivities();
        if (now === null || now.container !== container || now.indicator !== indicator) {
            // Replaced or gone: never touch a stale actor.
            this.clearActivitiesRecord();
            return;
        }
        if (!this.sessionListsActivities()) {
            // The current mode does not list Activities; Shell
            // owns its hidden state until a mode lists it again.
            // The replacement episode is over either way, so the
            // record clears: the next opt-in observes afresh.
            this.clearActivitiesRecord();
            return;
        }
        try {
            let visibleNow: unknown = undefined;
            try {
                visibleNow = container.visible;
            } catch (error) {
                void error;
            }
            if (visibleNow !== true) {
                container.show();
            }
        } catch (error) {
            void error;
            return;
        }
        this.clearActivitiesRecord();
    }

    private clearActivitiesRecord(): void {
        this.activitiesContainer = null;
        this.activitiesIndicator = null;
        this.activitiesWasVisible = false;
    }

    private sessionListsActivities(): boolean {
        try {
            const mode: unknown = Main.sessionMode;
            if (mode === null || typeof mode !== "object") {
                return false;
            }
            const panel: unknown = (mode as { panel?: unknown }).panel;
            if (panel === null || typeof panel !== "object") {
                return false;
            }
            for (const box of ["left", "center", "right"] as const) {
                const list: unknown = (panel as Record<string, unknown>)[box];
                if (Array.isArray(list) && list.includes("activities")) {
                    return true;
                }
            }
            return false;
        } catch (error) {
            void error;
            return false;
        }
    }

    updatePresentation(presentation: WorldPresentation): void {
        if (this.disposed || !this.attached || this.viewport === null) {
            return;
        }
        this.retained = {
            rows: presentation.pager,
            rev: presentation.rev,
            foreground: typeof presentation.foreground === "string" ? presentation.foreground : "",
        };
        if (this.viewport.mapped && this.pagerEnabled) {
            this.process(this.retained);
        }
    }

    // Stored highlight push: identical values are no-ops. The
    // highlight reaches only the focused miniature bins (CSS
    // fill/border/halo via the palette); neither Cairo layer
    // consumes it - the base accent is the native theme colour,
    // never the stored highlight. A change therefore restyles
    // the active bins in place and queues no repaint, leaving
    // the pending/painted stamp identity (and press revisions)
    // untouched. While hidden or unmapped the palette drop
    // alone lands the restyle on the next remap process.
    setHighlightStyle(color: string): void {
        if (this.disposed || this.highlightColor === color) {
            return;
        }
        this.highlightColor = color;
        this.cachedPalette = null;
        const stamp = this.pending ?? this.painted;
        if (stamp === null || !stamp.layout.cells.some((cell) => cell.miniatures.some((mini) => mini.focused))) {
            return;
        }
        if (!this.pagerEnabled) {
            return;
        }
        if (this.viewport !== null && this.viewport.mapped) {
            this.safeSyncBins(stamp.layout, stamp.scaleFactor);
        }
    }

    clear(): void {
        if (this.disposed || !this.attached || this.viewport === null) {
            return;
        }
        this.retained = EMPTY_INPUT;
        this.pending = null;
        this.painted = null;
        this.layerBaseDone = null;
        this.layerTopDone = null;
        this.displayedBase = null;
        this.displayedTop = null;
        if (this.viewport.mapped && this.pagerEnabled) {
            this.process(EMPTY_INPUT);
        }
    }

    dispose(): void {
        if (this.disposed) {
            return;
        }
        this.disposed = true;
        this.attached = false;
        this.retained = null;
        this.pending = null;
        this.painted = null;
        this.layerBaseDone = null;
        this.layerTopDone = null;
        this.displayedBase = null;
        this.displayedTop = null;
        const viewport = this.viewport;
        const base = this.base;
        const top = this.top;
        const button = this.button;
        const viewportHandlerIds = this.viewportHandlerIds;
        const baseHandlerIds = this.baseHandlerIds;
        const topHandlerIds = this.topHandlerIds;
        const slots = [...this.slots.values()];
        this.viewport = null;
        this.base = null;
        this.top = null;
        this.button = null;
        this.viewportHandlerIds = [];
        this.baseHandlerIds = [];
        this.topHandlerIds = [];
        this.slots = new Map();
        this.lastSuccessfulSync = null;
        this.iconResolutions.clear();
        this.iconResolutionsDirty = true;
        this.emittedOrder = [];
        // Activities restore precedes every other teardown step,
        // so a throwing disconnect/destroy below can never strand
        // it hidden; the record clears even when restore stands
        // down for the current session mode.
        this.disconnectThemeContext();
        this.disconnectSessionMode();
        try {
            this.restoreActivities();
        } catch (error) {
            void error;
        } finally {
            this.clearActivitiesRecord();
        }
        this.unsubscribeTrackedWindows();
        const disconnectAll = (actor: { disconnect(id: number): void } | null, ids: number[]): void => {
            if (actor === null) {
                return;
            }
            for (const id of ids) {
                try {
                    actor.disconnect(id);
                } catch (error) {
                    void error;
                }
            }
        };
        disconnectAll(viewport, viewportHandlerIds);
        disconnectAll(base, baseHandlerIds);
        disconnectAll(top, topHandlerIds);
        for (const slot of slots) {
            this.destroySlot(slot, viewport);
        }
        this.cachedPalette = null;
        if (button !== null) {
            try {
                button.destroy();
            } catch (error) {
                void error;
            }
        }
    }

    // Layout + stamp for one mapped input. Icon resolutions are
    // refreshed only on rows-membership change or invalidation,
    // then miniature actors sync (retained slots move/resize/
    // rescale; no actor is created for an unchanged membership).
    // Each Cairo layer is then gated by its own inputs against
    // what its framebuffer actually displays (see settleStamp):
    // miniature-only, focused-only and identity-only changes
    // queue nothing, because the bins - synced above - carry
    // those pixels. When the last successful sync already
    // matches this layout and scale factor, the palette is live
    // and membership changed nothing, the sync itself is skipped.
    private process(input: StripInput): void {
        if (!this.pagerEnabled) {
            return;
        }
        const primary = this.readPrimary();
        const scaleFactor = this.readThemeScaleFactor();
        const layout = buildPagerLayout(input.rows, input.foreground, this.readGeometries(), primary, scaleFactor);
        const renderGeneration = this.readGeneration();
        const generationReadable = this.generation === undefined || renderGeneration >= 0;
        const revValid = isCanonicalU64(input.rev);
        // A static secondary's single cell stays actionable: clicking
        // it makes that display active (core focuses its remembered
        // window, or latches it when empty) with no view write.
        const actionable = layout.cells.map((cell) => {
            return revValid
                && this.onWorkspaceActivate !== undefined
                && generationReadable
                && isOpaqueId(cell.out)
                && isOpaqueId(cell.ws)
                && this.workspaceIsBound(cell.out, cell.ws);
        });
        const stamp: StripStamp = { layout, rev: input.rev, renderGeneration, actionable, scaleFactor };
        const membershipChanged = this.resolveIconMembership(input.rows);
        const lastSync = this.lastSuccessfulSync;
        // A miniature whose slot creation failed is retried by
        // the sync, so a missing slot also defeats the skip.
        const alreadySynced = lastSync !== null
            && !membershipChanged
            && this.cachedPalette !== null
            && lastSync.scaleFactor === scaleFactor
            && pagerLayoutsEqual(lastSync.layout, layout)
            && layout.cells.every((cell) => cell.miniatures.every((mini) => this.slots.has(mini.win)));
        if (!alreadySynced) {
            this.safeSyncBins(layout, scaleFactor);
        }
        this.settleStamp(stamp);
    }

    // Gate one stamp against what each layer's framebuffer
    // actually displays. The base consumes the separators,
    // height, per-cell x/current, the scale factor and the
    // strip width; the top consumes height, per-cell
    // x/number, scale and width. Neither consumes miniatures,
    // window identity, focus or the stored highlight (the
    // bins carry those). The base's native accent/foreground
    // are painted from the theme node at repaint time and
    // change only through the style-changed lane, which
    // queues the base repaint upstream - they are never
    // sampled here for gating. A layer whose displayed
    // inputs match the stamp needs no repaint: its proof
    // carries to the stamp even across a superseded pending
    // stamp, but only when no intermediate draw overwrote
    // its framebuffer - the displayed records update solely
    // in the repaint callback, so a landed intermediate draw
    // replaces the record a later stamp is compared against.
    // When both layers match, the stamp adopts as painted in
    // place (fresh revision/actionability, identical pixels);
    // otherwise it pends with only the mismatched layers
    // queued. Paints arriving for a superseded stamp never
    // mark the new one done: the callback paints the current
    // pending stamp, and the done check re-reads identity.
    private settleStamp(stamp: StripStamp): void {
        const baseMatches = this.baseDisplayedMatches(stamp);
        const topMatches = this.topDisplayedMatches(stamp);
        if (baseMatches && topMatches) {
            // Settle the requested size even when adopting: a
            // superseded held stamp may have requested a
            // different width without ever drawing, and the
            // layers must not be left at that size. No Cairo
            // layer is queued for the matching stamp (the
            // allocate repaint upstream owns any realloc).
            this.requestSize(stamp.layout.width, stamp.layout.height);
            this.painted = stamp;
            this.pending = null;
            this.layerBaseDone = null;
            this.layerTopDone = null;
            return;
        }
        this.pending = stamp;
        this.layerBaseDone = baseMatches ? stamp : null;
        this.layerTopDone = topMatches ? stamp : null;
        this.requestSize(stamp.layout.width, stamp.layout.height);
        if (this.layerBaseDone !== stamp) {
            this.queueLayerRepaint("base");
        }
        // A synchronous base paint may already have promoted
        // this stamp (carried top) or a re-entrant update may
        // have superseded it; only queue the top while this
        // stamp is still the pending one.
        if (this.pending === stamp && this.layerTopDone !== stamp) {
            this.queueLayerRepaint("top");
        }
    }

    private baseDisplayedMatches(stamp: StripStamp): boolean {
        const displayed = this.displayedBase;
        return displayed !== null && this.baseInputsEqual(displayed, stamp);
    }

    private topDisplayedMatches(stamp: StripStamp): boolean {
        const displayed = this.displayedTop;
        return displayed !== null && this.topInputsEqual(displayed, stamp);
    }

    private baseInputsEqual(shown: StripStamp, stamp: StripStamp): boolean {
        if (shown === stamp) {
            return true;
        }
        const shownLayout = shown.layout;
        const layout = stamp.layout;
        if (shownLayout.width !== layout.width || shownLayout.height !== layout.height
            || shown.scaleFactor !== stamp.scaleFactor
            || shownLayout.separators.length !== layout.separators.length
            || shownLayout.cells.length !== layout.cells.length) {
            return false;
        }
        for (const [index, separator] of shownLayout.separators.entries()) {
            if (separator !== layout.separators[index]) {
                return false;
            }
        }
        for (const [index, cell] of shownLayout.cells.entries()) {
            const wanted = layout.cells[index];
            if (wanted === undefined || cell.x !== wanted.x || cell.current !== wanted.current) {
                return false;
            }
        }
        return true;
    }

    private topInputsEqual(shown: StripStamp, stamp: StripStamp): boolean {
        if (shown === stamp) {
            return true;
        }
        const shownLayout = shown.layout;
        const layout = stamp.layout;
        if (shownLayout.width !== layout.width || shownLayout.height !== layout.height
            || shown.scaleFactor !== stamp.scaleFactor
            || shownLayout.cells.length !== layout.cells.length) {
            return false;
        }
        for (const [index, cell] of shownLayout.cells.entries()) {
            const wanted = layout.cells[index];
            if (wanted === undefined || cell.x !== wanted.x || cell.number !== wanted.number) {
                return false;
            }
        }
        return true;
    }

    private onMapped(): void {
        const viewport = this.viewport;
        if (this.disposed || !this.attached || viewport === null) {
            return;
        }
        if (!viewport.mapped) {
            // The buffers are gone while hidden: drop painted
            // authority so no stale stamp can dispatch on reshow,
            // and destroy icon actors (boxes and resolutions
            // retained): a staged StIcon can start a load on a
            // theme change with no mapped check, so no icon actor
            // may outlive the visible edge. Remap recreates them
            // from the retained resolutions.
            this.painted = null;
            this.layerBaseDone = null;
            this.layerTopDone = null;
            this.displayedBase = null;
            this.displayedTop = null;
            this.destroySlotIcons();
            return;
        }
        // The viewport mapped edge can run before the base
        // child recomputes its style, so a theme change made
        // while hidden never reached the base handler: drop
        // the palette here, before process restyles the bins.
        this.cachedPalette = null;
        // Remap invalidates cached icon resolutions: tracked
        // changes that landed while unmapped are picked up here,
        // on this process, with no poll or timer.
        this.iconResolutionsDirty = true;
        if (!this.pagerEnabled) {
            this.painted = null;
            this.pending = null;
            this.layerBaseDone = null;
            this.layerTopDone = null;
            this.displayedBase = null;
            this.displayedTop = null;
            return;
        }
        let processed = false;
        if (this.retained !== null) {
            this.process(this.retained);
            processed = true;
        } else if (this.pending !== null) {
            this.safeSyncBins(this.pending.layout, this.pending.scaleFactor);
            this.requestSize(this.pending.layout.width, this.pending.layout.height);
        }
        // Owed paints paint now that a buffer exists. The
        // retained path already settled its fresh stamp in
        // process; only the pending-only path still owes its
        // per-layer gate here (unmap cleared the displayed
        // records, so both layers queue).
        if (!processed && this.pending !== null) {
            this.settleStamp(this.pending);
        }
    }

    // A theme/accent change recomputes the base area's style
    // and queues its own repaint (st-drawing-area.c), so all
    // we owe is dropping the cached palette and restyling
    // the miniature bins against the pending or painted
    // layout. Never restyle the base area here: that would
    // re-enter the style machinery from its own signal.
    private onBaseStyleChanged(): void {
        if (this.disposed) {
            return;
        }
        this.cachedPalette = null;
        const stamp = this.pending ?? this.painted;
        if (stamp === null || !this.pagerEnabled) {
            return;
        }
        if (this.viewport === null || !this.viewport.mapped) {
            return;
        }
        this.safeSyncBins(stamp.layout, stamp.scaleFactor);
    }

    // The repaint signal carries only the actor; pull the
    // context. Each layer paints its own slice of the current
    // pending (or painted) stamp - never a captured older one,
    // so a late callback paints the newest inputs and cannot
    // mark a superseded stamp done; the stamp arms only once
    // both layers display it (painted here, or carried proof
    // from settleStamp). A successful paint records what the
    // framebuffer now shows, even when the painted stamp was
    // superseded mid-paint: that record is the truth the next
    // gate compares against. A failed paint in either layer
    // fails closed: painted authority dropped, that layer's
    // displayed record invalidated, never armed over a
    // cleared buffer.
    private onLayerRepaint(layer: "base" | "top", area: DrawingAreaLike): void {
        const viewport = this.viewport;
        if (this.disposed || viewport === null || !viewport.mapped || !this.pagerEnabled) {
            return;
        }
        const stamp = this.pending ?? this.painted;
        let cr: CairoContextLike | null = null;
        let paintedOk = false;
        try {
            cr = area.get_context();
            if (layer === "base") {
                this.paintBase(area, cr, stamp);
            } else {
                this.paintTop(area, cr, stamp);
            }
            paintedOk = true;
        } catch (error) {
            void error;
            this.logger.warn("event=pager-strip-paint-failed");
            this.painted = null;
            this.layerBaseDone = null;
            this.layerTopDone = null;
            if (layer === "base") {
                this.displayedBase = null;
            } else {
                this.displayedTop = null;
            }
        } finally {
            if (cr !== null) {
                try {
                    cr.$dispose();
                } catch (error) {
                    void error;
                }
            }
        }
        if (!paintedOk) {
            return;
        }
        if (layer === "base") {
            this.displayedBase = stamp;
        } else {
            this.displayedTop = stamp;
        }
        if (stamp === null || stamp !== this.pending) {
            return;
        }
        if (layer === "base") {
            this.layerBaseDone = stamp;
        } else {
            this.layerTopDone = stamp;
        }
        if (this.layerBaseDone === stamp && this.layerTopDone === stamp) {
            this.painted = stamp;
            this.pending = null;
            this.layerBaseDone = null;
            this.layerTopDone = null;
        }
    }

    // Base layer: separators and current-cell accent fills only.
    // Miniature boxes and icons live in the interleaved bins
    // between this layer and the top one; they are not painted
    // here (painting them twice would diverge from that order).
    // Layers are sized exactly to the layout inside the
    // viewport, so paints need no centring offset: the surface
    // origin is the layout origin.
    private paintBase(area: DrawingAreaLike, cr: CairoContextLike, stamp: StripStamp | null): void {
        const layout = stamp?.layout ?? null;
        const height = layout?.height ?? 0;
        const factor = stamp?.scaleFactor ?? 1;
        const accent = this.accentColor(area);
        const foreground = this.foregroundColor(area, accent);
        cr.save();
        try {
            if (layout !== null) {
                if (layout.separators.length > 0) {
                    cr.setSourceRGBA(foreground.r, foreground.g, foreground.b, foreground.a * SEPARATOR_ALPHA);
                    cr.newPath();
                    const pillRadius = scaleActorUnits(SEPARATOR_PILL_WIDTH / 2, factor);
                    const pillTop = scaleActorUnits(SEPARATOR_PILL_INSET, factor);
                    const pillBottom = Math.max(pillTop, height - scaleActorUnits(SEPARATOR_PILL_INSET, factor));
                    for (const x of layout.separators) {
                        // Separator x is the gap start, already in
                        // actor units; only base-unit offsets scale.
                        // Capsule: top semicircle, right side, bottom
                        // semicircle, back to the start (fill closes).
                        const cx = x + scaleActorUnits(PAGER_SEPARATOR_GAP / 2, factor);
                        cr.moveTo(cx - pillRadius, pillTop + pillRadius);
                        cr.arc(cx, pillTop + pillRadius, pillRadius, Math.PI, 2 * Math.PI);
                        cr.lineTo(cx + pillRadius, pillBottom - pillRadius);
                        cr.arc(cx, pillBottom - pillRadius, pillRadius, 0, Math.PI);
                        cr.lineTo(cx - pillRadius, pillTop + pillRadius);
                    }
                    cr.fill();
                }
                for (const cell of layout.cells) {
                    if (cell.current) {
                        cr.setSourceRGBA(accent.r, accent.g, accent.b, accent.a);
                        cr.rectangle(cell.x + scaleActorUnits(1, factor), scaleActorUnits(1, factor), scaleActorUnits(PAGER_CELL_WIDTH - 2, factor), height - scaleActorUnits(2, factor));
                        cr.fill();
                    }
                }
            }
        } finally {
            cr.restore();
        }
    }

    // Top layer: workspace numbers only, unchanged from the
    // single-area painter (bold ink box centred on the cell,
    // eight black halo copies at 1px, final white glyph). It is
    // the last child and non-reactive, so numbers and their halo
    // always land above every miniature icon while presses still
    // reach the viewport.
    private paintTop(_area: DrawingAreaLike, cr: CairoContextLike, stamp: StripStamp | null): void {
        const layout = stamp?.layout ?? null;
        const height = layout?.height ?? 0;
        const factor = stamp?.scaleFactor ?? 1;
        cr.save();
        try {
            if (layout !== null && layout.cells.length > 0) {
                cr.setFontSize(scaleActorUnits(NUMBER_FONT_SIZE, factor));
                cr.selectFontFace(NUMBER_FONT_FAMILY, NUMBER_FONT_SLANT_NORMAL, NUMBER_FONT_WEIGHT_BOLD);
                for (const cell of layout.cells) {
                    const label = String(cell.number);
                    const extents = cr.textExtents(label);
                    const textX = cell.x + scaleActorUnits(PAGER_CELL_WIDTH / 2, factor) - extents.xBearing - extents.width / 2;
                    const textY = height / 2 - extents.yBearing - extents.height / 2;
                    cr.setSourceRGBA(0, 0, 0, 1);
                    for (const [haloX, haloY] of NUMBER_HALO_OFFSETS) {
                        cr.moveTo(textX + scaleActorUnits(haloX, factor), textY + scaleActorUnits(haloY, factor));
                        cr.showText(label);
                    }
                    cr.setSourceRGBA(1, 1, 1, 1);
                    cr.moveTo(textX, textY);
                    cr.showText(label);
                }
            }
        } finally {
            cr.restore();
        }
    }

    // Presses resolve against the painted stamp only. Event
    // coords are stage coords: transform against the viewport
    // (BinLayout already centred it in the panel allocation, so
    // viewport coords are layout coords) and reject failed
    // transforms and non-primary buttons.
    private onPress(event: ClutterEventLike): boolean {
        const viewport = this.viewport;
        const stamp = this.painted;
        if (this.disposed || viewport === null || stamp === null || !this.pagerEnabled) {
            return false;
        }
        if (event.get_button() !== 1) {
            return false;
        }
        let pressX: number;
        let pressY: number;
        try {
            const [stageX, stageY] = event.get_coords();
            const [ok, x, y] = viewport.transform_stage_point(stageX, stageY);
            if (ok !== true || !Number.isFinite(x) || !Number.isFinite(y)) {
                return true;
            }
            pressX = x;
            pressY = y;
        } catch (error) {
            void error;
            return true;
        }
        if (pressX < 0 || pressY < 0 || pressX >= stamp.layout.width || pressY >= stamp.layout.height) {
            return true;
        }
        const cellWidth = scaleActorUnits(PAGER_CELL_WIDTH, stamp.scaleFactor);
        const index = stamp.layout.cells.findIndex(
            (cell) => pressX >= cell.x && pressX < cell.x + cellWidth,
        );
        const cell = index >= 0 ? stamp.layout.cells[index] : undefined;
        if (cell === undefined) {
            // Press in a separator gap: handled, never dispatched.
            return true;
        }
        if (stamp.actionable[index] !== true || this.onWorkspaceActivate === undefined) {
            return true;
        }
        if (this.readGeneration() !== stamp.renderGeneration) {
            return true;
        }
        const entry: PagerWorkspaceSelectionEntry = {
            op: "select-workspace",
            out: cell.out,
            ws: cell.ws,
            rendererInput: {
                rev: stamp.rev,
                target: { kind: "workspace", out: cell.out, ws: cell.ws },
            },
        };
        let accepted = false;
        try {
            accepted = this.onWorkspaceActivate(entry) === true;
        } catch (error) {
            void error;
        }
        if (!accepted) {
            this.logger.warn(`event=pager-strip-activation-refused out=${cell.out} ws=${cell.ws}`);
        }
        return true;
    }

    // Layers are sized exactly to the layout; the viewport's
    // FixedLayout natural size follows them and BinLayout
    // centres/clamps the viewport in the panel allocation. The
    // viewport itself is never sized or positioned by us.
    private requestSize(width: number, height: number): void {
        if (this.viewport === null || (this.sizeSet?.width === width && this.sizeSet?.height === height)) {
            return;
        }
        this.sizeSet = { width, height };
        try {
            this.base?.set_width(width);
            this.base?.set_height(height);
            this.top?.set_width(width);
            this.top?.set_height(height);
        } catch (error) {
            void error;
        }
    }

    private queueLayerRepaint(layer: "base" | "top"): void {
        const viewport = this.viewport;
        if (viewport === null || !viewport.mapped || !this.pagerEnabled) {
            return;
        }
        const area = layer === "base" ? this.base : this.top;
        try {
            area?.queue_repaint();
        } catch (error) {
            void error;
            this.logger.warn("event=pager-strip-repaint-failed");
        }
    }

    private subscribeTrackedWindows(): void {
        if (this.disposed || this.trackedUnsubscribe !== null || this.onTrackedWindowsChangedOption === undefined) {
            return;
        }
        try {
            const unsubscribe = this.onTrackedWindowsChangedOption((): void => {
                this.handleTrackedWindowsChanged();
            });
            if (typeof unsubscribe === "function") {
                this.trackedUnsubscribe = unsubscribe;
            }
        } catch (error) {
            void error;
        }
    }

    private unsubscribeTrackedWindows(): void {
        const unsubscribe = this.trackedUnsubscribe;
        this.trackedUnsubscribe = null;
        if (unsubscribe !== null) {
            try {
                unsubscribe();
            } catch (error) {
                void error;
            }
        }
    }

    // Tracked-window changes (track/untrack, wm-class re-tracks)
    // invalidate cached resolutions. While hidden, unmapped, or
    // opted out that is all that happens - the invalidation lands
    // on the next remap process, with no poll or timer. While
    // live, reprocess the retained projection once.
    private handleTrackedWindowsChanged(): void {
        if (this.disposed || !this.attached) {
            return;
        }
        this.iconResolutionsDirty = true;
        const viewport = this.viewport;
        if (!this.pagerEnabled || viewport === null || !viewport.mapped || this.retained === null) {
            return;
        }
        this.process(this.retained);
    }

    // Resolve app icons for every window in the presentation
    // rows (not only the emitted miniatures: a clip change can
    // emit a previously clipped window without any membership
    // change, and its resolution is then already cached). Runs
    // only on membership change or invalidation; misses cache as
    // null so drags never re-resolve. Slots for departed windows
    // are destroyed here. Returns whether any window was
    // (re)resolved or any slot removed.
    private resolveIconMembership(rows: StripInput["rows"]): boolean {
        let changed = false;
        const seen = new Set<string>();
        for (const row of rows) {
            for (const workspace of row.workspaces) {
                for (const { win } of workspace.windows) {
                    if (typeof win !== "string" || win === "" || seen.has(win)) {
                        continue;
                    }
                    seen.add(win);
                    if (this.iconResolutionsDirty || !this.iconResolutions.has(win)) {
                        changed = true;
                        this.iconResolutions.set(win, this.resolveIconFor(win));
                        const slot = this.slots.get(win);
                        if (slot !== undefined) {
                            this.syncSlotIcon(slot);
                        } else {
                            // Reserve the actor even when the frame is clipped out,
                            // so a subsequent drag into view only places it.
                            const created = this.createSlot(win);
                            if (created !== null) {
                                this.slots.set(win, created);
                            }
                        }
                    }
                }
            }
        }
        for (const win of this.iconResolutions.keys()) {
            if (!seen.has(win)) {
                changed = true;
                this.iconResolutions.delete(win);
                const slot = this.slots.get(win);
                if (slot !== undefined) {
                    this.slots.delete(win);
                    this.destroySlot(slot, this.viewport);
                }
            }
        }
        // Clear after the departure teardown, not before it:
        // destroying a departed slot marks resolutions dirty
        // (destroySlotIcon), but the departed resolution was
        // just deleted, so the retained cached resolutions are
        // still valid - the next unchanged update re-resolves
        // nothing. No tracker invalidation can land during
        // this synchronous loop (actor destruction does not
        // untrack windows), so clearing here loses nothing.
        this.iconResolutionsDirty = false;
        return changed;
    }

    private resolveIconFor(winId: string): ShellAppLike | null {
        if (this.iconAppForWindow === undefined) {
            return null;
        }
        try {
            const app = this.iconAppForWindow(winId);
            if (app === null || typeof app !== "object" || typeof app.create_icon_texture !== "function") {
                return null;
            }
            return app;
        } catch (error) {
            void error;
            return null;
        }
    }

    private safeSyncBins(layout: PagerLayout, scaleFactor: number): void {
        if (this.viewport === null || this.base === null) {
            this.lastSuccessfulSync = null;
            return;
        }
        try {
            this.syncBins(layout, scaleFactor);
            this.lastSuccessfulSync = { layout, scaleFactor };
        } catch (error) {
            void error;
            this.logger.warn("event=pager-strip-icon-sync-failed");
            this.lastSuccessfulSync = null;
        }
    }

    // Sync retained miniature actors to one layout, in layout
    // order. Slots for all row windows already exist (created at
    // membership resolution, emitted or clipped), so this only
    // positions, restyles, rescales and inserts: unchanged
    // membership creates and resolves nothing.
    private syncBins(layout: PagerLayout, scaleFactor: number): void {
        const viewport = this.viewport;
        const base = this.base;
        if (viewport === null || base === null) {
            return;
        }
        const palette = this.miniaturePalette(base);
        const emitted: MiniatureSlot[] = [];
        const emittedWins: string[] = [];
        for (const cell of layout.cells) {
            for (const mini of cell.miniatures) {
                let slot = this.slots.get(mini.win);
                if (slot === undefined) {
                    const created = this.createSlot(mini.win);
                    if (created === null) {
                        continue;
                    }
                    slot = created;
                    this.slots.set(mini.win, slot);
                }
                this.syncSlot(slot, mini, cell.current, palette, scaleFactor);
                emitted.push(slot);
                emittedWins.push(mini.win);
            }
        }
        const emittedSet = new Set(emittedWins);
        for (const slot of this.slots.values()) {
            if (emittedSet.has(slot.win)) {
                continue;
            }
            if (slot.binShown) {
                slot.bin.hide();
                slot.binShown = false;
            }
            if (slot.icon !== null && slot.iconShown) {
                slot.icon.hide();
                slot.iconShown = false;
            }
            if (slot.inContainer) {
                try {
                    viewport.remove_child(slot.bin);
                } catch (error) {
                    void error;
                }
                slot.inContainer = false;
            }
        }
        const orderChanged = emittedWins.length !== this.emittedOrder.length
            || emittedWins.some((winId, index) => winId !== this.emittedOrder[index]);
        if (orderChanged) {
            this.syncBinOrder(viewport, base, emitted);
            this.emittedOrder = emittedWins;
        }
    }

    private syncSlot(
        slot: MiniatureSlot,
        mini: PagerMiniatureLayout,
        cellCurrent: boolean,
        palette: MiniaturePalette,
        scaleFactor: number,
    ): void {
        const rect = `${mini.x},${mini.y},${mini.w},${mini.h}`;
        if (slot.lastRect !== rect) {
            slot.bin.set_position(mini.x, mini.y);
            slot.bin.set_width(mini.w);
            slot.bin.set_height(mini.h);
            slot.lastRect = rect;
        }
        const style = this.miniatureStyle(mini, cellCurrent, palette, scaleFactor);
        if (slot.lastStyle !== style) {
            slot.bin.set_style(style);
            slot.lastStyle = style;
        }
        if (!slot.binShown) {
            slot.bin.show();
            slot.binShown = true;
        }
        if (slot.icon !== null) {
            if (mini.icon !== null) {
                // Actual actor side is the requested 16 x the
                // stamp factor (StIcon prop x theme scale), so
                // the transform lands it exactly on the rect.
                const scale = mini.icon.w / (ICON_SOURCE_SIZE * scaleFactor);
                if (slot.lastScale !== scale) {
                    slot.icon.set_scale(scale, scale);
                    slot.lastScale = scale;
                }
                // Bin-relative position of the layout icon rect
                // (the bin sits at the miniature rect, so the
                // icon's layout origin minus the bin's origin).
                const iconX = mini.icon.x - mini.x;
                const iconY = mini.icon.y - mini.y;
                const iconPos = `${iconX},${iconY}`;
                if (slot.lastIconPos !== iconPos) {
                    slot.icon.set_position(iconX, iconY);
                    slot.lastIconPos = iconPos;
                }
                if (!slot.iconShown) {
                    slot.icon.show();
                    slot.iconShown = true;
                }
            } else if (slot.iconShown) {
                // Below the legible fit: retain the actor hidden
                // at its fixed source size for the next resize.
                slot.icon.hide();
                slot.iconShown = false;
            }
        }
    }

    // Destroy only the icon actor (box and resolution retained):
    // the hidden gate on unmap/opt-out, app replacement, and slot
    // teardown all share this. Recreation is from the retained
    // resolution when visible again.
    private destroySlotIcon(slot: MiniatureSlot): void {
        if (slot.icon === null) {
            return;
        }
        try {
            slot.icon.destroy();
        } catch (error) {
            void error;
        }
        slot.icon = null;
        slot.iconApp = null;
        slot.iconFailedFor = null;
        slot.lastScale = null;
        slot.lastIconPos = null;
        slot.iconShown = false;
        // The retained resolution is stale the moment its actor
        // dies: the next process re-resolves from the tracker
        // before recreating any icon from it.
        this.iconResolutionsDirty = true;
    }

    private destroySlotIcons(): void {
        for (const slot of this.slots.values()) {
            this.destroySlotIcon(slot);
        }
    }

    private syncSlotIcon(slot: MiniatureSlot): void {
        const app = this.iconResolutions.get(slot.win) ?? null;
        if (slot.icon !== null && slot.iconApp !== app) {
            this.destroySlotIcon(slot);
        }
        if (slot.icon === null && app !== null && slot.iconFailedFor !== app) {
            const icon = this.createIconActor(app, slot);
            if (icon !== null) {
                slot.icon = icon;
                slot.iconApp = app;
                try {
                    slot.bin.add_child(icon);
                } catch (error) {
                    void error;
                    // The created actor never joined the bin:
                    // destroy it so nothing staged outlives the
                    // failed slot, then stay iconless.
                    try {
                        icon.destroy();
                    } catch (destroyError) {
                        void destroyError;
                    }
                    slot.iconFailedFor = app;
                    slot.icon = null;
                    slot.iconApp = null;
                }
            }
        }
    }

    private createSlot(win: string): MiniatureSlot | null {
        let bin: StWidgetLike;
        try {
            // FixedLayout miniature (not St.Bin): the icon keeps
            // its 16px preferred allocation at the fixed origin,
            // so zero-pivot scaling lands exactly on the layout
            // icon rect at every size. BinLayout would allocate
            // the icon the rest of the box and pivot-scale it
            // off-rect below 16px.
            bin = new St.Widget({
                layout_manager: new Clutter.FixedLayout(),
                reactive: false,
            });
        } catch (error) {
            void error;
            return null;
        }
        const slot: MiniatureSlot = {
            win,
            bin,
            icon: null,
            iconApp: null,
            iconFailedFor: null,
            lastStyle: null,
            lastRect: null,
            lastScale: null,
            lastIconPos: null,
            iconShown: false,
            binShown: false,
            inContainer: false,
        };
        this.syncSlotIcon(slot);
        return slot;
    }

    // One actor per slot from the app's icon texture at the fixed
    // requested size 16 (create_icon_texture binds app.icon to
    // the actor's gicon, so a later app icon change repaints
    // with no re-resolution; StTextureCache shares the artwork
    // across slots of the same app and fills it in
    // asynchronously; the actor's actual side is 16 x the live
    // theme factor, refreshed by StIcon itself on theme
    // changes). Opacity set once here. Pivot stays at the
    // default (0,0): scaling about the fixed origin composes
    // exactly onto the layout icon rect.
    private createIconActor(app: ShellAppLike, slot: MiniatureSlot): ShellAppIconActorLike | null {
        try {
            const actor = app.create_icon_texture(ICON_SOURCE_SIZE);
            actor.set_opacity(ICON_OPACITY);
            actor.set_reactive(false);
            actor.hide();
            return actor;
        } catch (error) {
            void error;
            slot.iconFailedFor = app;
            return null;
        }
    }

    private destroySlot(slot: MiniatureSlot, viewport: StWidgetLike | null): void {
        this.destroySlotIcon(slot);
        if (slot.inContainer && viewport !== null) {
            try {
                viewport.remove_child(slot.bin);
            } catch (error) {
                void error;
            }
            slot.inContainer = false;
        }
        try {
            slot.bin.destroy();
        } catch (error) {
            void error;
        }
    }

    // Clutter only inserts unparented children; use its reorder API for
    // attached bins. Starting above the base leaves the top layer last.
    private syncBinOrder(viewport: StWidgetLike, base: DrawingAreaLike, emitted: readonly MiniatureSlot[]): void {
        let sibling: unknown = base;
        for (const slot of emitted) {
            if (slot.inContainer) {
                viewport.set_child_above_sibling(slot.bin, sibling);
            } else {
                viewport.insert_child_above(slot.bin, sibling);
                slot.inContainer = true;
            }
            sibling = slot.bin;
        }
    }

    private miniaturePalette(base: DrawingAreaLike): MiniaturePalette {
        if (this.cachedPalette !== null) {
            return this.cachedPalette;
        }
        const accent = this.accentColor(base);
        const highlight = this.concreteHighlight() ?? accent;
        const foreground = this.foregroundColor(base, accent);
        // Byte-granularity RGB equality, half a step apart: both
        // colours are byte-quantised.
        const highlightIsAccent = Math.abs(highlight.r - accent.r) <= 0.5 / 255
            && Math.abs(highlight.g - accent.g) <= 0.5 / 255
            && Math.abs(highlight.b - accent.b) <= 0.5 / 255;
        const palette: MiniaturePalette = {
            accent,
            highlight,
            focusedFill: dimAccent(highlight),
            foreground,
            highlightIsAccent,
        };
        this.cachedPalette = palette;
        return palette;
    }

    // The miniature box as bin CSS, painted once by the bin (never
    // also in Cairo): background fill under a 1px border. The
    // focused contrast halo on a current cell whose highlight
    // equals the accent is an outer box-shadow ring in the
    // foreground colour (St parses box-shadow offsets/blur/spread
    // and paints the outer ring outside the allocation,
    // st-theme-node.c), matching the former Cairo halo stroke.
    private miniatureStyle(mini: PagerMiniatureLayout, cellCurrent: boolean, palette: MiniaturePalette, scaleFactor: number): string {
        const fill = mini.focused ? palette.focusedFill : { r: MINIATURE_GRAY, g: MINIATURE_GRAY, b: MINIATURE_GRAY, a: 1 };
        const border = mini.focused
            ? palette.highlight
            : { r: MINIATURE_BORDER_GRAY, g: MINIATURE_BORDER_GRAY, b: MINIATURE_BORDER_GRAY, a: 1 };
        // CSS px lengths divide by the factor (presentation.ts
        // convention): a 1-unit actor border is 1/factor px here.
        const oneUnit = cssPxFromActorUnits(1, scaleFactor);
        let style = `background-color: ${this.cssRgba(fill)}; border: ${oneUnit} solid ${this.cssRgba(border)};`;
        if (mini.focused && cellCurrent && palette.highlightIsAccent) {
            style += ` box-shadow: 0px 0px 0px ${oneUnit} ${this.cssRgba(palette.foreground)};`;
        }
        return style;
    }

    private cssRgba(color: RgbaColor): string {
        const byte = (value: number): number => Math.min(255, Math.max(0, Math.round(value * 255)));
        const r = byte(color.r);
        const g = byte(color.g);
        const b = byte(color.b);
        if (color.a >= 1) {
            return `rgb(${r}, ${g}, ${b})`;
        }
        const alpha = Math.min(1, Math.max(0, color.a));
        return `rgba(${r}, ${g}, ${b}, ${Math.round(alpha * 1000) / 1000})`;
    }

    private nativeColor(color: CairoColorLike | null | undefined): RgbaColor | null {
        if (color === null || color === undefined || typeof color !== "object") {
            return null;
        }
        const { red, green, blue, alpha } = color;
        if (![red, green, blue, alpha].every((v) => typeof v === "number" && Number.isFinite(v))) {
            return null;
        }
        const channel = (v: number): number => Math.min(255, Math.max(0, v)) / 255;
        return { r: channel(red), g: channel(green), b: channel(blue), a: channel(alpha) };
    }

    // Shell accent via the theme node property the inline style
    // defines. The stored highlight never substitutes for it.
    private accentColor(area: DrawingAreaLike): RgbaColor {
        try {
            const [found, color] = area.get_theme_node().lookup_color(ACCENT_PROPERTY, false);
            if (found) {
                return this.nativeColor(color) ?? this.fallbackColor();
            }
        } catch (error) {
            void error;
        }
        return this.fallbackColor();
    }

    private foregroundColor(area: DrawingAreaLike, accent: RgbaColor): RgbaColor {
        try {
            const color = this.nativeColor(area.get_theme_node().get_foreground_color());
            if (color !== null) {
                return color;
            }
        } catch (error) {
            void error;
        }
        return accent;
    }

    // Stored highlight as a concrete colour; the theme token
    // and absent/unparseable values return null (accent rides).
    private concreteHighlight(): RgbaColor | null {
        const color = this.highlightColor;
        if (color === null || color === "" || color === "-st-accent-color") {
            return null;
        }
        const hex = /^#([0-9a-f]{6})([0-9a-f]{2})?$/i.exec(color);
        if (hex !== null) {
            const parsed = Number.parseInt(hex[1] as string, 16);
            return {
                r: ((parsed >> 16) & 0xff) / 255,
                g: ((parsed >> 8) & 0xff) / 255,
                b: (parsed & 0xff) / 255,
                a: hex[2] !== undefined ? Number.parseInt(hex[2], 16) / 255 : 1,
            };
        }
        const rgba = /^rgba\(\s*(\d{1,3})\s*,\s*(\d{1,3})\s*,\s*(\d{1,3})(?:\s*,\s*([0-9.]+))?\s*\)$/i.exec(color);
        if (rgba !== null) {
            const channel = (v: string): number => Math.min(255, Math.max(0, Number(v))) / 255;
            const alpha = rgba[4] !== undefined ? Number(rgba[4]) : 1;
            return {
                r: channel(rgba[1] as string),
                g: channel(rgba[2] as string),
                b: channel(rgba[3] as string),
                a: Number.isFinite(alpha) ? Math.min(1, Math.max(0, alpha)) : 1,
            };
        }
        return null;
    }

    private fallbackColor(): RgbaColor {
        const parsed = /^#([0-9a-f]{6})$/i.exec(FALLBACK_APPEARANCE.colors.pagerHighlight);
        if (parsed === null) {
            return { r: 0.5, g: 0.5, b: 0.5, a: 1 };
        }
        const value = Number.parseInt(parsed[1] as string, 16);
        return {
            r: ((value >> 16) & 0xff) / 255,
            g: ((value >> 8) & 0xff) / 255,
            b: (value & 0xff) / 255,
            a: 1,
        };
    }

    private readGeometries(): ReadonlyMap<string, PagerOutputGeometry> {
        if (this.outputGeometries === undefined) {
            return new Map();
        }
        try {
            const geometries = this.outputGeometries();
            return geometries instanceof Map ? geometries : new Map();
        } catch (error) {
            void error;
            return new Map();
        }
    }

    private readPrimary(): string | undefined {
        if (this.primaryOutput === undefined) {
            return undefined;
        }
        try {
            const primary = this.primaryOutput();
            return typeof primary === "string" && primary.length > 0 ? primary : undefined;
        } catch (error) {
            void error;
            return undefined;
        }
    }

    private workspaceIsBound(out: string, wsId: string): boolean {
        if (this.workspaceBound === undefined) {
            return false;
        }
        try {
            return this.workspaceBound(out, wsId) === true;
        } catch (error) {
            void error;
            return false;
        }
    }

    private readGeneration(): number {
        if (this.generation === undefined) {
            return 0;
        }
        try {
            const value = this.generation();
            return typeof value === "number" && Number.isSafeInteger(value) ? value : -1;
        } catch (error) {
            void error;
            return -1;
        }
    }
}
