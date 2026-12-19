#!/usr/bin/env node
// scripts/third-party-notices-render.mjs: render the committed union notice
// file from cargo-about JSON, one JSON document per shipping root-target.
// The roots file lists one line per root-target (manifest repeated per
// target), in the same order as the JSON documents.
//
// The notice script supplies cargo-about's per-root-target JSON losslessly.
// This renderer merges the selected-license inventories deterministically
// (first occurrence wins, used_by entries are deduplicated by crate id) and
// emits the exact format of the previous about.hbs template. The only
// presentation label is ROOT_HINTS; it never affects notice scope or
// classification.

import fs from "node:fs";
import path from "node:path";
import process from "node:process";

// Human labels for the header only. Unknown roots omit the parenthetical.
const ROOT_HINTS = new Map([["omnitiler", "planner/tray"]]);

function fail(message) {
  process.stderr.write(`error: ${message}\n`);
  process.exit(1);
}

function parseArgs(argv) {
  let metadata = null;
  let roots = null;
  let expectedIds = null;
  let out = null;
  const json = [];
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--metadata" || arg === "--roots" || arg === "--expected-ids" || arg === "--out") {
      const value = argv[++i];
      if (!value) fail(`missing value for ${arg}`);
      if (arg === "--metadata") metadata = value;
      else if (arg === "--roots") roots = value;
      else if (arg === "--expected-ids") expectedIds = value;
      else out = value;
    } else if (arg.startsWith("-")) {
      fail(`unknown option: ${arg}`);
    } else {
      json.push(arg);
    }
  }
  if (!metadata || !roots || !expectedIds || !out || json.length === 0) {
    fail(
      "usage: third-party-notices-render.mjs --metadata <metadata.json> --roots <roots.tsv> --expected-ids <ids.json> --out <file> <root-json>...",
    );
  }
  return { metadata, roots, expectedIds, out, json };
}

function platformLabel(target) {
  if (target.includes("-linux-")) return "Linux";
  if (target.includes("-windows-")) return "Windows";
  if (target.endsWith("-apple-darwin")) return "macOS";
  return null;
}

function joinAnd(items) {
  if (items.length <= 1) return items[0] ?? "";
  if (items.length === 2) return `${items[0]} and ${items[1]}`;
  return `${items.slice(0, -1).join(", ")} and ${items[items.length - 1]}`;
}

function targetLine(targets) {
  const labels = targets.map(platformLabel);
  if (targets.length === 1) {
    return `${targets[0]}${labels[0] ? ` (${labels[0]})` : ""}`;
  }
  if (labels.every((label) => label !== null && label === labels[0])) {
    return `${joinAnd(targets)} (${labels[0]})`;
  }
  const groups = [];
  for (let i = 0; i < targets.length; i += 1) {
    let group = groups.find((candidate) => candidate.label === labels[i]);
    if (!group) {
      group = { label: labels[i], targets: [] };
      groups.push(group);
    }
    group.targets.push(targets[i]);
  }
  return groups
    .map((group) => `${joinAnd(group.targets)}${group.label ? ` (${group.label})` : ""}`)
    .join("; ");
}

function headerFor(roots, targets) {
  const names = roots.map((root) => root.name).sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  const noun = names.length === 1 ? "root" : "roots";
  const rootList = names.map((name) => `\`${name}\``).join(", ");
  let cratesLine = `- Crates: normal dependencies of the shipping Rust ${noun} ${rootList}\n`;
  if (names.length === 1) {
    const hint = ROOT_HINTS.get(names[0]);
    cratesLine += hint
      ? `  (${hint}), resolved from the locked Cargo.lock with default features.\n`
      : "  resolved from the locked Cargo.lock with default features.\n";
  } else {
    const hints = names
      .map((name) => [name, ROOT_HINTS.get(name)])
      .filter(([, hint]) => hint)
      .map(([name, hint]) => `${name}: ${hint}`);
    cratesLine += `  ${hints.length > 0 ? `(${hints.join("; ")}), ` : ""}resolved from the locked Cargo.lock with default features.\n`;
  }
  // Once a Windows target is in scope, "Windows-only roots ... excluded" is
  // no longer true; use the neutral wording instead.
  const windowsEmitted = targets.some((target) => target.includes("-windows-"));
  const excludedRoots = windowsEmitted
    ? "non-shipping roots and test tooling."
    : "Windows-only roots and test tooling.";
  return `================================================================================
THIRD-PARTY NOTICES FOR OMNITILER (Rust dependencies)
================================================================================
GENERATED FILE - DO NOT EDIT BY HAND.
Regenerate with: just third-party-notices
Freshness check (also run by CI): just check-third-party-notices

Scope (UNION - every condition below holds for this file):
${cratesLine}- Targets: ${targetLine(targets)}.
- Excluded: first-party workspace crates, dev/build-only dependencies,
  ${excludedRoots} Conservative extra coverage is
  preferred over a missing runtime dependency; the generator script asserts
  that every expected crate name appears below.
- Method: cargo-about 0.9.0 reading local license files only (offline, no
  network lookups). Only license texts harvested from crate files are
  rendered; synthesized fallback texts are never rendered. First-party
  workspace crates are never rendered. Local registry paths are stripped
  from this file; per-crate authors, versions, and repository URLs are kept.
- Appendix: after the harvested license texts, the generator script appends
  the top-level upstream COPYRIGHT* and NOTICE* files shipped inside the
  above crates, reproduced verbatim (labelled with crate name/version and
  file name; local registry paths stripped), followed by the END marker.
- Upstream license texts are reproduced verbatim as shipped, including any
  non-ASCII characters they contain.

`;
}

