// K1a connection foundation (strict v4 handshake + revisioned settings):
// exact wire shapes, correlation/capabilities, settings-before-reports
// ordering, fresh-generation cleanup, bound wait-deadline no-handshake
// regression, and generation-mismatch reconnect. Offline only: scripted
// in-memory transport, no D-Bus, no KWin.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import { startWorldAdapterEntry, WAIT_HOST_DEADLINE_MS } from "../src/world-entry";
import { WorldBridge } from "./world-producer-harness";
import { isOpaqueId } from "../../ts/world-client/src/index";
import {
    ABSENT_PROCESS_ID_TOKEN,
    buildHandshakeRequest,
    buildSettingsRequest,
    parseConnectionError,
    parseHandshakeReply,
    parseSettingsReply,
    parseSetupError,
} from "../../ts/world-client/src/index";
import {
    KWIN_UNAVAILABLE_FACTS,
    OWN_PROCESS_ID_TOKEN,
    defaultKwinCapabilities,
    mapNativePid,
    ownApplicationIdentity,
} from "../src/world-connection";

const GEN = "gen-1";

function handshakeAccept(adapter: string, req: string, gen: string): string {
    return JSON.stringify({
        type: "handshake-reply", v: 4, adapter, req, gen, ready: false, kind: "",
    });
}

function settingsAccept(adapter: string, gen: string, req: string, rev: string, status = "accepted"): string {
    return JSON.stringify({
        type: "settings-reply", v: 4, adapter, gen, req, rev, status, diagnostics: [],
    });
}

function boundMismatch(gen: string): string {
    return JSON.stringify({
        v: 4, outcome: "rejected", kind: "generation-mismatch",
        message: "generation-mismatch", gen,
        source: "", nativeInvalid: "0", clock: "7", gestureAssoc: null, gestureSettledAssoc: null,
    });
}

