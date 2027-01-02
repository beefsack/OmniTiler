export const TRAY_SCHEMA = 4;
export const MAX_SIGNED_REVISION = 2147483647;
// Join-identity gate: mirrors the tray-bridge contract generation pattern
// ([a-z0-9-]{1,32}). Only locally owned generations matching this pattern
// are carried in diagnostics; anything else is omitted, never echoed.
const GENERATION_PATTERN = /^[a-z0-9-]{1,32}$/;

// Event-driven tray publisher: no timer, no recurring publication. The
// snapshot is sent at start, on enabled/workspace state changes, and on
// explicit resync events only (KWin configChanged from a tray startup
// reconfigure, and planner generation changes). Loss of the KWin owner
// revokes tray state at the endpoint; a replacement tray is seeded by the
// tray-startup reconfigure resync or the next generation bind, never by a
// heartbeat. Resync republishes the identical snapshot at the same
// revision, which the endpoint accepts as an identical replay.
//
// Schema 4 inserts the current output id before the current scope; both
// come from the one active-output read so the endpoint resolves the
// exact pair. Schema 3 appends one string argument: strict JSON `null` before a
// current rendered world exists for the bound broker generation, else the
// menu facts below. The menu revision is the presentation revision of the
// reply those facts came from, retained from the first publication of
// those facts: a later reply carrying identical facts under a newer
// presentation revision republishes nothing, and a resync replay carries
// the retained revision, never the newer one. A broker generation change
// (including the null read between rebind and the next accepted reply)
// always counts as a menu change, fencing rows from the old generation.
export interface TrayMenuWorkspace {
    readonly id: string;
    readonly ordinal: number;
    readonly active: boolean;
    readonly spare: boolean;
    readonly selectable: boolean;
    readonly occupancyUnknown: boolean;
}

export interface TrayMenuOutput {
    readonly key: string;
    readonly origin: readonly [number, number] | null;
    readonly primary: boolean;
    readonly workspaces: readonly TrayMenuWorkspace[];
}

export interface TrayMenuSnapshot {
    readonly generation: string;
    readonly revision: string;
    readonly outputs: readonly TrayMenuOutput[];
}

// Minimal accepted-reply shape the menu facts derive from. The production
// caller passes its accepted WorldReply, which satisfies this structurally.
export interface TrayMenuReplyLike {
    readonly gen: string;
    readonly workspaces: readonly {
        readonly id: string;
        readonly out: string;
        readonly bind: string;
        readonly exist: boolean;
    }[];
    readonly presentation: {
        readonly rev: string;
        readonly pager: readonly {
            readonly out: string;
            readonly workspaces: readonly {
                readonly id: string;
                readonly ordinal: number;
                readonly current: boolean;
                readonly occupied: boolean;
                readonly trailing: boolean;
            }[];
        }[];
    };
}

const MENU_GENERATION_PATTERN = /^[a-z0-9-]{1,64}$/;
const COORDINATE_BOUND = 32768;
// Consumer roster bounds (omnitiler tray_endpoint): the producer fails
// closed to no menu rather than emit a payload the endpoint would refuse
// wholesale. Counts ride the proven world maxima (reply: 16 outputs,
// 1024 workspaces/output) narrowed to the endpoint's roster caps.
const MENU_MAX_OUTPUTS = 16;
const MENU_MAX_WORKSPACES_PER_OUTPUT = 256;
const MENU_OPAQUE_ID_PATTERN = /^[A-Za-z0-9._-]{1,128}$/;

function isCanonicalU64(value: unknown): value is string {
    if (typeof value !== "string" || value.length === 0 || value.length > 20) {
        return false;
    }
    if (value === "0") {
        return true;
    }
    const first = value.charCodeAt(0);
    if (first < 49 || first > 57) {
        return false;
    }
    for (let i = 1; i < value.length; i += 1) {
        const c = value.charCodeAt(i);
        if (c < 48 || c > 57) {
            return false;
        }
    }
    return !(value.length === 20 && value > "18446744073709551615");
}

