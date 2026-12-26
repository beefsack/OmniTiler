// Full world observation capture (D5): one complete normalized report on
// EVERY accepted update covering all outputs/workspaces/hidden windows, with
// explicit unreadable scope holds. Snapshot is the latest actual host state,
// never a desired cache. Native observation and safety stay independent of
// Planner: this module never decides tiling, order, membership, or cleanup.

import { decodeList } from "./qml-list";
import { normalizeNativeId } from "./native-id";
import { readNativeAlias } from "./native-alias";
import type { NativeGestureSnapshot } from "./world-gesture";
import { windowAtIncludesLifetime } from "./world-native";
import { normalizeScopeClassList, windowMatchesScopeClass } from "./scope-class";
import {
    FIXED_SIZE_PREDICATE_DEFAULT,
    FIXED_SIZE_PREDICATE_EITHER,
    normalizeFixedSizePredicate,
    readFixedSizePredicateValue,
} from "./world-settings-live";

// Fixed-size admission predicate (same validated predicate tokens): a window is fixed-size
// when its declared min/max extents are finite, in range, non-sentinel, and
// equal on both axes (default) or either axis (either-axis-fixed). Pure
// classification; the core owns admission.
function isFixedSizeWindow(
    minSize: { readonly w: unknown; readonly h: unknown } | null | undefined,
    maxSize: { readonly w: unknown; readonly h: unknown } | null | undefined,
    predicate: unknown,
): boolean {
    if (minSize === null || minSize === undefined || maxSize === null || maxSize === undefined) {
        return false;
    }
    const bounds = [minSize.w, minSize.h, maxSize.w, maxSize.h];
    for (const bound of bounds) {
        if (typeof bound !== "number" || !Number.isInteger(bound)) {
            return false;
        }
        if (bound < 0 || bound > 16384) {
            return false;
        }
    }
    const minW = minSize.w as number;
    const minH = minSize.h as number;
    const maxW = maxSize.w as number;
    const maxH = maxSize.h as number;
    if (minW === 0 && minH === 0 && maxW === 0 && maxH === 0) {
        return false;
    }
    if (normalizeFixedSizePredicate(predicate) === FIXED_SIZE_PREDICATE_EITHER) {
        return (minW === maxW && minW !== 0) || (minH === maxH && minH !== 0);
    }
    return minW === maxW && minW !== 0 && minH === maxH && minH !== 0;
}
import {
    readDesktopForOutput,
    isSeparateWorkspaceMode,
    resolveEffectiveWorkspaceMode,
    type WorkspaceMode,
} from "./workspace-native";
import { isCarriedPoint, isCarriedRect, isOpaqueId, utf8ByteLength } from "../../ts/world-client/src/index";
import { mapNativePid } from "./world-connection";

// Documented core bounds (tiler-core world_report): outputs 16, total
// native inventory 16*256, windows/closed/minimized 10000, bindings 4096,
// feedback 1024, domains 64. Overflow truncates with explicit incomplete
// holds, never a silent null report (null only when no output exists at
// all, when there is nothing to report).
const MAX_SCREENS = 16;
const MAX_DESKTOPS_TOTAL = 4096;
const MAX_NATIVE_PER_OUTPUT = 256;
const MAX_WINDOWS = 10000;
const MAX_CLOSED = 10000;
const MAX_DOMAINS = 64;
const MAX_WINDOW_DESKTOPS = 4096;

export interface ObservedWindow {
    win: string;
    ref: object;
    out: string;
    ws: string;
    rect: { x: number; y: number; w: number; h: number };
    floating: boolean;
    fitExcluded: boolean;
    fullscreen: boolean;
    maximized: boolean;
    sticky: boolean;
    fixedAuto: boolean;
    fixedSuppress: boolean;
    hints: { minW: number | null; minH: number | null; maxW: number | null; maxH: number | null };
    minimized: boolean;
    // Stage1 host-owned native workspace evidence: the ACTUAL native
    // desktop id homing this window when exactly one member desktop is
    // enumerated (multi-homed and sticky-empty-homed windows read null,
    // never a guess), nulled for the whole report when hostOwned is false.
    // Never an alias of the logical observedWs (which the adapter cannot
    // claim and always reports null).
    nativeWs: string | null;
}

// Raw KWin-shaped capture row (Stage 4 broker-classified lane): native
// facts only, never verdicts. The Rust broker normalizes these into the
// projected v2 WindowFacts via the shared window_policy/size_hints entry
// points before the strict decode; carrying any projected verdict key
// (`floating`, `fitExcluded`, `fixedAuto`, `fixedSuppress`, `hints`,
// `rect`, `observedWs`, `nativeWs`) refuses server-side as unknown-field.
// Container values mirror the KWin Q_PROPERTY shapes (`frameGeometry` /
// `clientGeometry` RectF as {x,y,width,height}, `minSize` / `maxSize`
// QSizeF as {width,height}); role/control/ownership/overlay state mirrors
// the KWin property names. Frame/client extents stay fractional here;
// rounding happens once at the classification boundary.
export interface RawWindowFact {
    win: string;
    out: string;
    frameGeometry: { x: number; y: number; width: number; height: number };
    clientGeometry: { x: number; y: number; width: number; height: number } | null;
    minSize: { width: number; height: number } | null;
    maxSize: { width: number; height: number } | null;
    // Native desktop membership: every enumerated homing desktop id
    // (mechanical, never the logical observed slot). Single-member rows
    // project to nativeWs; anything else projects to unknown.
    desktops: string[];
    normalWindow: boolean;
    managed: boolean;
    deleted: boolean;
    transient: boolean;
    // Owning window identity when transient (null when independent).
    transientFor: string | null;
    dialog: boolean;
    modal: boolean;
    wantsInput: boolean;
    fullScreen: boolean;
    // KWin MaximizeMode integer (0 restores, nonzero maximizes); the
    // broker treats any nonzero value as maximized.
    maximizeMode: number;
    onAllDesktops: boolean;
    minimized: boolean;
    // KWin `m_hidden` (`src/window.h:590` `Q_PROPERTY(bool hidden READ
    // isHidden NOTIFY hiddenChanged)` at pinned v6.7.4, distinct from
    // `m_hiddenByShowDesktop`, off-desktop, Activity, or minimized state).
    hidden: boolean;
    // v4 native-fact projection (mechanical reads, never verdicts). The
    // strict v4 report carries these directly. Unreadable facts ride null;
    // a known absent PID carries the window-only token from mapNativePid.
    // Unreadable resizable/above/below facts stay null so incomplete fakes
    // hold narrowly instead of clearing the lane.
    rectV4: { x: number; y: number; w: number; h: number };
    hintsV4: { minW: number | null; minH: number | null; maxW: number | null; maxH: number | null };
    // Single enumerated homing desktop id, or null when the membership is
    // not exactly one desktop (the v4 builder omits the key then; the
    // hostOwned gate applies at build time, never here).
    nativeWsV4: string | null;
    resizable: boolean | null;
    above: boolean | null;
    below: boolean | null;
    // Neutral fullscreen-exit path availability (KWin `Window::isFullScreenable`):
    // null when unreadable, never inferred from fullscreen state or ownership.
    fullScreenable: boolean | null;
    role: string | null;
    appId: string | null;
    processId: string | null;
    class: string | null;
    title: string | null;
    windowType: string;
}

export interface ObservedScreenFact {
    out: string;
    full: { x: number; y: number; w: number; h: number } | null;
    work: { x: number; y: number; w: number; h: number } | null;
    gap: number;
    outer: number;
    complete: boolean;
    primary: boolean;
    // Neutral LogicalOutput manufacturer/model/serialNumber (v6.8.1):
    // null when unknown/unreadable/overbound, never ""; overbound holds
    // the screen incomplete. Connector rides null (report lane).
    manufacturer: string | null;
    model: string | null;
    serial: string | null;
}

export interface ObservedViewFact {
    out: string;
    // Logical workspace id viewed on this output, or "" when unmapped
    // (unknown). Resolved through the converged adapter binding snapshot;
    // never the native id, never a guess.
    view: string;
}

export interface ObservedNativeFact {
    out: string;
    order: string[];
    current: string;
    // Exact per-desktop native occupancy: one row per ordered desktop id,
    // counting every raw enumerated non-sticky window (including unmanaged,
    // deleted, minimized, non-normal, and scope-foreign windows; never
    // derived from managed WindowFacts). Sticky windows (onAllDesktops true)
    // occupy no desktop. Explicit null counts ride when membership is
    // unreadable, never zero.
    occupancy: Array<{ native: string; count: number | null }>;
}

export interface ObservedPresentation {
    foreground: string;
    minimized: boolean;
    maximized: boolean;
    fullscreen: boolean;
    cloaked: boolean;
    hiddenWorkspace: boolean;
    shell: boolean;
    frame: { x: number; y: number; w: number; h: number } | null;
    borderEnabled: boolean;
    underlayEnabled: boolean;
    borderGap: number;
    borderWidth: number;
    underlayExtension: number;
    chordHeld: boolean;
    moveWindow: string;
    paused: boolean;
    pagerOrder: string[];
    pagerFrames: Array<{
        win: string;
        live: { x: number; y: number; w: number; h: number } | null;
        float: { x: number; y: number; w: number; h: number } | null;
        tile: { x: number; y: number; w: number; h: number } | null;
    }>;
}

export interface ObservedDomain {
    id: string;
    ws: string;
    bounds: { x: number; y: number; w: number; h: number };
    gap: number;
    outer: number;
    focused: string;
    readable: boolean;
    hold: string;
    windows: ObservedWindow[];
    closed: string[];
    complete: boolean;
}

