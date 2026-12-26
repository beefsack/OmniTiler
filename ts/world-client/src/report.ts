// World v4 report producer (strict v4, single wire route), host-neutral.
//
// The inner report carries NO broker-owned namespace (adapter, gen, obs,
// reqSeq, req, cmdSeq, command, monotonicMs): the broker stamps those and
// carrying any of them refuses as unknown-field. Optional lanes the
// producer does not populate (frame/member/view/clear/creation attempts,
// host raw lanes) are omitted, never nulled: omission backfills the
// observation-only default. The normative `cursorHit` observed fact rides
// either as an explicit validated input (host without raw lanes) or,
// when raw lanes ride, derived in the encoder from the raw
// `cursorWindow` against this report's emitted windows; raw capture-only lanes
// (`nativeGesture`, `cursorWindow`, `nativeInvalidWitness`) ride ONLY when
// the host supplies `rawLanes` (the KWin broker lane) - hosts without such
// a lane (GNOME) omit those keys entirely, never emit them null.
//
// Canonical bytes mirror tiler-core world_sizing/world_report plus
// tiler-protocol world_protocol exactly: table key order, compact JSON
// without insignificant whitespace, `"`/`\` escapes, every C0 control as
// lowercase `\u00xx`, all other characters passed through. The producer
// NEVER relies on JSON.stringify for string escaping. Every producer
// number is an integer spelled decimally except screen `scale`, which
// rides the host's explicit finite positive f64. Any value that cannot be
// spelled canonically fails closed: the builder returns null.

import {
    isCanonicalU64, isCarriedPoint, isCarriedRect, isOpaqueId, utf8ByteLength,
} from "./seq";
import { MAX_FOCUS_CHANGES, type FocusChanges } from "./focus-changes";
import {
    encodeV4Bool, encodeV4EmptyOrId, encodeV4Int, encodeV4NullableBool, encodeV4NullableId,
    encodeV4Rect, encodeV4RectTuple, encodeV4String, encodeV4Hints,
} from "./encode";
import {
    encodeV4CreationAttempt, encodeV4FocusFeedback, encodeV4FrameAttempt, encodeV4MemberAttempt,
    encodeV4StateAttempt, encodeV4ViewAttempt,
} from "./encode-attempts";
import { encodeV4RosterFeedback } from "./roster";
import type {
    WorldCreationAttempt, WorldFocusFeedback, WorldFrameAttempt, WorldMemberAttempt, WorldRosterFeedback,
    WorldStateAttempt, WorldViewAttempt,
} from "./types";

export interface WorldScreenFact {
    readonly out: string;
    readonly full: { readonly x: number; readonly y: number; readonly w: number; readonly h: number } | null;
    readonly work: { readonly x: number; readonly y: number; readonly w: number; readonly h: number } | null;
    readonly complete: boolean;
    // Adapter units per logical pixel. Null asks the decoder to hold
    // this screen because its scale is unreadable.
    readonly scale: number | null;
    readonly manufacturer: string | null;
    readonly model: string | null;
    readonly serial: string | null;
    // Explicit native connection name, or null when unproven. Output
    // names or ordinals are never substituted.
    readonly connector: string | null;
}

export interface WorldWindowFact {
    readonly win: string;
    readonly out: string;
    readonly rectV4: { readonly x: number; readonly y: number; readonly w: number; readonly h: number };
    readonly hintsV4: { readonly minW: number | null; readonly minH: number | null; readonly maxW: number | null; readonly maxH: number | null };
    readonly nativeWsV4: string | null;
    readonly resizable: boolean | null;
    readonly above: boolean | null;
    readonly below: boolean | null;
    readonly fullScreenable: boolean | null;
    readonly minimized: boolean;
    readonly hidden: boolean;
    readonly fullScreen: boolean;
    readonly maximizeMode: number;
    readonly onAllDesktops: boolean | null;
    readonly managed: boolean;
    readonly wantsInput: boolean;
    readonly transient: boolean;
    readonly modal: boolean;
    readonly transientFor: string | null;
    readonly role: string | null;
    readonly appId: string | null;
    readonly processId: string | null;
    readonly class: string | null;
    readonly title: string | null;
    readonly windowType: string;
    // Native workspace index seed for first-admission homing (GNOME
    // switching displays only). Absent or null rides null; every
    // current producer sends null.
    readonly homeSeed?: number | null;
    // Tiler-owned suppression facts (hostOwned:false hosts only).
    // Absent rides false/false, so every existing producer's bytes
    // are unchanged; a host that hides windows itself sets both
    // from its own ledger/probe.
    readonly suppressionAvailable?: boolean;
    readonly suppressionOwned?: boolean;
}

export interface WorldNativeFact {
    readonly out: string;
    readonly order: readonly string[];
    readonly current: string;
    readonly occupancy: ReadonlyArray<{ readonly native: string; readonly count: number | null }>;
}

