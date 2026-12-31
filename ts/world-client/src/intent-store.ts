// Opaque intent store controller (native membership transport only, never policy).
//
// The core owns the inner `data` bytes; this controller stores them unchanged,
// never interprets inner JSON, and never synthesizes membership. One bounded
// ReadFloatIntent per generation hydrates the verified durable map before the
// first admissible report; every accepted core `intentDesired` row replaces
// that window's latest target (string means exact saved bytes, null means
// explicit desired slot absence, missing rows carry no storage authority and
// never delete). The reconciler compares the latest desired target against
// verified durable storage and persists the converged full snapshot through
// WriteFloatIntent only on difference; equality means zero disk writes.
// Same Planner service, intent methods only.
//
// v1 membership payloads are unsupported with no conversion: a non-v2 store
// body degrades empty, the next covering write replaces. The byte contents
// under this controller are never logged: logs carry only the validated
// correlation (or `-`), op, outcome, record counts, and fixed reasons.
//
// Fences (never polling, never timer retry): every read/write carries a nonce
// plus the sending generation; a stopped controller, a superseded nonce, a
// rotated generation, or a foreign correlation drops the callback. Seed
// imports touch the durable map only and never overwrite the runtime desired
// target, so late imports cannot overwrite runtime choices. A failed seed
// round still clears the report-visible durable map and settles startup
// degraded at the same deadline, but an unverified failure (timeout,
// transport, locally malformed or unreadable reply, degraded/rejected
// verdicts other than the two verified-empty ones) leaves the storage base
// unknown: the first callback stays listened-for for a late verified
// success (ok rows, or broker verified-empty) arriving before the first
// save is sent, in the same generation. That late original becomes the
// storage-only merge base (never late-imported to the report); arriving
// after a save was dispatched (even failed or in flight), or from a dead
// generation, it is ignored. No reread is ever issued.
// Broker-verified corrupt / namespace-mismatch establish the empty base
// with no reread. A save sent while still unverified writes the known rows
// as before and logs the risk that prior saved rows may be lost. A late
// or failed write settles its completion exactly once
// and never authorizes dependent native writes. Replies are closed-shape per
// outcome with exact counts: ok requires stored === returned ===
// records.length, stored requires stored === sent rows; anything else
// settles degraded (seed) or false (write), never synthesized success.

import { hasExactKeys, isCorrelationId, isOpaqueId, utf8ByteLength, WORLD_MAX_REPLY_BYTES, WORLD_MAX_REQUEST_BYTES } from "./index";
import type { WorldIntentDesire } from "./index";

export const INTENT_STORE_VERSION = 2;
export const INTENT_READ_METHOD = "ReadFloatIntent";
export const INTENT_WRITE_METHOD = "WriteFloatIntent";
export const INTENT_STORE_TIMEOUT_MS = 2000;
export const INTENT_MAX_RECORDS = 10000;
export const INTENT_MAX_DATA_BYTES = 8192;
// Shared empty set for flights with no recovered-only rows (the normal
// verified path allocates no recovery state at all).
const NO_RECOVERED_ROWS: ReadonlySet<string> = new Set();

// Window-id normalisation: a single exact braced-UUID spelling
// unwraps to its bare opaque form, anything already opaque rides
// unchanged, everything else rejects. Decimal stable-sequence ids
// are always opaque here; the unwrap stays because stored bytes
// are the broker/core's and existing hosts keep their behaviour.
const INTENT_ID_MAX_LEN = 128;

function intentIdOpaque(value: unknown): value is string {
    if (typeof value !== "string" || value.length === 0 || value.length > INTENT_ID_MAX_LEN) {
        return false;
    }
    for (let index = 0; index < value.length; index += 1) {
        const code = value.charCodeAt(index);
        const alnum =
            (code >= 48 && code <= 57) || (code >= 65 && code <= 90) || (code >= 97 && code <= 122);
        if (!(alnum || code === 45 || code === 95 || code === 46)) {
            return false;
        }
    }
    return true;
}

function intentHexRun(text: string): boolean {
    if (text.length === 0) {
        return false;
    }
    for (let index = 0; index < text.length; index += 1) {
        const code = text.charCodeAt(index);
        const digit = code >= 48 && code <= 57;
        const lower = code >= 97 && code <= 102;
        const upper = code >= 65 && code <= 70;
        if (!(digit || lower || upper)) {
            return false;
        }
    }
    return true;
}