export interface WorldObservation {
    mode: WorkspaceMode;
    topology: Array<{ out: string; order: string[]; current: string; complete: boolean; rect: { x: number; y: number; w: number; h: number } | null; primary: boolean }>;
    bindings: Array<{ logical: string; native: string; out: string; pin: boolean; disp: boolean; managed: boolean }>;
    domains: ObservedDomain[];
    // Explicit minimized lifetimes, separate from active tiled domain
    // membership. Minimized windows are absent from `domains[].windows`;
    // the report carries them here so the core never tiles them and never
    // infers a close from their absence. Entries are full local
    // `ObservedWindow` carriers (including the live client ref and the
    // native sticky state) so the apply loop can membership-actuate them;
    // only win/out/ws/sticky ride the wire.
    minimized: ObservedWindow[];
    // Ingress fixed-size admission predicate wire token. The core applies it
    // to subsequent admissions only, never reclassifying retained windows.
    predicate: "both-axes-fixed" | "either-axis-fixed";
    complete: boolean;
    gesture: boolean;
    focusedGlobal: string;
    // Foreground provenance for the v4 `foregroundKnown` bit: true with a
    // nonempty focusedGlobal proves bound foreground, true with empty proves
    // no client, false (always with empty focus) means unknown. Set only by
    // the typed activeWindow sample above, never by plans or setter success.
    foregroundKnown: boolean;
    // Local raw sample before the inventory join, never serialized. It
    // lets the last-moment apply read keep the same unknown projection
    // when the same native client remains outside the observed inventory.
    foregroundSample?: string | null;
    // Raw KWin-shaped classification facts (Stage 4 broker-classified
    // lane). The broker normalizes these into projected v4 facts via the
    // shared Rust predicates; the adapter never preselects verdicts here.
    screens: ObservedScreenFact[];
    windowFacts: RawWindowFact[];
    // Positive show-state witnesses sampled for an outstanding switch only.
    // The report encoder also requires the entry capture fence to hold.
    shownWindows?: ReadonlySet<string>;
    // Adapter-retained intent inputs for the broker classification
    // (mechanical retentions, never verdicts): converged intentional-float
    // membership and fixed-window tile overrides. Absent reads as empty.
    floatIntent: string[];
    tileIntent: string[];
    views: ObservedViewFact[];
    closed: string[];
    // Host-owned native desktop evidence: true only when the native
    // inventory enumerated readably with a known current per screen. When
    // false, nativeWs reads null everywhere and native rides empty (the
    // core refuses nativeWs without hostOwned).
    hostOwned: boolean;
    // True when every native order has the same length.
    equalCount: boolean;
    native: ObservedNativeFact[];
    // Neutral action/cursor facts: cursor in FULL-rect adapter units (null
    // when unreadable); actionForeground is the active output (null when
    // unknown); actionCached is null (the adapter retains no output cache);
    // actionOutputs is the ordered known-output registry.
    cursor: { x: number; y: number } | null;
    // Raw same-capture script window fact: the live `windowAt` identity at
    // the cursor position (opaque id), or null when unreadable/unknown.
    // Advisory only: never a target, never an invention; the broker owns
    // the combination with the authoritative native snapshot.
    cursorWindow?: string | null;
    // Authoritative native gesture snapshot (effect-owned lifecycle only):
    // the raw snapshot for this capture, or null when no native gesture
    // facts are known. Script signals never mint here; the broker maps this
    // raw lane (plus the same-capture cursor/windowAt facts) to the core
    // ingress. Terminal snapshots freeze the native finish cursor.
    nativeGesture?: NativeGestureSnapshot | null;
    // Stage 5 causal coverage witness (effect-owned, never the JS transport
    // watermark): the native-invalidation source instance plus the counter
    // value covered by this capture, or null when the effect facts are
    // unknown. The broker validates and strips this raw lane before the
    // strict core decode, records it as the capture's coverage, and serves
    // it back with the presentation; missing proof yields no drawable
    // coverage, never guessed truth.
    nativeInvalidWitness?: { instance: string; counter: string } | null;
    // Adapter-local causal watermark for the v4 FrameWitness (never the
    // native effect counter, never the broker obs): the canonical local
    // invalidation watermark retained by the entry's start/end fence around
    // the actual capture, or null when the fence failed (reentrant
    // invalidation, generation/effect reset). The v4 presentation encoder
    // derives witness {win,obs,frame,foreground} from this plus the
    // same-capture foreground facts; null suppresses only witness/paint.
    localInvalidWatermark?: string | null;
    actionForeground: string | null;
    actionCached: null;
    actionOutputs: string[];
    // Stage-4b core-actuated cursor settings: the adapter declares no
    // core-actuated cursor behavior (never warps; preserves unsupported
    // warp truth), so both read false.
    focusFollowsCursor: boolean;
    cursorWarp: boolean;
    // Cursor-first targeting declarations matching adapter behavior: the
    // adapter resolves from the focused/active output, never cursor-first.
    switchTarget: "focused-output";
    freshPlacement: "focused-output-last-focused";
    presentation: ObservedPresentation;
}

function readProp(value: object, property: string): unknown {
    try {
        return Reflect.get(value, property);
    } catch (error) {
        void error;
        return undefined;
    }
}

function toInt(value: unknown): number | null {
    if (typeof value !== "number" || !Number.isFinite(value)) {
        return null;
    }
    const r = Math.round(value);
    return Number.isSafeInteger(r) ? r : null;
}

function readRect(ref: object): { x: number; y: number; w: number; h: number } | null {
    const g = readProp(ref, "frameGeometry");
    if (typeof g !== "object" || g === null) {
        return null;
    }
    const r = g as Record<string, unknown>;
    const x = toInt(r["x"]);
    const y = toInt(r["y"]);
    const w = toInt(r["width"] !== undefined ? r["width"] : r["w"]);
    const h = toInt(r["height"] !== undefined ? r["height"] : r["h"]);
    if (x === null || y === null || w === null || h === null || !isCarriedRect(x, y, w, h)) {
        return null;
    }
    return { x, y, w, h };
}

// Read-only window client rectangle (KWin `clientGeometry` Q_PROPERTY at
// pinned v6.7.4 `src/window.h:128`, floor proven at sibling v6.6.0
// `src/window.h:123`, identical at v6.6.4: the window geometry without frame
// borders, global screen coordinates). Same KWin-logical rounding and
// bounds as the decorated frame above; null when unreadable. Used only
// for client-to-decorated size-hint conversion, never for placement.
function readClientRect(ref: object): { x: number; y: number; w: number; h: number } | null {
    const g = readProp(ref, "clientGeometry");
    if (typeof g !== "object" || g === null) {
        return null;
    }
    const r = g as Record<string, unknown>;
    const x = toInt(r["x"]);
    const y = toInt(r["y"]);
    const w = toInt(r["width"] !== undefined ? r["width"] : r["w"]);
    const h = toInt(r["height"] !== undefined ? r["height"] : r["h"]);
    if (x === null || y === null || w === null || h === null || !isCarriedRect(x, y, w, h)) {
        return null;
    }
    return { x, y, w, h };
}

function readClientArea(surface: object, outputRef: object, desktopRef: object): { x: number; y: number; w: number; h: number } | null {
    const fn = readProp(surface, "clientArea");
    if (typeof fn !== "function") {
        return null;
    }
    let area: unknown;
    try {
        area = Reflect.apply(fn as (...a: ReadonlyArray<never>) => unknown, surface, [0, outputRef, desktopRef]);
    } catch (error) {
        void error;
        return null;
    }
    if (typeof area !== "object" || area === null) {
        return null;
    }
    const r = area as Record<string, unknown>;
    const x = toInt(r["x"]);
    const y = toInt(r["y"]);
    const w = toInt(r["width"] !== undefined ? r["width"] : r["w"]);
    const h = toInt(r["height"] !== undefined ? r["height"] : r["h"]);
    if (x === null || y === null || w === null || h === null || w <= 0 || h <= 0) {
        return null;
    }
    return { x, y, w, h };
}

function readHintSize(value: unknown): { w: number; h: number } | null {
    if (typeof value !== "object" || value === null) {
        return null;
    }
    const r = value as Record<string, unknown>;
    const w = toInt(r["width"] !== undefined ? r["width"] : r["w"]);
    const h = toInt(r["height"] !== undefined ? r["height"] : r["h"]);
    if (w === null || h === null || w < 0 || h < 0) {
        return null;
    }
    return { w, h };
}

// Raw fractional rectangle read for the broker-classified lane: finite
// KWin-logical pixels carried verbatim (no rounding here; the broker
// rounds once at classification). Null when the shape is unreadable;
// degenerate or out-of-bound geometry also reads null so the caller holds
// the scope exactly like the rounded read below, never sending a rect the
// broker would refuse.
function readRawRect(ref: object): { x: number; y: number; width: number; height: number } | null {
    const g = readProp(ref, "frameGeometry");
    if (typeof g !== "object" || g === null) {
        return null;
    }
    const r = g as Record<string, unknown>;
    const xn = r["x"];
    const yn = r["y"];
    const wn = r["width"] !== undefined ? r["width"] : r["w"];
    const hn = r["height"] !== undefined ? r["height"] : r["h"];
    if (
        typeof xn !== "number" || !Number.isFinite(xn) ||
        typeof yn !== "number" || !Number.isFinite(yn) ||
        typeof wn !== "number" || !Number.isFinite(wn) ||
        typeof hn !== "number" || !Number.isFinite(hn)
    ) {
        return null;
    }
    const x: number = xn;
    const y: number = yn;
    const w: number = wn;
    const h: number = hn;
    if (!isCarriedRect(x, y, w, h)) {
        return null;
    }
    return { x, y, width: w, height: h };
}

