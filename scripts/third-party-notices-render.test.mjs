import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const renderer = path.join(path.dirname(fileURLToPath(import.meta.url)), "third-party-notices-render.mjs");

function crate(name, version) {
  return {
    id: `registry+https://example.invalid#${name}@${version}`,
    name,
    version,
    license: "MIT",
    authors: ["Fixture Author"],
    repository: "https://example.invalid/repo",
  };
}

function license(id, name, text, sourcePath, usedBy) {
  return {
    id,
    name,
    text,
    source_path: sourcePath,
    used_by: usedBy.map((c) => ({ crate: c })),
  };
}

// Builds a fixture with two roots; root-a appears once per target (two linux
// targets) as the notices script now supplies it, root-b once (windows).
function fixture(extraExpectedIds = []) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "notices-render-"));
  const manifestA = path.join(dir, "root-a", "Cargo.toml");
  const manifestB = path.join(dir, "root-b", "Cargo.toml");
  fs.writeFileSync(
    path.join(dir, "metadata.json"),
    JSON.stringify({
      packages: [
        { name: "root-a", manifest_path: manifestA },
        { name: "root-b", manifest_path: manifestB },
      ],
    }),
  );
  fs.writeFileSync(
    path.join(dir, "roots.tsv"),
    [
      `${manifestA}\tx86_64-unknown-linux-gnu`,
      `${manifestA}\taarch64-unknown-linux-gnu`,
      `${manifestB}\tx86_64-pc-windows-msvc`,
      "",
    ].join("\n"),
  );

  const x = crate("xcrate", "1.0.0");
  const y = crate("ycrate", "2.0.0");
  const z = crate("zcrate", "3.0.0");
  const w = crate("wcrate", "4.0.0");
  const v = crate("vcrate", "5.0.0");
  const files = [
    // root-a linux: two distinct MIT texts plus a synthesized MIT entry.
    [
      license("MIT", "MIT License", "MIT text one\n", "LICENSE", [x, y]),
      license("MIT", "MIT License", "MIT text two\n", "LICENSE-MIT", [z]),
      license("MIT", "MIT License", "SYNTH-GHOST-TEXT\n", null, [x]),
    ],
    // root-a second target: same first text with a repeated and a new user, third text.
    [
      license("MIT", "MIT License", "MIT text one\n", "LICENSE", [x, w]),
      license("MIT", "MIT License", "MIT text three\n", "LICENSE-MIT", [v]),
    ],
    // root-b windows: an Apache text also used by xcrate.
    [license("Apache-2.0", "Apache License 2.0", "Apache text\n", "LICENSE-APACHE", [x])],
  ].map((licenses, i) => {
    const file = path.join(dir, `about-${i}.json`);
    fs.writeFileSync(file, JSON.stringify({ licenses }));
    return file;
  });

  const expectedIds = [x, y, z, w, v].map((c) => c.id).concat(extraExpectedIds);
  const expectedFile = path.join(dir, "expected-ids.json");
  fs.writeFileSync(expectedFile, JSON.stringify(expectedIds));
  return { dir, files, metadata: path.join(dir, "metadata.json"), roots: path.join(dir, "roots.tsv"), expectedFile };
}

function runRender(fx) {
  const out = path.join(fx.dir, "notices.txt");
  execFileSync("node", [
    renderer,
    "--metadata", fx.metadata,
    "--roots", fx.roots,
    "--expected-ids", fx.expectedFile,
    "--out", out,
    ...fx.files,
  ]);
  return fs.readFileSync(out, "utf8");
}

function blocksByText(output) {
  const blocks = new Map();
  for (const block of output.split("-".repeat(80))) {
    const match = block.match(/FULL TEXT:\n([\s\S]*?)\n$/);
    if (match) blocks.set(match[1].trim(), block);
  }
  return blocks;
}

test("same SPDX id with distinct texts stays separate and lossless across root-targets", (t) => {
  const fx = fixture();
  t.after(() => fs.rmSync(fx.dir, { recursive: true, force: true }));
  const output = runRender(fx);
  const blocks = blocksByText(output);

  assert.equal((output.match(/LICENSE: MIT License \(SPDX: MIT\)/g) ?? []).length, 3);
  assert.ok(blocks.has("MIT text one"));
  assert.ok(blocks.has("MIT text two"));
  assert.ok(blocks.has("MIT text three"));

  // Attribution follows the text each crate actually shipped with.
  assert.match(blocks.get("MIT text one"), /- xcrate 1\.0\.0/);
  assert.match(blocks.get("MIT text one"), /- ycrate 2\.0\.0/);
  assert.match(blocks.get("MIT text one"), /- wcrate 4\.0\.0/);
  assert.doesNotMatch(blocks.get("MIT text one"), /zcrate|vcrate/);
  assert.match(blocks.get("MIT text two"), /- zcrate 3\.0\.0/);
  assert.doesNotMatch(blocks.get("MIT text two"), /xcrate|ycrate|wcrate/);
  assert.match(blocks.get("MIT text three"), /- vcrate 5\.0\.0/);

  // xcrate is listed once per distinct text it uses, not once per root-target.
  assert.equal((output.match(/- xcrate 1\.0\.0/g) ?? []).length, 2);

  // Synthesized entries are never rendered.
  assert.doesNotMatch(output, /SYNTH-GHOST-TEXT/);

  // The repeated root-a manifest is named once in the header, and both of
  // its targets survive deduplication in the Targets line.
  assert.equal((output.match(/`root-a`/g) ?? []).length, 1);
  assert.match(output, /`root-a`, `root-b`/);
  assert.match(
    output,
    /- Targets: x86_64-unknown-linux-gnu and aarch64-unknown-linux-gnu \(Linux\); x86_64-pc-windows-msvc \(Windows\)\./,
  );
});

test("an expected crate with no harvested license fails rendering", (t) => {
  const fx = fixture(["registry+https://example.invalid#ghost@9.9.9"]);
  t.after(() => fs.rmSync(fx.dir, { recursive: true, force: true }));
  assert.throws(() => runRender(fx), /expected crates without a rendered license/);
});
