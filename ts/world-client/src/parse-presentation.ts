import { isCanonicalU64, isCorrelationId, isOpaqueId } from "./seq";
import {
    BORDER_V4_REASONS, DIRECTIONS, DRAG_EDGES, FOCUS_CAUSES, MAX_FOCUS_DEPARTING, MAX_FOCUS_MEMBERS,
    MAX_FOCUS_SELECTED, MAX_FOCUS_VIEWS, MAX_REPLY_OUTPUTS, MAX_REPLY_WINDOWS, MAX_REPLY_WORKSPACES,
    MAX_STATE_TARGETS_PER_WINDOW, REJECT_KINDS, STATE_PROPERTIES,
    hasExactKeys, isCarriedRect, isI32, optU64orNull, parseAuthorityPair,
} from "./parse-util";
import type {
    WorldAfterShown, WorldAfterShownMember, WorldAfterShownScope, WorldDragHover, WorldDragPreview,
    WorldFocusRequest, WorldInlineResult, WorldPresentation, WorldPresentationBorder,
    WorldPresentationProjection, WorldPresentationReply, WorldPresentationUnderlay, WorldPresentationWindow,
    WorldPreview, WorldRejectKind, WorldReplyResult, WorldReplyStateTarget, WorldReplyVisibility,
} from "./types";

// Shared anchored-border parser: the exact strict v4 border shape used by
// both the presentation decoder and the v2 script formatter (exact 7 keys,
// boolean visible, closed reason set, visible=>reason=="", nullable
// subject/outsets/width/radius/witness shapes). Throws on malformed; the
// formatter catches and fails closed to null. No eligibility or join
// policy: valid descriptors pass unchanged even with null or unjoined
// witness; native event authority owns the narrow border hide.
export function parsePresentationBorder(value: unknown): WorldPresentationBorder {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("presentation-border");
    }
    const b = value as Record<string, unknown>;
    if (!hasExactKeys(b, ["visible", "reason", "subject", "outsets", "width", "radius", "witness"])) {
        throw new Error("presentation-border-keys");
    }
    if (
        typeof b["visible"] !== "boolean" || typeof b["reason"] !== "string" ||
        !BORDER_V4_REASONS.has(b["reason"] as string)
    ) {
        throw new Error("presentation-border-shape");
    }
    if ((b["visible"] as boolean) && (b["reason"] as string) !== "") {
        throw new Error("presentation-border-visible-reason");
    }
    const subject = b["subject"];
    if (subject !== null && !isOpaqueId(subject)) {
        throw new Error("presentation-border-subject");
    }
    const outsets = b["outsets"];
    if (outsets !== null) {
        if (!Array.isArray(outsets) || outsets.length !== 4 || !(outsets as ReadonlyArray<unknown>).every(isI32)) {
            throw new Error("presentation-border-outsets");
        }
    }
    for (const k of ["width", "radius"] as const) {
        const v = b[k];
        if (v !== null && (!isI32(v) || (v as number) < 0)) {
            throw new Error("presentation-border-size");
        }
    }
    const witnessRaw = b["witness"];
    let witness: WorldPresentationBorder["witness"] = null;
    if (witnessRaw !== null && witnessRaw !== undefined) {
        if (typeof witnessRaw !== "object" || Array.isArray(witnessRaw)) {
            throw new Error("presentation-witness");
        }
        const w = witnessRaw as Record<string, unknown>;
        if (!hasExactKeys(w, ["win", "obs", "frame", "foreground"])) {
            throw new Error("presentation-witness-keys");
        }
        if (
            !isOpaqueId(w["win"]) ||
            typeof w["obs"] !== "string" || !isCanonicalU64(w["obs"] as string) ||
            !isCarriedRect(w["frame"]) || !isOpaqueId(w["foreground"])
        ) {
            throw new Error("presentation-witness");
        }
        witness = {
            win: w["win"] as string, obs: w["obs"] as string,
            frame: w["frame"] as [number, number, number, number],
            foreground: w["foreground"] as string,
        };
    }
    return {
        visible: b["visible"] as boolean,
        reason: b["reason"] as WorldPresentationBorder["reason"],
        subject: subject as string | null,
        outsets: outsets as [number, number, number, number] | null,
        width: b["width"] as number | null,
        radius: b["radius"] as number | null,
        witness,
    };
}

function parseAfterShownScope(value: unknown): WorldAfterShownScope {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("aftershown-scope");
    }
    const o = value as Record<string, unknown>;
    if (!hasExactKeys(o, ["out", "ws"])) {
        throw new Error("aftershown-scope-keys");
    }
    if (!isOpaqueId(o["out"]) || !isOpaqueId(o["ws"])) {
        throw new Error("aftershown-scope-shape");
    }
    return { out: o["out"] as string, ws: o["ws"] as string };
}

