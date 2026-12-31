// Native observation: one fresh, coherent Shell snapshot per capture.
// Identity is the Mutter-stable sequence; every window/workspace read is
// liveness-guarded because calling methods on disposed objects segfaults
// libmutter. Output identity joins DisplayConfig connector tuples to
// layout-manager indices asynchronously, never blocking the Shell loop.
// The build-baked scope fence (dev only) admits exact app IDs only and
// omits foreign facts entirely; unscoped observation is whole-world.

import Meta from "gi://Meta";
import type { DisplayLike, WindowActorLike, WindowLike, WorkspaceLike, WorkspaceManagerLike } from "gi://Meta";
import { isOpaqueId, utf8ByteLength } from "../../ts/world-client/src/index";
import { carriedRectOf, readFrameRect, readMaximizedFlags, readRawHidden, readTransientFor, TRANSIENT_OWNER_CLOSED, readWindowHints } from "./compat";
import type { OmnitilerLogger } from "./log";

// Compile-time scope baked by the dev launcher build (esbuild define
// `__OMNITILER_SCOPE_CLASS__`). Ordinary builds bake "" (unscoped).
declare const __OMNITILER_SCOPE_CLASS__: string | undefined;

const SCOPE_CLASS_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/;

export const MAX_SCREENS = 16;
export const MAX_WORKSPACES_PER_OUTPUT = 256;
export const MAX_WINDOWS = 10000;

// Normalized scope allowlist: missing/empty disables the filter. Any
// malformed entry fails closed (null) so launchers refuse to start.
export function normalizeScopeClassList(value: unknown): readonly string[] | null {
    if (value === undefined || value === null) {
        return [];
    }
    const parts: string[] = [];
    if (typeof value === "string") {
        if (value === "") {
            return [];
        }
        for (const part of value.split(",")) {
            if (!SCOPE_CLASS_PATTERN.test(part)) {
                return null;
            }
            parts.push(part);
        }
    } else if (Array.isArray(value)) {
        if (value.length === 0) {
            return [];
        }
        for (const entry of value) {
            if (typeof entry !== "string" || !SCOPE_CLASS_PATTERN.test(entry)) {
                return null;
            }
            parts.push(entry);
        }
    } else {
        return null;
    }
    return [...new Set(parts)];
}

export function readBakedScopeClass(): string | undefined {
    return typeof __OMNITILER_SCOPE_CLASS__ === "string" ? __OMNITILER_SCOPE_CLASS__ : undefined;
}

export interface OutputIdentityRow {
    readonly out: string;
    readonly connector: string | null;
    readonly manufacturer: string | null;
    readonly model: string | null;
    readonly serial: string | null;
    readonly full: { x: number; y: number; w: number; h: number } | null;
    readonly work: { x: number; y: number; w: number; h: number } | null;
    readonly scale: number | null;
    // Layout-monitor index proved by the backend monitor manager for
    // this connector, or null when unproven. Rows join by this field,
    // never by their position in a config array (no ordinal guess).
    readonly monitorIndex: number | null;
}

// Per-enable workspace lifetime ids: first sighting of each live
// MetaWorkspace object mints the next id, keyed by object identity in
// a WeakMap, so roster changes never rename a surviving workspace
// (ordinal index ids would). One instance per enable; discarded with
// the enable state.
export class WorkspaceLifetimeIds {
    private readonly ids = new WeakMap<object, string>();
    private readonly used = new Set<string>();
    private counter = -1;

    idFor(ws: WorkspaceLike): string {
        const existing = this.ids.get(ws);
        if (existing !== undefined) {
            return existing;
        }
        // Collision-free minting: never reuse an id already taken
        // (seeded grant ids can sit ahead of this enable's counter).
        let id = "";
        do {
            this.counter += 1;
            id = `w${this.counter}`;
        } while (this.used.has(id));
        this.ids.set(ws, id);
        this.used.add(id);
        return id;
    }

    // GN5 ordinal seeding: bind a live workspace object to the
    // granted native token at its roster ordinal. An object already
    // minted keeps its id (the caller compares and fails closed on
    // a mismatch rather than renaming a proved lifetime).
    seed(ws: WorkspaceLike, id: string): string {
        const existing = this.ids.get(ws);
        if (existing !== undefined) {
            return existing;
        }
        this.ids.set(ws, id);
        this.used.add(id);
        const match = /^w(\d+)$/.exec(id);
        if (match !== null) {
            const n = Number(match[1]);
            if (Number.isSafeInteger(n) && n > this.counter) {
                this.counter = n;
            }
        }
        return id;
    }
}

export type DisplayConfigState =
    | { readonly kind: "ready"; readonly rows: ReadonlyArray<OutputIdentityRow> }
    | { readonly kind: "pending" }
    | { readonly kind: "unavailable" };