// Raw fractional client-rectangle read: null when absent or unreadable
// (the broker nulls converted hint bounds without a delta, never mixing
// client and frame spaces).
function readRawClientRect(ref: object): { x: number; y: number; width: number; height: number } | null {
    const g = readProp(ref, "clientGeometry");
    if (typeof g !== "object" || g === null) {
        return null;
    }
    const r = g as Record<string, unknown>;
    const xn = r["x"];
    const yn = r["y"];
    const wn = r["width"] !== undefined ? r["width"] : r["w"];
    const hn = r["height"] !== undefined ? r["height"] : r["h"];
    if (
        typeof xn !== "number" || !Number.isFinite(xn) ||
        typeof yn !== "number" || !Number.isFinite(yn) ||
        typeof wn !== "number" || !Number.isFinite(wn) ||
        typeof hn !== "number" || !Number.isFinite(hn)
    ) {
        return null;
    }
    const x: number = xn;
    const y: number = yn;
    const w: number = wn;
    const h: number = hn;
    if (!(w > 0 && h > 0)) {
        return null;
    }
    return { x, y, width: w, height: h };
}

// Raw client size-hint read: truthful finite QSizeF extents carried
// verbatim, including negatives and sentinels (the broker and the shared
// core predicates sanitize). Null only when absent or unreadable.
function readRawSize(value: unknown): { width: number; height: number } | null {
    if (typeof value !== "object" || value === null) {
        return null;
    }
    const r = value as Record<string, unknown>;
    const w = r["width"] !== undefined ? r["width"] : r["w"];
    const h = r["height"] !== undefined ? r["height"] : r["h"];
    if (typeof w !== "number" || !Number.isFinite(w) || typeof h !== "number" || !Number.isFinite(h)) {
        return null;
    }
    return { width: w, height: h };
}

// Required native boolean: missing or non-boolean native facts hold
// the whole fact set (never eligible defaults, never invented facts).
// No absent fallbacks: production KWin always provides these
// Q_PROPERTYs; offline fakes must declare them explicitly.
function readReqBool(ref: object, property: string): boolean | null {
    const raw = readProp(ref, property);
    return typeof raw === "boolean" ? raw : null;
}

// Client-to-decorated hint conversion (Stage 3/5 coordinate proof): Qt
// minSize/maxSize are CLIENT sizes, but the wire hints are DECORATED-FRAME
// sizes matching WindowFact.rect, which the core clamp assessment compares
// observed frames against. wire = client + (frame - client) per axis, both
// rects Math.round'ed KWin-logical pixels. Zero/sentinel values are
// space-invariant (no minimum, unbounded maximum) and ride verbatim for
// core-side sanitize; negatives never reach conversion (readHintSize
// refuses them upstream, so the bound reads null). Only positive in-bound
// client values convert, and an unknown delta (unreadable client rect)
// nulls those bounds instead of mixing client and frame spaces. A
// converted bound over the carried-geometry bound rides exact: the KDE
// side must not saturate genuine constraints to accommodate the core
// sanitizer (core caps valid carried rects at GEOMETRY_BOUND and sanitizes
// larger values to absent today). That constraint-loss is a parked shared
// neutrality concern, not solved here. Never Windows invisible-border
// compensation: the delta is this window's own frame/client readback.
const GEOMETRY_BOUND = 16384;
function convertHintBound(value: number | null, delta: number | null): number | null {
    if (value === null) {
        return null;
    }
    if (value <= 0 || value > GEOMETRY_BOUND) {
        return value;
    }
    if (delta === null) {
        return null;
    }
    const converted = value + delta;
    if (converted <= 0 || !Number.isSafeInteger(converted)) {
        return null;
    }
    return converted;
}

// Host presentation facts snapshot (Stage 3 ingress, value seam, never a
// reader): the latest versioned snapshot the entry fetched from the native
// effect's `WaitPresentationFacts` waiter, or null when unknown (effect
// absent, stale, or malformed). Absent/null rides disabled zeros and the
// core hides instead of projecting. Offline tests inject exact values;
// production always supplies the field with the latest fetched snapshot.
// `invalidation` is the Stage 5 causal witness: the effect-owned monotonic
// native-invalidation counter in the snapshot's instance namespace. The
// broker records each capture's covered value and rendering requires
// covering the latest; never compared across instances.
export interface PresentationSnapshot {
    instance: string;
    rev: string;
    invalidation: string;
    chord: boolean;
    borderGap: number;
    borderWidth: number;
    underlayExtension: number;
    borderRadius: number;
    borderEnabled: boolean;
    underlayEnabled: boolean;
}

// Host-scaled style pixel (core MAX_PRESENTATION_STYLE_PX 0..1024, style
// numbers refuse outside it): Math.round'ed KWin-logical pixels, clamped
// to keep the report valid. Clamping an absurd configured value hides
// truth, but refusing the whole report over style would fence every scope;
// configured spinbox ranges stay far below the bound in practice.
function toStylePx(value: unknown): number {
    if (typeof value !== "number" || !Number.isFinite(value)) {
        return 0;
    }
    const r = Math.round(value);
    if (r < 0) {
        return 0;
    }
    return r > 1024 ? 1024 : r;
}

// Bounded inventory read with explicit truncation: over-cap lists return
// the first `maxLength` entries with complete=false (the caller holds the
// scope) instead of refusing the whole report. Null only when the value
// is not a list at all (unreadable inventory).
function decodeListCapped(value: unknown, maxLength: number): { items: ReadonlyArray<unknown>; complete: boolean } | null {
    const items = decodeList(value, maxLength);
    if (items !== null) {
        return { items, complete: true };
    }
    if (typeof value !== "object" || value === null) {
        return null;
    }
    if (Array.isArray(value)) {
        return value.length > maxLength
            ? { items: value.slice(0, maxLength), complete: false }
            : null;
    }
    let length: unknown = undefined;
    try {
        length = Reflect.get(value, "length");
    } catch (error) {
        void error;
        return null;
    }
    if (typeof length !== "number" || !Number.isInteger(length) || length < 0) {
        return null;
    }
    if (length <= maxLength) {
        return null;
    }
    const out: unknown[] = [];
    for (let i = 0; i < maxLength; i += 1) {
        let el: unknown = undefined;
        try {
            el = Reflect.get(value, String(i));
        } catch (error) {
            void error;
            return null;
        }
        if (el === undefined) {
            return null;
        }
        out.push(el);
    }
    return { items: out, complete: false };
}

export interface ObserveEnv {
    workspace: unknown;
    readMode: () => unknown;
    // Immutable selector capability of the bound world connection.
    nativePerOutput?: boolean;
    readGap: () => number;
    readOuterGap: () => number;
    gestureActive: () => boolean;
    knownClosed: () => ReadonlyArray<string>;
    // Frozen outstanding switch lifetimes, not a cache of visible windows.
    visibilityWindows?: ReadonlySet<string>;
    logicalBindingOf: (nativeId: string, out?: string) => { logical: string; out: string; pin: boolean; disp: boolean; managed: boolean } | null;
    // Per-output bindings can map the same native desktop to distinct
    // logical identities. Preserve each (output, native) row instead of
    // collapsing through one native->logical row.
    replicateBindingsPerOutput?: boolean;
    // Adapter-owned intentional-float membership (observation input, never
    // policy): converged from accepted Planner exception rows. Absent reads
    // as tiled.
    isFloating?: (win: string) => boolean;
    // Fixed-size admission predicate seam (default: validated KWin script
    // startup configuration). Classifies fresh fixed-size admissions for the
    // fixedAuto/fitExcluded wire flags; never policy.
    readFixedPredicate?: () => unknown;
    // Dev/test admission scope (platform-only): an allowlist of exact
    // native `resourceClass` identities (comma-joined string or array).
    // Empty preserves whole-world behavior. Foreign windows are skipped
    // like non-normal windows, never marked unreadable.
    scopeClass?: string | readonly string[];
    // Fixed-window tile override (native only): the Rust-owned intent store
    // tile set carries adapter-asserted tile wins (D3 suppress signal). A
    // tile-overridden window carries fixedSuppress=true so the core never
    // auto-floats it, and stays tiled locally. Never policy.
    isTileOverride?: (win: string) => boolean;
    // Stage-5 presentation facts seam (fact value, never policy): the
    // latest native-effect snapshot the entry fetched (always present in
    // production: a snapshot or null), or null when the effect facts are
    // unknown. Null rides disabled zeros and the core hides instead of
    // projecting. Offline tests inject exact values here.
    presentationFacts?: PresentationSnapshot | null;
    // Adapter-asserted fixed-size origin decoration (read-only): the
    // intentional-float/suppress provenance for one stable id and live ref,
    // or null when unrecorded. Never classifies fresh admissions; the core
    // owns admission from the carried flags.
    fixedOriginOf?: (win: string, ref: object) => { readonly fixedAuto: boolean; readonly fixedSuppress: boolean } | null;
    // Authoritative native gesture snapshot (effect-owned lifecycle
    // only): the latest versioned snapshot the entry fetched, or null when
    // unknown (effect absent, stale, malformed, or explicitly unavailable).
    // Script signals never mint here; the broker maps this raw lane to the
    // core ingress. Terminal snapshots freeze the native finish cursor.
    nativeGesture?: NativeGestureSnapshot | null;
}