describe("v4 connection codecs (handshake + settings)", () => {
    it("own identity is null appId/executable with the fixed grammar-valid token", () => {
        const own = ownApplicationIdentity();
        assert.equal(own.appId, null);
        assert.equal(own.executable, null);
        assert.equal(own.processId, OWN_PROCESS_ID_TOKEN);
        assert.ok(isOpaqueId(OWN_PROCESS_ID_TOKEN), "fixed token is Id grammar-valid");
    });

    it("capabilities are truthful host limits with floor-true scope and no unowned hide", () => {
        // Floor default (KWin 6.6 has no per-output API): all-outputs.
        const floor = defaultKwinCapabilities();
        assert.equal(floor.nativeSelectorScope, "all-outputs");
        // A 6.7 host with the per-output read method claims per-output.
        const perOutput = defaultKwinCapabilities(true);
        assert.equal(perOutput.nativeSelectorScope, "per-output");
        const caps = floor;
        assert.equal(caps.hostOwned, true);
        assert.equal(caps.equalCount, true);
        assert.equal(caps.birthClear, true);
        assert.equal(caps.warp, false);
        assert.equal(caps.tiledFloatTransfer, true);
        assert.equal(caps.nonOverlayPager, true, "the OS-hosted tray workspace list is a non-overlay pager");
        // No independent recoverable per-window hide actuator exists
        // (minimized holds fail closed; hidden only aliases eligibility),
        // so suppression stays false and selection rides the host-owned
        // native route. StateTarget actuation plus persist-before-write
        // preimages are production-wired (the automatic keepAbove is
        // retired), so above is true.
        assert.equal(caps.windowSuppression, false);
        assert.equal(caps.above, true);
        assert.deepEqual([...caps.unavailableFacts], [...KWIN_UNAVAILABLE_FACTS]);
        const order = [
            "privileged", "managed", "acceptsInput", "activationInhibited", "toolWindow", "owned",
            "transient", "modal", "resizable", "above", "below", "owner", "parent", "role", "appId",
            "executable", "processId", "class", "title", "activationPolicy", "layer", "shellSurface",
        ];
        let prev = -1;
        for (const fact of caps.unavailableFacts) {
            const at = order.indexOf(fact);
            assert.ok(at > prev, `${fact} in catalog order, unique`);
            prev = at;
        }
        // processId supported (own token non-null), executable unavailable (own null).
        // resizable stays supported via the script `resizeable` bool
        // (src/window.h:541 at the v6.6.0 floor pin).
        assert.ok(caps.unavailableFacts.indexOf("processId") < 0);
        assert.ok(caps.unavailableFacts.indexOf("executable") >= 0);
        assert.ok(caps.unavailableFacts.indexOf("shellSurface") >= 0);
        assert.ok(caps.unavailableFacts.indexOf("resizable") < 0);
    });

    it("handshake builder emits the exact v4 shape in contract key order", () => {
        const text = buildHandshakeRequest("adapter-a", "req-1", ownApplicationIdentity(), defaultKwinCapabilities());
        assert.ok(text !== null);
        const body = JSON.parse(text as string) as Record<string, unknown>;
        assert.deepEqual(Object.keys(body), ["type", "v", "adapter", "req", "applicationIdentity", "capabilities"]);
        assert.deepEqual(body["applicationIdentity"], { appId: null, executable: null, processId: OWN_PROCESS_ID_TOKEN });
        const caps = body["capabilities"] as Record<string, unknown>;
        assert.deepEqual(Object.keys(caps), [
            "hostOwned", "equalCount", "sharedNativeRoster", "birthClear", "nativeSelectorScope", "windowSuppression",
            "maximize", "fullscreen", "nativeSticky", "above", "warp", "tiledFloatTransfer", "unavailableFacts",
            "detachedFullscreenView", "nonOverlayPager", "nativeDynamicRoster",
            "stateNeutralSuppression", "levelTriggeredVisibility", "clearFocus", "attachedModalDialogs",
        ]);
        assert.equal(caps["detachedFullscreenView"], false, "KDE declares no detached fullscreen view");
        assert.equal(caps["nonOverlayPager"], true, "the KDE tray workspace list stays listed under fullscreen");
        assert.equal(caps["nativeDynamicRoster"], false, "KDE declares no host-owned native dynamic roster");
        assert.equal(caps["stateNeutralSuppression"], false, "KDE declares no state-neutral suppression");
        assert.equal(caps["levelTriggeredVisibility"], false, "KDE declares no level-triggered visibility");
        assert.equal(caps["clearFocus"], false, "KDE does not declare native focus clearing");
        assert.equal(caps["attachedModalDialogs"], false, "KDE does not declare attached modal dialogs");
        // A request never parses as a reply (exact type tag).
        assert.equal(parseHandshakeReply(text as string), null);
        const acceptText = handshakeAccept("adapter-a", "req-1", GEN);
        assert.deepEqual(parseHandshakeReply(acceptText), {
            adapter: "adapter-a", req: "req-1", gen: GEN, ready: false, kind: "",
        });
    });

    it("handshake builder fails closed on inconsistency and bad facts", () => {
        const caps = defaultKwinCapabilities();
        // Executable non-null while declared unavailable refuses.
        assert.equal(
            buildHandshakeRequest("adapter-a", "req-1", { appId: null, executable: "x", processId: OWN_PROCESS_ID_TOKEN }, caps),
            null,
        );
        // Null processId while supported refuses.
        assert.equal(
            buildHandshakeRequest("adapter-a", "req-1", { appId: null, executable: null, processId: null }, caps),
            null,
        );
        // Unordered, duplicate, and unknown facts refuse.
        const badFacts: ReadonlyArray<string>[] = [
            ["toolWindow", "privileged"],
            ["privileged", "privileged"],
            ["not-a-fact"],
        ];
        for (const facts of badFacts) {
            assert.equal(
                buildHandshakeRequest("adapter-a", "req-1", ownApplicationIdentity(), { ...caps, unavailableFacts: facts }),
                null,
            );
        }
        assert.equal(buildHandshakeRequest("", "req-1", ownApplicationIdentity(), caps), null);
        // A non-boolean capability type refuses instead of coercing.
        assert.equal(
            buildHandshakeRequest("adapter-a", "req-1", ownApplicationIdentity(), {
                ...caps,
                nonOverlayPager: 1 as unknown as boolean,
            }),
            null,
        );
    });

    it("nativeDynamicRoster true requires host ownership and an approved scope", () => {
        const caps = defaultKwinCapabilities();
        assert.equal(caps.nativeDynamicRoster, false, "the KWin producer declares the explicit false");
        // True without host ownership refuses.
        assert.equal(
            buildHandshakeRequest("adapter-a", "req-1", ownApplicationIdentity(), {
                ...caps, hostOwned: false, nativeSelectorScope: "all-outputs", nativeDynamicRoster: true,
            }),
            null,
        );
        // True on a per-output scope refuses, shared roster or not.
        assert.equal(
            buildHandshakeRequest("adapter-a", "req-1", ownApplicationIdentity(), {
                ...caps, nativeSelectorScope: "per-output", nativeDynamicRoster: true,
            }),
            null,
        );
        assert.equal(
            buildHandshakeRequest("adapter-a", "req-1", ownApplicationIdentity(), {
                ...caps, sharedNativeRoster: false, nativeSelectorScope: "per-output", nativeDynamicRoster: true,
            }),
            null,
        );
        // True host-owned on an approved scope builds and rides explicit.
        for (const scope of ["all-outputs", "primary-only"] as const) {
            const text = buildHandshakeRequest("adapter-a", "req-1", ownApplicationIdentity(), {
                ...caps, nativeSelectorScope: scope, nativeDynamicRoster: true,
            });
            assert.ok(text !== null, `true on ${scope} builds`);
            const body = JSON.parse(text as string) as { capabilities: Record<string, unknown> };
            assert.equal(body.capabilities["nativeDynamicRoster"], true);
        }
        // A non-boolean nativeDynamicRoster refuses instead of coercing.
        assert.equal(
            buildHandshakeRequest("adapter-a", "req-1", ownApplicationIdentity(), {
                ...caps,
                nativeDynamicRoster: "yes" as unknown as boolean,
            }),
            null,
        );
    });

    it("own processId refuses the window-only absent token without narrowing other IDs", () => {
        const caps = defaultKwinCapabilities();
        // Mirrors valid_own_process_identity_text in
        // crates/tiler-core/src/connection.rs: own identity can never be
        // known-absent, so the window-only absent token fails the handshake
        // grammar before any send.
        assert.equal(
            buildHandshakeRequest("adapter-a", "req-1", {
                appId: null, executable: null, processId: ABSENT_PROCESS_ID_TOKEN,
            }, caps),
            null,
        );
        // Every other opaque Id spelling stays a legal own processId.
        for (const processId of [OWN_PROCESS_ID_TOKEN, "pid-own-1", "42"]) {
            const text = buildHandshakeRequest("adapter-a", "req-1", {
                appId: null, executable: null, processId,
            }, caps);
            assert.ok(text !== null, `${processId} stays a legal own processId`);
            const body = JSON.parse(text as string) as Record<string, unknown>;
            assert.deepEqual(body["applicationIdentity"], {
                appId: null, executable: null, processId,
            });
        }
        // The window lane is unchanged: native zero still maps to the
        // window-only absent token.
        assert.equal(mapNativePid(0), ABSENT_PROCESS_ID_TOKEN);
    });

    it("mirrors the closed selector vocabulary while producer declarations stay unchanged", () => {
        const caps = defaultKwinCapabilities();
        for (const scope of ["per-output", "all-outputs", "primary-only"] as const) {
            const text = buildHandshakeRequest("adapter-a", "req-1", ownApplicationIdentity(), {
                ...caps,
                nativeSelectorScope: scope,
            });
            assert.ok(text !== null, `${scope} is a valid selector token`);
            const body = JSON.parse(text as string) as Record<string, unknown>;
            const emitted = body["capabilities"] as Record<string, unknown>;
            assert.equal(emitted["nativeSelectorScope"], scope);
            assert.equal(emitted["detachedFullscreenView"], false);
            assert.equal(emitted["nonOverlayPager"], true);
        }
        for (const token of ["independent", "PrimaryOnly", "", "primary-only "]) {
            assert.equal(
                buildHandshakeRequest("adapter-a", "req-1", ownApplicationIdentity(), {
                    ...caps,
                    nativeSelectorScope: token as "per-output" | "all-outputs" | "primary-only",
                }),
                null,
                `unknown selector token ${JSON.stringify(token)} refuses`,
            );
        }
        // The mirror accepts the platform-neutral token, but KWin still
        // produces only its two truthful host scopes.
        assert.equal(defaultKwinCapabilities().nativeSelectorScope, "all-outputs");
        assert.equal(defaultKwinCapabilities(true).nativeSelectorScope, "per-output");
    });

    it("handshake-reply parses the exact contract shapes and refuses the rest", () => {
        const accept = parseHandshakeReply(handshakeAccept("adapter-a", "req-1", GEN));
        assert.deepEqual(accept, {
            adapter: "adapter-a", req: "req-1", gen: GEN, ready: false, kind: "",
        });
        // ready:true with a generation and empty kind is wire-valid per the
        // Rust shape rule (the entry still never binds it: only ready:false
        // accepts), while ready:true without a generation refuses.
        assert.deepEqual(
            parseHandshakeReply(JSON.stringify({ type: "handshake-reply", v: 4, adapter: "adapter-a", req: "req-1", gen: GEN, ready: true, kind: "" })),
            { adapter: "adapter-a", req: "req-1", gen: GEN, ready: true, kind: "" },
        );
        // ready:true, kind on a null-gen refusal, null gen on accept, unknown kind, wrong v/type, extra keys.
        const bad = [
            JSON.stringify({ type: "handshake-reply", v: 4, adapter: "adapter-a", req: "req-1", gen: null, ready: true, kind: "" }),
            JSON.stringify({ type: "handshake-reply", v: 4, adapter: "adapter-a", req: "req-1", gen: GEN, ready: false, kind: "malformed" }),
            JSON.stringify({ type: "handshake-reply", v: 4, adapter: "adapter-a", req: "req-1", gen: null, ready: false, kind: "" }),
            JSON.stringify({ type: "handshake-reply", v: 4, adapter: "adapter-a", req: "req-1", gen: null, ready: false, kind: "nope" }),
            JSON.stringify({ type: "handshake-reply", v: 3, adapter: "adapter-a", req: "req-1", gen: GEN, ready: false, kind: "" }),
            JSON.stringify({ type: "handshake", v: 4, adapter: "adapter-a", req: "req-1", gen: GEN, ready: false, kind: "" }),
            JSON.stringify({ type: "handshake-reply", v: 4, adapter: "adapter-a", req: "req-1", gen: GEN, ready: false, kind: "", extra: 1 }),
        ];
        for (const text of bad) {
            assert.equal(parseHandshakeReply(text), null, `refuses ${text.slice(0, 80)}`);
        }
        // Refusal shape parses.
        assert.deepEqual(
            parseHandshakeReply(JSON.stringify({ type: "handshake-reply", v: 4, adapter: "a", req: "r", gen: null, ready: false, kind: "malformed" })),
            { adapter: "a", req: "r", gen: null, ready: false, kind: "malformed" },
        );
    });

    it("settings builder orders canonical keys and refuses bad revisions", () => {
        const values: Array<[string, unknown]> = [
            ["refill", "last-remaining-workspace"],
            ["gap", 8],
            ["mode", "per-output-local"],
        ];
        const text = buildSettingsRequest("adapter-a", GEN, "set-1", "1", values);
        assert.ok(text !== null);
        const body = JSON.parse(text as string) as Record<string, unknown>;
        assert.deepEqual(Object.keys(body), ["type", "v", "adapter", "gen", "req", "rev", "values"]);
        assert.deepEqual(Object.keys(body["values"] as Record<string, unknown>), ["gap", "mode", "refill"]);
        for (const rev of ["01", "", "0x1", "18446744073709551616"]) {
            assert.equal(buildSettingsRequest("adapter-a", GEN, "set-1", rev, values), null, `bad rev ${rev}`);
        }
        assert.equal(buildSettingsRequest("adapter-a", GEN, "set-1", "1", [["gap", 8], ["gap", 9]]), null);
        assert.equal(buildSettingsRequest("adapter-a", GEN, "set-1", "1", [["gap", Number.NaN]]), null);
    });

    it("settings-reply parses all dispositions and refuses bad shapes", () => {
        for (const status of ["accepted", "stale", "revision-reused"]) {
            const parsed = parseSettingsReply(settingsAccept("adapter-a", GEN, "set-1", "3", status));
            assert.deepEqual(parsed, {
                adapter: "adapter-a", gen: GEN, req: "set-1", rev: "3",
                status, diagnostics: [],
            });
        }
        const withDiag = JSON.parse(settingsAccept("adapter-a", GEN, "set-1", "1")) as Record<string, unknown>;
        withDiag["diagnostics"] = [{ key: "mode", kind: "restart-required" }];
        assert.deepEqual(parseSettingsReply(JSON.stringify(withDiag))?.diagnostics, [
            { key: "mode", kind: "restart-required" },
        ]);
        const bad = [
            JSON.stringify({ type: "settings-reply", v: 4, adapter: "a", gen: GEN, req: "r", rev: "1", status: "nope", diagnostics: [] }),
            JSON.stringify({ type: "settings-reply", v: 4, adapter: "a", gen: GEN, req: "r", rev: "01", status: "accepted", diagnostics: [] }),
            JSON.stringify({ type: "settings-reply", v: 4, adapter: "a", gen: GEN, req: "r", rev: "1", status: "accepted", diagnostics: [{ key: "k", kind: "nope" }] }),
            JSON.stringify({ type: "settings-reply", v: 4, adapter: "a", gen: GEN, req: "r", rev: "1", status: "accepted", diagnostics: [{ key: "k", kind: "missing" }, { key: "k", kind: "missing" }] }),
        ];
        for (const text of bad) {
            assert.equal(parseSettingsReply(text), null);
        }
    });

    it("identity and key bounds are UTF-8 bytes, not JS length", () => {
        // 3000 chars but 6000 bytes: within .length 4096, over 4096 bytes.
        const wide = "\u00e9".repeat(3000);
        assert.equal(
            buildHandshakeRequest("adapter-a", "req-1", { appId: wide, executable: null, processId: OWN_PROCESS_ID_TOKEN }, defaultKwinCapabilities()),
            null,
        );
        assert.equal(
            buildSettingsRequest("adapter-a", GEN, "set-1", "1", [[wide, 8]]),
            null,
            "wide settings key refuses",
        );
    });

    it("settings-key admission matches Rust bounds, nested opacity, and diagnostic echo", () => {
        const ascii4096 = "a".repeat(4096);
        const multibyte4096 = "\u00e9".repeat(2048);
        const ascii4097 = "a".repeat(4097);
        const multibyte4097 = `${multibyte4096}a`;
        const nested4097 = "n".repeat(4097);

        // Accepted: empty direct name, 4096-byte ASCII/multibyte direct names,
        // and nested JSON keys >4096 bytes with raw values unchanged.
        const values: Array<[string, unknown]> = [
            ["", true],
            [ascii4096, 1],
            [multibyte4096, "ok"],
            ["unknown", { [nested4097]: null }],
        ];
        const text = buildSettingsRequest("adapter-a", GEN, "set-1", "1", values);
        assert.ok(text !== null, "empty direct key, 4096-byte direct keys, and >4096-byte nested key accept");
        const body = JSON.parse(text as string) as { values: Record<string, unknown> };
        assert.deepEqual(body.values, {
            "": true,
            [ascii4096]: 1,
            [multibyte4096]: "ok",
            unknown: { [nested4097]: null },
        });

        // Strict over-cap direct names and non-finite nested values still refuse.
        assert.equal(buildSettingsRequest("adapter-a", GEN, "set-1", "1", [[ascii4097, true]]), null);
        assert.equal(buildSettingsRequest("adapter-a", GEN, "set-1", "1", [[multibyte4097, true]]), null);
        assert.equal(
            buildSettingsRequest("adapter-a", GEN, "set-1", "1", [["unknown", { [nested4097]: Number.NaN }]]),
            null,
        );

        // Diagnostic unknown keys (including empty, NUL, multibyte, 4096-byte) echo; >4096 bytes refuses.
        const withDiag = JSON.parse(settingsAccept("adapter-a", GEN, "set-1", "1")) as Record<string, unknown>;
        const echoed = [
            { key: "", kind: "unknown-field" },
            { key: "\u0000setting", kind: "unknown-field" },
            { key: "\u672a\u77e5", kind: "unknown-field" },
            { key: multibyte4096, kind: "unknown-field" },
        ];
        withDiag["diagnostics"] = echoed;
        assert.deepEqual(parseSettingsReply(JSON.stringify(withDiag))?.diagnostics, echoed);
        withDiag["diagnostics"] = [{ key: multibyte4097, kind: "unknown-field" }];
        assert.equal(parseSettingsReply(JSON.stringify(withDiag)), null);
    });

    it("connection replies refuse over-bound payloads before JSON.parse", () => {
        const accept = handshakeAccept("adapter-a", "req-1", GEN);
        const pad = " ".repeat(4 * 1024 * 1024);
        // Surrounding whitespace parses as valid JSON, so only the
        // pre-parse bound can refuse these.
        assert.equal(parseHandshakeReply(`${pad}${accept}`), null);
        const settings = settingsAccept("adapter-a", GEN, "set-1", "1");
        assert.equal(parseSettingsReply(`${settings}${pad}`), null);
        assert.equal(parseConnectionError(`${pad}${boundMismatch(GEN)}`), null);
    });
    it("connection errors bind generation-mismatch for the reconnect path", () => {
        assert.deepEqual(parseConnectionError(boundMismatch(GEN)), {
            kind: "generation-mismatch", message: "generation-mismatch", gen: GEN,
        });
        assert.equal(parseConnectionError(JSON.stringify({ v: 4, outcome: "rejected", kind: "x", message: "m", gen: GEN })), null);
    });
    it("setup errors strictly accept five-key unbound errors and reject bound or extra keys", () => {
        const fiveKey = JSON.stringify({ v: 4, outcome: "rejected", kind: "generation-mismatch", message: "generation mismatch", gen: GEN });
        assert.deepEqual(parseSetupError(fiveKey), {
            kind: "generation-mismatch", message: "generation mismatch", gen: GEN,
        });
        assert.equal(parseSetupError(boundMismatch(GEN)), null);
        assert.equal(
            parseSetupError(JSON.stringify({ v: 4, outcome: "rejected", kind: "malformed", message: "m", gen: GEN, extra: 1 })),
            null,
        );
    });

    it("native pid maps -1 to the own token, 0 to the absent token, positives to decimal Id text, else null", () => {
        assert.equal(mapNativePid(-1), OWN_PROCESS_ID_TOKEN);
        assert.equal(mapNativePid(0), ABSENT_PROCESS_ID_TOKEN);
        assert.equal(mapNativePid(1), "1");
        assert.equal(mapNativePid(4194304), "4194304");
        for (const bad of [-2, 1.5, Number.NaN, "12", null, undefined, {}, []]) {
            assert.equal(mapNativePid(bad), null);
        }
        assert.ok(isOpaqueId(mapNativePid(-1) as string));
        assert.ok(isOpaqueId(mapNativePid(0) as string));
        assert.ok(isOpaqueId(mapNativePid(42) as string));
    });
});

