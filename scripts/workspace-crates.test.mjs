import { test } from "node:test";
import assert from "node:assert/strict";

import { classifyCrate } from "./workspace-crates.mjs";

function pkg(omnitiler) {
  return { name: "demo", metadata: omnitiler === undefined ? null : { omnitiler } };
}

test("absent metadata classifies as a product library", () => {
  assert.deepEqual(classifyCrate(pkg()), { role: "product", targets: [], shippingRoot: false });
});

test("product targets make a notice root", () => {
  assert.deepEqual(classifyCrate(pkg({ targets: ["x86_64-unknown-linux-gnu"] })), {
    role: "product",
    targets: ["x86_64-unknown-linux-gnu"],
    shippingRoot: true,
  });
});

test("unknown keys are refused instead of falling back to a product library", () => {
  assert.throws(() => classifyCrate(pkg({ target: ["x86_64-unknown-linux-gnu"] })), /unknown key 'target'/);
  assert.throws(() => classifyCrate(pkg({ roles: "fixture" })), /unknown key 'roles'/);
});

test("non-product roles refuse any targets key, including an empty one", () => {
  for (const role of ["fixture", "release-tool"]) {
    assert.throws(() => classifyCrate(pkg({ role, targets: [] })), /only valid for product crates/);
    assert.throws(
      () => classifyCrate(pkg({ role, targets: ["x86_64-unknown-linux-gnu"] })),
      /only valid for product crates/,
    );
  }
});

test("malformed role and targets values are refused", () => {
  assert.throws(() => classifyCrate(pkg({ role: "tool" })), /role must be one of/);
  assert.throws(() => classifyCrate(pkg({ targets: "x86_64-unknown-linux-gnu" })), /must be an array/);
  assert.throws(() => classifyCrate(pkg({ targets: ["bad triple"] })), /Rust target triples/);
  assert.throws(() => classifyCrate(pkg({ targets: ["a", "a"] })), /duplicates/);
});
