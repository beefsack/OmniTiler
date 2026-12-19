import { compareU64, isCanonicalU64, isCarriedPoint, isCorrelationId, isGenerationId, isOpaqueId, utf8ByteLength, WORLD_CONTRACT_VERSION, WORLD_MAX_REPLY_BYTES } from "./seq";
import {
    DIAGNOSTIC_KINDS, DIAGNOSTIC_ROWS, FLOAT_OPERATION_OUTCOMES, HOLD_OR_EMPTY,
    MAX_INLINE_COMMANDS, MAX_REPLY_DIAGNOSTICS, MAX_REPLY_NATIVE_CREATIONS,
    MAX_REPLY_OPERATIONS, MAX_REPLY_OUTPUTS, MAX_REPLY_SCOPES, MAX_REPLY_SWITCH_EVENTS,
    MAX_REPLY_TRANSFERS, MAX_REPLY_WINDOWS, MAX_REPLY_WORKSPACES,
    OPERATION_NARROW_CAUSES, OPERATION_OUTCOMES, REJECT_KINDS, SWITCH_FOCUS, SWITCH_OUTCOMES,
    hasExactKeys, optU64orNull, parseAuthorityPair, parseAuthorityScope,
    reqOpaqueId,
} from "./parse-util";
import {
    FULL_WINDOW_KEYS, parseDragPreview, parseFocusRequestRow, parseInlineResult, parsePresentation,
    parsePresentationReply, parseResult, parseWindowFields,
} from "./parse-presentation";
import { parseRosterPlan } from "./roster";
import type {
    WorldHoldReason, WorldIntentDesire, WorldNativeCreation, WorldPresentationReply, WorldQueueReply, WorldReply,
    WorldReplyDiagnostic, WorldReplyOperationSettlement, WorldReplyOutput, WorldReplyResult, WorldReplyScope,
    WorldReplySwitchEvent, WorldReplyTransfer,
    WorldReplyWindow, WorldReplyWorkspace, WorldRejection, WorldTakeReply, WorldWaitReply, WorldWarpRequest,
} from "./types";

// Strict bootstrap/discovery reply parse: the core bootstrap shape with
// `ready:false`, WITHOUT the broker transport bindings (no capture has
// flown yet, so there is nothing to bind). Binds empty source, zero
// watermark, and zero clock so downstream code treats it uniformly. The
// 4MiB wire gate applies before JSON parsing.
export function parseDiscoveryReply(text: string): WorldReply | WorldRejection | null {
    if (utf8ByteLength(text) > WORLD_MAX_REPLY_BYTES) {
        return null;
    }
    let value: unknown;
    try {
        value = JSON.parse(text);
    } catch (error) {
        void error;
        return null;
    }
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        return null;
    }
    const r = value as Record<string, unknown>;
    if (r["v"] !== WORLD_CONTRACT_VERSION) {
        return null;
    }
    if (r["outcome"] === "rejected") {
        const parsed = parseWorldReply(text);
        return isWorldRejection(parsed) ? parsed : null;
    }
    if (typeof r["outcome"] === "string" || typeof r["ready"] !== "boolean") {
        return null;
    }
    // The bootstrap lane carries exactly the 24 core keys (no capture has
    // flown yet): parseCoreReply enforces the exact set and defaults the
    // absent transport bindings without validation, never a guess.
    const parsed = parseCoreReply(r, true);
    if (parsed === null || parsed.ready !== false) {
        return null;
    }
    return parsed;
}

