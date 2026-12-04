// scripts/check-anti-cheat.test.mjs: hermetic tests for the G1-A offline
// anti-cheat guardrail. Run with exactly:
//   node --test scripts/check-anti-cheat.test.mjs
// Every fixture is a temporary directory; no live calls or repository state.
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { audit } from "./check-anti-cheat.mjs";

const SCRIPT = fileURLToPath(new URL("./check-anti-cheat.mjs", import.meta.url));

function makeFixture(files) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "omnitiler-anti-cheat-"));
  for (const [relative, content] of Object.entries(files)) {
    const full = path.join(root, relative);
    fs.mkdirSync(path.dirname(full), { recursive: true });
    fs.writeFileSync(full, content);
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
  });
  assert.equal(result.violations[0].rule, "linux-injection");

  result = auditFixture({
    "crates/tiler-windows/src/a.rs": 'pub fn f() { let _ = "/dev/uinput"; }\n',
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "gnome/src/a.js": "disable_unredirect_for_display();\n",
  });
  assert.deepEqual(patterns(result), ["disable_unredirect_for_display"]);
});

test("future production roots are scanned automatically and absent roots are skipped", () => {
  let result = auditFixture({});
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    "crates/tiler-broker/src/a.rs": "pub fn f() { uinput(); }\n",
  });
  assert.deepEqual(patterns(result), ["uinput"]);

  result = auditFixture({
    "crates/tiler-settings/src/a.rs": "pub fn f() { ReadProcessMemory(); }\n",
  });
  assert.deepEqual(patterns(result), ["ReadProcessMemory"]);

  result = auditFixture({
    "crates/tiler-settings-ui/src/a.rs": "pub fn f() { ReadProcessMemory(); }\n",
  });
  assert.deepEqual(patterns(result), ["ReadProcessMemory"]);

  result = auditFixture({
    "crates/tiler-macos-harness/src/a.rs": "pub fn f() { CGEvent::post(tap, None); }\n",
  });
  assert.equal(result.violations.length, 0);
});

test("SendInput is allowed only inside send_key_pair in ffi/input.rs", () => {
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
  assert.deepEqual(patterns(result), ["SendInput"]);

  result = auditFixture({
    "crates/tiler-windows/src/ffi/input.rs":
      "pub fn f(vk: u16) { crate::ffi::send_key_pair(vk); }\n",
  });
  assert.deepEqual(patterns(result), ["send_key_pair"]);
});

test("ordinary prime and legacy winarrow calls are violations", () => {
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

test("OpenProcess access is query-limited, with forwarding only at known functions", () => {
  const process = "crates/tiler-windows/src/ffi/process.rs";
  const native = "crates/tiler-windows/src/native.rs";
  const wrapper =
    "pub fn open_process_with(pid: u32, access: u32) { unsafe { OpenProcess(access, 0, pid); } }\n";
  const forwarding =
    "fn open_with(pid: u32, access: u32) { ffi::open_process_with(pid, access); }\n";

  let result = auditFixture({
    [process]: wrapper,
    [native]: forwarding,
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    [process]:
      "pub fn other(pid: u32) { unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid); } }\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    [process]:
      "pub fn other(pid: u32) { unsafe { OpenProcess(windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid); } }\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    [process]:
      "pub fn open_process_with(pid: u32, access: u32) { unsafe { OpenProcess(windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE, 0, pid); } }\n",
  });
  assert.deepEqual(patterns(result), ["PROCESS_SYNCHRONIZE"]);

  result = auditFixture({
    [process]: "pub fn other(pid: u32, access: u32) { unsafe { OpenProcess(access, 0, pid); } }\n",
  });
  assert.deepEqual(patterns(result), ["OpenProcess"]);

  result = auditFixture({
    [process]: "pub fn open_process_with(pid: u32) { unsafe { OpenProcess(access, 0, pid); } }\n",
  });
  assert.deepEqual(patterns(result), ["OpenProcess"]);

  result = auditFixture({
    [process]:
      "pub fn open_process_with(pid: u32, access: u32) { fn inner(access: u32) { unsafe { OpenProcess(access, 0, pid); } } inner(access); }\n",
  });
  assert.deepEqual(patterns(result), ["OpenProcess"]);

  result = auditFixture({
    [native]: "fn open_with(pid: u32) { ffi::open_process_with(pid, access); }\n",
  });
  assert.deepEqual(patterns(result), ["open_process_with"]);

  result = auditFixture({
    "crates/tiler-windows/src/ffi/window.rs":
      "pub fn other(pid: u32) { unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid); } }\n",
  });
  assert.deepEqual(patterns(result), ["OpenProcess"]);

  result = auditFixture({
    [native]:
      "pub fn direct(pid: u32) { ffi::open_process_with(pid, PROCESS_QUERY_LIMITED_INFORMATION); }\n",
  });
  assert.equal(result.violations.length, 0);

  result = auditFixture({
    [native]: "pub fn relay(pid: u32, access: u32) { ffi::open_process_with(pid, access); }\n",
  });
  assert.deepEqual(patterns(result), ["open_process_with"]);

  result = auditFixture({
    [native]:
      "pub fn wide(pid: u32) { ffi::open_process_with(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE); }\n",
  });
  assert.deepEqual(patterns(result), ["PROCESS_SYNCHRONIZE"]);

  result = auditFixture({
    [native]:
      "pub fn wide(pid: u32) { Self::open_with(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE); }\n",
  });
  assert.deepEqual(patterns(result), ["PROCESS_TERMINATE"]);

  result = auditFixture({
    [native]: "pub fn relay(pid: u32, access: u32) { Self::open_with(pid, access); }\n",
  });
  assert.deepEqual(patterns(result), ["open_with"]);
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