export interface ShellHost {
    readonly display: DisplayLike;
    readonly layoutMonitors: ReadonlyArray<unknown>;
    // Tri-state overview proof: true (visible), false (proved
    // hidden), or null (unknown/unreadable/non-boolean). Only a
    // proved false may license actuation; a boolean read that
    // collapses a throw/unknown to false would fail open.
    readonly getOverviewVisible: () => boolean | null;
    readonly monitorForConnector: (connector: string) => number;
    // Fresh roster enumeration: called before any workspace object
    // method is invoked, and membership in its result is the only
    // license to touch a workspace object this capture. Null means
    // the roster is unreadable this capture (fail closed, never a
    // fabricated empty roster).
    readonly currentWorkspaces: () => ReadonlyArray<WorkspaceLike> | null;
    readonly workspaceIdOf: (ws: WorkspaceLike) => string;
    // Live Mutter `workspaces-only-on-primary` read (extension feeds
    // the same setting read that drives capabilities): selects the
    // primary-only native projection in captureObservation.
    readonly workspacesOnlyOnPrimary: boolean;
    // Runtime owned-mode fact (production hosts thread
    // state.ownedMode): selects the owned native projection in
    // captureObservation, which builds no occupancy rows because
    // the owned report discards the native array outright.
    // Absent reads as native (tests/offline hosts), keeping the
    // native and scoped projections exact.
    readonly ownedMode?: boolean;
    readonly log?: OmnitilerLogger;
    // Deferred-show candidate collector, fed from facts this
    // capture already read (raw hidden, minimized, native
    // workspace, switching/static placement): window id plus
    // placement signature `nativeWs@monitorIndex` on a switching
    // output, `@monitorIndex` on a static secondary (whose home
    // read tracks the active primary workspace). Absent hosts
    // collect nothing; no extra enumeration happens for this.
    readonly onDeferredShowCandidate?: (winId: string, signature: string) => void;
    // Verified-visible clear, fed only for complete rows read
    // raw-hidden false this capture: the window was positively
    // observed, so a later stale hide is a new transition.
    // Held/unreadable rows never clear (no re-arm on gaps).
    readonly onDeferredShowCandidateClear?: (winId: string) => void;
    // Tiler-owned ledger membership read (stage 4): separates
    // hidden-by-us from other hiding for the report facts and the
    // deferred-show collector. Absent reads as never suppressed
    // (native mode, offline hosts), keeping native facts identical.
    readonly isSuppressedByUs?: (win: WindowLike) => boolean;
    // Positive closed-owner proof (production: unmanagedWindows).
    // A closed transient owner encodes transientFor null with the
    // raw transient/modal facts unchanged; absent = never closed.
    readonly isWindowClosed?: (win: WindowLike) => boolean;
    // First-start homeSeed eligibility (owned mode, design
    // section 4): true only for window objects that already
    // existed when owned mode was armed. Windows created later
    // ride a null seed and core homes them to the current view.
    // Absent keeps the offline/test behaviour (every candidate
    // seeds); production hosts always install the hook.
    readonly homeSeedEligible?: (win: WindowLike) => boolean;
}

export interface ObservedWindowFact {
    readonly win: string;
    readonly out: string;
    readonly rect: { x: number; y: number; w: number; h: number };
    readonly nativeWs: string | null;
    readonly minimized: boolean;
    // Required v4 facts: rows are held (never patched with guesses)
    // when these reads fail, so emitted facts are always boolean.
    readonly hidden: boolean;
    readonly fullScreen: boolean;
    // Native fullscreen exitability: true only on a proved
    // is_fullscreen() read of a managed row (Mutter's
    // unfullscreen has no gate beyond override-redirect, and
    // override-redirect rows never reach this fact). Null when
    // the native read is absent or failed.
    readonly fullScreenable: boolean | null;
    readonly maximized: boolean | null;
    readonly maximizeFlags: number;
    // Effective on-all-workspaces (see effectiveStickyOf): the
    // truthful Mutter fact where provenance is clear, and null only
    // for the ambiguous primary-only secondary (pin vs policy).
    readonly alwaysOnAllWorkspaces: boolean | null;
    readonly above: boolean;
    readonly below: boolean | null;
    readonly modal: boolean;
    readonly transient: boolean;
    readonly transientFor: string | null;
    readonly resizable: boolean | null;
    readonly hints: { minW: number | null; minH: number | null; maxW: number | null; maxH: number | null };
    readonly title: string | null;
    readonly appId: string | null;
    readonly windowType: string;
    readonly wantsInput: boolean;
    // Live ledger membership at observe time (owned mode only has
    // a ledger; absent/false in native mode). A ledger-hidden
    // window still reports hidden=true (its raw is_hidden read);
    // this fact is what separates hidden-by-us for
    // suppressionOwned and keeps it out of the deferred-show
    // collector and the shown cohort.
    readonly suppressedByUs?: boolean;
    // Native workspace index for first-admission seeding (owned
    // mode, switching outputs, non-sticky only; null elsewhere).
    // Core decides adoption (first admission, no stored intent);
    // the host only ever reports the live index.
    readonly homeSeed?: number | null;
}

export interface NativeWorkspaceFact {
    readonly out: string;
    readonly order: readonly string[];
    readonly current: string;
    readonly occupancy: ReadonlyArray<{ native: string; count: number | null }>;
}

export interface ObserveSnapshot {
    readonly windows: ReadonlyArray<ObservedWindowFact>;
    readonly native: ReadonlyArray<NativeWorkspaceFact>;
    readonly focusedGlobal: string;
    readonly foregroundKnown: boolean;
    // Focus-break epoch at capture (capture-loop stamps -1 when a
    // transition landed during the capture or the stamp did not
    // name this foreground): the apply fence compares it against
    // the live epoch so same-window ABA back to the cut's focus
    // still reads as superseded. Absent on non-capture snapshots.
    readonly focusEpoch?: number;
    readonly complete: boolean;
    readonly workspaceCount: number;
    readonly primaryOnly: boolean;
    readonly displayConfig: DisplayConfigState;
    readonly outputs: ReadonlyArray<OutputIdentityRow>;
}

function safeText(value: unknown): string | null {
    return typeof value === "string" && value.length > 0 ? value : null;
}

