// scripts/check-anti-cheat.mjs: offline G1-A static anti-cheat guardrail.
//
// Protocol: docs/changes/gaming-verification-protocol.md section 2.1 and
// docs/decisions/gaming.md. The scan is LEXICAL, not a semantic proof: it
// strips comments, literal text and JS/TS regex literals (retaining string
// values for literal rules and scanning template substitutions as code),
// looks for the exact blocked API names at whole-token boundaries, and checks
// the narrow allowlist sites. Dynamic loading by computed names, function
// pointers, aliases, macro expansion, reassigned wrapper parameters and
// transitive call graphs are outside this guardrail.
//
// Narrow argument checks where a bare name is not enough:
// - OpenProcess: only process.rs, and only PROCESS_QUERY_LIMITED_INFORMATION
//   or the exact constant OR sets (query + synchronize, optionally
//   terminate) inside the unique innermost open_own_lifecycle. Any other
//   flag, mask, variable or wrapper is unproven, and wide flag tokens
//   (including imports and cached rights) are rejected everywhere else.
// - SetWindowsHookExW/install_ll: llhook.rs only, WH_KEYBOARD_LL only, with
//   the sole install_ll id forwarding; WH_MOUSE_LL is reported at the install
//   call, not at its import.
// - send_key_pair: every named token is classified, not only calls. Allowed:
//   the unique `fn send_key_pair` declaration in ffi/input.rs, the exact unaliased
//   canonical grouped `pub use input::{..., send_key_pair, ...}` re-export in
//   ffi/mod.rs, and the exact snapkey call (`crate::ffi::send_key_pair`, one
//   argument, inside `send_mask_pair`, with 0xE8 or the VK_MASK path whose
//   checked-in declaration is 0xE8). Imports, aliases, function items, extra
//   arguments, and other call sites are unproven and reported.
// - SendInput: every named token is classified, not only calls. Allowed:
//   the exact unaliased canonical grouped
//   `windows_sys::Win32::UI::Input::KeyboardAndMouse` import in ffi/input.rs
//   and the calls inside its unique `send_key_pair`. Imports, aliases,
//   function items, and calls elsewhere are unproven and reported.
//   This is a lexical guardrail: it does not resolve Rust names or macro
//   expansion, so only the canonical spellings above are proven forms. A
//   renamed/aliased binding is caught at its import or function-item token,
//   not reconstructed.
// - prime_foreground_key: the ordinary foreground prime was deleted (D4.1);
//   every call remains a violation, so a reintroduction fails. A retry-only
//   prime cannot be distinguished lexically, so no blanket allow exists.
//
// Production trees:
// - Rust: every workspace member whose [package.metadata.omnitiler] role is
//   product (the default), resolved as <manifest dir>/src from Cargo metadata.
//   Fixture and release-tool members, directories Cargo does not list as
//   workspace members, and absent source directories are skipped. Metadata
//   failure aborts the scan instead of guessing roots.
// - C++/TS/JS: fixed protocol roots kwin/native-effect, kwin/src, gnome/src,
//   and ts/world-client/src.
// Rust test-only files (`*_tests.rs`, `#[cfg(test)]` items, modules declared
// by `#[cfg(test)] mod name;` including `#[path]` modules) and the submodule
// directories they own are excluded. C++/TS test files are still
// production-tree files because the protocol only names the Rust test
// conventions; non-member crates such as `crates/tiler-macos-harness/` are
// outside the discovered roots.
//
// Usage: node scripts/check-anti-cheat.mjs [--strict]
//        [--root <dir>] [--baseline <file>]
//
// Default mode is a shrinking ratchet: every current violation must be in
// scripts/anti-cheat-baseline.json keyed by rule/file/pattern with its exact
// occurrence count and a backlog item. A new or duplicate occurrence, an
// unlisted violation, or a stale entry fails. --strict additionally requires
// zero violations (the 0.1 gate).
//
// No dependencies; Node built-ins only.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { classifyCrate, workspaceCrates } from "./workspace-crates.mjs";

export const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
export const DEFAULT_BASELINE_PATH = path.join(REPO_ROOT, "scripts", "anti-cheat-baseline.json");

const FAMILY_EXTENSIONS = {
  rust: [".rs"],
  cpp: [".cpp", ".cc", ".cxx", ".h", ".hh", ".hpp", ".hxx"],
  tsjs: [".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs"],
};

const STATIC_TREES = [
  { root: "kwin/native-effect", family: "cpp" },
  { root: "kwin/src", family: "tsjs" },
  { root: "gnome/src", family: "tsjs" },
  { root: "ts/world-client/src", family: "tsjs" },
];

const WINDOWS_ROOT = ["crates/tiler-windows/src"];
const MACOS_ROOT = ["crates/tiler-macos/src"];
// Linux code is every scanned tree outside the Windows- and macOS-only roots,
// so a new shared or Linux product crate is covered without a list update.
const NON_LINUX_ROOTS = [...WINDOWS_ROOT, ...MACOS_ROOT];

function id(text, extra = {}) {
  return { text, ...extra };
}

// `call` matches only call expressions (not imports/definitions/reexports).
// `literal` additionally matches a runtime string value: an exact
// C/byte-string value (after NUL termination), an absolute-path basename, an
// env assignment name, or the first word of a command for `command: true`
// executable patterns. Near-words inside ordinary prose stay unmatched.
// `literalOnly` skips code tokens; `exactLiteral` limits literal matching to
// the exact string value. `wholeIdentifier` rejects a code token touching a
// `$` or Unicode identifier continuation. A `family` regex matches a whole
// code token; the matched token text is reported and baselined as the actual
// pattern, never the wildcard label in `text`.
export const RULES = [
  {
    id: "process-memory-injection",
    summary: "process memory and code injection APIs",
    scope: { languages: ["rust", "cpp"] },
    patterns: [
      "PROCESS_VM_READ",
      "PROCESS_VM_WRITE",
      "PROCESS_VM_OPERATION",
      "PROCESS_ALL_ACCESS",
      "PROCESS_CREATE_THREAD",
      "ReadProcessMemory",
      "WriteProcessMemory",
      "VirtualAllocEx",
      "VirtualProtectEx",
      "CreateRemoteThread",
      "CreateRemoteThreadEx",
      "NtCreateThreadEx",
      "QueueUserAPC",
      "SetThreadContext",
      "LoadLibraryA",
      "LoadLibraryW",
      "LoadLibraryEx",
      "LoadLibraryExA",
      "LoadLibraryExW",
      "DetourAttach",
      "MH_CreateHook",
    ].map((text) => id(text)).concat(
      ["NtOpenProcess", "ZwOpenProcess", "OpenThread", "SuspendThread", "ResumeThread", "RtlCreateUserThread"].map(
        (text) => id(text, { wholeIdentifier: true }),
      ),
      // Family: reported and baselined by the actual matched token.
      [{ text: "Nt*VirtualMemory", family: /^Nt[A-Za-z0-9_]*VirtualMemory$/ }],
    ),
  },
  {
    id: "macos-injection",
    summary: "macOS task/memory injection, debugger, and scripting APIs",
    scope: { all: true },
    patterns: [
      "task_for_pid",
      "mach_vm_read",
      "mach_vm_write",
      "mach_vm_allocate",
      "mach_vm_protect",
      "thread_create_running",
      "ptrace",
      "NSAppleScript",
    ].map((text) => id(text)).concat([
      id("DYLD_INSERT_LIBRARIES", { literal: true }),
      id("osascript", { literal: true, command: true }),
    ]),
  },
  {
    id: "linux-injection",
    summary: "Linux ptrace/process-memory and synthetic-input tools",
    scope: { allExcept: NON_LINUX_ROOTS },
    patterns: [
      "ptrace",
      "process_vm_readv",
      "process_vm_writev",
    ].map((text) => id(text)).concat(
      // Match the bare name or an underscore-delimited ASCII suffix, never
      // a substring of a code identifier or a decoded symbol literal.
      ["ei_device", "zwp_virtual_keyboard", "zwlr_virtual_pointer"].map((prefix) => ({
        text: `${prefix}*`,
        family: new RegExp(`^${prefix}(?:_[A-Za-z0-9_]+)?$`),
        literal: true,
      })),
      // Family: reported and baselined by the actual matched token.
      [{ text: "XTestFake*", family: /^XTestFake[A-Za-z0-9_]*$/ }],
      [
        id("/dev/uinput", { literal: true }),
        id("uinput", { literal: true }),
        id("ydotool", { literal: true, command: true }),
        id("xdotool", { literal: true, command: true }),
        id("LD_PRELOAD", { literal: true }),
        // libei: exact code token plus the exact library-name string.
        id("libei", { literal: true, exactLiteral: true, wholeIdentifier: true }),
        // Portal name: only the exact literal, never a code token.
        id("org.freedesktop.portal.RemoteDesktop", { literal: true, literalOnly: true, exactLiteral: true }),
        // Executable names: literal forms only, never code identifiers.
        id("wtype", { literal: true, command: true, literalOnly: true }),
        id("dotool", { literal: true, command: true, literalOnly: true }),
      ],
    ),
  },
  {
    id: "windows-thread-attach",
    summary: "thread attachment and DLL-injecting hook procedures",
    scope: { roots: WINDOWS_ROOT },
    patterns: [
      id("AttachThreadInput", { call: true }),
      ...["WH_CALLWNDPROC", "WH_CALLWNDPROCRET", "WH_GETMESSAGE", "WH_CBT", "WH_SHELL", "WINEVENT_INCONTEXT"].map(
        (text) => id(text),
      ),
    ],
  },
  {
    id: "windows-low-level-hook",
    summary: "low-level Win32 hook installation",
    scope: { roots: WINDOWS_ROOT },
    check: "hook",
    patterns: [
      // Custom check: llhook.rs may install only WH_KEYBOARD_LL, either
      // directly or by forwarding through install_ll; install_ll itself must
      // receive WH_KEYBOARD_LL from every caller. WH_MOUSE_LL is reported at
      // its installation site, not at the import.
      { text: "SetWindowsHookExW", custom: true },
      { text: "install_ll", custom: true },
      { text: "WH_MOUSE_LL", custom: true },
      id("SetWindowsHookExA"),
    ],
  },
  {
    id: "windows-private-com",
    summary: "private ApplicationView COM cloaking",
    scope: { roots: WINDOWS_ROOT },
    patterns: [
      "IVirtualDesktopManagerInternal",
      "IApplicationViewCollection",
      "IApplicationView",
      // The protocol names the COM slot `SetCloak`; this is its Rust binding.
      "SetCloak",
      "set_cloak",
      // No production setters are needed today. Reject unproven writes,
      // including numeric or indirect cloak attributes; reads remain allowed.
      id("DwmSetWindowAttribute", { call: true }),
    ].map((text) => (typeof text === "string" ? id(text) : text)),
  },
  {
    id: "windows-synthetic-input",
    summary: "Windows synthetic input (D4.1)",
    scope: { roots: WINDOWS_ROOT },
    check: "synthetic-input",
    patterns: [
      // Token-classified, not calls-only: a named import alias or function
      // item is unproven. The custom check allows only the canonical grouped
      // import in ffi/input.rs and the native calls inside its unique
      // `send_key_pair`.
      { text: "SendInput", custom: true },
      "keybd_event",
      "mouse_event",
      // D4.1 deleted the ordinary foreground prime: every call to its name
      // remains a violation, and a retry-only variant cannot be proven
      // lexically.
      id("prime_foreground_key", { call: true }),
      // Custom check: every `send_key_pair` token is classified, not calls
      // only. Allowed: the declaration, the canonical grouped re-export in
      // ffi/mod.rs, and the exact snapkey `send_mask_pair` call.
      { text: "send_key_pair", custom: true },
    ].map((pattern) => (typeof pattern === "string" ? id(pattern) : pattern)),
  },
  {
    id: "windows-open-process",
    summary: "Windows process handle access",
    scope: { roots: WINDOWS_ROOT },
    check: "open-process",
    patterns: [
      // Custom check: direct OpenProcess only in process.rs; only the query
      // right, or the two exact own-lifecycle constant OR sets. Wide flag
      // tokens are rejected everywhere outside those constant sets.
      { text: "OpenProcess", custom: true },
      { text: "PROCESS_SYNCHRONIZE", custom: true },
      { text: "PROCESS_TERMINATE", custom: true },
    ],
  },
  {
    id: "macos-synthetic-events",
    summary: "macOS synthetic events and synthetic focus posts",
    scope: { roots: MACOS_ROOT },
    patterns: [
      id("CGEvent::post", {
        path: true,
        allow: ["crates/tiler-macos/src/space_switch_edges.rs"],
      }),
      "CGEventPost",
      "CGEventPostToPid",
      id("post_to_pid", { wholeIdentifier: true }),
      id("post_to_psn", { wholeIdentifier: true }),
      id("tap_post_event", { wholeIdentifier: true }),
      id("CGEventPostToPSN", { wholeIdentifier: true }),
      id("CGEventTapPostEvent", { wholeIdentifier: true }),
      id("AXUIElementPostKeyboardEvent", { wholeIdentifier: true }),
      id("SLPSPostEventRecordTo", {
        literal: true,
        allow: ["crates/tiler-macos/src/ffi.rs"],
      }),
    ].map((pattern) => (typeof pattern === "string" ? id(pattern) : pattern)),
  },
  {
    id: "gnome-scanout",
    summary: "GNOME direct-scanout killers",
    scope: { roots: ["gnome/src"] },
    patterns: ["disable_unredirect_for_display", "disable_unredirect"].map((text) => id(text)),
  },
];