// FULL output rectangles for the core-owned topology authority (the
// membership and selection decisions stay in core). The adapter reports
// every live screen's FULL geometry in `topology[].rect` plus separate
// per-desktop work-area `bounds`/outer gaps. No adapter-side
// target derivation exists; direction-only commands carry no endpoint.
function readScreenGeometry(ref: object): { x: number; y: number; w: number; h: number } | null {
    let geometry: unknown = undefined;
    try {
        geometry = readProp(ref, "geometry");
    } catch (error) {
        void error;
        return null;
    }
    if (typeof geometry !== "object" || geometry === null) {
        return null;
    }
    const r = geometry as Record<string, unknown>;
    const x = toInt(r["x"]);
    const y = toInt(r["y"]);
    const w = toInt(r["width"] !== undefined ? r["width"] : r["w"]);
    const h = toInt(r["height"] !== undefined ? r["height"] : r["h"]);
    if (x === null || y === null || w === null || h === null || w <= 0 || h <= 0) {
        return null;
    }
    return { x, y, w, h };
}

// LogicalOutput manufacturer/model/serialNumber (v6.8.1 src/core/output.h,
// src/utils/edid.cpp, src/backends/drm/drm_connector.cpp): native unknown
// is "" on all three arms, read as null. Overbound text passes through;
// the screen row site holds the screen for it, never truncates.
function readScreenIdentityText(ref: object, property: string): string | null {
    let raw: unknown;
    try {
        raw = readProp(ref, property);
    } catch (error) {
        void error;
        return null;
    }
    if (typeof raw !== "string" || raw === "") {
        return null;
    }
    return raw;
}