export interface WorldReportPresentationFact {
    readonly foreground: string;
    readonly moveWindow: string;
    readonly hiddenWorkspace: boolean;
    readonly chordHeld: boolean;
    readonly pagerOrder: readonly string[];
    readonly pagerFrames: ReadonlyArray<{
        readonly win: string;
        readonly live: { readonly x: number; readonly y: number; readonly w: number; readonly h: number } | null;
    }>;
}

export interface WorldFrameWitnessFact {
    readonly win: string;
    readonly obs: string;
    readonly frame: readonly [number, number, number, number];
    readonly foreground: string;
}

// Normalized gesture ingress (tiler-core GestureIngress wire shape):
// the host folds its native gesture lifecycle into this exact row or
// omits the lane. `id` is the stable nonzero adapter gesture sequence.
export interface WorldGestureIngress {
    readonly win: string;
    readonly kind: "move" | "resize";
    readonly phase: "started" | "updated" | "released" | "cancelled";
    readonly id: string;
    readonly cursor: readonly [number, number] | null;
    readonly startCursor: readonly [number, number] | null;
    readonly esc: boolean;
    readonly modal: boolean;
    readonly start: readonly [number, number, number, number];
}

// Capture-only raw lanes for a broker that validates and strips them
// before the strict decode (the KWin native-gesture route). Absent
// `rawLanes` omits all three keys; hosts with no such broker lane never
// supply it and never emit the keys.
export interface WorldRawReportLanes {
    // Pre-encoded canonical raw native-gesture JSON (or "null").
    readonly nativeGestureJson: string;
    readonly cursorWindow: string | null;
    readonly nativeInvalidWitness: { readonly instance: string; readonly counter: string } | null;
}

const V4_WINDOW_TYPES = new Set([
    "normal", "dialog", "sheet", "utility", "desktop", "dock",
    "menu", "tooltip", "notification", "splash", "other",
]);

function encodeV4WindowRow(w: WorldWindowFact, hostOwned: boolean, shown: boolean): string | null {
    if (!isOpaqueId(w.win) || !isOpaqueId(w.out)) {
        return null;
    }
    const rect = encodeV4Rect(w.rectV4);
    const hints = encodeV4Hints(w.hintsV4);
    if (rect === null || hints === null) {
        return null;
    }
    const owner = w.transientFor;
    if (owner !== null && !isOpaqueId(owner)) {
        return null;
    }
    if (!V4_WINDOW_TYPES.has(w.windowType)) {
        return null;
    }
    const homeSeed = w.homeSeed ?? null;
    if (homeSeed !== null
        && (!Number.isInteger(homeSeed) || homeSeed < 0 || homeSeed > 4294967295)) {
        return null;
    }
    for (const text of [w.role, w.appId, w.processId, w.class, w.title]) {
        if (text !== null && typeof text !== "string") {
            return null;
        }
    }
    // The minimized/hidden flags prove false; the private show-desktop
    // flag is not script-readable. True needs the same-capture positive
    // shown witness (the host-supplied shown cohort); neither a missing
    // hit nor being on the selected desktop alone proves visibility.
    if ((w.suppressionAvailable !== undefined && typeof w.suppressionAvailable !== "boolean")
        || (w.suppressionOwned !== undefined && typeof w.suppressionOwned !== "boolean")) {
        return null;
    }
    const suppressionOwned = w.suppressionOwned === true;
    const visible: boolean | null = (w.minimized || w.hidden || suppressionOwned) ? false : (shown ? true : null);
    const esc = encodeV4String;
    const maximized = w.maximizeMode !== 0;
    let row = `{"win":${esc(w.win)},"out":${esc(w.out)},"rect":${rect},` +
        `"fullscreen":${encodeV4Bool(w.fullScreen)},"maximized":${encodeV4Bool(maximized)},` +
        `"sticky":${encodeV4NullableBool(w.onAllDesktops)},"minimized":${encodeV4Bool(w.minimized)},` +
        `"hints":${hints},`;
    if (hostOwned && w.nativeWsV4 !== null) {
        if (!isOpaqueId(w.nativeWsV4)) {
            return null;
        }
        row += `"nativeWs":${esc(w.nativeWsV4)},`;
    }
    row += `"hostHidden":${encodeV4Bool(w.hidden)},` +
        `"privileged":null,"managed":${encodeV4Bool(w.managed)},` +
        `"acceptsInput":${encodeV4Bool(w.wantsInput)},` +
        `"activationInhibited":null,"toolWindow":null,"owned":null,` +
        `"transient":${encodeV4Bool(w.transient)},"modal":${encodeV4Bool(w.modal)},` +
        `"resizable":${encodeV4NullableBool(w.resizable)},` +
        `"above":${encodeV4NullableBool(w.above)},"below":${encodeV4NullableBool(w.below)},` +
        `"owner":${owner === null ? "null" : esc(owner)},"parent":null,` +
        `"role":${w.role === null ? "null" : esc(w.role)},` +
        `"appId":${w.appId === null ? "null" : esc(w.appId)},` +
        `"executable":null,` +
        `"processId":${w.processId === null ? "null" : esc(w.processId)},` +
        `"class":${w.class === null ? "null" : esc(w.class)},` +
        `"title":${w.title === null ? "null" : esc(w.title)},` +
        `"type":${esc(w.windowType)},` +
        `"activationPolicy":null,"layer":null,"shellSurface":null,` +
        `"fullscreenOwner":null,"fullscreenExitable":${encodeV4NullableBool(w.fullScreenable)},` +
        `"suppressionAvailable":${encodeV4Bool(w.suppressionAvailable === true)},` +
        `"visibility":{"visible":${encodeV4NullableBool(visible)},"suppressionOwned":${encodeV4Bool(suppressionOwned)}},` +
        `"detachedSurface":null,"homeSeed":${homeSeed === null ? "null" : String(homeSeed)}}`;
    return row;
}


