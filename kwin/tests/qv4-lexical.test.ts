import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, it } from "node:test";

// Stdout is one diagnostic per line, empty when the bundle is clean.
function check(file: string): string {
    return execFileSync(process.execPath, ["tests/qv4-lexical-check.mjs", file], { encoding: "utf8" });
}

const FORWARD = `(() => {
  var sink = 0;
  function readLater() { return later.value; }
  var later = { value: 42 };
  sink = readLater();
})();
`;
const ORDERED = `(() => {
  var sink = 0;
  var later = { value: 42 };
  function readLater() { return later.value; }
  sink = readLater();
  return { workspace };
})();
`;

describe("QV4 used-before-declaration", () => {
    it("flags the forward control and passes the ordered control", () => {
        const dir = mkdtempSync(join(tmpdir(), "qv4-lexical-"));
        try {
            const forward = join(dir, "forward.js");
            const ordered = join(dir, "ordered.js");
            writeFileSync(forward, FORWARD);
            writeFileSync(ordered, ORDERED);
            assert.match(check(forward), /Variable "later" is used before its declaration/);
            assert.equal(check(ordered), "");
        } finally {
            rmSync(dir, { recursive: true, force: true });
        }
    });

    it("keeps the shipped bundle free of QV4 used-before-declaration references", () => {
        assert.equal(check("contents/code/main.js"), "");
    });
});