function parseAfterShown(value: unknown): WorldAfterShown | null {
    if (value === null) {
        return null;
    }
    if (typeof value !== "object" || Array.isArray(value)) {
        throw new Error("aftershown");
    }
    const o = value as Record<string, unknown>;
    if (!hasExactKeys(o, ["op", "obs", "members", "views", "selected", "departing"])) {
        throw new Error("aftershown-keys");
    }
    if (
        !isOpaqueId(o["op"]) ||
        typeof o["obs"] !== "string" || !isCanonicalU64(o["obs"] as string)
    ) {
        throw new Error("aftershown-shape");
    }
    const membersRaw = o["members"];
    if (!Array.isArray(membersRaw) || membersRaw.length > MAX_FOCUS_MEMBERS) {
        throw new Error("focus-members-over-cap");
    }
    const seenMembers = new Set<string>();
    const members: WorldAfterShownMember[] = (membersRaw as ReadonlyArray<unknown>).map((item) => {
        if (typeof item !== "object" || item === null || Array.isArray(item)) {
            throw new Error("focus-member");
        }
        const m = item as Record<string, unknown>;
        if (!hasExactKeys(m, ["win", "out", "ws", "frame"])) {
            throw new Error("focus-member-keys");
        }
        if (!isOpaqueId(m["win"]) || !isOpaqueId(m["out"]) || !isOpaqueId(m["ws"])) {
            throw new Error("focus-member-shape");
        }
        const frame = m["frame"];
        if (frame !== null && !isCarriedRect(frame)) {
            throw new Error("focus-member-frame");
        }
        const win = m["win"] as string;
        if (seenMembers.has(win)) {
            throw new Error("focus-duplicate-member");
        }
        seenMembers.add(win);
        return {
            win, out: m["out"] as string, ws: m["ws"] as string,
            frame: (frame ?? null) as [number, number, number, number] | null,
        };
    });
    const parseScopeList = (
        key: string, cap: number, overCap: string,
    ): WorldAfterShownScope[] => {
        const raw = o[key];
        if (!Array.isArray(raw) || raw.length > cap) {
            throw new Error(overCap);
        }
        const seen = new Set<string>();
        const out: WorldAfterShownScope[] = [];
        for (const item of raw as ReadonlyArray<unknown>) {
            const scope = parseAfterShownScope(item);
            const pair = `${scope.out}\u0000${scope.ws}`;
            if (seen.has(pair)) {
                throw new Error(key === "views" ? "focus-duplicate-view-output" : "focus-duplicate-scope");
            }
            seen.add(pair);
            out.push(scope);
        }
        return out;
    };
    const views = parseScopeList("views", MAX_FOCUS_VIEWS, "focus-views-over-cap");
    // View outputs must be unique (covered by the pair check plus an
    // output-level check mirroring the protocol decoder).
    const seenViewOut = new Set<string>();
    for (const v of views) {
        if (seenViewOut.has(v.out)) {
            throw new Error("focus-duplicate-view-output");
        }
        seenViewOut.add(v.out);
    }
    const selected = parseScopeList("selected", MAX_FOCUS_SELECTED, "focus-selected-over-cap");
    const departing = parseScopeList("departing", MAX_FOCUS_DEPARTING, "focus-departing-over-cap");
    const selectedPairs = new Set(selected.map((s) => `${s.out}\u0000${s.ws}`));
    for (const v of views) {
        if (!selectedPairs.has(`${v.out}\u0000${v.ws}`)) {
            throw new Error("focus-view-not-selected");
        }
    }
    return {
        op: o["op"] as string, obs: o["obs"] as string,
        members, views, selected, departing,
    };
}

// Retained focus request row: flat kind arm, exactly
// {id,kind,target,rev,cause,out,ws,cmdSeq,afterShown} for a window or
// {id,kind,rev,cause,out,ws,cmdSeq,afterShown} for a clear (target
// omitted), with opaque identity/target/domain, a canonical issuing
// revision, the closed four-cause vocabulary and cross-field
// cmdSeq/afterShown rules. A window row without a target refuses here,
// never reads as a clear; a clear row carrying target refuses on exact
// keys. Null carries no focus intent. Anything else refuses the whole
// reply.
function parseFocusRequestRow(value: unknown): WorldFocusRequest | null {
    if (value === null) {
        return null;
    }
    if (typeof value !== "object" || Array.isArray(value)) {
        throw new Error("focus-request");
    }
    const o = value as Record<string, unknown>;
    const kind = o["kind"];
    if (kind !== "window" && kind !== "clear") {
        throw new Error("focus-request-kind");
    }
    if (kind === "window") {
        if (!hasExactKeys(o, ["id", "kind", "target", "rev", "cause", "out", "ws", "cmdSeq", "afterShown"])) {
            throw new Error("focus-request-keys");
        }
        if (!isOpaqueId(o["target"])) {
            throw new Error("focus-request-shape");
        }
    } else if (!hasExactKeys(o, ["id", "kind", "rev", "cause", "out", "ws", "cmdSeq", "afterShown"])) {
        throw new Error("focus-request-keys");
    }
    if (
        !isOpaqueId(o["id"]) ||
        typeof o["rev"] !== "string" || !isCanonicalU64(o["rev"] as string) ||
        typeof o["cause"] !== "string" || !FOCUS_CAUSES.has(o["cause"] as string) ||
        !isOpaqueId(o["out"]) || !isOpaqueId(o["ws"])
    ) {
        throw new Error("focus-request-shape");
    }
    const explicit = (o["cause"] as string) === "explicit-command";
    const cmdSeq = optU64orNull(o["cmdSeq"]);
    if (explicit !== (cmdSeq !== null)) {
        throw new Error("focus-request-cmdseq-mismatch");
    }
    const afterShown = parseAfterShown(o["afterShown"]);
    if (afterShown !== null && !explicit) {
        throw new Error("focus-request-aftershown-non-explicit");
    }
    const base = {
        id: o["id"] as string, rev: o["rev"] as string,
        cause: o["cause"] as WorldFocusRequest["cause"],
        out: o["out"] as string, ws: o["ws"] as string,
        cmdSeq, afterShown,
    };
    return kind === "window"
        ? { kind, target: o["target"] as string, ...base }
        : { kind, ...base };
}