// Shortest round-trip scale spelling with plain (never scientific)
// expansion, mirroring the Rust canonical f64 writer: ordinary spellings
// take the fast path unchanged; exponent spellings expand by shifting
// the decimal point, then trim fractional trailing zeros.
function encodeV4Scale(value: number): string {
    const spelling = String(value);
    const eAt = spelling.indexOf("e");
    if (eAt === -1) {
        return spelling;
    }
    const mantissa = spelling.slice(0, eAt);
    const exp = Number.parseInt(spelling.slice(eAt + 1), 10);
    const negative = mantissa.startsWith("-");
    const unsigned = negative ? mantissa.slice(1) : mantissa;
    const dotAt = unsigned.indexOf(".");
    const dot = dotAt === -1 ? unsigned.length : dotAt;
    const digits = dotAt === -1 ? unsigned : unsigned.slice(0, dotAt) + unsigned.slice(dotAt + 1);
    const point = dot + exp;
    let expanded: string;
    if (point <= 0) {
        expanded = `0.${"0".repeat(-point)}${digits}`;
    } else if (point >= digits.length) {
        expanded = `${digits}${"0".repeat(point - digits.length)}`;
    } else {
        expanded = `${digits.slice(0, point)}.${digits.slice(point)}`;
    }
    if (expanded.includes(".")) {
        expanded = expanded.replace(/0+$/, "");
        if (expanded.endsWith(".")) {
            expanded = expanded.slice(0, -1);
        }
    }
    return negative ? `-${expanded}` : expanded;
}

function encodeV4ScreenRow(s: WorldScreenFact): string | null {
    if (!isOpaqueId(s.out)) {
        return null;
    }
    const full = encodeV4Rect(s.full);
    const work = encodeV4Rect(s.work);
    if (full === null || work === null) {
        return null;
    }
    // Match the Rust canonical scale spelling; only explicit null
    // carries an unreadable scale.
    let scale: string;
    if (s.scale === null) {
        scale = "null";
    } else if (typeof s.scale !== "number" || !Number.isFinite(s.scale) || s.scale <= 0) {
        return null;
    } else {
        scale = encodeV4Scale(s.scale);
    }
    // Identity text fails closed on malformed, overbound or empty values.
    const identityText = (value: string | null): string | null => {
        if (value === null) {
            return "null";
        }
        if (typeof value !== "string" || value === "" || utf8ByteLength(value) > 256) {
            return null;
        }
        return encodeV4String(value);
    };
    const manufacturer = identityText(s.manufacturer);
    const model = identityText(s.model);
    const serial = identityText(s.serial);
    const connector = identityText(s.connector);
    if (manufacturer === null || model === null || serial === null || connector === null) {
        return null;
    }
    return `{"out":${encodeV4String(s.out)},"full":${full},"work":${work},` +
        `"complete":${encodeV4Bool(s.complete)},"scale":${scale},` +
        `"identity":{"manufacturer":${manufacturer},"model":${model},"serial":${serial},"connector":${connector}}}`;
}

function encodeV4NativeRow(n: WorldNativeFact): string | null {
    if (!isOpaqueId(n.out)) {
        return null;
    }
    const seen = new Set<string>();
    const order: string[] = [];
    for (const id of n.order) {
        if (!isOpaqueId(id) || seen.has(id)) {
            return null;
        }
        seen.add(id);
        order.push(encodeV4String(id));
    }
    const occupancy: string[] = [];
    for (const o of n.occupancy) {
        if (!isOpaqueId(o.native)) {
            return null;
        }
        const count = o.count === null ? "null" : encodeV4Int(o.count);
        if (count === null) {
            return null;
        }
        occupancy.push(`{"native":${encodeV4String(o.native)},"count":${count}}`);
    }
    // Empty current is the read gap: `currentKnown:false` with null current
    // preserves it truthfully instead of holding, while any readable current
    // is known. Native order/current stay Desktop-only; this capability-false
    // host never reports a detached current.
    const current = n.current === "" ? "null" : encodeV4NullableId(n.current);
    if (current === null) {
        return null;
    }
    const currentKnown = encodeV4Bool(n.current !== "");
    return `{"out":${encodeV4String(n.out)},"order":[${order.join(",")}],` +
        `"current":${current},"occupancy":[${occupancy.join(",")}],` +
        `"currentKnown":${currentKnown},"detachedCurrent":null}`;
}