// Omit oversized metadata rather than letting it hold the window out of tiling.
function boundedMetadataText(value: string | null): string | null {
    return value !== null && utf8ByteLength(value) <= 4096 ? value : null;
}

function boundedIdentityText(value: string | null): string | null {
    if (value === null || value === "") {
        return null;
    }
    // Overbound metadata is unreadable row evidence, never truncated
    // identity; the caller holds the screen row. Byte length counts
    // UTF-8 continuation bytes without allocating an encoder.
    let bytes = 0;
    for (const ch of value) {
        const cp = ch.codePointAt(0) ?? 0;
        bytes += cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
        if (bytes > 256) {
            return null;
        }
    }
    return value;
}

// Canonical decimal window id: the exact stable sequence as its decimal
// spelling, no prefix. Anything not exactly representable (non-integer,
// negative, beyond Number.MAX_SAFE_INTEGER, or a non-canonical
// spelling) is unreadable identity, never a rounded substitute.
export function stableSequenceId(win: WindowLike): string | null {
    try {
        const seq = win.get_stable_sequence();
        if (!Number.isSafeInteger(seq) || seq < 0) {
            return null;
        }
        const id = String(seq);
        if (Number(id) !== seq || !isOpaqueId(id)) {
            return null;
        }
        return id;
    } catch (error) {
        void error;
        return null;
    }
}

export function windowLivenessOk(win: WindowLike | null | undefined): boolean {
    if (win === null || win === undefined) {
        return false;
    }
    try {
        const actor = win.get_compositor_private() as WindowActorLike | null;
        if (actor === null || actor === undefined) {
            return false;
        }
        if (typeof actor.is_destroyed === "function" && actor.is_destroyed()) {
            return false;
        }
        return true;
    } catch (error) {
        void error;
        return false;
    }
}

// Membership in a freshly enumerated roster is the whole proof: no
// method is ever called on a workspace object before this passes, so
// a stale cached object can neither be touched nor renamed.
export function workspaceLivenessOk(
    ws: WorkspaceLike | null | undefined,
    enumerated: ReadonlyArray<WorkspaceLike>,
): boolean {
    return ws !== null && ws !== undefined && enumerated.includes(ws);
}

// Output identity token: the wire `out` must be an opaque Id and the
// connector join must refute ordinals. A proven connector mints the
// token; without one the stable position token is the fallback and the
// row still carries null connector (never a substituted ordinal identity).
// Sanitising is lossy ("DP 1" and "DP-1" collide): when two connectors
// in one capture mint the same token, BOTH rows are held (see
// buildOutputRows) rather than letting whichever sorts first keep the
// token, which would silently transfer a live stable ID across
// monitors on reorder.
export function outputIdForConnector(connector: string | null, fallbackIndex: number): string {
    if (connector !== null && connector.length > 0) {
        const sanitized = connector.replace(/[^A-Za-z0-9._-]/g, "-");
        const candidate = `o-${sanitized}`;
        if (isOpaqueId(candidate)) {
            return candidate;
        }
    }
    return `o${fallbackIndex}`;
}

// Effective sticky, verified against Mutter 48 source
// (src/core/window.c): is_always_on_all_workspaces() returns only
// the always_sticky flag, which Mutter sets solely for
// desktop/dock/override-redirect surfaces. The user pin (stick())
// sets on_all_workspaces_requested, visible only folded into the
// effective is_on_all_workspaces() (always_sticky OR requested OR
// override-redirect OR the workspaces-only-on-primary secondary
// policy). No getter separates a genuine pin from that policy on a
// secondary. Where provenance is clear (all-outputs anywhere, or
// the primary monitor under primary-only) the effective on-all is
// the truthful sticky fact. On a primary-only secondary an
// effective-true non-always_sticky window is ambiguous: sticky is
// null (never coerced false - that would erase a genuine pin). The
// identifiable row still rides in an otherwise complete capture,
// and core holds it narrowly.
export function effectiveStickyOf(win: WindowLike): boolean {
    return win.is_on_all_workspaces() === true || win.is_always_on_all_workspaces() === true;
}

// Provenance-cleared sticky: false on a primary-only secondary is
// clear provenance (the policy only ever forces on-all true, so a
// false effective read means no pin and no policy imposition);
// true there is ambiguous unless the surface is always_sticky
// (desktop/dock/override-redirect), which reads true outright.
export function nativeStickyOf(
    win: WindowLike,
    primaryOnly: boolean,
    onPrimary: boolean,
): boolean | null {
    const effective = effectiveStickyOf(win);
    if (!primaryOnly || onPrimary || !effective) {
        return effective;
    }
    return win.is_always_on_all_workspaces() === true ? true : null;
}

// Mutter's home-workspace predicate excludes orthogonal hiding but
// doesn't prove the window can be shown now. Use it for report
// membership only; apply and arrival still read raw is_hidden().
function normalizedHiddenOf(
    win: WindowLike,
    rawHidden: boolean | null,
    minimized: boolean,
    sticky: boolean | null,
    switchingOutput: boolean,
    nativeWs: string | null,
    activeNative: string,
): boolean | null {
    if (rawHidden !== true || minimized !== false || sticky !== false || !switchingOutput
        || nativeWs === null || nativeWs === "" || activeNative === "" || nativeWs === activeNative) {
        return rawHidden;
    }
    try {
        return !(typeof win.showing_on_its_workspace === "function"
            && win.showing_on_its_workspace() === true);
    } catch (error) {
        void error;
        return true;
    }
}

