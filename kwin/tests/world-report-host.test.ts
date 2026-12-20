// Host-distinction coverage for the shared World v4 report producer:
// the GNOME-style neutral input rides explicit real scale, connector,
// primary, gestureIngress, pointerActivity, and warpSpent while never
// emitting the KWin broker raw lanes; the KWin assembly keeps emitting
// those raw lanes with scale 1 / connector null and no primary or
// gestureIngress keys, byte shape unchanged.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import { captureWorldObservation } from "../src/world-observe";
import { buildWorldReportV4InnerJson } from "../src/world-report";
import { buildWorldReportV4InnerJson as buildSharedReport, type WorldReportV4BaseInput, type WorldReportV4Input } from "../../ts/world-client/src/index";

function gnomeInput(over: Partial<WorldReportV4BaseInput> & { readonly cursorHit?: string | null } = {}): WorldReportV4Input {
    return {
        screens: [{
            out: "out-a",
            full: { x: 0, y: 0, w: 1920, h: 1080 },
            work: { x: 0, y: 32, w: 1920, h: 1048 },
            complete: true,
            scale: 1.5,
            manufacturer: "ACME",
            model: "Panel",
            serial: "SN-1",
            connector: "DP-1",
        }],
        windows: [{
            win: "win-a", out: "out-a",
            rectV4: { x: 10, y: 40, w: 800, h: 600 },
            hintsV4: { minW: 100, minH: 50, maxW: null, maxH: null },
            nativeWsV4: "ws-1",
            resizable: true, above: false, below: false, fullScreenable: true,
            minimized: false, hidden: false, fullScreen: false, maximizeMode: 0,
            onAllDesktops: false, managed: true, wantsInput: true,
            transient: false, modal: false, transientFor: null,
            role: "normal", appId: "org.example", processId: null, class: null,
            title: "Win", windowType: "normal",
        }],
        closed: [],
        native: [{ out: "out-a", order: ["ws-1"], current: "ws-1", occupancy: [{ native: "ws-1", count: 1 }] }],
        hostOwned: true,
        focusedGlobal: "win-a",
        foregroundKnown: true,
        focusChanges: null,
        complete: true,
        gesture: false,
        cursor: { x: 20, y: 40 },
        pointerActivity: "42",
        warpSpent: "warp-1",
        gestureIngress: {
            win: "win-a", kind: "move", phase: "released", id: "7",
            cursor: [30, 50], startCursor: [20, 40], esc: false, modal: false,
            start: [10, 40, 800, 600],
        },
        primary: "out-a",
        cursorHit: "win-a",
        actionForeground: "out-a",
        actionCached: null,
        actionOutputs: ["out-a"],
        presentation: {
            foreground: "win-a", moveWindow: "", hiddenWorkspace: false, chordHeld: false,
            pagerOrder: ["win-a"],
            pagerFrames: [{ win: "win-a", live: { x: 10, y: 40, w: 800, h: 600 } }],
        },
        witness: null,
        creationAttempts: [],
        frameAttempts: [],
        memberAttempts: [],
        viewAttempts: [],
        stateAttempts: [],
        intentRecords: [],
        ...over,
    };
}