function encodeV4Presentation(
    presentation: WorldReportPresentationFact,
    foregroundRow: WorldWindowFact | null,
    witness: WorldFrameWitnessFact | null,
): string | null {
    const esc = encodeV4String;
    // Integer rects outside carried bounds spell null in the nullable
    // presentation lanes (foreground frame, pager live, witness): the
    // fact row holds narrowly over the same rect, so the presentation
    // must not refuse the whole capture for it. Non-integer components
    // keep failing closed through the tuple writers below, as before.
    const uncarriedIntRect = (x: unknown, y: unknown, w: unknown, h: unknown): boolean =>
        Number.isSafeInteger(x) && Number.isSafeInteger(y)
        && Number.isSafeInteger(w) && Number.isSafeInteger(h)
        && !isCarriedRect(x as number, y as number, w as number, h as number);
    const foreground = encodeV4EmptyOrId(presentation.foreground);
    const moveWindow = encodeV4EmptyOrId(presentation.moveWindow);
    if (foreground === null || moveWindow === null) {
        return null;
    }
    // With no observed foreground every foreground-relative fact is
    // unknown (null), matching the empty-report witness; chord/ordering
    // facts ride as observed.
    const minimized = foregroundRow === null ? "null" : encodeV4Bool(foregroundRow.minimized);
    const maximized = foregroundRow === null ? "null" : encodeV4Bool(foregroundRow.maximizeMode !== 0);
    const fullscreen = foregroundRow === null ? "null" : encodeV4Bool(foregroundRow.fullScreen);
    const hostHidden = foregroundRow === null ? "null" : encodeV4Bool(foregroundRow.hidden);
    const hiddenWorkspace = foregroundRow === null
        ? "null"
        : encodeV4Bool(presentation.hiddenWorkspace);
    const frame = foregroundRow === null || foregroundRow.minimized
        || uncarriedIntRect(foregroundRow.rectV4.x, foregroundRow.rectV4.y, foregroundRow.rectV4.w, foregroundRow.rectV4.h)
        ? "null"
        : encodeV4Rect(foregroundRow.rectV4);
    if (frame === null) {
        return null;
    }
    const pagerOrder: string[] = [];
    for (const id of presentation.pagerOrder) {
        if (!isOpaqueId(id)) {
            return null;
        }
        pagerOrder.push(esc(id));
    }
    const pagerFrames: string[] = [];
    for (const f of presentation.pagerFrames) {
        if (!isOpaqueId(f.win)) {
            return null;
        }
        const live = f.live === null
            || uncarriedIntRect(f.live.x, f.live.y, f.live.w, f.live.h)
            ? "null"
            : encodeV4Rect(f.live);
        if (live === null) {
            return null;
        }
        pagerFrames.push(`{"win":${esc(f.win)},"live":${live}}`);
    }
    // Host-derived causal witness: exact same-capture {win,obs,frame,
    // foreground} join, or null when unproven. Unknown/mismatch suppresses
    // only witness/paint; tiling/report stay alive. Core eligibility owns
    // every hide verdict; this never adds one. A malformed witness (non-opaque
    // ids, non-canonical obs, or non-integer frame components) fails
    // closed like every other field here: the whole presentation refuses.
    // An integer frame outside carried bounds suppresses only the
    // witness (same uncarried-rect rule as the foreground/pager lanes).
    let witnessJson = "null";
    if (witness !== null) {
        if (
            typeof witness !== "object" || Array.isArray(witness) ||
            !isOpaqueId(witness.win) || !isOpaqueId(witness.foreground) ||
            !isCanonicalU64(witness.obs) ||
            !Array.isArray(witness.frame) || witness.frame.length !== 4
        ) {
            return null;
        }
        if (!uncarriedIntRect(witness.frame[0], witness.frame[1], witness.frame[2], witness.frame[3])) {
            const witnessFrame = encodeV4RectTuple(witness.frame);
            if (witnessFrame === null) {
                return null;
            }
            witnessJson = `{"win":${esc(witness.win)},"obs":${esc(witness.obs)},` +
                `"frame":${witnessFrame},"foreground":${esc(witness.foreground)}}`;
        }
    }
    const foregroundOut = foregroundRow === null
        ? "null"
        : encodeV4NullableId(foregroundRow.out);
    if (foregroundOut === null) {
        return null;
    }
    return `{"foreground":${foreground},"minimized":${minimized},` +
        `"maximized":${maximized},"fullscreen":${fullscreen},` +
        `"hostHidden":${hostHidden},"hiddenWorkspace":${hiddenWorkspace},` +
        `"frame":${frame},"chordHeld":${encodeV4Bool(presentation.chordHeld)},` +
        `"moveWindow":${moveWindow},"pagerOrder":[${pagerOrder.join(",")}],` +
        `"pagerFrames":[${pagerFrames.join(",")}],"witness":${witnessJson},` +
        `"foregroundOut":${foregroundOut}}`;
}