const UNDERLAY_HIDE_REASONS = new Set([
    "disabled", "minimized", "maximized", "fullscreen", "floating",
    "pending", "diverged", "root-leaf", "focus-changed", "no-group",
    "idle", "suspended", "unrepresentable",
]);

// Shared renderer-read presentation core: foreground, border, and underlay.
// The projection and the full core reply parse these exactly.
function parsePresentationCore(o: Record<string, unknown>): WorldPresentationProjection {
    if (
        typeof o["foreground"] !== "string" ||
        (o["foreground"] as string) !== "" && !isOpaqueId(o["foreground"])
    ) {
        throw new Error("presentation-foreground");
    }
    const borderRaw = o["border"];
    const border = parsePresentationBorder(borderRaw);
    const underlayRaw = o["underlay"];
    if (typeof underlayRaw !== "object" || underlayRaw === null || Array.isArray(underlayRaw)) {
        throw new Error("presentation-underlay");
    }
    const u = underlayRaw as Record<string, unknown>;
    if (u["status"] !== "found" && u["status"] !== "hidden") {
        throw new Error("presentation-underlay-status");
    }
    let underlay: WorldPresentation["underlay"];
    if (u["status"] === "found") {
        if (!hasExactKeys(u, ["status", "reason", "baseRev", "homeOut", "homeWs", "group", "leaf", "win", "union", "outer", "members"])) {
            throw new Error("presentation-underlay-keys");
        }
        if (
            u["reason"] !== "" || typeof u["baseRev"] !== "string" || !isCanonicalU64(u["baseRev"] as string) ||
            !isOpaqueId(u["homeOut"]) || !isOpaqueId(u["homeWs"]) ||
            !isOpaqueId(u["group"]) || !isOpaqueId(u["leaf"]) || !isOpaqueId(u["win"])
        ) {
            throw new Error("presentation-underlay-found");
        }
        const union = u["union"];
        const outer = u["outer"];
        if (!isCarriedRect(union) || !isCarriedRect(outer)) {
            throw new Error("presentation-underlay-rect");
        }
        const membersRaw = u["members"];
        if (!Array.isArray(membersRaw) || membersRaw.length > MAX_REPLY_WINDOWS) {
            throw new Error("presentation-underlay-members");
        }
        const members = (membersRaw as ReadonlyArray<unknown>).map((m) => {
            if (typeof m !== "object" || m === null || Array.isArray(m)) {
                throw new Error("presentation-underlay-member");
            }
            const e = m as Record<string, unknown>;
            if (!hasExactKeys(e, ["leaf", "win", "rect"])) {
                throw new Error("presentation-underlay-member-keys");
            }
            if (!isOpaqueId(e["leaf"]) || !isOpaqueId(e["win"]) || !isCarriedRect(e["rect"])) {
                throw new Error("presentation-underlay-member-shape");
            }
            return {
                leaf: e["leaf"] as string, win: e["win"] as string,
                rect: e["rect"] as [number, number, number, number],
            };
        });
        underlay = {
            status: "found", reason: "",
            baseRev: u["baseRev"] as string,
            homeOut: u["homeOut"] as string, homeWs: u["homeWs"] as string,
            group: u["group"] as string, leaf: u["leaf"] as string, win: u["win"] as string,
            union: union as [number, number, number, number],
            outer: outer as [number, number, number, number],
            members,
        };
    } else {
        if (!hasExactKeys(u, ["status", "reason", "baseRev"])) {
            throw new Error("presentation-underlay-keys");
        }
        if (typeof u["reason"] !== "string" || !UNDERLAY_HIDE_REASONS.has(u["reason"] as string)) {
            throw new Error("presentation-underlay-reason");
        }
        const baseRev = u["baseRev"];
        if (!(baseRev === null || (typeof baseRev === "string" && isCanonicalU64(baseRev)))) {
            throw new Error("presentation-underlay-base");
        }
        underlay = {
            status: "hidden", reason: u["reason"] as WorldPresentationUnderlay extends { status: "hidden"; reason: infer R } ? R : never,
            baseRev: (baseRev as string | null) ?? null,
        };
    }
    return { foreground: o["foreground"] as string, border, underlay };
}