interface Call {
    method: string;
    payload: string;
    callback: (reply: unknown) => void;
}

interface Timer {
    delay: number;
    cancelled: boolean;
    cb: () => void;
}

interface SelectorSignal {
    readonly handlers: Array<(payload?: unknown) => void>;
    readonly signal: {
        readonly connect: (handler: (payload?: unknown) => void) => void;
        readonly disconnect: (handler: (payload?: unknown) => void) => void;
    };
}

function fakeSelectorSignal(): SelectorSignal {
    const handlers: Array<(payload?: unknown) => void> = [];
    return {
        handlers,
        signal: {
            connect: (handler) => { handlers.push(handler); },
            disconnect: (handler) => {
                const index = handlers.indexOf(handler);
                if (index >= 0) {
                    handlers.splice(index, 1);
                }
            },
        },
    };
}

function payloadOf(call: Call): Record<string, unknown> {
    return JSON.parse(call.payload) as Record<string, unknown>;
}

function handshakeSends(calls: Call[]): Call[] {
    return discoverCalls(calls, "DiscoverWorld").filter((call) => payloadOf(call)["type"] === "handshake");
}

function startFlow({ throwFirstHandshake = false, circularWorkspaceMode = false } = {}) {
    const ws = { id: "ws1" };
    const wins = [{
        internalId: "win-a", normalWindow: true, managed: true, deleted: false, transient: false,
        transientFor: null, dialog: false, modal: false, wantsInput: true,
        frameGeometry: { x: 0, y: 0, width: 200, height: 200 },
        output: { name: "out" }, desktops: [ws],
        minimized: false, hidden: false, fullscreen: false, maximized: false, sticky: false,
        keepAbove: false, keepBelow: false, minSize: null, maxSize: null,
    }];
    const surface = {
        windowList: () => wins,
        screens: [{ name: "out", geometry: { x: 0, y: 0, width: 1920, height: 1080 } }],
        desktops: [ws],
        activeScreen: { name: "out" },
        activeWindow: wins[0],
        currentDesktop: ws,
        cursorPos: { x: 2, y: 100 },
        clientArea: () => ({ x: 0, y: 0, width: 800, height: 600 }),
        currentDesktopForScreen: () => ws,
        setCurrentDesktopForScreen: () => undefined,
        sendClientToScreen: () => undefined,
        createDesktop: () => null as unknown as object,
        removeDesktop: () => undefined,
    };
    const calls: Call[] = [];
    const timers: Timer[] = [];
    const logs: string[] = [];
    const selector = fakeSelectorSignal();
    const configSignal = fakeSelectorSignal();
    let gapValue = 8;
    const circularMode: Record<string, unknown> = {};
    circularMode["self"] = circularMode;
    const options = {
        perOutputVirtualDesktops: true,
        perOutputVirtualDesktopsChanged: selector.signal,
        configChanged: configSignal.signal,
    };
    const handle = startWorldAdapterEntry({
        options,
        workspace: surface,
        owner: "owner-a",
        adapter: "test-adapter",
        callDbus: (_s, _p, _i, method, payload, callback) => {
            calls.push({ method, payload, callback });
            if (throwFirstHandshake && method === "DiscoverWorld" &&
                (JSON.parse(payload) as Record<string, unknown>)["type"] === "handshake") {
                throwFirstHandshake = false;
                throw new Error("synchronous discovery transport failure");
            }
            if (method === "ReadFloatIntent") {
                let corr = "-";
                try {
                    corr = (JSON.parse(payload) as Record<string, unknown>)["correlation_id"] as string;
                } catch (error) {
                    void error;
                }
                callback(JSON.stringify({
                    v: 2, correlation_id: corr, outcome: "degraded",
                    records: [], stored: 0, returned: 0, reason: "unreadable",
                }));
            }
        },
        scheduleOnce: (delay, cb) => {
            const timer: Timer = { delay, cancelled: false, cb };
            timers.push(timer);
            return () => { timer.cancelled = true; };
        },
        log: (line) => { logs.push(line); },
        gestureActive: () => false,
        registerShortcutFn: () => true,
        readWorkspaceModeFn: () => (circularWorkspaceMode ? circularMode : "per-output-local"),
        readInnerGapFn: () => gapValue,
    });
    assert.ok(handle !== null);
    const fireActiveDeadlines = (delay: number): void => {
        const active = timers.filter((timer) => timer.delay === delay && !timer.cancelled);
        for (const timer of active) {
            timer.cb();
        }
    };
    return {
        handle: handle as NonNullable<typeof handle>, calls, timers, logs, fireActiveDeadlines,
        fireSelectorChange: (enabled: boolean): void => {
            options.perOutputVirtualDesktops = enabled;
            for (const handler of [...selector.handlers]) {
                handler(enabled);
            }
        },
        fireConfigChange: (gap?: number): void => {
            if (gap !== undefined) {
                gapValue = gap;
            }
            for (const handler of [...configSignal.handlers]) {
                handler(undefined);
            }
        },
    };
}

