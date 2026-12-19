// KDE v4 capture-local inline command batch codec (world-contract.md
// "Linux broker inline command batches"): the strict bound-reply lane of
// closed positional outcomes plus the optional trailing raw envelope field.
// The Rust authority is world_broker/capture.rs inline_results_for and
// tiler-protocol world_reply_write::write_inline_result(s).
//
// Synthetic strict-v4 receipt; the lane is capture-only, never a top-level
// result and never a discovery/bootstrap or presentation-projection field.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
    buildCaptureEnvelope,
    isCoreWorldReply,
    isWorldPresentationReply,
    parseDiscoveryReply,
    parseWorldReply,
} from "../../ts/world-client/src/index";
import type { WorldInlineResult, WorldReply } from "../../ts/world-client/src/index";

// Honest v4 disabled presentation (mirrors the strict core presentation
// shape): hidden border/underlay, empty pager, canonical revision.
const DISABLED_PRESENTATION = {
    foreground: "",
    rev: "7",
    border: { visible: false, reason: "disabled", subject: null, outsets: null, width: null, radius: null, witness: null },
    underlay: { status: "hidden", reason: "disabled", baseRev: null },
    pager: [],
};

// Minimal accepted bound capture reply: every required core + broker bind
// key, no optional lanes. `overrides` adds only the lane under test.
function accepted(overrides: Record<string, unknown> = {}): string {
    return JSON.stringify({
        v: 4,
        adapter: "test-adapter",
        gen: "gen-1",
        req: "req-1",
        obs: "3",
        rev: "7",
        ready: true,
        consumed: false,
        scopes: [{ scope: { kind: "output", out: "out" }, auth: "controlled", reason: "" }],
        workspaces: [],
        outputs: [],
        windows: [],
        transfers: [],
        dragPreview: null,
        gestureSettled: null,
        gestureAssoc: null,
        gestureSettledAssoc: null,
        focusRequest: null,
        operationSettled: [],
        nativeCreations: [],
        warpRequest: null,
        presentation: DISABLED_PRESENTATION,
        intentDesired: [],
        switchSettled: [],
        diagnostics: [],
        source: "req-1",
        nativeInvalid: "1",
        clock: "0",
        ...overrides,
    });
}

// The bootstrap lane carries exactly the 23 core keys; the broker transport
// bindings exist only after a capture has flown.
function bootstrap(overrides: Record<string, unknown> = {}): string {
    const body = JSON.parse(accepted()) as Record<string, unknown>;
    delete body["source"];
    delete body["nativeInvalid"];
    delete body["clock"];
    delete body["gestureAssoc"];
    delete body["gestureSettledAssoc"];
    body["ready"] = false;
    return JSON.stringify({ ...body, ...overrides });
}

// ReadWorldPresentation reply: the cached projection shape with no bound
// capture facts and no one-shot result lanes.
function presentationReply(overrides: Record<string, unknown> = {}): string {
    return JSON.stringify({
        v: 4,
        outcome: "presentation",
        gen: "gen-1",
        req: "req-1",
        rev: "7",
        obs: "3",
        coveredInstance: null,
        coveredInvalid: null,
        windows: [],
        presentation: {
            foreground: "",
            border: DISABLED_PRESENTATION.border,
            underlay: DISABLED_PRESENTATION.underlay,
        },
        preview: null,
        ...overrides,
    });
}

function parsedCapture(text: string): WorldReply {
    const parsed = parseWorldReply(text);
    assert.ok(parsed !== null && isCoreWorldReply(parsed), "bound capture reply must strict-parse");
    return parsed;
}

const MAXIMIZE_RESULT = {
    op: "maximize", win: "win-a", maximized: true, clearFullscreen: false, wasMaximized: false,
} as const;