describe("shared producer GNOME-style host distinction", () => {
    it("rides explicit scale/connector/primary/gestureIngress/pointerActivity/warpSpent and omits KWin raw lanes", () => {
        const json = buildSharedReport(gnomeInput());
        assert.ok(json !== null, "GNOME-style report builds");
        const value = JSON.parse(json) as Record<string, unknown>;
        const screens = value["screens"] as Array<Record<string, unknown>>;
        assert.equal(screens[0]?.["scale"], 1.5);
        assert.deepEqual(screens[0]?.["identity"], {
            manufacturer: "ACME", model: "Panel", serial: "SN-1", connector: "DP-1",
        });
        assert.equal(value["primary"], "out-a");
        assert.deepEqual(value["gestureIngress"], {
            win: "win-a", kind: "move", phase: "released", id: "7",
            cursor: [30, 50], startCursor: [20, 40], esc: false, modal: false,
            start: [10, 40, 800, 600],
        });
        assert.equal(value["pointerActivity"], "42");
        assert.equal(value["warpSpent"], "warp-1");
        assert.equal(value["cursorHit"], "win-a");
        for (const raw of ["nativeGesture", "cursorWindow", "nativeInvalidWitness"]) {
            assert.ok(!(raw in value), `${raw} must be absent for a host without the KWin broker raw lane`);
        }
        const keys = Object.keys(value);
        assert.ok(keys.indexOf("gestureIngress") > keys.indexOf("presentation"), "gestureIngress rides after presentation");
        assert.ok(keys.indexOf("primary") === keys.indexOf("gestureIngress") + 1, "primary rides right after gestureIngress");
        assert.ok(keys.indexOf("intentRecords") === keys.indexOf("primary") + 1, "intentRecords rides right after primary");
    });

    it("expands exponent scale spellings to plain decimal exact bytes", () => {
        const small = gnomeInput();
        (small.screens[0] as { scale: number }).scale = 1.5e-7;
        const smallJson = buildSharedReport(small);
        assert.ok(smallJson !== null);
        assert.ok(smallJson.includes(`"scale":0.00000015`), `small exponent expands plainly: ${smallJson}`);
        const large = gnomeInput();
        (large.screens[0] as { scale: number }).scale = 1e21;
        const largeJson = buildSharedReport(large);
        assert.ok(largeJson !== null);
        assert.ok(largeJson.includes(`"scale":1000000000000000000000`), `large exponent expands plainly: ${largeJson}`);
    });

    it("fails closed on unreal scale, bad counters, bad ingress, and bad primary", () => {
        const badScale = gnomeInput();
        (badScale.screens[0] as { scale: number }).scale = 0;
        assert.equal(buildSharedReport(badScale), null, "zero scale fails closed");
        const nanScale = gnomeInput();
        (nanScale.screens[0] as { scale: number }).scale = Number.NaN;
        assert.equal(buildSharedReport(nanScale), null, "NaN scale fails closed");
        assert.equal(buildSharedReport(gnomeInput({ pointerActivity: "007" })), null, "non-canonical pointerActivity fails closed");
        assert.equal(buildSharedReport(gnomeInput({ warpSpent: "not opaque!" })), null, "bad warpSpent fails closed");
        assert.equal(buildSharedReport(gnomeInput({ primary: "not opaque!" })), null, "bad primary fails closed");
        const badIngress = gnomeInput();
        (badIngress.gestureIngress as { id: string }).id = "0";
        assert.equal(buildSharedReport(badIngress), null, "zero gesture id fails closed");
        assert.equal(buildSharedReport(gnomeInput({ cursorHit: "win-unknown" })), null, "unresolved cursorHit fails closed");
    });

    it("rides a valid frame witness verbatim and fails closed on a malformed witness", () => {
        const valid = {
            win: "win-a", obs: "42", frame: [10, 40, 800, 600] as [number, number, number, number],
            foreground: "win-a",
        };
        const json = buildSharedReport(gnomeInput({ witness: valid }));
        assert.ok(json !== null, "valid witness report builds");
        const presentation = (JSON.parse(json) as Record<string, unknown>)["presentation"] as Record<string, unknown>;
        assert.deepEqual(presentation["witness"], valid, "valid witness rides verbatim");
        assert.ok(buildSharedReport(gnomeInput({ witness: { ...valid, obs: "0" } })) !== null, "zero obs is canonical");
        const malformed: Array<Record<string, unknown>> = [
            { ...valid, obs: "007" },
            { ...valid, obs: "18446744073709551616" },
            { ...valid, obs: `42","foreground":"win-b` },
            { ...valid, obs: 42 },
            { ...valid, win: "" },
            { ...valid, win: "not opaque!" },
            { ...valid, foreground: "" },
            { ...valid, foreground: "bad id" },
            { ...valid, frame: [10, 40, 800] },
            { ...valid, frame: [10, 40, 800, 600, 1] },
            { ...valid, frame: [10.5, 40, 800, 600] },
            { ...valid, frame: [10, 40, Number.NaN, 600] },
            { ...valid, frame: null },
            { ...valid, frame: "10,40,800,600" },
        ];
        for (const witness of malformed) {
            assert.equal(
                buildSharedReport(gnomeInput({ witness: witness as never })),
                null,
                `malformed witness fails closed: ${JSON.stringify(witness)}`,
            );
        }
    });

    it("omits gestureIngress/primary when absent and rides explicit null ingress when supplied null", () => {
        const { gestureIngress: _ingress, primary: _primary, ...absent } = gnomeInput({ pointerActivity: null, warpSpent: null });
        const absentJson = buildSharedReport(absent);
        assert.ok(absentJson !== null);
        const absentValue = JSON.parse(absentJson) as Record<string, unknown>;
        assert.ok(!("gestureIngress" in absentValue) && !("primary" in absentValue), "absent lanes stay absent");
        assert.equal(absentValue["pointerActivity"], null);
        assert.equal(absentValue["warpSpent"], null);
        const explicitNull = buildSharedReport(gnomeInput({ gestureIngress: null }));
        assert.ok(explicitNull !== null);
        assert.equal((JSON.parse(explicitNull) as Record<string, unknown>)["gestureIngress"], null, "explicit null ingress rides null");
    });
});