const RULES_BY_ID = new Map(RULES.map((rule) => [rule.id, rule]));

const USAGE = `Usage: node scripts/check-anti-cheat.mjs [--strict] [--root <dir>] [--baseline <file>]

Offline G1-A static anti-cheat guardrail (lexical, not a semantic proof).

Default mode is a shrinking ratchet: every violation must be listed in the
baseline with its rule, backlog item and exact count. New/duplicate/unlisted
violations and stale entries fail. --strict requires zero violations for 0.1.
The default root is the repository; the default baseline is
scripts/anti-cheat-baseline.json. --root/--baseline exist for offline fixtures
and CI overrides.`;

class UsageError extends Error {}
class ScanError extends Error {}

function skipWhitespace(text, i) {
  while (i < text.length && /\s/.test(text[i])) i += 1;
  return i;
}

function skipBalanced(text, i, open, close) {
  let depth = 0;
  for (; i < text.length; i += 1) {
    if (text[i] === open) depth += 1;
    else if (text[i] === close) {
      depth -= 1;
      if (depth === 0) return i + 1;
    }
  }
  return text.length;
}

function blankSpan(text, start, end) {
  return text.slice(start, end).replace(/[^\n]/g, " ");
}

function lineOf(text, index) {
  let line = 1;
  for (let i = 0; i < index; i += 1) {
    if (text.charCodeAt(i) === 10) line += 1;
  }
  return line;
}

