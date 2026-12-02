// KDE live Appearance identity: the six native effect appearance values
// (border enable/width/gap/radius, underlay enable/extension) ride the
// existing v4 settings snapshot, re-resolved live, and are omitted as a
// whole while the effect facts are unknown. No second settings channel.

import { describe, it } from "node:test";
import assert from "node:assert/strict";

import { createWorldSettingsLive } from "../src/world-settings-live";

const APPEARANCE_KEYS = [
    "borderEnabled",
    "underlayEnabled",
    "borderWidth",
    "borderGap",
    "borderRadius",
    "underlayExtension",
];

describe("live native appearance settings", () => {
    it("carries all six native effect appearance values in canonical order", () => {
        const live = createWorldSettingsLive({
            readAppearanceFn: () => ({
                borderEnabled: false,
                underlayEnabled: true,
                borderWidth: 7.5,
                borderGap: 2.5,
                borderRadius: 11.25,
                underlayExtension: -1,
            }),
        });
        const entries = live.snapshotConnectionValues();
        const keys = entries.map(([key]) => key);
        assert.deepEqual(keys.slice(-6), APPEARANCE_KEYS);
        const byKey = new Map(entries);
        assert.equal(byKey.get("borderEnabled"), false);
        assert.equal(byKey.get("underlayEnabled"), true);
        assert.equal(byKey.get("borderWidth"), 7.5);
        assert.equal(byKey.get("borderGap"), 2.5);
        assert.equal(byKey.get("borderRadius"), 11.25);
        assert.equal(byKey.get("underlayExtension"), -1, "sentinel rides raw; the core resolves it");
    });

    it("re-resolves the appearance per snapshot so a native reload applies live", () => {
        let width = 3;
        let enabled = true;
        const live = createWorldSettingsLive({
            readAppearanceFn: () => ({
                borderEnabled: enabled,
                underlayEnabled: enabled,
                borderWidth: width,
                borderGap: 0,
                borderRadius: 6,
                underlayExtension: -1,
            }),
        });
        assert.equal(new Map(live.snapshotConnectionValues()).get("borderWidth"), 3);
        width = 9;
        enabled = false;
        const changed = new Map(live.snapshotConnectionValues());
        assert.equal(changed.get("borderWidth"), 9);
        assert.equal(changed.get("borderEnabled"), false);
        assert.equal(changed.get("underlayEnabled"), false);
    });

    it("omits the whole appearance while the native facts are unknown", () => {
        for (const reader of [
            () => null,
            () => {
                throw new Error("effect-facts-unknown");
            },
        ]) {
            const live = createWorldSettingsLive({ readAppearanceFn: reader });
            const keys = live.snapshotConnectionValues().map(([key]) => key);
            for (const key of APPEARANCE_KEYS) {
                assert.equal(keys.includes(key), false, `${key} must stay omitted`);
            }
        }
        const noReader = createWorldSettingsLive();
        const keys = noReader.snapshotConnectionValues().map(([key]) => key);
        for (const key of APPEARANCE_KEYS) {
            assert.equal(keys.includes(key), false, `${key} must stay omitted`);
        }
    });
});
