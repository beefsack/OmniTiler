
import { WORLD_CONTRACT_VERSION, isCorrelationId } from "./seq";
import type { WorldCommand } from "./types";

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

export function buildQueueRequest(client: string, gen: string, clientCmd: string, command: WorldCommand): string {
    return `{"v":${WORLD_CONTRACT_VERSION},"gen":${JSON.stringify(gen)},"client":${JSON.stringify(client)},"clientCmd":${JSON.stringify(clientCmd)},"command":${JSON.stringify(command)}}`;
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

