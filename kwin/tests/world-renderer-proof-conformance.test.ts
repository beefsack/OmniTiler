// Shared v4 active conformance for the optional per-command rendererInput
// proof (Decision #37): the host-neutral case in
// test-fixtures/world-wire/v4-active/scenarios/renderer-proof.json drives
// BOTH broker lanes (capture-local inlineCommands and the external
// QueueWorldCommand/TakeCommandResult queue) through the shared TS request
// builders and the genuine Rust broker_world_eval lane. Each lane carries a
// valid publication proof, an absent proof, and a future-revision proof on
// distinct actions, so the stale refusal must land on its own entry/position
// only while the accepted and proofless entries perform their state writes.
// Broker conformance only: this claims no native/host behavior. Live proof
// references (publication rev, window home out/ws) resolve from the latest
// actually published broker reply, never from invented state.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

import {
    buildCaptureEnvelope,
    buildHandshakeRequest,
    buildQueueRequest,
    buildSettingsRequest,
    buildTakeRequest,
    encodeInlineCommands,
    isCoreWorldReply,
    isWorldQueueReply,
    parseHandshakeReply,
    parseSettingsReply,
    parseWorldReply,
} from "../../ts/world-client/src/index";
import type {
    ApplicationIdentity,
    HostCapabilities,
    WorldCommand,
    WorldInlineCommandEntry,
    WorldRendererInput,
    WorldReply,
    WorldTakeReply,
} from "../../ts/world-client/src/index";
import { WorldBridge } from "./world-producer-harness";

interface ProofSpec {
    rev: string;
    target: { kind: string; win?: string; out?: string; ws?: string; group?: string };
}

interface EntrySpec {
    command: WorldCommand;
    proof?: ProofSpec;
    clientCmd?: string;
    expect: {
        outcome: string;
        kind?: string;
        result?: { op: string; win: string; maximized?: boolean } | null;
    };
}

interface ProofFixture {
    format: string;
    id: string;
    adapter: string;
    client: string;
    handshake: {
        req: string;
        identity: ApplicationIdentity;
        capabilities: HostCapabilities;
    };
    settings: { req: string; rev: string; values: Record<string, unknown> };
    report: Record<string, unknown>;
    inline: EntrySpec[];
    inlineExpect: { focusTarget: string };
    queued: EntrySpec[];
    queuedExpect: { focusTarget: string };
}

const FIXTURE = JSON.parse(
    readFileSync(
        join("..", "test-fixtures", "world-wire", "v4-active", "scenarios", "renderer-proof.json"),
        "utf8",
    ),
) as ProofFixture;

// Resolve one fixture proof against the latest actually published reply:
// "publication" is that reply's presentation revision, and a window
// target's out/ws are its core-assigned home row in that reply. Any other
// rev string rides verbatim (the fixture's unattainable future revision).
function resolveProof(spec: ProofSpec, published: WorldReply): WorldRendererInput {
    const rev = spec.rev === "publication" ? published.presentation.rev : spec.rev;
    const target = spec.target;
    assert.equal(target.kind, "window", "fixture proofs use the window arm");
    const win = target.win as string;
    const row = published.windows.find((w) => w.win === win);
    assert.ok(row !== undefined, `published reply carries a home row for ${win}`);
    return { rev, target: { kind: "window", out: row.out, ws: row.ws, win } };
}

function assertEntryOutcome(
    actual:
        | { outcome: string; kind?: string; result?: unknown }
        | { outcome: string; kind?: string; result?: unknown },
    spec: EntrySpec,
    where: string,
): void {
    assert.equal(actual.outcome, spec.expect.outcome, `${where} outcome (kind=${String(actual.kind)})`);
    if (spec.expect.outcome === "failed") {
        assert.equal(actual.kind, spec.expect.kind, `${where} refusal kind`);
        return;
    }
    const expectedResult = spec.expect.result ?? null;
    const result = actual.result as { op?: unknown; win?: unknown; maximized?: unknown } | null;
    if (expectedResult === null) {
        assert.equal(result, null, `${where} result`);
        return;
    }
    assert.ok(result !== null && typeof result === "object", `${where} result present`);
    assert.equal(result.op, expectedResult.op, `${where} result op`);
    assert.equal(result.win, expectedResult.win, `${where} result win`);
    if (expectedResult.maximized !== undefined) {
        assert.equal(result.maximized, expectedResult.maximized, `${where} result maximized`);
    }
}

