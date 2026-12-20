#!/usr/bin/env node
// scripts/vendored-about-parity.mjs: one-to-one parity between the crate
// sections in about.toml that reference the vendored-licenses placeholder
// and the approved (crate, locked version) pairs in VENDORED_LICENSE_CRATES
// (scripts/third-party-notices.sh).
//
// Why: cargo-about clarify entries carry no version field, so the notices
// script already gates each vendored text by pinned checksum and locked
// version. This check closes the other drift direction: a clarify section
// added to about.toml without an approved pair would apply a vendored text
// to a crate nobody pinned, and an approved pair without a section would
// silently drop a vendored text the closure may need. Both directions fail
// closed here, before the placeholder is expanded, duplicates included.
//
// CLI:
//   vendored-about-parity.mjs <about.toml> <expected.txt> [placeholder]
// <expected.txt> holds one "name version" pair per line (blank lines and
// #-comments ignored), exactly as VENDORED_LICENSE_CRATES lists them. Only
// the crate name participates: about.toml sections are versionless, and the
// version pin itself is enforced by the notices script against the locked
// closure. Prints one diagnostic per mismatch on stderr and exits 1; on
// parity it prints a one-line confirmation and exits 0. Read-only: nothing
// is written anywhere, and no cargo state is touched.
//
// Parsing is deliberately narrow and line-based: a crate section is a
// `[<crate>.clarify]` header (bare TOML key), its file entries live under
// `[[<crate>.clarify.files]]`, and a vendored reference is a canonical
// `path = "<placeholder>/<file>"` basic-string line under such a files
// header. Fail-closed rule: every occurrence of the placeholder outside a
// TOML comment must be exactly one such canonical path in a files section;
// anything else - a literal-string path, an inline-table path, the token
// in some other key, a second occurrence on the line - refuses the run
// instead of passing silently. Quoted section keys are likewise unseen
// and surface as a missing section.

import fs from "node:fs";
import process from "node:process";

const DEFAULT_PLACEHOLDER = "__OMNITILER_THIRD_PARTY_LICENSES__";
const SECTION_RE = /^\s*\[{1,2}\s*([A-Za-z0-9_-]+)\.clarify(\.files)?\s*\]{1,2}\s*(?:#.*)?$/;
const ANY_HEADER_RE = /^\s*\[{1,2}/;

function usage() {
  console.error(
    "usage: vendored-about-parity.mjs <about.toml> <expected.txt> [placeholder]",
  );
  process.exit(2);
}

// The line up to any TOML comment: a `#` outside a string starts the
// comment, and everything after it is exempt from the token rule.
function codePart(line) {
  let quote = null;
  for (let i = 0; i < line.length; i++) {
    const ch = line[i];
    if (quote === '"') {
      if (ch === "\\") i++;
      else if (ch === '"') quote = null;
    } else if (quote === "'") {
      if (ch === "'") quote = null;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (ch === "#") {
      return line.slice(0, i);
    }
  }
  return line;
}

function escapeRegExp(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

// Crate names whose [crate.clarify] section references the placeholder,
// with section counts so duplicate sections stay visible.
function placeholderSections(text, placeholder) {
  const canonicalPath = new RegExp(
    `^\\s*path\\s*=\\s*"${escapeRegExp(placeholder)}/[^"/]+"\\s*$`,
  );
  const sectionsSeen = new Map();
  const referencing = new Set();
  const orphanErrors = [];
  let currentCrate = null;
  let inFiles = false;
  for (const [index, line] of text.split("\n").entries()) {
    const code = codePart(line);
    const section = SECTION_RE.exec(code);
    if (section) {
      const [, crate, files] = section;
      currentCrate = crate;
      inFiles = files !== undefined;
      if (!inFiles) {
        sectionsSeen.set(crate, (sectionsSeen.get(crate) ?? 0) + 1);
      }
    } else if (ANY_HEADER_RE.test(code)) {
      currentCrate = null;
      inFiles = false;
    }
    const occurrences = code.split(placeholder).length - 1;
    if (occurrences === 0) continue;
    const canonical = occurrences === 1 && canonicalPath.test(code);
    if (canonical && currentCrate !== null && inFiles) {
      referencing.add(currentCrate);
    } else if (canonical) {
      orphanErrors.push(
        `placeholder reference outside a [[crate.clarify.files]] section at line ${index + 1}: ${code.trim()}`,
      );
    } else {
      orphanErrors.push(
        `unsupported placeholder reference at line ${index + 1}${currentCrate === null ? "" : ` (crate '${currentCrate}')`}: only canonical path = "${placeholder}/<file>" basic strings under [[crate.clarify.files]] are recognised: ${code.trim()}`,
      );
    }
  }
  const found = new Map();
  for (const crate of referencing) {
    // A files subsection with no preceding [crate.clarify] header counts
    // as one (unpaired) section so the mismatch is reported, not hidden.
    found.set(crate, sectionsSeen.get(crate) ?? 1);
  }
  return { found, orphanErrors };
}

function expectedCounts(text) {
  const counts = new Map();
  for (const raw of text.split("\n")) {
    const line = raw.trim();
    if (line === "" || line.startsWith("#")) continue;
    const name = line.split(/\s+/)[0];
    counts.set(name, (counts.get(name) ?? 0) + 1);
  }
  return counts;
}

function main() {
  const [aboutPath, expectedPath, placeholderArg] = process.argv.slice(2);
  if (!aboutPath || !expectedPath || process.argv.length > 5) usage();
  const placeholder = placeholderArg ?? DEFAULT_PLACEHOLDER;

  let aboutText;
  let expectedText;
  try {
    aboutText = fs.readFileSync(aboutPath, "utf8");
    expectedText = fs.readFileSync(expectedPath, "utf8");
  } catch (error) {
    console.error(`error: could not read parity inputs: ${error.message}`);
    process.exit(1);
  }

  const errors = [];
  const { found, orphanErrors } = placeholderSections(aboutText, placeholder);
  for (const orphan of orphanErrors) errors.push(orphan);

  const expected = expectedCounts(expectedText);
  const crates = new Set([...expected.keys(), ...found.keys()]);
  for (const crate of [...crates].sort()) {
    const want = expected.get(crate) ?? 0;
    const got = found.get(crate) ?? 0;
    if (want === got) continue;
    if (got === 0) {
      errors.push(
        `missing clarify section referencing ${placeholder} for vendored crate '${crate}' in ${aboutPath} (approved in VENDORED_LICENSE_CRATES but no such section)`,
      );
    } else if (want === 0) {
      errors.push(
        `extra clarify section referencing ${placeholder} for crate '${crate}' in ${aboutPath} (not approved in VENDORED_LICENSE_CRATES)`,
      );
    } else if (got > want) {
      errors.push(
        `duplicate clarify section referencing ${placeholder} for crate '${crate}' in ${aboutPath}: expected ${want}, found ${got}`,
      );
    } else {
      errors.push(
        `vendored crate '${crate}': expected ${want} clarify section(s) referencing ${placeholder} in ${aboutPath}, found ${got}`,
      );
    }
  }

  if (errors.length > 0) {
    for (const error of errors) console.error(`error: ${error}`);
    console.error(
      "error: vendored-license parity check failed; refusing",
    );
    process.exit(1);
  }
  console.log(
    `vendored about parity: ${found.size} crate section(s) referencing ${placeholder} match VENDORED_LICENSE_CRATES`,
  );
}

main();