function decodeEscapes(value) {
  return value.replace(/\\(x[0-9A-Fa-f]{2}|u\{[0-9A-Fa-f]+\}|u[0-9A-Fa-f]{4}|[nrt0\\'"`])/g, (_, esc) => {
    if (esc === "n") return "\n";
    if (esc === "r") return "\r";
    if (esc === "t") return "\t";
    if (esc === "0") return "\0";
    if (esc[0] === "x") return String.fromCharCode(Number.parseInt(esc.slice(1), 16));
    if (esc[0] === "u") {
      const hex = esc[1] === "{" ? esc.slice(2, -1) : esc.slice(1);
      return String.fromCodePoint(Number.parseInt(hex, 16));
    }
    return esc;
  });
}

function stripCString(value) {
  const nul = value.indexOf("\0");
  return nul < 0 ? value : value.slice(0, nul);
}

// A literal is an exact value, an absolute path basename, a command's first
// executable word (only for executable patterns), or an env assignment
// name (only for non-executable patterns). This keeps command strings and
// NUL-terminated C/byte strings visible without matching near-words inside
// prose. Before a command word, simple whitespace-delimited `NAME=value`
// assignments are skipped (no shell/quote parsing); assignments alone never
// prove a command. A partial literal (an interpolated-template prefix)
// never proves an exact value, and its command word counts only when a
// separator inside the prefix fixes that word; otherwise the substitution
// can still extend it.
// Families with literals require a complete decoded symbol, not a path,
// command word, assignment or interpolated prefix.
// An `exactLiteral` pattern proves only the exact value above.
function literalTokenMatches(text, pattern, partial = false) {
  if (pattern.family) return !partial && pattern.family.test(text);
  if (!partial && text === pattern.text) return true;
  if (pattern.exactLiteral) return false;
  if (pattern.text.includes("/")) return false;

  if (pattern.command) {
    const words = text.trimStart().split(/\s+/);
    let index = 0;
    while (index < words.length && /^[A-Za-z_][A-Za-z0-9_]*=/.test(words[index])) index += 1;
    const command = words[index];
    if (!command) return false;
    // A partial prefix proves the command word only when a separator after
    // it is already inside the prefix.
    if (partial && index === words.length - 1) return false;
    if (command.startsWith("/") && path.posix.basename(command) === pattern.text) return true;
    return command === pattern.text;
  }

  const command = text.trimStart().split(/\s+/, 1)[0];
  if (!command) return false;
  const assignment = /^([A-Za-z_][A-Za-z0-9_]*)=/.exec(command);
  if (assignment && assignment[1] === pattern.text) return true;
  if (partial) {
    const fixed = /^\s*(\S+)\s/.exec(text)?.[1];
    if (!fixed) return false;
    return fixed.startsWith("/") && path.posix.basename(fixed) === pattern.text;
  }
  return command.startsWith("/") && path.posix.basename(command) === pattern.text;
}

// Rust raw string opener at `i`: r"..." / r#"..."# / br"..." / cr"..."#.
function matchRustRaw(text, i) {
  let j = i;
  if (text[j] === "b" || text[j] === "c") {
    j += 1;
    if (text[j] !== "r") return null;
  }
  if (text[j] !== "r") return null;
  j += 1;
  let hashes = 0;
  while (text[j] === "#") {
    hashes += 1;
    j += 1;
  }
  if (text[j] !== '"') return null;
  j += 1;
  const close = `"${"#".repeat(hashes)}`;
  const end = text.indexOf(close, j);
  if (end < 0) throw new ScanError("unterminated raw string");
  return { end: end + close.length, value: text.slice(j, end) };
}

// Rust char literal at `i`; returns null for lifetimes such as 'a or 'static.
function matchRustChar(text, i) {
  let j = i + 1;
  if (j >= text.length) return null;
  if (text[j] === "\\") {
    j += 1;
    if (text[j] === "u" && text[j + 1] === "{") {
      const close = text.indexOf("}", j + 2);
      if (close < 0) return null;
      j = close + 1;
    } else if (text[j] === "u") j += 5;
    else if (text[j] === "x") j += 3;
    else j += 1;
    if (text[j] !== "'") return null;
    return j + 1;
  }
  const cp = text.codePointAt(j);
  if (cp === undefined || cp === 10) return null;
  j += cp > 0xffff ? 2 : 1;
  if (text[j] !== "'") return null;
  return j + 1;
}

// C++ raw string at `i`: R"delim(...)delim" with optional u8/u/U/L prefix.
function matchCppRaw(text, i) {
  let j = i;
  for (const prefix of ["u8", "u", "U", "L"]) {
    if (text.startsWith(prefix, i)) {
      j = i + prefix.length;
      break;
    }
  }
  if (text[j] !== "R" || text[j + 1] !== '"') return null;
  const paren = text.indexOf("(", j + 2);
  if (paren < 0) return null;
  const delim = text.slice(j + 2, paren);
  if (/[()\\\s]/.test(delim)) return null;
  const close = `)${delim}"`;
  const end = text.indexOf(close, paren + 1);
  if (end < 0) throw new ScanError("unterminated C++ raw string");
  return { end: end + close.length, value: text.slice(paren + 1, end) };
}

function matchQuotedString(text, i, quote, allowNewline) {
  let j = i + 1;
  while (j < text.length) {
    const c = text[j];
    if (c === "\\") {
      j += 2;
      continue;
    }
    if (c === quote) return { end: j + 1, value: text.slice(i + 1, j) };
    if (c === "\n" && !allowNewline) throw new ScanError("unterminated string literal");
    j += 1;
  }
  throw new ScanError("unterminated string literal");
}

function matchCppChar(text, i) {
  let j = i + 1;
  if (j >= text.length || text[j] === "\n") return null;
  if (text[j] === "\\") {
    j += 2;
    if (text[j] === "\n") return null;
  } else {
    j += 1;
  }
  if (text[j] !== "'") return null;
  return j + 1;
}

const JS_REGEX_PRECEDING_WORDS = new Set([
  "await",
  "case",
  "delete",
  "do",
  "else",
  "in",
  "instanceof",
  "new",
  "of",
  "return",
  "throw",
  "typeof",
  "void",
  "yield",
]);

const JS_CONTROL_HEADER_WORDS = new Set(["catch", "for", "if", "switch", "while", "with"]);

function isJsIdentifierStart(c) {
  return c !== undefined && /[A-Za-z_$]/.test(c);
}

function isJsIdentifierPart(c) {
  return c !== undefined && /[A-Za-z0-9_$]/.test(c);
}

function jsTokenAllowsRegex(previous) {
  if (!previous) return true;
  if (
    previous.kind === "value" ||
    previous.kind === "number" ||
    previous.kind === "paren"
  ) {
    return false;
  }
  if (previous.kind === "word") return JS_REGEX_PRECEDING_WORDS.has(previous.text);
  return true;
}

// JS/TS regex literal beginning at `start`; null when it is not closed on the
// same line, in which case the slash is left as ordinary code.
function matchJsRegex(text, start) {
  let i = start + 1;
  let inClass = false;
  while (i < text.length) {
    const c = text[i];
    if (c === "\\") {
      i += 2;
      continue;
    }
    if (c === "\n" || c === "\r") return null;
    if (c === "[") inClass = true;
    else if (c === "]") inClass = false;
    else if (c === "/" && !inClass) {
      i += 1;
      while (i < text.length && /[A-Za-z]/.test(text[i])) i += 1;
      return { end: i };
    }
    i += 1;
  }
  return null;
}

// Mask a backtick template while leaving ${...} expressions as code, so calls
// and literals inside substitutions are scanned. Nested templates recurse.
function maskJsTemplate(text, start, literals) {
  const pieces = [];
  let chunkStart = start;
  let i = start + 1;
  let hasSubstitution = false;
  while (i < text.length) {
    const c = text[i];
    if (c === "\\") {
      i += 2;
      continue;
    }
    if (c === "`") {
      pieces.push(blankSpan(text, chunkStart, i + 1));
      if (!hasSubstitution) {
        // Only a template with no substitution is one exact runtime string.
        literals.push({ start, end: i + 1, value: text.slice(start + 1, i) });
      }
      return { end: i + 1, masked: pieces.join("") };
    }
    if (c === "$" && text[i + 1] === "{") {
      if (!hasSubstitution) {
        // The static prefix is not the whole runtime string, but a completed
        // command or env-assignment word in it is still decisive.
        const prefix = text.slice(start + 1, i);
        if (prefix.length > 0) {
          literals.push({ start, end: i, value: prefix, partial: true });
        }
      }
      hasSubstitution = true;
      pieces.push(blankSpan(text, chunkStart, i));
      pieces.push(text.slice(i, i + 2));
      const expression = lexJsCode(text, i + 2, true, literals);
      pieces.push(expression.code);
      pieces.push("}");
      i = expression.end + 1;
      chunkStart = i;
      continue;
    }
    i += 1;
  }
  throw new ScanError("unterminated template literal");
}

// Mask comments, strings, templates and regex literals in JS/TS code while
// preserving offsets. In substitution mode it stops at the balancing `}`.
function lexJsCode(text, start, stopAtClosingBrace, literals) {
  const pieces = [];
  let last = start;
  let i = start;
  let braces = 0;
  let previous = null;
  const parenContexts = [];
  const braceContexts = [];
  // Top-level code starts in statement position; a template substitution
  // starts in expression position.
  let atStatementStart = !stopAtClosingBrace;
  let pendingFunctionDeclaration = null;
  let pendingClass = null;
  // `export default` can be followed by an object expression or by a
  // function/class declaration; only the latter makes the following body a
  // statement block.
  let defaultExport = false;

  const blankTo = (end) => {
    pieces.push(text.slice(last, i));
    pieces.push(blankSpan(text, i, end));
    last = end;
    i = end;
  };

  while (i < text.length) {
    const c = text[i];
    const next = text[i + 1];

    if (c === "/" && next === "/") {
      const newline = text.indexOf("\n", i + 2);
      blankTo(newline < 0 ? text.length : newline);
      continue;
    }

    if (c === "/" && next === "*") {
      const close = text.indexOf("*/", i + 2);
      if (close < 0) throw new ScanError("unterminated block comment");
      blankTo(close + 2);
      continue;
    }

    if (c === '"' || c === "'") {
      const start = i;
      const value = matchQuotedString(text, i, c, false);
      blankTo(value.end);
      literals.push({ start, end: value.end, value: value.value });
      previous = { kind: "value" };
      atStatementStart = false;
      defaultExport = false;
      continue;
    }

    if (c === "`") {
      const value = maskJsTemplate(text, i, literals);
      pieces.push(text.slice(last, i));
      pieces.push(value.masked);
      last = value.end;
      i = value.end;
      previous = { kind: "value" };
      atStatementStart = false;
      defaultExport = false;
      continue;
    }

    // `</` is a JSX closing tag, not a regex; division after a value-like
    // token also stays code so identifiers in it remain scannable.
    const previousIsLessThan =
      previous !== null && previous.kind === "punct" && previous.text === "<";
    if (c === "/" && !previousIsLessThan && jsTokenAllowsRegex(previous)) {
      const regex = matchJsRegex(text, i);
      if (regex) {
        blankTo(regex.end);
        previous = { kind: "value" };
        atStatementStart = false;
        defaultExport = false;
        continue;
      }
    }

    if (stopAtClosingBrace) {
      if (c === "{") braces += 1;
      else if (c === "}") {
        if (braces === 0) {
          pieces.push(text.slice(last, i));
          return { code: pieces.join(""), end: i };
        }
        braces -= 1;
      }
    }

    if (/\s/.test(c)) {
      i += 1;
      continue;
    }

    if (isJsIdentifierStart(c)) {
      let j = i + 1;
      while (j < text.length && isJsIdentifierPart(text[j])) j += 1;
      const word = text.slice(i, j);
      if (word === "function") {
        // Remember only declaration position so the body after `)` closes as a
        // statement block; an expression body already keeps division context.
        pendingFunctionDeclaration = atStatementStart || defaultExport ? true : null;
        atStatementStart = false;
        defaultExport = false;
      } else if (word === "class") {
        pendingClass =
          atStatementStart || defaultExport ? { parenDepth: parenContexts.length } : null;
        atStatementStart = false;
        defaultExport = false;
      } else if (
        word === "catch" ||
        word === "else" ||
        word === "do" ||
        word === "try" ||
        word === "finally"
      ) {
        atStatementStart = true;
        defaultExport = false;
      } else if (word === "export") {
        // A named export keeps the declaration context so a following
        // function/class body still opens as a statement block.
        defaultExport = false;
      } else if (word === "default") {
        defaultExport = atStatementStart;
        atStatementStart = false;
      } else if (word !== "async") {
        atStatementStart = false;
        defaultExport = false;
      }
      previous = { kind: "word", text: word };
      i = j;
      continue;
    }

    if (/[0-9]/.test(c) || (c === "." && /[0-9]/.test(next ?? ""))) {
      let j = i + 1;
      while (j < text.length && /[0-9A-Za-z_.]/.test(text[j])) j += 1;
      previous = { kind: "number" };
      atStatementStart = false;
      defaultExport = false;
      i = j;
      continue;
    }

    if ((c === "+" && next === "+") || (c === "-" && next === "-")) {
      previous = { kind: "value" };
      atStatementStart = false;
      defaultExport = false;
      i += 2;
      continue;
    }

    if (c === "=" && next === ">") {
      atStatementStart = true;
      defaultExport = false;
      previous = { kind: "punct", text: "=>" };
      i += 2;
      continue;
    }

    if (c === "(") {
      parenContexts.push({
        control:
          previous !== null && previous.kind === "word" && JS_CONTROL_HEADER_WORDS.has(previous.text),
        functionDeclaration: pendingFunctionDeclaration,
      });
      pendingFunctionDeclaration = null;
      atStatementStart = false;
      defaultExport = false;
      previous = { kind: "punct", text: c };
      i += 1;
      continue;
    }

    if (c === ")") {
      // A regex can start a statement after `if (...)`, `while (...)`, etc.
      // A plain `)` can instead precede a function/method body, whose contents
      // are statements even though the body itself is a value.
      const context = parenContexts.pop();
      const controlHeader = context !== undefined && context.control === true;
      atStatementStart = controlHeader;
      defaultExport = false;
      previous = controlHeader
        ? { kind: "control" }
        : { kind: "paren", declaration: context?.functionDeclaration === true };
      i += 1;
      continue;
    }

    if (c === "]") {
      previous = { kind: "value" };
      atStatementStart = false;
      defaultExport = false;
      i += 1;
      continue;
    }

    if (c === "}") {
      // The brace context decides both what follows the close and whether the
      // body just scanned was statement context.
      const context = braceContexts.pop();
      const closeAsStatement = context?.closeAsStatement === true;
      previous = closeAsStatement ? { kind: "control" } : { kind: "value" };
      atStatementStart = closeAsStatement;
      defaultExport = false;
      // A reserved word used as an export or property name must not leak a
      // pending declaration into later unrelated code.
      pendingFunctionDeclaration = null;
      if (pendingClass !== null && parenContexts.length <= pendingClass.parenDepth) {
        pendingClass = null;
      }
      i += 1;
      continue;
    }

    if (c === "{") {
      defaultExport = false;
      let context;
      if (pendingClass !== null && parenContexts.length === pendingClass.parenDepth) {
        // A class declaration body is a statement close but declaration-like
        // contents; an expression class body already falls through as an object.
        context = { insideStatement: true, closeAsStatement: true };
        pendingClass = null;
      } else if (previous !== null && previous.kind === "paren") {
        // Function/method bodies are statements inside and a value after close;
        // only a function declaration body closes as a statement.
        context = {
          insideStatement: true,
          closeAsStatement: previous.declaration === true,
        };
      } else if (previous !== null && previous.kind === "punct" && previous.text === "=>") {
        // Arrow bodies are statement context inside but remain a value after.
        context = { insideStatement: true, closeAsStatement: false };
      } else if (atStatementStart) {
        context = { insideStatement: true, closeAsStatement: true };
      } else {
        context = { insideStatement: false, closeAsStatement: false };
      }
      braceContexts.push(context);
      atStatementStart = context.insideStatement;
      previous = { kind: "punct", text: c };
      i += 1;
      continue;
    }

    atStatementStart = c === ";";
    defaultExport = false;
    if (c === "=" || c === ";") {
      pendingFunctionDeclaration = null;
      pendingClass = null;
    }
    previous = { kind: "punct", text: c };
    i += 1;
  }

  if (stopAtClosingBrace) throw new ScanError("unterminated template substitution");
  pieces.push(text.slice(last, text.length));
  return { code: pieces.join(""), end: text.length };
}

// Returns masked code with identical offsets and the exact string literals.
function lexSource(text, family) {
  if (family === "tsjs") {
    const literals = [];
    const { code } = lexJsCode(text, 0, false, literals);
    return { code, literals };
  }

  const pieces = [];
  const literals = [];
  let last = 0;

  const blank = (start, end) => {
    pieces.push(text.slice(last, start));
    pieces.push(blankSpan(text, start, end));
    last = end;
  };

  let i = 0;
  while (i < text.length) {
    const c = text[i];
    const next = text[i + 1];

    if (c === "/" && next === "/") {
      const newline = text.indexOf("\n", i + 2);
      const end = newline < 0 ? text.length : newline;
      blank(i, end);
      i = end;
      continue;
    }

    if (c === "/" && next === "*") {
      let depth = 1;
      let j = i + 2;
      while (j < text.length && depth > 0) {
        if (family === "rust" && text[j] === "/" && text[j + 1] === "*") {
          depth += 1;
          j += 2;
        } else if (text[j] === "*" && text[j + 1] === "/") {
          depth -= 1;
          j += 2;
        } else {
          j += 1;
        }
      }
      if (depth !== 0) throw new ScanError("unterminated block comment");
      blank(i, j);
      i = j;
      continue;
    }

    if (family === "rust") {
      const raw = matchRustRaw(text, i);
      if (raw) {
        blank(i, raw.end);
        literals.push({ start: i, end: raw.end, value: raw.value });
        i = raw.end;
        continue;
      }
      if (c === '"') {
        const value = matchQuotedString(text, i, '"', true);
        blank(i, value.end);
        literals.push({ start: i, end: value.end, value: value.value });
        i = value.end;
        continue;
      }
      if (c === "'") {
        const end = matchRustChar(text, i);
        if (end !== null) {
          blank(i, end);
          i = end;
          continue;
        }
      }
    } else if (family === "cpp") {
      const raw = matchCppRaw(text, i);
      if (raw) {
        blank(i, raw.end);
        literals.push({ start: i, end: raw.end, value: raw.value });
        i = raw.end;
        continue;
      }
      if (c === '"') {
        const value = matchQuotedString(text, i, '"', false);
        blank(i, value.end);
        literals.push({ start: i, end: value.end, value: value.value });
        i = value.end;
        continue;
      }
      if (c === "'") {
        const end = matchCppChar(text, i);
        if (end !== null) {
          blank(i, end);
          i = end;
          continue;
        }
      }
    }

    i += 1;
  }

  pieces.push(text.slice(last));
  return { code: pieces.join(""), literals };
}

function splitTopLevel(text, separator) {
  const parts = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < text.length; i += 1) {
    const c = text[i];
    if (c === "(" || c === "[" || c === "{") depth += 1;
    else if (c === ")" || c === "]" || c === "}") depth -= 1;
    else if (c === separator && depth === 0) {
      parts.push(text.slice(start, i));
      start = i + 1;
    }
  }
  parts.push(text.slice(start));
  return parts;
}