describe("v4 renderer proof conformance (shared broker lanes)", () => {
    it("refuses only the stale entry on both lanes; valid and absent entries write state", { timeout: 180000 }, async () => {
        assert.equal(FIXTURE.format, "world-wire-v4-renderer-proof-conformance");
        assert.equal(FIXTURE.id, "renderer-proof");
        assert.equal(FIXTURE.inline.length, 3, "inline lane carries valid/absent/stale positions");
        assert.equal(FIXTURE.queued.length, 3, "queued lane carries valid/absent/stale positions");

        const bridge = WorldBridge.start();
        try {
            // Handshake + settings through the shared TS builders.
            const handshake = buildHandshakeRequest(
                FIXTURE.adapter,
                FIXTURE.handshake.req,
                FIXTURE.handshake.identity,
                FIXTURE.handshake.capabilities,
            );
            assert.ok(handshake !== null, "fixture handshake builds");
            const handshakeReply = parseHandshakeReply(await bridge.send("DiscoverWorld", handshake));
            assert.ok(
                handshakeReply !== null && handshakeReply.gen !== null && handshakeReply.ready === false,
                "handshake binds a generation",
            );
            const gen = handshakeReply.gen;

            const settings = buildSettingsRequest(
                FIXTURE.adapter,
                gen,
                FIXTURE.settings.req,
                FIXTURE.settings.rev,
                Object.entries(FIXTURE.settings.values),
            );
            assert.ok(settings !== null, "fixture settings build");
            const settingsReply = parseSettingsReply(await bridge.send("DiscoverWorld", settings));
            assert.ok(settingsReply !== null, "settings reply parses");
            assert.equal(settingsReply.status, "accepted", "settings accepted");

            const inner = JSON.stringify(FIXTURE.report);
            const capture = async (
                seq: string,
                inlineJson?: string,
            ): Promise<WorldReply> => {
                const envelope = buildCaptureEnvelope(
                    FIXTURE.adapter,
                    gen,
                    `src-proof-${seq}`,
                    seq,
                    seq,
                    inner,
                    inlineJson,
                );
                const parsed = parseWorldReply(await bridge.send("DescribeWorld", envelope));
                assert.ok(parsed !== null && isCoreWorldReply(parsed), `capture ${seq} accepted`);
                assert.equal(parsed.ready, true, `capture ${seq} ready`);
                return parsed;
            };

            // Seed capture: the first actually published reply every live
            // proof reference resolves against.
            const seed = await capture("1");
            assert.ok(BigInt(seed.presentation.rev) < 999999999n, "fixture future revision stays future");

            // Inline lane: valid proof (focus win-b), absent proof
            // (toggle-maximize currentFocus), stale proof (focus win-c).
            const inlineEntries: WorldInlineCommandEntry[] = FIXTURE.inline.map((entry) =>
                entry.proof === undefined
                    ? entry.command
                    : { ...entry.command, rendererInput: resolveProof(entry.proof, seed) },
            );
            const inlineJson = encodeInlineCommands(inlineEntries);
            assert.ok(inlineJson !== null, "inline batch encodes through the shared builder");
            const inlineReply = await capture("2", inlineJson);
            const inlineResults = inlineReply.inlineResults;
            assert.ok(inlineResults !== undefined, "inline capture carries positional outcomes");
            assert.equal(inlineResults.length, FIXTURE.inline.length, "one outcome per inline entry");
            for (const [index, entry] of FIXTURE.inline.entries()) {
                assertEntryOutcome(inlineResults[index]!, entry, `inline[${index}]`);
            }
            assert.ok(inlineReply.focusRequest !== null, "inline reply retains the accepted focus request");
            assert.equal(inlineReply.focusRequest?.kind === "window" ? inlineReply.focusRequest.target : undefined, FIXTURE.inlineExpect.focusTarget, "inline focusRequest target");
            assert.equal(inlineReply.focusRequest.cause, "explicit-command", "inline focusRequest cause");

            // Queued lane: file all three entries (the stale proof parks
            // carried, exactly like production), then drain with one
            // commandless capture and collect each terminal take.
            for (const entry of FIXTURE.queued) {
                const proof = entry.proof === undefined ? undefined : resolveProof(entry.proof, inlineReply);
                const request = proof === undefined
                    ? buildQueueRequest(FIXTURE.client, gen, entry.clientCmd as string, entry.command)
                    : buildQueueRequest(FIXTURE.client, gen, entry.clientCmd as string, entry.command, proof);
                assert.ok(request !== null, `queue ${entry.clientCmd} builds`);
                const queued = parseWorldReply(await bridge.send("QueueWorldCommand", request));
                assert.ok(
                    queued !== null && isWorldQueueReply(queued) && queued.outcome === "queued",
                    `queue ${entry.clientCmd} parks (stale proof included)`,
                );
            }
            const drain = await capture("3");
            assert.ok(drain.focusRequest !== null, "drain reply retains the accepted focus request");
            assert.equal(drain.focusRequest?.kind === "window" ? drain.focusRequest.target : undefined, FIXTURE.queuedExpect.focusTarget, "drain focusRequest target");
            assert.equal(drain.focusRequest.cause, "explicit-command", "drain focusRequest cause");
            for (const entry of FIXTURE.queued) {
                const taken = parseWorldReply(
                    await bridge.send(
                        "TakeCommandResult",
                        buildTakeRequest(FIXTURE.client, gen, entry.clientCmd as string),
                    ),
                ) as WorldTakeReply | null;
                assert.ok(taken !== null, `take ${entry.clientCmd} parses`);
                assertEntryOutcome(taken, entry, `queued ${entry.clientCmd}`);
            }
            assert.equal(
                drain.focusRequest?.kind === "window" ? drain.focusRequest.target : undefined,
                FIXTURE.queuedExpect.focusTarget,
                "queued focusRequest: valid focus applied, stale focus never landed",
            );
        } finally {
            await bridge.close();
        }
    });
});