export interface WorldReportV4IntentRecord {
    readonly win: string;
    readonly data: string;
}

// Canonical v4 gesture-ingress writer: exact keys in canonical order.
// Any malformed shape fails the whole report closed.
function encodeV4GestureIngress(g: WorldGestureIngress): string | null {
    if (!isOpaqueId(g.win)) {
        return null;
    }
    if (g.kind !== "move" && g.kind !== "resize") {
        return null;
    }
    if (g.phase !== "started" && g.phase !== "updated" && g.phase !== "released" && g.phase !== "cancelled") {
        return null;
    }
    if (typeof g.id !== "string" || !isCanonicalU64(g.id) || g.id === "0") {
        return null;
    }
    const point = (p: readonly [number, number] | null): string | null => {
        if (p === null) {
            return "null";
        }
        if (!Array.isArray(p) || p.length !== 2 || !isCarriedPoint(p[0] as number, p[1] as number)) {
            return null;
        }
        const x = encodeV4Int(p[0]);
        const y = encodeV4Int(p[1]);
        return x === null || y === null ? null : `[${x},${y}]`;
    };
    const cursor = point(g.cursor);
    const startCursor = point(g.startCursor);
    if (cursor === null || startCursor === null) {
        return null;
    }
    if (typeof g.esc !== "boolean" || typeof g.modal !== "boolean") {
        return null;
    }
    if (!Array.isArray(g.start) || g.start.length !== 4 ||
        !isCarriedRect(g.start[0] as number, g.start[1] as number, g.start[2] as number, g.start[3] as number)) {
        return null;
    }
    const start = encodeV4RectTuple(g.start);
    if (start === null) {
        return null;
    }
    const esc = encodeV4String;
    return `{"win":${esc(g.win)},"kind":${esc(g.kind)},"phase":${esc(g.phase)},"id":${esc(g.id)},` +
        `"cursor":${cursor},"startCursor":${startCursor},` +
        `"esc":${encodeV4Bool(g.esc)},"modal":${encodeV4Bool(g.modal)},"start":${start}}`;
}

// Host-neutral producer input for the v4 inner report. Attempt lanes ride
// the retained mechanical evidence the apply loop keeps (latest-wins per
// window/operation/phase, one row per window state property); the producer
// emits only what it measured. rendererInput is never minted.
// `pointerActivity`/`warpSpent` ride explicit host values or null (never
// invented); `gestureIngress`/`primary` are omitted when absent (a null
// ingress rides the explicit null spelling). The two cursor-hit routes
// are mutually exclusive by type: a host without raw lanes supplies an
// explicit `cursorHit` (fail-closed when it does not resolve), while a
// raw-lane host supplies `rawLanes` and the encoder derives the
// normative hit from the raw `cursorWindow` with omit semantics.
export interface WorldReportV4BaseInput {
    readonly screens: ReadonlyArray<WorldScreenFact>;
    readonly windows: ReadonlyArray<WorldWindowFact>;
    readonly closed: ReadonlyArray<string>;
    readonly native: ReadonlyArray<WorldNativeFact>;
    readonly hostOwned: boolean;
    // Positive shown witnesses; only exact lifetimes listed here read
    // visible (the host assembly gates its fence before supplying).
    readonly shownWindows?: ReadonlySet<string>;
    readonly focusedGlobal: string;
    readonly foregroundKnown: boolean;
    readonly complete: boolean;
    readonly gesture: boolean;
    readonly cursor: { readonly x: number; readonly y: number } | null;
    readonly pointerActivity?: string | null;
    readonly warpSpent?: string | null;
    readonly gestureIngress?: WorldGestureIngress | null;
    readonly primary?: string;
    readonly actionForeground: string | null;
    readonly actionCached: string | null;
    readonly actionOutputs: ReadonlyArray<string>;
    readonly presentation: WorldReportPresentationFact;
    readonly witness: WorldFrameWitnessFact | null;
    readonly creationAttempts: ReadonlyArray<WorldCreationAttempt>;
    readonly frameAttempts: ReadonlyArray<WorldFrameAttempt>;
    readonly memberAttempts: ReadonlyArray<WorldMemberAttempt>;
    readonly viewAttempts: ReadonlyArray<WorldViewAttempt>;
    // Retained native-state evidence (empty when nothing was spent; the
    // wire lane is required so empty rides the literal empty array, never
    // an omission).
    readonly stateAttempts: ReadonlyArray<WorldStateAttempt>;
    // Retained one-shot focus correlation (empty when nothing spent;
    // omitted lanes backfill the same empty default).
    readonly focusFeedbacks?: ReadonlyArray<WorldFocusFeedback>;
    readonly rosterFeedback?: WorldRosterFeedback;
    readonly intentRecords: ReadonlyArray<WorldReportV4IntentRecord>;
}