// Strict reply parse: ready full-state shape, bounded rejection, or the
// queue/take/presentation lane shapes. Unknown fields on the core reply
// refuse; counters must be canonical decimal strings. v4 only: v3 refuses
// on the missing switchSettled/diagnostics lanes. The 4MiB wire gate
// applies before JSON parsing.
export function parseWorldReply(
    text: string,
): WorldReply | WorldRejection | WorldQueueReply | WorldTakeReply | WorldPresentationReply | WorldWaitReply | null {
    if (utf8ByteLength(text) > WORLD_MAX_REPLY_BYTES) {
        return null;
    }
    let value: unknown;
    try {
        value = JSON.parse(text);
    } catch (error) {
        void error;
        return null;
    }
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        return null;
    }
    const r = value as Record<string, unknown>;
    if (r["v"] !== WORLD_CONTRACT_VERSION) {
        return null;
    }
    const outcome = r["outcome"];
    if (outcome === "rejected") {
        // Genuine v4 broker rejection (`world_broker/wire.rs`, `bind_response`):
        // the core 5-key error plus the bound source watermark, clock,
        // and the broker-owned `gestureAssoc` / `gestureSettledAssoc`
        // (always null on rejections, never a fabricated binding). Missing
        // or non-null association refuses: the wire shape is exact, never
        // optional.
        if (!hasExactKeys(r, ["v", "outcome", "kind", "message", "gen", "source", "nativeInvalid", "clock", "gestureAssoc", "gestureSettledAssoc"])) {
            return null;
        }
        if (
            typeof r["kind"] !== "string" || typeof r["message"] !== "string" ||
            typeof r["gen"] !== "string" || typeof r["source"] !== "string" ||
            (r["source"] !== "" && !isCorrelationId(r["source"])) ||
            typeof r["nativeInvalid"] !== "string" || typeof r["clock"] !== "string" ||
            !isCanonicalU64(r["nativeInvalid"]) || !isCanonicalU64(r["clock"]) ||
            r["gestureAssoc"] !== null || r["gestureSettledAssoc"] !== null
        ) {
            return null;
        }
        return {
            outcome: "rejected", kind: r["kind"] as string, message: r["message"] as string, gen: r["gen"] as string,
            source: r["source"] as string, nativeInvalid: r["nativeInvalid"] as string,
            clock: r["clock"] as string,
        };
    }
    if (typeof outcome === "string") {
        return parseLaneReply(r, outcome);
    }
    return parseCoreReply(r, false);
}

function parseLaneReply(
    r: Record<string, unknown>,
    outcome: string,
): WorldQueueReply | WorldTakeReply | WorldPresentationReply | WorldWaitReply | null {
    const gen = typeof r["gen"] === "string" ? (r["gen"] as string) : null;
    if (gen === null || !isGenerationId(gen)) {
        return null;
    }
    if (outcome === "queued" || outcome === "duplicate") {
        if (outcome === "duplicate" && r["client"] === undefined) {
            // Take-lane duplicate carries no client binding.
            if (!hasExactKeys(r, ["v", "outcome", "gen"])) {
                return null;
            }
            return { outcome: "duplicate", gen };
        }
        if (!hasExactKeys(r, ["v", "outcome", "gen", "client", "clientCmd", "globalCmd"])) {
            return null;
        }
        if (typeof r["client"] !== "string" || !isOpaqueId(r["client"])) {
            return null;
        }
        if (typeof r["clientCmd"] !== "string" || !isCanonicalU64(r["clientCmd"])) {
            return null;
        }
        const global = r["globalCmd"];
        if (!(typeof global === "string" || global === null)) {
            return null;
        }
        if (typeof global === "string" && !isCanonicalU64(global)) {
            return null;
        }
        return {
            outcome, gen, client: r["client"] as string, clientCmd: r["clientCmd"] as string,
            globalCmd: global,
        };
    }
    if (outcome === "pending") {
        if (!hasExactKeys(r, ["v", "outcome", "gen"])) {
            return null;
        }
        return { outcome: "pending", gen };
    }
    if (outcome === "ready") {
        if (!hasExactKeys(r, ["v", "outcome", "gen", "globalCmd", "result"])) {
            return null;
        }
        if (typeof r["globalCmd"] !== "string" || !isCanonicalU64(r["globalCmd"])) {
            return null;
        }
        let result: WorldReplyResult | null = null;
        try {
            result = parseResult(r["result"]);
        } catch (error) {
            void error;
            return null;
        }
        return { outcome: "ready", gen, globalCmd: r["globalCmd"] as string, result };
    }
    if (outcome === "failed") {
        if (!hasExactKeys(r, ["v", "outcome", "gen", "globalCmd", "kind", "message"])) {
            return null;
        }
        if (
            typeof r["globalCmd"] !== "string" || !isCanonicalU64(r["globalCmd"]) ||
            typeof r["kind"] !== "string" || typeof r["message"] !== "string"
        ) {
            return null;
        }
        return {
            outcome: "failed", gen, globalCmd: r["globalCmd"] as string,
            kind: r["kind"] as string, message: r["message"] as string,
        };
    }
    if (outcome === "presentation") {
        return parsePresentationReply(r, gen);
    }
    if (outcome === "wake" || outcome === "lease") {
        if (!hasExactKeys(r, ["v", "outcome", "gen", "cursor"])) {
            return null;
        }
        const cursor = r["cursor"];
        if (typeof cursor !== "string" || !isCanonicalU64(cursor)) {
            return null;
        }
        return { outcome, gen, cursor };
    }
    if (outcome === "superseded") {
        if (!hasExactKeys(r, ["v", "outcome", "gen"])) {
            return null;
        }
        return { outcome: "superseded", gen };
    }
    return null;
}