// Minimal KWin fake surface (mirrors world-report-v4.test.ts harness).
function makeDesk(id: string) {
    return { id };
}

function makeWin(over: Record<string, unknown>) {
    return {
        internalId: "win-a",
        normalWindow: true,
        dialog: false,
        managed: true,
        deleted: false,
        transient: false,
        transientFor: null,
        modal: false,
        wantsInput: true,
        fullScreen: false,
        maximizeMode: 0,
        onAllDesktops: false,
        minimized: false,
        hidden: false,
        frameGeometry: { x: 8.4, y: 8.6, width: 800, height: 600 },
        clientGeometry: { x: 10, y: 30, width: 796, height: 578 },
        minSize: { width: 100, height: 100 },
        maxSize: { width: 2147483647, height: 2147483647 },
        output: { name: "out-a" },
        desktops: [makeDesk("native-a")],
        pid: 1234,
        resourceClass: "Example",
        caption: "Window",
        windowRole: "normal",
        desktopFileName: "example.app",
        resizeable: true,
        keepAbove: false,
        keepBelow: false,
        ...over,
    };
}

function makeSurface(wins: Array<Record<string, unknown>>) {
    const desktops = [makeDesk("native-a")];
    const screens = [{ name: "out-a", geometry: { x: 0, y: 0, width: 1920, height: 1080 } }];
    return {
        windowList: () => wins,
        screens,
        desktops,
        activeScreen: { name: "out-a" },
        activeWindow: wins[0] ?? null,
        cursorPos: { x: 20, y: 30 },
        windowAt: () => (wins.length > 0 ? [wins[0]] : []),
        stackingOrder: [...wins].reverse(),
        clientArea: () => ({ x: 0, y: 0, width: 1920, height: 1040 }),
        currentDesktopForScreen: () => desktops[0],
    };
}

describe("KWin assembly keeps its raw-lane shape", () => {
    it("emits nativeGesture/cursorWindow/cursorHit with scale 1, null connector, and no primary/gestureIngress", () => {
        const surface = makeSurface([makeWin({})]);
        const obs = captureWorldObservation({
            nativePerOutput: true,
            workspace: surface,
            readMode: () => "per-output-local",
            readGap: () => 8,
            readOuterGap: () => 8,
            gestureActive: () => false,
            knownClosed: () => [],
            logicalBindingOf: (nativeId) => ({ logical: `desk-${nativeId}`, out: "out-a", pin: false, disp: false, managed: true }),
            isFloating: () => false,
        });
        assert.ok(obs !== null);
        const json = buildWorldReportV4InnerJson({
            focusChanges: null,
            observation: obs,
            creationAttempts: [],
            frameAttempts: [],
            memberAttempts: [],
            viewAttempts: [],
            stateAttempts: [],
            intentRecords: [],
        });
        assert.ok(json !== null);
        const value = JSON.parse(json) as Record<string, unknown>;
        assert.deepEqual(Object.keys(value), [
            "screens", "windows", "closed", "native", "focused",
            "foregroundKnown",
            "focusChanges",
            "complete", "gesture", "cursor", "pointerActivity", "warpSpent", "actionForeground",
            "actionCached", "actionOutputs", "presentation",
            "intentRecords", "propertyAttempts", "focusFeedback",
            "rendererInput", "nativeGesture", "cursorWindow", "cursorHit",
            "nativeInvalidWitness",
        ]);
        const screens = value["screens"] as Array<Record<string, unknown>>;
        assert.equal(screens[0]?.["scale"], 1, "KWin logical-pixel scale stays exactly 1");
        assert.equal((screens[0]?.["identity"] as Record<string, unknown>)["connector"], null);
        assert.equal(value["pointerActivity"], null);
        assert.equal(value["warpSpent"], null);
        assert.ok(!("primary" in value), "KWin never emits primary (active screen is not proof)");
        assert.ok(!("gestureIngress" in value), "KWin never mints normalized gesture ingress");
        assert.equal(value["nativeGesture"], null);
        assert.equal(value["cursorWindow"], "win-a");
        assert.equal(value["cursorHit"], "win-a");
        assert.ok("nativeInvalidWitness" in value);
    });
});