// Derive the v3 menu payload from an accepted reply. Null unless the reply
// is the current rendered world for the bound broker generation: no reply,
// an unbound or stale generation, or a malformed presentation revision all
// read as no menu (`null` on the wire). Roster, ordinal, trailing, and
// occupancy come from `presentation.pager`; the exact (out, id) binding
// row in `workspaces` decides selectability (bound and existing only - the
// native bind id itself never crosses) and whether occupancy is known (an
// existing exact row: pager occupancy is core-proven from membership).
// `active` is pager `current` - the core accepted logical view - never
// `outputs[].view`, which folds in a pending desired view. Primary is
// always false: KWin exposes no truthful primary (the topology flag is the
// active screen), and cursor/active output never substitute. Origins ride
// the caller-supplied live screen rects; unreadable reads null.
export function trayMenuFromReply(
    reply: TrayMenuReplyLike | null,
    boundGeneration: string | null,
    origins?: ReadonlyMap<string, readonly [number, number] | null>,
): TrayMenuSnapshot | null {
    if (reply === null || boundGeneration === null || boundGeneration === "" || reply.gen !== boundGeneration) {
        return null;
    }
    if (!MENU_GENERATION_PATTERN.test(boundGeneration) || !isCanonicalU64(reply.presentation.rev)) {
        return null;
    }
    if (reply.presentation.pager.length > MENU_MAX_OUTPUTS) {
        return null;
    }
    // One O(W) pass indexing exact (out, id) bindings in nested maps -
    // no string-keyjoining (collision-free) and no per-row scans. A
    // present entry means an existing exact row; `bound` additionally
    // requires a non-empty native bind (the bind value itself never
    // leaves the builder).
    const bindings = new Map<string, Map<string, { bound: boolean }>>();
    for (const row of reply.workspaces) {
        if (row.exist !== true) {
            continue;
        }
        let byId = bindings.get(row.out);
        if (byId === undefined) {
            byId = new Map<string, { bound: boolean }>();
            bindings.set(row.out, byId);
        }
        const prior = byId.get(row.id);
        byId.set(row.id, { bound: (prior?.bound ?? false) || row.bind !== "" });
    }
    const outputs: TrayMenuOutput[] = [];
    const seenKeys = new Set<string>();
    for (const pagerOut of reply.presentation.pager) {
        if (!MENU_OPAQUE_ID_PATTERN.test(pagerOut.out) || seenKeys.has(pagerOut.out) ||
            pagerOut.workspaces.length > MENU_MAX_WORKSPACES_PER_OUTPUT) {
            return null;
        }
        seenKeys.add(pagerOut.out);
        const rawOrigin = origins?.get(pagerOut.out) ?? null;
        const origin: readonly [number, number] | null =
            rawOrigin !== null &&
            Number.isInteger(rawOrigin[0]) && Number.isInteger(rawOrigin[1]) &&
            Math.abs(rawOrigin[0]) <= COORDINATE_BOUND && Math.abs(rawOrigin[1]) <= COORDINATE_BOUND
                ? [rawOrigin[0], rawOrigin[1]]
                : null;
        const workspaces: TrayMenuWorkspace[] = [];
        const seenIds = new Set<string>();
        const seenOrdinals = new Set<number>();
        let activeCount = 0;
        for (const ws of pagerOut.workspaces) {
            if (!MENU_OPAQUE_ID_PATTERN.test(ws.id) || seenIds.has(ws.id) ||
                !Number.isInteger(ws.ordinal) || ws.ordinal < 1 || ws.ordinal > 4294967295 ||
                seenOrdinals.has(ws.ordinal)) {
                return null;
            }
            seenIds.add(ws.id);
            seenOrdinals.add(ws.ordinal);
            if (ws.current === true) {
                activeCount += 1;
                if (activeCount > 1) {
                    return null;
                }
            }
            const binding = bindings.get(pagerOut.out)?.get(ws.id);
            workspaces.push({
                id: ws.id,
                ordinal: ws.ordinal,
                active: ws.current === true,
                spare: ws.trailing === true,
                selectable: binding?.bound ?? false,
                occupancyUnknown: binding === undefined,
            });
        }
        outputs.push({ key: pagerOut.out, origin, primary: false, workspaces });
    }
    return { generation: boundGeneration, revision: reply.presentation.rev, outputs };
}

// One-read workspace state: the entry reads the active output once and
// derives the current scope, tiled, and default flags from that same
// read, so the published output/scope pair can never straddle a switch.
export interface TrayWorkspaceState {
    readonly currentOutput: string;
    readonly currentScope: string;
    readonly tiled: boolean;
    readonly defaultTiled: boolean;
}

