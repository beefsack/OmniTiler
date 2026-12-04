#!/usr/bin/env node
// scripts/workspace-crates.mjs: one classification source for Rust workspace
// members, read from Cargo metadata and optional [package.metadata.omnitiler].
//
// Classification (metadata is optional; absent role means a product crate):
//   role = "product"      shipping code and shared libraries (default)
//   role = "fixture"      development-only crates; packaged by git archive but
//                         excluded from release version checks, notices, and
//                         anti-cheat roots
//   role = "release-tool" source-release helper binaries; version-checked and
//                         packaged, but excluded from notices and anti-cheat
//   targets = [...]       product crate shipping-notice roots (target triples);
//                         a product crate without targets is a shared library
//
// Exports:
//   workspaceCrates(root)  Cargo package objects for workspace members only
//   classifyCrate(pkg)     { role, targets, shippingRoot }
//
// CLI (invoke this checkout's script; tagged trees need not contain it):
//   workspace-crates.mjs archive <root>   non-fixtures as name<TAB>version
//   workspace-crates.mjs shipping <root>  notice roots as
//                                         manifest_path<TAB>comma-separated targets
//
// cargo runs synchronously without a shell so the same code works on Linux,
// macOS, and Windows. --no-deps keeps the call to the workspace (--frozen also
// makes it read-only and offline; no registry or network access).

import { spawnSync } from "node:child_process";
import { existsSync, realpathSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const ROLE_PRODUCT = "product";
const ROLE_FIXTURE = "fixture";
const ROLE_RELEASE_TOOL = "release-tool";
const ROLES = new Set([ROLE_PRODUCT, ROLE_FIXTURE, ROLE_RELEASE_TOOL]);
const KEYS = new Set(["role", "targets"]);

function packageLabel(pkg) {
  return typeof pkg?.name === "string" ? `package '${pkg.name}'` : "workspace package";
}

// Normalize [package.metadata.omnitiler], failing loudly on malformed
// annotations so a typo cannot silently change archive/notice scope.
export function classifyCrate(pkg) {
  if (pkg === null || typeof pkg !== "object") {
    throw new TypeError("classifyCrate expects a Cargo package object");
  }
  const label = packageLabel(pkg);
  const omnitiler = pkg.metadata?.omnitiler;
  let role = ROLE_PRODUCT;
  let targets = [];

  if (omnitiler !== undefined && omnitiler !== null) {
    if (typeof omnitiler !== "object" || Array.isArray(omnitiler)) {
      throw new Error(`${label}: [package.metadata.omnitiler] must be a table`);
    }
    for (const key of Object.keys(omnitiler)) {
      if (!KEYS.has(key)) {
        throw new Error(`${label}: [package.metadata.omnitiler] unknown key '${key}' (expected role or targets)`);
      }
    }
    if (omnitiler.role !== undefined) {
      if (typeof omnitiler.role !== "string" || !ROLES.has(omnitiler.role)) {
        throw new Error(
          `${label}: [package.metadata.omnitiler] role must be one of ${[...ROLES].join(", ")}`,
        );
      }
      role = omnitiler.role;
    }
    if (omnitiler.targets !== undefined) {
      if (role !== ROLE_PRODUCT) {
        throw new Error(`${label}: [package.metadata.omnitiler] targets are only valid for product crates`);
      }
      if (!Array.isArray(omnitiler.targets)) {
        throw new Error(`${label}: [package.metadata.omnitiler] targets must be an array`);
      }
      targets = omnitiler.targets.map((target) => {
        if (typeof target !== "string" || !/^[-a-zA-Z0-9_]+$/.test(target)) {
          throw new Error(
            `${label}: [package.metadata.omnitiler] targets entries must be Rust target triples ([-a-zA-Z0-9_])`,
          );
        }
        return target;
      });
      if (new Set(targets).size !== targets.length) {
        throw new Error(`${label}: [package.metadata.omnitiler] targets contains duplicates`);
      }
    }
  }

  return { role, targets, shippingRoot: role === ROLE_PRODUCT && targets.length > 0 };
}

// Cargo package objects for workspace members only. `root` may be a worktree or
// an extracted tagged source tree; Cargo errors are surfaced with their detail.
export function workspaceCrates(root) {
  if (typeof root !== "string" || root.length === 0) {
    throw new TypeError("workspaceCrates expects a workspace root directory");
  }
  const result = spawnSync(
    "cargo",
    [
      "metadata",
      "--manifest-path",
      path.resolve(root, "Cargo.toml"),
      "--no-deps",
      "--format-version",
      "1",
      "--frozen",
    ],
    {
      cwd: root,
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
      shell: false,
      windowsHide: true,
    },
  );
  if (result.error) {
    throw new Error(`cargo metadata failed in ${root}: ${result.error.message}`, {
      cause: result.error,
    });
  }
  if (result.status !== 0) {
    const detail = (result.stderr || result.stdout || "").trim();
    throw new Error(`cargo metadata failed in ${root} (exit ${result.status})${detail ? `: ${detail}` : ""}`);
  }

  let metadata;
  try {
    metadata = JSON.parse(result.stdout);
  } catch (error) {
    throw new Error(`cargo metadata returned invalid JSON in ${root}: ${error.message}`, {
      cause: error,
    });
  }
  const memberIds = new Set(metadata.workspace_members);
  return metadata.packages.filter((pkg) => memberIds.has(pkg.id));
}

function usage(stream) {
  stream.write(
    "usage: workspace-crates.mjs <archive|shipping> <workspace-root>\n" +
      "  archive   non-fixture members as name<TAB>version\n" +
      "  shipping  product notice roots as manifest_path<TAB>comma-separated targets\n",
  );
}

function main(argv) {
  const [command, root, ...extra] = argv;
  if (!["archive", "shipping"].includes(command) || !root || extra.length > 0) {
    usage(process.stderr);
    return 2;
  }
  try {
    const crates = workspaceCrates(root).map((pkg) => ({ pkg, metadata: classifyCrate(pkg) }));
    const lines =
      command === "archive"
        ? crates
            .filter(({ metadata }) => metadata.role !== ROLE_FIXTURE)
            .map(({ pkg }) => `${pkg.name}\t${pkg.version}`)
        : crates
            .filter(({ metadata }) => metadata.shippingRoot)
            .map(({ pkg, metadata }) => `${pkg.manifest_path}\t${metadata.targets.join(",")}`);
    process.stdout.write(lines.length > 0 ? `${lines.sort().join("\n")}\n` : "");
    return 0;
  } catch (error) {
    process.stderr.write(`error: ${error.message}\n`);
    return 1;
  }
}

const invokedPath = process.argv[1];
if (invokedPath && existsSync(invokedPath) && realpathSync(invokedPath) === realpathSync(fileURLToPath(import.meta.url))) {
  process.exitCode = main(process.argv.slice(2));
}