// Frozen producer input (everything except the focus-changes interval the
// frozen bytes bind at encode time): the mutually exclusive cursor-hit
// lane union lives here so the freeze API keeps the exclusivity instead
// of flattening it through a derived Omit.
export type WorldReportV4FrozenInput =
    | (WorldReportV4BaseInput & { readonly cursorHit?: string | null; readonly rawLanes?: undefined })
    | (WorldReportV4BaseInput & { readonly rawLanes: WorldRawReportLanes; readonly cursorHit?: undefined });

export type WorldReportV4Input = WorldReportV4FrozenInput & { readonly focusChanges: FocusChanges | null };

export interface WorldAttemptLanes {
    frames: WorldFrameAttempt[];
    members: WorldMemberAttempt[];
    views: WorldViewAttempt[];
    states: WorldStateAttempt[];
    focus: WorldFocusFeedback[];
}

export interface IncorporatedReportRows {
    closed: ReadonlySet<string>;
    attempts: ReadonlySet<string>;
}

export function incorporatedReportRows(closed: ReadonlyArray<string>, delivered: WorldAttemptLanes): IncorporatedReportRows {
    const attempts = new Set<string>();
    const collect = <T>(rows: T[], encode: (row: T) => string | null): void => {
        for (const row of rows) {
            const bytes = encode(row);
            if (bytes !== null) attempts.add(bytes);
        }
    };
    collect(delivered.frames, encodeV4FrameAttempt);
    collect(delivered.members, encodeV4MemberAttempt);
    collect(delivered.views, encodeV4ViewAttempt);
    collect(delivered.states, encodeV4StateAttempt);
    collect(delivered.focus, encodeV4FocusFeedback);
    return { closed: new Set(closed.map(encodeV4String)), attempts };
}

export function subtractIncorporatedAttempts(delivered: WorldAttemptLanes, incorporated: IncorporatedReportRows): WorldAttemptLanes {
    if (incorporated.attempts.size === 0) return delivered;
    const retain = <T>(rows: T[], encode: (row: T) => string | null): T[] => rows.filter((row) => {
        const bytes = encode(row);
        return bytes === null || !incorporated.attempts.has(bytes);
    });
    return {
        frames: retain(delivered.frames, encodeV4FrameAttempt),
        members: retain(delivered.members, encodeV4MemberAttempt),
        views: retain(delivered.views, encodeV4ViewAttempt),
        states: retain(delivered.states, encodeV4StateAttempt),
        focus: retain(delivered.focus, encodeV4FocusFeedback),
    };
}

export interface FrozenWorldReport {
    encode(changes: FocusChanges | null): string | null;
    subtract(incorporated: IncorporatedReportRows): void;
}

export function buildWorldReportV4InnerJson(input: WorldReportV4Input): string | null {
    return freezeWorldReportV4InnerJson(input)?.encode(input.focusChanges) ?? null;
}