describe("world inline command codec", () => {
    it("keeps commandless capture envelopes byte-identical", () => {
        const inner = '{"screens":[]}';
        const expected = '{"v":4,"adapter":"a-1","gen":"gen-1","source":"src-1","sourceSeq":"1","nativeInvalid":"4","report":{"screens":[]}}';
        assert.equal(
            buildCaptureEnvelope("a-1", "gen-1", "src-1", "1", "4", inner),
            expected,
            "six-argument calls retain the pre-inline bytes exactly",
        );
        assert.equal(
            buildCaptureEnvelope("a-1", "gen-1", "src-1", "1", "4", inner, undefined),
            expected,
            "an undefined inline lane adds no field",
        );
        assert.equal(
            buildCaptureEnvelope("a-1", "gen-1", "src-1", "1", "4", inner, null),
            expected,
            "a null inline lane adds no field",
        );
    });

    it("appends the caller-serialized array after the report, never confusing nested text", () => {
        // The nested report text carries the exact field spelling as data;
        // only the trailing caller argument may add the outer field.
        const inner = JSON.stringify({
            windows: [],
            note: 'report text ,"inlineCommands":[{"op":"focus","win":"nested"}]',
        });
        const inline = '[{"op":"focus","win":"win-b"},{"op":"toggle-maximize","win":{"currentFocus":true}}]';
        const envelope = buildCaptureEnvelope("a-1", "gen-1", "src-1", "1", "4", inner, inline);
        assert.equal(
            envelope,
            '{"v":4,"adapter":"a-1","gen":"gen-1","source":"src-1","sourceSeq":"1","nativeInvalid":"4",' +
                `"report":${inner},"inlineCommands":${inline}}`,
            "the outer inline field is appended after report with the raw caller bytes",
        );
        const decoded = JSON.parse(envelope) as Record<string, unknown>;
        assert.equal(
            (decoded["report"] as Record<string, unknown>)["note"],
            'report text ,"inlineCommands":[{"op":"focus","win":"nested"}]',
            "nested report text is untouched",
        );
        assert.deepEqual(decoded["inlineCommands"], JSON.parse(inline));
        assert.equal(
            buildCaptureEnvelope("a-1", "gen-1", "src-1", "1", "4", inner, "[]"),
            '{"v":4,"adapter":"a-1","gen":"gen-1","source":"src-1","sourceSeq":"1","nativeInvalid":"4",' +
                `"report":${inner},"inlineCommands":[]}`,
            "a present empty array still serializes the caller's field",
        );
    });

    it("parses closed positional inline outcomes on the bound capture lane", () => {
        const rows: WorldInlineResult[] = [
            { outcome: "ready", result: MAXIMIZE_RESULT },
            { outcome: "ready", result: null },
            { outcome: "failed", kind: "focus-unknown", message: "focus-unknown" },
            { outcome: "not-run" },
        ];
        const reply = parsedCapture(accepted({ inlineResults: rows }));
        assert.deepEqual(reply.inlineResults, rows);
        assert.equal(
            (reply as unknown as Record<string, unknown>)["result"],
            undefined,
            "the inline lane never adds a top-level result",
        );
    });

    it("keeps inlineResults optional so existing bound fixtures stay compatible", () => {
        const reply = parsedCapture(accepted());
        const lane: WorldInlineResult[] | undefined = reply.inlineResults;
        assert.equal(lane, undefined, "omitted lane is absent, never null or empty");
    });

    it("accepts the full 1..128 positional bound and refuses empty or oversized lanes", () => {
        const full = Array.from({ length: 128 }, () => ({ outcome: "not-run" }));
        const reply = parsedCapture(accepted({ inlineResults: full }));
        assert.equal(reply.inlineResults?.length, 128);

        const tooMany = Array.from({ length: 129 }, () => ({ outcome: "not-run" }));
        assert.equal(parseWorldReply(accepted({ inlineResults: tooMany })), null);
        assert.equal(parseWorldReply(accepted({ inlineResults: [] })), null);
        assert.equal(parseWorldReply(accepted({ inlineResults: null })), null);
        assert.equal(parseWorldReply(accepted({ inlineResults: { outcome: "not-run" } })), null);
        assert.equal(parseWorldReply(accepted({ inlineResults: "not-run" })), null);
        assert.equal(parseWorldReply(accepted({ inlineResults: [null] })), null);
    });

    it("refuses malformed inline rows instead of projecting partial outcomes", () => {
        const badRows: unknown[] = [
            { outcome: "ready" },
            { outcome: "ready", result: undefined },
            { outcome: "ready", result: null, extra: true },
            { outcome: "ready", result: { op: "not-a-result" } },
            { outcome: "ready", result: { op: "maximize", win: "win-a", maximized: true, clearFullscreen: false } },
            { outcome: "failed", kind: "focus-unknown" },
            { outcome: "failed", kind: "focus-unknown", message: 7 },
            { outcome: "failed", kind: "focus-unknown", message: "focus-unknown", extra: true },
            { outcome: "not-run", result: null },
            { outcome: "unknown" },
            { kind: "focus-unknown", message: "focus-unknown" },
        ];
        for (const row of badRows) {
            assert.equal(
                parseWorldReply(accepted({ inlineResults: [row] })),
                null,
                `malformed inline row must refuse the reply: ${JSON.stringify(row)}`,
            );
        }
    });

    it("forbids a top-level result, discovery/bootstrap, and presentation projection lanes", () => {
        assert.equal(
            parseWorldReply(accepted({ inlineResults: [{ outcome: "not-run" }], result: MAXIMIZE_RESULT })),
            null,
            "there is no top-level result lane",
        );
        const boot = parseDiscoveryReply(bootstrap());
        assert.ok(boot !== null && isCoreWorldReply(boot), "the commandless bootstrap stays accepted");
        assert.equal(
            parseDiscoveryReply(bootstrap({ inlineResults: [{ outcome: "not-run" }] })),
            null,
            "discovery/bootstrap never carries inlineResults",
        );
        const projection = parseWorldReply(presentationReply());
        assert.ok(projection !== null && isWorldPresentationReply(projection), "the projection lane stays accepted");
        assert.equal(
            parseWorldReply(presentationReply({ inlineResults: [{ outcome: "not-run" }] })),
            null,
            "the presentation projection never carries inlineResults",
        );
    });
});