function parseScopeRow(e: unknown): WorldReplyScope {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("scope-keys");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, ["scope", "auth", "reason"])) {
        throw new Error("scope-keys");
    }
    const scope = parseAuthorityScope(o["scope"]);
    const { auth, reason } = parseAuthorityPair(o, "auth", "reason");
    return { scope, auth, reason };
}

function parseWorkspaceRow(e: unknown): WorldReplyWorkspace {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("ws-keys");
    }
    const o = e as Record<string, unknown>;
    // Exact v4 workspace shape: id/out/bind/scope/order/mode/exist/hold
    // plus the optional explicit `trailing` marker (present only when
    // true; absent means false; present-but-false refuses).
    const keys = Object.keys(o);
    if (
        (keys.length !== 8 && keys.length !== 9) ||
        !("id" in o && "out" in o && "bind" in o && "scope" in o &&
            "order" in o && "mode" in o && "exist" in o && "hold" in o) ||
        (keys.length === 9 && o["trailing"] !== true)
    ) {
        throw new Error("ws-keys");
    }
    const bind = o["bind"];
    if (
        !isOpaqueId(o["id"]) || !isOpaqueId(o["out"]) ||
        (bind !== "" && !isOpaqueId(bind)) ||
        typeof o["order"] !== "number" || !Number.isInteger(o["order"]) || (o["order"] as number) < 0 ||
        (o["mode"] !== "tiled" && o["mode"] !== "floating") ||
        typeof o["exist"] !== "boolean" ||
        typeof o["hold"] !== "string" || !HOLD_OR_EMPTY.has(o["hold"] as string)
    ) {
        throw new Error("ws");
    }
    return {
        id: o["id"] as string, out: o["out"] as string, bind: bind as string,
        scope: parseAuthorityScope(o["scope"]),
        order: o["order"] as number, mode: o["mode"] as "tiled" | "floating",
        exist: o["exist"] as boolean, hold: o["hold"] as WorldHoldReason,
        trailing: keys.length === 9,
    };
}

function parseOutputRow(e: unknown): WorldReplyOutput {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("out-keys");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, ["out", "view", "mode", "hold"])) {
        throw new Error("out-keys");
    }
    const view = o["view"];
    if (
        !isOpaqueId(o["out"]) ||
        (view !== "" && !isOpaqueId(view)) ||
        (o["mode"] !== "tiled" && o["mode"] !== "floating") ||
        typeof o["hold"] !== "string" || !HOLD_OR_EMPTY.has(o["hold"] as string)
    ) {
        throw new Error("out");
    }
    return {
        out: o["out"] as string, view: view as string,
        mode: o["mode"] as "tiled" | "floating", hold: o["hold"] as WorldHoldReason,
    };
}

function parseWindowRow(e: unknown): WorldReplyWindow {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("win-keys");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, FULL_WINDOW_KEYS)) {
        throw new Error("win-keys");
    }
    const frameOp = o["frame_op"];
    if (typeof frameOp !== "string" || (frameOp !== "" && !isOpaqueId(frameOp))) {
        throw new Error("win");
    }
    return Object.assign(parseWindowFields(o, true), { frame_op: frameOp });
}

function parseTransferRow(e: unknown): WorldReplyTransfer {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("transfer-keys");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, [
        "op", "kind", "win", "out", "ws", "follow", "held", "cmdSeq", "parent",
        "detachedDestination",
    ])) {
        throw new Error("transfer-keys");
    }
    // Required nullable detached destination. This host declares
    // `detachedFullscreenView:false` and has no detached grant driver, so
    // every non-null arm refuses without inspecting its shape; only the
    // explicit null spelling is accepted and consumed here.
    if (o["detachedDestination"] !== null) {
        throw new Error("tr-detached-destination");
    }
    const kind = o["kind"];
    const win = o["win"];
    // Window transfers name the subject; view/migration transfers carry "".
    if (kind === "window") {
        if (!isOpaqueId(win)) {
            throw new Error("tr-win");
        }
    } else if (kind === "view" || kind === "migration") {
        if (win !== "") {
            throw new Error("tr-win");
        }
    } else {
        throw new Error("tr-kind");
    }
    const parentRaw = o["parent"];
    const parent = parentRaw === null ? null : isOpaqueId(parentRaw) ? parentRaw : undefined;
    if (
        !isOpaqueId(o["op"]) || !isOpaqueId(o["out"]) || !isOpaqueId(o["ws"]) ||
        typeof o["follow"] !== "boolean" || typeof o["held"] !== "boolean" ||
        parent === undefined
    ) {
        throw new Error("tr");
    }
    return {
        op: o["op"] as string, kind: kind as WorldReplyTransfer["kind"], win: win as string,
        out: o["out"] as string, ws: o["ws"] as string,
        follow: o["follow"] as boolean, held: o["held"] as boolean,
        cmdSeq: optU64orNull(o["cmdSeq"]),
        parent,
    };
}