// MetaWindowType (Meta 51 GIR; no ATTACHED member - attachment is a
// FrameType): wire types mirror KWin's projection (toolbar->utility,
// desktop/dock/menu/tooltip/notification keep their own names so the
// core classifier sees the real kind). wantsInput is false only for
// the pre-existing nonfocus surfaces (desktop/dock/menu family).
// `candidate` is the capture boundary (KWin parity): true rides as a
// fact row, false is a readable non-candidate (tooltip/notification,
// COMBO/DND/OVERRIDE_OTHER and any other integer enum value the
// getter provedly returned) excluded before completeness, and null
// is an unreadable type (getter threw, absent, or returned a
// non-integer) that holds inventory. Tooltip/
// notification carry no proven focusability evidence (no native
// discriminator; Wayland includes XWayland clients), so they never
// ride; wire eligibility never proves the fact.
export function windowTypeFor(win: WindowLike): { readonly type: string; readonly wantsInput: boolean | null; readonly modal: boolean; readonly candidate: boolean | null } {
    try {
        if (typeof win.get_window_type === "function") {
            const rawType: unknown = win.get_window_type();
            if (typeof rawType !== "number" || !Number.isInteger(rawType)) {
                return { type: "other", wantsInput: null, modal: false, candidate: null };
            }
            switch (rawType) {
                case Meta.WindowType.NORMAL: return { type: "normal", wantsInput: true, modal: false, candidate: true };
                case Meta.WindowType.DIALOG: return { type: "dialog", wantsInput: true, modal: false, candidate: true };
                case Meta.WindowType.MODAL_DIALOG: return { type: "dialog", wantsInput: true, modal: true, candidate: true };
                case Meta.WindowType.TOOLBAR:
                case Meta.WindowType.UTILITY: return { type: "utility", wantsInput: true, modal: false, candidate: true };
                case Meta.WindowType.SPLASHSCREEN: return { type: "splash", wantsInput: true, modal: false, candidate: true };
                case Meta.WindowType.DESKTOP: return { type: "desktop", wantsInput: false, modal: false, candidate: true };
                case Meta.WindowType.DOCK: return { type: "dock", wantsInput: false, modal: false, candidate: true };
                case Meta.WindowType.MENU:
                case Meta.WindowType.DROPDOWN_MENU:
                case Meta.WindowType.POPUP_MENU: return { type: "menu", wantsInput: false, modal: false, candidate: true };
                case Meta.WindowType.TOOLTIP: return { type: "tooltip", wantsInput: null, modal: false, candidate: false };
                case Meta.WindowType.NOTIFICATION: return { type: "notification", wantsInput: null, modal: false, candidate: false };
                default: return { type: "other", wantsInput: null, modal: false, candidate: false };
            }
        }
        // Legacy MetaFrameType, only where get_window_type is absent:
        // a proved modern classification is never overridden here.
        // ATTACHED dialogs take input (attachment rides transient/
        // modal facts); BORDER and any other proved frame value is a
        // readable non-candidate and is excluded, never held.
        if (typeof win.get_frame_type === "function") {
            const rawFrameType: unknown = win.get_frame_type();
            if (typeof rawFrameType !== "number" || !Number.isInteger(rawFrameType)) {
                return { type: "other", wantsInput: null, modal: false, candidate: null };
            }
            switch (rawFrameType) {
                case Meta.FrameType.NORMAL: return { type: "normal", wantsInput: true, modal: false, candidate: true };
                case Meta.FrameType.DIALOG: return { type: "dialog", wantsInput: true, modal: false, candidate: true };
                case Meta.FrameType.MODAL_DIALOG: return { type: "dialog", wantsInput: true, modal: true, candidate: true };
                case Meta.FrameType.UTILITY: return { type: "utility", wantsInput: true, modal: false, candidate: true };
                case Meta.FrameType.MENU: return { type: "menu", wantsInput: false, modal: false, candidate: true };
                case Meta.FrameType.ATTACHED: return { type: "other", wantsInput: true, modal: false, candidate: true };
                default: return { type: "other", wantsInput: null, modal: false, candidate: false };
            }
        }
    } catch (error) {
        void error;
        return { type: "other", wantsInput: null, modal: false, candidate: null };
    }
    return { type: "other", wantsInput: null, modal: false, candidate: null };
}

export function appIdFor(win: WindowLike): string | null {
    try {
        const sandboxed = win.get_sandboxed_app_id();
        if (typeof sandboxed === "string" && sandboxed.length > 0) {
            return sandboxed;
        }
    } catch (error) {
        void error;
    }
    try {
        return win.get_wm_class();
    } catch (error) {
        void error;
        return null;
    }
}

// Scoped-capture app-id read, throw evidence kept distinct from a
// clean empty read. A throw from either getter holds the report:
// the sandboxed id has precedence over WM_CLASS, so a throwing
// sandboxed read cannot be overruled by a clean WM_CLASS verdict.
// A clean read with no id returns null appId, which the capture
// loop treats as proved out of scope. Loop-local only: appIdFor
// and provenExcludedWindow keep their null-means-unproved meaning
// for their other callers.
function scopedAppIdRead(win: WindowLike): { readonly unreadable: boolean; readonly appId: string | null } {
    try {
        const sandboxed = win.get_sandboxed_app_id();
        if (typeof sandboxed === "string" && sandboxed.length > 0) {
            return { unreadable: false, appId: sandboxed };
        }
    } catch (error) {
        void error;
        return { unreadable: true, appId: null };
    }
    try {
        const wmClass = win.get_wm_class();
        return { unreadable: false, appId: typeof wmClass === "string" && wmClass.length > 0 ? wmClass : null };
    } catch (error) {
        void error;
        return { unreadable: true, appId: null };
    }
}