function parseCfgPredicate(text) {
  const s = text.trim();
  const match = /^([A-Za-z_][A-Za-z0-9_]*)\s*/.exec(s);
  if (!match) return null;
  const name = match[1];
  const rest = s.slice(match[0].length).trim();
  if (rest.startsWith("(") && rest.endsWith(")")) {
    const args = splitTopLevel(rest.slice(1, -1), ",").map(parseCfgPredicate);
    return { kind: "call", name, args };
  }
  if (rest.startsWith("=") || rest === "") return { kind: "key", name };
  return null;
}

function isTestOnlyPredicate(predicate) {
  if (!predicate) return false;
  if (predicate.kind === "key") return predicate.name === "test";
  if (predicate.name === "all") return predicate.args.some(isTestOnlyPredicate);
  if (predicate.name === "any") return predicate.args.length > 0 && predicate.args.every(isTestOnlyPredicate);
  return false;
}

function cfgPredicate(attributeBody) {
  const body = attributeBody.trim();
  const match = /^cfg\s*\(/.exec(body);
  if (!match) return null;
  const open = body.indexOf("(", match.index);
  if (open < 0) return null;
  const close = skipBalanced(body, open, "(", ")");
  if (close !== body.length) return null;
  return parseCfgPredicate(body.slice(open + 1, close - 1));
}

function parseAttribute(code, i) {
  let j = skipWhitespace(code, i + 1);
  if (code[j] === "!") j = skipWhitespace(code, j + 1);
  if (code[j] !== "[") return null;
  const end = skipBalanced(code, j, "[", "]");
  return { body: code.slice(j + 1, end - 1), end };
}

function skipItem(code, start) {
  let i = start;
  for (;;) {
    i = skipWhitespace(code, i);
    if (code[i] !== "#") break;
    let j = skipWhitespace(code, i + 1);
    if (code[j] === "[") {
      i = skipBalanced(code, j, "[", "]");
      continue;
    }
    break;
  }

  // Track generic `<...>` lists and `where` predicates so their commas do not
  // end the item early. After a top-level `=`, `<` is a comparison in the
  // item's value expression, so angle tracking stays off to avoid swallowing
  // following production items.
  let parens = 0;
  let brackets = 0;
  let angles = 0;
  let expression = false;
  let whereClause = false;
  for (; i < code.length; i += 1) {
    const c = code[i];
    if (c === "(") {
      parens += 1;
      continue;
    }
    if (c === ")") {
      parens = Math.max(0, parens - 1);
      continue;
    }
    if (c === "[") {
      brackets += 1;
      continue;
    }
    if (c === "]") {
      brackets = Math.max(0, brackets - 1);
      continue;
    }
    if (parens !== 0 || brackets !== 0) continue;

    if (c === "{") {
      if (angles > 0) {
        // A brace inside const generic arguments is not the item body.
        i = skipBalanced(code, i, "{", "}") - 1;
        continue;
      }
      return skipBalanced(code, i, "{", "}");
    }
    if (c === ";") return i + 1;
    if (c === "," && angles === 0 && !whereClause) return i + 1;

    if (c === "=" && angles === 0) {
      // A const/static/type value is an expression; `<` there is comparison.
      expression = true;
      continue;
    }
    if (!expression && c === "<" && (code[i + 1] === "<" || code[i + 1] === "=")) {
      // Shift and comparison operators in const generic defaults are not
      // generic openers; counting them could swallow the following item.
      i += 1;
      continue;
    }
    if (c === "<" && !expression) {
      angles += 1;
      continue;
    }
    if (c === ">" && angles > 0) {
      const previous = code[i - 1];
      if (previous !== "-" && previous !== "=") angles -= 1;
      continue;
    }
    if (
      !expression &&
      angles === 0 &&
      !whereClause &&
      code.startsWith("where", i) &&
      !/[A-Za-z0-9_]/.test(code[i - 1] ?? "") &&
      !/[A-Za-z0-9_]/.test(code[i + 5] ?? "")
    ) {
      whereClause = true;
    }
  }
  return code.length;
}

function findTestItems(code, rawText) {
  const spans = [];
  const modules = [];
  let i = 0;
  while (i < code.length) {
    if (code[i] !== "#") {
      i += 1;
      continue;
    }
    // Collect the contiguous outer-attribute run, so `#[path]` may appear
    // before or after `#[cfg(test)]` and still belongs to the same item.
    const attributes = [];
    let cursor = i;
    while (code[cursor] === "#") {
      const attribute = parseAttribute(code, cursor);
      if (!attribute) break;
      attributes.push({
        start: cursor,
        end: attribute.end,
        body: attribute.body,
        inner: code[skipWhitespace(code, cursor + 1)] === "!",
      });
      cursor = skipWhitespace(code, attribute.end);
    }
    if (attributes.length === 0) {
      i += 1;
      continue;
    }
    const isTestItem = attributes.some(
      (attribute) => !attribute.inner && isTestOnlyPredicate(cfgPredicate(attribute.body)),
    );
    if (!isTestItem) {
      i = cursor;
      continue;
    }
    const last = attributes[attributes.length - 1];
    const end = skipItem(code, last.end);
    spans.push({ start: attributes[0].start, end });
    const item = code.slice(last.end, end);
    const rawItem = rawText.slice(attributes[0].start, end);
    const module = /^\s*(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;/s.exec(item);
    if (module) {
      const pathAttribute = /#\s*\[\s*path\s*=\s*"([^"\\]*(?:\\.[^"\\]*)*)"\s*\]/.exec(rawItem);
      modules.push({
        name: module[1],
        path: pathAttribute ? decodeEscapes(pathAttribute[1]).replace(/\\/g, "/") : null,
      });
    }
    i = end;
  }
  return { spans, modules };
}

function hasFileLevelTest(code) {
  let i = skipWhitespace(code, 0);
  while (code[i] === "#" && code[i + 1] === "!") {
    const attribute = parseAttribute(code, i + 1);
    if (!attribute) return false;
    if (isTestOnlyPredicate(cfgPredicate(attribute.body))) return true;
    i = skipWhitespace(code, attribute.end);
  }
  return false;
}

function blankSpans(code, spans) {
  if (spans.length === 0) return code;
  const sorted = [...spans].sort((a, b) => a.start - b.start);
  const merged = [];
  for (const span of sorted) {
    const previous = merged[merged.length - 1];
    if (previous && span.start <= previous.end) previous.end = Math.max(previous.end, span.end);
    else merged.push({ ...span });
  }
  const pieces = [];
  let last = 0;
  for (const span of merged) {
    pieces.push(code.slice(last, span.start));
    pieces.push(blankSpan(code, span.start, span.end));
    last = span.end;
  }
  pieces.push(code.slice(last));
  return pieces.join("");
}

function relPath(root, file) {
  return path.relative(root, file).split(path.sep).join("/");
}

// Rust production roots are the src directories of product workspace members.
// Fixture and release-tool members are intentionally outside the scan, and a
// member manifest outside `root` is refused rather than guessed. Discovery
// errors abort the scan; there is no hand-maintained fallback.
function workspaceRustTrees(root) {
  try {
    // Cargo may canonicalize manifest paths (notably through tmp symlinks on
    // macOS); compare canonical directories so a valid member is not mistaken
    // for an escape, while a real escape is still refused.
    const realRoot = fs.realpathSync(root);
    return workspaceCrates(root)
      .filter((pkg) => classifyCrate(pkg).role === "product")
      .map((pkg) => {
        const manifestDir = fs.realpathSync(path.dirname(pkg.manifest_path));
        const sourceDir = path.join(manifestDir, "src");
        const rel = relPath(realRoot, sourceDir);
        if (
          rel === ".." ||
          rel.startsWith("../") ||
          path.posix.isAbsolute(rel) ||
          /^[A-Za-z]:\//.test(rel)
        ) {
          throw new ScanError(
            `workspace member ${pkg.name} source tree ${sourceDir} is outside ${root}`,
          );
        }
        return { root: rel, family: "rust" };
      });
  } catch (error) {
    if (error instanceof ScanError) throw error;
    throw new ScanError(`cannot discover workspace members: ${error.message}`);
  }
}

function walkFiles(dir, out) {
  let entries;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true });
  } catch (error) {
    throw new ScanError(`cannot read source tree ${dir}: ${error.message}`);
  }
  entries.sort((a, b) => a.name.localeCompare(b.name));
  for (const entry of entries) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walkFiles(full, out);
    else if (entry.isFile()) out.push(full);
    else if (entry.isSymbolicLink()) throw new ScanError(`cannot audit symbolic link ${full}`);
  }
}