// Encode all native facts now, but bind the interval to the incorporated
// predecessor when this cut reaches the wire. The closure holds only bytes.
export function freezeWorldReportV4InnerJson(input: WorldReportV4FrozenInput): FrozenWorldReport | null {
    const esc = encodeV4String;
    const screens: string[] = [];
    for (const s of input.screens) {
        const row = encodeV4ScreenRow(s);
        if (row === null) {
            return null;
        }
        screens.push(row);
    }
    const windows: string[] = [];
    const seenWindows = new Set<string>();
    const shown = input.shownWindows;
    for (const w of input.windows) {
        const row = encodeV4WindowRow(w, input.hostOwned, shown?.has(w.win) === true);
        if (row === null) {
            return null;
        }
        if (seenWindows.has(w.win)) {
            return null;
        }
        seenWindows.add(w.win);
        windows.push(row);
    }
    let closed: string[] = [];
    for (const id of input.closed) {
        if (!isOpaqueId(id) || seenWindows.has(id)) {
            return null;
        }
        closed.push(esc(id));
    }
    const native: string[] = [];
    const seenNative = new Set<string>();
    for (const n of input.native) {
        const row = encodeV4NativeRow(n);
        if (row === null || seenNative.has(n.out)) {
            return null;
        }
        seenNative.add(n.out);
        native.push(row);
    }
    const focused = encodeV4EmptyOrId(input.focusedGlobal);
    const cursor = input.cursor === null
        ? "null"
        : (() => {
            const x = encodeV4Int(input.cursor.x);
            const y = encodeV4Int(input.cursor.y);
            return x === null || y === null ? null : `[${x},${y}]`;
        })();
    if (focused === null || cursor === null) {
        return null;
    }
    const actionForeground = encodeV4NullableId(input.actionForeground);
    const actionCached = encodeV4NullableId(input.actionCached);
    if (actionForeground === null || actionCached === null) {
        return null;
    }
    const actionOutputs: string[] = [];
    for (const out of input.actionOutputs) {
        if (!isOpaqueId(out)) {
            return null;
        }
        actionOutputs.push(esc(out));
    }
    const foregroundRow = input.focusedGlobal === ""
        ? null
        : (input.windows.find((w) => w.win === input.focusedGlobal) ?? null);
    const presentation = encodeV4Presentation(input.presentation, foregroundRow, input.witness);
    if (presentation === null) {
        return null;
    }
    const intentRecords: string[] = [];
    for (const record of input.intentRecords) {
        if (!isOpaqueId(record.win) || typeof record.data !== "string") {
            return null;
        }
        intentRecords.push(`{"win":${esc(record.win)},"data":${esc(record.data)}}`);
    }
    // Attempt lanes ride only when populated; omission backfills the
    // observation-only default. The producer omits every lane it did not
    // measure rather than emitting empty reassurance.
    let lanes = "";
    const attemptLane = (
        key: string,
        rows: ReadonlyArray<unknown>,
        encode: (row: never) => string | null,
    ): boolean => {
        if (rows.length === 0) {
            return true;
        }
        const encoded: string[] = [];
        for (const row of rows) {
            const bytes = encode(row as never);
            if (bytes === null) {
                return false;
            }
            encoded.push(bytes);
        }
        lanes += `,"${key}":[${encoded.join(",")}]`;
        return true;
    };
    const attemptOk =
        attemptLane("creationAttempts", input.creationAttempts, encodeV4CreationAttempt);
    if (!attemptOk) {
        return null;
    }
    // Optional normalized gesture ingress lane (omitted when absent; an
    // explicit null rides the null spelling). Malformed shapes fail the
    // whole report closed.
    let gestureIngressLane = "";
    if (input.gestureIngress === null) {
        gestureIngressLane = `,"gestureIngress":null`;
    } else if (input.gestureIngress !== undefined) {
        const bytes = encodeV4GestureIngress(input.gestureIngress);
        if (bytes === null) {
            return null;
        }
        gestureIngressLane = `,"gestureIngress":${bytes}`;
    }
    // Optional host-designated primary output (omitted when absent; an
    // explicit null refuses server-side, so null never rides).
    let primaryLane = "";
    if (input.primary !== undefined) {
        if (!isOpaqueId(input.primary)) {
            return null;
        }
        primaryLane = `,"primary":${esc(input.primary)}`;
    }
    // Capture-only raw lanes ride ONLY when the host supplies them; hosts
    // without a broker raw lane omit the keys entirely. The script never
    // mints gesture ingress from these: the broker folds the raw native
    // snapshot plus the same-capture cursorWindow fact into core ingress.
    // With raw lanes present the normative cursorHit derives here from
    // the raw cursorWindow against the already-built emitted-window set:
    // a live cursor whose raw hit resolves rides the hit, anything else
    // omits the lane (the raw lane still rides for the broker).
    let rawLanesLane = "";
    let witnessLane = "";
    let cursorHitLane = "";
    if (input.rawLanes !== undefined) {
        if (input.cursorHit !== undefined) {
            return null;
        }
        const cursorWindow = input.rawLanes.cursorWindow === null
            ? "null"
            : encodeV4NullableId(input.rawLanes.cursorWindow);
        if (cursorWindow === null) {
            return null;
        }
        const rawWitness = input.rawLanes.nativeInvalidWitness;
        if (rawWitness !== null &&
            (!isOpaqueId(rawWitness.instance) || !isCanonicalU64(rawWitness.counter))) {
            return null;
        }
        const witnessBytes = rawWitness === null
            ? "null"
            : `{"instance":${esc(rawWitness.instance)},"counter":${esc(rawWitness.counter)}}`;
        rawLanesLane = `,"nativeGesture":${input.rawLanes.nativeGestureJson},"cursorWindow":${cursorWindow}`;
        witnessLane = `,"nativeInvalidWitness":${witnessBytes}`;
        if (
            input.cursor !== null &&
            input.rawLanes.cursorWindow !== null &&
            seenWindows.has(input.rawLanes.cursorWindow)
        ) {
            cursorHitLane = `,"cursorHit":${cursorWindow}`;
        }
    } else {
        // Neutral explicit route: normative cursorHit rides only for a
        // supplied hit that resolves to this report's final emitted
        // windows with a live cursor; anything else supplied fails
        // closed, never a guessed hit.
        const hit = input.cursorHit ?? null;
        if (hit !== null) {
            if (typeof hit !== "string" || !isOpaqueId(hit) || input.cursor === null || !seenWindows.has(hit)) {
                return null;
            }
            cursorHitLane = `,"cursorHit":${esc(hit)}`;
        }
    }
    // Retained one-shot focus correlation rides verbatim in canonical key
    // order (at most one entry per spent effect id). Empty rides the
    // literal empty lane, never an omission: the core requires the key.
    let focusRows: string[] = [];
    for (const row of input.focusFeedbacks ?? []) {
        const bytes = encodeV4FocusFeedback(row);
        if (bytes === null) {
            return null;
        }
        focusRows.push(bytes);
    }
    const rosterFeedback = input.rosterFeedback === undefined ? undefined : encodeV4RosterFeedback(input.rosterFeedback);
    if (rosterFeedback === null) return null;
    const rosterLane = rosterFeedback === undefined ? "" : `,"rosterFeedback":${rosterFeedback}`;
    // Retained property-attempt evidence rides verbatim in canonical key
    // order inside one required propertyAttempts array. Empty rides the
    // literal empty lane, never an omission. A row that cannot be spelled
    // canonically fails the whole report closed, never a partial lane.
    let propertyRows: string[] = [];
    const pushPropertyRows = <T>(
        rows: ReadonlyArray<T>,
        encode: (row: T) => string | null,
    ): boolean => {
        for (const row of rows) {
            const bytes = encode(row);
            if (bytes === null) {
                return false;
            }
            propertyRows.push(bytes);
        }
        return true;
    };
    if (
        !pushPropertyRows(input.frameAttempts, encodeV4FrameAttempt) ||
        !pushPropertyRows(input.memberAttempts, encodeV4MemberAttempt) ||
        !pushPropertyRows(input.viewAttempts, encodeV4ViewAttempt) ||
        !pushPropertyRows(input.stateAttempts, encodeV4StateAttempt)
    ) {
        return null;
    }
    // Required foreground provenance bit: true with nonempty focused proves
    // bound foreground, true with empty proves no client, false (always with
    // empty focus) means unknown. False with nonempty focus is invalid and
    // fails the whole report closed, never a guessed bit.
    const foregroundKnown = input.foregroundKnown === true;
    if (!foregroundKnown && input.focusedGlobal !== "") {
        return null;
    }
    const pointerActivity = (input.pointerActivity ?? null) === null
        ? "null"
        : (isCanonicalU64(input.pointerActivity as string) ? esc(input.pointerActivity as string) : null);
    if (pointerActivity === null) {
        return null;
    }
    const warpSpent = (input.warpSpent ?? null) === null
        ? "null"
        : (isOpaqueId(input.warpSpent as string) ? esc(input.warpSpent as string) : null);
    if (warpSpent === null) {
        return null;
    }
    const prefix = `{"screens":[${screens.join(",")}],"windows":[${windows.join(",")}],"closed":[`;
    const beforeFocus = `],"native":[${native.join(",")}],` +
        `"focused":${focused},"foregroundKnown":${encodeV4Bool(foregroundKnown)},"focusChanges":`;
    const suffix = `,"complete":${encodeV4Bool(input.complete)},` +
        `"gesture":${encodeV4Bool(input.gesture)},"cursor":${cursor},` +
        `"pointerActivity":${pointerActivity},"warpSpent":${warpSpent},` +
        `"actionForeground":${actionForeground},"actionCached":${actionCached},` +
        `"actionOutputs":[${actionOutputs.join(",")}],` +
        `"presentation":${presentation}${lanes}${gestureIngressLane}${primaryLane},` +
        `"intentRecords":[${intentRecords.join(",")}],` +
        `"propertyAttempts":[`;
    const end = `],"rendererInput":null${rosterLane}${rawLanesLane}${cursorHitLane}${witnessLane}}`;
    return {
        encode: (changes) => encodeV4ReportFocusChanges(changes,
            prefix + closed.join(",") + beforeFocus,
            suffix + propertyRows.join(",") + `],"focusFeedback":[${focusRows.join(",")}` + end),
        subtract: (incorporated) => {
            if (incorporated.closed.size > 0) closed = closed.filter((row) => !incorporated.closed.has(row));
            if (incorporated.attempts.size > 0) {
                propertyRows = propertyRows.filter((row) => !incorporated.attempts.has(row));
                focusRows = focusRows.filter((row) => !incorporated.attempts.has(row));
            }
        },
    };
}