function intentUuidText(text: string): boolean {
    const parts = text.split("-");
    const lens: readonly number[] = [8, 4, 4, 4, 12];
    if (parts.length !== lens.length) {
        return false;
    }
    for (let index = 0; index < lens.length; index += 1) {
        const part = parts[index] as string;
        if (part.length !== (lens[index] as number) || !intentHexRun(part)) {
            return false;
        }
    }
    return true;
}

function intentUnwrapBraced(text: string): string | null {
    if (text.length !== 38 || !text.startsWith("{") || !text.endsWith("}")) {
        return null;
    }
    const inner = text.slice(1, 37);
    if (!intentUuidText(inner) || !intentIdOpaque(inner)) {
        return null;
    }
    return inner;
}

function normalizeIntentWinId(value: unknown): string | null {
    // String-only: non-string window ids never coerce through String()
    // (a numeric or boolean id must not silently become its spelling).
    if (typeof value !== "string") {
        return null;
    }
    if (intentIdOpaque(value)) {
        return value;
    }
    return intentUnwrapBraced(value);
}

export interface WorldIntentStoreRoute {
    readonly service: string;
    readonly object: string;
    readonly iface: string;
}

export interface WorldIntentStoreTransport {
    readonly route: WorldIntentStoreRoute;
    readonly call: (
        service: string, path: string, iface: string, method: string,
        payload: string, callback: (reply: unknown) => void,
    ) => void;
    readonly scheduleOnce: (delayMs: number, callback: () => void) => () => void;
    readonly log: (message: string) => void;
    readonly isStopped: () => boolean;
    readonly getGeneration: () => string | null;
    // Single kick when a seed round settles (imported or degraded): the entry
    // redispatches once, never a poll or a retry.
    readonly onHydrated: () => void;
    // Runtime debug-logging gate: absent reads as enabled (offline unit
    // doubles keep their full line set); the entry always passes its
    // cached debugLogging predicate.
    readonly isDebugEnabled?: () => boolean;
}

export interface WorldIntentRecord {
    readonly win: string;
    readonly data: string;
}

export interface WorldIntentStore {
    readonly enabled: boolean;
    // True once the seed round for this exact generation settled (imported
    // or degraded). Disabled controllers read hydrated without bus traffic.
    readonly isHydrated: (gen: string | null) => boolean;
    // Fire one bounded read for this generation. Supersedes an outstanding
    // round; no-ops while that same round is outstanding. A new generation
    // clears the desired target; the durable map is replaced by the seed
    // verdict (imported or degraded-empty).
    readonly seed: (gen: string | null) => void;
    // Exact durable bytes for the live-joined report: only records whose
    // subject is in the captured native set ride. Out-of-scope records stay
    // stored.
    readonly recordsForReport: (live: ReadonlySet<string>) => WorldIntentRecord[];
    // Replace the latest desired target with the accepted reply's full
    // projection. Missing rows carry no authority and leave storage alone;
    // null is retained as an explicit desired absence. Ignores stale
    // generations, stopped controllers, and disabled controllers. True when
    // the desired map changed.
    readonly setDesired: (
        desires: ReadonlyArray<WorldIntentDesire>,
        gen: string | null,
    ) => boolean;
    // True when the latest desired target differs from verified durable
    // storage and a covering write is owed. Equality (including empty
    // desired) means zero disk writes.
    readonly needsWrite: () => boolean;
    // Persist the converged snapshot (durable plus desired applied;
    // out-of-scope durable records retained; desired null clears). The
    // completion reports explicit success exactly once: true only on a
    // bound `stored` reply, false on every failure, fence, or stop. On
    // success the durable map becomes the captured sent snapshot; newer
    // desired arrivals stay desired until the next covering write. Never
    // authorizes dependent native writes.
    readonly persist: (onSettled?: (ok: boolean) => void) => void;
    readonly stop: () => void;
}

function sanitizeCorrelation(value: string): string {
    return isCorrelationId(value) ? value : "-";
}