function prepareFile(root, file, family) {
  const rel = relPath(root, file);
  let text;
  try {
    text = fs.readFileSync(file, "utf8");
  } catch (error) {
    throw new ScanError(`cannot read ${rel}: ${error.message}`);
  }
  let { code, literals } = (() => {
    try {
      return lexSource(text, family);
    } catch (error) {
      if (error instanceof ScanError) throw new ScanError(`${rel}: ${error.message}`);
      throw error;
    }
  })();
  let testOnly = false;
  let moduleTargets = [];

  if (family === "rust") {
    testOnly = hasFileLevelTest(code);
    if (!testOnly) {
      const { spans, modules } = findTestItems(code, text);
      if (spans.length > 0) {
        code = blankSpans(code, spans);
        literals = literals.filter(
          (literal) => !spans.some((span) => literal.start >= span.start && literal.start < span.end),
        );
      }
      const dir = path.posix.dirname(rel);
      moduleTargets = modules.flatMap((module) => {
        if (module.path) {
          return [path.posix.normalize(path.posix.join(dir === "." ? "" : dir, module.path))];
        }
        const child = path.posix.join(dir === "." ? "" : dir, module.name);
        return [`${child}.rs`, `${child}/mod.rs`];
      });
    }
  }

  return { rel, family, code, literals, testOnly, moduleTargets };
}

function treeInScope(tree, scope) {
  if (scope.all) return true;
  if (scope.allExcept) return !scope.allExcept.includes(tree.root);
  if (scope.languages) return scope.languages.includes(tree.family);
  if (scope.roots) {
    return scope.roots.some((prefix) =>
      prefix.endsWith("/") ? tree.root.startsWith(prefix) : tree.root === prefix,
    );
  }
  return false;
}

function tokensOf(code) {
  return [...code.matchAll(/[A-Za-z_$][A-Za-z0-9_$]*/g)].map((match) => ({
    text: match[0],
    start: match.index,
    end: match.index + match[0].length,
  }));
}

const IDENTIFIER_CONTINUATION = /[$_\p{ID_Continue}\u200C\u200D]/u;

function isIdentifierContinuationAt(code, index) {
  if (index < 0 || index >= code.length) return false;
  return IDENTIFIER_CONTINUATION.test(String.fromCodePoint(code.codePointAt(index)));
}

// tokensOf is ASCII/`$` based, so a token can still touch a Unicode
// identifier continuation; whole-identifier checks reject those neighbours.
function hasWholeIdentifierBoundaries(code, start, end) {
  let before = start - 1;
  // A preceding astral character ends in a low surrogate; step to its start.
  if (before >= 1) {
    const unit = code.charCodeAt(before);
    if (unit >= 0xdc00 && unit <= 0xdfff) before -= 1;
  }
  return !isIdentifierContinuationAt(code, before) && !isIdentifierContinuationAt(code, end);
}

function isCallToken(code, tokens, index) {
  const token = tokens[index];
  const next = skipWhitespace(code, token.end);
  if (code[next] !== "(") return false;
  const previous = tokens[index - 1];
  return !previous || previous.text !== "fn";
}

function findFunctionSpans(code, tokens) {
  const spans = [];
  for (let i = 0; i < tokens.length; i += 1) {
    if (tokens[i].text !== "fn") continue;
    const name = tokens[i + 1];
    if (!name) continue;
    let j = name.end;
    let parens = 0;
    let brackets = 0;
    for (; j < code.length; j += 1) {
      const c = code[j];
      if (c === "(") parens += 1;
      else if (c === ")") parens = Math.max(0, parens - 1);
      else if (c === "[") brackets += 1;
      else if (c === "]") brackets = Math.max(0, brackets - 1);
      else if (parens === 0 && brackets === 0 && c === "{") {
        spans.push({ name: name.text, start: name.start, end: skipBalanced(code, j, "{", "}") });
        break;
      } else if (parens === 0 && brackets === 0 && c === ";") {
        spans.push({ name: name.text, start: name.start, end: j + 1 });
        break;
      }
    }
  }
  return spans;
}

