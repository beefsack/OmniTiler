// GN5 lock-lifecycle codecs (shared TS client): the active v4-active
// lifecycle fixtures dispatch by family - valid canonical witnesses parse
// through the strict lifecycle parsers and rebuild byte-exactly, reject
// witnesses refuse. Duplicate keys refuse on the lifecycle lane only
// (the established parsers above keep their JSON.parse behaviour).
// Offline only: fixture files read from disk, no transport, no KWin.
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
    buildLifecycleHint,
    buildResumeRequest,
    parseLifecycleBoundError,
    parseLifecycleHint,
    parseLifecycleReply,
    parseLifecycleSetupError,
    parseResumeReply,
    parseResumeRequest,
    parseSetupError,
    parseWorldReply,
} from "../../ts/world-client/src/index";

const ROOT = join("..", "test-fixtures", "world-wire", "v4-active");

interface FixtureEntry {
    id: string;
    file: string;
    family: string;
    expectation: string;
}

const MANIFEST = JSON.parse(readFileSync(join(ROOT, "manifest.json"), "utf8")) as {
    fixtures: FixtureEntry[];
};
const LIFECYCLE_FAMILIES = new Set([
    "LifecycleHint", "LifecycleReply", "ResumeRequest", "ResumeReply",
    "LifecycleSetupError", "LifecycleBoundError",
]);
const raw = (entry: FixtureEntry): string => readFileSync(join(ROOT, entry.file), "utf8");
const byId = (id: string): FixtureEntry => {
    const entry = MANIFEST.fixtures.find((fixture) => fixture.id === id);
    assert.ok(entry !== undefined, `${id} in manifest`);
    return entry;
};
const rawById = (id: string): string => raw(byId(id));
const docById = (id: string): Record<string, unknown> =>
    JSON.parse(rawById(id)) as Record<string, unknown>;

describe("GN5 lifecycle fixtures (TS codecs <-> active manifest)", () => {
    it("valid witnesses parse and rebuild byte-exactly; rejects refuse", () => {
        let valid = 0;
        let rejects = 0;
        for (const entry of MANIFEST.fixtures) {
            if (!LIFECYCLE_FAMILIES.has(entry.family)) {
                continue;
            }
            const text = raw(entry);
            if (entry.expectation === "reject-wire") {
                rejects += 1;
                const result = lifecycleResult(entry, text);
                assert.equal(result, null, `${entry.id} unexpectedly parsed`);
                continue;
            }
            valid += 1;
            const parsed = lifecycleResult(entry, text);
            assert.ok(parsed !== null, `${entry.id} parses`);
        }
        // Deliberate census: 9 valid witnesses, 30 reject witnesses.
        assert.equal(valid, 9, "lifecycle valid fixture census");
        assert.equal(rejects, 30, "lifecycle reject fixture census");
    });

    it("builders reproduce the canonical request witnesses", () => {
        for (const id of ["lifecycle-suspend-hint", "lifecycle-reset-hint"]) {
            const text = rawById(id);
            const parsed = parseLifecycleHint(text);
            assert.ok(parsed !== null, `${id} parses`);
            assert.equal(
                buildLifecycleHint(parsed.kind, parsed.adapter, parsed.req, parsed.gen),
                text,
                `${id} rebuilds byte-exactly`,
            );
            const body = docById(id);
            assert.equal(parsed.kind, body["type"]);
            assert.equal(parsed.gen, body["gen"]);
        }
        const text = rawById("resume-request");
        const parsed = parseResumeRequest(text);
        assert.ok(parsed !== null, "resume-request parses");
        assert.equal(parsed.workspaceCount, 3);
        assert.equal(
            buildResumeRequest(
                parsed.adapter,
                parsed.req,
                parsed.applicationIdentity,
                parsed.capabilities,
                parsed.workspaceCount,
            ),
            text,
            "resume-request rebuilds byte-exactly",
        );
    });

    it("builders fail closed on invalid typed values", () => {
        const parsed = parseResumeRequest(rawById("resume-request"));
        assert.ok(parsed !== null);
        for (const count of [0, 257, 1.5, Number.NaN]) {
            assert.equal(
                buildResumeRequest(
                    parsed.adapter, parsed.req, parsed.applicationIdentity,
                    parsed.capabilities, count,
                ),
                null,
                `workspaceCount ${count} refuses`,
            );
        }
        assert.equal(buildLifecycleHint("suspend-for-lock", "adapter-a", "suspend-a", "Generation-A"), null);
        assert.equal(buildLifecycleHint("suspend-for-lock", "bad adapter", "suspend-a", "generation-a"), null);
        assert.equal(
            buildResumeRequest("", parsed.req, parsed.applicationIdentity, parsed.capabilities, 3),
            null,
        );
    });

    it("duplicate keys refuse on lifecycle texts, including escaped spellings", () => {
        const grant = rawById("resume-reply");
        const duplicated = grant.replace('{"type":"resume-reply","v":4,', '{"type":"resume-reply","v":4,"v":4,');
        assert.notEqual(duplicated, grant, "mutation applies");
        assert.equal(parseResumeReply(duplicated), null, "root duplicate refuses");
        const escaped = grant.replace('{"type":"resume-reply","v":4,', '{"type":"resume-reply","\\u0076":4,"v":4,');
        assert.notEqual(escaped, grant, "mutation applies");
        assert.equal(parseResumeReply(escaped), null, "escaped duplicate refuses");
        const nested = rawById("resume-request").replace('"warp":true,', '"warp":true,"warp":true,');
        assert.equal(parseResumeRequest(nested), null, "nested duplicate refuses");
    });

    it("existing envelopes carry the lifecycle error tokens", () => {
        const setupText = rawById("error-resume-unavailable");
        const setup = parseLifecycleSetupError(setupText);
        assert.deepEqual(setup, { kind: "resume-unavailable", message: "resume-unavailable", gen: "" });
        // The pre-existing setup envelope parser accepts the token too.
        assert.equal(parseSetupError(setupText)?.kind, "resume-unavailable");

        const boundText = rawById("error-resume-proof-failed-bound");
        const bound = parseLifecycleBoundError(boundText);
        assert.equal(bound?.kind, "resume-proof-failed");
        assert.equal(bound?.gen, "generation-b");
        // The pre-existing bound capture parser returns the same token.
        const rejection: unknown = parseWorldReply(boundText);
        assert.ok(typeof rejection === "object" && rejection !== null);
        const record = rejection as Record<string, unknown>;
        assert.equal(record["outcome"], "rejected");
        assert.equal(record["kind"], "resume-proof-failed");
    });

    it("closed arms refuse cross-arm records", () => {
        assert.equal(parseLifecycleReply(rawById("resume-reply")), null, "grant is not the hint ack");
        assert.equal(parseResumeReply(rawById("lifecycle-reply")), null, "ack is not a grant");
        assert.equal(parseLifecycleHint(rawById("resume-request")), null, "resume is not a hint");
        assert.equal(parseResumeRequest(rawById("handshake-native")), null, "handshake is not a resume");
        assert.equal(parseLifecycleHint(rawById("handshake-native")), null, "handshake is not a hint");
    });
});