export function windowMatchesScope(win: WindowLike, scope: readonly string[]): boolean {
    if (scope.length === 0) {
        return true;
    }
    const appId = appIdFor(win);
    return appId !== null && scope.includes(appId);
}

// The one proven-exclusion rule, shared by the capture loop's
// exclusion skip and the owned visibility release: a readable
// non-candidate type, or a readable app id outside the baked
// scope. Unreadable evidence (candidate null, app id null)
// proves nothing and never excludes.
export function provenExcludedWindow(
    candidate: boolean | null,
    appId: string | null,
    scope: readonly string[],
): boolean {
    if (candidate === false) {
        return true;
    }
    return scope.length > 0 && appId !== null && !scope.includes(appId);
}

function readWorkArea(ws: WorkspaceLike | null, monitor: number): { x: number; y: number; w: number; h: number } | null {
    try {
        if (ws === null || typeof ws.get_work_area_for_monitor !== "function") {
            return null;
        }
        return carriedRectOf(ws.get_work_area_for_monitor(monitor));
    } catch (error) {
        void error;
        return null;
    }
}

function readGeometry(display: DisplayLike, monitor: number): { x: number; y: number; w: number; h: number } | null {
    try {
        return carriedRectOf(display.get_monitor_geometry(monitor));
    } catch (error) {
        void error;
        return null;
    }
}

export interface OutputRowsResult {
    readonly rows: OutputIdentityRow[];
    readonly complete: boolean;
}

// Mutter's current logical-monitor count (Meta.Display
// get_n_monitors, the same bound Shell's LayoutManager loops to),
// or null when unreadable. Indexed display/workspace getters assert
// outside this range, so it is the only licence for an index.
export function provedMonitorCount(display: DisplayLike): number | null {
    try {
        if (typeof display.get_n_monitors !== "function") {
            return null;
        }
        const count = display.get_n_monitors();
        return typeof count === "number" && Number.isSafeInteger(count) && count >= 0 ? count : null;
    } catch (error) {
        void error;
        return null;
    }
}

export function buildOutputRows(
    host: ShellHost,
    displayConfig: DisplayConfigState,
    activeWorkspace: WorkspaceLike | null,
): OutputRowsResult {
    const rows: OutputIdentityRow[] = [];
    let complete = true;
    const monitorCount = host.layoutMonitors.length;
    if (monitorCount === 0 || monitorCount > MAX_SCREENS) {
        return { rows: [], complete: false };
    }
    const configRows = displayConfig.kind === "ready" ? displayConfig.rows : [];
    // Join by the proved monitorIndex only: a config row whose index is
    // null (connector not found in the monitor manager) never guesses
    // a position, and array order in the config reply is irrelevant.
    for (let index = 0; index < monitorCount; index += 1) {
        const configRow = configRows.find((r) => r.monitorIndex === index);
        const connector = configRow?.connector ?? null;
        const out = outputIdForConnector(connector, index);
        let work: { x: number; y: number; w: number; h: number } | null = null;
        if (activeWorkspace !== null) {
            work = readWorkArea(activeWorkspace, index);
        }
        const full = readGeometry(host.display, index);
        let scale: number | null = null;
        try {
            const s = host.display.get_monitor_scale(index);
            scale = typeof s === "number" && Number.isFinite(s) && s > 0 ? s : null;
        } catch (error) {
            void error;
            scale = null;
        }
        // Screen-fact readability (full/work/scale) never poisons
        // inventory completeness: an unreadable geometry pair or a
        // null scale rides on the identified row itself (per-screen
        // complete=false, resp. decoder-held null scale) so core
        // holds only that output while the window inventory stays
        // complete. Identity ambiguity below (colliding tokens) and
        // an unusable monitor count still fail completeness.
        const row: OutputIdentityRow = {
            out,
            connector: boundedIdentityText(connector),
            manufacturer: boundedIdentityText(configRow?.manufacturer ?? null),
            model: boundedIdentityText(configRow?.model ?? null),
            serial: boundedIdentityText(configRow?.serial ?? null),
            full,
            work,
            scale,
            monitorIndex: index,
        };
        rows.push(row);
    }
    // Hold every token minted more than once (lossy sanitisation):
    // ambiguous rows leave this capture so neither monitor silently
    // inherits the other's stable ID; windows join by monitorIndex,
    // so unrelated rows are unaffected. Reversible next capture.
    const seen = new Set<string>();
    const dupes = new Set<string>();
    for (const row of rows) {
        if (seen.has(row.out)) {
            dupes.add(row.out);
        } else {
            seen.add(row.out);
        }
    }
    if (dupes.size === 0) {
        return { rows, complete };
    }
    let write = 0;
    for (let read = 0; read < rows.length; read += 1) {
        const row = rows[read];
        if (row !== undefined && !dupes.has(row.out)) {
            rows[write] = row;
            write += 1;
        }
    }
    rows.length = write;
    return { rows, complete: false };
}