// Full core presentation: the shared core plus the revision, suspension
// verdict, and pager.
function parsePresentation(value: unknown): WorldPresentation {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("presentation");
    }
    const o = value as Record<string, unknown>;
    const { foreground, border, underlay } = parsePresentationCore(o);
    const pagerRaw = o["pager"];
    if (!Array.isArray(pagerRaw) || pagerRaw.length > MAX_REPLY_OUTPUTS) {
        throw new Error("presentation-pager");
    }
    const pager = (pagerRaw as ReadonlyArray<unknown>).map((s) => {
        if (typeof s !== "object" || s === null || Array.isArray(s)) {
            throw new Error("presentation-pager-out");
        }
        const e = s as Record<string, unknown>;
        if (!hasExactKeys(e, ["out", "workspaces"]) || !isOpaqueId(e["out"])) {
            throw new Error("presentation-pager-out-id");
        }
        const wsRaw = e["workspaces"];
        if (!Array.isArray(wsRaw) || wsRaw.length > MAX_REPLY_WORKSPACES) {
            throw new Error("presentation-pager-ws");
        }
        const workspaces = (wsRaw as ReadonlyArray<unknown>).map((w) => {
            if (typeof w !== "object" || w === null || Array.isArray(w)) {
                throw new Error("presentation-pager-ws-row");
            }
            const r = w as Record<string, unknown>;
            const wsKeys = Object.keys(r);
            if (
                (wsKeys.length !== 7 && wsKeys.length !== 8) ||
                !("id" in r && "ordinal" in r && "label" in r && "current" in r &&
                    "occupied" in r && "containsFocused" in r && "windows" in r) ||
                (wsKeys.length === 8 && r["trailing"] !== true)
            ) {
                throw new Error("presentation-pager-ws-keys");
            }
            if (
                !isOpaqueId(r["id"]) || typeof r["ordinal"] !== "number" ||
                !Number.isInteger(r["ordinal"] as number) || (r["ordinal"] as number) < 0 ||
                (r["ordinal"] as number) > 4294967295 ||
                typeof r["label"] !== "string" ||
                typeof r["current"] !== "boolean" || typeof r["occupied"] !== "boolean" ||
                typeof r["containsFocused"] !== "boolean"
            ) {
                throw new Error("presentation-pager-ws-shape");
            }
            const winsRaw = r["windows"];
            if (!Array.isArray(winsRaw) || winsRaw.length > MAX_REPLY_WINDOWS) {
                throw new Error("presentation-pager-wins");
            }
            const windows = (winsRaw as ReadonlyArray<unknown>).map((x) => {
                if (typeof x !== "object" || x === null || Array.isArray(x)) {
                    throw new Error("presentation-pager-win");
                }
                const z = x as Record<string, unknown>;
                if (!hasExactKeys(z, ["win", "frame"]) || !isOpaqueId(z["win"]) || !isCarriedRect(z["frame"])) {
                    throw new Error("presentation-pager-win-shape");
                }
                return { win: z["win"] as string, frame: z["frame"] as [number, number, number, number] };
            });
            return {
                id: r["id"] as string, ordinal: r["ordinal"] as number, label: r["label"] as string,
                current: r["current"] as boolean, occupied: r["occupied"] as boolean,
                containsFocused: r["containsFocused"] as boolean,
                trailing: wsKeys.length === 8, windows,
            };
        });
        return { out: e["out"] as string, workspaces };
    });
    if (
        (Object.keys(o).length !== 5 && Object.keys(o).length !== 6) ||
        !["foreground", "rev", "border", "underlay", "pager"].every((k) => k in o) ||
        (Object.keys(o).length === 6 && !("suspendedOutput" in o))
    ) {
        throw new Error("presentation-keys");
    }
    if (typeof o["rev"] !== "string" || !isCanonicalU64(o["rev"] as string)) {
        throw new Error("presentation-rev");
    }
    // suspendedOutput is required-or-absent: an absent key fills null, an
    // explicit null (or any non-id) refuses.
    // The handshake's nonOverlayPager capability does not change this
    // reply shape. KWin declares false, so core omits the suspended screen.
    let suspendedOutput: string | null = null;
    if ("suspendedOutput" in o) {
        const suspendedRaw = o["suspendedOutput"];
        if (typeof suspendedRaw !== "string" || !isOpaqueId(suspendedRaw)) {
            throw new Error("presentation-suspended");
        }
        suspendedOutput = suspendedRaw;
    }
    return {
        foreground,
        rev: o["rev"] as string,
        suspendedOutput,
        border,
        underlay,
        pager,
    };
}

// Projection presentation (ReadWorldPresentation): exactly the renderer-read
// {foreground, border, underlay}. The core reply's revision, suspension
// verdict, and pager are not projected; any extra key refuses.
function parsePresentationProjection(value: unknown): WorldPresentationProjection {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("presentation");
    }
    const o = value as Record<string, unknown>;
    if (!hasExactKeys(o, ["foreground", "border", "underlay"])) {
        throw new Error("presentation-keys");
    }
    return parsePresentationCore(o);
}