function inFunction(spans, occurrence) {
  return spans.some(
    (span) => occurrence.start >= span.start && occurrence.end <= span.end,
  );
}

function stripOuterParens(text) {
  let value = text.trim();
  for (;;) {
    if (!value.startsWith("(") || !value.endsWith(")")) return value;
    if (skipBalanced(value, 0, "(", ")") !== value.length) return value;
    value = value.slice(1, -1).trim();
  }
}

// Every top-level argument of the call at `tokens[index]`, with its masked
// source span. Real string/comment content is already blank, so commas inside
// strings cannot split arguments.
function callArguments(code, tokens, index) {
  const open = skipWhitespace(code, tokens[index].end);
  if (code[open] !== "(") return null;
  const end = skipBalanced(code, open, "(", ")");
  const parts = splitTopLevel(code.slice(open + 1, end - 1), ",");
  const args = [];
  let offset = open + 1;
  for (const part of parts) {
    const match = /\S(?:[\s\S]*\S)?/.exec(part);
    if (match) {
      args.push({
        text: match[0],
        start: offset + match.index,
        end: offset + match.index + match[0].length,
      });
    }
    offset += part.length + 1;
  }
  return args;
}

function uniqueFunctionEnclosing(spans, name, occurrence) {
  const named = spans.filter((span) => span.name === name);
  if (named.length !== 1) return null;
  const containing = spans.filter(
    (span) => occurrence.start >= span.start && occurrence.end <= span.end,
  );
  if (containing.length === 0) return null;
  const innermost = containing.reduce((candidate, span) =>
    span.end - span.start < candidate.end - candidate.start ? span : candidate,
  );
  return innermost.name === name ? innermost : null;
}

function functionHasParameter(code, span, name) {
  const head = code.slice(span.start, span.end);
  const open = head.indexOf("(");
  if (open < 0) return false;
  const close = skipBalanced(head, open, "(", ")");
  const parameters = head.slice(open + 1, close - 1);
  return new RegExp(`(?:^|,)\\s*(?:mut\\s+)?${name}\\s*:`).test(parameters);
}

function isConstantExpression(text, name) {
  const compact = stripOuterParens(text).replace(/\s+/g, "");
  return new RegExp(
    `^(?:[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)*::)?${name}$`,
  ).test(compact);
}

function isQueryLimitedAccess(text) {
  return isConstantExpression(text, "PROCESS_QUERY_LIMITED_INFORMATION");
}

function hasSnapkeyE8Mask(file) {
  if (!file || file.testOnly) return false;
  const declarations = [...file.code.matchAll(/\bconst\s+VK_MASK\s*:\s*([^;]+);/g)];
  return declarations.length === 1 && /^(?:u16|u32|i32)\s*=\s*0x[eE]8\s*$/.test(declarations[0][1]);
}

// The production wrapper is the only `SendInput` owner; calls must name the
// crate's ffi module path so a same-named local function or an aliased module
// named `ffi` never inherits the allow.
function isFfiWrapperCall(code, tokens, index) {
  const ffiToken = tokens[index - 1];
  if (!ffiToken || ffiToken.text !== "ffi") return false;
  if (!/^::\s*$/.test(code.slice(ffiToken.end, tokens[index].start))) return false;
  const prefix = tokens[index - 2];
  return (
    prefix !== undefined &&
    prefix.text === "crate" &&
    /^::\s*$/.test(code.slice(prefix.end, ffiToken.start))
  );
}

function isFunctionNameToken(tokens, index) {
  return tokens[index - 1]?.text === "fn";
}

