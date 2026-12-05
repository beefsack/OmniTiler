# Cross-Platform Observability, Privacy-Safe Logging & 1-Click Diagnostics Export

Technical specification for Deep-Dive E: unified non-blocking, zero-gaming-cost
logging across `tiler-core`, `tiler-broker`/`omnitiler`, `omnitiler-settings`,
KDE Plasma, GNOME Shell 48+, Windows 11, and macOS 15+, strict privacy and
redaction invariants, and local 1-click GitHub-issue-safe Diagnostics Export.

Authority and related records:
- [VISION.md](../../VISION.md) (`Simplicity`, `Performance And Responsiveness`, `Reliability`, `Gaming And Full-Screen Applications`, `Rust First`, `One Core`)
- [docs/principles.md](../principles.md) (`Observability`, `Efficiency`, `Gaming Compatibility` `absolute`, `Simplicity`, `Resilience`, `Rust and Memory Safety`)
- [docs/changes/omnitiler-settings-architecture.md](omnitiler-settings-architecture.md) (shared `tiler-settings` + `omnitiler-settings` `System` page & control IPC)
- [docs/changes/gaming-verification-protocol.md](gaming-verification-protocol.md) (`GD.1` wakeup/CPU thresholds: `<= 2.0 wakeups/s` steady-state, `<= 0.5%` CPU)

Design goal: normal `info` logs alone reconstruct every decision, failure, and
recovery end-to-end (`docs/principles.md#observability`) with **zero**
blocking on UI/compositor/hook/runloop threads, **zero** idle or gaming
wakeups/disk flushes, **zero** leaked user content, and one boring safe-Rust
mechanism shared across all four operating systems.

---

## 1. Current Logging Inventory & Concrete Gaps

Every existing logging path in the repository was audited before designing the
unified pipeline:

| Component | Current Mechanism (`file:line`) | Concrete Gaps & Defects |
| --- | --- | --- |
| **`tiler-core`** | Direct `writeln!(std::io::stderr(), ...)` in `crates/tiler-core/src/world_diagnostics.rs:255-258`; static `OnceLock<bool>` reading `OMNITILER_TRACE=1` (`:289-304`); 4 separate `thread_local!` test sinks (`:274-285,308-415`). | Library writes directly to process `stderr` instead of routing through the host's async sink; trace mode cannot be toggled live (cached once at first check); 4 duplicated `thread_local!` sinks complicate testing. |
| **`tiler-broker` (Linux broker, pre-migration)** | Unconditional `eprintln!("{}", world_ingress_summary(&request))` + `world_egress_summary(&request, &reply)` on every [D-Bus RPC](https://github.com/beefsack/OmniTiler/blob/055dc5a2fda32e25058cab2dfae6beb40ceaee65/crates/tiler-broker/src/planner_service.rs#L399-L870); `eprintln!` faults (`world_service.rs` and the [original world broker](https://github.com/beefsack/OmniTiler/blob/055dc5a2fda32e25058cab2dfae6beb40ceaee65/crates/tiler-broker/src/world_broker.rs)); `stderr` writes in the original world broker and `float_intent_store.rs`; `OnceLock` `OMNITILER_TRACE=1` in the original world broker; dev logs via `mktemp /tmp/omnitiler-planner-dev.XXXXXX.log` (`just/linux.just:389,529`). | **Hot-path double JSON re-parse**: `world_ingress_summary` parses full `request` JSON, `world_egress_summary` re-parses `request` a 2nd time AND parses `reply` (`world_service.rs`), and [`emit_world_wake_if_ready`](https://github.com/beefsack/OmniTiler/blob/055dc5a2fda32e25058cab2dfae6beb40ceaee65/crates/tiler-broker/src/planner_service.rs#L116) re-parses `reply` a 2nd time. No rotating file sink; dev runs accumulate unbounded `/tmp/omnitiler-planner-dev.*.log` files; trace cannot toggle live. |
| **KDE KWin Script & Native Effect** | JS `console.log(message)` (`kwin/src/entry.ts:74`, `kwin/src/world-entry.ts:541-547`) routed to `kwin_scripting` journal; trace compile-stripped via `--define:__OMNITILER_TRACE__="0"` (`kwin/package.json:9,12`). C++ uses 4 Qt categories: `omnitiler.activeborder` (`kwin/native-effect/activewindowborder.cpp:45,1363-1371`), `omnitiler.shortcut` (`shortcutreconciler.cpp:3047,3066-3102`), `omnitiler.script-config` & `omnitiler.window-conflicts` (`unifiedsettings_module.cpp:31-32,83-92,112-117`). | **129 QV4 startup declaration-order warnings** flood `kwin_scripting` on every script load (`docs/changes/kde-rapid-input-latest-world.md:202,301,345`). Release builds compile out all script trace logs, preventing live user debug capture without a rebuild. Legacy C++ KCM/reconciler categories become obsolete when Wave 2A/2B replace them with safe Rust. |
| **Windows (`tiler-windows`)** | Bounded JSONL sink `crates/tiler-windows/src/log_sink.rs:1-257` under global `Mutex` (`:133`); per-run `run-<creation>.log` in `%LOCALAPPDATA%\omnitiler\session-<N>\` (`lifecycle.rs:22-24,129-151`, `native.rs:55-60`); lock-free sanitized panic hook (`panic_diag.rs:129-142`); CI redaction audit (`tiling_sys/trace.rs:215-262`). | **Synchronous disk I/O on hot threads**: every log row takes global `SINK` mutex, calls `std::fs::metadata`, opens file, writes, and `flush()`es on the caller (`owner`/`render`/`tray`) thread (`log_sink.rs:99,120,250-257`). Hard 16 MiB cap stops logging permanently for the rest of the run instead of rotating, and old `run-*.log` files accumulate forever across restarts. Unconditional `pub(crate) mod log_sink` (`lib.rs:16`) triggers **9 `dead_code` Clippy warnings** on Linux/non-Windows (`docs/backlog.md:56`). |
| **macOS (`tiler-macos`)** | Async `spawn_logger` + `StderrSink` (`crates/tiler-macos/src/runtime_log.rs:52-65,467-522`); static `TILER_MACOS_STAGE_TIMING=1` (`stage_timing.rs:51`, `diag_cause.rs:106`). Direct `eprintln!` bypasses `runtime_log` in `runtime_log.rs:447`, `native_tile_backend.rs:1565,1764,2179,2276`, `runtime.rs:1724,1739,1760`, `native_input.rs:1052,1157,1166,1317,1333,1357,1363,1399`, `drag_session.rs:1350-1646`, `diag_cause.rs:562-1026`, `mc_presentation_trace.rs:388`. | **50 Hz idle/gaming wakeup bug**: `logger_main` polls `rx.recv_timeout(20ms)` (`runtime_log.rs:469,504`), waking the daemon 50 times/sec even while completely idle or in a fullscreen game (directly violating the `<= 2.0/s` gaming gate!). No rotating file sink (`stderr` is lost under `OmniTiler.app` / `SMAppService`). Hot-path synchronous `eprintln!` stalls input/AX/engine threads. |
| **GNOME (Wave 3)** | Not yet implemented (`gnome/src/`). | Needs EGO-compliant `console.log`/`console.warn`/`console.error` prefixed `[omnitiler]` routed to `org.gnome.Shell@wayland.service` user journal, runtime-gated on a GSettings `debug-logging` boolean, with zero idle/fullscreen log output. |

Existing strengths to preserve:
- Windows `panic_diag.rs` (lock-free, closed-vocabulary panic record: thread role,
  file basename, line/col, payload type -- never panic message or full path) and
  `tiling_sys/trace.rs:215-262` automated redaction audit.
- macOS `sanitize_backend_reason` (`runtime_log.rs:77-148`) closed-vocabulary OS
  error token mapping (never passes arbitrary OS strings through).
- Core `diag_id` / `diag_token` closed-vocabulary sanitizers (`world_diagnostics.rs:27-45`).

---

## 2. Unified Non-Blocking, Zero-Gaming-Cost Logging Pipeline

### 2.1 `tiler-core` Zero-Dependency `DiagnosticSink` Trait

`crates/tiler-core/` keeps **zero runtime dependencies** (`Cargo.toml`) and
`#![forbid(unsafe_code)]`. Replace direct `std::io::stderr()` writes, the
process-global `OnceLock<OMNITILER_TRACE>`, and the 4 `thread_local!` test
sinks in `crates/tiler-core/src/world_diagnostics.rs` with one minimal trait:

```rust
// crates/tiler-core/src/world_diagnostics.rs

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DiagnosticLevel {
    Warn,
    Info,
    Debug,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticKind {
    CommandRefused,
    ResizeRefused,
    FocusTrace,
    SettlementTrace,
    DragPreviewTrace,
    RetainedStateTrace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagnosticRecord<'a> {
    pub level: DiagnosticLevel,
    pub kind: DiagnosticKind,
    /// Pre-sanitized, bounded single-line `key=value` payload (zero titles/paths).
    pub fields: &'a str,
}

/// Optional host-supplied diagnostic sink.
/// Core performs zero formatting and zero allocations for `Debug` records
/// when `debug_enabled()` returns `false` or when no sink is attached.
pub trait DiagnosticSink {
    fn debug_enabled(&self) -> bool;
    fn emit(&mut self, record: DiagnosticRecord<'_>);
}
```

Contract guarantees:
- **Zero cost when disabled**: `Option<&mut dyn DiagnosticSink>` is passed into
  `WorldEngine` / `WorldTransaction` entry points (with convenience wrappers
  passing `None` for callers/benchmarks that need no sink). When `sink` is
  `None` or `!sink.debug_enabled()`, trace-level helpers return before
  constructing any `String` or `Vec`.
- **Live toggleable**: `debug_enabled()` reads the host's relaxed `AtomicU8`
  level flag, so toggling Debug mode in `omnitiler-settings` immediately enables
  or disables core trace diagnostics without restarting the daemon.
- **Zero `thread_local!` test glue**: unit tests pass a simple `&mut VecSink`
  directly, deleting all 4 `TEST_*_TRACE_SINK` thread-locals in
  `world_diagnostics.rs:274-285`.

### 2.2 Shared Safe-Rust Rotating Async Log Sink (`crates/tiler-log/`)

Create one small, zero-external-dependency crate `crates/tiler-log/`
(`std`-only, `#![forbid(unsafe_code)]`, ~350 LOC) linked by `tiler-broker` /
`omnitiler`, `omnitiler-settings`, `tiler-windows`, `tiler-macos`, and
`tiler-settings`. Zero `tracing`, `slog`, `chrono`, or `tokio` bloat.

#### Architecture & Zero-Wakeup Writer Thread

```text
  UI / Compositor / Engine / Owner Threads          Single Writer Thread ("omnitiler-log")
  ----------------------------------------          --------------------------------------
  1. Relaxed AtomicU8 level check (~1 ns)
     -> early return if disabled (0 allocs)
  2. Format bounded line (<= 4 KiB)
  3. Lock RingState (ns-scale, never I/O):          Blocks on Condvar::wait() (0 wakeups/s
     - if ring.len() == 512:                        when idle or during fullscreen gaming!)
         ring.pop_front(); // drop-oldest               |
         dropped_total += 1;                            v (woken only on push or shutdown)
     - ring.push_back(line);                        Swap full VecDeque in O(1), release lock
     - condvar.notify_one();                        Emit `lines-dropped` marker if delta > 0
                                                    Write batch to open BufWriter<File>
                                                    Rotate if bytes >= 5 MiB
                                                    Flush ONCE per non-empty batch
```

Key properties:
1. **Zero blocking on hot threads**: callers never perform file I/O, `stat`,
   or `flush`. The ring mutex protects only an in-memory `VecDeque<String>`
   (capacity `512` lines, ~256 KiB typical worst-case RAM).
2. **True drop-oldest with explicit drop accounting**: under a burst storm, the
   oldest unread line is evicted and `dropped_since_last_marker` increments; the
   writer thread emits one explicit
   `WARN  | log | lines-dropped | component=<c> dropped=<n>` record before
   resuming, so log gaps are never silent.
3. **Zero idle / gaming wakeups**: the writer thread sleeps on `Condvar::wait`
   with **no timeout** (replacing macOS's 50 Hz `recv_timeout(20ms)`). While
   idle or playing a fullscreen game with zero OmniTiler commands, the writer
   thread performs **0 wakeups/sec** and **0 disk writes**.
4. **Hook callbacks never log synchronously**: Windows `WH_KEYBOARD_LL` and
   macOS `CGEventTap` callbacks never acquire even the ring mutex and never
   allocate; they update atomic counters/stamps only, and the owner thread logs
   batched summaries off-callback (`WH_KEYBOARD_LL` stays `p99 <= 50 us`).
5. **Lock-free sanitized panic lane**: generalize Windows' `PanicDiagGuard`
   (`crates/tiler-windows/src/panic_diag.rs`) into `tiler-log::panic_hook`. On
   panic, it writes one single closed-vocabulary line directly via
   `OpenOptions::append(true)` to `<logs_dir>/panic.log` (bounded to 64 KiB)
   without touching the ring mutex -- guaranteeing zero deadlock if a thread
   panics while holding the ring lock and leaving crash evidence even if the
   main log is busy. The previous hook runs only with `debug_assertions`;
   release builds emit only the sanitized panic record.
6. **File rotation & hard 10 MiB cap per stream**:
   - Active file `<component>.log` rotates at **`5 MiB`** (`5 * 1024 * 1024`
     bytes): flush, close, atomic rename `<component>.log` ->
     `<component>.log.1` (overwriting prior `.1`), open fresh `<component>.log`.
   - Maximum on-disk footprint per stream: **`2 x 5 MiB = 10 MiB`**.
   - Single-line hard cap: **`4,096` bytes**; any line exceeding 4 KiB is
     replaced with `WARN  | log | line-omitted | bytes=<n> cap=4096` so no
     malformed or unbounded row ever lands on disk.
   - Tracks current byte length in memory (initialized once on open via
     `file.metadata()?.len()`) instead of calling `stat()` on every append.
   - Unix directories created with mode `0700` and log files with mode `0600`.
7. **Clean shutdown**: `LoggerHandle::shutdown()` sets `shutdown = true`, calls
   `condvar.notify_one()`, and joins the writer thread after it drains and
   flushes remaining queued lines.

### 2.3 Standard OS Log Locations & Stream Layout

| Platform | Log Directory | Files Managed by `tiler-log` | Compositor / Host Logs |
| --- | --- | --- | --- |
| **Linux (KDE & GNOME)** | `${XDG_STATE_HOME:-$HOME/.local/state}/omnitiler/logs/` | `broker.log` (+ `.1`), `settings.log` (+ `.1`), `panic.log` | Read-only query from systemd user journal (`kwin_wayland` / `org.gnome.Shell@wayland.service`) on Diagnostics Export |
| **Windows 11** | `%LOCALAPPDATA%\omnitiler\logs\` | `daemon.log` (+ `.1`), `settings.log` (+ `.1`), `panic.log` | Self-contained (`session-<N>\` reserved strictly for crash-recovery ledger; proof scripts may pass an explicit `--log-file`) |
| **macOS 15+** | `~/Library/Logs/OmniTiler/` | `daemon.log` (+ `.1`), `settings.log` (+ `.1`), `panic.log` | Discoverable in macOS `Console.app`; replaces lost `stderr` under `OmniTiler.app` |

Note: when launched interactively in a terminal (`--foreground` / `just dev`),
daemons may optionally mirror `WARN`/`ERROR` (or all lines under `--debug`)
to `stderr` on the writer thread -- never on the caller thread.

### 2.4 Log Levels & Live-Toggleable `Debug` Mode

Four levels (`ERROR`, `WARN`, `INFO`, `DEBUG`), stored in a single `AtomicU8`:

- **Default (`INFO`)**: emits lifecycle events (start/stop/version/capabilities),
  settings reload/validation errors, command refusals (`command-refused`,
  `resize-refused`), host degradations & recoveries (compositor disconnect,
  hook/tap disable+recovery, TCC/permission loss, sleep/wake, display hotplug,
  fullscreen protection engage/release), and explicit user host-mutation
  Apply/Restore outcomes. Steady-state idle/gaming rate: **0 lines/sec**.
- **`DEBUG` (live opt-in)**: adds core focus/settlement/drag-preview/retained-state
  traces, per-capture timings, KWin/GNOME script debug lines, macOS stage timing
  & cause diagnostics (unifying `TILER_MACOS_STAGE_TIMING=1` and
  `OMNITILER_TRACE=1`), and Windows `EVENT_OBJECT_LOCATIONCHANGE` / hook-latency
  summaries.
- **Live toggle UX (`omnitiler-settings -> System -> Diagnostics`)**:
  - Single **`Debug logging`** toggle sends `SetLogLevel { level }` over the
    existing control IPC (`com.omnitiler.Planner1` on Linux, control named pipe
    on Windows, `control.sock` on macOS). On Linux, the broker also notifies
    KWin/GNOME (`debugLogging` live setting / GSettings `debug-logging`) so the
    compositor shim flips simultaneously without restarting.
  - **Manual toggle & active warning badge** (Approved Decision `DE.1`, per
    `docs/principles.md#simplicity`): UI-toggled `DEBUG` stays active until the
    user turns it off or restarts the daemon (always resets to `INFO` on daemon
    restart), with no auto-revert timer/state complexity. While `DEBUG` is
    active, `omnitiler-settings` and the tray/menu bar display a visible amber
    warning badge (`"Debug logging active"`) so users are reminded to turn it
    off before gaming.
  - Developer CLI/env override (`--debug` / `OMNITILER_LOG=debug`, plus legacy
    `OMNITILER_TRACE=1` alias during transition) enables `DEBUG` from startup.

### 2.5 Structured Single-Line Log Format

Every log line produced by `tiler-log` follows one strict, grep- and
`awk`/`rg`-friendly ASCII schema:

```text
<ISO-8601-UTC-ms> | <LEVEL5> | <component> | <event> | <key=value ...>
```

Examples:
```text
2026-12-02T04:15:02.184Z | INFO  | broker | session-started | version=0.1.0 host=kde mode=host-owned
2026-12-02T04:15:02.189Z | WARN  | core | command-refused | req=c-9 cmdseq=42 op=resize subject=w-3 dir=right internal=min-size wire=operation-refused
2026-12-02T04:15:05.011Z | INFO  | daemon | fullscreen-protected | output=out-0 window=w-7 mode=borderless
2026-12-02T04:15:09.402Z | WARN  | daemon | tap-disabled | origin=timeout action=reenable-same-tap outcome=recovered
2026-12-02T04:15:09.403Z | WARN  | log | lines-dropped | component=daemon dropped=14
2026-12-02T04:15:12.880Z | ERROR | panic | thread-panic | role=renderer file=active_border.rs line=214 col=9 payload=string
```

Schema rules:
- **UTC timestamp**: `YYYY-MM-DDTHH:MM:SS.mmmZ` formatted via pure `std`
  Howard Hinnant civil-date arithmetic over `SystemTime::now()` (zero date/time
  crate dependencies).
- **`LEVEL5`**: fixed 5-character column (`ERROR`, `WARN `, `INFO `, `DEBUG`).
- **`component`**: closed lowercase vocabulary (`core`, `broker`, `daemon`,
  `kwin-script`, `kwin-effect`, `gnome-ext`, `settings`, `shortcuts`, `panic`,
  `log`).
- **`event`**: closed hyphenated lowercase verb-noun token (`session-started`,
  `command-refused`, `scope-held`, `scope-recovered`, `sleep-entered`,
  `wake-recovered`, `display-hotplug`, `settings-reloaded`, `preimage-restored`,
  `lines-dropped`).
- **Values**: single-line ASCII tokens with no unescaped whitespace or control
  bytes (`\r`, `\n`, `\t`, NUL stripped/rejected); multi-word OS strings are
  mapped to closed tokens (reusing macOS's `sanitize_backend_reason` pattern).
- **End-to-end reconstruction**: every degradation (`*-held`, `*-degraded`,
  `*-disabled`, `*-disconnected`) has a paired recovery event (`*-recovered`,
  `*-rebound`) carrying the same correlation key (`output`, `window`, `gen`,
  `req`), satisfying `docs/principles.md#observability`.

---

## 3. Strict Privacy & Redaction Rules

### 3.1 Absolute Never-Log List (Enforced at Emission + CI Audit)

The following data MUST NEVER enter structured log lines (at `INFO` **or**
`DEBUG`), panic records, or Diagnostics Export artifacts. In release builds,
the shared panic guard also suppresses the previous hook's stderr output.

| Forbidden Category | Concrete Examples Never Logged | Enforcement Mechanism |
| --- | --- | --- |
| **Window titles & captions** | Browser tab titles, document names, chat names, `WM_NAME`, `AXTitle`, `GetWindowTextW` | Core/protocol/adapters never attach title fields to log structs; CI redaction audit asserts absence of `title`/`caption`. |
| **URLs & user document paths** | `https://...`, `/Users/<name>/Documents/tax.pdf`, `C:\Users\<name>\...` | OmniTiler does not collect them for logging. The export scrubber replaces incidental URLs and whole home paths in external logs and diagnostics as specified in section 3.3. |
| **Clipboard contents** | Copied text, images, pasteboard data | OmniTiler never reads the clipboard. |
| **Ordinary / untyped keystrokes** | Typed letters, passwords, WASD gameplay keys, unmatched hotkeys | Input hooks log **only** the matched bound `ActionId` token (e.g., `action=focus-right`) or, during Settings chord recording, an explicit diagnostic token; ordinary keys produce zero log records. |
| **Environment, auth & machine secrets** | Env vars, D-Bus bus IDs / unique auth cookies, Windows user SIDs, session IDs, API tokens, raw `HWND`s (normal logs) | `float_intent_store.rs:50-52` and `tiling_sys/trace.rs:244-255` rules generalized workspace-wide. |
| **Panic payload messages** | `format!("unexpected: {user_val}")` strings inside `panic!()` | `PanicDiagGuard` classifies the payload by type without reading its string bytes. The previous hook is suppressed in release; debug builds still chain it for developer stderr. |

### 3.2 Safe Logged Identifiers (Allowlist)

- Opaque session-local IDs (`w-<n>`, `out-<n>`, `ws-<n>`, `gen`, `req`, `rev`,
  `obs`, `cmdseq`).
- App class / bundle ID / executable **basename only** (e.g., `firefox`,
  `com.apple.Terminal`, `Code.exe` -- stripped via `file_basename`, never full
  executable paths). Optional deterministic per-bundle hashing on export
  (`firefox` -> `app-3f9a1c`, see Approved Decision `DE.2`).
- Geometry rectangles (`x,y,wxh`), monitor resolution/scale/refresh class,
  workspace index & mode (`host-owned` / `virtualised`), tiled/float/fullscreen/
  sticky/maximized booleans.
- Closed-vocabulary refusal, hold, fence, and OS error tokens (`min-size`,
  `fullscreen-withheld`, `failed-ax-cannot-complete`, `kwin-owner-lost`).
- Performance & health counters (`dur_us`, `p99_us`, `dropped`, `preimage_count`).

### 3.3 Automatic Scrubber on Diagnostics Export (`tiler-log::scrub`)

Every text, JSON, and journal file written into a diagnostics `.zip` passes
through one deterministic safe-Rust scrubber (`tiler_log::scrub::Scrubber`)
before compression:

Before the numbered rules, replace every `scheme://...` URL with `<URL>`,
including `file://` URLs. A scheme starts with an ASCII letter, followed by
zero or more ASCII letters, digits, `+`, `-`, or `.`. JSON-escaped forward
slashes are also recognized.

The scrubber uses text token boundaries, not filesystem or URL lookups.
An unescaped double quote ends the token without being consumed, preserving
JSON string boundaries. A match directly after an unescaped double quote,
single quote, or backtick can include whitespace up to the matching unescaped
quote, a line break, or end of input, but never crosses an unescaped double
quote. Otherwise the token ends at the first whitespace or unescaped double
quote. Brackets and other punctuation inside the token are redacted along
with the URL or path.
Recognized JSON escapes immediately before a match remain outside the
replacement.

Each percent-decoded structured log field is already a single value, so
matched URLs and home paths consume the rest of that value, including spaces.

1. **Resolved user home directory**: replace the entire path, including the
   home directory itself and any descendant components, with `<HOME-PATH>`.
   Match the resolved `$HOME` / `%USERPROFILE%`, including forward slashes,
   backslashes, and JSON-escaped separators; match case-insensitively on
   Windows/macOS.
2. **Pattern fallback for home paths**: apply the same whole-path replacement
   under `/home/<seg>`, `/Users/<seg>`, or `[A-Za-z]:\Users\<seg>` (also with
   forward slashes or JSON-escaped separators). Other absolute paths, such as
   `/usr/lib/...` and `/nix/store/...`, are not home paths.
3. **Runtime UID directory**: replace `/run/user/<digits>` with `/run/user/<UID>`.
4. **Hostname & username**: replace resolved local hostname (from `gethostname`
   / `COMPUTERNAME`, when length >= 3) in journal/syslog headers and
   `<user>@<host>` tokens with `<HOST>` and `<USER>@<HOST>`.
5. **Windows SIDs**: replace `S-1-5-21-[0-9-]+` with `<SID>`.
6. **Optional app-name redaction** (`--redact-apps` / UI checkbox): replace
   recorded app class, bundle ID, executable basename, and user per-app rule
   pattern with a per-export salted 6-hex token (`app-<6hex>`), keeping
   cross-file correlation intact. In JSON, only recognized app-name fields
   are rewritten; unrelated metadata and schema tokens stay intact.
7. **Journal strict allowlist (Linux)**: `compositor-journal.txt` NEVER dumps
   the user's full `kwin_wayland` or `gnome-shell` journal (which can contain
   other apps' errors or paths). It filters strictly to OmniTiler-owned lines:
   - **KDE**: `QT_CATEGORY=omnitiler.activeborder` (and any `omnitiler.*`
     category) plus `QT_CATEGORY=kwin_scripting` lines whose message starts
     with `omnitiler:` or mentions `omnitiler-kwin`, capped at the last 15 min
     / 2,000 lines. `QT_CATEGORY=js` is shared by all KWin scripts and QML, so
     those rows are admitted only with `_COMM=kwin_wayland` (or
     `.kwin_wayland-w` for the Nix-wrapped binary) and a message that starts
     with `omnitiler:`. All admitted rows use the same strict field allowlist
     and scrubber.
   - **GNOME**: `org.gnome.Shell@wayland.service` lines matching `[omnitiler]`,
     capped at the last 15 min / 2,000 lines, then passed through `Scrubber`.
   - The CLI omits journal capture if `journalctl` fails or exceeds its
     two-second process deadline.

---

## 4. 1-Click "Export Diagnostics" Bundle

Strictly local (zero network calls, zero automatic upload, zero telemetry).
Backed by one shared safe-Rust implementation in
`crates/tiler-settings/src/diagnostics.rs` (MIT `zip` with default features
off, Deflate through `flate2`/`miniz_oxide`, and `#![forbid(unsafe_code)]` in
the exporter crate).

### 4.1 Two Identical Entry Points

1. **GUI (`omnitiler-settings -> System -> Diagnostics`)**:
   - Controls in the `Diagnostics` card:
     - `Debug logging` live toggle (with visible active warning badge when on).
     - `[Open Logs Folder]` button (opens OS log directory in Dolphin/Files/Explorer/Finder).
     - `[Export Diagnostics...]` button -> opens a calm inline preview drawer
       (no surprise modal) showing:
       - Exact list of files that will be included + byte sizes + redaction
         summary (`"No window titles, URLs, clipboard, or typed keys are included. Home paths and hostnames are scrubbed automatically."`).
       - `[ ] Redact app names` checkbox (unchecked by default; see Approved Decision `DE.2`).
       - `[Preview Manifest & Redacted Settings]` expandable text view so
         privacy-conscious users can inspect exact contents before saving.
       - `[Save Diagnostics Zip]` -> writes
         `omnitiler-diagnostics-YYYYMMDD-HHMMSS.zip` to the user's chosen
         location (defaulting to Downloads/Desktop) and replaces the action bar
         with `"Saved (<size> KiB)"` + `[Reveal in File Manager]` + `[Copy Path]`.
2. **CLI (`omnitiler diagnostics`)**:
   - The all-platform contract is `omnitiler diagnostics [--out <path>] [--redact-apps] [--no-journal]`:
     works even if the GUI or tiling daemon has crashed or cannot start,
     printing the saved `.zip` path and included file summary to `stdout`.
   - **Approved (User 2026-12-05):** the CLI defaults to the current
     directory and uses the timestamped name above (UTC). `--out` accepts an
     existing directory or an explicit archive path, and refuses a missing
     path that ends in a separator. It refuses to overwrite an existing file.

### 4.2 Exact `.zip` Bundle Layout (Schema v1)

Hard compressed cap: **`<= 4 MiB`** (typical size: `40-250 KiB`).

```text
omnitiler-diagnostics-YYYYMMDD-HHMMSS.zip
|-- README.txt                 # Plain-English summary of contents, redactions applied,
|                              # and instructions for attaching to a GitHub issue
|-- manifest.json              # Schema v1 metadata (see fields below)
|-- health-snapshot.json       # Live DaemonHealthSnapshot + System Health items +
|                              # shortcut conflict summary + active host preimage count
|-- settings-effective.json    # Scrubbed PortableSettingsV2 + platform settings
|-- world-state-summary.json   # Sanitized current world state (omitted if daemon offline)
|-- logs/
    |-- daemon.log             # Scrubbed tail (<= 1 MiB) of broker.log or daemon.log
    |-- daemon.log.1           # Scrubbed tail (<= 512 KiB) of previous rotated log (if present)
    |-- settings.log           # Scrubbed tail (<= 256 KiB) of omnitiler-settings log (if present)
    |-- compositor-journal.txt # Linux only: filtered & scrubbed OmniTiler KWin/GNOME lines
    |-- panic.log              # Scrubbed panic records (included only if non-empty)
```

Field specifications:
- **`manifest.json`**:
  - `schema_version`: `1`
  - `exported_at_utc`: ISO-8601 UTC timestamp
  - `omnitiler_version`, `git_commit`, `build_profile` (`release` / `debug`)
  - `platform`: `linux-kde` | `linux-gnome` | `windows` | `macos`
  - `os_version`: generic OS release string (e.g., `Windows 11 24H2`, `macOS 15.4 arm64`, `Fedora Linux 42`)
  - `compositor`: e.g., `KWin 6.6.x (Wayland)` / `GNOME Shell 48.x (Wayland)` / `DWM` / `WindowServer`
  - `displays`: array of `{ output_id, logical_w, logical_h, scale_pct, refresh_hz, primary }` (no monitor serial numbers or EDID strings)
  - `daemon_reachable`: `bool`, `active_log_level`: `info` | `debug`, `redact_apps`: `bool`
  - `files`: array of `{ path, bytes, sha256 }` for the other entries, measured
    after scrubbing. The manifest does not list itself.
- **`health-snapshot.json`**:
  - Direct serialization of `SettingsHostBackend::health_items()` +
    `DaemonHealthSnapshot` (same data rendered in `Settings -> System`,
    already plain-English and secret-free) plus shortcut conflict counts and
    conflicting ActionId / OS component ID pairs.
- **`settings-effective.json`**:
  - Effective `PortableSettingsV2` + platform settings struct after scrubbing
    any file paths and (when `redact_apps` is true) hashing app rules.
- **`world-state-summary.json`** (fetched via new read-only control RPC
  `GetSanitizedWorldSummary` when daemon is reachable):
  - Outputs, workspace count/mode/active index per output, per-workspace counts
    (`tiled`, `floating`, `fullscreen`, `sticky`, `held`), and per-window
    sanitized rows (`opaque_id`, `app_class_or_hash`, `state`, `rect`,
    `hold_or_refusal_reason`). Zero window titles, zero URLs, zero native handles.
- **Offline / post-crash resilience**: if the daemon is unreachable or
  crashed, export still succeeds with `daemon_reachable: false`, omits
  `world-state-summary.json`, and captures on-disk `daemon.log`, `panic.log`,
  `settings-effective.json`, offline health items, and Linux compositor journal.

**Wave 1 delivery boundary.** The shared library writes the archive. The
existing Linux command collects approved log tails and can query the local
planner's allowlisted world summary without starting it. `--no-journal`
skips the journal query; otherwise only approved KDE/GNOME rows with
safe structured fields are included. Unknown or unstructured content is
omitted. Windows/macOS command packaging and native collectors, and the GUI
entry point, remain host/UI adoption work.

Health and effective settings are omitted until read interfaces exist. The
command does not read legacy settings, rebuild a world from logs or use a
write call to infer the live log level. Unavailable optional metadata is
omitted (e.g. active log level or an uninjected source revision); absent
display data is reported as `[]`. A reachable planner can still have no
exportable world summary.

---

## 5. Wave Mapping

Tasks slot directly into the existing 5-wave roadmap in
[docs/backlog.md](../backlog.md):

| Wave | Track | Concrete Observability & Diagnostics Tasks |
| --- | --- | --- |
| **Wave 0** | Windows P0 / CI | Fix 9 `dead_code` Clippy warnings in `crates/tiler-windows/src/log_sink.rs` (gate routine sink behind `#[cfg(any(windows, test))]`, keeping `append_emergency_json` portable for `panic_diag.rs`). |
| **Wave 0** | macOS P0 | Fix `crates/tiler-macos/src/runtime_log.rs:469,504` 50 Hz idle polling bug: replace `rx.recv_timeout(20ms)` with blocking `Condvar`/channel wait + shutdown sentinel so logger thread produces **0 wakeups/sec** while idle/gaming. |
| **Wave 1** | Core | Replace direct `stderr` writes, `OnceLock<OMNITILER_TRACE>`, and 4 `thread_local!` test sinks in `crates/tiler-core/src/world_diagnostics.rs` with zero-dependency `Option<&mut dyn DiagnosticSink>`. |
| **Wave 1** | Shared Infra | Create `crates/tiler-log/` (`std`-only, `#![forbid(unsafe_code)]`): drop-oldest bounded ring + zero-idle-wakeup writer thread, `2 x 5 MiB` rotation, UTC structured formatter, lock-free `PanicDiagGuard`, live `AtomicU8` level switch, and `Scrubber` + workspace redaction audit tests. |
| **Wave 1** | Shared Broker | Wire `tiler-log` into `crates/tiler-broker/` (`$XDG_STATE_HOME/omnitiler/logs/broker.log`); return lightweight `BrokerCallSummary` metadata from `WorldBroker` to eliminate double JSON re-parsing in the [original D-Bus methods](https://github.com/beefsack/OmniTiler/blob/055dc5a2fda32e25058cab2dfae6beb40ceaee65/crates/tiler-broker/src/planner_service.rs#L399-L870), [wake emission](https://github.com/beefsack/OmniTiler/blob/055dc5a2fda32e25058cab2dfae6beb40ceaee65/crates/tiler-broker/src/planner_service.rs#L116) and [world-service summaries](https://github.com/beefsack/OmniTiler/blob/055dc5a2fda32e25058cab2dfae6beb40ceaee65/crates/tiler-broker/src/world_service.rs#L816-L872); add `SetLogLevel` & `GetSanitizedWorldSummary` control RPCs; replace `just/linux.just:389,529` unbounded `/tmp/omnitiler-planner-dev.*.log` accumulation. |
| **Wave 1** | Portable Settings | Implement `crates/tiler-settings/src/diagnostics.rs` (1-click `.zip` bundle builder + `Scrubber` + offline fallback) and `omnitiler diagnostics` CLI subcommand. |
| **Wave 2** | Track 2A (`omnitiler-settings`) | Wire `tiler-log` (`settings.log`); add `Diagnostics` card in `Settings -> System` (`Debug logging` live toggle + active warning badge, `[Open Logs Folder]`, `[Export Diagnostics...]` inline preview drawer + `[Reveal in File Manager]`). |
| **Wave 2** | Track 2B (KDE) | Clean the **129 QV4 startup declaration-order warnings** in `kwin/src/` (`docs/changes/kde-rapid-input-latest-world.md:202,301,345`); add runtime `debugLogging` gate to KWin script `log()` (supplementing compile-stripped `__OMNITILER_TRACE__`); retire obsolete C++ KCM/reconciler Qt logging categories on deletion; wire filtered `journalctl --user` reader in `linux_kde.rs`. |
| **Wave 2** | Track 2C (Windows) | Migrate `tiler-windows` from synchronous `log_sink.rs` + unbounded `session-<N>\run-<creation>.log` to `tiler-log` (`%LOCALAPPDATA%\omnitiler\logs\daemon.log`, `2 x 5 MiB`), preserving `panic_diag.rs` and CI redaction audit (`tiling_sys/trace.rs:215-262`); wire `SetLogLevel` + `GetSanitizedWorldSummary` over the control named pipe. |
| **Wave 2** | Track 2D (macOS) | Migrate `tiler-macos` from `StderrSink` to `tiler-log` (`~/Library/Logs/OmniTiler/daemon.log`, `2 x 5 MiB`); retire hot-path `eprintln!` calls (`native_tile_backend.rs`, `runtime.rs`, `native_input.rs`, `drag_session.rs`, `runtime_log.rs:447`, `diag_cause.rs`) onto the non-blocking sink (preserving fixture write-audit grammar for `tiler-macos-harness`); wire `SetLogLevel` + `GetSanitizedWorldSummary` over `control.sock`. |
| **Wave 3** | GNOME M1-M4 | Prefix all GNOME Shell extension logs with `[omnitiler]`, gate debug logs on GSettings `debug-logging` (default `false`, 0 steady-state/fullscreen output), and wire filtered `journalctl --user -u org.gnome.Shell@wayland.service` reader into `linux_gnome.rs`. |

### Shared Broker delivery

- Build call metadata at typed broker outcomes and retain it with replay bytes.
  The D-Bus layer uses it for logging and `WorldWake`, without decoding either
  wire body again. No change to existing world replies or wake signals.
- Keep one rotating broker stream and one sanitized panic lane per planner
  process. The temporary developer stderr file preserves the existing core
  resize-refusal proof until the separate core sink migration.
- Planner panics record `role=owner` on the service thread and `role=worker`
  on the receive thread. If publication fails, joining the receive thread
  during startup cleanup does not log a separate `receive-ended` fault.
- Expose volatile level control and a read-only, allowlisted world summary on
  the [same-UID planner control surface](../porting/world-contract.md#linux-planner-diagnostics-control).
  Compositor toggles, the settings UI, and the exporter remain separate.
- Offline regressions cover exact reply and wake tuples, replay, same-UID
  authorization, hostile input redaction, live level changes, startup defaults,
  rotation, and debug-only panic chaining. Live compositor and developer-session
  checks are separate from these private-bus and injected-log-directory tests.

---

## 6. Approved Decisions (`2026-12-02`)

1. **`DE.1` -- Live `Debug logging` Toggle Policy (Approved Option B, revisited)**:
   - Simple manual `Debug logging` toggle in `omnitiler-settings -> System`
     with a visible active warning badge (in Settings and the tray/menu bar);
     always resets to `INFO` on daemon restart.
   - Omit the 30-minute auto-revert timer to avoid unnecessary timer/state
     complexity per [Simplicity](../principles.md#simplicity) (can be added
     later if ever needed). Developer CLI/env (`--debug` /
     `OMNITILER_LOG=debug`) enables `DEBUG` from startup.
2. **`DE.2` -- Default App-Name Handling in Export Diagnostics Bundle (Approved Option A)**:
   - Include app basenames / class / bundle IDs (e.g., `firefox`, `Code.exe`,
     `com.apple.Terminal` -- never full paths or window titles) by default in
     the exported `.zip` so maintainers can triage app-specific sizing/focus
     bugs, paired with an unchecked `[ ] Redact app names` toggle in the Export
     preview (and `--redact-apps` CLI flag) that deterministically hashes app
     names (`app-<6hex>`).