// Presentation-lane reply (ReadWorldPresentation): the exact cached
// projection shape `project_reply` plus the serving generation, the read
// correlation, and the causal coverage, bound by `project_read`: exactly
// {v,outcome,gen,req,rev,obs,coveredInstance,coveredInvalid,windows,
// presentation,preview}. No scope, workspace, or output rows, no core
// transport bindings (adapter/source/nativeInvalid/clock), no readiness/
// consumed flags, no one-shot lanes (result, transfers, effects, gesture/
// operation settlement, warp), and no retained write tokens (window rows
// carry no frame_op and no automaticClear state; any carried token refuses).
// Window rows share the core row parser minus the token. `presentation` is
// exactly {foreground, border, underlay}. `preview` is the trimmed
// renderer-only drop preview (carried paint `rect`, mover-home source,
// insertion-neighbor window, plus the producing-gesture identity or nulls
// when unproven) or null; any other shape refuses. `coveredInstance`/
// `coveredInvalid` are the causal witness the cached capture covered (nulls
// when unproven); non-null values must be an opaque instance and a canonical
// counter.
function parsePreview(value: unknown): WorldPreview | null {
    if (value === null) {
        return null;
    }
    if (typeof value !== "object" || Array.isArray(value)) {
        throw new Error("presentation-preview");
    }
    const o = value as Record<string, unknown>;
    if (
        Object.keys(o).length !== 6 ||
        !("rect" in o && "sourceOut" in o && "sourceWs" in o && "win" in o &&
            "producerInstance" in o && "producerSerial" in o)
    ) {
        throw new Error("presentation-preview-keys");
    }
    if (!isCarriedRect(o["rect"])) {
        throw new Error("presentation-preview-rect");
    }
    if (!isOpaqueId(o["sourceOut"]) || !isOpaqueId(o["sourceWs"]) || !isOpaqueId(o["win"])) {
        throw new Error("presentation-preview-id");
    }
    const producerInstance = o["producerInstance"];
    const producerSerial = o["producerSerial"];
    if (producerInstance !== null && !isOpaqueId(producerInstance)) {
        throw new Error("presentation-preview-producer");
    }
    if (
        producerSerial !== null &&
        (typeof producerSerial !== "string" || !isCanonicalU64(producerSerial) || producerSerial === "0")
    ) {
        throw new Error("presentation-preview-producer");
    }
    if ((producerInstance === null) !== (producerSerial === null)) {
        throw new Error("presentation-preview-producer");
    }
    return {
        rect: o["rect"] as [number, number, number, number],
        sourceOut: o["sourceOut"] as string,
        sourceWs: o["sourceWs"] as string,
        win: o["win"] as string,
        producerInstance: producerInstance as string | null,
        producerSerial: producerSerial as string | null,
    };
}
function parsePresentationReply(r: Record<string, unknown>, gen: string): WorldPresentationReply | null {
    if (!hasExactKeys(r, ["v", "outcome", "gen", "req", "rev", "obs", "coveredInstance", "coveredInvalid", "windows", "presentation", "preview"])) {
        return null;
    }
    if (r["outcome"] !== "presentation" || r["gen"] !== gen) {
        return null;
    }
    if (typeof r["req"] !== "string" || !isCorrelationId(r["req"] as string)) {
        return null;
    }
    const rev = r["rev"];
    const obs = r["obs"];
    if (typeof rev !== "string" || !isCanonicalU64(rev) || typeof obs !== "string" || !isCanonicalU64(obs)) {
        return null;
    }
    const coveredInstance = r["coveredInstance"];
    const coveredInvalid = r["coveredInvalid"];
    if (coveredInstance !== null && !isOpaqueId(coveredInstance)) {
        return null;
    }
    if (coveredInvalid !== null && (typeof coveredInvalid !== "string" || !isCanonicalU64(coveredInvalid))) {
        return null;
    }
    if ((coveredInstance === null) !== (coveredInvalid === null)) {
        return null;
    }
    const winRaw = r["windows"];
    if (!Array.isArray(winRaw) || winRaw.length > MAX_REPLY_WINDOWS) {
        return null;
    }
    try {
        const windows = (winRaw as ReadonlyArray<unknown>).map(parsePresentationWindowRow);
        const seenWins = new Set<string>();
        for (const w of windows) {
            if (seenWins.has(w.win)) {
                throw new Error("duplicate-window");
            }
            seenWins.add(w.win);
        }
        const presentation = parsePresentationProjection(r["presentation"]);
        const preview = parsePreview(r["preview"]);
        return {
            outcome: "presentation", gen, req: r["req"] as string, rev, obs,
            coveredInstance: coveredInstance as string | null,
            coveredInvalid: coveredInvalid as string | null,
            windows, presentation, preview,
        };
    } catch (error) {
        void error;
        return null;
    }
}

const RESULT_OPS = new Set(["toggle-float", "maximize", "directional", "rejected", "migrate-workspace"]);
const DIRECTIONAL_CAUSES = new Set(["no-target", "unknown-window", "focus-present", "no-source", "no-adjacent-output"]);