function parseOperationSettledRow(e: unknown): WorldReplyOperationSettlement {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("op-settled-keys");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, ["win", "kind", "op", "outcome", "cause"])) {
        throw new Error("op-settled-keys");
    }
    if (
        !isOpaqueId(o["win"]) ||
        (o["kind"] !== "clear" && o["kind"] !== "float") ||
        !isOpaqueId(o["op"]) ||
        typeof o["outcome"] !== "string" || !OPERATION_OUTCOMES.has(o["outcome"] as string) ||
        typeof o["cause"] !== "string"
    ) {
        throw new Error("op-settled");
    }
    const kind = o["kind"] as "clear" | "float";
    const outcome = o["outcome"] as WorldReplyOperationSettlement["outcome"];
    const expectedKind = FLOAT_OPERATION_OUTCOMES.has(outcome) ? "float" : "clear";
    if (kind !== expectedKind) {
        throw new Error("op-settled-kind");
    }
    const cause = o["cause"] as string;
    if (cause !== "" && !REJECT_KINDS.has(cause) && !OPERATION_NARROW_CAUSES.has(cause)) {
        throw new Error("op-settled-cause");
    }
    return {
        win: o["win"] as string, kind, op: o["op"] as string, outcome, cause,
    };
}

function parseSwitchEventRow(e: unknown): WorldReplySwitchEvent {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("switch-keys");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, ["out", "op", "outcome", "failed", "focus", "fallback"])) {
        throw new Error("switch-keys");
    }
    if (
        !isOpaqueId(o["out"]) ||
        !isOpaqueId(o["op"]) ||
        typeof o["outcome"] !== "string" || !SWITCH_OUTCOMES.has(o["outcome"] as string) ||
        typeof o["focus"] !== "string" || !SWITCH_FOCUS.has(o["focus"] as string) ||
        typeof o["fallback"] !== "boolean"
    ) {
        throw new Error("switch");
    }
    const failedRaw = o["failed"];
    if (!Array.isArray(failedRaw) || failedRaw.length > MAX_REPLY_WINDOWS) {
        throw new Error("switch-failed");
    }
    const failed = (failedRaw as ReadonlyArray<unknown>).map((item) => reqOpaqueId(item));
    return {
        out: o["out"] as string,
        op: o["op"] as string, outcome: o["outcome"] as WorldReplySwitchEvent["outcome"],
        failed, focus: o["focus"] as WorldReplySwitchEvent["focus"],
        fallback: o["fallback"] as boolean,
    };
}

function parseDiagnosticRow(e: unknown): WorldReplyDiagnostic {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("diagnostic-keys");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, ["scope", "row", "id", "kind"])) {
        throw new Error("diagnostic-keys");
    }
    if (
        typeof o["row"] !== "string" || !DIAGNOSTIC_ROWS.has(o["row"] as string) ||
        (o["id"] !== null && !isOpaqueId(o["id"])) ||
        typeof o["kind"] !== "string" || !DIAGNOSTIC_KINDS.has(o["kind"] as string)
    ) {
        throw new Error("diagnostic");
    }
    return {
        scope: parseAuthorityScope(o["scope"]),
        row: o["row"] as WorldReplyDiagnostic["row"],
        id: o["id"] as string | null,
        kind: o["kind"] as WorldReplyDiagnostic["kind"],
    };
}

// Explicit native creation desire row: exactly {op,ws,out}, all non-empty
// strings. Unknown keys refuse like every other core row.
function parseNativeCreationRow(e: unknown): WorldNativeCreation {
    const o = e as Record<string, unknown>;
    if (Object.keys(o).length !== 3 || !("op" in o && "ws" in o && "out" in o)) {
        throw new Error("creation-keys");
    }
    if (typeof o["op"] !== "string" || typeof o["ws"] !== "string" || typeof o["out"] !== "string") {
        throw new Error("creation");
    }
    const op = o["op"] as string;
    const ws = o["ws"] as string;
    const out = o["out"] as string;
    if (op === "" || ws === "" || out === "") {
        throw new Error("creation-empty");
    }
    return { op, ws, out };
}


