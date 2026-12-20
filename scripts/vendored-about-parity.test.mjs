import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const helper = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "vendored-about-parity.mjs",
);
const PLACEHOLDER = "__OMNITILER_THIRD_PARTY_LICENSES__";

function section(crate, file = "iced-LICENSE") {
  return [
    `[${crate}.clarify]`,
    `license = "MIT"`,
    "",
    `[[${crate}.clarify.files]]`,
    `path = "${PLACEHOLDER}/${file}"`,
    `license = "MIT"`,
    `checksum = "0000"`,
    "",
  ].join("\n");
}

// A non-vendored clarify section (packaged upstream file, no placeholder)
// must never count toward parity.
const packagedSection = [
  "[ryu.clarify]",
  `license = "Apache-2.0"`,
  "",
  "[[ryu.clarify.files]]",
  `path = "LICENSE-APACHE"`,
  `license = "Apache-2.0"`,
  `checksum = "1111"`,
  "",
].join("\n");

function fixture(t, about, expected) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "vendored-about-parity-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const aboutPath = path.join(dir, "about.toml");
  const expectedPath = path.join(dir, "vendored-crates.txt");
  fs.writeFileSync(aboutPath, about);
  fs.writeFileSync(expectedPath, expected);
  return { aboutPath, expectedPath };
}

function run(fx) {
  return spawnSync("node", [helper, fx.aboutPath, fx.expectedPath, PLACEHOLDER], {
    encoding: "utf8",
  });
}

const APPROVED = "clipboard-win 5.5.0\niced_core 0.14.0\n";
const MATCHING_ABOUT = [
  section("clipboard-win", "clipboard-win-LICENSE"),
  section("iced_core"),
  packagedSection,
].join("\n");

test("matching vendored sections pass parity", (t) => {
  const result = run(fixture(t, MATCHING_ABOUT, APPROVED));
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /2 crate section\(s\)/);
});

test("an approved crate without a placeholder section fails parity", (t) => {
  const about = [
    section("clipboard-win", "clipboard-win-LICENSE"),
    packagedSection,
  ].join("\n");
  const result = run(fixture(t, about, APPROVED));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /missing clarify section.*'iced_core'/);
});

test("a placeholder section without approval fails parity", (t) => {
  const about = MATCHING_ABOUT + section("iced_widget");
  const result = run(fixture(t, about, APPROVED));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /extra clarify section.*'iced_widget'/);
});

test("a duplicate placeholder section fails parity", (t) => {
  const about = [
    section("clipboard-win", "clipboard-win-LICENSE"),
    section("iced_core"),
    section("iced_core"),
  ].join("\n");
  const result = run(fixture(t, about, APPROVED));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /duplicate clarify section.*'iced_core'.*found 2/);
});

test("a literal-string placeholder path fails parity closed", (t) => {
  const literalSection = [
    "[iced_widget.clarify]",
    `license = "MIT"`,
    "",
    "[[iced_widget.clarify.files]]",
    `path = '${PLACEHOLDER}/iced-LICENSE'`,
    `license = "MIT"`,
    `checksum = "2222"`,
    "",
  ].join("\n");
  const result = run(fixture(t, MATCHING_ABOUT + literalSection, APPROVED));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /placeholder/);
  assert.match(result.stderr, /iced_widget|unsupported/);
});

test("a placeholder token in a non-path key fails parity closed", (t) => {
  const noted = section("iced_core").replace(
    `license = "MIT"`,
    `license = "MIT"\nnote = "${PLACEHOLDER}/extra"`,
  );
  const about = [
    section("clipboard-win", "clipboard-win-LICENSE"),
    noted,
    packagedSection,
  ].join("\n");
  const result = run(fixture(t, about, APPROVED));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /placeholder/);
});

test("placeholder tokens in comments do not count", (t) => {
  const about =
    `# vendored texts are referenced via ${PLACEHOLDER} below\n` +
    MATCHING_ABOUT.replace(
      `path = "${PLACEHOLDER}/clipboard-win-LICENSE"`,
      `path = "${PLACEHOLDER}/clipboard-win-LICENSE" # ${PLACEHOLDER} is expanded by the notices script`,
    );
  const result = run(fixture(t, about, APPROVED));
  assert.equal(result.status, 0, result.stderr);
});

test("a placeholder path outside a clarify files section fails parity", (t) => {
  const about = [
    section("clipboard-win", "clipboard-win-LICENSE"),
    section("iced_core"),
    "[unrelated]",
    `path = "${PLACEHOLDER}/iced-LICENSE"`,
    "",
  ].join("\n");
  const result = run(fixture(t, about, APPROVED));
  assert.equal(result.status, 1);
  assert.match(result.stderr, /outside a \[\[crate\.clarify\.files\]\] section/);
});