export interface TrayPublisherEnvironment {
    readonly isEnabled: () => boolean;
    readonly publishSnapshot: (
        schema: number,
        generation: string,
        revision: number,
        enabled: boolean,
        currentOutput: string,
        currentScope: string,
        tiled: boolean,
        defaultTiled: boolean,
        menuJson: string,
    ) => void;
    readonly createGeneration?: () => string;
    readonly getWorkspaceState?: () => TrayWorkspaceState;
    readonly getMenuSnapshot?: () => TrayMenuSnapshot | null;
    readonly log?: (message: string) => void;
    // Runtime debug-logging gate: routine ok diagnostics (change,
    // send-initiated) stay silent with debug off and build no diagnostic
    // strings; lifecycle started/stopped, send failures, and recovery
    // after a recorded failure always emit. Absent reads as enabled
    // (offline unit doubles keep their full line set); the entry always
    // passes its cached debugLogging predicate.
    readonly isDebugEnabled?: () => boolean;
}

export function processGeneration(): string {
    return `${Date.now().toString(36)}-${Math.floor(Math.random() * 0x100000000).toString(36)}`;
}

const WORKSPACE_STATE_FALLBACK: TrayWorkspaceState = {
    currentOutput: "",
    currentScope: "",
    tiled: true,
    defaultTiled: true,
};

function coerceWorkspaceState(state: TrayWorkspaceState | null | undefined): TrayWorkspaceState {
    if (state === null || state === undefined) {
        return WORKSPACE_STATE_FALLBACK;
    }
    return {
        currentOutput: typeof state.currentOutput === "string" ? state.currentOutput : "",
        currentScope: typeof state.currentScope === "string" ? state.currentScope : "",
        tiled: state.tiled === false ? false : true,
        defaultTiled: state.defaultTiled === false ? false : true,
    };
}

function readWorkspaceState(env: TrayPublisherEnvironment): TrayWorkspaceState {
    try {
        return coerceWorkspaceState(env.getWorkspaceState?.());
    } catch (error) {
        void error;
        return WORKSPACE_STATE_FALLBACK;
    }
}

// The menu read fails closed to no current world: a throwing getter, a
// missing seam, or a structurally unusable snapshot all read as `null` on
// the wire, never as the last retained facts under a new identity claim.
function readMenu(env: TrayPublisherEnvironment): TrayMenuSnapshot | null {
    try {
        const menu = env.getMenuSnapshot?.();
        if (menu === null || menu === undefined) {
            return null;
        }
        if (typeof menu.generation !== "string" || !MENU_GENERATION_PATTERN.test(menu.generation)) {
            return null;
        }
        if (!isCanonicalU64(menu.revision) || !Array.isArray(menu.outputs)) {
            return null;
        }
        return menu;
    } catch (error) {
        void error;
        return null;
    }
}

export class TrayPublisher {
    private generation: string | undefined;
    private revision = 0;
    private enabled = false;
    private currentOutput = "";
    private currentScope = "";
    private tiled = true;
    private defaultTiled = true;
    private started = false;
    private disposed = false;
    // Retained menu wire facts: the JSON last adopted for publication and
    // the (broker generation, outputs) identity it was adopted under.
    // Identical facts keep the retained JSON - and with it the retained
    // presentation revision - even when a newer reply carries the same
    // facts under a newer presentation revision. Undefined facts key means
    // no menu has been read yet; the first read always adopts.
    private menuJson = "null";
    private menuGeneration: string | null = null;
    private menuFactsKey: string | undefined;
    // Last snapshot object returned by the menu seam. Producer snapshots
    // are immutable and memoised at the seam, so an identical reference
    // cannot carry new facts: skip the facts serialisation on the common
    // unchanged-notify path (cursor/drag/frame replies). A fresh object
    // with identical facts still takes the full comparison below.
    private lastMenuRead: TrayMenuSnapshot | null = null;
    private lastMenuReadSet = false;
    // Change-driven bridge failure memory only: the snapshot identity key of
    // the last emitted send failure, or undefined when the last attempt
    // succeeded. Resync failures for an already-reported snapshot stay
    // silent; a new snapshot identity or a recovery success emits. State,
    // publication, and retry-on-next-event behavior are unchanged.
    private lastBridgeFailure: string | undefined;

    constructor(private readonly environment: TrayPublisherEnvironment) {}