// The only permitted grouped imports are fixed spellings in fixed files:
// a plain `use windows_sys::…::{…};` in ffi/input.rs for SendInput and a
// `pub use input::{…};` in ffi/mod.rs for send_key_pair. Match that statement,
// then require the token to be the exact unaliased comma-delimited item inside
// its brace range. Lexical only: no use-tree parsing or name resolution.
function isCanonicalGroupedUseItem(code, rel, occurrence, name) {
  let match;
  if (rel === FFI_INPUT_FILE && name === "SendInput") {
    match =
      /^[ \t]*(pub(?:\([^)]*\))?\s+)?use windows_sys::Win32::UI::Input::KeyboardAndMouse::\{/m.exec(
        code,
      );
    if (!match || match[1]) return false;
  } else if (rel === FFI_MOD_FILE && name === "send_key_pair") {
    match = /^[ \t]*pub use input::\{/m.exec(code);
    if (!match) return false;
  } else {
    return false;
  }
  const open = match.index + match[0].length - 1;
  const close = skipBalanced(code, open, "{", "}");
  if (occurrence.start <= open || occurrence.end >= close) return false;
  let offset = open + 1;
  for (const part of splitTopLevel(code.slice(open + 1, close - 1), ",")) {
    const end = offset + part.length;
    if (occurrence.start >= offset && occurrence.end <= end) return part.trim() === name;
    offset = end + 1;
  }
  return false;
}

// The snapkey wrapper may pass only the literal E8 mask or the VK_MASK path
// whose checked-in declaration is 0xE8.
function isSnapkeyMaskArgument(text, maskIsE8) {
  const compact = stripOuterParens(text).replace(/\s+/g, "");
  if (/^0[xX][eE]8(?:(?:as)?(?:u16|u32|i32))?$/.test(compact)) return true;
  return maskIsE8 && /^super::VK_MASK(?:as(?:u16|u32|i32))?$/.test(compact);
}

function tokenWithin(tokens, argument, text) {
  return (
    tokens.find(
      (token) =>
        token.start >= argument.start &&
        token.end <= argument.end &&
        token.text === text,
    ) ?? null
  );
}

const PROCESS_FILE = "crates/tiler-windows/src/ffi/process.rs";
const LLHOOK_FILE = "crates/tiler-windows/src/ffi/llhook.rs";
const FFI_INPUT_FILE = "crates/tiler-windows/src/ffi/input.rs";
const FFI_MOD_FILE = "crates/tiler-windows/src/ffi/mod.rs";
const SNAPKEY_SYS_FILE = "crates/tiler-windows/src/snapkey/sys/mod.rs";

const QUERY_LIMITED_FLAG = "PROCESS_QUERY_LIMITED_INFORMATION";
const WIDE_ACCESS_FLAGS = ["PROCESS_SYNCHRONIZE", "PROCESS_TERMINATE"];

// The only non-query OpenProcess argument: an exact OR set of the query
// right plus the wide rights an own-process lifecycle needs. Set order does
// not matter; duplicates and any additional operand do.
function isOwnLifecycleAccess(text) {
  const compact = stripOuterParens(text).replace(/\s+/g, "");
  const parts = compact.split("|");
  if (parts.length < 2 || parts.length > 3) return false;
  const flags = new Set();
  for (const part of parts) {
    const flag = [QUERY_LIMITED_FLAG, ...WIDE_ACCESS_FLAGS].find((name) =>
      isConstantExpression(part, name),
    );
    if (!flag || flags.has(flag)) return false;
    flags.add(flag);
  }
  return flags.has(QUERY_LIMITED_FLAG) && flags.has("PROCESS_SYNCHRONIZE");
}

function openProcessViolations({ code, rel }) {
  const tokens = tokensOf(code);
  const functionSpans = findFunctionSpans(code, tokens);
  const found = [];
  // Wide first-argument spans accepted by the unique open_own_lifecycle;
  // every wide token outside them is a violation, including imports, cached
  // rights, other arguments, and other functions or files.
  const ownLifecycleAccesses = [];
  for (let i = 0; i < tokens.length; i += 1) {
    if (tokens[i].text !== "OpenProcess" || !isCallToken(code, tokens, i)) continue;
    const occurrence = { start: tokens[i].start, end: tokens[i].end };
    // Declared allowlist: direct OpenProcess lives only in process.rs.
    if (rel !== PROCESS_FILE) {
      found.push({ pattern: "OpenProcess", ...occurrence });
      continue;
    }
    const args = callArguments(code, tokens, i);
    const argument = args && args[0];
    if (!argument) {
      found.push({ pattern: "OpenProcess", ...occurrence });
      continue;
    }
    // The ordinary foreign-process open is hardcoded query-limited.
    if (isQueryLimitedAccess(argument.text)) continue;
    // Privileged access is only the two exact constant sets, inside the
    // unique innermost open_own_lifecycle. Nested or ambiguous names and
    // forwarded/variable rights stay unproven.
    const inOwnLifecycle =
      uniqueFunctionEnclosing(functionSpans, "open_own_lifecycle", occurrence) !== null;
    if (inOwnLifecycle && isOwnLifecycleAccess(argument.text)) {
      ownLifecycleAccesses.push(argument);
      continue;
    }
    found.push({ pattern: "OpenProcess", ...occurrence });
  }
  for (const token of tokens) {
    if (!WIDE_ACCESS_FLAGS.includes(token.text)) continue;
    const approved = ownLifecycleAccesses.some(
      (argument) => token.start >= argument.start && token.end <= argument.end,
    );
    if (!approved) found.push({ pattern: token.text, start: token.start, end: token.end });
  }
  return found;
}

function hookViolations({ code, rel }) {
  const tokens = tokensOf(code);
  const functionSpans = findFunctionSpans(code, tokens);
  const found = [];
  for (let i = 0; i < tokens.length; i += 1) {
    const name = tokens[i].text;
    if (name !== "install_ll" && name !== "SetWindowsHookExW") continue;
    if (!isCallToken(code, tokens, i)) continue;
    const occurrence = { start: tokens[i].start, end: tokens[i].end };
    if (name === "install_ll") {
      if (rel !== LLHOOK_FILE) {
        found.push({ pattern: "install_ll", ...occurrence });
        continue;
      }
      const args = callArguments(code, tokens, i);
      const argument = args && args[0];
      if (!argument || !isConstantExpression(argument.text, "WH_KEYBOARD_LL")) {
        const mouse = argument && tokenWithin(tokens, argument, "WH_MOUSE_LL");
        found.push(
          mouse
            ? { pattern: "WH_MOUSE_LL", start: mouse.start, end: mouse.end }
            : { pattern: "install_ll", ...occurrence },
        );
      }
      continue;
    }
    if (rel !== LLHOOK_FILE) {
      found.push({ pattern: "SetWindowsHookExW", ...occurrence });
      continue;
    }
    const args = callArguments(code, tokens, i);
    const argument = args && args[0];
    if (!argument) {
      found.push({ pattern: "SetWindowsHookExW", ...occurrence });
      continue;
    }
    if (isConstantExpression(argument.text, "WH_KEYBOARD_LL")) continue;
    const compact = stripOuterParens(argument.text).replace(/\s+/g, "");
    const installWrapper =
      compact === "id" ? uniqueFunctionEnclosing(functionSpans, "install_ll", occurrence) : null;
    if (installWrapper && functionHasParameter(code, installWrapper, "id")) continue;
    const mouse = tokenWithin(tokens, argument, "WH_MOUSE_LL");
    found.push(
      mouse
        ? { pattern: "WH_MOUSE_LL", start: mouse.start, end: mouse.end }
        : { pattern: "SetWindowsHookExW", ...occurrence },
    );
  }
  return found;
}

function syntheticInputViolations({ code, rel }, context) {
  const tokens = tokensOf(code);
  const functionSpans = findFunctionSpans(code, tokens);
  const found = [];
  for (let i = 0; i < tokens.length; i += 1) {
    const token = tokens[i];
    const occurrence = { start: token.start, end: token.end };
    if (token.text === "SendInput") {
      const allowed =
        isCanonicalGroupedUseItem(code, rel, occurrence, "SendInput") ||
        (rel === FFI_INPUT_FILE &&
          isCallToken(code, tokens, i) &&
          uniqueFunctionEnclosing(functionSpans, "send_key_pair", occurrence) !== null);
      if (!allowed) found.push({ pattern: "SendInput", ...occurrence });
      continue;
    }
    if (token.text !== "send_key_pair") continue;
    const declaration =
      rel === FFI_INPUT_FILE &&
      isFunctionNameToken(tokens, i) &&
      uniqueFunctionEnclosing(functionSpans, "send_key_pair", occurrence) !== null;
    const reexport = isCanonicalGroupedUseItem(code, rel, occurrence, "send_key_pair");
    let approvedCall = false;
    if (rel === SNAPKEY_SYS_FILE && isCallToken(code, tokens, i) && isFfiWrapperCall(code, tokens, i)) {
      const args = callArguments(code, tokens, i);
      approvedCall =
        args !== null &&
        args.length === 1 &&
        isSnapkeyMaskArgument(args[0].text, context.snapkeyMaskIsE8) &&
        uniqueFunctionEnclosing(functionSpans, "send_mask_pair", occurrence) !== null;
    }
    if (!(declaration || reexport || approvedCall)) {
      found.push({ pattern: "send_key_pair", ...occurrence });
    }
  }
  return found;
}

const CUSTOM_CHECKS = {
  "open-process": openProcessViolations,
  hook: hookViolations,
  "synthetic-input": syntheticInputViolations,
};

function allowEntryMatches(entry, rel, functionSpans, occurrence) {
  if (typeof entry === "string") return entry === rel;
  if (entry.file !== rel) return false;
  if (!entry.function) return true;
  const named = functionSpans.filter((span) => span.name === entry.function);
  if (named.length !== 1) return false;
  const span = named[0];
  return occurrence.start >= span.start && occurrence.end <= span.end;
}

function patternRegex(pattern) {
  return new RegExp(`\\b${pattern.replace(/[.*+?^${}()|[\]\\]/g, "\\$&").replace(/::/g, "\\s*::\\s*")}\\b`, "g");
}

function findOccurrences(prepared, pattern, tokens, rulePatterns = [pattern]) {
  const { code, literals, rel } = prepared;
  if (pattern.custom) return [];
  const functionSpans = pattern.allow && pattern.allow.some((entry) => typeof entry !== "string" && entry.function)
    ? findFunctionSpans(code, tokens)
    : [];

  const found = [];
  if (pattern.path) {
    for (const match of code.matchAll(patternRegex(pattern.text))) {
      found.push({ start: match.index, end: match.index + match[0].length });
    }
  } else if (pattern.call) {
    for (let i = 0; i < tokens.length; i += 1) {
      const token = tokens[i];
      if (token.text !== pattern.text) continue;
      if (isCallToken(code, tokens, i)) found.push({ start: token.start, end: token.end });
    }
  } else {
    if (!pattern.literalOnly) {
      for (const token of tokens) {
        const matched = pattern.family ? pattern.family.test(token.text) : token.text === pattern.text;
        if (!matched) continue;
        if (
          (pattern.family || pattern.wholeIdentifier) &&
          !hasWholeIdentifierBoundaries(code, token.start, token.end)
        ) {
          continue;
        }
        const occurrence = { start: token.start, end: token.end };
        if (pattern.family) occurrence.pattern = token.text;
        found.push(occurrence);
      }
    }
    if (pattern.literal) {
      // One literal contributes only its most specific blocked token, so
      // `/dev/uinput` does not also count as a bare `uinput` occurrence.
      const candidates = rulePatterns.filter((candidate) => candidate.literal && !candidate.custom);
      for (const literal of literals) {
        const text = stripCString(decodeEscapes(literal.value));
        const matches = candidates.filter((candidate) =>
          literalTokenMatches(text, candidate, literal.partial === true),
        );
        if (matches.length === 0) continue;
        const longest = Math.max(...matches.map((candidate) => candidate.text.length));
        if (matches.some((candidate) => candidate.text === pattern.text && candidate.text.length === longest)) {
          const occurrence = { start: literal.start, end: literal.end };
          if (pattern.family) occurrence.pattern = text;
          found.push(occurrence);
        }
      }
    }
  }

  const allow = Array.isArray(pattern.allow) ? pattern.allow : [];
  const filtered = found.filter(
    (occurrence) => !allow.some((entry) => allowEntryMatches(entry, rel, functionSpans, occurrence)),
  );
  const seen = new Set();
  return filtered
    .sort((a, b) => a.start - b.start)
    .filter((occurrence) => {
      const key = `${occurrence.start}:${occurrence.end}`;
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    });
}

export function scanRepository(root = REPO_ROOT) {
  const prepared = [];
  const testOnlyFileRels = [];
  const seen = new Set();
  const trees = [...workspaceRustTrees(root), ...STATIC_TREES];

  for (const tree of trees) {
    const dir = path.join(root, tree.root);
    /** @type {fs.Stats|undefined} */
    let stat;
    try {
      stat = fs.lstatSync(dir);
    } catch (error) {
      if (error.code === "ENOENT") continue;
      throw new ScanError(`cannot stat source tree ${tree.root}: ${error.message}`);
    }
    if (!stat.isDirectory()) throw new ScanError(`source tree ${tree.root} is not a directory`);
    const files = [];
    walkFiles(dir, files);
    const extensions = new Set(FAMILY_EXTENSIONS[tree.family]);
    for (const file of files) {
      if (!extensions.has(path.extname(file))) continue;
      const rel = relPath(root, file);
      if (tree.family === "rust" && rel.endsWith("_tests.rs")) {
        testOnlyFileRels.push(rel);
        continue;
      }
      if (seen.has(rel)) continue;
      seen.add(rel);
      prepared.push(prepareFile(root, file, tree.family));
    }
  }

  const excluded = new Set(prepared.filter((file) => file.testOnly).map((file) => file.rel));
  for (const file of prepared) {
    for (const target of file.moduleTargets) excluded.add(target);
  }
  // Rust test-only modules may own submodule directories (for example
  // `foo_tests.rs` -> `foo_tests/`, or `foo/tests/mod.rs` -> `foo/tests/`).
  // Never scan those children as production.
  const excludedPrefixes = [...new Set([...testOnlyFileRels, ...excluded])]
    .filter((rel) => rel.endsWith(".rs"))
    .flatMap((rel) => {
      const stem = rel.slice(0, -3);
      const base = path.posix.basename(stem);
      const dir = path.posix.dirname(stem);
      if (base === "mod") {
        return dir === "." ? [] : [`${dir}/`];
      }
      return [`${stem}/`];
    });

  const maskFile = "crates/tiler-windows/src/snapkey/chords.rs";
  const customContext = {
    snapkeyMaskIsE8: !excluded.has(maskFile) && hasSnapkeyE8Mask(prepared.find((file) => file.rel === maskFile)),
  };

  const violations = [];
  for (const file of prepared) {
    if (excluded.has(file.rel)) continue;
    if (excludedPrefixes.some((prefix) => file.rel.startsWith(prefix))) continue;
    const tokens = tokensOf(file.code);
    for (const rule of RULES) {
      const tree = trees.find((candidate) => file.rel === candidate.root || file.rel.startsWith(`${candidate.root}/`));
      if (!tree || !treeInScope(tree, rule.scope)) continue;
      if (rule.check) {
        const check = CUSTOM_CHECKS[rule.check];
        if (!check) throw new ScanError(`unknown custom check '${rule.check}' on rule '${rule.id}'`);
        for (const occurrence of check(file, customContext)) {
          violations.push({
            rule: rule.id,
            pattern: occurrence.pattern,
            file: file.rel,
            line: lineOf(file.code, occurrence.start),
          });
        }
      }
      for (const pattern of rule.patterns) {
        if (pattern.custom) continue;
        for (const occurrence of findOccurrences(file, pattern, tokens, rule.patterns)) {
          violations.push({
            rule: rule.id,
            pattern: occurrence.pattern ?? pattern.text,
            file: file.rel,
            line: lineOf(file.code, occurrence.start),
          });
        }
      }
    }
  }

  violations.sort((a, b) =>
    a.file === b.file
      ? a.line === b.line
        ? a.rule === b.rule
          ? a.pattern.localeCompare(b.pattern)
          : a.rule.localeCompare(b.rule)
        : a.line - b.line
      : a.file.localeCompare(b.file),
  );
  return violations;
}

function normalizeBaselineFile(value, origin) {
  if (typeof value !== "string" || value.trim() === "") {
    throw new Error(`${origin}: entry.file must be a non-empty string`);
  }
  const normalized = value.replace(/\\/g, "/");
  if (path.posix.isAbsolute(normalized) || normalized.split("/").includes("..")) {
    throw new Error(`${origin}: entry.file must be repository-relative without '..'`);
  }
  return normalized;
}

// A family pattern is baselined by its actual matched member, never by the
// wildcard label; the label itself does not match the family regex.
function baselinePatternMatches(pattern, entryPattern) {
  return pattern.family ? pattern.family.test(entryPattern) : pattern.text === entryPattern;
}

function loadBaseline(file) {
  let text;
  try {
    text = fs.readFileSync(file, "utf8");
  } catch (error) {
    throw new Error(`cannot read baseline ${file}: ${error.message}`);
  }
  let document;
  try {
    document = JSON.parse(text);
  } catch (error) {
    throw new Error(`baseline ${file}: invalid JSON: ${error.message}`);
  }
  if (!document || document.version !== 1) {
    throw new Error(`baseline ${file}: expected version 1`);
  }
  if (!Array.isArray(document.entries)) {
    throw new Error(`baseline ${file}: entries must be an array`);
  }

  const entries = [];
  const keys = new Set();
  for (let index = 0; index < document.entries.length; index += 1) {
    const entry = document.entries[index];
    const origin = `baseline ${file} entry ${index}`;
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      throw new Error(`${origin}: must be an object`);
    }
    const allowedKeys = new Set(["rule", "file", "pattern", "count", "backlog", "reason"]);
    for (const key of Object.keys(entry)) {
      if (!allowedKeys.has(key)) throw new Error(`${origin}: unknown key '${key}'`);
    }
    if (typeof entry.rule !== "string" || !RULES_BY_ID.has(entry.rule)) {
      throw new Error(`${origin}: unknown rule '${entry.rule}'`);
    }
    const rule = RULES_BY_ID.get(entry.rule);
    if (typeof entry.pattern !== "string" || !rule.patterns.some((pattern) => baselinePatternMatches(pattern, entry.pattern))) {
      throw new Error(`${origin}: pattern '${entry.pattern}' is not part of rule '${entry.rule}'`);
    }
    if (!Number.isInteger(entry.count) || entry.count < 1) {
      throw new Error(`${origin}: count must be a positive integer`);
    }
    if (typeof entry.backlog !== "string" || entry.backlog.trim() === "") {
      throw new Error(`${origin}: backlog must name the corresponding backlog item`);
    }
    if (entry.reason !== undefined && typeof entry.reason !== "string") {
      throw new Error(`${origin}: reason must be a string when present`);
    }
    const filePath = normalizeBaselineFile(entry.file, origin);
    const key = `${entry.rule}\u0000${filePath}\u0000${entry.pattern}`;
    if (keys.has(key)) throw new Error(`${origin}: duplicate baseline key ${entry.rule}/${filePath}/${entry.pattern}`);
    keys.add(key);
    entries.push({
      rule: entry.rule,
      file: filePath,
      pattern: entry.pattern,
      count: entry.count,
      backlog: entry.backlog,
      reason: entry.reason,
    });
  }
  return entries;
}