function discoverCalls(calls: Call[], method: string): Call[] {
    return calls.filter((c) => c.method === method);
}

describe("entry connection sequencing (K1a)", () => {
    it("handshake on DiscoverWorld binds generation and settings gate the first report", () => {
        const flow = startFlow();
        assert.equal(discoverCalls(flow.calls, "DiscoverWorld").length, 1);
        const handshake = discoverCalls(flow.calls, "DiscoverWorld")[0] as Call;
        const hsBody = JSON.parse(handshake.payload) as Record<string, unknown>;
        assert.equal(hsBody["type"], "handshake");
        assert.equal(hsBody["v"], 4);
        assert.equal(hsBody["adapter"], "test-adapter");
        const req = hsBody["req"] as string;
        assert.deepEqual(hsBody["applicationIdentity"], {
            appId: null, executable: null, processId: OWN_PROCESS_ID_TOKEN,
        });
        handshake.callback(handshakeAccept("test-adapter", req, GEN));
        // Settings rides the same method before any DescribeWorld.
        const settingsCalls = discoverCalls(flow.calls, "DiscoverWorld").slice(1);
        assert.equal(settingsCalls.length, 1, "exactly one settings send after handshake");
        const settingsBody = JSON.parse((settingsCalls[0] as Call).payload) as Record<string, unknown>;
        assert.equal(settingsBody["type"], "settings");
        assert.equal(settingsBody["v"], 4);
        assert.equal(settingsBody["gen"], GEN);
        assert.equal(settingsBody["rev"], "1", "fresh lifetime starts at rev 1");
        const values = settingsBody["values"] as Record<string, unknown>;
        assert.ok("gap" in values && "mode" in values && "refill" in values);
        // The first report waits for the accepted settings reply.
        assert.equal(
            flow.calls.filter((c) => c.method === "DescribeWorld").length, 0,
            "no report before accepted settings",
        );
        // A stale settings reply (wrong request) neither settles nor
        // dirties: no report and no resend.
        const stale = JSON.parse(settingsAccept("test-adapter", GEN, "set-999", "1")) as Record<string, unknown>;
        assert.equal(stale["req"], "set-999");
        (settingsCalls[0] as Call).callback(JSON.stringify(stale));
        assert.equal(
            flow.calls.filter((c) => c.method === "DescribeWorld").length, 0,
            "stale settings reply sends no report",
        );
        assert.equal(
            discoverCalls(flow.calls, "DiscoverWorld").length, 2,
            "stale settings reply triggers no resend",
        );
        // The correlated accept makes dispatch authoritative.
        (settingsCalls[0] as Call).callback(
            settingsAccept("test-adapter", GEN, settingsBody["req"] as string, "1"),
        );
        const describeIdx = flow.calls.findIndex((c) => c.method === "DescribeWorld");
        assert.ok(describeIdx >= 0, "report follows accepted settings");
        const capture = flow.calls[describeIdx] as Call;
        assert.equal((JSON.parse(capture.payload) as Record<string, unknown>)["gen"], GEN);
        flow.handle.stop();
    });

    it("lost settings send retries the same revision on the next dispatch", () => {
        const flow = startFlow();
        const handshake = discoverCalls(flow.calls, "DiscoverWorld")[0] as Call;
        handshake.callback(handshakeAccept("test-adapter", (JSON.parse(handshake.payload) as Record<string, unknown>)["req"] as string, GEN));
        const first = discoverCalls(flow.calls, "DiscoverWorld")[1] as Call;
        const firstBody = JSON.parse(first.payload) as Record<string, unknown>;
        const firstRev = firstBody["rev"] as string;
        // Fire the settings 2 s timeout: retry must keep the content key
        // and revision (no bump merely because the timer fired).
        const timeouts = flow.timers.filter((t) => t.delay === 2000);
        assert.ok(timeouts.length >= 1, "settings timeout armed");
        (timeouts[timeouts.length - 1] as { cb: () => void }).cb();
        assert.equal(
            flow.calls.filter((c) => c.method === "DescribeWorld").length, 0,
            "still no report before accepted settings",
        );
        // Any dispatch (here via an explicit focus press) resends settings.
        flow.handle.requestFocus("left");
        const sends = discoverCalls(flow.calls, "DiscoverWorld").slice(1);
        assert.equal(sends.length, 2, "exactly one retry send");
        const retryBody = JSON.parse((sends[1] as Call).payload) as Record<string, unknown>;
        assert.equal(retryBody["type"], "settings");
        assert.equal(retryBody["rev"], firstRev, "equal content retains the revision");
        // Accepting the retry authorizes dispatch, which carries the parked
        // focus press as one capture-local inline command on the first
        // report; no queue lane exists on this route.
        (sends[1] as Call).callback(
            settingsAccept("test-adapter", GEN, retryBody["req"] as string, retryBody["rev"] as string),
        );
        const reportCall = flow.calls.filter((c) => c.method === "DescribeWorld").pop() as Call | undefined;
        assert.ok(reportCall !== undefined, "report dispatches after accepted retry");
        const reportBody = JSON.parse(reportCall.payload) as Record<string, unknown>;
        const inline = reportBody["inlineCommands"] as Array<Record<string, unknown>>;
        assert.ok(Array.isArray(inline) && inline.length === 1, "parked focus press rides one inline command");
        assert.equal(inline[0]?.["op"], "focus-directional", "inline command is the focus-directional press");
        assert.deepEqual(inline[0]?.["win"], { currentFocus: true },
            "inline focus names the live foreground by the closed current-focus marker");
        assert.equal(inline[0]?.["direction"], "left", "inline focus keeps the pressed direction");
        flow.handle.stop();
    });

    it("lost initial settings reply recovers via the discovery host deadline; accepted settings retire it", () => {
        const flow = startFlow();
        try {
            const handshake = handshakeSends(flow.calls)[0] as Call;
            handshake.callback(handshakeAccept("test-adapter", payloadOf(handshake)["req"] as string, GEN));
            const settingsSends = () =>
                discoverCalls(flow.calls, "DiscoverWorld").filter((c) => payloadOf(c)["type"] === "settings");
            const firstSettings = settingsSends()[0] as Call;
            assert.equal(payloadOf(firstSettings)["rev"], "1");
            assert.equal(discoverCalls(flow.calls, "DescribeWorld").length, 0, "gated before accepted settings");
            // The settings reply is lost (the host never calls back): the
            // 2 s logical timeout only marks the send retryable. No native
            // event arrives while idle, so the discovery host deadline -
            // not a new timer - must own the recovery.
            const settingsTimeout = flow.timers.filter((t) => t.delay === 2000 && !t.cancelled).pop();
            assert.ok(settingsTimeout !== undefined, "settings timeout armed");
            settingsTimeout.cb();
            assert.ok(flow.logs.includes("omnitiler:world:settings-timeout recovery=on-next-event"));
            assert.equal(settingsSends().length, 1, "the 2 s timeout alone resends nothing");
            assert.equal(handshakeSends(flow.calls).length, 1, "no immediate rediscovery either");
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            assert.ok(flow.logs.includes("omnitiler:world:discover-host-timeout recovery=rediscover"));
            const handshakes = handshakeSends(flow.calls);
            assert.equal(handshakes.length, 2, "host deadline rediscovers while settings are unaccepted");
            const retryHandshake = handshakes[1] as Call;
            retryHandshake.callback(handshakeAccept("test-adapter", payloadOf(retryHandshake)["req"] as string, GEN));
            const retrySends = settingsSends();
            assert.equal(retrySends.length, 2, "rediscovery resends settings for the still-gated generation");
            const retrySettings = retrySends[1] as Call;
            assert.equal(payloadOf(retrySettings)["rev"], "1", "equal content retains the revision");
            assert.equal(discoverCalls(flow.calls, "DescribeWorld").length, 0, "still gated until the retry is accepted");
            retrySettings.callback(settingsAccept(
                "test-adapter", GEN, payloadOf(retrySettings)["req"] as string, payloadOf(retrySettings)["rev"] as string,
            ));
            assert.ok(
                discoverCalls(flow.calls, "DescribeWorld").some((c) => payloadOf(c)["gen"] === GEN),
                "accepted retry authorizes the first report",
            );
            // Healthy idle: accepted settings retired the discovery chain,
            // so repeated host deadlines only re-arm the held wait.
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            assert.equal(handshakeSends(flow.calls).length, 2, "no handshake repeats while healthily idle");
            assert.equal(settingsSends().length, 2, "no settings resend repeats while healthily idle");
        } finally {
            flow.handle.stop();
        }
    });

    it("lost same-generation rebind settings recovers on the host deadline, then healthy idle", () => {
        const flow = startFlow();
        try {
            const settingsSends = () =>
                discoverCalls(flow.calls, "DiscoverWorld").filter((c) => payloadOf(c)["type"] === "settings");
            const handshake = handshakeSends(flow.calls)[0] as Call;
            handshake.callback(handshakeAccept("test-adapter", payloadOf(handshake)["req"] as string, GEN));
            const firstSettings = settingsSends()[0] as Call;
            firstSettings.callback(settingsAccept(
                "test-adapter", GEN, payloadOf(firstSettings)["req"] as string, payloadOf(firstSettings)["rev"] as string,
            ));
            const reportsBeforeRebind = discoverCalls(flow.calls, "DescribeWorld").length;
            assert.ok(reportsBeforeRebind >= 1, "gate open after accepted settings");
            // A wait-lane mismatch rediscovers; the same generation rebinds,
            // but the bind clears the accepted settings, so the gate closes
            // until the refresh flight sent at bind is accepted. That
            // refresh reply is then lost (no callback ever arrives).
            const wait = discoverCalls(flow.calls, "WaitWorldWake")[0] as Call;
            wait.callback(boundMismatch(GEN));
            const rebinds = handshakeSends(flow.calls);
            assert.equal(rebinds.length, 2, "mismatch triggers one fresh handshake");
            (rebinds[1] as Call).callback(handshakeAccept("test-adapter", payloadOf(rebinds[1] as Call)["req"] as string, GEN));
            assert.equal(settingsSends().length, 2, "rebind sends one refresh settings flight");
            // The bind cleared the accepted settings, so the lost refresh
            // leaves the gate closed: the still-live discovery chain must
            // rediscover on the host deadline even while idle.
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            assert.equal(
                discoverCalls(flow.calls, "DescribeWorld").length, reportsBeforeRebind,
                "no report while the lost refresh leaves the gate closed",
            );
            assert.ok(
                flow.logs.includes("omnitiler:world:discover-host-timeout recovery=rediscover"),
                "lost rebind refresh recovers via the host deadline",
            );
            const recovery = handshakeSends(flow.calls);
            assert.equal(recovery.length, 3, "host deadline rediscovers after the lost refresh");
            (recovery[2] as Call).callback(handshakeAccept("test-adapter", payloadOf(recovery[2] as Call)["req"] as string, GEN));
            const retried = settingsSends();
            assert.equal(retried.length, 3, "rediscovery resends settings for the rebind");
            const retrySettings = retried[2] as Call;
            retrySettings.callback(settingsAccept(
                "test-adapter", GEN, payloadOf(retrySettings)["req"] as string, payloadOf(retrySettings)["rev"] as string,
            ));
            assert.equal(
                discoverCalls(flow.calls, "DescribeWorld").length, reportsBeforeRebind + 1,
                "accepted retry reopens the gate with exactly one new report",
            );
            // Healthy idle: acceptance retired the chain (accept-side
            // fence), so repeated host deadlines only re-arm the wait.
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            assert.equal(handshakeSends(flow.calls).length, 3, "no handshake repeats while healthily idle");
            assert.equal(settingsSends().length, 3, "no settings resend repeats while healthily idle");
        } finally {
            flow.handle.stop();
        }
    });

    it("settings accept during a newer outstanding discovery does not cancel its chain", () => {
        const flow = startFlow();
        try {
            const settingsSends = () =>
                discoverCalls(flow.calls, "DiscoverWorld").filter((c) => payloadOf(c)["type"] === "settings");
            const handshake = handshakeSends(flow.calls)[0] as Call;
            handshake.callback(handshakeAccept("test-adapter", payloadOf(handshake)["req"] as string, GEN));
            const firstSettings = settingsSends()[0] as Call;
            // A newer discovery round starts (wait-lane mismatch) while the
            // original settings flight is still pending; its handshake reply
            // is withheld, so that round is outstanding.
            const wait = discoverCalls(flow.calls, "WaitWorldWake")[0] as Call;
            wait.callback(boundMismatch(GEN));
            assert.equal(handshakeSends(flow.calls).length, 2, "newer handshake outstanding");
            // The surviving same-generation flight's correlated accept lands
            // now. It must not retire the newer round's recovery chain.
            firstSettings.callback(settingsAccept(
                "test-adapter", GEN, payloadOf(firstSettings)["req"] as string, payloadOf(firstSettings)["rev"] as string,
            ));
            assert.equal(discoverCalls(flow.calls, "DescribeWorld").length, 0, "outstanding discovery still gates dispatch");
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            assert.ok(
                flow.logs.includes("omnitiler:world:discover-host-timeout recovery=rediscover"),
                "newer round's chain survives the older settings accept",
            );
            const handshakes = handshakeSends(flow.calls);
            assert.equal(handshakes.length, 3, "host deadline rediscovers the withheld round");
            (handshakes[2] as Call).callback(handshakeAccept("test-adapter", payloadOf(handshakes[2] as Call)["req"] as string, GEN));
            const refresh = settingsSends()[1] as Call;
            assert.ok(refresh !== undefined, "rebind sends a refresh settings flight");
            refresh.callback(settingsAccept(
                "test-adapter", GEN, payloadOf(refresh)["req"] as string, payloadOf(refresh)["rev"] as string,
            ));
            assert.ok(
                discoverCalls(flow.calls, "DescribeWorld").some((c) => payloadOf(c)["gen"] === GEN),
                "report flows after the rebind refresh is accepted",
            );
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            assert.equal(handshakeSends(flow.calls).length, 3, "settled chain stays retired while idle");
        } finally {
            flow.handle.stop();
        }
    });

    it("local settings terminal failure retires the chain but preserves a newer failed round", () => {
        const flow = startFlow({ circularWorkspaceMode: true });
        try {
            const settingsSends = () =>
                discoverCalls(flow.calls, "DiscoverWorld").filter((c) => payloadOf(c)["type"] === "settings");
            const handshake = handshakeSends(flow.calls)[0] as Call;
            handshake.callback(handshakeAccept("test-adapter", payloadOf(handshake)["req"] as string, GEN));
            // The bind's settings snapshot cannot serialize (circular mode
            // value): nothing was sent, so this local terminal failure must
            // retire the discovery chain instead of rediscovering forever.
            assert.equal(settingsSends().length, 0, "nothing sent when the snapshot cannot serialize");
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            assert.equal(handshakeSends(flow.calls).length, 1, "local terminal failure retires the chain");
            // A newer discovery round starts and fails (rejected handshake);
            // its chain is the live recovery owner now. (The deadline firing
            // above settled the first wait and re-armed a fresh one.)
            const waits = discoverCalls(flow.calls, "WaitWorldWake");
            const wait = waits[waits.length - 1] as Call;
            wait.callback(boundMismatch(GEN));
            const failedRound = handshakeSends(flow.calls)[1] as Call;
            assert.ok(failedRound !== undefined, "newer handshake sent");
            failedRound.callback(JSON.stringify({
                v: 4, outcome: "rejected", kind: "malformed", message: "malformed", gen: "",
            }));
            // A config-edge local failure during the failed newer round must
            // not retire that round's chain.
            flow.fireConfigChange();
            assert.equal(settingsSends().length, 0, "still nothing sent");
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            assert.ok(
                flow.logs.includes("omnitiler:world:discover-host-timeout recovery=rediscover"),
                "newer failed round's chain survives the local failure",
            );
            assert.equal(handshakeSends(flow.calls).length, 3, "host deadline rediscovers the failed round");
        } finally {
            flow.handle.stop();
        }
    });

    it("well-formed permanent settings refusal retires the chain; malformed reply keeps it; config change resends", () => {
        const flow = startFlow();
        try {
            const settingsSends = () =>
                discoverCalls(flow.calls, "DiscoverWorld").filter((c) => payloadOf(c)["type"] === "settings");
            const handshake = handshakeSends(flow.calls)[0] as Call;
            handshake.callback(handshakeAccept("test-adapter", payloadOf(handshake)["req"] as string, GEN));
            const firstSettings = settingsSends()[0] as Call;
            // An unparseable reply is a malformed reply, not a broker
            // refusal: the chain stays live and recovers on the deadline.
            firstSettings.callback("this is not json");
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            const handshakes = handshakeSends(flow.calls);
            assert.equal(handshakes.length, 2, "malformed reply keeps the discovery chain");
            (handshakes[1] as Call).callback(handshakeAccept("test-adapter", payloadOf(handshakes[1] as Call)["req"] as string, GEN));
            const secondSettings = settingsSends()[1] as Call;
            const reportsBefore = discoverCalls(flow.calls, "DescribeWorld").length;
            // A well-formed broker setup error with kind malformed, bound to
            // this generation, is a permanent refusal of the identical
            // request: retire the chain instead of looping rediscovery.
            secondSettings.callback(JSON.stringify({
                v: 4, outcome: "rejected", kind: "malformed", message: "malformed", gen: GEN,
            }));
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            assert.equal(handshakeSends(flow.calls).length, 2, "permanent refusal retires the chain");
            // A later config change resends with a bumped revision and
            // acceptance starts tiling.
            flow.fireConfigChange(12);
            const resent = settingsSends()[2] as Call;
            assert.ok(resent !== undefined, "config change resends settings after retirement");
            assert.equal(payloadOf(resent)["rev"], "2", "changed content bumps the revision");
            assert.equal(discoverCalls(flow.calls, "DescribeWorld").length, reportsBefore, "still gated until resend accepted");
            resent.callback(settingsAccept(
                "test-adapter", GEN, payloadOf(resent)["req"] as string, payloadOf(resent)["rev"] as string,
            ));
            assert.equal(
                discoverCalls(flow.calls, "DescribeWorld").length, reportsBefore + 1,
                "accepted resend starts tiling with exactly one report",
            );
        } finally {
            flow.handle.stop();
        }
    });

    it("ready:true handshake never binds (no settings, no report)", () => {
        const flow = startFlow();
        const handshake = discoverCalls(flow.calls, "DiscoverWorld")[0] as Call;
        const req = (JSON.parse(handshake.payload) as Record<string, unknown>)["req"] as string;
        handshake.callback(JSON.stringify({
            type: "handshake-reply", v: 4, adapter: "test-adapter", req, gen: GEN, ready: true, kind: "",
        }));
        assert.equal(
            discoverCalls(flow.calls, "DiscoverWorld").length, 1,
            "ready:true binds nothing and sends no settings",
        );
        assert.equal(
            flow.calls.filter((c) => c.method === "DescribeWorld").length, 0,
            "ready:true sends no report",
        );
        flow.handle.stop();
    });

    it("bound host wait deadline only re-arms the wait (no handshake)", () => {
        const flow = startFlow();
        const handshake = discoverCalls(flow.calls, "DiscoverWorld")[0] as Call;
        handshake.callback(handshakeAccept("test-adapter", (JSON.parse(handshake.payload) as Record<string, unknown>)["req"] as string, GEN));
        const settingsCall = discoverCalls(flow.calls, "DiscoverWorld")[1] as Call;
        (settingsCall as Call).callback(
            settingsAccept("test-adapter", GEN, (JSON.parse(settingsCall.payload) as Record<string, unknown>)["req"] as string, "1"),
        );
        const waits = discoverCalls(flow.calls, "WaitWorldWake");
        assert.ok(waits.length >= 1, "wait armed after discovery");
        const discoverCount = discoverCalls(flow.calls, "DiscoverWorld").length;
        const waitCount = waits.length;
        // Settings acceptance retired the discovery host-deadline chain, so
        // the last 25 s timer is the wait watchdog; firing it re-arms only.
        const watchdogs = flow.timers.filter((t) => t.delay === 25000);
        const watchdog = watchdogs[watchdogs.length - 1];
        assert.ok(watchdog !== undefined, "host-deadline watchdog armed");
        (watchdog as { cb: () => void }).cb();
        assert.equal(
            discoverCalls(flow.calls, "DiscoverWorld").length, discoverCount,
            "bound deadline sends no handshake",
        );
        assert.equal(
            discoverCalls(flow.calls, "WaitWorldWake").length, waitCount + 1,
            "bound deadline re-arms the wait",
        );
        flow.handle.stop();
    });

    it("generation-mismatch on the wait lane reconnects with a fresh handshake", () => {
        const flow = startFlow();
        const handshake = discoverCalls(flow.calls, "DiscoverWorld")[0] as Call;
        handshake.callback(handshakeAccept("test-adapter", (JSON.parse(handshake.payload) as Record<string, unknown>)["req"] as string, GEN));
        const settingsCall = discoverCalls(flow.calls, "DiscoverWorld")[1] as Call;
        (settingsCall as Call).callback(
            settingsAccept("test-adapter", GEN, (JSON.parse(settingsCall.payload) as Record<string, unknown>)["req"] as string, "1"),
        );
        const wait = discoverCalls(flow.calls, "WaitWorldWake")[0] as Call;
        const before = discoverCalls(flow.calls, "DiscoverWorld").length;
        wait.callback(boundMismatch(GEN));
        const after = discoverCalls(flow.calls, "DiscoverWorld");
        assert.equal(after.length, before + 1, "mismatch triggers one fresh handshake");
        const hsBody = JSON.parse((after[after.length - 1] as Call).payload) as Record<string, unknown>;
        assert.equal(hsBody["type"], "handshake");
        assert.equal(hsBody["v"], 4);
        flow.handle.stop();
    });

    it("selector-scope renegotiation rejection recovers on the discovery host deadline", () => {
        const flow = startFlow();
        try {
            const firstHandshake = handshakeSends(flow.calls)[0] as Call;
            assert.equal(
                (payloadOf(firstHandshake)["capabilities"] as Record<string, unknown>)["nativeSelectorScope"],
                "per-output",
            );
            firstHandshake.callback(
                handshakeAccept("test-adapter", payloadOf(firstHandshake)["req"] as string, GEN),
            );
            const firstSettings = discoverCalls(flow.calls, "DiscoverWorld")[1] as Call;
            assert.equal(payloadOf(firstSettings)["type"], "settings");
            firstSettings.callback(
                settingsAccept("test-adapter", GEN, payloadOf(firstSettings)["req"] as string, "1"),
            );
            assert.ok(
                flow.calls.some((call) => call.method === "DescribeWorld" && payloadOf(call)["gen"] === GEN),
                "old generation binds and captures",
            );
            assert.ok(discoverCalls(flow.calls, "WaitWorldWake").length >= 1, "old generation wait armed");

            // The native per-output selector flips off: discovery fences the
            // old contract and renegotiates under the all-outputs scope.
            flow.fireSelectorChange(false);
            const fencedHandshakes = handshakeSends(flow.calls);
            assert.equal(fencedHandshakes.length, 2, "selector change sends one renegotiating handshake");
            const renegotiation = fencedHandshakes[1] as Call;
            assert.equal(
                (payloadOf(renegotiation)["capabilities"] as Record<string, unknown>)["nativeSelectorScope"],
                "all-outputs",
                "renegotiation offers the new selector scope",
            );
            assert.ok(
                flow.logs.includes("omnitiler:world:stale reason=native-selector-changed recovery=rediscover"),
                "old generation fenced on the selector change",
            );
            const waitsAfterFence = discoverCalls(flow.calls, "WaitWorldWake").length;

            // The replacement handshake is refused with the broker's bounded
            // five-key setup error; nothing binds.
            renegotiation.callback(JSON.stringify({
                v: 4, outcome: "rejected", kind: "malformed", message: "malformed", gen: "",
            }));
            assert.ok(
                flow.logs.some((line) => line.startsWith("omnitiler:world:discover-rejected kind=malformed ")),
                "bounded rejection does not bind",
            );
            assert.equal(
                handshakeSends(flow.calls).length, 2,
                "bounded rejection sends no immediate retry",
            );
            assert.equal(
                discoverCalls(flow.calls, "WaitWorldWake").length, waitsAfterFence,
                "held discovery does not arm a wait",
            );

            // The discovery host-deadline chain is the remaining recovery
            // owner: firing live deadlines must emit one fresh handshake.
            const beforeRetry = handshakeSends(flow.calls).length;
            flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
            const retried = handshakeSends(flow.calls);
            assert.equal(
                retried.length, beforeRetry + 1,
                "host-deadline watchdog retries discovery after the bounded rejection",
            );
            assert.ok(
                flow.logs.includes("omnitiler:world:discover-host-timeout recovery=rediscover"),
                "the surviving discovery deadline is the causal retry",
            );
            const retry = retried[retried.length - 1] as Call;
            retry.callback(handshakeAccept("test-adapter", payloadOf(retry)["req"] as string, "gen-2"));
            const afterRetry = discoverCalls(flow.calls, "DiscoverWorld");
            const retrySettings = afterRetry[afterRetry.length - 1] as Call;
            assert.equal(payloadOf(retrySettings)["type"], "settings", "fresh generation gates on fresh settings");
            assert.equal(payloadOf(retrySettings)["gen"], "gen-2");
            retrySettings.callback(settingsAccept(
                "test-adapter", "gen-2",
                payloadOf(retrySettings)["req"] as string,
                payloadOf(retrySettings)["rev"] as string,
            ));
            assert.ok(
                flow.calls.some((call) => call.method === "DescribeWorld" && payloadOf(call)["gen"] === "gen-2"),
                "valid retry binds the replacement generation",
            );
            assert.ok(flow.logs.includes("omnitiler:world:discovered gen=gen-2"));
        } finally {
            flow.handle.stop();
        }
    });

    for (const failure of ["malformed", "generation-mismatch", "transport"] as const) {
        it(`initial discovery recovers on the host deadline after ${failure}`, () => {
            const flow = startFlow({ throwFirstHandshake: failure === "transport" });
            try {
                const [first] = handshakeSends(flow.calls);
                assert.ok(first);
                if (failure !== "transport") {
                    first.callback(JSON.stringify({
                        v: 4, outcome: "rejected", kind: failure, message: failure,
                        gen: failure === "generation-mismatch" ? GEN : "",
                    }));
                }
                const diagnostic = failure === "transport"
                    ? "discover-transport"
                    : `discover-rejected kind=${failure}`;
                assert.ok(flow.logs.includes(`omnitiler:world:${diagnostic} recovery=host-deadline`));
                assert.equal(discoverCalls(flow.calls, "DiscoverWorld").length, 1);
                assert.equal(discoverCalls(flow.calls, "WaitWorldWake").length, 0);
                assert.equal(discoverCalls(flow.calls, "DescribeWorld").length, 0);

                flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
                assert.ok(flow.logs.includes("omnitiler:world:discover-host-timeout recovery=rediscover"));
                const handshakes = handshakeSends(flow.calls);
                assert.equal(handshakes.length, 2);
                const retry = handshakes[1] as Call;
                retry.callback(handshakeAccept("test-adapter", payloadOf(retry)["req"] as string, GEN));
                const settings = discoverCalls(flow.calls, "DiscoverWorld")[2] as Call;
                assert.equal(payloadOf(settings)["type"], "settings");
                settings.callback(settingsAccept(
                    "test-adapter", GEN, payloadOf(settings)["req"] as string, payloadOf(settings)["rev"] as string,
                ));
                assert.ok(discoverCalls(flow.calls, "DescribeWorld").some((call) => payloadOf(call)["gen"] === GEN));
                assert.ok(discoverCalls(flow.calls, "WaitWorldWake").some((call) => payloadOf(call)["gen"] === GEN));

                flow.fireActiveDeadlines(WAIT_HOST_DEADLINE_MS);
                assert.equal(handshakeSends(flow.calls).length, 2, "settings acceptance retires the discovery deadline");
            } finally {
                flow.handle.stop();
            }
        });
    }
});

