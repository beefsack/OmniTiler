
import { hasExactKeys } from "./parse-util";
import { WORLD_CONTRACT_VERSION, isCanonicalU64, isCorrelationId, isOpaqueId } from "./seq";
import type { WorldCommand, WorldInlineCommandEntry, WorldRendererInput, WorldRendererInputTarget } from "./types";

// ReadWorldPresentation request builder: the read-only presentation query
// carries only the contract version and the caller-minted read correlation
// (`req`). No generation (the serving generation binds server-side and the
// reply fences it), no one-shot, write, or result lanes.
export function buildPresentationReadRequest(req: string): string | null {
    if (!isCorrelationId(req)) {
        return null;
    }
    return JSON.stringify({ v: WORLD_CONTRACT_VERSION, req });
}

// inner report carries no broker-owned keys; the envelope binds the
// discovery-bound adapter, the serving generation, the fresh per-capture
// source correlation plus its per-lifetime monotonic capture sequence
// (canonical decimal u64, 1-based), and the local native-invalidation
// watermark.
export function buildDiscoveryRequest(adapter: string, req: string): string {
    return `{"v":${WORLD_CONTRACT_VERSION},"adapter":${JSON.stringify(adapter)},"req":${JSON.stringify(req)}}`;
}

// Canonical renderer-input proof validation: exact {rev,target} keys,
// a canonical decimal u64 `rev`, and one exact target arm carrying
// opaque ids. Null, missing/extra keys, a numeric or non-canonical
// rev, an unknown kind, or a bad id all refuse fail-closed (null);
// the canonical arm is rebuilt in wire key order.
function canonicalRendererInputTarget(value: unknown): WorldRendererInputTarget | null {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        return null;
    }
    const target = value as Record<string, unknown>;
    const out = target["out"];
    const ws = target["ws"];
    if (!isOpaqueId(out) || !isOpaqueId(ws)) {
        return null;
    }
    if (target["kind"] === "workspace") {
        if (!hasExactKeys(target, ["kind", "out", "ws"])) {
            return null;
        }
        return { kind: "workspace", out, ws };
    }
    if (target["kind"] === "window") {
        const win = target["win"];
        if (!hasExactKeys(target, ["kind", "out", "ws", "win"]) || !isOpaqueId(win)) {
            return null;
        }
        return { kind: "window", out, ws, win };
    }
    if (target["kind"] === "group") {
        const group = target["group"];
        if (!hasExactKeys(target, ["kind", "out", "ws", "group"]) || !isOpaqueId(group)) {
            return null;
        }
        return { kind: "group", out, ws, group };
    }
    return null;
}

function canonicalRendererInput(value: unknown): WorldRendererInput | null {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        return null;
    }
    const proof = value as Record<string, unknown>;
    const rev = proof["rev"];
    if (!hasExactKeys(proof, ["rev", "target"]) || !isCanonicalU64(rev)) {
        return null;
    }
    const target = canonicalRendererInputTarget(proof["target"]);
    return target === null ? null : { rev, target };
}

function encodeRendererInput(value: unknown): string | null {
    const proof = canonicalRendererInput(value);
    return proof === null ? null : JSON.stringify(proof);
}

// Typed inline entry encoder: each entry is the flat v4 command object
// with an optional trailing `rendererInput` proof. Proofless entries
// serialize byte-identically (JSON.stringify of the entry, joined as
// the array spelling); any present-but-invalid proof (including null)
// refuses the whole batch (null) instead of encoding or dropping it.
// Command shape itself stays the typed constructors' / broker's lane.
export function encodeInlineCommands(entries: readonly WorldInlineCommandEntry[]): string | null {
    if (!Array.isArray(entries)) {
        return null;
    }
    const parts: string[] = [];
    for (const entry of entries) {
        if (typeof entry !== "object" || entry === null || Array.isArray(entry)) {
            return null;
        }
        if (!Object.prototype.hasOwnProperty.call(entry, "rendererInput")) {
            const serialized = JSON.stringify(entry) as string | undefined;
            if (serialized === undefined) {
                return null;
            }
            parts.push(serialized);
            continue;
        }
        const proof = canonicalRendererInput((entry as Record<string, unknown>)["rendererInput"]);
        if (proof === null) {
            return null;
        }
        parts.push(JSON.stringify({ ...entry, rendererInput: proof }));
    }
    return `[${parts.join(",")}]`;
}

// Strict capture envelope builder. `inlineCommandsJson` is the
// caller-serialized raw v4 command array; when provided it rides as the
// trailing `inlineCommands` field after `report`. Absent (undefined or
// null) omits the field and retains the pre-inline envelope bytes exactly.
export function buildCaptureEnvelope(
    adapter: string,
    gen: string,
    source: string,
    sourceSeq: string,
    nativeInvalid: string,
    innerReportJson: string,
    inlineCommandsJson?: string | null,
): string {
    const inline = inlineCommandsJson === undefined || inlineCommandsJson === null
        ? ""
        : `,"inlineCommands":${inlineCommandsJson}`;
    return `{"v":${WORLD_CONTRACT_VERSION},"adapter":${JSON.stringify(adapter)},"gen":${JSON.stringify(gen)},` +
        `"source":${JSON.stringify(source)},"sourceSeq":${JSON.stringify(sourceSeq)},"nativeInvalid":${JSON.stringify(nativeInvalid)},"report":${innerReportJson}${inline}}`;
}

// Queue envelope: the four-argument form keeps the pre-proof bytes
// exactly. The five-argument form trails an optional proof after
// `command`; a present-but-invalid proof refuses fail-closed (null,
// never a silently downgraded proofless envelope).
export function buildQueueRequest(client: string, gen: string, clientCmd: string, command: WorldCommand): string;
export function buildQueueRequest(
    client: string,
    gen: string,
    clientCmd: string,
    command: WorldCommand,
    rendererInput: WorldRendererInput,
): string | null;
export function buildQueueRequest(
    client: string,
    gen: string,
    clientCmd: string,
    command: WorldCommand,
    rendererInput?: WorldRendererInput,
): string | null {
    let proof = "";
    if (rendererInput !== undefined) {
        const proofJson = encodeRendererInput(rendererInput);
        if (proofJson === null) {
            return null;
        }
        proof = `,"rendererInput":${proofJson}`;
    }
    return `{"v":${WORLD_CONTRACT_VERSION},"gen":${JSON.stringify(gen)},"client":${JSON.stringify(client)},"clientCmd":${JSON.stringify(clientCmd)},"command":${JSON.stringify(command)}${proof}}`;
}

export function buildTakeRequest(client: string, gen: string, clientCmd: string): string {
    return `{"v":${WORLD_CONTRACT_VERSION},"gen":${JSON.stringify(gen)},"client":${JSON.stringify(client)},"clientCmd":${JSON.stringify(clientCmd)}}`;
}

// Strict wait envelope (`world_broker/wire.rs`, `parse_wait_request`): the
// discovery-bound producer lifetime, the serving generation, the waiter
// correlation fencing stale completions, and the last delivered wake
// cursor (canonical decimal u64, "0" before the first wake).
export function buildWaitRequest(adapter: string, gen: string, nonce: string, cursor: string): string {
    return `{"v":${WORLD_CONTRACT_VERSION},"gen":${JSON.stringify(gen)},"adapter":${JSON.stringify(adapter)},"nonce":${JSON.stringify(nonce)},"cursor":${JSON.stringify(cursor)}}`;
}