// Strict retained dragPreview parse (mirrors tiler-protocol
// decode_drag_preview): null means no active preview; any present object
// must carry exact keys {id, rev, domainOut, domainWs, sourceOut, sourceWs,
// rect, hover, win} with canonical quoted u64 id/rev and valid geometry/hover.
function parseDragPreview(value: unknown): WorldDragPreview | null {
    if (value === null) {
        return null;
    }
    if (value === undefined || typeof value !== "object" || Array.isArray(value)) {
        throw new Error("drag-preview");
    }
    const o = value as Record<string, unknown>;
    if (!hasExactKeys(o, ["id", "rev", "domainOut", "domainWs", "sourceOut", "sourceWs", "rect", "hover", "win"])) {
        throw new Error("drag-preview-keys");
    }
    const id = (v: unknown): string => {
        if (!isOpaqueId(v)) {
            throw new Error("drag-preview-id");
        }
        return v as string;
    };
    const rect = (v: unknown): [number, number, number, number] => {
        if (!isCarriedRect(v)) {
            throw new Error("drag-preview-rect");
        }
        return v;
    };
    const u64 = (v: unknown): string => {
        if (typeof v !== "string" || !isCanonicalU64(v)) {
            throw new Error("drag-preview-u64");
        }
        return v;
    };
    const hoverRaw = o["hover"];
    let hover: WorldDragHover | null = null;
    if (hoverRaw !== null) {
        if (typeof hoverRaw !== "object" || Array.isArray(hoverRaw)) {
            throw new Error("drag-preview-hover");
        }
        const h = hoverRaw as Record<string, unknown>;
        if (!hasExactKeys(h, ["domainOut", "domainWs", "leaf", "win", "rev", "prior", "priorOut", "priorWs"])) {
            throw new Error("drag-preview-hover-keys");
        }
        const priorRaw = h["prior"];
        let prior: { group: string; edge: "left" | "right" | "top" | "bottom" | "center" } | null = null;
        if (priorRaw !== null) {
            if (typeof priorRaw !== "object" || Array.isArray(priorRaw)) {
                throw new Error("drag-preview-prior");
            }
            const p = priorRaw as Record<string, unknown>;
            if (!hasExactKeys(p, ["group", "edge"])) {
                throw new Error("drag-preview-prior-keys");
            }
            const edge = p["edge"];
            if (typeof edge !== "string" || !DRAG_EDGES.has(edge)) {
                throw new Error("drag-preview-prior-edge");
            }
            prior = { group: id(p["group"]), edge: edge as "left" | "right" | "top" | "bottom" | "center" };
        }
        hover = {
            domainOut: id(h["domainOut"]), domainWs: id(h["domainWs"]),
            leaf: id(h["leaf"]), win: id(h["win"]), rev: u64(h["rev"]),
            prior, priorOut: id(h["priorOut"]), priorWs: id(h["priorWs"]),
        };
    }
    return {
        id: u64(o["id"]),
        rev: u64(o["rev"]),
        domainOut: id(o["domainOut"]),
        domainWs: id(o["domainWs"]),
        sourceOut: id(o["sourceOut"]),
        sourceWs: id(o["sourceWs"]),
        rect: rect(o["rect"]),
        hover,
        win: id(o["win"]),
    };
}