const WRITE_FAILURE_REASONS: ReadonlySet<string> = new Set([
    "invalid-request", "invalid-members", "unauthorized", "not-compositor-owner",
    "store-unavailable", "namespace-unavailable", "unavailable",
]);
const READ_DEGRADED_REASONS: ReadonlySet<string> = new Set([
    "namespace-unavailable", "unreadable", "corrupt", "namespace-mismatch",
    ...WRITE_FAILURE_REASONS,
]);

function fixedReason(value: unknown, fallback: string): string {
    if (typeof value === "string" && value.length > 0 && value.length <= 64 &&
        /^[a-z-]+$/.test(value)) {
        return value;
    }
    return fallback;
}

function isRecordRow(value: unknown): value is { win: string; data: string } {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        return false;
    }
    const o = value as Record<string, unknown>;
    if (Object.keys(o).length !== 2 || typeof o["win"] !== "string" || typeof o["data"] !== "string") {
        return false;
    }
    return normalizeIntentWinId(o["win"]) !== null && utf8ByteLength(o["data"] as string) <= INTENT_MAX_DATA_BYTES;
}

// Closed-shape read-reply classification shared by the seed round and a
// late first-read reply. Broker
// verdicts corrupt / namespace-mismatch are verified-empty (the bytes on
// disk are unusable or belong to a stale namespace, so a covering write
// may replace them); every other failure is unverified: the disk truth is
// unknown and a later save must not silently drop rows it never saw.
type ReadClass =
    | { kind: "ok"; rows: Map<string, string> }
    | { kind: "verifiedEmpty"; reason: string }
    | { kind: "unknown"; reason: string }
    | { kind: "foreign" };

function classifyReadReply(reply: unknown, correlation: string): ReadClass {
    if (typeof reply !== "string" || utf8ByteLength(reply) > WORLD_MAX_REPLY_BYTES) {
        return { kind: "unknown", reason: "unreadable" };
    }
    let value: unknown;
    try {
        value = JSON.parse(reply);
    } catch (error) {
        void error;
        return { kind: "unknown", reason: "corrupt" };
    }
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        return { kind: "unknown", reason: "corrupt" };
    }
    const r = value as Record<string, unknown>;
    if (r["v"] !== INTENT_STORE_VERSION || typeof r["outcome"] !== "string") {
        return { kind: "unknown", reason: "corrupt" };
    }
    if (r["correlation_id"] !== correlation) {
        if (typeof r["correlation_id"] === "string") {
            // Foreign correlation: never this round's ack. Stay owed.
            return { kind: "foreign" };
        }
        return { kind: "unknown", reason: "corrupt" };
    }
    const outcome = r["outcome"] as string;
    if (outcome === "ok") {
        if (!hasExactKeys(r, ["v", "correlation_id", "outcome", "records", "stored", "returned"])) {
            return { kind: "unknown", reason: "corrupt" };
        }
        const rows = r["records"];
        if (!Array.isArray(rows) || rows.length > INTENT_MAX_RECORDS) {
            return { kind: "unknown", reason: "corrupt" };
        }
        const seen = new Set<string>();
        const next = new Map<string, string>();
        for (const row of rows) {
            if (!isRecordRow(row)) {
                return { kind: "unknown", reason: "corrupt" };
            }
            const win = normalizeIntentWinId((row as { win: string }).win) as string;
            if (seen.has(win)) {
                return { kind: "unknown", reason: "corrupt" };
            }
            seen.add(win);
            next.set(win, (row as { data: string }).data);
        }
        // Closed counts: the server stores and returns the same snapshot,
        // so both counts must equal the row count.
        if (!Number.isInteger(r["stored"]) || (r["stored"] as number) !== next.size ||
            !Number.isInteger(r["returned"]) || (r["returned"] as number) !== next.size) {
            return { kind: "unknown", reason: "corrupt" };
        }
        return { kind: "ok", rows: next };
    }
    if (outcome === "degraded") {
        if (!hasExactKeys(r, ["v", "correlation_id", "outcome", "records", "stored", "returned", "reason"])) {
            return { kind: "unknown", reason: "corrupt" };
        }
        if (!Array.isArray(r["records"]) || (r["records"] as unknown[]).length !== 0 ||
            r["stored"] !== 0 || r["returned"] !== 0) {
            return { kind: "unknown", reason: "corrupt" };
        }
        const reason = READ_DEGRADED_REASONS.has(fixedReason(r["reason"], ""))
            ? (r["reason"] as string)
            : "degraded";
        if (reason === "corrupt" || reason === "namespace-mismatch") {
            return { kind: "verifiedEmpty", reason };
        }
        return { kind: "unknown", reason };
    }
    if (outcome === "rejected") {
        if (!hasExactKeys(r, ["v", "correlation_id", "outcome", "records", "reason"])) {
            return { kind: "unknown", reason: "corrupt" };
        }
        if (!Array.isArray(r["records"]) || (r["records"] as unknown[]).length !== 0) {
            return { kind: "unknown", reason: "corrupt" };
        }
        const reason = READ_DEGRADED_REASONS.has(fixedReason(r["reason"], ""))
            ? (r["reason"] as string)
            : "rejected";
        return { kind: "unknown", reason };
    }
    return { kind: "unknown", reason: "malformed" };
}

