// TS parity for the shared app menu: the production pure
// definition (src/app-menu.ts, the same function the pager
// renderer consumes) must reproduce every case in
// test-fixtures/app-menu.json exactly, so GNOME cannot drift
// from the core definition the other hosts share.
import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

import { appMenuRows, type AppMenuInput } from "../src/app-menu";

function repoRoot(): string {
    let dir = resolve(process.cwd());
    for (let depth = 0; depth < 5; depth += 1) {
        if (existsSync(join(dir, "Cargo.toml"))) {
            return dir;
        }
        dir = dirname(dir);
    }
    throw new Error("repo root not found");
}

interface FixtureCase {
    readonly name: string;
    readonly input: AppMenuInput;
    readonly expected: Array<{
        readonly kind: string;
        readonly label: string;
        readonly enabled: boolean;
        readonly checked: boolean;
        readonly separatorBefore: boolean;
        readonly workspaceIndex: readonly [number, number] | null;
    }>;
}

const fixture = JSON.parse(
    readFileSync(join(repoRoot(), "test-fixtures", "app-menu.json"), "utf8"),
) as { readonly cases: FixtureCase[] };

describe("shared app menu fixture parity", () => {
    it("carries a non-empty case table with unique names", () => {
        assert.ok(fixture.cases.length > 0);
        const names = fixture.cases.map((testCase) => testCase.name);
        assert.equal(new Set(names).size, names.length);
    });

    for (const testCase of fixture.cases) {
        it(`renders ${testCase.name}`, () => {
            assert.deepEqual(appMenuRows(testCase.input), testCase.expected);
        });
    }
});