// Strict TakeCommandResult parse (mirrors tiler-core
// world_report::CommandResult without DragPreview): null means the snapshot
// alone is the outcome; any present object must match its op shape
// exactly, with exact key sets.
function parseResult(value: unknown): WorldReplyResult | null {
    if (value === null) {
        return null;
    }
    if (value === undefined || typeof value !== "object" || Array.isArray(value)) {
        throw new Error("result");
    }
    const o = value as Record<string, unknown>;
    const op = o["op"];
    if (typeof op !== "string" || !RESULT_OPS.has(op)) {
        throw new Error("result-op");
    }
    const id = (v: unknown): string => {
        if (!isOpaqueId(v)) {
            throw new Error("result-id");
        }
        return v as string;
    };
    if (op === "toggle-float") {
        const keys = Object.keys(o);
        // Explicit-tile no-space retry marker: present only when true;
        // present-but-false refuses.
        if (
            (keys.length !== 3 && keys.length !== 4) ||
            !("op" in o && "win" in o && "rect" in o) ||
            (keys.length === 4 && o["noSpace"] !== true)
        ) {
            throw new Error("result-float-keys");
        }
        const rectRaw = o["rect"];
        if (rectRaw !== null && !isCarriedRect(rectRaw)) {
            throw new Error("result-rect");
        }
        return {
            op: "toggle-float", win: id(o["win"]),
            rect: (rectRaw as [number, number, number, number] | null) ?? null,
            noSpace: keys.length === 4,
        };
    }
    if (op === "maximize") {
        if (!hasExactKeys(o, ["op", "win", "maximized", "clearFullscreen", "wasMaximized"])) {
            throw new Error("result-maximize-keys");
        }
        const maximized = o["maximized"];
        const clearFullscreen = o["clearFullscreen"];
        const wasMaximized = o["wasMaximized"];
        if (typeof maximized !== "boolean" || typeof clearFullscreen !== "boolean" || typeof wasMaximized !== "boolean") {
            throw new Error("result-maximize");
        }
        return {
            op: "maximize", win: id(o["win"]),
            maximized, clearFullscreen, wasMaximized,
        };
    }
    if (op === "directional") {
        if (!hasExactKeys(o, ["op", "outcome", "win", "rect", "cause"])) {
            throw new Error("result-directional-keys");
        }
        if (typeof o["outcome"] !== "string") {
            throw new Error("result-directional-outcome");
        }
        const outcome = o["outcome"];
        if (
            outcome !== "focus-refused-floating" && outcome !== "move-refused-floating" &&
            outcome !== "focus-refused-workspace-floating" && outcome !== "move-refused-workspace-floating" &&
            outcome !== "move-refused-fullscreen" && outcome !== "focus-refused-maximize" &&
            outcome !== "focus-float-retained" && outcome !== "focus-unfocused-retained" &&
            outcome !== "focus-float-refused-stale" && outcome !== "move-float-refused-stale" &&
            outcome !== "move-float-refused-invalid-geometry" && outcome !== "move-float-refused-constraints" &&
            outcome !== "move-float-unknown-output" && outcome !== "focus-float-applied" &&
            outcome !== "move-float-applied" && outcome !== "move-maximize-clear"
        ) {
            throw new Error("result-directional-outcome");
        }
        const winRaw = o["win"];
        if (winRaw !== null && !isOpaqueId(winRaw)) {
            throw new Error("result-directional-win");
        }
        const rectRaw = o["rect"];
        if (rectRaw !== null && !isCarriedRect(rectRaw)) {
            throw new Error("result-rect");
        }
        const causeRaw = o["cause"];
        if (causeRaw !== null && (typeof causeRaw !== "string" || !DIRECTIONAL_CAUSES.has(causeRaw))) {
            throw new Error("result-directional-cause");
        }
        return {
            op: "directional",
            outcome: outcome as Extract<WorldReplyResult, { op: "directional" }>["outcome"],
            win: winRaw as string | null,
            rect: rectRaw as [number, number, number, number] | null,
            cause: causeRaw as Extract<WorldReplyResult, { op: "directional" }>["cause"],
        };
    }
    if (op === "rejected") {
        if (!hasExactKeys(o, ["op", "kind"])) {
            throw new Error("result-rejected-keys");
        }
        if (typeof o["kind"] !== "string" || !REJECT_KINDS.has(o["kind"] as string)) {
            throw new Error("result-kind");
        }
        return { op: "rejected", kind: o["kind"] as WorldRejectKind };
    }
    // migrate-workspace
    if (!hasExactKeys(o, ["op", "direction", "sourceOut", "sourceWs", "targetOut", "targetWs", "members", "floats"])) {
        throw new Error("result-migration-keys");
    }
    if (typeof o["direction"] !== "string" || !DIRECTIONS.has(o["direction"] as string)) {
        throw new Error("result-direction");
    }
    const membersRaw = o["members"];
    if (!Array.isArray(membersRaw) || membersRaw.length > MAX_REPLY_WINDOWS) {
        throw new Error("result-members");
    }
    const members = (membersRaw as ReadonlyArray<unknown>).map((m) => id(m));
    const floats = o["floats"];
    if (typeof floats !== "number" || !Number.isInteger(floats) || floats < 0) {
        throw new Error("result-floats");
    }
    return {
        op: "migrate-workspace", direction: o["direction"] as string,
        sourceOut: id(o["sourceOut"]), sourceWs: id(o["sourceWs"]),
        targetOut: id(o["targetOut"]), targetWs: id(o["targetWs"]),
        members, floats,
    };
}

// Strict capture-local positional outcome (broker
// world_reply_write::write_inline_result): one closed row per input position.
// `ready` carries exactly outcome+result with the same closed command-result
// decoder as the take lane (null means the snapshot alone is the outcome);
// `failed` carries string kind+message; `not-run` carries only its outcome.
// Unknown keys or outcomes refuse the whole reply.
function parseInlineResult(value: unknown): WorldInlineResult {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("inline-result");
    }
    const o = value as Record<string, unknown>;
    const outcome = o["outcome"];
    if (outcome === "ready") {
        if (!hasExactKeys(o, ["outcome", "result"])) {
            throw new Error("inline-result-ready-keys");
        }
        return { outcome: "ready", result: parseResult(o["result"]) };
    }
    if (outcome === "failed") {
        if (!hasExactKeys(o, ["outcome", "kind", "message"])) {
            throw new Error("inline-result-failed-keys");
        }
        if (typeof o["kind"] !== "string" || typeof o["message"] !== "string") {
            throw new Error("inline-result-failed");
        }
        return { outcome: "failed", kind: o["kind"] as string, message: o["message"] as string };
    }
    if (outcome === "not-run") {
        if (!hasExactKeys(o, ["outcome"])) {
            throw new Error("inline-result-not-run-keys");
        }
        return { outcome: "not-run" };
    }
    throw new Error("inline-result-outcome");
}

export {
    FULL_WINDOW_KEYS, parseDragPreview, parseFocusRequestRow, parseInlineResult, parsePresentation,
    parsePresentationReply, parseResult, parseWindowFields,
};
// Core window row (exact v4, 18 keys): the actuator lane always carries
// the retained write tokens and the visibility/state lanes (possibly
// empty/null), never an absent key. Any unknown (retired or future) field
// refuses.
function parseVisibilityTarget(value: unknown): WorldReplyVisibility {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("visibility-keys");
    }
    const o = value as Record<string, unknown>;
    if (!hasExactKeys(o, ["shown", "rev", "fallback"])) {
        throw new Error("visibility-keys");
    }
    if (
        typeof o["shown"] !== "boolean" || typeof o["rev"] !== "string" ||
        !isCanonicalU64(o["rev"] as string) || typeof o["fallback"] !== "boolean"
    ) {
        throw new Error("visibility");
    }
    // A show never carries hide-fallback permission.
    if ((o["shown"] as boolean) && (o["fallback"] as boolean)) {
        throw new Error("visibility-show-fallback");
    }
    return { shown: o["shown"] as boolean, rev: o["rev"] as string, fallback: o["fallback"] as boolean };
}

