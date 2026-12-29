// Regression pin: `actionForeground` is an OutputId (world contract),
// never the focused window id. Core filters the foreground leg to the
// action-output registry, so a window id silently falls through to
// registry-first and direction-only migration leaves from the wrong
// output (limits fixture: migrate-left refused while focus sat on
// o-Meta-1). The producer must ride the focused window's observed
// output, and no foreground at all when focus is empty, unknown, or
// names a window outside this capture.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import type { ObserveSnapshot, ObservedWindowFact } from "../src/observe";
import { buildReport } from "../src/report";

const EMPTY_RETAINED = { frames: [], members: [], views: [], states: [], creations: [], focus: [] };

function outputRow(out: string, x: number, monitorIndex: number) {
    return {
        out,
        connector: out,
        manufacturer: null,
        model: null,
        serial: null,
        full: { x, y: 0, w: 800, h: 600 },
        work: { x, y: 0, w: 800, h: 600 },
        scale: 1,
        monitorIndex,
    };
}

function windowRow(win: string, out: string): ObservedWindowFact {
    return {
        win,
        out,
        rect: { x: 0, y: 0, w: 800, h: 600 },
        nativeWs: null,
        minimized: false,
        hidden: false,
        fullScreen: false,
        fullScreenable: null,
        maximized: false,
        maximizeFlags: 0,
        alwaysOnAllWorkspaces: false,
        above: false,
        below: null,
        modal: false,
        transient: false,
        transientFor: null,
        resizable: true,
        hints: { minW: null, minH: null, maxW: null, maxH: null },
        title: "Window",
        appId: "org.example.App",
        windowType: "normal",
        wantsInput: true,
    };
}

function snapshot(focusedGlobal: string, foregroundKnown: boolean): ObserveSnapshot {
    const outputs = [outputRow("o-Meta-0", 0, 0), outputRow("o-Meta-1", 800, 1)];
    return {
        windows: [windowRow("1", "o-Meta-0"), windowRow("3", "o-Meta-1")],
        native: [],
        focusedGlobal,
        foregroundKnown,
        complete: true,
        workspaceCount: 1,
        primaryOnly: false,
        displayConfig: { kind: "ready", rows: outputs },
        outputs,
    };
}

function actionForegroundOf(snap: ObserveSnapshot): unknown {
    const json = buildReport(snap, [], { ...EMPTY_RETAINED }, 0);
    assert.notEqual(json, null, "producer must not refuse the whole report");
    return (JSON.parse(json as string) as Record<string, unknown>).actionForeground;
}

describe("report actionForeground", () => {
    it("rides the focused window's output id, not its window id", () => {
        assert.equal(actionForegroundOf(snapshot("3", true)), "o-Meta-1");
        assert.equal(actionForegroundOf(snapshot("1", true)), "o-Meta-0");
    });

    it("rides null when no window is focused", () => {
        assert.equal(actionForegroundOf(snapshot("", true)), null);
    });

    it("rides null when the focused window is outside this capture", () => {
        assert.equal(actionForegroundOf(snapshot("99", true)), null);
    });

    it("rides null when foreground is unknown", () => {
        assert.equal(actionForegroundOf(snapshot("", false)), null);
    });
});