const MAX_INTENT_DESIRED = 10000;
const MAX_INTENT_DATA_BYTES = 1024;

export function parseIntentDesired(value: unknown): WorldIntentDesire[] | null {
    if (!Array.isArray(value) || value.length > MAX_INTENT_DESIRED) {
        return null;
    }
    const seen = new Set<string>();
    const out: WorldIntentDesire[] = [];
    for (const item of value) {
        if (typeof item !== "object" || item === null || Array.isArray(item)) {
            return null;
        }
        const o = item as Record<string, unknown>;
        if (Object.keys(o).length !== 2 || !("win" in o && "data" in o)) {
            return null;
        }
        if (!isOpaqueId(o["win"])) {
            return null;
        }
        const data = o["data"];
        if (data !== null && typeof data !== "string") {
            return null;
        }
        if (typeof data === "string" && utf8ByteLength(data) > MAX_INTENT_DATA_BYTES) {
            return null;
        }
        const win = o["win"] as string;
        if (seen.has(win)) {
            return null;
        }
        seen.add(win);
        out.push({ win, data: data as string | null });
    }
    return out;
}

// Exact v4 core reply shape: the 23 core keys the Rust canonical encoder
// emits (including the required opaque `intentDesired`, `switchSettled`,
// and `diagnostics` lanes), plus source/nativeInvalid/clock/gestureAssoc
// on the bound (capture) lane. Any unknown key refuses, and a
// present-but-malformed `intentDesired` lane refuses the whole reply. The
// bootstrap lane (no capture flown yet) carries exactly the 23 core keys;
// the bindings default without validation.
const CORE_REPLY_KEYS = ["v", "adapter", "gen", "req", "obs", "rev", "ready", "consumed",
    "scopes", "workspaces", "outputs", "windows", "transfers", "focusRequest", "dragPreview",
    "gestureSettled", "operationSettled", "nativeCreations", "warpRequest", "presentation",
    "intentDesired", "switchSettled", "diagnostics"] as const;
const BOUND_REPLY_KEYS = [...CORE_REPLY_KEYS, "source", "nativeInvalid", "clock", "gestureAssoc", "gestureSettledAssoc"] as const;
const ROSTER_REPLY_KEYS = [...BOUND_REPLY_KEYS, "rosterPlan"] as const;

// Strict retained warp-request parse: null carries no warp intent. Any
// present object must be closed over exactly
// {id,target,rev,out,ws,point,pointerBaseline}: opaque id/target/out/ws, a
// canonical issuing revision, a carried integer point, and a null or
// canonical pointer baseline. Anything else refuses the whole reply.
function parseWarpRequest(value: unknown): WorldWarpRequest | null {
    if (value === null) {
        return null;
    }
    if (typeof value !== "object" || Array.isArray(value)) {
        throw new Error("warp");
    }
    const o = value as Record<string, unknown>;
    if (!hasExactKeys(o, ["id", "target", "rev", "out", "ws", "point", "pointerBaseline"])) {
        throw new Error("warp");
    }
    const id = o["id"];
    const target = o["target"];
    const rev = o["rev"];
    const out = o["out"];
    const ws = o["ws"];
    if (
        !isOpaqueId(id) || !isOpaqueId(target) || !isCanonicalU64(rev) ||
        !isOpaqueId(out) || !isOpaqueId(ws)
    ) {
        throw new Error("warp");
    }
    const rawPoint = o["point"];
    if (!Array.isArray(rawPoint) || rawPoint.length !== 2) {
        throw new Error("warp");
    }
    const pair = rawPoint as ReadonlyArray<unknown>;
    if (
        typeof pair[0] !== "number" || !Number.isInteger(pair[0] as number) ||
        typeof pair[1] !== "number" || !Number.isInteger(pair[1] as number) ||
        !isCarriedPoint(pair[0] as number, pair[1] as number)
    ) {
        throw new Error("warp");
    }
    const rawBaseline = o["pointerBaseline"];
    let pointerBaseline: string | null;
    if (rawBaseline === null) {
        pointerBaseline = null;
    } else if (isCanonicalU64(rawBaseline)) {
        pointerBaseline = rawBaseline;
    } else {
        throw new Error("warp");
    }
    return {
        id,
        target,
        rev,
        out,
        ws,
        point: [pair[0] as number, pair[1] as number],
        pointerBaseline,
    };
}