function parseStateTarget(value: unknown, allowAutomaticClear: boolean): WorldReplyStateTarget {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("state-keys");
    }
    const o = value as Record<string, unknown>;
    const requiredKeys = ["property", "value", "auth", "reason", "cmdSeq"];
    const hasAuto = allowAutomaticClear && "automaticClear" in o;
    const expectedKeys = hasAuto ? [...requiredKeys, "automaticClear"] : requiredKeys;
    if (!hasExactKeys(o, expectedKeys)) {
        throw new Error("state-keys");
    }
    if (typeof o["property"] !== "string" || !STATE_PROPERTIES.has(o["property"] as string)) {
        throw new Error("state-property");
    }
    if (typeof o["value"] !== "boolean") {
        throw new Error("state-value");
    }
    const property = o["property"] as WorldReplyStateTarget["property"];
    const targetValue = o["value"] as boolean;
    if (hasAuto) {
        if (o["automaticClear"] !== true || property !== "maximized" || targetValue !== false) {
            throw new Error("state-automatic-clear");
        }
    }
    const { auth, reason } = parseAuthorityPair(o, "auth", "reason");
    const base: WorldReplyStateTarget = {
        property,
        value: targetValue, auth, reason,
        cmdSeq: optU64orNull(o["cmdSeq"]),
    };
    if (hasAuto) {
        base.automaticClear = true;
    }
    return base;
}

// Presentation window keys: the shared row without the retained write token.
// The full core row adds `frame_op` on top.
const PRESENTATION_WINDOW_KEYS: ReadonlyArray<string> = [
    "win", "out", "ws", "alloc", "frame",
    "frame_auth", "frame_hold", "member_auth", "member_hold",
    "floating", "float_origin", "cmdSeq",
    "visibility", "visibility_auth", "visibility_hold", "state",
];
const FULL_WINDOW_KEYS: ReadonlyArray<string> = [...PRESENTATION_WINDOW_KEYS, "frame_op"];

// Shared row parse for every field except the retained float-placement token.
// `allowAutomaticClear` is true only for full core rows; the projection refuses
// automaticClear state targets through exact state keys.
function parseWindowFields(o: Record<string, unknown>, allowAutomaticClear: boolean): WorldPresentationWindow {
    if (
        !isOpaqueId(o["win"]) || !isOpaqueId(o["out"]) || !isOpaqueId(o["ws"]) ||
        typeof o["floating"] !== "boolean" ||
        (o["float_origin"] !== "" && o["float_origin"] !== "capacity")
    ) {
        throw new Error("win");
    }
    const alloc = o["alloc"];
    const frame = o["frame"];
    if (!(alloc === null || isCarriedRect(alloc)) || !(frame === null || isCarriedRect(frame))) {
        throw new Error("rect");
    }
    const framePair = parseAuthorityPair(o, "frame_auth", "frame_hold");
    const memberPair = parseAuthorityPair(o, "member_auth", "member_hold");
    const visibilityPair = parseAuthorityPair(o, "visibility_auth", "visibility_hold");
    const visibilityRaw = o["visibility"];
    const visibility = visibilityRaw === null ? null : parseVisibilityTarget(visibilityRaw);
    const stateRaw = o["state"];
    if (!Array.isArray(stateRaw) || stateRaw.length > MAX_STATE_TARGETS_PER_WINDOW) {
        throw new Error("state-count");
    }
    const seen = new Set<string>();
    const state = (stateRaw as ReadonlyArray<unknown>).map((item) => {
        const target = parseStateTarget(item, allowAutomaticClear);
        if (seen.has(target.property)) {
            throw new Error("state-target-count");
        }
        seen.add(target.property);
        return target;
    });
    return {
        win: o["win"] as string, out: o["out"] as string, ws: o["ws"] as string,
        alloc: (alloc as [number, number, number, number] | null) ?? null,
        frame: (frame as [number, number, number, number] | null) ?? null,
        frame_auth: framePair.auth, frame_hold: framePair.reason,
        member_auth: memberPair.auth, member_hold: memberPair.reason,
        floating: o["floating"] as boolean, float_origin: o["float_origin"] as "" | "capacity",
        cmdSeq: optU64orNull(o["cmdSeq"]),
        visibility,
        visibility_auth: visibilityPair.auth, visibility_hold: visibilityPair.reason,
        state,
    };
}

// Presentation window row (ReadWorldPresentation): the projection strips the
// retained write tokens server-side, so the row carries exactly the shared
// row keys (no frame_op, no automaticClear state); any other key refuses.
function parsePresentationWindowRow(e: unknown): WorldPresentationWindow {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("win");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, PRESENTATION_WINDOW_KEYS)) {
        throw new Error("win-keys");
    }
    return parseWindowFields(o, false);
}
