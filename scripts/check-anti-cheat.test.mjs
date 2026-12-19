// scripts/check-anti-cheat.test.mjs: hermetic tests for the G1-A offline
// anti-cheat guardrail. Run with exactly:
//   node --test scripts/check-anti-cheat.test.mjs
// Every fixture is a temporary dependency-free Cargo workspace (plus static
// C++/TS/JS roots); no live calls or repository state.
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { audit } from "./check-anti-cheat.mjs";

const SCRIPT = fileURLToPath(new URL("./check-anti-cheat.mjs", import.meta.url));

// Synthetic crates are real workspace members: `cargo metadata` is the scan's
// inventory. Unless a test supplies its own root manifest, every crates/<name>/
// tree becomes a member with a generated manifest whose library target points
// at one of the synthetic source files.
function crateNames(files) {
  const names = new Set();
  for (const relative of Object.keys(files)) {
    const match = /^crates\/([^/]+)\//.exec(relative);
    if (match) names.add(match[1]);
  }
  return [...names].sort();
}

function firstSourcePath(files, name) {
  const prefix = `crates/${name}/`;
  const sources = Object.keys(files)
    .filter((relative) => relative.startsWith(prefix) && relative.endsWith(".rs"))
    .sort();
  return sources.length > 0 ? sources[0].slice(prefix.length) : "src/lib.rs";
}

function generatedManifest(name, sourcePath) {
  return [
    "[package]",
    `name = "${name}"`,
    'version = "0.1.0"',
    'edition = "2021"',
    "",
    "[lib]",
    `path = "${sourcePath}"`,
    "",
  ].join("\n");
}

function crateManifest(name, { role, targets } = {}) {
  const lines = ["[package]", `name = "${name}"`, 'version = "0.1.0"', 'edition = "2021"'];
  if (role !== undefined || targets !== undefined) {
    lines.push("", "[package.metadata.omnitiler]");
    if (role !== undefined) lines.push(`role = "${role}"`);
    if (targets !== undefined) {
      lines.push(`targets = [${targets.map((target) => `"${target}"`).join(", ")}]`);
    }
  }
  lines.push("", "[lib]", 'path = "src/a.rs"', "");
  return lines.join("\n");
}

function makeFixture(files) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "omnitiler-anti-cheat-"));
  for (const [relative, content] of Object.entries(files)) {
    const full = path.join(root, relative);
    fs.mkdirSync(path.dirname(full), { recursive: true });
    fs.writeFileSync(full, content);
  }

  const names = crateNames(files);
  if (!Object.hasOwn(files, "Cargo.toml")) {
    const members = names.map((name) => `"crates/${name}"`).join(", ");
    fs.writeFileSync(
      path.join(root, "Cargo.toml"),
      `[workspace]\nmembers = [${members}]\nresolver = "2"\n`,
    );
  }
  for (const name of names) {
    const manifest = `crates/${name}/Cargo.toml`;
    if (Object.hasOwn(files, manifest)) continue;
    const sourcePath = firstSourcePath(files, name);
    fs.mkdirSync(path.join(root, "crates", name), { recursive: true });
    fs.writeFileSync(path.join(root, manifest), generatedManifest(name, sourcePath));
    if (sourcePath === "src/lib.rs" && !Object.hasOwn(files, `crates/${name}/src/lib.rs`)) {
      fs.mkdirSync(path.join(root, "crates", name, "src"), { recursive: true });
      fs.writeFileSync(path.join(root, "crates", name, "src", "lib.rs"), "");
    }
  }
  return root;
}

function removeFixture(root) {
  fs.rmSync(root, { recursive: true, force: true });
}

function makeBaseline(root, entries) {
  const file = path.join(root, "anti-cheat-baseline.json");
  fs.writeFileSync(file, JSON.stringify({ version: 1, entries }, null, 2));
  return file;
}

function entry(rule, file, pattern, count = 1, backlog = "D4.3") {
  return { rule, file, pattern, count, backlog };
}

function auditFixture(files, entries = [], strict = false) {
  const root = makeFixture(files);
  try {
    return audit({ root, baselinePath: makeBaseline(root, entries), strict });
  } finally {
    removeFixture(root);
  }
}

function patterns(result) {
  return result.violations.map((violation) => violation.pattern).sort();
}

function errorText(result) {
  return result.errors.join("\n");
}

const SEND_INPUT_CALL = "unsafe { SendInput(1, core::ptr::null(), 0) }";

test("process-memory rule scans all Rust and C++ production trees only", () => {
  let result = auditFixture({
    "crates/tiler-core/src/a.rs": "pub fn f() { ReadProcessMemory(); }\n",
  });
  assert.equal(result.violations.length, 1);
  assert.equal(result.violations[0].rule, "process-memory-injection");

  result = auditFixture({
    "kwin/native-effect/a.cpp": "void f() { VirtualAllocEx(); }\n",
  });
  assert.equal(result.violations.length, 1);
  assert.equal(result.violations[0].rule, "process-memory-injection");

  result = auditFixture({
    "kwin/src/a.ts": "ReadProcessMemory();\n",
  });
  assert.equal(result.violations.length, 0);
});

test("LoadLibraryEx A/W and the other A/W API variants stay blocked", () => {
  for (const symbol of ["LoadLibraryA", "LoadLibraryW", "LoadLibraryEx", "LoadLibraryExA", "LoadLibraryExW"]) {
    const result = auditFixture({
      "crates/tiler-core/src/a.rs": `pub fn f() { unsafe { ${symbol}(core::ptr::null(), 0); } }\n`,
    });
    assert.deepEqual(patterns(result), [symbol]);
  }

  let result = auditFixture({
    "kwin/native-effect/a.cpp": "void f() { LoadLibraryExW(0, 0, 0); }\n",
  });
  assert.deepEqual(patterns(result), ["LoadLibraryExW"]);

  result = auditFixture({
    "crates/tiler-windows/src/ffi/llhook.rs":
      "fn f() { unsafe { SetWindowsHookExA(WH_KEYBOARD_LL, None, 0, 0); } }\n",
  });
  assert.deepEqual(patterns(result), ["SetWindowsHookExA"]);
});

test("windows, linux and gnome rule scopes stay on their declared roots", () => {
  let result = auditFixture({
    "crates/tiler-windows/src/a.rs": "pub fn f() { AttachThreadInput(); }\n",
  });
  assert.deepEqual(patterns(result), ["AttachThreadInput"]);

  result = auditFixture({
    "crates/tiler-macos/src/a.rs": "pub fn f() { AttachThreadInput(); }\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "kwin/src/a.ts": 'const path = "/dev/uinput";\n',
    "ts/world-client/src/a.ts": 'const path = "/dev/uinput";\n',
  });
  assert.deepEqual(result.violations.map(({ rule, file }) => [rule, file]).sort(), [
    ["linux-injection", "kwin/src/a.ts"],
    ["linux-injection", "ts/world-client/src/a.ts"],
  ]);

  result = auditFixture({
    "crates/tiler-windows/src/a.rs": 'pub fn f() { let _ = "/dev/uinput"; }\n',
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "gnome/src/a.js": "disable_unredirect_for_display();\n",
  });
  assert.deepEqual(patterns(result), ["disable_unredirect_for_display"]);
});