    start(): void {
        if (this.started || this.disposed) {
            return;
        }
        this.started = true;
        this.generation = this.environment.createGeneration?.() ?? processGeneration();
        this.enabled = this.environment.isEnabled();
        const workspace = readWorkspaceState(this.environment);
        this.currentOutput = workspace.currentOutput;
        this.currentScope = workspace.currentScope;
        this.tiled = workspace.tiled;
        this.defaultTiled = workspace.defaultTiled;
        this.refreshMenu();
        this.diag("tray", "started", "ok");
        this.publish(true);
    }

    notifyEnabledChanged(enabled: boolean): void {
        if (!this.started || this.disposed || enabled === this.enabled) {
            return;
        }
        this.enabled = enabled;
        this.advanceRevision();
        if (this.debugOn()) {
            this.diag("tray", "enabled-changed", "ok");
        }
        this.publish(true);
    }

    // Workspace menu state changed (scope, tiled, default, or menu facts).
    // Advances the revision and publishes immediately. Ordinary per-reply
    // notification: change-filtered, so steady-state replies - cursor,
    // drag, frame, and fullscreen-game activity included - publish
    // nothing, even when their presentation revision advanced.
    // `fed` is the tuple the caller already built for this applied reply
    // (world-entry's tiling snapshot): using it keeps the production
    // event to the one active-screen read that built it. The getter
    // remains for start/resync, which have no fed tuple.
    notifyWorkspaceChanged(fed?: TrayWorkspaceState): void {
        if (!this.started || this.disposed) {
            return;
        }
        const workspaceChanged = this.refreshWorkspace(fed);
        const menuChanged = this.refreshMenu();
        if (!workspaceChanged && !menuChanged) {
            return;
        }
        this.advanceRevision();
        if (this.debugOn()) {
            this.diag("tray", "workspace-changed", "ok");
        }
        this.publish(true);
    }

    // Explicit resync event (tray startup reconfigure via configChanged, or
    // a changed planner generation): seed a replacement tray by
    // republishing the current snapshot. Drift advances the revision and
    // announces like any state change; an identical snapshot republishes
    // at the same revision silently (endpoint identical replay), with
    // failures change-driven exactly like state-change sends. Never wired
    // to ordinary world replies, which would republish per cursor-driven
    // reply under focus-follows-cursor.
    resync(): void {
        if (!this.started || this.disposed) {
            return;
        }
        const workspaceChanged = this.refreshWorkspace();
        const menuChanged = this.refreshMenu();
        if (workspaceChanged || menuChanged) {
            this.advanceRevision();
            if (this.debugOn()) {
                this.diag("tray", "workspace-changed", "ok");
            }
            this.publish(true);
            return;
        }
        this.publish(false);
    }

    private refreshWorkspace(fed?: TrayWorkspaceState): boolean {
        const workspace = fed !== undefined ? coerceWorkspaceState(fed) : readWorkspaceState(this.environment);
        if (
            workspace.currentOutput === this.currentOutput &&
            workspace.currentScope === this.currentScope &&
            workspace.tiled === this.tiled &&
            workspace.defaultTiled === this.defaultTiled
        ) {
            return false;
        }
        this.currentOutput = workspace.currentOutput;
        this.currentScope = workspace.currentScope;
        this.tiled = workspace.tiled;
        this.defaultTiled = workspace.defaultTiled;
        return true;
    }

    // Adopt the currently read menu facts when they differ from the
    // retained ones under the same broker generation. Presentation
    // revision alone never adopts: identical facts keep the retained JSON
    // (and its original revision) for replay. A generation change - to a
    // new broker generation or to no current world - always adopts, so a
    // rebind fences rows published under the old generation.
    private refreshMenu(): boolean {
        const menu = readMenu(this.environment);
        if (this.lastMenuReadSet && menu === this.lastMenuRead) {
            return false;
        }
        this.lastMenuReadSet = true;
        this.lastMenuRead = menu;
        const generation = menu?.generation ?? null;
        const factsKey = menu === null ? "null" : JSON.stringify(menu.outputs);
        if (this.menuFactsKey !== undefined && generation === this.menuGeneration && factsKey === this.menuFactsKey) {
            return false;
        }
        this.menuGeneration = generation;
        this.menuFactsKey = factsKey;
        this.menuJson = menu === null
            ? "null"
            : JSON.stringify({ generation: menu.generation, revision: menu.revision, outputs: menu.outputs });
        return true;
    }

    private advanceRevision(): void {
        if (this.revision === MAX_SIGNED_REVISION) {
            this.generation = this.environment.createGeneration?.() ?? processGeneration();
            this.revision = 0;
        } else {
            this.revision += 1;
        }
    }

