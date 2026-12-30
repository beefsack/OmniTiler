// Shared world-client ESM artifact coverage: the unminified ESM bundle
// built from ts/world-client/src/index.ts through the kwin dev-tool
// esbuild (npm run build:esm, also run by npm test) imports as a real
// module with no KWin/QML globals present, its esbuild metafile proves
// every transitive input is under the shared package with zero external
// imports, and one representative handshake round-trip exercises the
// host-neutral seam with a generic (non-KWin) host identity and
// capabilities. Codec edge cases beyond the round-trip live in
// world-connection.test.ts against the same shared source.

import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import type * as SharedWorldClient from "../../ts/world-client/src/index";

type WorldClientEsm = typeof SharedWorldClient;

const DIST_DIR = join(process.cwd(), "..", "ts", "world-client", "dist");
const ARTIFACT_PATH = join(DIST_DIR, "world-client.mjs");
const METAFILE_PATH = join(DIST_DIR, "world-client.metafile.json");

interface EsbuildMetafile {
    readonly inputs: Record<string, unknown>;
    readonly outputs: Record<string, {
        readonly entryPoint?: string;
        readonly imports: ReadonlyArray<{ readonly path: string }>;
        readonly exports: ReadonlyArray<string>;
    }>;
}

async function loadArtifact(): Promise<WorldClientEsm> {
    // Dynamic import is the point of this test: a static import of the
    // artifact path would be bundled by the test build and would never
    // load the built ESM file as a module.
    const specifier = pathToFileURL(ARTIFACT_PATH).href;
    return (await import(specifier)) as WorldClientEsm;
}

const HOST_IDENTITY: SharedWorldClient.ApplicationIdentity = {
    appId: "org.example.host",
    executable: null,
    processId: "host-own",
};

const HOST_CAPABILITIES: SharedWorldClient.HostCapabilities = {
    hostOwned: true,
    equalCount: false,
    sharedNativeRoster: false,
    birthClear: true,
    nativeSelectorScope: "primary-only",
    windowSuppression: false,
    stateNeutralSuppression: false,
    levelTriggeredVisibility: false,
    maximize: false,
    fullscreen: false,
    nativeSticky: false,
    above: false,
    warp: false,
    tiledFloatTransfer: false,
    nonOverlayPager: true,
    nativeDynamicRoster: false,
    clearFocus: false,
    attachedModalDialogs: false,
    unavailableFacts: ["executable"],
};

describe("shared world-client ESM artifact", () => {
    it("bundles only shared-package inputs, has zero external imports, and carries no KWin/QML tokens", () => {
        const metafile = JSON.parse(readFileSync(METAFILE_PATH, "utf8")) as EsbuildMetafile;
        const outputKey = Object.keys(metafile.outputs).find((key) => key.endsWith("world-client.mjs"));
        assert.ok(outputKey !== undefined, "metafile records the ESM artifact output");
        const output = metafile.outputs[outputKey] as EsbuildMetafile["outputs"][string];
        assert.equal(output.imports.length, 0, "artifact has zero external imports");
        assert.ok(
            output.exports.includes("buildHandshakeRequest") && output.exports.includes("parseHandshakeReply"),
            "metafile export list carries the connection seam",
        );
        for (const input of Object.keys(metafile.inputs)) {
            assert.ok(
                input.startsWith("../ts/world-client/"),
                `every transitive input is under the shared package, got ${input}`,
            );
        }

        const lower = readFileSync(ARTIFACT_PATH, "utf8").toLowerCase();
        for (const token of [
            "kwin",
            "calldbus",
            "qml",
            "qtimer",
            "registershortcut",
            "windowactivated",
            "desktopfilename",
            "resourceclass",
            "windowrole",
            "__omnitiler",
        ]) {
            assert.ok(!lower.includes(token), `artifact must not contain KWin/QML token ${token}`);
        }
    });

    it("imports with no host globals present and round-trips a representative handshake", async () => {
        const globals = globalThis as Record<string, unknown>;
        assert.equal(globals["callDBus"], undefined, "no KWin D-Bus global in this process");
        assert.equal(globals["QTimer"], undefined, "no QML global in this process");

        const client = await loadArtifact();
        const handshake = client.buildHandshakeRequest("test-adapter", "req-1", HOST_IDENTITY, HOST_CAPABILITIES);
        assert.ok(handshake !== null, "handshake builds for a generic host");
        const value = JSON.parse(handshake) as Record<string, unknown>;
        assert.equal(value["type"], "handshake");
        assert.equal(value["adapter"], "test-adapter");
        assert.equal(value["req"], "req-1");
        assert.deepEqual(value["applicationIdentity"], {
            appId: "org.example.host",
            executable: null,
            processId: "host-own",
        });
        assert.equal((value["capabilities"] as Record<string, unknown>)["nativeSelectorScope"], "primary-only");

        const reply = client.parseHandshakeReply(
            '{"type":"handshake-reply","v":4,"adapter":"test-adapter","req":"req-1","gen":"gen-1","ready":false,"kind":""}',
        );
        assert.deepEqual(reply, { adapter: "test-adapter", req: "req-1", gen: "gen-1", ready: false, kind: "" });
    });
});