function parseCoreReply(r: Record<string, unknown>, allowUnbound: boolean): WorldReply | null {
    const hasRoster = Object.prototype.hasOwnProperty.call(r, "rosterPlan");
    const hasInline = Object.prototype.hasOwnProperty.call(r, "inlineResults");
    // Capture-only broker lane: discovery never carries it. Both ready
    // and pre-ready bound captures can carry a nonempty positional batch.
    if (hasInline && allowUnbound) {
        return null;
    }
    const base = allowUnbound ? CORE_REPLY_KEYS : hasRoster ? ROSTER_REPLY_KEYS : BOUND_REPLY_KEYS;
    const want = hasInline ? [...base, "inlineResults"] : base;
    if (!hasExactKeys(r, want)) {
        return null;
    }
    const inlineRaw = r["inlineResults"];
    if (
        hasInline &&
        (!Array.isArray(inlineRaw) || inlineRaw.length < 1 || inlineRaw.length > MAX_INLINE_COMMANDS)
    ) {
        return null;
    }
    const str = (k: string): string | null => (typeof r[k] === "string" ? (r[k] as string) : null);
    const adapter = str("adapter");
    const gen = str("gen");
    const req = str("req");
    const obs = str("obs");
    const rev = str("rev");
    // Transport bindings are absent on the bootstrap reply (no capture has
    // flown yet): unbound reads default without validation, never a guess.
    const source = str("source") ?? (allowUnbound ? "" : null);
    const nativeInvalid = str("nativeInvalid") ?? (allowUnbound ? "0" : null);
    const clock = str("clock") ?? (allowUnbound ? "0" : null);
    if (
        adapter === null || !isOpaqueId(adapter) ||
        gen === null || !isGenerationId(gen) ||
        req === null || !isCorrelationId(req) ||
        obs === null || !isCanonicalU64(obs) ||
        rev === null || !isCanonicalU64(rev) ||
        source === null ||
        (!allowUnbound && source === "") ||
        (source !== "" && !isCorrelationId(source)) ||
        nativeInvalid === null || !isCanonicalU64(nativeInvalid) ||
        clock === null || !isCanonicalU64(clock) ||
        typeof r["ready"] !== "boolean" ||
        typeof r["consumed"] !== "boolean"
    ) {
        return null;
    }
    const arr = (k: string): ReadonlyArray<unknown> | null => {
        const v = r[k];
        return Array.isArray(v) ? (v as ReadonlyArray<unknown>) : null;
    };
    const scopesRaw = arr("scopes");
    const wsRaw = arr("workspaces");
    const outRaw = arr("outputs");
    const winRaw = arr("windows");
    const trRaw = arr("transfers");
    const opSettledRaw = arr("operationSettled");
    const creationsRaw = arr("nativeCreations");
    const switchRaw = arr("switchSettled");
    const diagRaw = arr("diagnostics");
    if (!scopesRaw || !wsRaw || !outRaw || !winRaw || !trRaw || !opSettledRaw || !creationsRaw || !switchRaw || !diagRaw) {
        return null;
    }
    if (
        scopesRaw.length > MAX_REPLY_SCOPES || wsRaw.length > MAX_REPLY_WORKSPACES ||
        outRaw.length > MAX_REPLY_OUTPUTS || winRaw.length > MAX_REPLY_WINDOWS ||
        trRaw.length > MAX_REPLY_TRANSFERS ||
        opSettledRaw.length > MAX_REPLY_OPERATIONS || creationsRaw.length > MAX_REPLY_NATIVE_CREATIONS ||
        switchRaw.length > MAX_REPLY_SWITCH_EVENTS || diagRaw.length > MAX_REPLY_DIAGNOSTICS
    ) {
        return null;
    }
    const unique = <T>(rows: T[], key: (row: T) => string, err: string): void => {
        const seen = new Set<string>();
        for (const row of rows) {
            const k = key(row);
            if (seen.has(k)) {
                throw new Error(err);
            }
            seen.add(k);
        }
    };
    try {
        const rosterPlan = hasRoster ? parseRosterPlan(r["rosterPlan"]) : undefined;
        if (rosterPlan !== undefined && (!r["ready"] || rosterPlan.gen !== gen ||
            compareU64(rosterPlan.rev, rev) > 0 || compareU64(rosterPlan.obs, obs) > 0)) {
            return null;
        }
        const scopes: WorldReplyScope[] = scopesRaw.map(parseScopeRow);
        unique(scopes, (s) => s.scope.kind === "output" ? `out:${s.scope.out}` : `ws:${s.scope.out}:${s.scope.ws}`, "duplicate-scope");
        const workspaces: WorldReplyWorkspace[] = wsRaw.map(parseWorkspaceRow);
        unique(workspaces, (w) => `${w.out}:${w.id}`, "duplicate-workspace");
        const outputs: WorldReplyOutput[] = outRaw.map(parseOutputRow);
        unique(outputs, (o) => o.out, "duplicate-output");
        const windows: WorldReplyWindow[] = winRaw.map(parseWindowRow);
        unique(windows, (w) => w.win, "duplicate-window");
        const transfers: WorldReplyTransfer[] = trRaw.map(parseTransferRow);
        // Retained View identity is `(op,out)`: one operation may switch
        // distinct outputs. Every other kind keeps operation identity, so
        // an equal pair, a repeated non-view operation, or any mix of view
        // and non-view rows sharing one operation refuses.
        const transferKindByOp = new Map<string, WorldReplyTransfer["kind"]>();
        const seenViewPair = new Set<string>();
        for (const t of transfers) {
            const prior = transferKindByOp.get(t.op);
            if (t.kind === "view") {
                if (prior !== undefined && prior !== "view") {
                    throw new Error("duplicate-transfer");
                }
                const pair = `${t.op}\u0000${t.out}`;
                if (seenViewPair.has(pair)) {
                    throw new Error("duplicate-transfer");
                }
                seenViewPair.add(pair);
                transferKindByOp.set(t.op, "view");
            } else {
                if (prior !== undefined) {
                    throw new Error("duplicate-transfer");
                }
                transferKindByOp.set(t.op, t.kind);
            }
        }
        const operationSettled: WorldReplyOperationSettlement[] = opSettledRaw.map(parseOperationSettledRow);
        unique(operationSettled, (o) => `${o.win}\u0000${o.kind}`, "duplicate-operation");
        const nativeCreations: WorldNativeCreation[] = creationsRaw.map(parseNativeCreationRow);
        unique(nativeCreations, (c) => c.op, "duplicate-native-creation");
        const switchSettled: WorldReplySwitchEvent[] = switchRaw.map(parseSwitchEventRow);
        unique(switchSettled, (s) => s.out, "duplicate-switch");
        // Diagnostics are independent evidence rows: no dedup.
        const diagnostics: WorldReplyDiagnostic[] = diagRaw.map(parseDiagnosticRow);
        // Capture-local positional outcomes: the same closed command-result
        // decoder as the external take lane. Cross-row operation correlation
        // and ready/pre-ready admission stay controller policy.
        const inlineResults = hasInline
            ? (inlineRaw as ReadonlyArray<unknown>).map(parseInlineResult)
            : undefined;
        // Required nullable retained focus request: null carries
        // no focus intent; a row carries the opaque identity, frozen target
        // and domain, immutable issuing revision, closed cause, originating
        // command correlation and frozen selection dependencies. Missing or
        // malformed refuses.
        const focusRequest = parseFocusRequestRow(r["focusRequest"]);
        // Required nullable retained active drag preview: null or the exact
        // protocol object {id, rev, domainOut, domainWs, sourceOut, sourceWs,
        // rect, hover, win}. Missing or malformed refuses.
        const dragPreview = parseDragPreview(r["dragPreview"]);
        const gestureRaw = r["gestureSettled"];
        let gestureSettled: WorldReply["gestureSettled"] = null;
        if (gestureRaw !== null && gestureRaw !== undefined) {
            if (typeof gestureRaw !== "object" || Array.isArray(gestureRaw)) {
                throw new Error("gesture-settled");
            }
            const g = gestureRaw as Record<string, unknown>;
            if (!hasExactKeys(g, ["id", "committed"])) {
                throw new Error("gesture-settled");
            }
            if (typeof g["id"] !== "string" || !isCanonicalU64(g["id"] as string)) {
                throw new Error("gesture-settled-id");
            }
            if (typeof g["committed"] !== "boolean") {
                throw new Error("gesture-settled");
            }
            gestureSettled = { id: g["id"] as string, committed: g["committed"] as boolean };
        }
        // Broker-only bound actuator associations: null on omitted/bootstrap
        // lanes, otherwise exactly {instance, serial, coreId} with canonical
        // counters. Malformed shapes refuse like any other binding.
        const parseGestureAssoc = (
            raw: unknown,
            missingErr: string,
            badErr: string,
        ): { instance: string; serial: string; coreId: string } | null => {
            if (raw === undefined) {
                if (!allowUnbound) {
                    throw new Error(missingErr);
                }
                return null;
            }
            if (raw === null) {
                return null;
            }
            if (typeof raw !== "object" || Array.isArray(raw)) {
                throw new Error(badErr);
            }
            const a = raw as Record<string, unknown>;
            if (!hasExactKeys(a, ["instance", "serial", "coreId"])) {
                throw new Error(badErr);
            }
            if (
                typeof a["instance"] !== "string" || (a["instance"] as string) === "" ||
                typeof a["serial"] !== "string" || !isCanonicalU64(a["serial"] as string) ||
                typeof a["coreId"] !== "string" || !isCanonicalU64(a["coreId"] as string) ||
                (a["coreId"] as string) === "0"
            ) {
                throw new Error(badErr);
            }
            return {
                instance: a["instance"] as string,
                serial: a["serial"] as string,
                coreId: a["coreId"] as string,
            };
        };
        const gestureAssoc = parseGestureAssoc(r["gestureAssoc"], "gesture-assoc-missing", "gesture-assoc");
        const gestureSettledAssoc = parseGestureAssoc(
            r["gestureSettledAssoc"],
            "gesture-settled-assoc-missing",
            "gesture-settled-assoc",
        );
        const warpRequest = parseWarpRequest(r["warpRequest"]);
        const presentation = parsePresentation(r["presentation"]);
        // Accepted core intent desire: the required v4 lane; malformed
        // refuses the whole reply.
        const intentDesired = parseIntentDesired(r["intentDesired"]);
        if (intentDesired === null) {
            throw new Error("intent-desired");
        }
        return {
            adapter, gen, req, obs, rev,
            ready: r["ready"] as boolean, consumed: r["consumed"] as boolean,
            scopes, workspaces, outputs, windows, transfers, focusRequest, dragPreview,
            gestureSettled, gestureAssoc, gestureSettledAssoc, operationSettled, nativeCreations, warpRequest, intentDesired, presentation,
            switchSettled, diagnostics,
            source, nativeInvalid, clock,
            ...(inlineResults === undefined ? {} : { inlineResults }),
            ...(rosterPlan === undefined ? {} : { rosterPlan }),
        };
    } catch (error) {
        void error;
        return null;
    }
}

