// Gated world trace probe: bounded, fail-open diagnostics emitted only in
// trace builds. The inline `typeof __OMNITILER_TRACE__` gate stays at the
// construction site in `world-entry.ts`, so ordinary builds fold the call
// away and never construct this probe; the probe owns all of its trace
// state (pending/sent correlation, gesture-ack and intent metadata, and
// fixture provenance) for exactly one adapter lifetime. The formatters
// and emitters below stay cohesive in this one module: they share the
// attempt snapshot, the trace log sink, and live adapter-state reads
// (`inFlight`, report-attempt accessors), so a separate pure format
// module would need the same shared state threaded through it.
import { connectSignal, readSignal } from "./signal-capability";
import { normalizeNativeId } from "./native-id";
import {
    isCanonicalU64,
    isOpaqueId,
    type WorldFocusFeedback,
    type WorldReply,
    type WorldReplyResult,
    type WorldViewAttempt,
    type WorldVisibilitySample,
} from "../../ts/world-client/src/index";
import type { WorldObservation } from "./world-observe";
import type { CaptureFlight, WorldAdapterState } from "./world-state";
import type { NativeGestureSnapshot } from "./world-gesture";

export type FocusScopeTrace = {
    kind: "view" | "focus";
    out: string;
    ws: string;
    expectedView: string;
    expectedWin: string | null;
    liveView: string | null | undefined;
    homeOut: string | undefined;
    homeWs: string | undefined;
    membership: boolean | undefined;
    refId: string | null | undefined;
    liveId: string | null | undefined;
    viewSignal: string | null;
    activationSignal: string | null;
    invalidBefore: string;
    invalid: string | undefined;
    viewInvalid: boolean | undefined;
    activationMatches: boolean | undefined;
    views: ReadonlyArray<{ out: string; native: string }> | null | undefined;
    activationInvalid: boolean | undefined;
    viewsMatch: boolean | undefined;
    viewCount: number;
    activationCount: number;
    viewProved: boolean;
    activationProved: boolean;
};

export interface TraceObservedWindow { win: string; out: string; ws: string; nativeWs: string | null }
export interface TraceObservation {
    focusedGlobal: string;
    closed: ReadonlyArray<string>;
    screens: ReadonlyArray<{ out: string }>;
    native: ReadonlyArray<{ out: string; current: string; order: string[] }>;
    windowFacts: ReadonlyArray<Pick<WorldObservation["windowFacts"][number], "win" | "desktops" | "onAllDesktops">>;
    domains: ReadonlyArray<{ windows: ReadonlyArray<TraceObservedWindow> }>;
    minimized: ReadonlyArray<TraceObservedWindow>;
}

export type InlineSettlement = {
    clientCmd: string;
    result: WorldReplyResult | null;
    failedKind: string | null;
};

export interface WorldTraceProbe {
    noteFocusScope(exit: FocusScopeTrace): void;
    noteFocusActivation(branch: "own" | "unproved", scope: "view" | "focus" | undefined, serial: number, argc: number, win: string | null): void;
    noteFocusChangesSent(flight: CaptureFlight, replay: boolean): void;
    noteAdded(added: object): void;
    noteDebounceStart(): void;
    noteDebounceFire(): void;
    noteSend(sourceToken: string, observation: TraceObservation | null): void;
    noteReply(sourceToken: string): void;
    // Bounded float/state-target diagnostics (trace builds only): submit
    // records the press/submitted basis per command; the apply pair
    // isolates this flight's per-window core intent, observation facts and
    // newly recorded frame/state attempts so a rapid-toggle run can locate
    // the first per-window divergence instead of aggregate geometry counts.
    // All value formatting/validation lives in the gated implementation;
    // call sites pass raw values only.
    noteTraceCommand(info: {
        op: unknown; clientCmd: unknown; press: unknown; submitted: unknown; focusPress: unknown; rect: unknown;
    }): void;
    noteTraceSent(sourceToken: string, clientCmds: ReadonlyArray<string>): void;
    noteTraceApplyBegin(flight: CaptureFlight): void;
    noteTraceApplied(
        flight: CaptureFlight,
        parsed: WorldReply,
        fresh: WorldObservation,
        takePairs: ReadonlyArray<InlineSettlement>,
    ): void;
    setGeometryFor(
        fresh: WorldObservation,
        base: {
            setGeometry: (ref: object, rect: { x: number; y: number; w: number; h: number }) => boolean;
            readLiveRect: (ref: object) => { x: number; y: number; w: number; h: number } | null;
        },
        sourceToken: string,
    ): (ref: object, rect: { x: number; y: number; w: number; h: number }) => boolean;
    noteSettlementReceipt(parsed: WorldReply): void;
    noteFixtureDescribeReceipt(parsed: WorldReply): void;
    noteFixtureClosedSent(sourceToken: string, gen: string, seq: string, observation: TraceObservation): void;
    noteFixtureArrivalSent(
        sourceToken: string, gen: string, seq: string,
        focus: ReadonlyArray<WorldFocusFeedback>, views: ReadonlyArray<WorldViewAttempt>,
    ): void;
    noteSettlementApplied(parsed: WorldReply): void;
    noteCreationReadback(parsed: WorldReply, op: string | null, ws: string | null, native: string): void;
    noteGestureSettlementDecision(
        path: "discharge" | "in-apply",
        parsed: WorldReply,
        flight: CaptureFlight,
        pending: { instance: string; serial: string; win: string } | null,
        ackPending: { instance: string; serial: string } | null,
        boundGen: string | null,
        adapter: string,
    ): void;
    noteGestureAckArmed(
        ack: { readonly instance: string; readonly serial: string; readonly gen: string },
        parsed: WorldReply,
        matched: { instance: string; serial: string; coreId: string },
    ): void;
    noteGestureAckSend(
        ack: { readonly instance: string; readonly serial: string; readonly gen: string },
        nonce: number,
    ): void;
    noteGestureAckResponse(
        nonce: number,
        status: "fenced" | "unproven" | "retired",
        reason: string,
        ack: { gen: string; instance: string; serial: string } | null,
        parsed: NativeGestureSnapshot | null,
    ): void;
    noteGestureReset(): void;
    noteReplySkipped(stage: string, gen: string, req: string, rev: string, obs: string, reason: string): void;
    noteIntentHeld(
        next: { readonly gen: string; readonly rev: string },
        prev: { readonly gen: string; readonly rev: string } | null,
        parsed: WorldReply,
    ): void;
    noteIntentCleared(
        prev: { readonly gen: string; readonly rev: string } | null,
        stage: "intent-hold" | "intent-persist",
        reason: string,
    ): void;
    noteIntentGateSkipped(
        next: { readonly gen: string; readonly rev: string },
        reason: string,
    ): void;
    stop(): void;
}

export interface WorldTraceProbeDeps {
    readonly log: (message: string) => void;
    readonly state: WorldAdapterState;
    readonly readProp: (value: object, property: string) => unknown;
    readonly activeWindowId: () => string | null;
}