test("workspace discovery scans product members and skips fixtures, release tools and non-members", () => {
  // An absent/empty workspace has no roots to scan.
  let result = auditFixture({});
  assert.equal(result.violations.length, 0);

  // An arbitrary product member is discovered from Cargo metadata even when
  // it is not one of the historical hand-maintained names; targets only mark
  // shipping roots and do not gate the scan. Any non-Windows, non-macOS member
  // is Linux code and also gets the Linux rules.
  result = auditFixture({
    "crates/future-settings/Cargo.toml": crateManifest("future-settings", {
      targets: ["x86_64-unknown-linux-gnu"],
    }),
    "crates/future-settings/src/a.rs":
      'pub fn f() { ReadProcessMemory(); let _ = "/dev/uinput"; }\n',
  });
  assert.deepEqual(patterns(result).sort(), ["/dev/uinput", "ReadProcessMemory"]);

  // Shared Linux product crates such as tiler-broker get the Linux rules.
  result = auditFixture({
    "crates/tiler-broker/src/a.rs": "pub fn f() { uinput(); }\n",
  });
  assert.deepEqual(patterns(result), ["uinput"]);

  // Product libraries without shipping targets remain production code.
  result = auditFixture({
    "crates/future-library/src/a.rs": "pub fn f() { ReadProcessMemory(); }\n",
  });
  assert.deepEqual(patterns(result), ["ReadProcessMemory"]);

  // A fixture role excludes the crate even when its path matches a historical
  // production root.
  result = auditFixture({
    "crates/tiler-settings/Cargo.toml": crateManifest("tiler-settings", { role: "fixture" }),
    "crates/tiler-settings/src/a.rs": "pub fn f() { ReadProcessMemory(); }\n",
  });
  assert.equal(result.violations.length, 0);

  // Source-release tools are not production code.
  result = auditFixture({
    "crates/tiler-kde-settings-exporter/Cargo.toml": crateManifest("tiler-kde-settings-exporter", {
      role: "release-tool",
    }),
    "crates/tiler-kde-settings-exporter/src/a.rs": "pub fn f() { ReadProcessMemory(); }\n",
  });
  assert.equal(result.violations.length, 0);

  // A member without a src directory is skipped rather than guessed.
  result = auditFixture({
    "crates/empty-product/Cargo.toml": [
      "[package]",
      'name = "empty-product"',
      'version = "0.1.0"',
      'edition = "2021"',
      "",
      "[lib]",
      'path = "src/lib.rs"',
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 0);

  // Directories below the workspace root that Cargo does not list as members
  // are not guessed into the scan.
  result = auditFixture({
    "Cargo.toml": '[workspace]\nmembers = ["crates/shipped"]\nresolver = "2"\n',
    "crates/shipped/src/a.rs": "pub fn f() { ReadProcessMemory(); }\n",
    "crates/unlisted/src/a.rs": "pub fn f() { VirtualAllocEx(); }\n",
    "crates/tiler-macos-harness/src/a.rs": "pub fn f() { CGEvent::post(tap, None); }\n",
  });
  assert.deepEqual(patterns(result), ["ReadProcessMemory"]);
});

test("workspace metadata failure fails closed instead of guessing roots", () => {
  const root = makeFixture({
    "Cargo.toml": '[workspace]\nmembers = ["crates/missing"]\nresolver = "2"\n',
    "crates/present/src/a.rs": "pub fn f() { ReadProcessMemory(); }\n",
  });
  try {
    const baselinePath = makeBaseline(root, []);
    assert.throws(() => audit({ root, baselinePath }), /cargo metadata failed/);

    const result = spawnSync(process.execPath, [SCRIPT, "--root", root, "--baseline", baselinePath], {
      encoding: "utf8",
    });
    assert.equal(result.status, 2);
    assert.match(result.stderr, /cargo metadata failed/);
  } finally {
    removeFixture(root);
  }
});

test("SendInput is allowed only at the canonical import or inside send_key_pair in ffi/input.rs", () => {
  let result = auditFixture({
    "crates/tiler-windows/src/ffi/input.rs":
      `pub fn send_key_pair(vk: u16) -> u32 {\n    ${SEND_INPUT_CALL}\n}\n`,
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-windows/src/ffi/input.rs":
      `pub fn another_path() -> u32 {\n    ${SEND_INPUT_CALL}\n}\n`,
  });
  assert.deepEqual(patterns(result), ["SendInput"]);

  result = auditFixture({
    "crates/tiler-windows/src/ffi/window.rs":
      `pub fn f() -> u32 {\n    ${SEND_INPUT_CALL}\n}\n`,
  });
  assert.deepEqual(patterns(result), ["SendInput"]);

  result = auditFixture({
    "crates/tiler-windows/src/ffi/input.rs":
      "pub fn send_key_pair(vk: u16) { let _ = vk; }\nfn outer() { fn send_key_pair() { unsafe { SendInput(1, core::ptr::null(), 0) } } }\n",
  });
  // Two declarations named send_key_pair leave no unique enclosing function,
  // so the nested native call and both declaration tokens are findings: the
  // grant is only for the unique declaration.
  assert.deepEqual(patterns(result), ["SendInput", "send_key_pair", "send_key_pair"]);

  result = auditFixture({
    "crates/tiler-windows/src/ffi/input.rs":
      "pub fn f(vk: u16) { crate::ffi::send_key_pair(vk); }\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);
});

test("a foreground-prime reintroduction and legacy winarrow calls are violations", () => {
  let result = auditFixture({
    "crates/tiler-windows/src/tiling_sys/world_native.rs":
      "pub fn f() { let _ = crate::ffi::prime_foreground_key(0xE8); }\n",
  });
  assert.deepEqual(patterns(result), ["prime_foreground_key"]);

  result = auditFixture({
    "crates/tiler-windows/src/snapkey/sys/mod.rs":
      "pub fn send_mask_pair() { crate::ffi::send_key_pair(0xE8); }\n",
  });
  assert.equal(result.violations.length, 0);

  const maskFiles = {
    "crates/tiler-windows/src/snapkey/chords.rs": "pub const VK_MASK: u32 = 0xE8;\n",
    "crates/tiler-windows/src/snapkey/sys/mod.rs":
      "fn send_mask_pair() { crate::ffi::send_key_pair(super::VK_MASK as u16); }\n",
  };
  result = auditFixture(maskFiles);
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    ...maskFiles,
    "crates/tiler-windows/src/snapkey/chords.rs": "pub const VK_MASK: u32 = 0xE9;\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  result = auditFixture({
    ...maskFiles,
    "crates/tiler-windows/src/snapkey/chords.rs":
      "#[cfg(test)] const VK_MASK: u32 = 0xE8;\npub const VK_MASK: u32 = 0xE9;\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  result = auditFixture({
    ...maskFiles,
    "crates/tiler-windows/src/snapkey/sys/mod.rs":
      "fn send_mask_pair() { crate::ffi::send_key_pair(crate::other::VK_MASK as u16); }\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  result = auditFixture({
    ...maskFiles,
    "crates/tiler-windows/src/snapkey/sys/mod.rs":
      "fn send_mask_pair() { crate::ffi::send_key_pair(0xE9); }\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  result = auditFixture({
    ...maskFiles,
    "crates/tiler-windows/src/snapkey/sys/mod.rs":
      "fn send_mask_pair(mask: u16) { crate::ffi::send_key_pair(mask); }\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  result = auditFixture({
    ...maskFiles,
    "crates/tiler-windows/src/snapkey/sys/mod.rs":
      "fn another_path() { crate::ffi::send_key_pair(super::VK_MASK as u16); }\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  result = auditFixture({
    "crates/tiler-windows/src/winarrow/sys.rs":
      "pub fn send_mask_pair() { crate::ffi::send_key_pair(0xE8); }\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);
});

test("synthetic wrappers require the ffi path, one argument, and the snapkey site", () => {
  const snapkey = "crates/tiler-windows/src/snapkey/sys/mod.rs";
  const focus = "crates/tiler-windows/src/tiling_sys/world_native.rs";
  const maskFiles = {
    "crates/tiler-windows/src/snapkey/chords.rs": "pub const VK_MASK: u32 = 0xE8;\n",
    [snapkey]: "fn send_mask_pair() { crate::ffi::send_key_pair(super::VK_MASK as u16); }\n",
  };

  // Allowed: the checked-in ffi wrapper path at the snapkey release site.
  assert.equal(auditFixture(maskFiles).violations.length, 0);

  // Actual plausible leak: a same-named function reached through another
  // module path inside the allowed wrapper used to inherit the allow; the
  // crate ffi path is now required.
  let result = auditFixture({
    ...maskFiles,
    [snapkey]: "fn send_mask_pair() { local::send_key_pair(0xE8); }\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  // Module path: only the crate ffi wrapper qualifies; a local or aliased
  // module also named `ffi` is a different path and stays a violation.
  result = auditFixture({
    ...maskFiles,
    [snapkey]: "fn send_mask_pair() { local::ffi::send_key_pair(0xE8); }\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  // Argument path: an extra argument is unproven even on the ffi path.
  result = auditFixture({
    ...maskFiles,
    [snapkey]: "fn send_mask_pair() { crate::ffi::send_key_pair(0xE8, 1); }\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  // Focus paths cannot reach the native directly or through the wrapper.
  result = auditFixture({
    [focus]: `pub fn f() { ${SEND_INPUT_CALL} }\n`,
  });
  assert.deepEqual(patterns(result), ["SendInput"]);

  result = auditFixture({
    [focus]: "pub fn f() { crate::ffi::send_key_pair(0xE8); }\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  result = auditFixture({
    "crates/tiler-windows/src/ffi/window.rs":
      "pub fn f() { crate::ffi::send_key_pair(0xE8); }\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  // Test-only support stays outside the production scan.
  result = auditFixture({
    "crates/tiler-windows/src/ffi/input.rs":
      `#[cfg(test)]\npub fn probe() { ${SEND_INPUT_CALL} }\n`,
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-windows/src/tiling_sys/probe_tests.rs":
      `pub fn probe() { ${SEND_INPUT_CALL} }\n`,
  });
  assert.equal(result.violations.length, 0);
});

test("forbidden native tokens are classified without call syntax", () => {
  const focus = "crates/tiler-windows/src/tiling_sys/world_native.rs";

  // Named import aliases are findings even though no call syntax exists.
  let result = auditFixture({
    [focus]: "use windows_sys::Win32::UI::Input::KeyboardAndMouse::SendInput as Inject;\n",
  });
  assert.deepEqual(patterns(result), ["SendInput"]);

  result = auditFixture({
    [focus]: "use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput as Inject};\n",
  });
  assert.deepEqual(patterns(result), ["SendInput"]);

  // A function item used as a value is a finding, not a call.
  result = auditFixture({
    [focus]: "pub fn f() { let _ = SendInput; }\n",
  });
  assert.deepEqual(patterns(result), ["SendInput"]);

  // send_key_pair imports, aliases, function items, and declarations are
  // all findings outside the exact allowed declaration/re-export/call.
  result = auditFixture({
    [focus]: "use crate::ffi::send_key_pair;\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  result = auditFixture({
    [focus]: "use crate::ffi::send_key_pair as pair;\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  result = auditFixture({
    [focus]: "pub fn f() { let _ = send_key_pair; }\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  result = auditFixture({
    [focus]: "fn send_key_pair(vk: u16) { let _ = vk; }\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);
});

test("only canonical grouped SendInput/send_key_pair forms are allowed", () => {
  const ffiInput = "crates/tiler-windows/src/ffi/input.rs";
  const ffiMod = "crates/tiler-windows/src/ffi/mod.rs";
  const canonicalImport = [
    "use windows_sys::Win32::UI::Input::KeyboardAndMouse::{",
    "    GetAsyncKeyState, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,",
    "};",
  ].join("\n");
  const canonicalPair = [
    "pub fn send_key_pair(vk: u16) -> u32 {",
    `    unsafe { ${SEND_INPUT_CALL} }`,
    "}",
  ].join("\n");
  const canonicalReexport = [
    "pub use input::{",
    "    KeyPairSend, async_key_down, cursor_pos, pack_mouse_lparam, send_key_pair, set_cursor_pos,",
    "    tick_count,",
    "};",
  ].join("\n");

  // The shipped canonical grouped import, unique declaration, native calls,
  // and canonical grouped re-export stay allowed.
  let result = auditFixture({ [ffiInput]: `${canonicalImport}\n${canonicalPair}\n` });
  assert.equal(result.violations.length, 0);

  result = auditFixture({ [ffiMod]: canonicalReexport });
  assert.equal(result.violations.length, 0);

  // Aliased, ungrouped, or re-exported SendInput imports are unproven.
  result = auditFixture({
    [ffiInput]: "use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput as Inject};\n",
  });
  assert.deepEqual(patterns(result), ["SendInput"]);

  result = auditFixture({
    [ffiInput]: "use windows_sys::Win32::UI::Input::KeyboardAndMouse::SendInput;\n",
  });
  assert.deepEqual(patterns(result), ["SendInput"]);

  result = auditFixture({
    [ffiInput]: "pub use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SendInput};\n",
  });
  assert.deepEqual(patterns(result), ["SendInput"]);

  // Only calls inside the unique wrapper are native sends; a function item
  // inside it is still a named reference and stays unproven.
  result = auditFixture({
    [ffiInput]: "pub fn send_key_pair() { let _ = SendInput; }\n",
  });
  assert.deepEqual(patterns(result), ["SendInput"]);

  // Ungrouped, aliased, or non-pub send_key_pair re-exports are unproven.
  result = auditFixture({
    [ffiMod]: "pub use input::send_key_pair;\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  result = auditFixture({
    [ffiMod]: "pub use input::{send_key_pair as pair};\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  result = auditFixture({
    [ffiMod]: "use input::{send_key_pair};\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);

  // Test-only items stay outside the production scan, including import
  // aliases with no call syntax.
  result = auditFixture({
    [ffiInput]:
      "#[cfg(test)]\nuse windows_sys::Win32::UI::Input::KeyboardAndMouse::SendInput as Inject;\n",
  });
  assert.equal(result.violations.length, 0);
});

test("low-level hook installs allow only WH_KEYBOARD_LL through llhook", () => {
  const llhook = "crates/tiler-windows/src/ffi/llhook.rs";
  const installLl = [
    "fn install_ll(id: i32, proc: HOOKPROC) -> Option<HHOOK> {",
    "    unsafe { SetWindowsHookExW(id, proc, 0, 0) }",
    "}",
  ].join("\n");

  let result = auditFixture({
    [llhook]: [
      installLl,
      "fn install_keyboard() { install_ll(WH_KEYBOARD_LL, None); }",
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    [llhook]: [
      installLl,
      "fn install_mouse() { install_ll(WH_MOUSE_LL, None); }",
      "",
    ].join("\n"),
  });
  assert.deepEqual(patterns(result), ["WH_MOUSE_LL"]);

  result = auditFixture({
    [llhook]: [
      installLl,
      "fn unproven() { install_ll(id, None); }",
      "",
    ].join("\n"),
  });
  assert.deepEqual(patterns(result), ["install_ll"]);

  result = auditFixture({
    [llhook]: "use windows_sys::Win32::UI::WindowsAndMessaging::WH_MOUSE_LL;\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-windows/src/ffi/window.rs":
      "fn install_elsewhere() { install_ll(WH_KEYBOARD_LL, None); }\n",
  });
  assert.deepEqual(patterns(result), ["install_ll"]);

  result = auditFixture({
    [llhook]: "fn other() { unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, None, 0, 0); } }\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    [llhook]: "fn other() { unsafe { SetWindowsHookExW(WH_MOUSE_LL, None, 0, 0); } }\n",
  });
  assert.deepEqual(patterns(result), ["WH_MOUSE_LL"]);

  result = auditFixture({
    [llhook]: "fn other(id: i32) { unsafe { SetWindowsHookExW(id, None, 0, 0); } }\n",
  });
  assert.deepEqual(patterns(result), ["SetWindowsHookExW"]);

  result = auditFixture({
    [llhook]:
      "fn install_ll(proc: HOOKPROC) { unsafe { SetWindowsHookExW(id, proc, 0, 0) } }\n",
  });
  assert.deepEqual(patterns(result), ["SetWindowsHookExW"]);

  result = auditFixture({
    [llhook]:
      "fn install_ll(id: i32, proc: HOOKPROC) { fn inner(id: i32) { unsafe { SetWindowsHookExW(id, None, 0, 0) } } }\n",
  });
  assert.deepEqual(patterns(result), ["SetWindowsHookExW"]);

  result = auditFixture({
    "crates/tiler-windows/src/ffi/window.rs":
      "fn other() { unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, None, 0, 0); } }\n",
  });
  assert.deepEqual(patterns(result), ["SetWindowsHookExW"]);

  result = auditFixture({
    [llhook]: "fn install_ll() { unsafe { SetWindowsHookExA(1, None, 0, 0); } }\n",
  });
  assert.deepEqual(patterns(result), ["SetWindowsHookExA"]);
});

test("OpenProcess is query-only outside exact own-lifecycle constant sets", () => {
  const process = "crates/tiler-windows/src/ffi/process.rs";
  const native = "crates/tiler-windows/src/native.rs";
  const base = "windows_sys::Win32::System::Threading";
  const query = `${base}::PROCESS_QUERY_LIMITED_INFORMATION`;
  const synchronize = `${base}::PROCESS_SYNCHRONIZE`;
  const terminate = `${base}::PROCESS_TERMINATE`;

  for (const access of [query, "PROCESS_QUERY_LIMITED_INFORMATION"]) {
    const result = auditFixture({
      [process]: `pub fn open_process_query(pid: u32) { unsafe { OpenProcess(${access}, 0, pid); } }\n`,
    });
    assert.equal(result.violations.length, 0);
  }

  let result = auditFixture({
    [process]: [
      "pub fn open_own_lifecycle(pid: u32, terminate: bool) {",
      "    if terminate {",
      "        unsafe {",
      "            OpenProcess(",
      `                ${query}`,
      `                    | ${synchronize}`,
      `                    | ${terminate},`,
      "                0,",
      "                pid,",
      "            )",
      "        }",
      "    } else {",
      "        unsafe {",
      "            OpenProcess(",
      `                ${query} | ${synchronize},`,
      "                0,",
      "                pid,",
      "            )",
      "        }",
      "    }",
      "}",
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    [native]:
      `pub fn open_process_query(pid: u32) { unsafe { OpenProcess(${query}, 0, pid); } }\n`,
  });
  assert.deepEqual(patterns(result), ["OpenProcess"]);

  result = auditFixture({
    [process]:
      `pub fn other(pid: u32) { unsafe { OpenProcess(${query} | ${synchronize}, 0, pid); } }\n`,
  });
  assert.deepEqual(patterns(result), ["OpenProcess", "PROCESS_SYNCHRONIZE"]);

  result = auditFixture({
    [native]:
      `pub fn open_own_lifecycle(pid: u32) { unsafe { OpenProcess(${query} | ${synchronize} | ${terminate}, 0, pid); } }\n`,
  });
  assert.deepEqual(patterns(result), [
    "OpenProcess",
    "PROCESS_SYNCHRONIZE",
    "PROCESS_TERMINATE",
  ]);

  result = auditFixture({
    [process]:
      `pub fn open_own_lifecycle(pid: u32) { fn inner(pid: u32) { unsafe { OpenProcess(${query} | ${synchronize}, 0, pid); } } inner(pid); }\n`,
  });
  assert.deepEqual(patterns(result), ["OpenProcess", "PROCESS_SYNCHRONIZE"]);

  result = auditFixture({
    [process]:
      `pub fn open_own_lifecycle(pid: u32) { fn open_own_lifecycle(pid: u32) { unsafe { OpenProcess(${query} | ${synchronize}, 0, pid); } } open_own_lifecycle(pid); }\n`,
  });
  assert.deepEqual(patterns(result), ["OpenProcess", "PROCESS_SYNCHRONIZE"]);

  for (const name of ["open_own_lifecycle", "open_process_with", "open_with"]) {
    result = auditFixture({
      [process]: `pub fn ${name}(pid: u32, access: u32) { unsafe { OpenProcess(access, 0, pid); } }\n`,
    });
    assert.deepEqual(patterns(result), ["OpenProcess"]);
  }

  result = auditFixture({
    [process]:
      `pub fn open_own_lifecycle(pid: u32) { let access = ${query} | ${synchronize}; unsafe { OpenProcess(access, 0, pid); } }\n`,
  });
  assert.deepEqual(patterns(result), ["OpenProcess", "PROCESS_SYNCHRONIZE"]);

  result = auditFixture({
    [process]:
      `pub fn open_own_lifecycle(pid: u32) { unsafe { OpenProcess(${query} | ${synchronize} | ${base}::PROCESS_QUERY_INFORMATION, 0, pid); } }\n`,
  });
  assert.deepEqual(patterns(result), ["OpenProcess", "PROCESS_SYNCHRONIZE"]);

  for (const [access, expected] of [
    [synchronize, ["OpenProcess", "PROCESS_SYNCHRONIZE"]],
    [`${query} | ${terminate}`, ["OpenProcess", "PROCESS_TERMINATE"]],
    [terminate, ["OpenProcess", "PROCESS_TERMINATE"]],
  ]) {
    result = auditFixture({
      [process]: `pub fn open_own_lifecycle(pid: u32) { unsafe { OpenProcess(${access}, 0, pid); } }\n`,
    });
    assert.deepEqual(patterns(result), expected);
  }

  result = auditFixture({
    [process]:
      `pub fn open_process_query(pid: u32) { unsafe { OpenProcess(${query}, ${synchronize}, pid); } }\n`,
  });
  assert.deepEqual(patterns(result), ["PROCESS_SYNCHRONIZE"]);

  result = auditFixture({
    [process]: "use windows_sys::Win32::System::Threading::PROCESS_TERMINATE;\n",
  });
  assert.deepEqual(patterns(result), ["PROCESS_TERMINATE"]);

  result = auditFixture({
    [process]: [
      "use windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE;",
      `pub fn open_own_lifecycle(pid: u32) { unsafe { OpenProcess(${query} | ${synchronize}, 0, pid); } }`,
      "",
    ].join("\n"),
  });
  assert.deepEqual(patterns(result), ["PROCESS_SYNCHRONIZE"]);

  result = auditFixture({
    [native]: "const RIGHTS: u32 = PROCESS_SYNCHRONIZE;\n",
  });
  assert.deepEqual(patterns(result), ["PROCESS_SYNCHRONIZE"]);

  result = auditFixture({
    [process]:
      '// PROCESS_SYNCHRONIZE outside a call is not source code.\npub fn f() { let _ = "PROCESS_TERMINATE"; }\n',
  });
  assert.equal(result.violations.length, 0);
});

test("macOS synthetic posts are allowed only in space_switch_edges and the SLPS literal in ffi", () => {
  let result = auditFixture({
    "crates/tiler-macos/src/space_switch_edges.rs":
      "pub fn f() { CGEvent::post(tap, None); }\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-macos/src/synth.rs":
      "pub fn f() { CGEvent::post(tap, None); }\n",
  });
  assert.deepEqual(patterns(result), ["CGEvent::post"]);

  result = auditFixture({
    "crates/tiler-macos/src/space_switch_candidate_27.rs":
      "pub fn f() { objc2_core_graphics::CGEvent::post(tap, None); }\n",
  });
  assert.deepEqual(patterns(result), ["CGEvent::post"]);

  result = auditFixture({
    "crates/tiler-macos/src/a.rs": "pub fn f() { CGEventPostToPid(1, event); }\n",
  });
  assert.deepEqual(patterns(result), ["CGEventPostToPid"]);

  result = auditFixture({
    "crates/tiler-macos/src/ffi.rs": 'let f = resolve("SLPSPostEventRecordTo");\n',
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-macos/src/focus.rs": 'let f = resolve("SLPSPostEventRecordTo");\n',
  });
  assert.deepEqual(patterns(result), ["SLPSPostEventRecordTo"]);
});

test("private COM cloaking is flagged without flagging the read-only DWM query", () => {
  let result = auditFixture({
    "crates/tiler-windows/src/ffi/cloak.rs":
      "trait IApplicationViewCollection {}\ntrait IApplicationView {}\nfn f() { view.set_cloak(1, 2); }\n",
  });
  assert.deepEqual(patterns(result), ["IApplicationView", "IApplicationViewCollection", "set_cloak"]);

  result = auditFixture({
    "crates/tiler-windows/src/ffi/window.rs":
      "const DWMWA_CLOAKED: u32 = 14;\nfn f() { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED); }\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-windows/src/ffi/window.rs":
      "const DWMWA_CLOAK: u32 = 13;\nfn f() { DwmSetWindowAttribute(hwnd, DWMWA_CLOAK); }\n",
  });
  assert.deepEqual(patterns(result), ["DwmSetWindowAttribute"]);

  for (const argument of ["other", "13", "other_module::ATTRIBUTE"]) {
    result = auditFixture({
      "crates/tiler-windows/src/ffi/window.rs":
        `fn f() { DwmSetWindowAttribute(hwnd, ${argument}); }\n`,
    });
    assert.deepEqual(patterns(result), ["DwmSetWindowAttribute"]);
  }
});

test("source symlinks cannot silently escape the audit", () => {
  const root = makeFixture({
    "crates/tiler-core/src/lib.rs": "",
    "outside/hidden.rs": "fn f() { ReadProcessMemory(); }\n",
  });
  try {
    fs.symlinkSync(path.join(root, "outside"), path.join(root, "crates/tiler-core/src/linked"), "junction");
    const baselinePath = makeBaseline(root, []);
    assert.throws(() => audit({ root, baselinePath }), /cannot audit symbolic link/);
  } finally {
    removeFixture(root);
  }
});

test("comments, strings, raw strings and multi-line strings do not match API names", () => {
  const result = auditFixture({
    "crates/tiler-windows/src/a.rs": [
      "// SendInput OpenProcess CGEvent::post",
      '/* ReadProcessMemory "/dev/uinput" */',
      "pub fn f() {",
      '    let a = "SendInput";',
      '    let b = "we never use /dev/uinput";',
      '    let c = "post_mouse_event";',
      '    let d = r#"OpenProcess"#;',
      '    let e = "multi',
      'line SendInput";',
      "    post_mouse_event();",
      "}",
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 0);
});

test("TS/JS template substitutions are scanned and regex literals do not hide code", () => {
  let result = auditFixture({
    "gnome/src/a.js": "const label = `value ${disable_unredirect_for_display()} tail`;\n",
  });
  assert.deepEqual(patterns(result), ["disable_unredirect_for_display"]);

  result = auditFixture({
    "gnome/src/a.js":
      "const label = `outer ${`inner ${disable_unredirect_for_display()}`}`;\n",
  });
  assert.deepEqual(patterns(result), ["disable_unredirect_for_display"]);

  result = auditFixture({
    "kwin/src/a.ts": "const path = `prefix ${'/dev/uinput'} suffix`;\n",
  });
  assert.deepEqual(patterns(result), ["/dev/uinput"]);

  result = auditFixture({
    "kwin/src/a.ts": "const path = `/dev/uinput`;\n",
  });
  assert.deepEqual(patterns(result), ["/dev/uinput"]);

  result = auditFixture({
    "gnome/src/a.js": "const label = `disable_unredirect_for_display`;\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "gnome/src/a.js": "const pattern = /[\"'`]disable_unredirect_for_display[\"'`]/;\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "kwin/src/a.ts": "const pattern = /[\"']/;\nconst path = \"/dev/uinput\";\n",
  });
  assert.deepEqual(patterns(result), ["/dev/uinput"]);

  result = auditFixture({
    "gnome/src/a.jsx":
      'const x = <div>{disable_unredirect_for_display()}</div>; const p = "/dev/uinput";\n',
  });
  assert.deepEqual(patterns(result), ["/dev/uinput", "disable_unredirect_for_display"]);

  result = auditFixture({
    "gnome/src/a.js": "if (ready) /[\"'`}]disable_unredirect_for_display/.test(value);\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "gnome/src/a.js":
      "const s = `${(() => { if (ready) /[\"'`}]disable_unredirect_for_display/.test(value); return disable_unredirect_for_display(); })()}`;\n",
  });
  assert.deepEqual(patterns(result), ["disable_unredirect_for_display"]);

  result = auditFixture({
    "gnome/src/a.js": "if (ready) /[\"'`}]/.test(value);\ndisable_unredirect_for_display();\n",
  });
  assert.deepEqual(patterns(result), ["disable_unredirect_for_display"]);
  assert.equal(result.violations[0].line, 2);

  result = auditFixture({
    "gnome/src/a.js": "const ratio = (a + b) / disable_unredirect_for_display / 2;\n",
  });
  assert.deepEqual(patterns(result), ["disable_unredirect_for_display"]);

  result = auditFixture({
    "gnome/src/a.js": "const ratio = f() / disable_unredirect_for_display / 2;\n",
  });
  assert.deepEqual(patterns(result), ["disable_unredirect_for_display"]);

  result = auditFixture({
    "gnome/src/a.js": "const ratio = total / disable_unredirect_for_display / 2;\n",
  });
  assert.deepEqual(patterns(result), ["disable_unredirect_for_display"]);

  result = auditFixture({
    "kwin/src/a.ts": "const ratio = total / xdotool / 2;\n",
  });
  assert.deepEqual(patterns(result), ["xdotool"]);

  result = auditFixture({
    "kwin/src/a.ts": "const ratio = 4 / xdotool / 2;\n",
  });
  assert.deepEqual(patterns(result), ["xdotool"]);

  result = auditFixture({
    "kwin/src/a.ts": "const ratio = total /* note */ / xdotool / 2;\n",
  });
  assert.deepEqual(patterns(result), ["xdotool"]);
});

test("TS/JS interpolated template prefixes keep command and env literal rules", () => {
  let result = auditFixture({
    "kwin/src/a.ts": "const cmd = `xdotool key ${key}`;\n",
  });
  assert.deepEqual(patterns(result), ["xdotool"]);

  result = auditFixture({
    "kwin/src/a.ts": "const tool = `xdotool${suffix} key`;\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "kwin/src/a.ts": "const env = `LD_PRELOAD=${lib}`;\n",
  });
  assert.deepEqual(patterns(result), ["LD_PRELOAD"]);
});

test("statement regexes after a block-closing brace stay lexical", () => {
  let result = auditFixture({
    "gnome/src/a.js": "if (ready) {} /[\"']disable_unredirect_for_display/.test(value);\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "gnome/src/a.js": "function f() {} /[\"']disable_unredirect_for_display/.test(value);\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "gnome/src/a.js": "class A {} /[\"']disable_unredirect_for_display/.test(value);\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "gnome/src/a.js":
      "const f = function () { {} /[\"']disable_unredirect_for_display/.test(value) };\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "gnome/src/a.js":
      "const f = () => { {} /[\"']disable_unredirect_for_display/.test(value) };\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "gnome/src/a.js":
      "const o = { m() { {} /[\"']disable_unredirect_for_display/.test(value) } };\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "gnome/src/a.js":
      "class A { m() { {} /[\"']disable_unredirect_for_display/.test(value) } }\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "kwin/src/a.ts": "const ratio = {a: 1} / xdotool / 2;\n",
  });
  assert.deepEqual(patterns(result), ["xdotool"]);

  result = auditFixture({
    "kwin/src/a.ts": "const ratio = function () {} / xdotool / 2;\n",
  });
  assert.deepEqual(patterns(result), ["xdotool"]);

  result = auditFixture({
    "kwin/src/a.ts": "export default {a: 1} / xdotool / 2;\n",
  });
  assert.deepEqual(patterns(result), ["xdotool"]);
});

test("exact runtime path, env and dynamic-lookup literals are still caught", () => {
  let result = auditFixture({
    "kwin/src/a.ts": 'const p = "/dev/uinput";\n',
  });
  assert.deepEqual(patterns(result), ["/dev/uinput"]);

  result = auditFixture({
    "kwin/src/a.ts": 'const p = "/dev/uinput"; const q = "uinput";\n',
  });
  assert.deepEqual(patterns(result), ["/dev/uinput", "uinput"]);

  result = auditFixture({
    "crates/tiler-macos/src/a.rs": 'let p = std::env::var("DYLD_INSERT_LIBRARIES");\n',
  });
  assert.deepEqual(patterns(result), ["DYLD_INSERT_LIBRARIES"]);

  result = auditFixture({
    "crates/tiler-macos/src/a.rs": 'let cmd = "osascript";\n',
  });
  assert.deepEqual(patterns(result), ["osascript"]);

  result = auditFixture({
    "crates/tiler-macos/src/focus.rs": 'let msg = format!("SLPSPostEventRecordTo pid {pid}");\n',
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "kwin/src/a.ts": 'const p = "/dev/uinput"; // prose never uses /dev/uinput\n',
  });
  assert.deepEqual(patterns(result), ["/dev/uinput"]);
});

test("literal tokens catch NUL, path and command forms at word boundaries", () => {
  let result = auditFixture({
    "crates/tiler-macos/src/focus.rs": 'let name = b"SLPSPostEventRecordTo\\0";\n',
  });
  assert.deepEqual(patterns(result), ["SLPSPostEventRecordTo"]);

  result = auditFixture({
    "crates/tiler-macos/src/focus.rs": 'let name = c"SLPSPostEventRecordTo\\0";\n',
  });
  assert.deepEqual(patterns(result), ["SLPSPostEventRecordTo"]);

  result = auditFixture({
    "kwin/native-effect/a.cpp": 'const char *tool = "/usr/bin/ydotool\\0";\n',
  });
  assert.deepEqual(patterns(result), ["ydotool"]);

  result = auditFixture({
    "crates/tiler-macos/src/a.rs": 'let tool = "/usr/bin/osascript";\n',
  });
  assert.deepEqual(patterns(result), ["osascript"]);

  result = auditFixture({
    "kwin/src/a.ts": 'const tool = "/usr/bin/xdotool";\n',
  });
  assert.deepEqual(patterns(result), ["xdotool"]);

  result = auditFixture({
    "kwin/src/a.ts": 'const cmd = "xdotool key ctrl+c";\n',
  });
  assert.deepEqual(patterns(result), ["xdotool"]);

  result = auditFixture({
    "crates/tiler-macos/src/a.rs": 'let cmd = "osascript -e tell application";\n',
  });
  assert.deepEqual(patterns(result), ["osascript"]);

  result = auditFixture({
    "kwin/src/a.ts": 'const cmd = "/usr/bin/xdotool key ctrl+c";\n',
  });
  assert.deepEqual(patterns(result), ["xdotool"]);

  result = auditFixture({
    "kwin/src/a.ts": 'const env = "LD_PRELOAD=/tmp/override.so";\n',
  });
  assert.deepEqual(patterns(result), ["LD_PRELOAD"]);

  result = auditFixture({
    "kwin/src/a.ts": [
      'const a = "/usr/bin/xdotoolkit";',
      'const b = "xdotoolish";',
      'const c = "do not use xdotool";',
      'const d = "/dev/uinputfoo";',
      'const e = "osascript-helper";',
      'const f = "myuinput";',
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "kwin/src/a.ts": 'const p = "/dev/uinput";\n',
  });
  assert.deepEqual(patterns(result), ["/dev/uinput"]);
});

test("Rust test-only files, cfg(test) items and cfg(test) modules are excluded", () => {
  let result = auditFixture({
    "crates/tiler-windows/src/a_tests.rs":
      `pub fn f() { ${SEND_INPUT_CALL} }\n`,
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-windows/src/a.rs": [
      "#[cfg(test)]",
      "mod tests {",
      `    pub fn f() { ${SEND_INPUT_CALL} }`,
      "}",
      "pub fn production() {",
      `    ${SEND_INPUT_CALL}`,
      "}",
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 1);
  assert.equal(result.violations[0].line > 4, true);

  result = auditFixture({
    "crates/tiler-windows/src/a.rs": [
      '#[cfg(all(windows, test))]',
      "mod tests {",
      `    pub fn f() { ${SEND_INPUT_CALL} }`,
      "}",
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-windows/src/a.rs": [
      '#[cfg(not(test))]',
      "pub fn production() {",
      `    ${SEND_INPUT_CALL}`,
      "}",
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 1);

  result = auditFixture({
    "crates/tiler-windows/src/a.rs": [
      '#[cfg(any(target_os = "macos", test))]',
      "pub fn maybe_production() {",
      `    ${SEND_INPUT_CALL}`,
      "}",
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 1);

  result = auditFixture({
    "crates/tiler-windows/src/input_pump/mod.rs": "#[cfg(test)]\nmod tests;\n",
    "crates/tiler-windows/src/input_pump/tests.rs":
      `pub fn f() { ${SEND_INPUT_CALL} }\n`,
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-windows/src/input_pump/mod.rs": "#[cfg(test)]\nmod tests;\n",
    "crates/tiler-windows/src/input_pump/tests.rs": "mod child;\n",
    "crates/tiler-windows/src/input_pump/tests/child.rs":
      `pub fn f() { ${SEND_INPUT_CALL} }\n`,
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-windows/src/input_pump/mod.rs": "#[cfg(test)]\nmod tests;\n",
    "crates/tiler-windows/src/input_pump/tests/mod.rs": "mod child;\n",
    "crates/tiler-windows/src/input_pump/tests/child.rs":
      `pub fn f() { ${SEND_INPUT_CALL} }\n`,
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-windows/src/input_pump/mod.rs": [
      '#[path = "detached_before/tests.rs"]',
      "#[cfg(test)]",
      "mod tests;",
      "",
    ].join("\n"),
    "crates/tiler-windows/src/input_pump/detached_before/tests.rs":
      `pub fn f() { ${SEND_INPUT_CALL} }\n`,
    "crates/tiler-windows/src/input_pump/detached_before/tests/child.rs":
      `pub fn f() { ${SEND_INPUT_CALL} }\n`,
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-windows/src/input_pump/mod.rs": [
      "#[cfg(test)]",
      '#[path = "fixture_detached/tests.rs"]',
      "mod tests;",
      "",
    ].join("\n"),
    "crates/tiler-windows/src/input_pump/fixture_detached/tests.rs": "mod child;\n",
    "crates/tiler-windows/src/input_pump/fixture_detached/tests/child.rs":
      `pub fn f() { ${SEND_INPUT_CALL} }\n`,
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-windows/src/edge_tests.rs": "mod child;\n",
    "crates/tiler-windows/src/edge_tests/child.rs":
      `pub fn f() { ${SEND_INPUT_CALL} }\n`,
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-windows/src/edge_tests/child.rs":
      `pub fn f() { ${SEND_INPUT_CALL} }\n`,
  });
  assert.equal(result.violations.length, 1);

  result = auditFixture({
    "crates/tiler-windows/src/file_gated.rs":
      `#![cfg(test)]\npub fn f() { ${SEND_INPUT_CALL} }\n`,
  });
  assert.equal(result.violations.length, 0);
});

test("cfg(test) excludes literals in const/use items while later production code stays scanned", () => {
  const result = auditFixture({
    "crates/tiler-broker/src/a.rs": [
      "#[cfg(test)]",
      'const TEST_PATH: &str = "/dev/uinput";',
      'const PRODUCTION_PATH: &str = "/dev/uinput";',
      "",
    ].join("\n"),
  });
  assert.deepEqual(patterns(result), ["/dev/uinput"]);
  assert.equal(result.violations.length, 1);
});

test("cfg(test) generic and where commas do not end an item early", () => {
  const windows = "crates/tiler-windows/src/a.rs";
  const sendInput = "unsafe { SendInput(1, core::ptr::null(), 0) }";

  let result = auditFixture({
    [windows]: [
      "#[cfg(test)]",
      `fn helper<T, U>(value: T) -> Result<T, U> { ${sendInput} }`,
      "pub fn production() { let _ = 1; }",
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    [windows]: [
      "#[cfg(test)]",
      `fn helper<T, U>() where T: Fn(A, B), U: Fn(C, D) { ${sendInput} }`,
      "pub fn production() { let _ = 1; }",
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    [windows]: [
      "#[cfg(test)]",
      "fn helper<T, U>() { let _ = 1; }",
      `pub fn production() { ${sendInput} }`,
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 1);
  assert.equal(result.violations[0].line, 3);

  result = auditFixture({
    [windows]: [
      "#[cfg(test)]",
      "fn helper<T, U>() where T: Fn(A, B), U: Fn(C, D) { let _ = 1; }",
      `pub fn production() { ${sendInput} }`,
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 1);
  assert.equal(result.violations[0].line, 3);

  result = auditFixture({
    [windows]: [
      "#[cfg(test)]",
      "fn helper<const N: usize = 1 << 2>() { let _ = 1; }",
      `pub fn production() { ${sendInput} }`,
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 1);
  assert.equal(result.violations[0].line, 3);

  result = auditFixture({
    [windows]: [
      "#[cfg(test)]",
      "const CHECK: bool = 1 < 2;",
      `pub fn production() { ${sendInput} }`,
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 1);
  assert.equal(result.violations[0].line, 3);
});

test("ratchet accepts an exact baseline and rejects extra or unlisted occurrences", () => {
  const file = "crates/tiler-windows/src/winarrow/sys.rs";
  const one = `pub fn send_mask_pair() { crate::ffi::send_key_pair(0xE8); }\n`;
  const two = `${one}pub fn duplicate() { crate::ffi::send_key_pair(0xE8); }\n`;

  let result = auditFixture({ [file]: one }, [entry("windows-synthetic-input", file, "send_key_pair", 1)]);
  assert.equal(result.ok, true);
  assert.equal(result.violations.length, 1);

  result = auditFixture({ [file]: two }, [entry("windows-synthetic-input", file, "send_key_pair", 1)]);
  assert.equal(result.ok, false);
  assert.match(errorText(result), /new occurrence/);

  result = auditFixture({ [file]: one }, []);
  assert.equal(result.ok, false);
  assert.match(errorText(result), /new violation/);

  result = auditFixture(
    { [file]: one },
    [entry("windows-synthetic-input", file, "send_key_pair", 2)],
  );
  assert.equal(result.ok, false);
  assert.match(errorText(result), /stale baseline entry/);

  result = auditFixture(
    {},
    [entry("windows-synthetic-input", file, "send_key_pair", 1)],
  );
  assert.equal(result.ok, false);
  assert.match(errorText(result), /found 0/);
});

test("baseline validation rejects duplicates, unknown keys, bad counts and missing backlog", () => {
  const file = "crates/tiler-windows/src/winarrow/sys.rs";
  const content = `pub fn f() { crate::ffi::send_key_pair(0xE8); }\n`;
  const valid = entry("windows-synthetic-input", file, "send_key_pair", 1);

  let root = makeFixture({ [file]: content });
  try {
    let baseline = makeBaseline(root, [valid, valid]);
    assert.throws(() => audit({ root, baselinePath: baseline }), /duplicate baseline key/);

    baseline = makeBaseline(root, [{ ...valid, backlog: "" }]);
    assert.throws(() => audit({ root, baselinePath: baseline }), /backlog must name/);

    baseline = makeBaseline(root, [{ ...valid, count: 0 }]);
    assert.throws(() => audit({ root, baselinePath: baseline }), /count must be a positive integer/);

    baseline = makeBaseline(root, [{ ...valid, rule: "nope" }]);
    assert.throws(() => audit({ root, baselinePath: baseline }), /unknown rule/);

    baseline = makeBaseline(root, [{ ...valid, pattern: "nope" }]);
    assert.throws(() => audit({ root, baselinePath: baseline }), /not part of rule/);

    baseline = makeBaseline(root, [{ ...valid, extra: true }]);
    assert.throws(() => audit({ root, baselinePath: baseline }), /unknown key/);

    baseline = path.join(root, "missing.json");
    assert.throws(() => audit({ root, baselinePath: baseline }), /cannot read baseline/);

    baseline = path.join(root, "bad.json");
    fs.writeFileSync(baseline, "{not json");
    assert.throws(() => audit({ root, baselinePath: baseline }), /invalid JSON/);
  } finally {
    removeFixture(root);
  }
});

test("strict mode requires zero actual violations even with an exact baseline", () => {
  const file = "crates/tiler-windows/src/winarrow/sys.rs";
  const content = `pub fn f() { crate::ffi::send_key_pair(0xE8); }\n`;
  const entries = [entry("windows-synthetic-input", file, "send_key_pair", 1)];

  assert.equal(auditFixture({ [file]: content }, entries).ok, true);
  assert.equal(auditFixture({ [file]: content }, entries, true).ok, false);
  assert.match(
    errorText(auditFixture({ [file]: content }, entries, true)),
    /strict mode: 1 violation/,
  );
  assert.equal(auditFixture({}, [], true).ok, true);
});

test("J1 process-memory tokens and Nt*VirtualMemory family are blocked in Rust and C++ only", () => {
  const exact = [
    "NtOpenProcess",
    "ZwOpenProcess",
    "OpenThread",
    "SuspendThread",
    "ResumeThread",
    "RtlCreateUserThread",
  ];
  const family = [
    "NtVirtualMemory",
    "NtAllocateVirtualMemory",
    "NtReadVirtualMemory",
    "NtWriteVirtualMemory",
    "NtProtectVirtualMemory",
    "NtFreeVirtualMemory",
    "NtQueryVirtualMemory",
    "NtFoo123VirtualMemory",
  ];
  let result = auditFixture({
    "crates/tiler-core/src/a.rs": `pub fn f() { ${[...exact, ...family].join("; ")}; }\n`,
  });
  assert.deepEqual(patterns(result), [...exact, ...family].sort());

  result = auditFixture({
    "kwin/native-effect/a.cpp": "void f() { NtOpenProcess(); NtQueryVirtualMemory(); OpenThread(); }\n",
  });
  assert.deepEqual(patterns(result), ["NtOpenProcess", "NtQueryVirtualMemory", "OpenThread"].sort());

  // The process-memory rule is Rust/C++ only, so TS/JS trees are out of scope.
  result = auditFixture({
    "kwin/src/a.ts": "NtOpenProcess(); NtQueryVirtualMemory();\n",
  });
  assert.equal(result.violations.length, 0);

  const tokens = [...exact, ...family];
  const commentedAndQuoted = tokens.flatMap((token) => [
    `    // ${token}`,
    `    /* ${token} */`,
    `    let _ = "${token}";`,
  ]);
  const nearMisses = tokens.flatMap((token) => [
    `${token}Ex`,
    `${token}1`,
    `My${token}`,
    `${token}$foo`,
    `${token}é`,
    `é${token}`,
    ...(token[0] >= "A" && token[0] <= "Z" ? [`${token[0].toLowerCase()}${token.slice(1)}`] : []),
  ]);
  // Near misses generation does not produce, plus astral Unicode neighbours
  // (U+1D7CE, an Nd/ID_Continue digit) on both sides of exact and family tokens.
  nearMisses.push(
    "ZwAllocateVirtualMemory",
    "NtAllocate$VirtualMemory",
    "NtAllocatevirtualMemory",
    "NtOpenProcess\u{1D7CE}",
    "\u{1D7CE}NtOpenProcess",
    "NtQueryVirtualMemory\u{1D7CE}",
    "\u{1D7CE}NtQueryVirtualMemory",
  );
  result = auditFixture({
    "crates/tiler-core/src/a.rs": [
      "pub fn f() {",
      ...commentedAndQuoted,
      ...nearMisses.map((token) => `    ${token}();`),
      "}",
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 0);
});

test("J1 linux tokens, libei, portal and literal-only tools follow scope and literal forms", () => {
  const inputSymbols = [
    "ei_device",
    "ei_device_keyboard_key",
    "zwp_virtual_keyboard",
    "zwp_virtual_keyboard_v1",
    "zwp_virtual_keyboard_manager_v1",
    "zwlr_virtual_pointer",
    "zwlr_virtual_pointer_v1",
    "zwlr_virtual_pointer_manager_v1",
  ];
  const family = [
    "XTestFake",
    "XTestFakeKeyEvent",
    "XTestFakeButtonEvent",
    "XTestFakeMotionEvent",
    "XTestFakeInput",
    "XTestFakeFoo123",
  ];
  let result = auditFixture({
    "crates/tiler-core/src/a.rs": `pub fn f() { ${[...inputSymbols, ...family, "libei"].join("; ")}; }\n`,
  });
  assert.deepEqual(patterns(result), [...inputSymbols, ...family, "libei"].sort());

  result = auditFixture({
    "kwin/native-effect/a.cpp": "void f() { zwp_virtual_keyboard_v1(); XTestFakeKeyEvent(); libei(); }\n",
  });
  assert.deepEqual(patterns(result), ["XTestFakeKeyEvent", "zwp_virtual_keyboard_v1", "libei"].sort());

  // Linux scope is every scanned tree except the Windows/macOS roots.
  for (const file of ["crates/tiler-windows/src/a.rs", "crates/tiler-macos/src/a.rs"]) {
    result = auditFixture({
      [file]: 'pub fn f() { ei_device_keyboard_key(); XTestFakeKeyEvent(); libei(); let _ = "zwlr_virtual_pointer_v1"; }\n',
    });
    assert.equal(result.violations.length, 0, file);
  }

  result = auditFixture({
    "kwin/src/a.ts": ['const a = "libei";', 'const b = "org.freedesktop.portal.RemoteDesktop";', ""].join("\n"),
  });
  assert.deepEqual(patterns(result), ["libei", "org.freedesktop.portal.RemoteDesktop"].sort());

  result = auditFixture({
    "kwin/src/a.ts": 'const a = "wtype"; const b = "dotool";\n',
  });
  assert.deepEqual(patterns(result), ["dotool", "wtype"]);

  result = auditFixture({
    "kwin/src/a.ts": 'const a = "/usr/bin/wtype"; const b = "/usr/bin/dotool key ctrl+l";\n',
  });
  assert.deepEqual(patterns(result), ["dotool", "wtype"]);

  result = auditFixture({
    "kwin/src/a.ts": 'const a = " wtype -P a"; const b = "dotool key tab";\n',
  });
  assert.deepEqual(patterns(result), ["dotool", "wtype"]);

  // Command patterns skip simple NAME=value assignments before the
  // executable word; env-name patterns keep assignment matching.
  result = auditFixture({
    "kwin/src/a.ts": [
      'const a = "FOO=1 wtype -P a";',
      'const b = "FOO=1 BAR=2 /usr/bin/dotool key tab";',
      'const c = "  FOO=1   xdotool   key ctrl+l";',
      'const d = "LD_PRELOAD=/tmp/override.so";',
      "",
    ].join("\n"),
  });
  assert.deepEqual(patterns(result), ["LD_PRELOAD", "dotool", "wtype", "xdotool"].sort());

  // In a partial template the executable word counts only when a separator
  // after it is already inside the static prefix.
  result = auditFixture({
    "kwin/src/a.ts": [
      'const a = `FOO=1 wtype ${suffix}`;',
      'const b = `FOO=1 /usr/bin/dotool ${suffix}`;',
      "",
    ].join("\n"),
  });
  assert.deepEqual(patterns(result), ["dotool", "wtype"]);

  // wtype/dotool are literal-only: code identifiers never match.
  result = auditFixture({
    "kwin/src/a.ts": "wtype(); dotool(); wtypefoo(); my_dotool();\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-windows/src/a.rs":
      'pub fn f() { let a = "wtype"; let b = "dotool"; let c = "libei"; let d = "org.freedesktop.portal.RemoteDesktop"; }\n',
  });
  assert.equal(result.violations.length, 0);

  const codeTokens = [...inputSymbols, ...family, "libei"];
  const commented = [...codeTokens, "wtype", "dotool", "org.freedesktop.portal.RemoteDesktop"].flatMap((token) => [
    `    // ${token}`,
    `    /* ${token} */`,
  ]);
  const quoted = family.map((token) => `    let _ = "${token}";`);
  const nearMisses = [
    "rei_device_keyboard_key",
    "ei_deviceExtra",
    "zwp_virtual_keyboardHelper",
    "zwlr_virtual_pointerHelper",
    "libeiEx",
    ...[...inputSymbols, "libei"].flatMap((token) => [
      `My${token}`,
      `${token}$foo`,
      `${token}é`,
      `é${token}`,
    ]),
    ...family.flatMap((token) => [
      `My${token}`,
      `${token}$foo`,
      `${token}é`,
      `é${token}`,
      `${token[0].toLowerCase()}${token.slice(1)}`,
      token.replace(/^XTestFake/, "XTestFak"),
    ]),
    "XTestFakeKeyEvent\u{1D7CE}",
    "\u{1D7CE}XTestFakeKeyEvent",
    "ei_device\u{1D7CE}",
    "\u{1D7CE}ei_device",
  ];
  result = auditFixture({
    "crates/tiler-core/src/a.rs": [
      "pub fn f() {",
      ...commented,
      ...quoted,
      ...nearMisses.map((token) => `    ${token}();`),
      "}",
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "kwin/src/a.ts": [
      'const a = "do not use libei";',
      'const b = "libei is a library";',
      'const c = "libei.so";',
      'const d = "the org.freedesktop.portal.RemoteDesktop interface";',
      'const e = "/opt/org.freedesktop.portal.RemoteDesktop";',
      'const f = "do not use wtype";',
      'const g = "wtypeish";',
      'const h = "./wtype";',
      'const i = "bin/dotool";',
      'const j = "never run dotool here";',
      'const k = `wtype${suffix}`;',
      'const l = `org.freedesktop.portal.RemoteDesktop${suffix}`;',
      'const m = "wtype=1";',
      'const n = "dotool=enabled";',
      'const o = "FOO=1 wtype=1";',
      'const p = "FOO=1 BAR=2";',
      'const q = `FOO=1 wtype${suffix}`;',
      'const r = `wtype=1 ${suffix}`;',
      'const s = `FOO=1 ${suffix}`;',
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 0);
});

test("J1 input-family literals require a complete decoded symbol and baseline by member", () => {
  const file = "kwin/src/a.ts";
  const members = ["ei_device_keyboard_key", "zwlr_virtual_pointer_manager_v1", "zwp_virtual_keyboard_v1"];
  const files = {
    [file]: [
      'const a = "ei_device\\x5fkeyboard_key\\0";',
      'const b = "zwp_virtual_keyboard\\u005fv1";',
      'const c = "zwlr_virtual_pointer_manager_v1";',
      'const d = "rei_device_keyboard_key";',
      'const e = "zwp_virtual_keyboardHelper";',
      'const f = "no zwlr_virtual_pointer_manager_v1";',
      'const g = "/tmp/ei_device_keyboard_key";',
      'const h = "ei_device_keyboard_key=1";',
      'const i = `zwp_virtual_keyboard_v1${suffix}`;',
      "",
    ].join("\n"),
  };
  const baseline = members.map((member) => entry("linux-injection", file, member));
  const result = auditFixture(files, baseline);
  assert.equal(result.ok, true, errorText(result));
  assert.deepEqual(patterns(result), members);

  const swapped = auditFixture(files, [
    entry("linux-injection", file, "ei_device_pointer_motion"),
    ...baseline.slice(1),
  ]);
  assert.equal(swapped.ok, false);
  assert.match(errorText(swapped), /new violation/);
  assert.match(errorText(swapped), /stale baseline entry/);
});

test("J1 macOS synthetic-event tokens are blocked in method and associated forms without broadening allows", () => {
  const snake = ["post_to_pid", "post_to_psn", "tap_post_event"];
  const cSymbols = ["CGEventPostToPSN", "CGEventTapPostEvent", "AXUIElementPostKeyboardEvent"];
  let result = auditFixture({
    "crates/tiler-macos/src/a.rs":
      "pub fn f() { event.post_to_pid(pid); event.post_to_psn(psn); tap.tap_post_event(event); }\n",
  });
  assert.deepEqual(patterns(result), [...snake].sort());

  result = auditFixture({
    "crates/tiler-macos/src/a.rs":
      "pub fn f() { CGEvent::post_to_pid(event, pid); CGEvent::post_to_psn(event, psn); CGEventTap::tap_post_event(tap, event); }\n",
  });
  assert.deepEqual(patterns(result), [...snake].sort());

  result = auditFixture({
    "crates/tiler-macos/src/a.rs": `pub fn f() { ${cSymbols.join("; ")}(); }\n`,
  });
  assert.deepEqual(patterns(result), [...cSymbols].sort());

  // No broadening: the existing posting and SLPS allows do not cover the
  // new tokens even in their allowlisted files.
  result = auditFixture({
    "crates/tiler-macos/src/space_switch_edges.rs":
      "pub fn f() { CGEvent::post(tap, None); event.post_to_pid(pid); }\n",
  });
  assert.deepEqual(patterns(result), ["post_to_pid"]);

  result = auditFixture({
    "crates/tiler-macos/src/ffi.rs":
      'pub fn f() { let f = resolve("SLPSPostEventRecordTo"); event.post_to_pid(pid); }\n',
  });
  assert.deepEqual(patterns(result), ["post_to_pid"]);

  for (const file of ["crates/tiler-core/src/a.rs", "crates/tiler-windows/src/a.rs", "kwin/src/a.ts"]) {
    result = auditFixture({
      [file]: "post_to_pid(); post_to_psn(); tap_post_event(); CGEventPostToPSN(); CGEventTapPostEvent(); AXUIElementPostKeyboardEvent();\n",
    });
    assert.equal(result.violations.length, 0, file);
  }

  const tokens = [...snake, ...cSymbols];
  const commentedAndQuoted = tokens.flatMap((token) => [
    `    // ${token}`,
    `    /* ${token} */`,
    `    let _ = "${token}";`,
  ]);
  const nearMisses = [
    ...tokens.flatMap((token) => [
      `${token}Ex`,
      `${token}1`,
      `My${token}`,
      `${token}$foo`,
      `${token}é`,
      `é${token}`,
      ...(token[0] >= "A" && token[0] <= "Z" ? [`${token[0].toLowerCase()}${token.slice(1)}`] : []),
    ]),
    "postToPid",
    "post_to_pid\u{1D7CE}",
    "\u{1D7CE}post_to_pid",
    "CGEventPostToPSN\u{1D7CE}",
    "\u{1D7CE}CGEventPostToPSN",
  ];
  result = auditFixture({
    "crates/tiler-macos/src/a.rs": [
      "pub fn f() {",
      ...commentedAndQuoted,
      ...nearMisses.map((token) => `    ${token}();`),
      "}",
      "",
    ].join("\n"),
  });
  assert.equal(result.violations.length, 0);
});

test("J1 family baselines are keyed by the actual matched member", () => {
  const winFile = "crates/tiler-windows/src/a.rs";
  const winContent = "pub fn f() { NtQueryVirtualMemory(); }\n";
  let result = auditFixture(
    { [winFile]: winContent },
    [entry("process-memory-injection", winFile, "NtQueryVirtualMemory", 1)],
  );
  assert.equal(result.ok, true);
  assert.deepEqual(patterns(result), ["NtQueryVirtualMemory"]);

  // Swapping in a different family member does not satisfy the baseline.
  result = auditFixture(
    { [winFile]: winContent },
    [entry("process-memory-injection", winFile, "NtAllocateVirtualMemory", 1)],
  );
  assert.equal(result.ok, false);
  assert.match(errorText(result), /new violation/);
  assert.match(errorText(result), /stale baseline entry/);

  // The wildcard label itself is not a baseline pattern.
  assert.throws(
    () =>
      auditFixture(
        { [winFile]: winContent },
        [entry("process-memory-injection", winFile, "Nt*VirtualMemory", 1)],
      ),
    /not part of rule/,
  );

  result = auditFixture(
    { [winFile]: `${winContent}pub fn g() { NtQueryVirtualMemory(); }\n` },
    [entry("process-memory-injection", winFile, "NtQueryVirtualMemory", 1)],
  );
  assert.equal(result.ok, false);
  assert.match(errorText(result), /new occurrence/);

  const linuxFile = "crates/tiler-core/src/a.rs";
  const linuxContent = "pub fn f() { XTestFakeKeyEvent(); }\n";
  result = auditFixture(
    { [linuxFile]: linuxContent },
    [entry("linux-injection", linuxFile, "XTestFakeKeyEvent", 1)],
  );
  assert.equal(result.ok, true);
  assert.deepEqual(patterns(result), ["XTestFakeKeyEvent"]);

  assert.throws(
    () => auditFixture({ [linuxFile]: linuxContent }, [entry("linux-injection", linuxFile, "XTestFake*", 1)]),
    /not part of rule/,
  );

  result = auditFixture(
    { [linuxFile]: linuxContent },
    [entry("linux-injection", linuxFile, "XTestFakeButtonEvent", 1)],
  );
  assert.equal(result.ok, false);
  assert.match(errorText(result), /new violation/);
  assert.match(errorText(result), /stale baseline entry/);
});

test("standalone CLI documents usage and returns ratchet/strict exit codes", () => {
  const file = "crates/tiler-windows/src/winarrow/sys.rs";
  const one = `pub fn f() { crate::ffi::send_key_pair(0xE8); }\n`;
  const two = `${one}pub fn g() { crate::ffi::send_key_pair(0xE8); }\n`;
  const root = makeFixture({ [file]: one });
  try {
    const baseline = makeBaseline(root, [
      entry("windows-synthetic-input", file, "send_key_pair", 1),
    ]);

    let result = spawnSync(process.execPath, [SCRIPT, "--root", root, "--baseline", baseline], {
      encoding: "utf8",
    });
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /1 baselined violation/);

    result = spawnSync(
      process.execPath,
      [SCRIPT, "--strict", "--root", root, "--baseline", baseline],
      { encoding: "utf8" },
    );
    assert.equal(result.status, 1);
    assert.match(result.stderr, /strict mode/);

    result = spawnSync(process.execPath, [SCRIPT, "--help"], { encoding: "utf8" });
    assert.equal(result.status, 0);
    assert.match(result.stdout, /Usage:/);
    assert.match(result.stdout, /shrinking ratchet/);

    result = spawnSync(process.execPath, [SCRIPT, "--unknown"], { encoding: "utf8" });
    assert.equal(result.status, 2);
    assert.match(result.stderr, /unknown argument/);

    fs.writeFileSync(path.join(root, file), two);
    result = spawnSync(process.execPath, [SCRIPT, "--root", root, "--baseline", baseline], {
      encoding: "utf8",
    });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /new occurrence/);
  } finally {
    removeFixture(root);
  }
});