function crateKey(crate) {
  return crate.id ?? `${crate.name}\u0000${crate.version}\u0000${crate.source}`;
}

function readLicenseFile(file) {
  let data;
  try {
    data = JSON.parse(fs.readFileSync(file, "utf8"));
  } catch (error) {
    fail(`could not read cargo-about JSON ${file}: ${error.message}`);
  }
  if (!Array.isArray(data.licenses)) fail(`cargo-about JSON has no licenses array: ${file}`);
  return data.licenses;
}

// cargo-about groups crates by the normalized harvested license text. Merge
// those groups across roots so a shared text is emitted once with the union
// of expected crates that use it. Filtering by expected package id (rather
// than Cargo's source field) keeps external path dependencies in scope while
// excluding first-party-only harvested groups.
function mergeLicenses(files, expectedIds) {
  const merged = [];
  const byText = new Map();
  for (const file of files) {
    for (const license of readLicenseFile(file)) {
      if (license?.source_path == null) continue;
      const key = `${license.id}\u0000${license.name}\u0000${license.text}`;
      let entry = byText.get(key);
      if (!entry) {
        entry = { ...license, used_by: [] };
        byText.set(key, entry);
        merged.push(entry);
      }
      const seen = new Set(entry.used_by.map((use) => crateKey(use.crate)));
      for (const use of license.used_by ?? []) {
        const crate = use?.crate;
        if (!crate?.id || !expectedIds.has(crate.id)) continue;
        const keyForCrate = crateKey(crate);
        if (seen.has(keyForCrate)) continue;
        seen.add(keyForCrate);
        entry.used_by.push(use);
      }
    }
  }
  // Groups shared by several roots list their crates in one stable order.
  const compare = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
  const kept = merged.filter((entry) => entry.used_by.length > 0);
  for (const entry of kept) {
    entry.used_by.sort(
      (a, b) => compare(a.crate.name, b.crate.name) || compare(a.crate.version, b.crate.version),
    );
  }
  return kept;
}

function renderLicenses(licenses) {
  let out = "";
  for (const license of licenses) {
    out += "--------------------------------------------------------------------------------\n";
    out += `LICENSE: ${license.name} (SPDX: ${license.id})\n`;
    out += "USED BY:\n";
    for (const use of license.used_by) {
      const crate = use.crate;
      out += `- ${crate.name} ${crate.version} (declared: ${crate.license ?? ""})\n`;
      if (Array.isArray(crate.authors) && crate.authors.length > 0) {
        out += `  Authors: ${crate.authors.join(", ")}\n`;
      }
      if (crate.repository) out += `  Repository: ${crate.repository}\n`;
      // The old template's closing conditional line contributed one newline
      // per rendered used_by entry, producing this blank separator.
      out += "\n";
    }
    out += "FULL TEXT:\n";
    out += license.text;
    out += "\n";
  }
  return out;
}

const args = parseArgs(process.argv.slice(2));
let metadata;
try {
  metadata = JSON.parse(fs.readFileSync(args.metadata, "utf8"));
} catch (error) {
  fail(`could not read cargo metadata: ${error.message}`);
}
const byManifest = new Map(metadata.packages.map((pkg) => [path.resolve(pkg.manifest_path), pkg]));
const rootLines = fs
  .readFileSync(args.roots, "utf8")
  .split(/\r?\n/)
  .filter((line) => line.length > 0);
if (rootLines.length !== args.json.length) {
  fail(`root-target count ${rootLines.length} does not match JSON count ${args.json.length}`);
}
const roots = rootLines.map((line) => {
  const [manifest, targetsText] = line.split("\t");
  if (!manifest || !targetsText) fail(`malformed shipping-root line: ${line}`);
  const pkg = byManifest.get(path.resolve(manifest));
  if (!pkg) fail(`cargo metadata has no package for shipping manifest: ${manifest}`);
  const targets = targetsText.split(",").filter((target) => target.length > 0);
  if (targets.length === 0) fail(`shipping root has no targets: ${manifest}`);
  return { name: pkg.name, manifest, targets };
});
// The same manifest repeats once per target; name each root once in headers.
const uniqueRoots = [];
{
  const seenManifests = new Set();
  for (const root of roots) {
    const key = path.resolve(root.manifest);
    if (seenManifests.has(key)) continue;
    seenManifests.add(key);
    uniqueRoots.push(root);
  }
}
const targets = [];
for (const root of roots) {
  for (const target of root.targets) {
    if (!targets.includes(target)) targets.push(target);
  }
}
let expectedIdList;
try {
  expectedIdList = JSON.parse(fs.readFileSync(args.expectedIds, "utf8"));
} catch (error) {
  fail(`could not read expected package ids: ${error.message}`);
}
if (!Array.isArray(expectedIdList)) fail("expected package ids must be a JSON array");
const licenses = mergeLicenses(args.json, new Set(expectedIdList));
if (licenses.length === 0) fail("no harvested license entries to render");
const rendered = new Set(licenses.flatMap((license) => license.used_by.map((use) => use.crate.id)));
const unrendered = expectedIdList.filter((id) => !rendered.has(id));
if (unrendered.length > 0) fail(`expected crates without a rendered license: ${unrendered.join(", ")}`);
fs.writeFileSync(args.out, headerFor(uniqueRoots, targets) + renderLicenses(licenses));