export function createWorldTraceProbe(deps: WorldTraceProbeDeps): WorldTraceProbe {
    const { log, state, readProp, activeWindowId } = deps;
    const tracePending: string[] = [];
    const traceSentBySrc = new Map<string, string[]>();
    const traceRequested = new Map<string, { req: string; ref: object; gen: number; src: string; detach: (() => void) | null }>();
    let traceGeneration = 0;
    const traceEmitPending = (ev: string, extra: string): void => {
        for (const win of [...tracePending]) {
            log(`omnitiler:world:trace win=${win} ev=${ev} t=${Date.now()}${extra}`);
        }
    };
    const traceDetachRequested = (win: string): void => {
        const want = traceRequested.get(win) ?? null;
        if (want === null) {
            return;
        }
        traceRequested.delete(win);
        const done = want.detach;
        want.detach = null;
        if (done !== null) {
            try {
                done();
            } catch (error) {
                void error;
            }
        }
    };
    const traceRememberSent = (src: string, wins: string[]): void => {
        traceSentBySrc.delete(src);
        while (traceSentBySrc.size >= 16) {
            const oldest = traceSentBySrc.keys().next();
            if (oldest.done) {
                break;
            }
            traceSentBySrc.delete(oldest.value as string);
        }
        traceSentBySrc.set(src, wins);
    };
    // Bounded command-subject basis (clientCmd -> press/submitted),
    // filled at submit and consumed at apply. Caps keep rapid spam
    // bounded; eviction drops the oldest unapplied press first.
    const traceCmdSubjects = new Map<string, { op: string; press: string; submitted: string }>();
    // Capture-source batch membership (source -> clientCmds), filled at
    // send and consumed at apply. Bounded like the existing sent map.
    const traceFlightCmds = new Map<string, string[]>();
    // Single global snapshot of the last-diffed attempt rows. Rows
    // carry their own win attribution plus in-row provenance (state
    // rows: the authorizing rev; frame rows: op + attemptMs); the
    // emission label only names the delivery boundary that first
    // observed them - applySrc for rows proven synchronous to one
    // flight's apply, flushSrc for rows first observed at a send-time
    // flush or an apply-begin catch-up. One snapshot (never per-source
    // bases) so every distinct row emits exactly once and is never
    // relabeled under a stale source.
    let traceAttemptSnap: string[] = [];
    // Exact-fixture close provenance (trace only): bounded membership
    // of native ids previously admitted as live in-scope windowFacts
    // on earlier sent captures. The close tracker inventories the
    // whole native world, so a closed id is emitted only when it was
    // positively proven fixture before this capture; unknown ids
    // fail closed (never emitted). FIFO eviction bounds the set.
    const traceFixtureProven = new Set<string>();
    const traceFixtureFocusParents = new Map<string, string>();
    const TRACE_FIXTURE_PROVEN_MAX = 256;
    // Trace value validators mirror the production wire contract
    // (isOpaqueId length and charset for identifiers), never a
    // narrower guess, so dotted, underscored and long source/window
    // ids survive intact instead of collapsing to "-".
    const traceDiagId = (value: unknown): string => (
        isOpaqueId(value) ? value as string : "-"
    );
    const traceLogSafe = (line: string): void => {
        try {
            log(line);
        } catch (error) {
            void error;
        }
    };
    let traceLastRetiredGesture: { gen: string; instance: string; serial: string; coreId: string } | null = null;
    // Bounded explicit correlation storage (avoid WeakMap due to the QV4
    // WeakMap.set crash hazard on asynchronous reply trace paths).
    const traceAckByPending = new Map<string, {
        ackRef: { readonly instance: string; readonly serial: string; readonly gen: string };
        gen: string; req: string; rev: string; obs: string; instance: string; serial: string; coreId: string;
    }>();
    const traceAckCorrelations = new Map<number, {
        gen: string; req: string; rev: string; obs: string; instance: string; serial: string; coreId: string;
    }>();
    const traceIntentMeta = new Map<string, {
        ref: { readonly gen: string; readonly rev: string };
        gen: string; req: string; rev: string; obs: string;
    }>();
    // Canonical broker/reply clock stamps only (rev, nativeInvalid,
    // local watermark, attemptMs share the u64 shape).
    const traceDiagStamp = (value: unknown): string => (
        typeof value === "string" && isCanonicalU64(value) ? value : "-"
    );
    const traceEmitSettlementSnapshot = (phase: "receipt" | "apply", parsed: WorldReply): void => {
        const gen = traceDiagId(parsed.gen);
        const req = traceDiagId(parsed.req);
        const rev = traceDiagId(parsed.rev);
        const obs = traceDiagId(parsed.obs);
        const ev = phase === "receipt" ? "settlement-receipt" : "settlement-applied";
        traceLogSafe(
            `omnitiler:world:trace ev=${ev} gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
            `ops=${parsed.operationSettled.length} switches=${parsed.switchSettled.length} ` +
            `gesture=${parsed.gestureSettled !== null ? "present" : "none"}`,
        );
        if (parsed.gestureSettled !== null) {
            const g = parsed.gestureSettled;
            const assoc = parsed.gestureSettledAssoc;
            traceLogSafe(
                `omnitiler:world:trace ev=settlement-gesture phase=${phase} gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                `id=${traceDiagId(g.id)} committed=${g.committed ? "true" : "false"} ` +
                `assocInstance=${assoc !== null ? traceDiagId(assoc.instance) : "-"} ` +
                `assocSerial=${assoc !== null ? traceDiagId(assoc.serial) : "-"} ` +
                `assocCoreId=${assoc !== null ? traceDiagId(assoc.coreId) : "-"}`,
            );
        }
        for (const row of parsed.operationSettled) {
            traceLogSafe(
                `omnitiler:world:trace ev=settlement-operation phase=${phase} gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                `win=${traceDiagId(row.win)} kind=${traceDiagId(row.kind)} op=${traceDiagId(row.op)} ` +
                `outcome=${traceDiagId(row.outcome)} cause=${traceDiagId(row.cause)}`,
            );
        }
        for (const row of parsed.switchSettled) {
            const shown = row.failed.slice(0, 8).map((w) => traceDiagId(w)).join(",");
            const failedStr = shown !== "" ? shown : "-";
            const omitted = Math.max(0, row.failed.length - 8);
            const base =
                `omnitiler:world:trace ev=settlement-switch phase=${phase} gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                `out=${traceDiagId(row.out)} op=${traceDiagId(row.op)} outcome=${traceDiagId(row.outcome)} ` +
                `focus=${traceDiagId(row.focus)} fallback=${row.fallback ? "true" : "false"} failed=${failedStr}`;
            traceLogSafe(omitted > 0 ? `${base} failedOmitted=${omitted}` : base);
        }
    };
    const traceDiagRect = (value: unknown): string => {
        if (Array.isArray(value) && value.length === 4 &&
            (value as ReadonlyArray<unknown>).every((n) => typeof n === "number" && Number.isInteger(n))) {
            return (value as ReadonlyArray<number>).join(",");
        }
        return "-";
    };
    const traceDiagBool = (value: unknown): string => (
        value === true ? "1" : value === false ? "0" : "-"
    );
    // Closed command/result vocabulary for trace display (open wire
    // strings are never printed raw): unknown or overlong values
    // collapse to "-".
    const traceDiagOp = (value: unknown): string => (
        typeof value === "string" && value.length > 0 && value.length <= 32 &&
        /^[a-z-]+$/.test(value) ? value : "-"
    );
    // Closed scope-authority vocabulary (world-contract "controlled" /
    // "untouched" / "hold"); hold reasons ride traceDiagHold.
    const traceDiagAuth = (value: unknown): string => (
        value === "controlled" || value === "untouched" || value === "hold" ? value : "-"
    );
    // Hold reasons are either none ("", shown as "-") or closed
    // lowercase-hyphen tokens; anything else is not printed.
    const traceDiagHold = (value: unknown): string => (
        value === "" ? "-" : traceDiagOp(value)
    );
    // Closed native-state property vocabulary (world-contract
    // StateAttempt): never print an unrecognized property.
    const traceDiagProperty = (value: unknown): string => (
        value === "fullscreen" || value === "maximized" ||
        value === "sticky" || value === "above" ? value : "-"
    );
    // Canonical broker clock stamps only; foreign or malformed stamps
    // would pass one row off as another, so they collapse to "-".
    const traceDiagAttemptMs = (value: unknown): string => (
        typeof value === "string" && isCanonicalU64(value) ? value : "-"
    );
    // Live window DPI around the write; unreadable rides "-".
    const traceDiagDpi = (value: unknown): string => (
        typeof value === "number" && Number.isInteger(value) ? String(value) : "-"
    );
    // Observe-flight receipt/plan/transfer evidence: sent snapshot at
    // every capture send, fresh readbacks plus reply plan at every
    // accepted apply, sharing only the source token (rev rides apply
    // rows). snap=sent vs snap=fresh vs snap=reply are never merged.
    // Caps ride inline as omit counts. Never logged: titles, app ids,
    // roles, physical metadata, rects. Transfer rows have no
    // source/target arms on the wire (only target out/ws plus
    // cmdSeq): the absence is explicit, never invented.
    const OBSERVE_MAX_SCREENS = 8;
    const OBSERVE_MAX_NATIVE_OUTS = 8;
    const OBSERVE_MAX_ORDER = 8;
    const OBSERVE_MAX_WINS = 16;
    const OBSERVE_MAX_PLAN = 8;
    const OBSERVE_MAX_BINDS = 8;
    const OBSERVE_MAX_XFERS = 8;
    const OBSERVE_MAX_MEMBERS = 8;
    // Closed transfer-kind vocabulary (world-contract window/view/
    // migration); anything else collapses to "-".
    const traceDiagXferKind = (value: unknown): string => (
        value === "window" || value === "view" || value === "migration" ? value : "-"
    );
    const traceEmitFixtureDescribeReceipt = (parsed: WorldReply): void => {
        try {
            const gen = traceDiagId(parsed.gen);
            const req = traceDiagId(parsed.req);
            const rev = traceDiagStamp(parsed.rev);
            const obs = traceDiagStamp(parsed.obs);

            const wsModeByKey = new Map<string, string>();
            for (const ws of parsed.workspaces) {
                wsModeByKey.set(
                    `${ws.out}\u0000${ws.id}`,
                    ws.mode === "tiled" || ws.mode === "floating" ? ws.mode : "-",
                );
            }

            const xfersByWin = new Map<string, WorldReply["transfers"]>();
            for (const t of parsed.transfers) {
                if (t.win !== "") {
                    const list = xfersByWin.get(t.win);
                    if (list !== undefined) {
                        list.push(t);
                    } else {
                        xfersByWin.set(t.win, [t]);
                    }
                }
            }

            let frameOps = 0;
            let autoClears = 0;
            let stateTargets = 0;
            let aboveTargets = 0;
            const pendingWins: WorldReply["windows"] = [];
            const idleWins: WorldReply["windows"] = [];
            for (const w of parsed.windows) {
                const hasFrameOp = w.frame_op !== "";
                const hasAutoClear = w.state.some((s) => s.automaticClear === true);
                const hasState = w.state.length > 0;
                if (hasFrameOp) {
                    frameOps += 1;
                }
                if (hasAutoClear) {
                    autoClears += 1;
                }
                if (hasState) {
                    stateTargets += w.state.length;
                    for (const s of w.state) {
                        if (s.property === "above") {
                            aboveTargets += 1;
                        }
                    }
                }
                const winXfers = xfersByWin.get(w.win);
                if (hasFrameOp || hasAutoClear || hasState || w.cmdSeq !== null || (winXfers !== undefined && winXfers.length > 0)) {
                    pendingWins.push(w);
                } else {
                    idleWins.push(w);
                }
            }

            const focusProjected = parsed.focusRequest !== null ? 1 : 0;
            const dragProjected = parsed.dragPreview !== null ? 1 : 0;
            const projectedTargets =
                frameOps +
                autoClears +
                stateTargets +
                parsed.transfers.length +
                parsed.nativeCreations.length +
                focusProjected +
                dragProjected;

            const shownWindows = pendingWins.length >= OBSERVE_MAX_WINS
                ? pendingWins.slice(0, OBSERVE_MAX_WINS)
                : pendingWins.concat(idleWins.slice(0, OBSERVE_MAX_WINS - pendingWins.length));
            const windowsOmitted = Math.max(0, parsed.windows.length - shownWindows.length);

            traceLogSafe(
                `omnitiler:world:trace ev=describe-receipt gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                `ready=${traceDiagBool(parsed.ready)} consumed=${traceDiagBool(parsed.consumed)} ` +
                `windows=${parsed.windows.length} shownWindows=${shownWindows.length} windowsOmitted=${windowsOmitted} ` +
                `intentDesired=${parsed.intentDesired.length} ` +
                `projectedTargets=${projectedTargets} frameOps=${frameOps} autoClears=${autoClears} ` +
                `stateTargets=${stateTargets} aboveTargets=${aboveTargets} ` +
                `transfers=${parsed.transfers.length} creations=${parsed.nativeCreations.length} ` +
                `focusReq=${focusProjected} dragPreview=${dragProjected} ` +
                `switchPending=absent gesturePending=absent ` +
                `settledOps=${parsed.operationSettled.length} settledSwitches=${parsed.switchSettled.length} ` +
                `settledGesture=${parsed.gestureSettled !== null ? 1 : 0}`,
            );

            for (const w of shownWindows) {
                const wsMode = wsModeByKey.get(`${w.out}\u0000${w.ws}`) ?? "-";
                const stateOpsStr = w.state.length === 0
                    ? "-"
                    : w.state.map((s) => (
                        `${traceDiagProperty(s.property)}=${traceDiagBool(s.value)}` +
                        `@${traceDiagAuth(s.auth)}:${traceDiagHold(s.reason)}` +
                        `#${s.cmdSeq !== null ? traceDiagStamp(s.cmdSeq) : "-"}`
                    )).join(",");
                const winXfers = xfersByWin.get(w.win);
                const xferOpsStr = winXfers === undefined || winXfers.length === 0
                    ? "-"
                    : winXfers.slice(0, OBSERVE_MAX_XFERS).map((t) => (
                        `${traceDiagXferKind(t.kind)}:${traceDiagId(t.op)}:${t.held ? "held" : "active"}#${t.cmdSeq !== null ? traceDiagStamp(t.cmdSeq) : "-"}`
                    )).join(",");
                traceLogSafe(
                    `omnitiler:world:trace ev=describe-window gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                    `win=${traceDiagId(w.win)} floating=${traceDiagBool(w.floating)} ` +
                    `floatOrigin=${w.float_origin === "capacity" ? "capacity" : "-"} ` +
                    `wsMode=${wsMode} out=${traceDiagId(w.out)} ws=${traceDiagId(w.ws)} ` +
                    `frame=${traceDiagRect(w.frame)} alloc=${traceDiagRect(w.alloc)} ` +
                    `frameAuth=${traceDiagAuth(w.frame_auth)} frameHold=${traceDiagHold(w.frame_hold)} ` +
                    `memberAuth=${traceDiagAuth(w.member_auth)} memberHold=${traceDiagHold(w.member_hold)} ` +
                    `frameOp=${w.frame_op !== "" ? traceDiagId(w.frame_op) : "-"} ` +
                    `autoClear=${w.state.some((s) => s.automaticClear === true) ? "1" : "-"} ` +
                    `cmdSeq=${w.cmdSeq !== null ? traceDiagStamp(w.cmdSeq) : "-"} ` +
                    `stateOps=${stateOpsStr} xferOps=${xferOpsStr}`,
                );
            }

            for (const t of parsed.transfers.slice(0, OBSERVE_MAX_XFERS)) {
                traceLogSafe(
                    `omnitiler:world:trace ev=describe-op lane=transfer gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                    `op=${traceDiagId(t.op)} kind=${traceDiagXferKind(t.kind)} win=${t.win !== "" ? traceDiagId(t.win) : "-"} ` +
                    `out=${traceDiagId(t.out)} ws=${traceDiagId(t.ws)} held=${traceDiagBool(t.held)} ` +
                    `cmdSeq=${t.cmdSeq !== null ? traceDiagStamp(t.cmdSeq) : "-"}`,
                );
            }
            for (const c of parsed.nativeCreations.slice(0, OBSERVE_MAX_XFERS)) {
                traceLogSafe(
                    `omnitiler:world:trace ev=describe-op lane=creation gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                    `op=${traceDiagId(c.op)} out=${traceDiagId(c.out)} ws=${traceDiagId(c.ws)}`,
                );
            }
            if (parsed.focusRequest !== null) {
                const f = parsed.focusRequest;
                traceLogSafe(
                    `omnitiler:world:trace ev=describe-op lane=focus gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                    `op=${traceDiagId(f.id)} target=${f.kind === "window" ? traceDiagId(f.target) : "-"} out=${traceDiagId(f.out)} ws=${traceDiagId(f.ws)} ` +
                    `cmdSeq=${f.cmdSeq !== null ? traceDiagStamp(f.cmdSeq) : "-"} ` +
                    `afterShownOp=${f.afterShown !== null ? traceDiagId(f.afterShown.op) : "-"}`,
                );
            }
            if (parsed.dragPreview !== null) {
                const d = parsed.dragPreview;
                traceLogSafe(
                    `omnitiler:world:trace ev=describe-op lane=drag-preview gen=${gen} req=${req} rev=${rev} obs=${obs} ` +
                    `op=${traceDiagId(d.id)} win=${traceDiagId(d.win)} ` +
                    `domainOut=${traceDiagId(d.domainOut)} domainWs=${traceDiagId(d.domainWs)}`,
                );
            }
        } catch (error) {
            void error;
        }
    };
    // Closed native-setter vocabulary (world-contract FrameSetter);
    // anything else collapses to "-".
    const traceDiagSetter = (value: unknown): string => (
        value === "accepted" || value === "refused" || value === "threw" ? value : "-"
    );
    // Closed membership-ref namespace (world-contract WorldMemberRef
    // kind); the out/ws arms ride traceDiagId.
    const traceDiagMemberRef = (value: unknown): string => {
        if (typeof value !== "object" || value === null) {
            return "-";
        }
        const rec = value as Record<string, unknown>;
        const kind = rec["kind"] === "logical" || rec["kind"] === "native" ?
            (rec["kind"] as string) : "-";
        if (kind === "-") {
            return "-";
        }
        return `${kind}/${traceDiagId(rec["out"])}/${traceDiagId(rec["ws"])}`;
    };
    // Six fields in wire sample order; null stays unknown.
    const traceArrivalSample = (sample: WorldVisibilitySample): string =>
        `${traceDiagStamp(sample.obs)}/${traceDiagBool(sample.lifetimeMatched)}/${traceDiagBool(sample.visible)}/` +
        `${traceDiagBool(sample.suppressionOwned)}/${traceDiagBool(sample.minimized)}/${traceDiagBool(sample.hostHidden)}`;
    // Join sanitized ids with an explicit omission count. Empty reads
    // "-" (never mistaken for one empty id); omission rides `+omit=N`
    // only when nonzero.
    const traceDiagJoinIds = (ids: string[], cap: number): { text: string; omitted: number } => {
        const shown = ids.slice(0, cap);
        const omitted = ids.length - shown.length;
        return { text: shown.length > 0 ? shown.join("|") : "-", omitted };
    };
    // Per-window observed homing: logical out/ws plus the native arm.
    // Single-homed names the sanitized native id; all-desktops reads
    // `all` (never unknown); other multi-homed rides `multi:N`;
    // zero/unknown reads `unknown`.
    const traceDiagObservedWins = (observation: TraceObservation): Array<{ win: string; out: string; ws: string; native: string }> => {
        const rows: Array<{ win: string; out: string; ws: string; native: string }> = [];
        try {
            const desktopsByWin = new Map<string, number>();
            const allByWin = new Set<string>();
            for (const fact of observation.windowFacts) {
                if (typeof fact.win === "string") {
                    const known = desktopsByWin.get(fact.win) ?? 0;
                    const count = Array.isArray(fact.desktops) ? fact.desktops.length : 0;
                    if (count > known) {
                        desktopsByWin.set(fact.win, count);
                    }
                    if (fact.onAllDesktops === true) {
                        allByWin.add(fact.win);
                    }
                }
            }
            const push = (win: string, out: string, ws: string, nativeWs: string | null): void => {
                let native = "unknown";
                if (allByWin.has(win)) {
                    native = "all";
                } else if (typeof nativeWs === "string" && nativeWs !== "") {
                    native = traceDiagId(nativeWs);
                } else {
                    const count = desktopsByWin.get(win) ?? 0;
                    if (count > 1) {
                        native = `multi:${count}`;
                    }
                }
                rows.push({ win: traceDiagId(win), out: traceDiagId(out), ws: traceDiagId(ws), native });
            };
            for (const domain of observation.domains) {
                for (const entry of domain.windows) {
                    push(entry.win, entry.out, entry.ws, entry.nativeWs);
                }
            }
            for (const entry of observation.minimized) {
                push(entry.win, entry.out, entry.ws, entry.nativeWs);
            }
        } catch (error) {
            void error;
        }
        return rows;
    };
    // SENT snapshot receipt, emitted at the send boundary only.
    const traceDiagEmitSent = (observation: TraceObservation, sourceToken: string): void => {
        let watermark = "-";
        try {
            const live = state.inFlight;
            // Sources mint `src-...` (already token-safe), and noteSend
            // receives the tokenized form, so a direct compare binds
            // the live watermark without the later-declared helper.
            if (live !== null && live.source === sourceToken) {
                watermark = traceDiagStamp(live.watermark);
            }
        } catch (error) {
            void error;
        }
        let cmds = 0;
        try {
            cmds = traceFlightCmds.get(sourceToken)?.length ?? 0;
        } catch (error) {
            void error;
        }
        const screens = traceDiagJoinIds(
            observation.screens.map((s) => traceDiagId(s.out)), OBSERVE_MAX_SCREENS,
        );
        const nativeOuts = observation.native.slice(0, OBSERVE_MAX_NATIVE_OUTS);
        const nativeOmit = observation.native.length - nativeOuts.length;
        const nativeParts: string[] = [];
        for (const entry of nativeOuts) {
            const order = traceDiagJoinIds(
                entry.order.map((id) => traceDiagId(id)), OBSERVE_MAX_ORDER,
            );
            nativeParts.push(`${traceDiagId(entry.out)}:cur=${traceDiagId(entry.current)}` +
                `/n=${entry.order.length}:order=${order.text}${order.omitted > 0 ? `+omit=${order.omitted}` : ""}`);
        }
        const wins = traceDiagObservedWins(observation);
        const shownWins = wins.slice(0, OBSERVE_MAX_WINS);
        log(`omnitiler:world:trace ev=observe-sent snap=sent src=${traceDiagId(sourceToken)} ` +
            `nwinv=${watermark} cmds=${cmds} focus=${traceDiagId(observation.focusedGlobal)} ` +
            `screens=${observation.screens.length}:${screens.text}${screens.omitted > 0 ? `+omit=${screens.omitted}` : ""} ` +
            `native=${observation.native.length}:${nativeParts.join("|") === "" ? "-" : nativeParts.join("|")}` +
            `${nativeOmit > 0 ? `+omitOuts=${nativeOmit}` : ""} ` +
            `wins=${shownWins.length}/${wins.length}${wins.length > shownWins.length ? `+omit=${wins.length - shownWins.length}` : ""} t=${Date.now()}`);
        for (const row of shownWins) {
            log(`omnitiler:world:trace ev=observe-sent-win snap=sent src=${traceDiagId(sourceToken)} ` +
                `win=${row.win} out=${row.out} ws=${row.ws} native=${row.native} t=${Date.now()}`);
        }
    };
    // One membership-attempt row; snap names the evidence boundary.
    const traceDiagEmitMember = (
        snap: string, sourceToken: string, rev: string, attempt: {
            op: unknown; win: unknown; out: unknown; ws: unknown;
            disposition: { kind: "called"; setter: unknown } | { kind: "already-at-target" | "refused-before-call" };
            pre: unknown; post: unknown; attemptMs: unknown;
        },
    ): void => {
        const setter = attempt.disposition.kind === "called" ? attempt.disposition.setter : attempt.disposition.kind;
        log(`omnitiler:world:trace ev=member-attempt snap=${snap} src=${traceDiagId(sourceToken)} rev=${traceDiagStamp(rev)} ` +
            `op=${traceDiagId(attempt.op)} win=${traceDiagId(attempt.win)} ` +
            `out=${traceDiagId(attempt.out)} ws=${traceDiagId(attempt.ws)} ` +
            `setter=${traceDiagSetter(setter)} pre=${traceDiagMemberRef(attempt.pre)} ` +
            `post=${traceDiagMemberRef(attempt.post)} attemptMs=${traceDiagStamp(attempt.attemptMs)} t=${Date.now()}`);
    };
    // Fresh receipt plus reply evidence for one accepted apply. Runs
    // for commandless flights too, before the subject early-return.
    const traceDiagEmitObserveApplied = (
        flight: CaptureFlight, parsed: WorldReply, fresh: WorldObservation,
    ): void => {
        const src = traceDiagId(flight.source);
        const rev = traceDiagStamp(parsed.rev);
        const watermark = traceDiagStamp(flight.watermark);
        const replyInvalid = traceDiagStamp(parsed.nativeInvalid);
        let focusPost = "-";
        try {
            focusPost = traceDiagId(activeWindowId());
        } catch (error) {
            void error;
        }
        const wins = traceDiagObservedWins(fresh);
        const shownWins = wins.slice(0, OBSERVE_MAX_WINS);
        log(`omnitiler:world:trace ev=observe-applied snap=fresh src=${src} rev=${rev} ` +
            `nwinv=${watermark} nativeInvalid=${replyInvalid} ` +
            `focusFresh=${traceDiagId(fresh.focusedGlobal)} focusPost=${focusPost} ` +
            `wins=${shownWins.length}/${wins.length}${wins.length > shownWins.length ? `+omit=${wins.length - shownWins.length}` : ""} ` +
            `replyPlans=${parsed.windows.length} replyBinds=${parsed.workspaces.length} replyXfers=${parsed.transfers.length} t=${Date.now()}`);
        for (const row of shownWins) {
            log(`omnitiler:world:trace ev=observe-fresh-win snap=fresh src=${src} rev=${rev} ` +
                `win=${row.win} out=${row.out} ws=${row.ws} native=${row.native} t=${Date.now()}`);
        }
        const plans = parsed.windows.slice(0, OBSERVE_MAX_PLAN);
        for (const row of plans) {
            log(`omnitiler:world:trace ev=observe-plan snap=reply src=${src} rev=${rev} ` +
                `win=${traceDiagId(row.win)} out=${traceDiagId(row.out)} ws=${traceDiagId(row.ws)} ` +
                `member=${traceDiagAuth(row.member_auth)}/${traceDiagHold(row.member_hold)} ` +
                `frame=${traceDiagAuth(row.frame_auth)}/${traceDiagHold(row.frame_hold)} t=${Date.now()}`);
        }
        if (parsed.windows.length > plans.length) {
            log(`omnitiler:world:trace ev=observe-plan snap=reply src=${src} rev=${rev} ` +
                `omit=${parsed.windows.length - plans.length} t=${Date.now()}`);
        }
        const shownPlanKeys = new Set<string>();
        for (const row of parsed.windows.slice(0, OBSERVE_MAX_PLAN)) {
            shownPlanKeys.add(`${row.out}\u0000${row.ws}`);
        }
        for (const transfer of parsed.transfers.slice(0, OBSERVE_MAX_XFERS)) {
            shownPlanKeys.add(`${transfer.out}\u0000${transfer.ws}`);
        }
        const relevantBinds: typeof parsed.workspaces = [];
        const otherBinds: typeof parsed.workspaces = [];
        for (const row of parsed.workspaces) {
            if (shownPlanKeys.has(`${row.out}\u0000${row.id}`)) {
                relevantBinds.push(row);
            } else {
                otherBinds.push(row);
            }
        }
        const binds = [...relevantBinds, ...otherBinds].slice(0, OBSERVE_MAX_BINDS);
        for (const row of binds) {
            const bind = typeof row.bind === "string" && row.bind !== "" ? traceDiagId(row.bind) : "-";
            log(`omnitiler:world:trace ev=observe-bind snap=reply src=${src} rev=${rev} ` +
                `ws=${traceDiagId(row.id)} out=${traceDiagId(row.out)} bind=${bind} t=${Date.now()}`);
        }
        if (parsed.workspaces.length > binds.length) {
            log(`omnitiler:world:trace ev=observe-bind snap=reply src=${src} rev=${rev} ` +
                `omit=${parsed.workspaces.length - binds.length} t=${Date.now()}`);
        }
        const xfers = parsed.transfers.slice(0, OBSERVE_MAX_XFERS);
        for (const transfer of xfers) {
            const cmdSeq = typeof transfer.cmdSeq === "string" && /^[0-9]+$/.test(transfer.cmdSeq) ?
                transfer.cmdSeq : "-";
            const win = transfer.win !== "" ? traceDiagId(transfer.win) : "-";
            log(`omnitiler:world:trace ev=observe-transfer snap=reply src=${src} rev=${rev} ` +
                `op=${traceDiagId(transfer.op)} kind=${traceDiagXferKind(transfer.kind)} win=${win} ` +
                `out=${traceDiagId(transfer.out)} ws=${traceDiagId(transfer.ws)} ` +
                `held=${transfer.held ? "1" : "0"} follow=${transfer.follow ? "1" : "0"} ` +
                `cmdSeq=${cmdSeq} t=${Date.now()}`);
        }
        if (parsed.transfers.length > xfers.length) {
            log(`omnitiler:world:trace ev=observe-transfer snap=reply src=${src} rev=${rev} ` +
                `omit=${parsed.transfers.length - xfers.length} t=${Date.now()}`);
        }
        // Delivered (SENT correlation) plus retained-at-apply rows; the
        // retained set may include unconsumed older rows.
        const sentMembers = flight.delivered.members.slice(0, OBSERVE_MAX_MEMBERS);
        for (const attempt of sentMembers) {
            traceDiagEmitMember("sent", flight.source, parsed.rev, attempt);
        }
        if (flight.delivered.members.length > sentMembers.length) {
            log(`omnitiler:world:trace ev=member-attempt snap=sent src=${src} rev=${rev} ` +
                `omit=${flight.delivered.members.length - sentMembers.length} t=${Date.now()}`);
        }
        let retained: ReturnType<typeof state.memberAttemptsForReport> = [];
        try {
            retained = state.memberAttemptsForReport();
        } catch (error) {
            void error;
        }
        const shownRetained = retained.slice(0, OBSERVE_MAX_MEMBERS);
        for (const attempt of shownRetained) {
            traceDiagEmitMember("apply-retained", flight.source, parsed.rev, attempt);
        }
        if (retained.length > shownRetained.length) {
            log(`omnitiler:world:trace ev=member-attempt snap=apply-retained src=${src} rev=${rev} ` +
                `omit=${retained.length - shownRetained.length} t=${Date.now()}`);
        }
    };
    // Serialize the currently retained frame/state attempt rows.
    // Trace-only and bounded by the existing latest-wins caps.
    const traceDiagCurrentRows = (): string[] => {
        const rows: string[] = [];
        try {
            for (const row of state.framesForReport()) {
                rows.push(JSON.stringify(row));
            }
        } catch (error) {
            void error;
        }
        try {
            for (const row of state.statesForReport()) {
                rows.push(JSON.stringify(row));
            }
        } catch (error) {
            void error;
        }
        return rows;
    };
    // Emit one attempt row. Caller bounds volume and attribution; the
    // label carries the delivery boundary (applySrc/flushSrc).
    const traceDiagEmitAttempt = (label: string, parsedRow: Record<string, unknown>): void => {
        const disposition = parsedRow["disposition"];
        const setter = typeof disposition === "object" && disposition !== null
            && (disposition as Record<string, unknown>)["kind"] === "called"
            ? (disposition as Record<string, unknown>)["setter"]
            : undefined;
        if (typeof parsedRow["target"] === "boolean" || typeof parsedRow["property"] === "string") {
            log(`omnitiler:world:trace ev=state-attempt ${label} win=${traceDiagId(parsedRow["win"])} ` +
                `property=${traceDiagProperty(parsedRow["property"])} target=${traceDiagBool(parsedRow["target"])} ` +
                `rev=${traceDiagId(parsedRow["rev"])} setter=${traceDiagId(setter)} ` +
                `pre=${traceDiagBool(parsedRow["pre"])} post=${traceDiagBool(parsedRow["post"])} ` +
                `attemptMs=${traceDiagAttemptMs(parsedRow["attemptMs"])}`);
        } else {
            const purpose = parsedRow["purpose"];
            const isFloat = typeof purpose === "object" && purpose !== null
                && (purpose as Record<string, unknown>)["kind"] === "float-placement";
            const op = isFloat ? (purpose as Record<string, unknown>)["op"] : undefined;
            const pre = isFloat ? (purpose as Record<string, unknown>)["pre"] : undefined;
            log(`omnitiler:world:trace ev=frame-attempt ${label} win=${traceDiagId(parsedRow["win"])} ` +
                `target=${traceDiagRect(parsedRow["target"])} setter=${traceDiagId(setter)} ` +
                `readback=${traceDiagRect(parsedRow["readback"])} pre=${traceDiagRect(pre)} ` +
                `op=${traceDiagId(op)} attemptMs=${traceDiagAttemptMs(parsedRow["attemptMs"])} ` +
                `dpi=${traceDiagDpi(parsedRow["dpiBefore"])}/${traceDiagDpi(parsedRow["dpiAfter"])}`);
        }
    };
    // Emit rows that are new since the last snapshot, then advance the
    // snapshot to the current rows. The label names the delivery
    // boundary that first observed them (applySrc for rows proven
    // synchronous to one flight's apply, flushSrc for a send-time
    // flush or an apply-begin catch-up) - never an inferred flight of
    // origin. Every distinct row emits exactly once; beyond-cap rows
    // stay swallowed for their epoch (bounded trace volume).
    const traceDiagEmitNewAttempts = (label: string): void => {
        const current = traceDiagCurrentRows();
        const base = new Set(traceAttemptSnap);
        traceAttemptSnap = current;
        let emitted = 0;
        for (const serialized of current) {
            if (emitted >= 32) {
                break;
            }
            if (base.has(serialized)) {
                continue;
            }
            let parsedRow: Record<string, unknown> | null = null;
            try {
                parsedRow = JSON.parse(serialized) as Record<string, unknown>;
            } catch (error) {
                void error;
                continue;
            }
            if (parsedRow === null || typeof parsedRow["win"] !== "string") {
                continue;
            }
            emitted += 1;
            traceDiagEmitAttempt(label, parsedRow);
        }
    };
    const traceDiagEmitApplied = (
        flight: CaptureFlight,
        parsed: WorldReply,
        fresh: WorldObservation,
        takePairs: ReadonlyArray<InlineSettlement>,
    ): void => {
        // Receipt/plan/transfer evidence for every accepted apply,
        // including commandless flights (the subject path below exits
        // ev=no-subject for those).
        traceDiagEmitObserveApplied(flight, parsed, fresh);
        const src = traceDiagId(flight.source);
        const cmds = traceFlightCmds.get(flight.source) ??
            (flight.clientCmd !== null ? [flight.clientCmd] : []);
        // Map each positional outcome back to its local press id.
        // An implicit subject resolves only from its own result.
        const takeByCmd = new Map<string, InlineSettlement>();
        for (const pair of takePairs) {
            takeByCmd.set(pair.clientCmd, pair);
        }
        const subjects: Array<{ op: string; clientCmd: string; win: string; basis: string }> = [];
        const unassigned: Array<{ op: string; clientCmd: string; settlement: InlineSettlement | undefined }> = [];
        const pressCandidates: Array<{ op: string; clientCmd: string; win: string }> = [];
        for (const cmd of cmds.slice(0, 16)) {
            const sub = traceCmdSubjects.get(cmd);
            if (sub === undefined) {
                continue;
            }
            const settlement = takeByCmd.get(cmd);
            const result = settlement?.result ?? null;
            const takeWin = result !== null && typeof result === "object" &&
                typeof (result as unknown as Record<string, unknown>)["win"] === "string" ?
                (result as unknown as Record<string, unknown>)["win"] as string : null;
            // Exact take-resolved acting subject wins over every basis:
            // a changed core focus can move the win away from the press
            // id, so the press id never masquerades as resolved.
            if (takeWin !== null) {
                const op = sub.op !== "unknown" ? sub.op :
                    traceDiagOp((result as unknown as Record<string, unknown>)["op"]);
                subjects.push({ op, clientCmd: cmd, win: takeWin, basis: "take" });
                if (subjects.length >= 8) {
                    break;
                }
                continue;
            }
            // Explicitly submitted subject (keepSubject/Inner bypasses the
            // marker conversion, so press and submitted stay the id).
            // One resolved row per command, even for a repeated win.
            if (sub.submitted !== "" && sub.submitted !== "-" && sub.submitted !== "currentFocus") {
                subjects.push({ op: sub.op, clientCmd: cmd, win: sub.submitted, basis: "submitted" });
                if (subjects.length >= 8) {
                    break;
                }
                continue;
            }
            // Unresolved marker: no exact take win names the acting
            // window. Keep the marker evidence plus the press-window
            // plan/fact pair on an explicitly press-basis row - never a
            // guessed take/submitted resolution.
            unassigned.push({ op: sub.op, clientCmd: cmd, settlement });
            if (unassigned.length >= 8) {
                break;
            }
            if (sub.press !== "" && sub.press !== "-" && sub.press !== "currentFocus" &&
                !subjects.some((s) => s.win === sub.press) &&
                !pressCandidates.some((s) => s.win === sub.press)) {
                pressCandidates.push({ op: sub.op, clientCmd: cmd, win: sub.press });
            }
        }
        for (const press of pressCandidates) {
            if (subjects.length >= 8) {
                break;
            }
            subjects.push({ ...press, basis: "press" });
        }
        let focusApply = "-";
        try {
            focusApply = traceDiagId(activeWindowId());
        } catch (error) {
            void error;
        }
        // Unresolved markers are logged as evidence, never guessed:
        // the take rendering shows the exact same-clientCmd result
        // (pending, or the op/rect/noSpace/kind/outcome/cause the lane
        // actually held, including rejections).
        for (const marker of unassigned) {
            const res = marker.settlement?.result ?? null;
            const failed = marker.settlement?.failedKind ?? null;
            let takeEvidence = "-";
            if (failed !== null) {
                takeEvidence = `rejected@${traceDiagOp(failed)}`;
            } else if (res !== null && typeof res === "object") {
                const rec = res as unknown as Record<string, unknown>;
                takeEvidence = traceDiagOp(rec["op"]);
                if (typeof rec["rect"] !== "undefined") {
                    takeEvidence = `${takeEvidence}@${traceDiagRect(rec["rect"])}`;
                }
                if (typeof rec["noSpace"] === "boolean") {
                    takeEvidence = `${takeEvidence}@noSpace=${rec["noSpace"] ? "1" : "0"}`;
                }
                if (typeof rec["kind"] === "string") {
                    takeEvidence = `${takeEvidence}@${traceDiagOp(rec["kind"])}`;
                }
                if (typeof rec["outcome"] === "string") {
                    takeEvidence = `${takeEvidence}@${traceDiagOp(rec["outcome"])}`;
                }
                if (typeof rec["cause"] === "string") {
                    takeEvidence = `${takeEvidence}@${traceDiagOp(rec["cause"])}`;
                }
            } else {
                takeEvidence = "pending";
            }
            const evidence = failed !== null ? "rejected" : res !== null && typeof res === "object" ?
                traceDiagOp((res as unknown as Record<string, unknown>)["op"]) : "pending";
            log(`omnitiler:world:trace ev=marker-unassigned src=${src} op=${marker.op} ` +
                `clientCmd=${traceDiagId(marker.clientCmd)} result=${evidence} take=${takeEvidence} t=${Date.now()}`);
        }
        if (subjects.length === 0) {
            const named = cmds.slice(0, 16).map((c) => traceDiagId(c)).join("|");
            log(`omnitiler:world:trace ev=no-subject src=${src} cmds=${named === "" ? "-" : named} t=${Date.now()}`);
            return;
        }
        const subjectWins = new Set(subjects.map((s) => s.win));
        // Affected windows come from the accepted plan rows outside
        // the command subjects (e.g. a converging sibling records no
        // attempt when already at its plan, but its plan/live pair
        // still locates the stuck subject by contrast).
        const affected: Array<{ op: string; clientCmd: string; win: string; basis: string }> = [];
        for (const candidate of parsed.windows) {
            if (subjectWins.has(candidate.win) || affected.some((s) => s.win === candidate.win)) {
                continue;
            }
            if (subjects.length + affected.length >= 8) {
                break;
            }
            affected.push({ op: "-", clientCmd: "-", win: candidate.win, basis: "affected" });
        }
        for (const subject of [...subjects, ...affected]) {
            let row: (typeof parsed.windows)[number] | null = null;
            for (const candidate of parsed.windows) {
                if (candidate.win === subject.win) {
                    row = candidate;
                    break;
                }
            }
            const cmdSeq = row !== null && typeof row.cmdSeq === "string" &&
                /^[0-9]+$/.test(row.cmdSeq) ? row.cmdSeq : "-";
            let state = "-";
            if (row !== null && row.state.length > 0) {
                const parts: string[] = [];
                for (const target of row.state.slice(0, 4)) {
                    const auth = typeof target.auth === "string" && /^[a-z-]+$/.test(target.auth) ?
                        target.auth : "?";
                    const seq = typeof target.cmdSeq === "string" && /^[0-9]+$/.test(target.cmdSeq) ?
                        target.cmdSeq : "-";
                    const property = traceDiagProperty(target.property);
                    parts.push(`${property}=${target.value ? "1" : "0"}/${auth}/${seq}`);
                }
                state = parts.join("|");
            }
            let transfers = "-";
            {
                const parts: string[] = [];
                for (const transfer of parsed.transfers) {
                    if (transfer.win !== subject.win) {
                        continue;
                    }
                    const seq = typeof transfer.cmdSeq === "string" && /^[0-9]+$/.test(transfer.cmdSeq) ?
                        transfer.cmdSeq : "-";
                    parts.push(`${traceDiagOp(transfer.op)}:${seq}:${transfer.held ? "1" : "0"}`);
                    if (parts.length >= 4) {
                        break;
                    }
                }
                if (parts.length > 0) {
                    transfers = parts.join("|");
                }
            }
            // Exact same-clientCmd take rendering: only this command's
            // own take result rides its line, op sanitized for display.
            // rect and noSpace ride independently (a toggle-float
            // refusal carries rect null plus noSpace true); rejected
            // kind and directional outcome/cause ride sanitized when
            // present.
            let take = "-";
            {
                const settlement = takeByCmd.get(subject.clientCmd);
                const res = settlement?.result ?? null;
                const failed = settlement?.failedKind ?? null;
                if (failed !== null) {
                    take = `rejected@${traceDiagOp(failed)}`;
                } else if (res !== null && typeof res === "object") {
                    const rec = res as unknown as Record<string, unknown>;
                    take = traceDiagOp(rec["op"]);
                    if (typeof rec["rect"] !== "undefined") {
                        take = `${take}@${traceDiagRect(rec["rect"])}`;
                    }
                    if (typeof rec["noSpace"] === "boolean") {
                        take = `${take}@noSpace=${rec["noSpace"] ? "1" : "0"}`;
                    }
                    if (typeof rec["kind"] === "string") {
                        take = `${take}@${traceDiagOp(rec["kind"])}`;
                    }
                    if (typeof rec["outcome"] === "string") {
                        take = `${take}@${traceDiagOp(rec["outcome"])}`;
                    }
                    if (typeof rec["cause"] === "string") {
                        take = `${take}@${traceDiagOp(rec["cause"])}`;
                    }
                }
            }
            let obs = "obs=-/-/-/- frame=- focused=-";
            for (const domain of fresh.domains) {
                for (const entry of domain.windows) {
                    if (entry.win !== subject.win) {
                        continue;
                    }
                    const rect = entry.rect;
                    const frame = Number.isInteger(rect.x) && Number.isInteger(rect.y) &&
                        Number.isInteger(rect.w) && Number.isInteger(rect.h) ?
                        `${rect.x},${rect.y},${rect.w},${rect.h}` : "-";
                    obs = `obs=${traceDiagBool(entry.floating)}/${traceDiagBool(entry.maximized)}/` +
                        `${traceDiagBool(entry.fullscreen)}/${traceDiagBool(entry.sticky)} ` +
                        `frame=${frame} focused=${domain.focused === subject.win ? "1" : "0"}`;
                    break;
                }
            }
            let fact = "fact=- max=- fs=- desks=- above=- below=-";
            for (const wf of fresh.windowFacts) {
                if (wf.win !== subject.win) {
                    continue;
                }
                const g = wf.frameGeometry;
                const frame = Number.isInteger(g.x) && Number.isInteger(g.y) &&
                    Number.isInteger(g.width) && Number.isInteger(g.height) ?
                    `${g.x},${g.y},${g.width},${g.height}` : "-";
                const desks = `${wf.onAllDesktops ? "1" : "0"}/${wf.desktops.length}`;
                fact = `fact=${frame} max=${Number.isInteger(wf.maximizeMode) ? String(wf.maximizeMode) : "-"} ` +
                    `fs=${traceDiagBool(wf.fullScreen)} desks=${desks} ` +
                    `above=${traceDiagBool(wf.above)} below=${traceDiagBool(wf.below)}`;
                break;
            }
            const core = row === null ? "core=-/-/- frameOp=- autoClear=- cmdSeq=- frameAuth=- frameHold=- memberAuth=- memberHold=-" :
                `core=${traceDiagBool(row.floating)}/${traceDiagRect(row.frame)}/${traceDiagRect(row.alloc)} ` +
                `frameOp=${row.frame_op !== "" ? "1" : "0"} autoClear=${row.state.some((s) => s.automaticClear === true) ? "1" : "0"} ` +
                `cmdSeq=${cmdSeq} frameAuth=${traceDiagAuth(row.frame_auth)} ` +
                `frameHold=${traceDiagHold(row.frame_hold)} memberAuth=${traceDiagAuth(row.member_auth)} ` +
                `memberHold=${traceDiagHold(row.member_hold)}`;
            log(`omnitiler:world:trace ev=subject src=${src} clientCmd=${traceDiagId(subject.clientCmd)} basis=${subject.basis} ` +
                `op=${subject.op} win=${traceDiagId(subject.win)} focusApply=${focusApply} ${core} state=${state} ` +
                `transfers=${transfers} take=${take} ${obs} ${fact} t=${Date.now()}`);
        }
        // Emit rows first observed during this flight's own apply, which
        // the apply-begin catch-up above proves synchronous: only this
        // flight's setters ran since the snapshot advanced.
        traceDiagEmitNewAttempts(`applySrc=${src}`);
    };
    return {
        noteFocusScope: (exit) => {
            const id = traceDiagId;
            const bool = traceDiagBool;
            const match = (actual: string | null | undefined, expected: string | null): string =>
                actual === undefined ? "-" : bool(actual === expected);
            traceLogSafe(`omnitiler:world:trace ev=focus-scope-exit scope=${exit.kind} out=${id(exit.out)} ws=${id(exit.ws)} ` +
                `view=${match(exit.liveView, exit.expectedView)} expectedView=${id(exit.expectedView)} liveView=${id(exit.liveView)} ` +
                `membership=${bool(exit.membership)} homeOut=${id(exit.homeOut)} homeWs=${id(exit.homeWs)} ` +
                `expectedWin=${id(exit.expectedWin)} refMatch=${match(exit.refId, exit.expectedWin)} refId=${id(exit.refId)} ` +
                `liveMatch=${match(exit.liveId, exit.expectedWin)} liveId=${id(exit.liveId)} ` +
                `invalidBefore=${id(exit.invalidBefore)} invalid=${id(exit.invalid)} ` +
                `viewAt=${id(exit.viewSignal)} activationAt=${id(exit.activationSignal)} ` +
                `viewInvalidMatch=${bool(exit.viewInvalid)} activationInvalidMatch=${bool(exit.activationInvalid)} ` +
                `activationMatch=${bool(exit.activationMatches)} viewsReadable=${bool(exit.views === undefined ? undefined : exit.views !== null)} ` +
                `viewsMatch=${bool(exit.viewsMatch)} viewCount=${exit.viewCount} activationCount=${exit.activationCount} ` +
                `viewProved=${bool(exit.viewProved)} activationProved=${bool(exit.activationProved)}`);
            if (exit.viewsMatch === false && exit.views !== null && exit.views !== undefined) {
                for (const view of exit.views) {
                    if (view.native !== exit.expectedView) {
                        traceLogSafe(`omnitiler:world:trace ev=focus-scope-view-mismatch out=${id(view.out)} ` +
                            `expectedView=${id(exit.expectedView)} liveView=${id(view.native)}`);
                    }
                }
            }
        },
        noteFocusActivation: (branch, scope, serial, argc, win) => {
            traceLogSafe(`omnitiler:world:trace ev=focus-activation branch=${branch} scope=${scope ?? "-"} ` +
                `serial=${serial} argc=${argc} win=${traceDiagId(win)}`);
        },
        noteFocusChangesSent: (flight, replay) => {
            const interval = flight.focusChangesCut?.interval;
            const events = interval?.events;
            const source = traceDiagId(flight.source);
            const send = replay ? "replay" : "fresh";
            traceLogSafe(`omnitiler:world:trace ev=focus-changes-sent src=${source} send=${send} ` +
                `nwinv=${traceDiagId(flight.watermark)} interval=${interval === undefined ? "null" : "present"} ` +
                `after=${interval?.after === null ? "null" : traceDiagId(interval?.after)} ` +
                `gap=${traceDiagBool(events === undefined ? undefined : events === null)} ` +
                `count=${events?.length ?? "-"}`);
            if (events != null) {
                events.forEach((event, index) => {
                    const detail = event.kind === "foreground"
                        ? `win=${traceDiagId(event.win)} winNull=${traceDiagBool(event.win === null)}`
                        : `out=${traceDiagId(event.out)} native=${traceDiagId(event.native)}`;
                    traceLogSafe(`omnitiler:world:trace ev=focus-change-sent src=${source} send=${send} ` +
                        `index=${index} kind=${event.kind} ${detail}`);
                });
            }
        },
        noteAdded: (added) => {
            try {
                const id = normalizeNativeId(readProp(added, "internalId"));
                if (id === null) {
                    return;
                }
                if (tracePending.indexOf(id) < 0) {
                    tracePending.push(id);
                    while (tracePending.length > 16) {
                        const evicted = tracePending.shift();
                        if (evicted !== undefined) {
                            traceDetachRequested(evicted);
                        }
                    }
                }
                log(`omnitiler:world:trace win=${id} ev=added t=${Date.now()}`);
            } catch (error) {
                void error;
            }
        },
        noteDebounceStart: () => {
            try {
                traceEmitPending("debounce-start", "");
            } catch (error) {
                void error;
            }
        },
        noteDebounceFire: () => {
            try {
                traceEmitPending("debounce-fire", "");
            } catch (error) {
                void error;
            }
        },
        noteSend: (sourceToken, observation) => {
            try {
                let wins: string[];
                if (observation !== null) {
                    // Actual flight truth: only the pending ids carried
                    // by the transmitted report snapshot correlate to
                    // this source. The retry path reuses the stored
                    // snapshot for its source and never falls back to
                    // live pending.
                    const inReport = new Set<string>();
                    for (const fact of observation.windowFacts) {
                        inReport.add(fact.win);
                    }
                    wins = tracePending.filter((id) => inReport.has(id));
                    traceRememberSent(sourceToken, [...wins]);
                    // SENT-snapshot receipt (never fresh readbacks).
                    traceDiagEmitSent(observation, sourceToken);
                } else {
                    wins = [...(traceSentBySrc.get(sourceToken) ?? [])];
                    log(`omnitiler:world:trace ev=observe-retry src=${traceDiagId(sourceToken)} t=${Date.now()}`);
                }
                for (const win of wins) {
                    log(`omnitiler:world:trace win=${win} ev=send t=${Date.now()} src=${sourceToken}`);
                }
            } catch (error) {
                void error;
            }
        },
        noteReply: (sourceToken) => {
            try {
                // One-shot per flight: only windows in the matching sent
                // snapshot are attributed, never a window added while
                // the flight was outstanding.
                const wins = traceSentBySrc.get(sourceToken) ?? [];
                for (const win of [...wins]) {
                    log(`omnitiler:world:trace win=${win} ev=reply t=${Date.now()} src=${sourceToken}`);
                }
            } catch (error) {
                void error;
            }
        },
        noteTraceCommand: (info) => {
            try {
                const op = typeof info.op === "string" && info.op.length > 0 &&
                    info.op.length <= 32 && /^[a-z-]+$/.test(info.op) ? info.op : "unknown";
                const clientCmd = typeof info.clientCmd === "string" && info.clientCmd.length > 0 &&
                    info.clientCmd.length <= 32 && /^[0-9]+$/.test(info.clientCmd) ? info.clientCmd : "-";
                const press = traceDiagId(info.press);
                const submitted = traceDiagId(info.submitted);
                if (clientCmd !== "-") {
                    traceCmdSubjects.delete(clientCmd);
                    while (traceCmdSubjects.size >= 64) {
                        const oldest = traceCmdSubjects.keys().next();
                        if (oldest.done) {
                            break;
                        }
                        traceCmdSubjects.delete(oldest.value as string);
                    }
                    traceCmdSubjects.set(clientCmd, { op, press, submitted });
                }
                log(`omnitiler:world:trace ev=cmd op=${op} clientCmd=${clientCmd} press=${press} win=${submitted} focusPress=${traceDiagId(info.focusPress)} rect=${traceDiagRect(info.rect)} t=${Date.now()}`);
            } catch (error) {
                void error;
            }
        },
        noteTraceSent: (sourceToken, clientCmds) => {
            try {
                // Flush attempts the previous flights' post-apply
                // executor work recorded after their applied
                // diagnostics (persist-before-write setters run on a
                // later store ack). Rows carry their own win
                // attribution plus in-row provenance; the flushSrc
                // label names this send as the delivery boundary,
                // never an inferred flight of origin. The snapshot
                // advances so later diffs never re-emit them.
                traceDiagEmitNewAttempts(`flushSrc=${traceDiagId(sourceToken)}`);
                traceFlightCmds.delete(sourceToken);
                while (traceFlightCmds.size >= 16) {
                    const oldest = traceFlightCmds.keys().next();
                    if (oldest.done) {
                        break;
                    }
                    traceFlightCmds.delete(oldest.value as string);
                }
                traceFlightCmds.set(sourceToken, [...clientCmds].slice(0, 16));
            } catch (error) {
                void error;
            }
        },
        noteTraceApplyBegin: (flight) => {
            try {
                // Catch up rows that landed after the last flush (late
                // persist acks during take round-trips run between the
                // send and the apply): they are delivered here, labeled
                // by this boundary, so the post-apply diff below only
                // ever sees rows this flight's own setters recorded
                // synchronously.
                traceDiagEmitNewAttempts(`flushSrc=${traceDiagId(flight.source)}`);
            } catch (error) {
                void error;
            }
        },
        noteTraceApplied: (flight, parsed, fresh, takePairs) => {
            try {
                traceDiagEmitApplied(flight, parsed, fresh, takePairs);
            } catch (error) {
                void error;
            } finally {
                try {
                    // Attempt rows are already isolated per delivery
                    // boundary by the single snapshot (begin catch-up
                    // plus this apply's diff), so only the per-flight
                    // command batch needs cleanup here.
                    traceFlightCmds.delete(flight.source);
                } catch (error) {
                    void error;
                }
            }
        },
        setGeometryFor: (fresh, base, sourceToken) => {
            try {
                // Write truth rides the send snapshot: a window added
                // after the flight sent is not yet correlated to this
                // source, so its writes wait for its own flight.
                const snap = traceSentBySrc.get(sourceToken) ?? [];
                const winByRef = new Map<object, string>();
                for (const domain of fresh.domains) {
                    for (const w of domain.windows) {
                        if (!winByRef.has(w.ref)) {
                            winByRef.set(w.ref, w.win);
                        }
                    }
                }
                for (const m of fresh.minimized) {
                    if (!winByRef.has(m.ref)) {
                        winByRef.set(m.ref, m.win);
                    }
                }
                return (ref: object, rect: { x: number; y: number; w: number; h: number }): boolean => {
                    // Armed before the production write so a synchronous
                    // native signal during the setter still finds its
                    // generation. Cleaned below on explicit false or
                    // throw so a refused write never misattributes a
                    // later unrelated frame change.
                    let probeWin: string | null = null;
                    try {
                        const win = winByRef.get(ref) ?? null;
                        if (win !== null && snap.indexOf(win) >= 0) {
                            const req = `${rect.x},${rect.y},${rect.w},${rect.h}`;
                            log(`omnitiler:world:trace win=${win} ev=write t=${Date.now()} src=${sourceToken} req=${req}`);
                            traceGeneration += 1;
                            const gen = traceGeneration;
                            traceDetachRequested(win);
                            while (traceRequested.size >= 16) {
                                const oldest = traceRequested.keys().next();
                                if (oldest.done) {
                                    break;
                                }
                                traceDetachRequested(oldest.value as string);
                            }
                            const entry = { req, ref, gen, src: sourceToken, detach: null as (() => void) | null };
                            entry.detach = connectSignal(readSignal(ref, "frameGeometryChanged"), () => {
                                try {
                                    const want = traceRequested.get(win) ?? null;
                                    if (want === null || want.gen !== gen) {
                                        return;
                                    }
                                    traceRequested.delete(win);
                                    const done = want.detach;
                                    want.detach = null;
                                    if (done !== null) {
                                        done();
                                    }
                                    let seen = "null";
                                    let match = 0;
                                    const live = base.readLiveRect(ref);
                                    if (live !== null) {
                                        seen = `${live.x},${live.y},${live.w},${live.h}`;
                                        match = seen === want.req ? 1 : 0;
                                    }
                                    log(`omnitiler:world:trace win=${win} ev=observed t=${Date.now()} src=${want.src} req=${want.req} seen=${seen} match=${match}`);
                                    const at = tracePending.indexOf(win);
                                    if (at >= 0) {
                                        tracePending.splice(at, 1);
                                    }
                                } catch (error) {
                                    void error;
                                }
                            });
                            // A window without a connectable signal
                            // keeps its write line but holds no pending
                            // expectation: nothing could ever observe it.
                            if (entry.detach !== null) {
                                traceRequested.set(win, entry);
                                probeWin = win;
                            }
                        }
                    } catch (error) {
                        void error;
                    }
                    let outcome: boolean;
                    try {
                        outcome = base.setGeometry(ref, rect);
                    } catch (error) {
                        if (probeWin !== null) {
                            try {
                                traceDetachRequested(probeWin);
                            } catch (cleanup) {
                                void cleanup;
                            }
                        }
                        throw error;
                    }
                    if (!outcome && probeWin !== null) {
                        try {
                            traceDetachRequested(probeWin);
                        } catch (cleanup) {
                            void cleanup;
                        }
                    }
                    return outcome;
                };
            } catch (error) {
                void error;
                return base.setGeometry;
            }
        },
        noteSettlementReceipt: (parsed) => {
            traceEmitSettlementSnapshot("receipt", parsed);
        },
        noteFixtureDescribeReceipt: (parsed) => {
            traceEmitFixtureDescribeReceipt(parsed);
            const focus = parsed.focusRequest;
            if (focus?.afterShown && focus.kind === "window" && traceFixtureProven.has(focus.target)) {
                if (!traceFixtureFocusParents.has(focus.id) && traceFixtureFocusParents.size >= TRACE_FIXTURE_PROVEN_MAX) {
                    const oldest = traceFixtureFocusParents.keys().next();
                    if (!oldest.done) {
                        traceFixtureFocusParents.delete(oldest.value);
                    }
                }
                traceFixtureFocusParents.set(focus.id, focus.afterShown.op);
            }
        },
        noteFixtureClosedSent: (sourceToken, gen, seq, observation) => {
            try {
                // Intersection BEFORE admitting this capture's live
                // facts: only previously proven fixture ids emit.
                // observation.closed is the final serialized lane
                // (the call site runs only after serialization
                // succeeded); no titles or other payload ride here.
                const proven: string[] = [];
                const seen = new Set<string>();
                for (const id of observation.closed) {
                    if (typeof id === "string" && isOpaqueId(id) && traceFixtureProven.has(id) && !seen.has(id)) {
                        seen.add(id);
                        proven.push(traceDiagId(id));
                    }
                }
                traceLogSafe(
                    `omnitiler:world:trace ev=fixture-closed-sent gen=${traceDiagId(gen)} src=${traceDiagId(sourceToken)} seq=${traceDiagStamp(seq)} closed=${proven.length > 0 ? proven.join("|") : "-"}`,
                );
                for (const fact of observation.windowFacts) {
                    const win = fact.win;
                    if (typeof win === "string" && isOpaqueId(win)) {
                        if (!traceFixtureProven.has(win)) {
                            while (traceFixtureProven.size >= TRACE_FIXTURE_PROVEN_MAX) {
                                const oldest = traceFixtureProven.values().next();
                                if (oldest.done) {
                                    break;
                                }
                                traceFixtureProven.delete(oldest.value as string);
                            }
                            traceFixtureProven.add(win);
                        }
                    }
                }
            } catch (error) {
                void error;
            }
        },
        noteFixtureArrivalSent: (source, gen, seq, focus, views) => {
            const capture = `gen=${traceDiagId(gen)} src=${traceDiagId(source)} seq=${traceDiagStamp(seq)}`;
            let remaining = OBSERVE_MAX_MEMBERS;
            for (const f of focus) {
                if (remaining === 0) break;
                if (f.target === null || !traceFixtureProven.has(f.target)) continue;
                remaining--;
                const key = `${capture} id=${traceDiagId(f.id)} op=${traceDiagId(traceFixtureFocusParents.get(f.id))} ` +
                    `target=${traceDiagId(f.target)} issuingRev=${traceDiagStamp(f.rev)}`;
                const pre = f.pre !== null && traceFixtureProven.has(f.pre) ? traceDiagId(f.pre) : "-";
                const post = f.post !== null && traceFixtureProven.has(f.post) ? traceDiagId(f.post) : "-";
                const focusSetter = f.disposition.kind === "called" ? f.disposition.setter : "not-called";
                const focusReason = "reason" in f
                    ? f.reason
                    : f.disposition.reason === "focus-no-reason"
                        ? ""
                        : f.disposition.reason === "focus-foreground-unproven"
                            ? "focus-unproven"
                            : f.disposition.reason.slice(6);
                traceLogSafe(
                    `omnitiler:world:trace ev=fixture-focus-feedback-sent ${key} setter=${focusSetter} ` +
                    `reason=${traceDiagId(focusReason)} pre=${pre} post=${post} ` +
                    `proven=${traceDiagBool(f.foregroundProven)} attemptMs=${traceDiagStamp(f.attemptMs)}`,
                );
                for (const b of f.arrival) {
                    if (remaining === 0) break;
                    if (!traceFixtureProven.has(b.win)) continue;
                    remaining--;
                    const home = b.home === null ? "-" : `${traceDiagId(b.home.out)}/${traceDiagId(b.home.ws)}`;
                    traceLogSafe(
                        `omnitiler:world:trace ev=fixture-arrival-sent ${key} win=${traceDiagId(b.win)} ` +
                        `obs=${traceDiagStamp(b.obs)} before=${traceArrivalSample(b.before)} ` +
                        `home=${home} frame=${traceDiagRect(b.frame)} after=${traceArrivalSample(b.after)}`,
                    );
                }
            }
            // View attempts have no window subject; log only within
            // the exact fixture scope after proving a fixture lifetime.
            if (traceFixtureProven.size > 0) {
                for (const v of views.slice(0, OBSERVE_MAX_MEMBERS)) {
                    traceLogSafe(
                        `omnitiler:world:trace ev=fixture-view-attempt-sent ${capture} op=${traceDiagId(v.op)} ` +
                        `out=${traceDiagId(v.out)} ws=${traceDiagId(v.ws)} setter=${traceDiagSetter(v.disposition.setter)} ` +
                        `pre=${traceDiagMemberRef(v.pre)} post=${traceDiagMemberRef(v.post)} ` +
                        `base=${traceDiagMemberRef(v.base)} attemptMs=${traceDiagStamp(v.attemptMs)}`,
                    );
                }
            }
        },
        noteCreationReadback: (parsed, op, ws, native) => {
            traceLogSafe(
                `omnitiler:world:trace ev=creation-readback gen=${traceDiagId(parsed.gen)} req=${traceDiagId(parsed.req)} ` +
                `rev=${traceDiagStamp(parsed.rev)} obs=${traceDiagStamp(parsed.obs)} op=${traceDiagId(op)} ` +
                `ws=${traceDiagId(ws)} native=${traceDiagId(native)} basis=same-turn`,
            );
        },
        noteSettlementApplied: (parsed) => {
            traceEmitSettlementSnapshot("apply", parsed);
        },
        noteGestureSettlementDecision: (path, parsed, flight, pending, ackPending, boundGen, adapter) => {
            if (parsed.gestureSettled === null && pending === null) {
                return;
            }
            const settled = parsed.gestureSettled;
            const settledAssoc = parsed.gestureSettledAssoc;
            let decision: string;
            let reason: string;
            if (boundGen === null || parsed.gen !== boundGen) {
                decision = "fenced";
                reason = "gen";
            } else if (parsed.adapter !== adapter) {
                decision = "fenced";
                reason = "adapter";
            } else if (parsed.req !== flight.source) {
                decision = "fenced";
                reason = "req";
            } else if (parsed.source !== flight.source) {
                decision = "fenced";
                reason = "source";
            } else if (parsed.nativeInvalid !== flight.watermark) {
                decision = "fenced";
                reason = "nativeInvalid";
            } else if (settled === null) {
                decision = "no-settled";
                reason = "no-settled";
            } else if (pending === null) {
                if (
                    settledAssoc !== null &&
                    traceLastRetiredGesture !== null &&
                    traceLastRetiredGesture.gen === parsed.gen &&
                    traceLastRetiredGesture.instance === settledAssoc.instance &&
                    traceLastRetiredGesture.serial === settledAssoc.serial &&
                    traceLastRetiredGesture.coreId === settledAssoc.coreId &&
                    settled.id === settledAssoc.coreId
                ) {
                    decision = "inert-already-retired";
                    reason = "already-retired";
                } else {
                    decision = "no-pending-head";
                    reason = "no-pending-head";
                }
            } else if (settledAssoc === null) {
                decision = "fenced";
                reason = "missing-association";
            } else if (typeof settled.id !== "string" || settled.id === "" || settled.id !== settledAssoc.coreId) {
                decision = "fenced";
                reason = "coreId";
            } else if (settledAssoc.instance !== pending.instance || settledAssoc.serial !== pending.serial) {
                decision = "fenced";
                reason = "native-identity";
            } else if (ackPending !== null) {
                if (ackPending.instance === pending.instance && ackPending.serial === pending.serial) {
                    decision = "ack-already-underway";
                    reason = "already-underway";
                } else {
                    decision = "fenced";
                    reason = "ack-busy";
                }
            } else {
                decision = "ack-armed";
                reason = "matched";
            }
            const fg = flight.gesture !== null
                ? `${traceDiagId(flight.gesture.instance)}:${traceDiagId(flight.gesture.serial)}:${traceDiagId(flight.gesture.win)}`
                : "null";
            traceLogSafe(
                `omnitiler:world:trace ev=gesture-settlement-decision path=${path} ` +
                `gen=${traceDiagId(parsed.gen)} req=${traceDiagId(parsed.req)} rev=${traceDiagId(parsed.rev)} obs=${traceDiagId(parsed.obs)} ` +
                `decision=${decision} reason=${reason} ` +
                `settledId=${settled !== null ? traceDiagId(settled.id) : "-"} ` +
                `assocInstance=${settledAssoc !== null ? traceDiagId(settledAssoc.instance) : "-"} ` +
                `assocSerial=${settledAssoc !== null ? traceDiagId(settledAssoc.serial) : "-"} ` +
                `assocCoreId=${settledAssoc !== null ? traceDiagId(settledAssoc.coreId) : "-"} ` +
                `pendingInstance=${pending !== null ? traceDiagId(pending.instance) : "-"} ` +
                `pendingSerial=${pending !== null ? traceDiagId(pending.serial) : "-"} ` +
                `pendingWin=${pending !== null ? traceDiagId(pending.win) : "-"} ` +
                `flightGesture=${fg}`,
            );
        },
        noteGestureAckArmed: (ack, parsed, matched) => {
            const key = `${ack.gen}\u0000${ack.instance}\u0000${ack.serial}`;
            traceAckByPending.delete(key);
            while (traceAckByPending.size >= 8) {
                const oldest = traceAckByPending.keys().next();
                if (oldest.done) {
                    break;
                }
                traceAckByPending.delete(oldest.value as string);
            }
            traceAckByPending.set(key, {
                ackRef: ack,
                gen: parsed.gen,
                req: parsed.req,
                rev: parsed.rev,
                obs: parsed.obs,
                instance: matched.instance,
                serial: matched.serial,
                coreId: matched.coreId,
            });
        },
        noteGestureAckSend: (ack, nonce) => {
            const key = `${ack.gen}\u0000${ack.instance}\u0000${ack.serial}`;
            const corr = traceAckByPending.get(key);
            if (corr === undefined || corr.ackRef !== ack) {
                return;
            }
            traceAckCorrelations.delete(nonce);
            while (traceAckCorrelations.size >= 8) {
                const oldest = traceAckCorrelations.keys().next();
                if (oldest.done) {
                    break;
                }
                traceAckCorrelations.delete(oldest.value as number);
            }
            traceAckCorrelations.set(nonce, {
                gen: corr.gen,
                req: corr.req,
                rev: corr.rev,
                obs: corr.obs,
                instance: corr.instance,
                serial: corr.serial,
                coreId: corr.coreId,
            });
        },
        noteGestureAckResponse: (nonce, status, reason, ack, parsed) => {
            const corr = traceAckCorrelations.get(nonce) ?? null;
            if (status === "retired" && ack !== null && corr !== null) {
                traceLastRetiredGesture = {
                    gen: corr.gen,
                    instance: corr.instance,
                    serial: corr.serial,
                    coreId: corr.coreId,
                };
            }
            traceLogSafe(
                `omnitiler:world:trace ev=gesture-ack-response ` +
                `gen=${corr !== null ? traceDiagId(corr.gen) : "-"} ` +
                `req=${corr !== null ? traceDiagId(corr.req) : "-"} ` +
                `rev=${corr !== null ? traceDiagId(corr.rev) : "-"} ` +
                `obs=${corr !== null ? traceDiagId(corr.obs) : "-"} ` +
                `instance=${corr !== null ? traceDiagId(corr.instance) : "-"} ` +
                `serial=${corr !== null ? traceDiagId(corr.serial) : "-"} ` +
                `coreId=${corr !== null ? traceDiagId(corr.coreId) : "-"} ` +
                `status=${status} reason=${reason} ` +
                `nextPhase=${parsed !== null ? traceDiagId(parsed.phase) : "-"} ` +
                `nextInstance=${parsed !== null ? traceDiagId(parsed.instance) : "-"} ` +
                `nextSerial=${parsed !== null ? traceDiagId(parsed.serial) : "-"}`,
            );
        },
        noteGestureReset: () => {
            traceLastRetiredGesture = null;
            traceAckByPending.clear();
            traceAckCorrelations.clear();
            // Fixture provenance never crosses a generation rotation:
            // a new broker lifetime re-proves membership from scratch,
            // so a reused native identity from a dead lifetime can
            // never inherit fixture standing.
            traceFixtureProven.clear();
            traceFixtureFocusParents.clear();
        },
        noteReplySkipped: (stage, gen, req, rev, obs, reason) => {
            traceLogSafe(
                `omnitiler:world:trace ev=reply-skipped stage=${stage} ` +
                `gen=${traceDiagId(gen)} req=${traceDiagId(req)} rev=${traceDiagId(rev)} obs=${traceDiagId(obs)} ` +
                `reason=${reason}`,
            );
        },
        noteIntentHeld: (next, prev, parsed) => {
            if (prev !== null) {
                const prevKey = `${prev.gen}\u0000${prev.rev}`;
                const prevMeta = traceIntentMeta.get(prevKey);
                if (prevMeta !== undefined && prevMeta.ref === prev) {
                    traceLogSafe(
                        `omnitiler:world:trace ev=reply-skipped stage=intent-hold ` +
                        `gen=${traceDiagId(prevMeta.gen)} req=${traceDiagId(prevMeta.req)} ` +
                        `rev=${traceDiagId(prevMeta.rev)} obs=${traceDiagId(prevMeta.obs)} ` +
                        `reason=replaced-by-newer-reply`,
                    );
                    traceIntentMeta.delete(prevKey);
                }
            }
            const nextKey = `${next.gen}\u0000${next.rev}`;
            traceIntentMeta.delete(nextKey);
            while (traceIntentMeta.size >= 8) {
                const oldest = traceIntentMeta.keys().next();
                if (oldest.done) {
                    break;
                }
                traceIntentMeta.delete(oldest.value as string);
            }
            traceIntentMeta.set(nextKey, {
                ref: next,
                gen: parsed.gen,
                req: parsed.req,
                rev: parsed.rev,
                obs: parsed.obs,
            });
        },
        noteIntentCleared: (prev, stage, reason) => {
            if (prev === null) {
                return;
            }
            const prevKey = `${prev.gen}\u0000${prev.rev}`;
            const prevMeta = traceIntentMeta.get(prevKey);
            if (prevMeta === undefined || prevMeta.ref !== prev) {
                return;
            }
            traceIntentMeta.delete(prevKey);
            traceLogSafe(
                `omnitiler:world:trace ev=reply-skipped stage=${stage} ` +
                `gen=${traceDiagId(prevMeta.gen)} req=${traceDiagId(prevMeta.req)} ` +
                `rev=${traceDiagId(prevMeta.rev)} obs=${traceDiagId(prevMeta.obs)} ` +
                `reason=${reason}`,
            );
        },
        noteIntentGateSkipped: (next, reason) => {
            const nextKey = `${next.gen}\u0000${next.rev}`;
            const meta = traceIntentMeta.get(nextKey);
            if (meta === undefined || meta.ref !== next) {
                return;
            }
            traceIntentMeta.delete(nextKey);
            traceLogSafe(
                `omnitiler:world:trace ev=reply-skipped stage=intent-gate ` +
                `gen=${traceDiagId(meta.gen)} req=${traceDiagId(meta.req)} ` +
                `rev=${traceDiagId(meta.rev)} obs=${traceDiagId(meta.obs)} ` +
                `reason=${reason}`,
            );
        },
        stop: () => {
            try {
                for (const win of [...traceRequested.keys()]) {
                    traceDetachRequested(win);
                }
                tracePending.length = 0;
                traceSentBySrc.clear();
                traceCmdSubjects.clear();
                traceFlightCmds.clear();
                traceAttemptSnap = [];
                traceLastRetiredGesture = null;
                traceAckByPending.clear();
                traceAckCorrelations.clear();
                traceIntentMeta.clear();
            } catch (error) {
                void error;
            }
        },
    };
}