export function captureObservation(
    host: ShellHost,
    scope: readonly string[],
    displayConfig: DisplayConfigState,
    windowsForCapture?: readonly WindowLike[],
): ObserveSnapshot | null {
    const display = host.display;
    // Hotplug internal phase: Mutter has already replaced its
    // logical monitors (and rewritten window monitors) but Shell's
    // LayoutManager still lists the old roster until the public
    // monitors-changed lands right behind it. Any capture started
    // here either reads indexes outside Mutter's current range
    // (disconnect) or cannot encode against the stale roster
    // (reconnect), so hold it: the imminent monitors-changed
    // retires authority and its DisplayConfig finish re-drives a
    // fresh capture, losing nothing. Equal counts (scale/primary
    // changes, ordinary moves) never hold.
    const provedCount = provedMonitorCount(display);
    if (provedCount !== null && provedCount !== host.layoutMonitors.length) {
        return null;
    }
    const primaryOnly = host.workspacesOnlyOnPrimary === true;
    const ownedMode = host.ownedMode === true;
    let primaryMonitorIndex = -1;
    if (primaryOnly) {
        try {
            const p = display.get_primary_monitor();
            primaryMonitorIndex = typeof p === "number" && Number.isSafeInteger(p) && p >= 0 ? p : -1;
        } catch (error) {
            void error;
            primaryMonitorIndex = -1;
        }
    }
    let manager: WorkspaceManagerLike | null = null;
    try {
        manager = display.get_workspace_manager();
    } catch (error) {
        void error;
        return null;
    }
    if (manager === null || manager === undefined) {
        return null;
    }
    // Enumerate the current roster first: membership in this fresh
    // list is the only license to call any workspace method below, and
    // lifetime ids are minted for exactly these objects.
    let enumerated: ReadonlyArray<WorkspaceLike> | null;
    try {
        enumerated = host.currentWorkspaces();
    } catch (error) {
        void error;
        return null;
    }
    if (!Array.isArray(enumerated)) {
        return null;
    }
    const workspaceCount = enumerated.length;
    const orderedNativeIds: string[] = [];
    for (const ws of enumerated) {
        if (orderedNativeIds.length >= MAX_WORKSPACES_PER_OUTPUT) {
            break;
        }
        orderedNativeIds.push(host.workspaceIdOf(ws));
    }
    let activeWorkspace: WorkspaceLike | null = null;
    try {
        activeWorkspace = manager.get_active_workspace();
    } catch (error) {
        void error;
        activeWorkspace = null;
    }
    // Only a roster-proven active workspace may be read for work
    // areas; an unproven one fails closed to a null work area.
    const provenActive = workspaceLivenessOk(activeWorkspace, enumerated) ? activeWorkspace : null;
    const activeNative = provenActive !== null ? host.workspaceIdOf(provenActive) : "";

    // Native rosters per output: live order + active current + occupancy.
    const nativeFacts: NativeWorkspaceFact[] = [];
    const outputRowsResult = buildOutputRows(host, displayConfig, provenActive);
    const outputs = outputRowsResult.rows;
    let complete = outputRowsResult.complete && displayConfig.kind === "ready";
    if (orderedNativeIds.length !== workspaceCount) {
        complete = false;
    }
    if (orderedNativeIds.length === 0 && workspaceCount > 0) {
        complete = false;
    }
    if (activeNative === "" && workspaceCount > 0) {
        complete = false;
    }

    let allWindows: readonly WindowLike[];
    try {
        allWindows = windowsForCapture ?? display.list_all_windows();
    } catch (error) {
        void error;
        return null;
    }
    if (!Array.isArray(allWindows)) {
        return null;
    }

    const scoped = scope.length > 0;
    const windows: ObservedWindowFact[] = [];
    let focusedGlobal = "";
    let foregroundKnown = false;
    if (!scoped) {
        try {
            const focusWin = display.get_focus_window();
            if (focusWin !== null && focusWin !== undefined && windowLivenessOk(focusWin)) {
                const id = stableSequenceId(focusWin);
                if (id !== null) {
                    focusedGlobal = id;
                    foregroundKnown = true;
                }
            } else if (focusWin === null || focusWin === undefined) {
                focusedGlobal = "";
                foregroundKnown = true;
            }
        } catch (error) {
            void error;
            focusedGlobal = "";
            foregroundKnown = false;
        }
    }

    let truncated = false;
    for (const win of allWindows) {
        if (windows.length >= MAX_WINDOWS) {
            truncated = true;
            break;
        }
        if (!windowLivenessOk(win)) {
            complete = false;
            continue;
        }
        // Candidate boundary before any app-id or identity read
        // (KWin parity): a readable non-candidate is excluded
        // outright, so its (often absent) app id can never hold a
        // scoped capture; an unreadable type proves nothing, so
        // it holds the inventory incomplete.
        const kind = windowTypeFor(win);
        if (kind.candidate === false) {
            continue;
        }
        if (kind.candidate === null) {
            complete = false;
            continue;
        }
        if (scoped) {
            // Only a candidate reaches the app-id read. A throwing
            // read yielded no proof, so hold the inventory
            // incomplete rather than silently omitting a possibly
            // in-scope window from a complete report (core would
            // read the omission as a departure and abandon its
            // bindings). A clean read with no id, or a positive
            // id outside scope, proves out of scope and skips.
            const read = scopedAppIdRead(win);
            if (read.unreadable) {
                complete = false;
                continue;
            }
            if (read.appId === null || provenExcludedWindow(true, read.appId, scope)) {
                continue;
            }
        }
        const id = stableSequenceId(win);
        if (id === null) {
            complete = false;
            continue;
        }
        const rect = readFrameRect(win);
        if (rect === null) {
            complete = false;
            continue;
        }
        let monitorIndex: number | null = null;
        try {
            monitorIndex = win.get_monitor();
        } catch (error) {
            void error;
            monitorIndex = null;
        }
        // Join by the proved monitorIndex, never by position in the
        // outputs array: held (colliding) or absent rows must not
        // shift a later monitor's windows onto an earlier output.
        const outputRow = monitorIndex !== null
            ? outputs.find((r) => r.monitorIndex === monitorIndex)
            : undefined;
        // An unproved monitor (-1 during hotplug churn, a held
        // colliding output, or an index with no output row) holds
        // only this row: "" is not an opaque Id, so emitting it would
        // refuse the whole report. Genuinely unreadable state is
        // held, never guessed.
        if (outputRow === undefined) {
            complete = false;
            continue;
        }
        const out = outputRow.out;
        let ws: WorkspaceLike | null = null;
        try {
            ws = win.get_workspace();
        } catch (error) {
            void error;
            ws = null;
        }
        const nativeWs = workspaceLivenessOk(ws, enumerated) && ws !== null ? host.workspaceIdOf(ws) : null;
        if (nativeWs === null) {
            complete = false;
        }
        let minimized: boolean;
        let fullScreen = false;
        let fullScreenable: boolean | null = null;
        let alwaysOnAll: boolean | null = false;
        let above = false;
        try {
            minimized = win.minimized;
            fullScreen = win.is_fullscreen() === true;
            fullScreenable = true;
            alwaysOnAll = nativeStickyOf(win, primaryOnly, monitorIndex === primaryMonitorIndex);
            above = win.is_above() === true;
        } catch (error) {
            void error;
            complete = false;
            continue;
        }
        let transient = false;
        let transientFor: string | null = null;
        try {
            const owner = readTransientFor(win, host.isWindowClosed);
            transient = owner !== null && owner !== undefined;
            if (transient && owner !== TRANSIENT_OWNER_CLOSED) {
                transientFor = stableSequenceId(owner as WindowLike);
            }
        } catch (error) {
            void error;
            transient = false;
        }
        let below: boolean | null = null;
        try {
            if (typeof win.is_below === "function") {
                below = win.is_below() === true;
            }
        } catch (error) {
            void error;
            below = null;
        }
        let title: string | null = null;
        try {
            title = boundedMetadataText(safeText(win.get_title()));
        } catch (error) {
            void error;
            title = null;
        }
        // Required v4 booleans ride real reads only: hidden from
        // is_hidden() then off-workspace normalised (see
        // normalizedHiddenOf), resizable from allows_resize(),
        // wantsInput from the window type. An unreadable required
        // fact holds the row (complete=false) instead of inventing
        // a value.
        const switchingOutput = !primaryOnly
            || (primaryMonitorIndex >= 0 && monitorIndex === primaryMonitorIndex);
        const rawHidden = readRawHidden(win);
        const hidden = normalizedHiddenOf(
            win, rawHidden, minimized, alwaysOnAll, switchingOutput, nativeWs, activeNative,
        );
        // Hidden-by-us separation (stage 4 readback): a throwing or
        // absent hook reads as not suppressed, never as hidden.
        let suppressedByUs = false;
        if (host.isSuppressedByUs !== undefined) {
            try {
                suppressedByUs = host.isSuppressedByUs(win) === true;
            } catch (error) {
                void error;
                suppressedByUs = false;
            }
        }
        // First-admission seed (owned mode): the live native
        // workspace index on a switching output only - never a
        // primary-only secondary (no native history there; it
        // joins the current view) and never a sticky window
        // (core would drop the seed anyway). Unreadable index
        // rides null; core decides adoption. Eligibility is
        // first-start only: windows created after owned mode was
        // armed ride null so core homes them to the current view
        // instead of the always-active native index (section 4).
        let homeSeed: number | null = null;
        if (switchingOutput && alwaysOnAll === false
            && !(primaryOnly && monitorIndex !== primaryMonitorIndex)
            && ws !== null && workspaceLivenessOk(ws, enumerated)
            && typeof ws.index === "function") {
            try {
                const index = ws.index();
                homeSeed = Number.isInteger(index) && index >= 0 ? index : null;
            } catch (error) {
                void error;
                homeSeed = null;
            }
            if (homeSeed !== null && host.homeSeedEligible !== undefined) {
                try {
                    if (host.homeSeedEligible(win) !== true) {
                        homeSeed = null;
                    }
                } catch (error) {
                    void error;
                    homeSeed = null;
                }
            }
        }
        let resizable: boolean | null = null;
        try {
            resizable = typeof win.allows_resize === "function" ? win.allows_resize() === true : null;
        } catch (error) {
            void error;
            resizable = null;
        }
        // One flags sample drives both facts (readMaximized is
        // exactly this derivation over readMaximizedFlags): a
        // second native read could disagree with the first and
        // costs a probe per window per capture. Null stays null
        // and holds the row below, as before.
        const maximizeFlags = readMaximizedFlags(win);
        const maximized = maximizeFlags === null ? null : maximizeFlags !== 0;
        if (hidden === null || kind.wantsInput === null || maximizeFlags === null) {
            complete = false;
            continue;
        }
        // Deferred-show candidate from facts already read above:
        // raw-hidden, not minimized, on the active switching
        // workspace or a proved static secondary (primary known,
        // alwaysOnAll !== false - null there is effective-true by
        // nativeStickyOf), showing on its workspace. The showing
        // predicate is read only for rows matching every other
        // fact, so the common path allocates and reads nothing
        // extra. The capture lane gates on this after enumeration.
        if (host.onDeferredShowCandidate !== undefined && !suppressedByUs && rawHidden === true && minimized === false
            && nativeWs !== null && activeNative !== ""
            && ((switchingOutput && nativeWs === activeNative)
                || (primaryOnly && primaryMonitorIndex >= 0 && monitorIndex !== primaryMonitorIndex && alwaysOnAll !== false))) {
            try {
                if (typeof win.showing_on_its_workspace === "function" && win.showing_on_its_workspace() === true) {
                    // Static-secondary placements omit nativeWs:
                    // a sticky window's home read names the active
                    // primary workspace, so carrying it would mint
                    // a fresh placement (and repark a consumed
                    // genuine hide) on every primary switch. The
                    // monitor alone is the static placement.
                    host.onDeferredShowCandidate(
                        id,
                        switchingOutput && nativeWs === activeNative ? `${nativeWs}@${monitorIndex}` : `@${monitorIndex}`,
                    );
                }
            } catch (error) {
                void error;
            }
        }
        if (host.onDeferredShowCandidateClear !== undefined && rawHidden === false) {
            host.onDeferredShowCandidateClear(id);
        }
        // Ambiguous sticky rides as an explicit null (never coerced
        // false). Completeness is inventory completeness (identity,
        // home, roster all proved by the row above), so a null
        // classification does not force complete=false; inventory
        // guards still circuit on real home/roster/scope gaps, and
        // the apply sticky fence holds null-observed rows silently.
        windows.push({
            win: id,
            out,
            rect,
            nativeWs,
            minimized: minimized === true,
            hidden,
            fullScreen,
            fullScreenable,
            maximized,
            maximizeFlags,
            alwaysOnAllWorkspaces: alwaysOnAll,
            above,
            below,
            modal: kind.modal,
            transient,
            transientFor,
            resizable,
            hints: readWindowHints(win),
            title,
            appId: boundedMetadataText(appIdFor(win)),
            windowType: kind.type,
            wantsInput: kind.wantsInput,
            suppressedByUs,
            homeSeed,
        });
    }
    if (truncated) {
        complete = false;
    }

    // Focused lifetime must resolve inside the emitted set. Under
    // scope an in-scope focus is known truthfully (id + known), a
    // foreign focus discloses nothing ("" + unknown), and no focus at
    // all is known-none only when the focus read itself succeeded.
    if (scoped) {
        let inScopeFocus: string | null = null;
        let knownNone = false;
        try {
            const focusWin = display.get_focus_window();
            if (focusWin === null || focusWin === undefined) {
                knownNone = true;
            } else if (windowLivenessOk(focusWin) && windowMatchesScope(focusWin, scope)) {
                inScopeFocus = stableSequenceId(focusWin);
            }
        } catch (error) {
            void error;
        }
        if (inScopeFocus !== null && windows.some((w) => w.win === inScopeFocus)) {
            focusedGlobal = inScopeFocus;
            foregroundKnown = true;
        } else if (knownNone) {
            focusedGlobal = "";
            foregroundKnown = true;
        } else {
            focusedGlobal = "";
            foregroundKnown = false;
        }
    } else if (focusedGlobal !== "" && !windows.some((w) => w.win === focusedGlobal)) {
        focusedGlobal = "";
        foregroundKnown = false;
    }

    const currentNative = activeNative;
    for (const row of outputs) {
        if (primaryOnly && row.monitorIndex !== primaryMonitorIndex) {
            // Static secondary projection: Mutter has no per-secondary
            // roster or current under workspaces-only-on-primary, so
            // the only proved native surface is the set of roster-
            // proven homes actually observed on this output. A
            // complete unscoped singleton binds the core's one logical
            // workspace; anything else stays unbound (never the
            // global roster repeated, which the core would adopt as
            // outside desktops on a non-authoritative output, and
            // never a singleton guessed from a partial capture).
            const distinct: string[] = [];
            for (const w of windows) {
                if (w.out === row.out && w.nativeWs !== null && !distinct.includes(w.nativeWs)) {
                    distinct.push(w.nativeWs);
                }
            }
            // Owned mode emits no occupancy rows: the owned
            // report discards this array outright, and every
            // other owned consumer reads only order/current
            // (proof roster, hidden-workspace and preview
            // derivations). Native/scoped rows stay exact.
            const occupancy = ownedMode ? [] : distinct.map((native) => {
                let count: number | null = null;
                if (!scoped) {
                    count = 0;
                    for (const w of windows) {
                        if (w.nativeWs === native && w.out === row.out) {
                            count += 1;
                        }
                    }
                }
                return { native, count };
            });
            const singleton = complete && !scoped && distinct.length === 1 ? distinct[0] as string : "";
            nativeFacts.push({
                out: row.out,
                order: distinct,
                current: singleton,
                occupancy,
            });
            continue;
        }
        const occupancy = ownedMode ? [] : orderedNativeIds.map((native) => {
            let count: number | null = 0;
            if (!scoped) {
                count = 0;
                for (const w of windows) {
                    if (w.nativeWs === native && w.out === row.out) {
                        count += 1;
                    }
                }
            } else {
                count = null;
            }
            return { native, count };
        });
        nativeFacts.push({
            out: row.out,
            order: [...orderedNativeIds],
            current: currentNative,
            occupancy,
        });
    }

    return {
        windows,
        native: nativeFacts,
        focusedGlobal,
        foregroundKnown,
        complete,
        workspaceCount,
        primaryOnly,
        displayConfig,
        outputs,
    };
}