    dispose(): void {
        if (this.disposed) {
            return;
        }
        this.disposed = true;
        this.diag("tray", "stopped", "ok");
    }

    // Bounded best-effort publication diagnostics. Fixed vocabulary only:
    // component=tray, stage=tray|bridge, lifecycle/change/send events,
    // ok/failed outcomes. Only lifecycle transitions (started/stopped,
    // always visible), state-change sends, the first resync failure per
    // snapshot, and resync recovery emit; the change/send-initiated ok
    // lines are debug-gated, failures and recovery are not.
    // Steady-state identical resync sends stay silent. Snapshot transport errors are
    // never logged. Bridge send lines carry the existing-protocol snapshot
    // identity (validated generation token, revision, enabled, tiled,
    // default) so one publication can be joined with the endpoint record;
    // the workspace scope id is never logged. This never implies endpoint
    // acceptance and never claims correlation or request ancestry. Logging
    // never changes behavior: sink failures are swallowed.
    private debugOn(): boolean {
        return this.environment.isDebugEnabled?.() ?? true;
    }

    private diag(comp: "tray" | "bridge", event: string, result: string, detail = ""): void {
        try {
            this.environment.log?.(
                `omnitiler:route-diag component=tray stage=${comp} event=${event} outcome=${result}${detail}`,
            );
        } catch (error) {
            void error;
        }
    }

    // Existing-protocol snapshot identity for bridge send lines. Revision,
    // enabled, tiled, and default are typed values and always safe; the
    // generation token is only carried when it matches the contract pattern,
    // otherwise omitted. The scope id is never carried (native identifier).
    private snapshotDetail(): string {
        const generation = this.generation ?? "";
        const generationPart = GENERATION_PATTERN.test(generation) ? ` generation=${generation}` : "";
        return `${generationPart} revision=${this.revision} enabled=${this.enabled} tiled=${this.tiled} defaultTiled=${this.defaultTiled}`;
    }

    // Internal dedupe key only, never logged. The menu JSON rides the key
    // (never the log) so a failure for one menu payload does not silence a
    // different payload's first failure.
    private failureKey(): string {
        return `${this.generation ?? ""}|${this.revision}|${this.enabled}|${this.currentOutput}|${this.currentScope}|${this.tiled}|${this.defaultTiled}|${this.menuJson}`;
    }

    private publish(announce: boolean): void {
        if (this.generation === undefined) {
            return;
        }
        // Failure key and diagnostic detail build lazily on the paths
        // that emit: with debug off, a successful routine send formats
        // no diagnostic strings at all.
        try {
            this.environment.publishSnapshot(
                TRAY_SCHEMA,
                this.generation,
                this.revision,
                this.enabled,
                this.currentOutput,
                this.currentScope,
                this.tiled,
                this.defaultTiled,
                this.menuJson,
            );
            // Bridge outcome for state-change sends only; identical resync
            // sends stay silent to avoid resync spam, except the recovery
            // that follows a recorded failure. Payload never logged.
            // Fire-and-forget send initiation only: publishSnapshot hands the
            // snapshot to callDBus with no reply, so this record never implies
            // endpoint acceptance.
            if (announce) {
                this.lastBridgeFailure = undefined;
                if (this.debugOn()) {
                    this.diag("bridge", "send-initiated", "ok", this.snapshotDetail());
                }
            } else if (this.lastBridgeFailure !== undefined) {
                // Recovery from a recorded (visible) send failure stays
                // visible with debug off: every visible failure pairs
                // with a visible recovery.
                this.lastBridgeFailure = undefined;
                this.diag("bridge", "send-initiated", "ok", this.snapshotDetail());
            }
        } catch (error) {
            void error;
            if (announce) {
                this.lastBridgeFailure = this.failureKey();
                try {
                    this.diag("bridge", "send-failed", "failed", this.snapshotDetail());
                } catch (ignored) {
                    void ignored;
                }
            } else {
                const key = this.failureKey();
                if (key !== this.lastBridgeFailure) {
                    // First resync failure for this snapshot is visible;
                    // identical repeats stay silent.
                    this.lastBridgeFailure = key;
                    try {
                        this.diag("bridge", "send-failed", "failed", this.snapshotDetail());
                    } catch (ignored) {
                        void ignored;
                    }
                }
            }
        }
    }
}