export function isWorldRejection(
    value: WorldReply | WorldRejection | WorldQueueReply | WorldTakeReply | WorldPresentationReply | WorldWaitReply | null,
): value is WorldRejection {
    return (
        value !== null &&
        (value as WorldRejection).kind !== undefined &&
        (value as { outcome?: unknown }).outcome === "rejected"
    );
}

// Narrow a parsed reply to the core full-state shape (bootstrap or
// capture): present rev with no lane outcome. Rejections and the
// queue/take/presentation lanes never satisfy this.
export function isCoreWorldReply(
    value: WorldReply | WorldRejection | WorldQueueReply | WorldTakeReply | WorldPresentationReply | WorldWaitReply | null,
): value is WorldReply {
    return (
        value !== null &&
        (value as { rev?: unknown }).rev !== undefined &&
        (value as { outcome?: unknown }).outcome === undefined
    );
}

export function isWorldQueueReply(    value: WorldReply | WorldRejection | WorldQueueReply | WorldTakeReply | WorldPresentationReply | WorldWaitReply | null,
): value is WorldQueueReply {
    if (value === null) {
        return false;
    }
    const outcome = (value as { outcome?: unknown }).outcome;
    return outcome === "queued" || (outcome === "duplicate" && (value as { client?: unknown }).client !== undefined);
}

// Narrow a parsed reply to the presentation lane (ReadWorldPresentation):
// snapshot plus presentation plus the renderer-only drop preview. Any
// other lane (including rejections) never satisfies this.
export function isWorldPresentationReply(
    value: WorldReply | WorldRejection | WorldQueueReply | WorldTakeReply | WorldPresentationReply | WorldWaitReply | null,
): value is WorldPresentationReply {
    if (value === null) {
        return false;
    }
    return (value as { outcome?: unknown }).outcome === "presentation";
}

// Narrow a parsed reply to the wait lane (WaitWorldWake): wake, lease, or
// superseded. Any other lane (including rejections) never satisfies this.
export function isWorldWaitReply(
    value: WorldReply | WorldRejection | WorldQueueReply | WorldTakeReply | WorldPresentationReply | WorldWaitReply | null,
): value is WorldWaitReply {
    if (value === null) {
        return false;
    }
    const outcome = (value as { outcome?: unknown }).outcome;
    return outcome === "wake" || outcome === "lease" || outcome === "superseded";
}