// Capture the full world: every output's current desktop plus every known
// desktop with members (hidden included). Unreadable scopes become explicit
// holds, never empty lists. Closed ids ride explicitly.
export function captureWorldObservation(env: ObserveEnv): WorldObservation | null {
    const surface = env.workspace;
    if (typeof surface !== "object" || surface === null) {
        return null;
    }
    const target = surface as object;
    let rawMode: unknown = "per-output-local";
    try {
        rawMode = env.readMode();
    } catch (error) {
        void error;
    }
    const requested: WorkspaceMode =
        rawMode === "global-unique" || rawMode === "shared" || rawMode === "per-output-local"
            ? rawMode
            : "per-output-local";
    const mode = resolveEffectiveWorkspaceMode(requested, env.nativePerOutput === true);
    const screensCapped = decodeListCapped(readProp(target, "screens"), MAX_SCREENS);
    const desktopsCapped = decodeListCapped(readProp(target, "desktops"), MAX_DESKTOPS_TOTAL);
    const winListCapped = decodeListCapped(
        (() => {
            const fn = readProp(target, "windowList");
            if (typeof fn !== "function") {
                return null;
            }
            try {
                return Reflect.apply(fn as (...a: ReadonlyArray<never>) => unknown, target, []);
            } catch (error) {
                void error;
                return null;
            }
        })(),
        MAX_WINDOWS,
    );
    if (screensCapped === null || desktopsCapped === null || winListCapped === null) {
        return null;
    }
    const screens = screensCapped.items;
    const desktops = desktopsCapped.items;
    const winList = winListCapped.items;
    // Dev/test admission scope: exact `resourceClass` allowlist (empty
    // disables). Malformed input fails the whole observation; the entry
    // only passes validated input, so this guards direct callers.
    const scope = normalizeScopeClassList(env.scopeClass ?? "");
    if (scope === null) {
        return null;
    }
    // Over-cap inventories truncate the tail and mark the report
    // incomplete (fencing implicit-close inference), but the enumerated
    // head stays fully readable: a cut tail must not blank live scopes.
    // Null only when the value is not a list at all.
    const inventoryTruncated = !screensCapped.complete || !desktopsCapped.complete || !winListCapped.complete;
    // Desktop refs by id; null entries mark unreadable inventory.
    const desktopById = new Map<string, object>();
    let desktopsReadable = true;
    for (const item of desktops) {
        if (typeof item !== "object" || item === null) {
            desktopsReadable = false;
            continue;
        }
        const id = readProp(item as object, "id");
        if (!isOpaqueId(id)) {
            desktopsReadable = false;
            continue;
        }
        desktopById.set(id as string, item as object);
    }
    interface ScreenEntry { ref: object; name: string; current: string; currentRef: object | null }
    const screenEntries: ScreenEntry[] = [];
    let topologyComplete = desktopsReadable;
    for (const item of screens) {
        if (typeof item !== "object" || item === null) {
            topologyComplete = false;
            continue;
        }
        const ref = item as object;
        const name = readProp(ref, "name");
        if (!isOpaqueId(name)) {
            topologyComplete = false;
            continue;
        }
        const read = readDesktopForOutput(target, ref);
        if (read === null) {
            topologyComplete = false;
            screenEntries.push({ ref, name: name as string, current: "", currentRef: null });
            continue;
        }
        screenEntries.push({ ref, name: name as string, current: read.id, currentRef: read.ref });
    }
    if (screenEntries.length === 0) {
        return null;
    }
    // Per-window classification from public state only.
    const liveById = new Map<string, ObservedWindow>();
    // Raw broker-classified capture (native facts plus adapter-retained
    // intent inputs, never verdicts). Populated per in-scope window with a
    // readable identity and frame; cleared wholesale when the inventory is
    // unreadable, exactly like the legacy projected set below.
    const rawFacts: RawWindowFact[] = [];
    let shownWindows: Set<string> | undefined;
    // Native lifecycle closes observed on enumerated-but-gone objects:
    // identity plus known lifecycle facts alone emit the close (geometry
    // of a gone object is meaningless and never holds the scope). Merged
    // into the explicit close lane below, deduped.
    const deletedIds: string[] = [];
    const floatIntent: string[] = [];
    const tileIntent: string[] = [];
    let windowsReadable = true;
    let activeId = "";
    // Foreground provenance for the v4 `foregroundKnown` bit: literal null
    // proves windowless (known, empty); a bound in-scope lifetime proves
    // foreground (known, nonempty). Throws, undefined/other shapes,
    // unreadable ids, scope-foreign and unbound (no live lifetime) stay
    // unknown (known false with empty focus), never a guess.
    let foregroundKnown = false;
    // Fixed-size predicate resolves once per capture (startup config plus
    // deliberate Options reload), never per window.
    const predicate = (() => {
        try {
            return readFixedSizePredicateValue(
                env.readFixedPredicate !== undefined ? env.readFixedPredicate : undefined,
            );
        } catch (error) {
            void error;
            return readFixedSizePredicateValue(undefined);
        }
    })();
    try {
        const active = readProp(target, "activeWindow");
        if (active === null) {
            // Literal null names no client: proven windowless, known empty.
            // No extra native read or input hook backs this: the read above
            // is the single foreground sample for this capture.
            foregroundKnown = true;
        } else if (typeof active === "object") {
            const raw = normalizeNativeId(readProp(active as object, "internalId"));
            if (raw !== null) {
                // A foreign focus never names an unmanaged window: under a
                // scope the global and per-domain focus read as unfocused
                // instead of pointing at foreign state. Foreign stays
                // unknown, never a guess.
                if (windowMatchesScopeClass(readProp, active as object, scope)) {
                    activeId = raw;
                    // Bound proof lands below against the live inventory: an
                    // id with no live lifetime stays unknown.
                    foregroundKnown = true;
                }
            }
        }
    } catch (error) {
        void error;
    }
    for (const item of winList) {
        if (typeof item !== "object" || item === null) {
            windowsReadable = false;
            continue;
        }
        const ref = item as object;
        // Candidate boundary includes real dialogs, utility/toolbar, and
        // splash surfaces: a non-normal window with `dialog=true`,
        // `utility=true`, `toolbar=true`, or `splash=true` rides the raw
        // lane for broker retained membership; other non-normal
        // transient/modal surfaces (menus, tooltips) stay dropped.
        // Non-normal shell/popups need not expose usable managed geometry
        // or membership and must not hold ordinary candidates.
        const normalWindowRaw = readProp(ref, "normalWindow");
        if (typeof normalWindowRaw !== "boolean") {
            windowsReadable = false;
            continue;
        }
        const normalWindow = normalWindowRaw;
        const dialogForCandidate = readReqBool(ref, "dialog");
        if (dialogForCandidate === null) {
            windowsReadable = false;
            continue;
        }
        const utilityForCandidate = readProp(ref, "utility") === true || readProp(ref, "toolbar") === true;
        const splashForCandidate = readProp(ref, "splash") === true;
        if (!normalWindow && !dialogForCandidate && !utilityForCandidate && !splashForCandidate) {
            continue;
        }
        // Scoped runs exclude foreign windows from observation entirely
        // (like non-normal windows): the core never sees them, so it never
        // manages, commands, or effects them. Native occupancy below still
        // counts them, so a shared-roster step on a desktop they share holds
        // as unproved residual occupancy.
        if (!windowMatchesScopeClass(readProp, ref, scope)) {
            continue;
        }
        const rawId = normalizeNativeId(readProp(ref, "internalId"));
        if (rawId === null) {
            windowsReadable = false;
            continue;
        }
        const rect = readRect(ref);
        const outputRaw = readProp(ref, "output");
        const outName = typeof outputRaw === "object" && outputRaw !== null
            ? readProp(outputRaw as object, "name")
            : undefined;
        const membersCapped = decodeListCapped(readProp(ref, "desktops"), MAX_WINDOW_DESKTOPS);
        // Native lifecycle first: a gone object still forces the geometry
        // and membership reads above (pure, null-yielding when gone), but
        // only identity plus known lifecycle facts are required to emit
        // its close. Unknown lifecycle booleans fall through to the holds
        // below instead of fabricating.
        const managed = readReqBool(ref, "managed");
        const deleted = readReqBool(ref, "deleted");
        if (deleted === true && managed !== null) {
            deletedIds.push(rawId);
            continue;
        }
        if (rect === null || !isOpaqueId(outName) || membersCapped === null) {
            windowsReadable = false;
            continue;
        }
        // A cut homing tail keeps the head (the home desktop reads first),
        // so truncation never mis-homes here. An over-cap homing list still
        // holds: the tail membership is unenumerated, never assumed empty.
        const members = membersCapped.items;
        if (!membersCapped.complete) {
            windowsReadable = false;
            continue;
        }
        // Raw broker-classified capture: native facts only, never verdicts.
        // Every in-scope normal candidate with readable identity/frame rides,
        // including minimized windows (retained facts, never excluded).
        // Lifecycle (`managed`/`deleted`, hoisted above) rides every row
        // for broker normalization; gone objects already closed above and
        // never reach this lane.
        {
            const rawFrame = readRawRect(ref);
            const rawClient = readRawClientRect(ref);
            const rawMin = readRawSize(readProp(ref, "minSize"));
            const rawMax = readRawSize(readProp(ref, "maxSize"));
            // Required native control/ownership booleans: missing or
            // non-boolean holds the fact set (never eligible defaults).
            const transient = readReqBool(ref, "transient");
            const dialog = readReqBool(ref, "dialog");
            const modal = readReqBool(ref, "modal");
            const wantsInput = readReqBool(ref, "wantsInput");
            const minimized = readReqBool(ref, "minimized");
            const hidden = readReqBool(ref, "hidden");
            // Owning-window identity: explicit null is a true native
            // no-owner; a missing or unreadable owner holds (never a
            // silent null that would forge independence).
            const transientRaw = readProp(ref, "transientFor");
            let transientFor: string | null = null;
            let ownerReadable = transientRaw === null;
            if (transientRaw !== null && transientRaw !== undefined) {
                if (typeof transientRaw === "object") {
                    transientFor = normalizeNativeId(readProp(transientRaw as object, "internalId"));
                    ownerReadable = transientFor !== null;
                } else {
                    ownerReadable = false;
                }
            }
            // Native overlay reads with the offline-fake lowercase aliases
            // via the preexisting seam only (absent native property, never
            // overriding a live read and never inventing values): a fully
            // absent overlay fact holds.
            const fullScreenRaw = readProp(ref, "fullScreen");
            let fullScreen: boolean | null = null;
            if (typeof fullScreenRaw === "boolean") {
                fullScreen = fullScreenRaw;
            } else if (fullScreenRaw === undefined) {
                const alias = readNativeAlias(readProp, ref, "fullscreen");
                fullScreen = typeof alias === "boolean" ? alias : null;
            }
            // Exact native MaximizeMode enum (0 restore, 1 vertical,
            // 2 horizontal, 3 full): any other numeric shape holds
            // client-side and refuses broker-side. The legacy alias only
            // covers an explicit restore (false) when native is absent.
            const modeRaw = readProp(ref, "maximizeMode");
            let maximizeMode: number | null = null;
            if (typeof modeRaw === "number" && Number.isInteger(modeRaw) && modeRaw >= 0 && modeRaw <= 3) {
                maximizeMode = modeRaw;
            } else if (modeRaw === undefined && readNativeAlias(readProp, ref, "maximized") === false) {
                maximizeMode = 0;
            }
            const allDesktopsRaw = readProp(ref, "onAllDesktops");
            let onAllDesktops: boolean | null = null;
            if (typeof allDesktopsRaw === "boolean") {
                onAllDesktops = allDesktopsRaw;
            } else if (allDesktopsRaw === undefined) {
                const alias = readNativeAlias(readProp, ref, "sticky");
                onAllDesktops = typeof alias === "boolean" ? alias : null;
            }
            // Native membership is mechanical and exact: any invalid or
            // disappearing desktop object/id, or any duplicate id, holds
            // the fact set instead of projecting a fabricated single home.
            const desktopIds: string[] = [];
            let membershipReadable = true;
            const seenDesktops = new Set<string>();
            for (const m of members) {
                if (typeof m !== "object" || m === null) {
                    membershipReadable = false;
                    break;
                }
                const id = readProp(m as object, "id");
                if (!isOpaqueId(id) || seenDesktops.has(id as string)) {
                    membershipReadable = false;
                    break;
                }
                seenDesktops.add(id as string);
                desktopIds.push(id as string);
            }
            // Gone objects already closed on identity plus lifecycle above
            // and never reach this lane; the holds below stay exact.
            if (
                rawFrame === null || managed === null || deleted === null ||
                transient === null || dialog === null || modal === null ||
                wantsInput === null || minimized === null || hidden === null ||
                !ownerReadable || fullScreen === null ||
                maximizeMode === null || onAllDesktops === null
            ) {
                windowsReadable = false;
                continue;
            }
            if (!membershipReadable) {
                windowsReadable = false;
                continue;
            }
            // v4 native-fact projection (mechanical, never verdicts). Text
            // facts ride null when absent/unreadable/overbound (bounded
            // UTF-8 <=4096 bytes, matching MAX_METADATA_TEXT_BYTES);
            // resizable/above/below ride null when unreadable so an
            // incomplete source holds narrowly instead of clearing the
            // lane. The candidate boundary above guarantees normalWindow,
            // dialog, utility/toolbar, or splash is a readable true, so
            // the kind mapping below never yields null for a pushed row.
            const boundedText = (value: unknown): string | null => {
                if (typeof value !== "string") {
                    return null;
                }
                return utf8ByteLength(value) <= 4096 ? value : null;
            };
            const roleV4 = boundedText(readProp(ref, "windowRole"));
            const appIdV4 = boundedText(readProp(ref, "desktopFileName"));
            const classV4 = boundedText(readProp(ref, "resourceClass"));
            const titleV4 = boundedText(readProp(ref, "caption"));
            const processIdV4 = mapNativePid(readProp(ref, "pid"));
            const lenientBool = (value: unknown): boolean | null =>
                (typeof value === "boolean" ? value : null);
            const resizableV4 = lenientBool(readProp(ref, "resizeable"));
            const aboveV4 = lenientBool(readProp(ref, "keepAbove"));
            const belowV4 = lenientBool(readProp(ref, "keepBelow"));
            const fullScreenableV4 = lenientBool(readProp(ref, "fullScreenable"));
            const kindFlag = (property: string): boolean => readProp(ref, property) === true;
            let windowTypeV4 = "other";
            if (normalWindow) {
                windowTypeV4 = "normal";
            } else if (dialog) {
                windowTypeV4 = "dialog";
            } else if (kindFlag("utility") || kindFlag("toolbar")) {
                windowTypeV4 = "utility";
            } else if (kindFlag("desktopWindow")) {
                windowTypeV4 = "desktop";
            } else if (kindFlag("dock")) {
                windowTypeV4 = "dock";
            } else if (kindFlag("menu") || kindFlag("dropdownMenu") || kindFlag("popupMenu")) {
                windowTypeV4 = "menu";
            } else if (kindFlag("tooltip")) {
                windowTypeV4 = "tooltip";
            } else if (kindFlag("notification") || kindFlag("criticalNotification")) {
                windowTypeV4 = "notification";
            } else if (kindFlag("splash")) {
                windowTypeV4 = "splash";
            }
            // Decorated-frame hint projection for the v4 row: same
            // client-to-decorated conversion as the legacy carrier below
            // (client sizes plus this window's own frame/client delta per
            // axis; positive in-bound client values convert, zero/sentinel
            // values ride verbatim, unknown delta nulls converted bounds).
            const minV4 = readHintSize(readProp(ref, "minSize"));
            const maxV4 = readHintSize(readProp(ref, "maxSize"));
            const clientV4 = readClientRect(ref);
            const deltaWV4 = clientV4 !== null ? rect.w - clientV4.w : null;
            const deltaHV4 = clientV4 !== null ? rect.h - clientV4.h : null;
            rawFacts.push({
                win: rawId,
                out: outName as string,
                frameGeometry: rawFrame,
                clientGeometry: rawClient,
                minSize: rawMin,
                maxSize: rawMax,
                desktops: desktopIds,
                normalWindow,
                managed,
                deleted,
                transient,
                transientFor,
                dialog,
                modal,
                wantsInput,
                fullScreen,
                maximizeMode,
                onAllDesktops,
                minimized,
                hidden,
                rectV4: rect,
                hintsV4: {
                    minW: convertHintBound(minV4 ? minV4.w : null, deltaWV4),
                    minH: convertHintBound(minV4 ? minV4.h : null, deltaHV4),
                    maxW: convertHintBound(maxV4 ? maxV4.w : null, deltaWV4),
                    maxH: convertHintBound(maxV4 ? maxV4.h : null, deltaHV4),
                },
                nativeWsV4: desktopIds.length === 1 ? (desktopIds[0] as string) : null,
                resizable: resizableV4,
                above: aboveV4,
                below: belowV4,
                fullScreenable: fullScreenableV4,
                role: roleV4,
                appId: appIdV4,
                processId: processIdV4,
                class: classV4,
                title: titleV4,
                windowType: windowTypeV4,
            });
            if (!minimized && !hidden && env.visibilityWindows?.has(rawId) === true
                && windowAtIncludesLifetime(target, readProp, rawId,
                    rawFrame.x + rawFrame.width / 2, rawFrame.y + rawFrame.height / 2)) {
                (shownWindows ??= new Set()).add(rawId);
            }
            try {
                if (env.isFloating !== undefined && env.isFloating(rawId)) {
                    floatIntent.push(rawId);
                }
            } catch (error) {
                void error;
            }
            try {
                if (env.isTileOverride !== undefined && env.isTileOverride(rawId)) {
                    tileIntent.push(rawId);
                }
            } catch (error) {
                void error;
            }
        }
        // Home workspace: first member desktop id (sticky rides homed here;
        // the core excludes sticky occupancy per-domain itself).
        let home = "";
        let stickyEmptyHomed = false;
        const memberCount = members.length;
        for (const m of members) {
            if (typeof m === "object" && m !== null && isOpaqueId(readProp(m as object, "id"))) {
                home = readProp(m as object, "id") as string;
                break;
            }
        }
        // Sticky native (onAllDesktops true) with an empty desktop list is
        // homed from the observed output current (never a fabricated id and
        // never whole-report unreadable). The homing feeds retention only, never
        // spare occupancy: sticky never occupies any backing cell.
        if (home === "") {
            let stickyEmpty = false;
            try {
                stickyEmpty = readProp(ref, "onAllDesktops") === true;
            } catch (error) {
                void error;
                stickyEmpty = false;
            }
            if (stickyEmpty && isOpaqueId(outName)) {
                const current = screenEntries.find((s) => s.name === (outName as string))?.current ?? "";
                if (current !== "" && desktopById.has(current)) {
                    home = current;
                    stickyEmptyHomed = true;
                } else {
                    continue;
                }
            } else {
                windowsReadable = false;
                continue;
            }
        }
        // Stage1 native evidence: exactly one enumerated member desktop
        // names the host-owned native workspace truthfully; multi-homed and
        // sticky-empty-homed windows read null (never a guess, never the
        // logical observedWs which the adapter cannot claim).
        const nativeWs = !stickyEmptyHomed && memberCount === 1 ? home : null;
        const min = readHintSize(readProp(ref, "minSize"));
        const max = readHintSize(readProp(ref, "maxSize"));
        // Decorated-frame hint delta: this window's own frame/client
        // readback difference (frame minus client) per axis. Null when the
        // client rect is unreadable: converted bounds fail closed then,
        // never mixing client and frame spaces.
        const client = readClientRect(ref);
        const deltaW = client !== null ? rect.w - client.w : null;
        const deltaH = client !== null ? rect.h - client.h : null;
        const adapterFloat = (() => {
            try {
                return env.isFloating !== undefined && env.isFloating(rawId);
            } catch (error) {
                void error;
                return false;
            }
        })();
        // Fixed-size admission classification: fresh
        // admissions classify from declared size hints under the validated
        // predicate; recorded origins decorate retained automatic/suppress
        // provenance read-only. Never policy: the core owns admission from
        // these flags.
        const freshFixed = isFixedSizeWindow(
            min !== null ? { w: min.w, h: min.h } : null,
            max !== null ? { w: max.w, h: max.h } : null,
            predicate,
        );
        let fixedAuto = freshFixed;
        let fixedSuppress = false;
        if (env.fixedOriginOf !== undefined) {
            try {
                const origin = env.fixedOriginOf(rawId, ref);
                if (origin !== null) {
                    fixedAuto = origin.fixedAuto === true || freshFixed;
                    fixedSuppress = origin.fixedSuppress === true;
                }
            } catch (error) {
                void error;
            }
        }
        // Adapter-asserted tile override (D3 suppress signal): the
        // Rust-owned intent tile set pins this live-tile win, suppressing
        // automatic fixed-size float admission in core. A tile-overridden
        // fixed window stays tiled locally instead of floating.
        let tileOverride = false;
        if (env.isTileOverride !== undefined) {
            try {
                tileOverride = env.isTileOverride(rawId) === true;
            } catch (error) {
                void error;
            }
        }
        if (tileOverride) {
            fixedSuppress = true;
        }
        // Native overlay reads use the KWin property names
        // (`fullScreen`, `maximizeMode`, `onAllDesktops`): the lowercase
        // aliases exist only for offline test fakes and apply when the
        // native property is absent, never overriding a live native read.
        const fullScreenRaw = readProp(ref, "fullScreen");
        const fullscreenNow = fullScreenRaw === true ||
            (fullScreenRaw === undefined && readNativeAlias(readProp, ref, "fullscreen") === true);
        const modeRaw = readProp(ref, "maximizeMode");
        const maximizedNow = (typeof modeRaw === "number" && modeRaw !== 0) ||
            (modeRaw === undefined && readNativeAlias(readProp, ref, "maximized") === true);
        const allDesktopsRaw = readProp(ref, "onAllDesktops");
        const stickyNow = allDesktopsRaw === true ||
            (allDesktopsRaw === undefined && readNativeAlias(readProp, ref, "sticky") === true);
        const floatingNow = adapterFloat || stickyNow || (fixedAuto && !tileOverride);
        const fitExcludedNow = floatingNow || stickyNow || fullscreenNow || maximizedNow;
        // Immediate-eligibility alias (not native minimization): a native
        // hidden window is ineligible for geometry/focus/stacking exactly
        // like a minimized one, so the existing minimized guards cover it.
        // Raw facts keep minimized and hidden distinct; only this local
        // carrier aliases.
        const minimizedNative = readProp(ref, "minimized") === true;
        const hiddenNative = readProp(ref, "hidden") === true;
        liveById.set(rawId, {
            win: rawId, ref, out: outName as string, ws: home, rect,
            floating: floatingNow,
            fitExcluded: fitExcludedNow,
            fullscreen: fullscreenNow,
            maximized: maximizedNow,
            sticky: stickyNow,
            fixedAuto, fixedSuppress,
            hints: {
                minW: convertHintBound(min ? min.w : null, deltaW),
                minH: convertHintBound(min ? min.h : null, deltaH),
                maxW: convertHintBound(max ? max.w : null, deltaW),
                maxH: convertHintBound(max ? max.h : null, deltaH),
            },
            minimized: minimizedNative || hiddenNative,
            nativeWs,
        });
    }
    // Truncated global inventories hold where the cut tail is unprovable:
    // an over-cap window/desktop/screen list omits unknown members, so the
    // affected scopes cannot enumerate completely. The head stays reported;
    // the scopes hold explicitly instead of converging partial membership.
    if (!winListCapped.complete) {
        windowsReadable = false;
    }
    if (!desktopsCapped.complete) {
        desktopsReadable = false;
        topologyComplete = false;
    }
    if (!screensCapped.complete) {
        topologyComplete = false;
    }
    // Domains: every (output, desktop) pair that is visible or has homed
    // members, plus every visible desktop even when empty (trailing spare
    // visibility). Group homed windows by output+workspace.
    const byDomain = new Map<string, ObservedWindow[]>();
    for (const w of liveById.values()) {
        const key = `${w.out}\u0000${w.ws}`;
        const arr = byDomain.get(key) ?? [];
        arr.push(w);
        byDomain.set(key, arr);
    }
    const screenRects: Array<{ x: number; y: number; w: number; h: number } | null> =
        screenEntries.map((s) => readScreenGeometry(s.ref));
    // No adapter-owned adjacency is computed: the core owns
    // output topology from the FULL `topology[].rect` rectangles below.
    const gap = env.readGap();
    const outer = env.readOuterGap();
    const gesture = (() => {
        try {
            return env.gestureActive();
        } catch (error) {
            void error;
            return false;
        }
    })();
    const domains: ObservedDomain[] = [];
    const seenDomains = new Set<string>();
    const pushDomain = (out: string, outRef: object, ws: string): void => {
        const key = `${out}\u0000${ws}`;
        if (seenDomains.has(key)) {
            return;
        }
        seenDomains.add(key);
        const desktopRef = desktopById.get(ws) ?? null;
        const members = byDomain.get(key) ?? [];
        const readable = desktopRef !== null && windowsReadable;
        const hold = desktopRef === null ? "incomplete-inventory" : windowsReadable ? "" : "unreadable";
        const bounds = desktopRef !== null ? readClientArea(target, outRef, desktopRef) : null;
        const screenCurrent = screenEntries.find((s) => s.name === out)?.current ?? "";
        domains.push({
            id: out, ws,
            bounds: bounds ?? { x: 0, y: 0, w: 800, h: 600 },
            gap, outer,
            focused: ws === screenCurrent ? activeId : "",
            readable: readable && bounds !== null,
            hold: bounds === null ? "unreadable" : hold,
            windows: readable ? members.filter((m) => !m.minimized) : [],
            closed: [],
            complete: readable && bounds !== null,
        });
    };
    for (const screen of screenEntries) {
        if (screen.current !== "") {
            pushDomain(screen.name, screen.ref, screen.current);
        }
    }
    // Hidden domains: homed pairs on non-current desktops.
    const visibleKeys = new Set(domains.map((d) => `${d.id}\u0000${d.ws}`));
    for (const [key, members] of byDomain) {
        const split = key.split("\u0000");
        const out = split[0] as string;
        const ws = split[1] as string;
        if (visibleKeys.has(key)) {
            continue;
        }
        const outRef = screenEntries.find((s) => s.name === out)?.ref ?? null;
        if (outRef === null) {
            continue;
        }
        void members;
        pushDomain(out, outRef, ws);
    }
    // Domain cap (core MAX_WORLD_DOMAINS): visible domains are pushed
    // first, so truncation drops hidden domains and the incomplete flag
    // fences implicit-close inference for the cut tail.
    let domainsTruncated = false;
    if (domains.length > MAX_DOMAINS) {
        domains.length = MAX_DOMAINS;
        domainsTruncated = true;
    }
    // Explicit minimized lifetimes, separate from active tiled domain
    // membership (D23): absent from `domains[].windows`, carried in
    // `minimized` so the core never tiles them and never infers a close.
    const minimized: WorldObservation["minimized"] = [];
    for (const w of liveById.values()) {
        if (w.minimized) {
            minimized.push(w);
        }
    }
    // Explicit closes ride top-level (v2 `closed`) and stay mirrored on
    // the first domain carrier (offline doubles read either shape).
    const closedTop: string[] = [...env.knownClosed()].filter((id) => isOpaqueId(id) && !liveById.has(id));
    // Native lifecycle closes observed on enumerated-but-gone objects join
    // the explicit lane here, so both the mirror below and the top-level
    // v2 `closed` carry them exactly once.
    const closedSeen = new Set(closedTop);
    for (const id of deletedIds) {
        if (!closedSeen.has(id)) {
            closedSeen.add(id);
            closedTop.push(id);
        }
    }
    if (closedTop.length > 0 && domains.length > 0) {
        (domains[0] as ObservedDomain).closed = closedTop.slice(0, MAX_CLOSED);
    }
    // Bindings from the adapter-owned mapping snapshot (logical<->native).
    // Replicated mode emits one row per (output, native) so the shared
    // native grid keeps a distinct logical identity per output cell;
    // only mapped cells emit (unmapped cells mint core-side). The
    // disjoint mode keeps one row per native as before.
    const bindings: WorldObservation["bindings"] = [];
    if (env.replicateBindingsPerOutput ?? isSeparateWorkspaceMode(mode)) {
        // Desktop-major order (all outputs per native) keeps the wire
        // byte-stable with the disjoint single-row order: one row per
        // native becomes one row per (output, native) in place.
        for (const id of desktopById.keys()) {
            for (const screen of screenEntries) {
                const bound = env.logicalBindingOf(id, screen.name);
                if (bound !== null) {
                    bindings.push({ logical: bound.logical, native: id, out: screen.name, pin: bound.pin, disp: bound.disp, managed: bound.managed });
                }
            }
        }
    } else {
        for (const id of desktopById.keys()) {
            const bound = env.logicalBindingOf(id);
            if (bound !== null) {
                bindings.push({ logical: bound.logical, native: id, out: bound.out, pin: bound.pin, disp: bound.disp, managed: bound.managed });
            }
        }
    }
    // Per-output native order (core MAX_NATIVE_PER_OUTPUT): truncation
    // marks the topology incomplete so lifecycle holds instead of
    // planning from a cut ring.
    const nativeOrder = [...desktopById.keys()];
    const orderTruncated = nativeOrder.length > MAX_NATIVE_PER_OUTPUT;
    const topologyCompleteAll = topologyComplete && !orderTruncated;
    // Live native output geometry plus the active-screen primary, per
    // output: independent native facts for the core-owned topology
    // authority and hotplug nearest-survivor placement (never window
    // frames). The primary mirrors the active-screen key.
    const activeName: string | null = (() => {
        try {
            const screen = readProp(target, "activeScreen");
            if (typeof screen === "object" && screen !== null) {
                const name = readProp(screen as object, "name");
                return typeof name === "string" ? name : null;
            }
        } catch (error) {
            void error;
        }
        return null;
    })();
    const liveScreens = screenEntries.filter((s) => s.current !== "");
    const topology = liveScreens.map((s) => ({
        out: s.name,
        order: orderTruncated ? nativeOrder.slice(0, MAX_NATIVE_PER_OUTPUT) : nativeOrder,
        current: s.current,
        complete: topologyCompleteAll,
        rect: screenRects[screenEntries.indexOf(s)] ?? null,
        primary: activeName !== null && activeName === s.name,
    }));
    const complete = topologyCompleteAll && windowsReadable && desktopsReadable && !domainsTruncated && !inventoryTruncated;
    const predicateWire = predicate === FIXED_SIZE_PREDICATE_EITHER ? FIXED_SIZE_PREDICATE_EITHER : FIXED_SIZE_PREDICATE_DEFAULT;
    // Projected v4 facts. hostOwned requires a readable native inventory
    // with a known current per screen; without it every nativeWs reads null
    // and native rides empty (core refuses nativeWs without hostOwned).
    const hostOwned = desktopsReadable && screenEntries.every((s) => s.current !== "");
    // Explicit closes: the event-gated tracker (absence after a
    // removal) plus native lifecycle closes observed on enumerated-but-
    // gone objects, deduped above. Either lane alone retires the roster
    // member; a duplicated id rides once, never a duplicate refusal.
    const closed: string[] = closedTop.slice(0, MAX_CLOSED);
    const nativeOrderFull = hostOwned
        ? (orderTruncated ? nativeOrder.slice(0, MAX_NATIVE_PER_OUTPUT) : nativeOrder)
        : [];
    // Native occupancy (v4 wire `native[].occupancy`): a dedicated pass over
    // the raw capped window list, BEFORE any managed/unmanaged filtering, so
    // counts cover every enumerated native non-sticky window (including
    // unmanaged, deleted, minimized, non-normal, and scope-foreign
    // windows). Sticky windows (onAllDesktops true, whose desktop list is
    // empty on KWin) occupy no desktop; other windows count toward each
    // listed member desktop that is in the ordered set. Any unreadable membership
    // (non-object item, non-list or truncated desktops, present-but-
    // non-boolean onAllDesktops, non-opaque or duplicate member id) marks the
    // whole occupancy unknown: every ordered id then rides count null, never
    // zero. A truncated window inventory is likewise unprovable (null).
    const nativeOrderSet = new Set<string>(nativeOrderFull);
    const occupancyCounts = new Map<string, number>();
    let occupancyUnknown = !winListCapped.complete;
    if (!occupancyUnknown) {
        for (const item of winList) {
            if (typeof item !== "object" || item === null) {
                occupancyUnknown = true;
                break;
            }
            const ref = item as object;
            const membersCapped = decodeListCapped(readProp(ref, "desktops"), MAX_WINDOW_DESKTOPS);
            const allDesktopsRaw = readProp(ref, "onAllDesktops");
            let sticky: boolean | null = null;
            if (typeof allDesktopsRaw === "boolean") {
                sticky = allDesktopsRaw;
            } else if (allDesktopsRaw === undefined) {
                const alias = readNativeAlias(readProp, ref, "sticky");
                sticky = typeof alias === "boolean" ? alias : null;
            }
            if (membersCapped === null || !membersCapped.complete || sticky === null) {
                occupancyUnknown = true;
                break;
            }
            const seen = new Set<string>();
            const ids: string[] = [];
            let membershipBad = false;
            for (const m of membersCapped.items) {
                if (typeof m !== "object" || m === null) {
                    membershipBad = true;
                    break;
                }
                const id = readProp(m as object, "id");
                if (!isOpaqueId(id) || seen.has(id as string)) {
                    membershipBad = true;
                    break;
                }
                seen.add(id as string);
                ids.push(id as string);
            }
            if (membershipBad) {
                occupancyUnknown = true;
                break;
            }
            // On-all-desktops windows (panels, docks, user sticky) never
            // occupy any desktop: deleting a globally-empty desktop moves
            // none. Other windows count toward each listed member desktop
            // that is in the ordered set.
            if (!sticky) {
                for (const id of ids) {
                    if (nativeOrderSet.has(id)) {
                        occupancyCounts.set(id, (occupancyCounts.get(id) ?? 0) + 1);
                    }
                }
            }
        }
    }
    const screenFacts: ObservedScreenFact[] = screenEntries.map((s, index) => {
        const full = screenRects[index] ?? null;
        let work: { x: number; y: number; w: number; h: number } | null = null;
        if (s.current !== "") {
            const desktopRef = desktopById.get(s.current) ?? null;
            if (desktopRef !== null) {
                work = readClientArea(target, s.ref, desktopRef);
            }
        }
        // The core refuses partial screen rectangles outright: an
        // unreadable work area makes the whole screen explicitly
        // unreadable (never a fabricated work area, never a partial pair).
        // Overbound identity (contract <=256 UTF-8 bytes) holds the same
        // way: complete=false with null arms, never a silent null on a
        // complete screen.
        const manufacturer = readScreenIdentityText(s.ref, "manufacturer");
        const model = readScreenIdentityText(s.ref, "model");
        const serial = readScreenIdentityText(s.ref, "serialNumber");
        const identityOverbound = [manufacturer, model, serial].some(
            (v) => v !== null && utf8ByteLength(v) > 256,
        );
        const readable = full !== null && work !== null && !identityOverbound;
        return {
            out: s.name, full: readable ? full : null, work: readable ? work : null, gap, outer,
            complete: readable,
            primary: activeName !== null && activeName === s.name,
            manufacturer: identityOverbound ? null : manufacturer,
            model: identityOverbound ? null : model,
            serial: identityOverbound ? null : serial,
        };
    });
    const windowFacts: RawWindowFact[] = rawFacts;
    const floatIntentDeduped: string[] = [...new Set(floatIntent)];
    const tileIntentDeduped: string[] = [...new Set(tileIntent)];
    // An unreadable inventory read holds the whole fact set (never a
    // partial publication): the report stays non-null with complete=false
    // so the core holds instead of inferring from a cut tail.
    if (!windowsReadable) {
        windowFacts.length = 0;
        floatIntentDeduped.length = 0;
        tileIntentDeduped.length = 0;
    }
    // Logical view receipts: host-owned adapters omit them (the core
    // derives every view receipt from the native current map in `native[]`
    // through its own per-output bindings; the adapter never projects
    // logical desires). Only tiler-owned domains keep the logical route.
    // The adapter's converged binding table below is core-reply convergence
    // for actuation targeting, never a view receipt source.
    const views: ObservedViewFact[] = hostOwned
        ? screenEntries.map((s) => ({ out: s.name, view: "" }))
        : screenEntries.map((s) => {
        let view = "";
        if (s.current !== "") {
            try {
                const bound = env.logicalBindingOf(s.current, s.name);
                if (bound !== null && bound.logical !== "") {
                    view = bound.logical;
                }
            } catch (error) {
                void error;
            }
        }
        return { out: s.name, view };
    });
    const native: ObservedNativeFact[] = hostOwned
        ? screenEntries.map((s) => ({
            out: s.name,
            order: [...nativeOrderFull],
            current: s.current,
            occupancy: nativeOrderFull.map((id) => ({
                native: id,
                count: occupancyUnknown ? null : (occupancyCounts.get(id) ?? 0),
            })),
        }))
        : [];
    const equalCount = native.every((n) => n.order.length === (native[0]?.order.length ?? 0));
    // Fresh cursor sample on every capture; world-entry subscribes to
    // cursorPosChanged only while focusFollowsCursor is enabled (no polling;
    // when disabled, motion rides the next relevant capture).
    // Host pins v6.8.1: cursorPos Q_PROPERTY + cursorPosChanged() signal
    // (src/scripting/workspace_wrapper.h:153,280; src/scripting/workspace_wrapper.cpp:61),
    // QList windowAt (h:483-495; cpp:369-395 at v6.7.4).
    const cursor = (() => {
        try {
            const pos = readProp(target, "cursorPos");
            if (typeof pos === "object" && pos !== null) {
                const cx = toInt((pos as Record<string, unknown>)["x"]);
                const cy = toInt((pos as Record<string, unknown>)["y"]);
                if (cx !== null && cy !== null && isCarriedPoint(cx, cy)) {
                    return { x: cx, y: cy };
                }
            }
        } catch (error) {
            void error;
        }
        return null;
    })();
    // Advisory windowAt head at the cursor position: the host returns a QList
    // (single {x, y} takes the default count of 1, topmost first), decoded as
    // a list; the head identity reads, anything else nulls. Advisory only,
    // never a target.
    const cursorWindow = (() => {
        if (cursor === null) {
            return null;
        }
        try {
            const fn = readProp(target, "windowAt");
            if (typeof fn !== "function") {
                return null;
            }
            const found = Reflect.apply(
                fn as (...a: ReadonlyArray<unknown>) => unknown,
                target,
                [{ x: cursor.x, y: cursor.y }],
            );
            const items = decodeList(found, 1);
            const head = items !== null && items.length > 0 ? items[0] : null;
            if (typeof head !== "object" || head === null) {
                return null;
            }
            const rawId = readProp(head as object, "internalId");
            if (rawId === null || rawId === undefined) {
                return null;
            }
            return normalizeNativeId(rawId);
        } catch (error) {
            void error;
            return null;
        }
    })();
    const visibleCurrents = new Set(screenEntries.map((s) => s.current).filter((c) => c !== ""));
    const foregroundSample = foregroundKnown ? activeId : null;
    const fgRecord = activeId !== "" ? liveById.get(activeId) ?? null : null;
    if (activeId !== "" && fgRecord === null) {
        // Named but unbound: no live lifetime proves the foreground, so the
        // sample stays unknown with empty focus, never a guessed id.
        activeId = "";
        foregroundKnown = false;
    }
    // Focused native Move subject (underlay move arm): the exact KWin
    // `Window.move` (isInteractiveMove) level on the proven foreground
    // lifetime, "" when the foreground is not in an interactive move.
    // Resize-only (`resize` without `move`) never arms this lane. Offline
    // lowercase aliases never apply: only the native property reads.
    let moveWindow = "";
    if (fgRecord !== null) {
        try {
            if (readProp(fgRecord.ref, "move") === true) {
                moveWindow = fgRecord.win;
            }
        } catch (error) {
            void error;
        }
    }
    // Native top-to-bottom stacking snapshot for the pager order (Stage 5):
    // pinned v6.7.4 `Workspace.stackingOrder` lists bottommost first
    // (workspace_wrapper.h:137-142); floor proven at sibling v6.6.0
    // (src/scripting/workspace_wrapper.h:66: QList<Window *>, "later ones
    // cover earlier ones", identical at v6.6.4), so the reversed snapshot is
    // topmost first. windowList order is NOT stacking and never substitutes here:
    // unreadable stacking rides empty (the core renders no pager members
    // rather than a fabricated order). Unknown ids (windows that left
    // between the two enumerations) drop; duplicates keep first occurrence.
    // Bounded like the core MAX_PRESENTATION_ORDER (1024): over-cap tails
    // truncate bottom-first.
    const MAX_PAGER_ORDER = 1024;
    const stackingOrder: string[] = (() => {
        try {
            const raw = readProp(target, "stackingOrder");
            const decoded = decodeListCapped(raw, MAX_WINDOWS);
            if (decoded === null || decoded.items.length === 0) {
                return [];
            }
            const order: string[] = [];
            const seen = new Set<string>();
            for (const item of decoded.items) {
                if (typeof item !== "object" || item === null) {
                    continue;
                }
                const id = normalizeNativeId(readProp(item as object, "internalId"));
                if (id === null || !liveById.has(id) || seen.has(id)) {
                    continue;
                }
                seen.add(id);
                order.push(id);
            }
            return order.length > 0 ? order.reverse() : [];
        } catch (error) {
            void error;
            return [];
        }
    })();
    const pagerOrder = stackingOrder.slice(0, MAX_PAGER_ORDER);
    // Style and chord ingress: the latest native-effect snapshot the entry
    // fetched (always supplied: a snapshot or null), or null when the
    // effect facts are unknown. A null snapshot rides disabled zeros and
    // the core hides instead of projecting: unknown style/chord never
    // renders guessed defaults. Doubles round adapter-side to KWin-logical
    // pixels; the extension sentinel (< 0) resolves to the border width
    // first; every lane clamps to the core 0..1024 style bound so style can
    // never refuse the report. The snapshot's instance/rev is the entry's
    // staleness fence, not observed here.
    const snapshot: PresentationSnapshot | null = env.presentationFacts ?? null;
    const resolvedExtension = snapshot !== null && snapshot.underlayExtension < 0
        ? snapshot.borderWidth
        : (snapshot?.underlayExtension ?? 0);
    // Bounded pager source rows (adapter cap 4096: the core validates
    // frames at its 10000 window-inventory bound, so the tighter adapter
    // cap always validates while keeping oversized inventories out of the
    // pager lane; over-cap tails drop bottom-first with the order above).
    const MAX_PAGER_FRAMES = 4096;
    const presentation: ObservedPresentation = {
        foreground: fgRecord !== null ? fgRecord.win : "",
        minimized: fgRecord?.minimized ?? false,
        maximized: fgRecord?.maximized ?? false,
        fullscreen: fgRecord?.fullscreen ?? false,
        // KWin exposes no cloaked (DWM-style redirection-hidden) state to
        // scripts: always false. Minimized/hidden windows ride their own
        // flags; never aliased here.
        cloaked: false,
        hiddenWorkspace: fgRecord !== null && !visibleCurrents.has(fgRecord.ws),
        // No shell-surface concept in the managed normal-window set (shell
        // surfaces are never normalWindow members): always false, never a
        // guess from captions or classes.
        shell: false,
        // A minimized foreground has no visible frame: null instead of a
        // stale last geometry. The core hides on the minimized flag either
        // way; the null keeps frame facts truthful.
        frame: fgRecord !== null && !fgRecord.minimized ? fgRecord.rect : null,
        // Effect liveness gates both overlays (one effect hosts both): a
        // null snapshot means the effect facts are unknown, so both flags
        // read false and the core hides instead of projecting. Native
        // enable intent rides the v4 settings lane, not this legacy
        // observation field.
        borderEnabled: snapshot !== null,
        underlayEnabled: snapshot !== null,
        borderGap: snapshot !== null ? toStylePx(snapshot.borderGap) : 0,
        borderWidth: snapshot !== null ? toStylePx(snapshot.borderWidth) : 0,
        underlayExtension: snapshot !== null ? toStylePx(resolvedExtension) : 0,
        // Native chord level from the effect snapshot (the script has no
        // modifier/key-state source of its own): false when unknown. The
        // underlay move arm still fires from the synchronous moveWindow
        // read below.
        chordHeld: snapshot?.chord === true,
        moveWindow,
        // Paused stays false: no focused-fullscreen-game identification
        // baseline exists on KWin (game identity is unavailable to scripts
        // and to the effect), so any-fullscreen-pauses would be new product
        // behavior, not established host hide safety. The effect and the
        // core still hide on their own fullscreen gates; this lane parks
        // until a game baseline is discriminated and approved.
        paused: false,
        pagerOrder,
        // Bounded source rows: live is the fresh frame (null for minimized,
        // which has no visible frame). Float and tile slots stay null: the
        // adapter keeps no retained frame store, and the live frame is not
        // a retained source. The core resolves live, then float, then tile,
        // and never reads WindowFact.rect for pager content.
        pagerFrames: [...liveById.values()].slice(0, MAX_PAGER_FRAMES).map((w) => ({
            win: w.win,
            live: w.minimized ? null : w.rect,
            float: null,
            tile: null,
        })),
    };
    return {
        mode, topology, bindings, domains, minimized, predicate: predicateWire, complete, gesture,
        nativeGesture: env.nativeGesture ?? null,
        // The causal witness rides from the latest fetched effect facts
        // (null when the facts are unknown: no drawable coverage then).
        nativeInvalidWitness: env.presentationFacts !== null && env.presentationFacts !== undefined
            ? { instance: env.presentationFacts.instance, counter: env.presentationFacts.invalidation }
            : null,
        focusedGlobal: activeId,
        foregroundKnown,
        foregroundSample,
        screens: screenFacts, windowFacts, views, closed, hostOwned, equalCount, native,
        ...(shownWindows === undefined ? {} : { shownWindows }),
        floatIntent: floatIntentDeduped, tileIntent: tileIntentDeduped,
        cursor, cursorWindow, actionForeground: activeName, actionCached: null,
        actionOutputs: screenEntries.map((s) => s.name),
        focusFollowsCursor: false, cursorWarp: false,
        switchTarget: "focused-output", freshPlacement: "focused-output-last-focused",
        presentation,
    };
}
