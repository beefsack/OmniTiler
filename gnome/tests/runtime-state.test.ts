// GNOME settings snapshot border group: a readable radius
// (saved or schema) always rides verbatim; an unreadable radius
// falls back to the GNOME schema default (10) so the group still
// rides complete; any other unreadable group member still omits
// the whole group.
import { describe, it } from "node:test";
import assert from "node:assert/strict";

import { readGnomeSettingsSnapshot, type RuntimeState } from "../src/runtime-state";

function fakeState(doubleThrows: ReadonlySet<string>, radius = 4): RuntimeState {
    const bools: Record<string, boolean> = {
        "border-enabled": true,
        "underlay-enabled": true,
        "focus-follows-cursor": false,
        "workspace-default-tiled": true,
    };
    const doubles: Record<string, number> = {
        "border-width": 3,
        "border-gap": 0,
        "border-radius": radius,
        "underlay-extension": -1,
    };
    const settings = {
        get_boolean: (key: string): boolean => bools[key] ?? false,
        get_int: (_key: string): number => 8,
        get_double: (key: string): number => {
            if (doubleThrows.has(key)) {
                throw new Error(`unreadable ${key}`);
            }
            return doubles[key] ?? 0;
        },
        get_string: (_key: string): string => "value",
    };
    // Only the two settings fields the snapshot reads are real;
    // the rest of RuntimeState is untouched by this lane.
    const state: RuntimeState = {
        extensionSettings: settings,
        mutterSettings: null,
    } as unknown as RuntimeState;
    return state;
}

function borderPairs(state: RuntimeState): Array<readonly [string, unknown]> {
    return readGnomeSettingsSnapshot(state).values.filter(([key]) =>
        key.startsWith("border") || key === "underlayEnabled" || key === "underlayExtension"
    );
}

describe("readGnomeSettingsSnapshot border group", () => {
    it("rides a readable saved radius verbatim", () => {
        const pairs = borderPairs(fakeState(new Set(), 4));
        assert.deepEqual(pairs.find(([key]) => key === "borderRadius"), ["borderRadius", 4]);
    });

    it("falls back to the GNOME schema default 10 when the radius read is unreadable", () => {
        const pairs = borderPairs(fakeState(new Set(["border-radius"])));
        assert.deepEqual(pairs.find(([key]) => key === "borderRadius"), ["borderRadius", 10]);
        assert.deepEqual(pairs.find(([key]) => key === "borderWidth"), ["borderWidth", 3]);
        assert.equal(pairs.length, 6, "whole border group still rides");
    });

    it("still omits the whole group when another member is unreadable", () => {
        const pairs = borderPairs(fakeState(new Set(["border-width"]), 4));
        assert.deepEqual(pairs, []);
    });
});