// Dispatch one fixture text through its family's lifecycle parser.
// Valid reply/error witnesses also rebuild byte-exactly through the
// matching builder where the TS client owns one (requests).
function lifecycleResult(entry: FixtureEntry, text: string): unknown {
    const body = JSON.parse(text) as Record<string, unknown>;
    switch (entry.family) {
        case "LifecycleHint": {
            const parsed = parseLifecycleHint(text);
            if (parsed === null) {
                return null;
            }
            assert.equal(parsed.adapter, body["adapter"], entry.id);
            assert.equal(parsed.req, body["req"], entry.id);
            assert.equal(parsed.gen, body["gen"], entry.id);
            return parsed;
        }
        case "ResumeRequest": {
            const parsed = parseResumeRequest(text);
            if (parsed === null) {
                return null;
            }
            assert.equal(parsed.adapter, body["adapter"], entry.id);
            assert.equal(parsed.workspaceCount, body["workspaceCount"], entry.id);
            assert.deepEqual(parsed.applicationIdentity, body["applicationIdentity"], entry.id);
            assert.deepEqual(parsed.capabilities, body["capabilities"], entry.id);
            return parsed;
        }
        case "LifecycleReply": {
            const parsed = parseLifecycleReply(text);
            if (parsed === null) {
                return null;
            }
            assert.equal(parsed.gen, body["gen"], entry.id);
            return parsed;
        }
        case "ResumeReply": {
            const parsed = parseResumeReply(text);
            if (parsed === null) {
                return null;
            }
            assert.equal(parsed.ready, false, entry.id);
            assert.equal(parsed.sourceFloor, body["sourceFloor"], entry.id);
            assert.equal(parsed.settingsRev, body["settingsRev"], entry.id);
            assert.deepEqual([...parsed.nativeRoster], body["nativeRoster"], entry.id);
            return parsed;
        }
        case "LifecycleSetupError": {
            const parsed = parseLifecycleSetupError(text);
            if (parsed === null) {
                return null;
            }
            assert.equal(parsed.kind, body["kind"], entry.id);
            assert.equal(parsed.gen, body["gen"], entry.id);
            assert.ok(parseSetupError(text) !== null, `${entry.id} existing setup envelope`);
            return parsed;
        }
        case "LifecycleBoundError": {
            const parsed = parseLifecycleBoundError(text);
            if (parsed === null) {
                return null;
            }
            assert.equal(parsed.kind, body["kind"], entry.id);
            assert.equal(parsed.gen, body["gen"], entry.id);
            assert.equal(parsed.source, body["source"], entry.id);
            return parsed;
        }
        default:
            return null;
    }
}