describe("PW-IN-01: unbound setup rejections and KDE rediscovery", () => {
    it("broker DiscoverWorld emits strict five-key errors for stale settings and codec rejection while DescribeWorld stays bound", async () => {
        const bridge = WorldBridge.start();
        try {
            const hs1 = buildHandshakeRequest("adapter-a", "hs-1", ownApplicationIdentity(), defaultKwinCapabilities());
            assert.ok(hs1 !== null);
            const r1 = parseHandshakeReply(await bridge.send("DiscoverWorld", hs1));
            assert.ok(r1 !== null && r1.gen !== null && r1.kind === "");
            const gen1 = r1.gen;

            const hs2 = buildHandshakeRequest("adapter-b", "hs-2", ownApplicationIdentity(), defaultKwinCapabilities());
            assert.ok(hs2 !== null);
            const r2 = parseHandshakeReply(await bridge.send("DiscoverWorld", hs2));
            assert.ok(r2 !== null && r2.gen !== null && r2.kind === "");
            const gen2 = r2.gen;
            assert.notEqual(gen1, gen2);

            const staleSettings = buildSettingsRequest("adapter-a", gen1, "set-stale", "1", [["gap", 8]]);
            assert.ok(staleSettings !== null);
            const mismatchReply = await bridge.send("DiscoverWorld", staleSettings);
            const mismatchObj = JSON.parse(mismatchReply) as Record<string, unknown>;
            assert.deepEqual(
                Object.keys(mismatchObj).sort(),
                ["gen", "kind", "message", "outcome", "v"],
                "stale settings rejection must use exact five-key unbound shape",
            );
            assert.equal(mismatchObj["v"], 4);
            assert.equal(mismatchObj["outcome"], "rejected");
            assert.equal(mismatchObj["kind"], "generation-mismatch");
            assert.equal(mismatchObj["gen"], gen2);

            const codecReply = await bridge.send("DiscoverWorld", "{not-json");
            const codecObj = JSON.parse(codecReply) as Record<string, unknown>;
            assert.deepEqual(
                Object.keys(codecObj).sort(),
                ["gen", "kind", "message", "outcome", "v"],
                "DiscoverWorld codec rejection must use exact five-key unbound shape",
            );
            assert.equal(codecObj["v"], 4);
            assert.equal(codecObj["outcome"], "rejected");
            assert.equal(codecObj["kind"], "malformed");
            assert.equal(codecObj["gen"], gen2);

            const captureCodecReply = await bridge.send("DescribeWorld", "{not-json");
            const captureErr = parseConnectionError(captureCodecReply);
            assert.ok(captureErr !== null, "DescribeWorld codec rejection keeps bound ten-key shape");
            assert.equal(captureErr.kind, "malformed");
        } finally {
            await bridge.close();
        }
    });

    it("production KDE entry rediscovers with fresh handshake and settings on real broker settings mismatch", async () => {
        const bridge = WorldBridge.start();
        const flow = startFlow();
        try {
            const firstHs = discoverCalls(flow.calls, "DiscoverWorld")[0] as Call;
            const firstHsReply = await bridge.send("DiscoverWorld", firstHs.payload);
            firstHs.callback(firstHsReply);

            const afterHs = discoverCalls(flow.calls, "DiscoverWorld");
            assert.equal(afterHs.length, 2, "initial handshake triggers settings send");
            const firstSettings = afterHs[1] as Call;
            assert.equal((JSON.parse(firstSettings.payload) as Record<string, unknown>)["type"], "settings");

            // Advance broker generation out-of-band so the in-flight settings request is stale.
            const displaceHs = buildHandshakeRequest("other-adapter", "displace-1", ownApplicationIdentity(), defaultKwinCapabilities());
            assert.ok(displaceHs !== null);
            const displaceReply = parseHandshakeReply(await bridge.send("DiscoverWorld", displaceHs));
            assert.ok(displaceReply !== null && displaceReply.gen !== null && displaceReply.kind === "");

            const realMismatchReply = await bridge.send("DiscoverWorld", firstSettings.payload);
            firstSettings.callback(realMismatchReply);

            // Discriminate immediate rediscovery from dirty retry:
            // rediscovery immediately sends a fresh handshake on DiscoverWorld and logs recovery=rediscover;
            // dirty retry would not send a handshake and would log settings-malformed.
            const afterMismatch = discoverCalls(flow.calls, "DiscoverWorld");
            assert.equal(afterMismatch.length, 3, "settings mismatch must immediately issue a fresh handshake");
            const secondHs = afterMismatch[2] as Call;
            const secondHsBody = JSON.parse(secondHs.payload) as Record<string, unknown>;
            assert.equal(secondHsBody["type"], "handshake", "rediscovery must send handshake, not retry settings");
            assert.ok(
                flow.logs.some((l) => l.includes("generation-mismatch recovery=rediscover")),
                "expected generation-mismatch recovery=rediscover log",
            );
            assert.ok(
                !flow.logs.some((l) => l.includes("settings-malformed")),
                "must not fall through to settings-malformed dirty retry",
            );

            // Complete the fresh handshake and settings through the real broker.
            const secondHsReply = await bridge.send("DiscoverWorld", secondHs.payload);
            secondHs.callback(secondHsReply);
            const afterSecondHs = discoverCalls(flow.calls, "DiscoverWorld");
            assert.equal(afterSecondHs.length, 4, "fresh handshake triggers fresh settings");
            const secondSettings = afterSecondHs[3] as Call;
            const secondSettingsBody = JSON.parse(secondSettings.payload) as Record<string, unknown>;
            assert.equal(secondSettingsBody["type"], "settings");
            const secondSettingsReply = await bridge.send("DiscoverWorld", secondSettings.payload);
            secondSettings.callback(secondSettingsReply);
            assert.ok(
                flow.logs.some((l) => l.includes("omnitiler:world:settings status=accepted")),
                "fresh settings after rediscovery must be accepted",
            );
        } finally {
            flow.handle.stop();
            await bridge.close();
        }
    });
});