function encodeV4ReportFocusChanges(changes: FocusChanges | null, prefix: string, suffix: string): string | null {
    const esc = encodeV4String;
    if (changes === undefined) {
        return null;
    }
    let focusChanges = "null";
    if (changes !== null) {
        if (changes.after !== null && !isCanonicalU64(changes.after)) {
            return null;
        }
        let events = "null";
        if (changes.events !== null) {
            if (changes.events.length > MAX_FOCUS_CHANGES) {
                return null;
            }
            const rows: string[] = [];
            for (const event of changes.events) {
                if (event.kind === "foreground" &&
                    (event.win === null || event.win === "" || isOpaqueId(event.win))) {
                    rows.push(`{"kind":"foreground","win":${event.win === null ? "null" : esc(event.win)}}`);
                } else if (event.kind === "view" && isOpaqueId(event.out) && isOpaqueId(event.native)) {
                    // The local tracker records the native selector string;
                    // the wire spelling is the exact tagged ViewRef object.
                    rows.push(`{"kind":"view","out":${esc(event.out)},"native":` +
                        `{"kind":"native","out":${esc(event.out)},"ws":${esc(event.native)}}}`);
                } else {
                    return null;
                }
            }
            events = `[${rows.join(",")}]`;
        }
        focusChanges = `{"after":${changes.after === null ? "null" : esc(changes.after)},"events":${events}}`;
    }
    return prefix + focusChanges + suffix;
}