export function createWorldIntentStore(transport: WorldIntentStoreTransport, enabled: boolean): WorldIntentStore {
    const debugOn = (): boolean => transport.isDebugEnabled?.() ?? true;
    // Verified durable storage: the last seeded or successfully stored
    // snapshot. Desired target: the latest accepted core projection.
    const durable = new Map<string, string>();
    const desired = new Map<string, string | null>();
    // Believed on-disk snapshot used only as the write merge base.
    // Null means unverified (the seed round failed in a way that leaves
    // the disk truth unknown); a verified ok or verified-empty seed, a
    // successful late original read, or a stored write establishes it. On the
    // normal verified path it simply aliases `durable` (no duplicate
    // snapshot); it becomes a distinct map only when a recovery yields
    // rows, which must never be late-imported into the report-visible
    // durable map above.
    let storageBase: Map<string, string> | null = null;
    // Writes actually sent; a recovery result is usable only while this
    // count is unchanged since the failure that prompted it.
    let savesSent = 0;
    // The first read of a failed seed round, kept listening for a late
    // success arriving before any save is sent.
    let lateSeedNonce: number | null = null;
    let lateSeedSaves = 0;
    // Durable-truth fencing for write settlements: a seed import or a
    // degraded clear replaces the durable base wholesale, so a write
    // flight sent against the older base must not apply its captured
    // snapshot over the newer base when its ack arrives late. Write
    // flights also settle out of order against each other, so only a
    // strictly newer nonce than the last applied write may replace the
    // snapshot. Bumped on every seed import and degraded clear.
    let durableBaseEpoch = 0;
    let lastAppliedWriteNonce = 0;
    // Last generation whose seed round settled (imported or degraded);
    // undefined before the first settlement.
    let hydratedGen: string | null | undefined;
    let seedNonce = 0;
    let seedOutstanding: number | null = null;
    let seedGen: string | null = null;
    let seedTimerCancel: (() => void) | null = null;
    let seedCorrelation = "-";
    let writeNonce = 0;
    interface WriteFlight {
        done: (ok: boolean) => void;
        cancelTimer: () => void;
        settled: boolean;
    }
    const pendingWrites = new Map<number, WriteFlight>();
    let stopped = false;

    const cancelSeedTimer = (): void => {
        try {
            seedTimerCancel?.();
        } catch (error) {
            void error;
        }
        seedTimerCancel = null;
    };

    const finishSeed = (nonce: number, settledGen: string | null, outcome: string, extra: string | (() => string)): void => {
        if (seedOutstanding !== nonce) {
            return;
        }
        seedOutstanding = null;
        cancelSeedTimer();
        hydratedGen = settledGen;
        if (outcome !== "ok" || debugOn()) {
            transport.log(
                `omnitiler:world:intent-seed outcome=${outcome} correlation=${sanitizeCorrelation(seedCorrelation)}${typeof extra === "string" ? extra : extra()}`,
            );
        }
        try {
            transport.onHydrated();
        } catch (error) {
            void error;
        }
    };

    // Accept a late original disk snapshot as the storage-only write
    // base. Recovered rows never enter the report-visible durable map
    // (no late import to the core); the natural next save merges them.
    const acceptRecovery = (rows: Map<string, string>): void => {
        if (storageBase !== null) {
            return;
        }
        // Adopted, not copied: every caller passes a freshly classified
        // map owned solely by this round.
        storageBase = rows;
        durableBaseEpoch += 1;
        lateSeedNonce = null;
    };

    // Failed-seed settlement. Desired targets are never touched: late
    // imports cannot overwrite runtime choices. A verified-empty verdict
    // (broker corrupt / namespace-mismatch) establishes the empty base
    // at once. Any other failure leaves the base unverified, settles
    // startup degraded exactly as before, and keeps the first callback
    // listening for a late verified reply (armed before the hydration
    // kick, so a stop, reseed, or save dispatched by the kick itself
    // fences it). No reread is ever issued and nothing waits.
    const settleSeedVerifiedEmpty = (nonce: number, settledGen: string | null, reason: string): void => {
        durableBaseEpoch += 1;
        durable.clear();
        storageBase = durable;
        lateSeedNonce = null;
        finishSeed(nonce, settledGen, "degraded", ` reason=${reason} stored=0 returned=0`);
    };

    const settleSeedUnknown = (nonce: number, settledGen: string | null, reason: string): void => {
        durableBaseEpoch += 1;
        durable.clear();
        storageBase = null;
        lateSeedNonce = nonce;
        lateSeedSaves = savesSent;
        finishSeed(nonce, settledGen, "degraded", ` reason=${reason} stored=0 returned=0`);
    };

    const seed = (gen: string | null): void => {
        if (!enabled || stopped || transport.isStopped()) {
            return;
        }
        if (seedOutstanding !== null && seedGen === gen) {
            return;
        }
        cancelSeedTimer();
        lateSeedNonce = null;
        seedNonce += 1;
        const nonce = seedNonce;
        seedOutstanding = nonce;
        seedGen = gen;
        // A new generation owns a fresh desired target: late rows from the
        // dead generation never carry authority here.
        desired.clear();
        seedCorrelation = `intent-seed-${nonce}`;
        const correlation = seedCorrelation;
        const payload = `{"v":${INTENT_STORE_VERSION},"correlation_id":${JSON.stringify(correlation)}}`;
        seedTimerCancel = transport.scheduleOnce(INTENT_STORE_TIMEOUT_MS, () => {
            seedTimerCancel = null;
            if (stopped || transport.isStopped() || seedOutstanding !== nonce) {
                return;
            }
            if (transport.getGeneration() !== gen) {
                return;
            }
            // No server verdict before the deadline: degrade durable empty
            // (desired survives), still settle so dispatch proceeds. The
            // first callback stays listened-for a late verified reply;
            // this settlement never blocks on it.
            settleSeedUnknown(nonce, gen, "timeout");
        });
        try {
            transport.call(
                transport.route.service, transport.route.object, transport.route.iface,
                INTENT_READ_METHOD, payload, (reply: unknown) => {
                    if (stopped || transport.isStopped()) {
                        return;
                    }
                    if (transport.getGeneration() !== gen) {
                        return;
                    }
                    const classified = classifyReadReply(reply, correlation);
                    if (seedOutstanding !== nonce) {
                        // Late first-read reply after this round settled:
                        // usable only as storage-only recovery, only for
                        // a verified verdict (ok rows or broker
                        // verified-empty), only before any save is sent,
                        // only in this generation.
                        if (nonce === lateSeedNonce &&
                            storageBase === null && savesSent === lateSeedSaves) {
                            if (classified.kind === "ok") {
                                acceptRecovery(classified.rows);
                            } else if (classified.kind === "verifiedEmpty") {
                                acceptRecovery(new Map());
                            }
                        }
                        return;
                    }
                    if (classified.kind === "foreign") {
                        return;
                    }
                    if (classified.kind === "ok") {
                        // Import durable only; the runtime desired target
                        // survives every seed verdict.
                        durableBaseEpoch += 1;
                        durable.clear();
                        for (const [win, data] of classified.rows) {
                            durable.set(win, data);
                        }
                        storageBase = durable;
                        lateSeedNonce = null;
                        finishSeed(nonce, gen, "ok", () => ` stored=${classified.rows.size} returned=${classified.rows.size}`);
                        return;
                    }
                    if (classified.kind === "verifiedEmpty") {
                        settleSeedVerifiedEmpty(nonce, gen, classified.reason);
                        return;
                    }
                    settleSeedUnknown(nonce, gen, classified.reason);
                },
            );
        } catch (error) {
            void error;
            settleSeedUnknown(nonce, gen, "transport");
        }
    };

    // Desired is compared against the believed disk base: the recovered
    // storage snapshot when one exists, else the verified durable map.
    // Recovered rows therefore satisfy an equal desired string without
    // a rewrite loop, while an explicit null over a recovered row is
    // still owed until a save applies it.
    const desiredEqualsDurable = (): boolean => {
        const base = storageBase ?? durable;
        for (const [win, data] of desired) {
            if (data === null) {
                if (base.has(win)) {
                    return false;
                }
            } else if (base.get(win) !== data) {
                return false;
            }
        }
        return true;
    };

    return {
        enabled,
        isHydrated: (gen: string | null): boolean => {
            if (!enabled) {
                return true;
            }
            return hydratedGen !== undefined && hydratedGen === gen;
        },
        seed,
        recordsForReport: (live: ReadonlySet<string>): WorldIntentRecord[] => {
            if (!enabled) {
                return [];
            }
            const out: WorldIntentRecord[] = [];
            for (const [win, data] of durable) {
                if (live.has(win)) {
                    out.push({ win, data });
                }
            }
            return out;
        },
        setDesired: (desires: ReadonlyArray<WorldIntentDesire>, gen: string | null): boolean => {
            if (!enabled || stopped || transport.isStopped()) {
                return false;
            }
            if (transport.getGeneration() !== gen) {
                return false;
            }
            const next = new Map<string, string | null>();
            for (const row of desires) {
                if (typeof row !== "object" || row === null) {
                    continue;
                }
                const win = normalizeIntentWinId((row as { win?: unknown }).win);
                if (win === null) {
                    continue;
                }
                const data = (row as { data?: unknown }).data;
                if (data === null) {
                    if (!next.has(win)) {
                        next.set(win, null);
                    }
                    continue;
                }
                if (typeof data !== "string" || utf8ByteLength(data) > INTENT_MAX_DATA_BYTES) {
                    continue;
                }
                if (!next.has(win)) {
                    next.set(win, data);
                }
            }
            if (next.size === desired.size) {
                let equal = true;
                for (const [win, data] of next) {
                    if (!desired.has(win) || desired.get(win) !== data) {
                        equal = false;
                        break;
                    }
                }
                if (equal) {
                    return false;
                }
            }
            desired.clear();
            for (const [win, data] of next) {
                desired.set(win, data);
            }
            return true;
        },
        needsWrite: (): boolean => {
            if (!enabled) {
                return false;
            }
            return !desiredEqualsDurable();
        },
        persist: (onSettled?: (ok: boolean) => void): void => {
            const done = (ok: boolean): void => {
                try {
                    onSettled?.(ok);
                } catch (error) {
                    void error;
                }
            };
            if (!enabled) {
                done(true);
                return;
            }
            if (stopped || transport.isStopped()) {
                done(false);
                return;
            }
            const gen = transport.getGeneration();
            // Converged snapshot: storage base (recovered rows included)
            // plus the latest desired target applied (string replaces,
            // null clears). Out-of-scope records are retained; desired
            // rows without authority were never added to the map. With
            // no verified base the merge uses the known rows only, as
            // before recovery existed.
            const merged = new Map<string, string>(storageBase ?? durable);
            for (const [win, data] of desired) {
                if (data === null) {
                    merged.delete(win);
                } else {
                    merged.set(win, data);
                }
            }
            const wins = [...merged.keys()].sort();
            const rows: string[] = [];
            for (const win of wins) {
                const data = merged.get(win) as string;
                if (!isOpaqueId(win) || utf8ByteLength(data) > INTENT_MAX_DATA_BYTES) {
                    continue;
                }
                rows.push(`{"win":${JSON.stringify(win)},"data":${JSON.stringify(data)}}`);
            }
            // Captured snapshot for the completion: on `stored` success the
            // durable map becomes exactly this, and the latest desired
            // target is compared afterwards. Never claim a newer target
            // durable.
            const captured = new Map<string, string>();
            for (const win of wins) {
                const data = merged.get(win) as string;
                if (isOpaqueId(win) && utf8ByteLength(data) <= INTENT_MAX_DATA_BYTES) {
                    captured.set(win, data);
                }
            }
            // Captured rows that came only from the recovered storage
            // base stay storage-only on ack: they are retained on disk
            // but never late-imported into the report-visible map. On
            // the normal path (base aliasing durable) this allocates
            // nothing.
            let recoveredOnly: ReadonlySet<string> = NO_RECOVERED_ROWS;
            if (storageBase !== null && storageBase !== durable) {
                const found = new Set<string>();
                for (const win of captured.keys()) {
                    if (!durable.has(win) && desired.get(win) === undefined) {
                        found.add(win);
                    }
                }
                recoveredOnly = found;
            }
            writeNonce += 1;
            const nonce = writeNonce;
            const baseEpoch = durableBaseEpoch;
            const correlation = `intent-write-${nonce}`;
            const payload =
                `{"v":${INTENT_STORE_VERSION},"correlation_id":${JSON.stringify(correlation)},"records":[${rows.join(",")}]}`;
            if (utf8ByteLength(payload) > WORLD_MAX_REQUEST_BYTES) {
                transport.log(
                    `omnitiler:world:intent-write outcome=rejected reason=oversize correlation=${sanitizeCorrelation(correlation)} stored=-`,
                );
                done(false);
                return;
            }
            const flight: WriteFlight = { done, cancelTimer: () => undefined, settled: false };
            pendingWrites.set(nonce, flight);
            const settle = (ok: boolean, line: string | (() => string)): void => {
                if (flight.settled) {
                    return;
                }
                flight.settled = true;
                try {
                    flight.cancelTimer();
                } catch (error) {
                    void error;
                }
                pendingWrites.delete(nonce);
                // Apply the captured snapshot only while it is still the
                // newest durable truth: the base must be the one the
                // flight was sent against (no seed import or degraded
                // clear landed meanwhile) and no newer write may already
                // have applied. A superseded ack still reports truthfully
                // to its caller; it just must not regress durable.
                if (ok && baseEpoch === durableBaseEpoch && nonce > lastAppliedWriteNonce) {
                    // Adopted, not copied: captured is never mutated
                    // after it is built.
                    storageBase = recoveredOnly.size > 0 ? captured : durable;
                    durable.clear();
                    for (const [win, data] of captured) {
                        if (!recoveredOnly.has(win)) {
                            durable.set(win, data);
                        }
                    }
                    lastAppliedWriteNonce = nonce;
                }
                // Routine success lines stay silent with debug off and
                // their caller-built strings are never formatted (thunk).
                if (!ok || debugOn()) {
                    transport.log(typeof line === "string" ? line : line());
                }
                try {
                    done(ok);
                } catch (error) {
                    void error;
                }
            };
            try {
                flight.cancelTimer = transport.scheduleOnce(INTENT_STORE_TIMEOUT_MS, () => {
                    settle(
                        false,
                        `omnitiler:world:intent-write outcome=timeout reason=timeout correlation=${sanitizeCorrelation(correlation)} stored=-`,
                    );
                });
            } catch (error) {
                void error;
                settle(false, `omnitiler:world:intent-write outcome=degraded reason=transport correlation=${sanitizeCorrelation(correlation)} stored=-`);
                return;
            }
            if (storageBase === null) {
                transport.log(
                    `omnitiler:world:intent-write outcome=degraded reason=unverified-base risk=prior-rows-may-be-lost correlation=${sanitizeCorrelation(correlation)} stored=-`,
                );
            }
            savesSent += 1;
            try {
                transport.call(
                    transport.route.service, transport.route.object, transport.route.iface,
                    INTENT_WRITE_METHOD, payload, (reply: unknown) => {
                        if (stopped || transport.isStopped()) {
                            settle(false, `omnitiler:world:intent-write outcome=dropped reason=stopped correlation=${sanitizeCorrelation(correlation)} stored=-`);
                            return;
                        }
                        if (transport.getGeneration() !== gen) {
                            settle(false, `omnitiler:world:intent-write outcome=dropped reason=stale correlation=${sanitizeCorrelation(correlation)} stored=-`);
                            return;
                        }
                        if (typeof reply !== "string" || utf8ByteLength(reply) > WORLD_MAX_REPLY_BYTES) {
                            settle(false, `omnitiler:world:intent-write outcome=degraded reason=unreadable correlation=${sanitizeCorrelation(correlation)} stored=-`);
                            return;
                        }
                        let value: unknown;
                        try {
                            value = JSON.parse(reply);
                        } catch (error) {
                            void error;
                            settle(false, `omnitiler:world:intent-write outcome=degraded reason=malformed correlation=${sanitizeCorrelation(correlation)} stored=-`);
                            return;
                        }
                        if (typeof value !== "object" || value === null || Array.isArray(value)) {
                            settle(false, `omnitiler:world:intent-write outcome=degraded reason=malformed correlation=${sanitizeCorrelation(correlation)} stored=-`);
                            return;
                        }
                        const r = value as Record<string, unknown>;
                        if (r["v"] !== INTENT_STORE_VERSION || typeof r["outcome"] !== "string") {
                            settle(false, `omnitiler:world:intent-write outcome=degraded reason=malformed correlation=${sanitizeCorrelation(correlation)} stored=-`);
                            return;
                        }
                        if (r["correlation_id"] !== correlation) {
                            if (typeof r["correlation_id"] === "string") {
                                // Foreign correlation: never this write's
                                // ack. Stay owed until timeout or supersede.
                                return;
                            }
                            settle(false, `omnitiler:world:intent-write outcome=degraded reason=malformed correlation=${sanitizeCorrelation(correlation)} stored=-`);
                            return;
                        }
                        const outcome = r["outcome"] as string;
                        if (outcome === "stored") {
                            // Closed shape with the exact sent count: a
                            // missing or mismatched count never synthesizes
                            // success.
                            if (!hasExactKeys(r, ["v", "correlation_id", "outcome", "stored"])) {
                                settle(false, `omnitiler:world:intent-write outcome=degraded reason=malformed correlation=${sanitizeCorrelation(correlation)} stored=-`);
                                return;
                            }
                            if (typeof r["stored"] !== "number" || r["stored"] !== rows.length) {
                                settle(false, `omnitiler:world:intent-write outcome=degraded reason=stored-mismatch correlation=${sanitizeCorrelation(correlation)} stored=-`);
                                return;
                            }
                            settle(true, () => `omnitiler:world:intent-write outcome=stored correlation=${sanitizeCorrelation(correlation)} stored=${rows.length}`);
                            return;
                        }
                        if (outcome === "rejected" || outcome === "unavailable") {
                            // Closed failure shapes (write_failed_reply, or
                            // the shared intent_rejection with empty
                            // records): anything else settles false as
                            // malformed.
                            const shape4 = hasExactKeys(r, ["v", "correlation_id", "outcome", "reason"]);
                            const shape5 = hasExactKeys(r, ["v", "correlation_id", "outcome", "records", "reason"]) &&
                                Array.isArray(r["records"]) && (r["records"] as unknown[]).length === 0;
                            if (!shape4 && !shape5) {
                                settle(false, `omnitiler:world:intent-write outcome=degraded reason=malformed correlation=${sanitizeCorrelation(correlation)} stored=-`);
                                return;
                            }
                            const reason = WRITE_FAILURE_REASONS.has(fixedReason(r["reason"], ""))
                                ? (r["reason"] as string)
                                : outcome;
                            settle(false, `omnitiler:world:intent-write outcome=${outcome} reason=${reason} correlation=${sanitizeCorrelation(correlation)} stored=-`);
                            return;
                        }
                        settle(false, `omnitiler:world:intent-write outcome=degraded reason=malformed correlation=${sanitizeCorrelation(correlation)} stored=-`);
                    },
                );
            } catch (error) {
                void error;
                settle(false, `omnitiler:world:intent-write outcome=degraded reason=transport correlation=${sanitizeCorrelation(correlation)} stored=-`);
            }
        },
        stop: (): void => {
            stopped = true;
            cancelSeedTimer();
            lateSeedNonce = null;
            seedOutstanding = null;
            for (const [nonce, flight] of [...pendingWrites]) {
                pendingWrites.delete(nonce);
                flight.settled = true;
                try {
                    flight.cancelTimer();
                } catch (error) {
                    void error;
                }
                try {
                    flight.done(false);
                } catch (error) {
                    void error;
                }
            }
        },
    };
}