function groupViolations(violations) {
  const groups = new Map();
  for (const violation of violations) {
    const key = `${violation.rule}\u0000${violation.file}\u0000${violation.pattern}`;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(violation);
  }
  return groups;
}

export function audit({ root = REPO_ROOT, baselinePath = DEFAULT_BASELINE_PATH, strict = false } = {}) {
  const violations = scanRepository(root);
  const baselineEntries = loadBaseline(baselinePath);
  const groups = groupViolations(violations);
  const baselineByKey = new Map();
  const errors = [];

  for (const entry of baselineEntries) {
    const key = `${entry.rule}\u0000${entry.file}\u0000${entry.pattern}`;
    baselineByKey.set(key, entry);
  }

  for (const [key, occurrences] of groups) {
    const entry = baselineByKey.get(key);
    if (!entry) {
      errors.push(
        `new violation: ${occurrences[0].file}:${occurrences[0].line} [${occurrences[0].rule}] ` +
          `${occurrences[0].pattern}${occurrences.length > 1 ? ` (${occurrences.length} occurrences)` : ""}`,
      );
      continue;
    }
    if (occurrences.length > entry.count) {
      errors.push(
        `new occurrence(s) of baselined violation: ${entry.rule}/${entry.file}/${entry.pattern}: ` +
          `baseline ${entry.count}, found ${occurrences.length} (${occurrences
            .map((occurrence) => `${occurrence.file}:${occurrence.line}`)
            .join(", ")})`,
      );
    } else if (occurrences.length < entry.count) {
      errors.push(
        `stale baseline entry: ${entry.rule}/${entry.file}/${entry.pattern}: ` +
          `baseline ${entry.count}, found ${occurrences.length}; shrink or remove it`,
      );
    }
  }

  for (const [key, entry] of baselineByKey) {
    if (!groups.has(key)) {
      errors.push(
        `stale baseline entry: ${entry.rule}/${entry.file}/${entry.pattern}: baseline ${entry.count}, found 0; ` +
          "remove it",
      );
    }
  }

  if (strict && violations.length > 0) {
    errors.push(
      `strict mode: ${violations.length} violation(s) remain; the 0.1 gate requires zero ` +
        "(baseline is not an allowance in strict mode)",
    );
  }

  return {
    ok: errors.length === 0,
    errors,
    violations,
    baselineEntries,
    groups,
    strict,
  };
}

function printReport(result, options) {
  if (result.ok) {
    if (result.strict && result.violations.length === 0) {
      console.log("anti-cheat: strict clean (0 violations)");
    } else {
      console.log(
        `anti-cheat: ${result.violations.length} baselined violation(s) in ` +
          `${result.baselineEntries.length} baseline entr${result.baselineEntries.length === 1 ? "y" : "ies"}; ` +
          "no new or stale entries",
      );
    }
    return;
  }

  const label = options.strict ? "strict" : "ratchet";
  console.error(`anti-cheat: FAILED (${label})`);
  for (const error of result.errors) console.error(`  ${error}`);
}

function parseArgs(argv) {
  const options = { strict: false, root: REPO_ROOT, baselinePath: DEFAULT_BASELINE_PATH, help: false };
  for (let i = 0; i < argv.length; i += 1) {
    const argument = argv[i];
    if (argument === "--strict") options.strict = true;
    else if (argument === "--help" || argument === "-h") options.help = true;
    else if (argument === "--root") {
      const value = argv[i + 1];
      if (!value) throw new UsageError("--root requires a directory");
      options.root = path.resolve(value);
      i += 1;
    } else if (argument === "--baseline") {
      const value = argv[i + 1];
      if (!value) throw new UsageError("--baseline requires a file");
      options.baselinePath = path.resolve(value);
      i += 1;
    } else {
      throw new UsageError(`unknown argument: ${argument}`);
    }
  }
  return options;
}

export function main(argv = process.argv.slice(2)) {
  let options;
  try {
    options = parseArgs(argv);
  } catch (error) {
    if (error instanceof UsageError) {
      console.error(`anti-cheat: ${error.message}\n\n${USAGE}`);
      return 2;
    }
    throw error;
  }
  if (options.help) {
    console.log(USAGE);
    return 0;
  }
  try {
    const result = audit(options);
    printReport(result, options);
    return result.ok ? 0 : 1;
  } catch (error) {
    console.error(`anti-cheat: error: ${error.message}`);
    return 2;
  }
}

const invokedDirectly =
  process.argv[1] !== undefined && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (invokedDirectly) {
  process.exitCode = main();
}
