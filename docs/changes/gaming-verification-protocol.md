# 4-OS Gaming Cost & Anti-Cheat Verification Protocol (Legs G1-G4)

Concrete, repeatable verification protocol for Deep-Dive D (`34 M`, `WGM-04`,
`N3 M`) across all four shipping platforms: **KDE Plasma (Wayland, KWin 6.6+)**,
**GNOME (48+ Wayland)**, **Windows 11 x64**, and **macOS 15+ (`arm64`)**.

Authority and related records:
- [VISION.md](../../VISION.md#gaming-and-full-screen-applications)
- [docs/principles.md](../principles.md#gaming-compatibility) (`Gaming Compatibility` `absolute`, `Testing`, `Focus and Return on Investment`)
- [docs/decisions/gaming.md](../decisions/gaming.md) (`Anti-cheat mechanism limits` including `D4.1`, `Fullscreen-state based protection`, `Xbox-mode pause and release gate`)
- [docs/decisions/macos.md](../decisions/macos.md#fullscreen-games)
- Live testing safety contracts: [KDE](../live-kwin-testing.md), [Windows](../live-windows-testing.md), [macOS](../live-macos-testing.md)
- Platform dependency contracts: `devenv.nix` (Linux), [Windows dev env](../windows-dev-environment.md), [macOS dev env](../macos-dev-environment.md)

Design goal: lean, boring, low-friction, and strictly reproducible (`Focus and
Return on Investment`) while refusing any weaker evidence on anti-cheat safety
or performance (`Gaming Compatibility` is `absolute`).

---

## 1. Quantitative Pass/Fail Thresholds & Measurement Discipline

### 1.1 Paired A/B/A/B Experimental Design (Leg G3)

Every platform uses the same 4-run paired sequence on a physical host (never a
VM, RDP, or nested compositor for performance numbers):

1. **Warmup (60 s, discarded)**: Run the target 3D scene in fullscreen for at
   least 60 s so GPU clocks stabilize and shader caches warm up.
2. **Run `A1` (60 s)**: OmniTiler completely stopped (no daemon, no KWin
   script/effect active, no GNOME extension enabled, no hooks/taps installed).
3. **Run `B1` (60 s)**: OmniTiler running (release/packaged build, default
   settings, `focusFollowsCursor = false`, `--trace` OFF).
4. **Run `A2` (60 s)**: OmniTiler completely stopped.
5. **Run `B2` (60 s)**: OmniTiler running (same settings as `B1`).

Why `A1 -> B1 -> A2 -> B2`: comparing `mean(B1, B2)` against `mean(A1, A2)`
cancels monotonic thermal drift and background OS variance without requiring a
large run count. If baseline drift `|A1 - A2|` exceeds `2.5%` on median frame
time, the scene is not deterministic enough -- stabilize clocks/scene and rerun.

Optional secondary pass `B3` (60 s): run once with `focusFollowsCursor = true`
to confirm fullscreen pointer-motion short-circuits keep cost inside the same
CPU and wakeup gates.

### 1.2 Standardized 60-Second Workload Window

Each 60 s run (`A1`, `B1`, `A2`, `B2`) uses an identical fixed-camera 3D scene
(or deterministic built-in game benchmark loop) divided into four phases:

| Window | Duration | Stimulus | What It Stresses |
| --- | ---: | --- | --- |
| `0..25 s` | 25 s | Fixed scene, hands off input (deterministic camera-locked scene) | Idle/steady-state CPU, idle wakeups, p50/p99/1%-low FPS, direct scanout |
| `25..35 s` | 10 s | Smooth continuous 1000 Hz mouse sweep (figure-8; prefer a deterministic camera-locked benchmark/menu loop that ignores pointer movement so frame-time/spike gates stay enforced during active sweeps; if the game camera moves, run an additional fixed-view sweep pass for wakeups/CPU alongside an input-invariant scene for active-input frame times) | `WM_INPUT`, `onMouseChanged`, stage motion hooks, `OpenProcess` storms |
| `35..45 s` | 10 s | Rapid WASD + Shift + Space (~8-10 keys/s, zero OmniTiler chords; same camera-locked benchmark requirement so active-input frame times and spike counts remain gated) | `WH_KEYBOARD_LL`, `CGEventTap`, compositor key paths, zero `SendInput` |
| `45..60 s` | 15 s | Fixed scene, hands off input | Instant return to idle floor, zero lingering timers or leaks |

Note: `omnitiler-settings` (`crates/tiler-settings-ui/`) MUST remain closed
during G1-B and G3 runs (it is an on-demand GUI exits-on-close process, never
part of the background daemon).

### 1.3 Mandatory Pass/Fail Gates

A platform passes Wave 4 gaming sign-off only when **every** applicable gate
passes (see Approved Decision `GD.1`):

| Metric | Pass Gate | Notes & Measurement Basis |
| --- | --- | --- |
| **OmniTiler total CPU%** (steady-state + input) | `<= 0.5%` of 1 logical core (target `<= 0.1%`) | Sum of OmniTiler daemon + tray/helper over full 60 s window (`delta_cpu_ms / 60000 * 100`; eliminates Windows 7.8 ms sample quantization). |
| **Compositor CPU% delta** (KDE / GNOME) | `mean(B) - mean(A) <= +1.0%` of 1 logical core | Catches in-process KWin C++/JS effect or GNOME `St.Widget`/JS loop overhead on `kwin_wayland` / `gnome-shell`. |
| **Steady-state wakeups/sec** (`0..25 s`, `45..60 s`) | `<= 2.0 / s` (target `0-1 / s`) | Voluntary context switches / `idlew` on OmniTiler processes; proves zero 25-50 Hz polling or 1 s backstop loops during fullscreen play. |
| **1000 Hz sweep wakeups/sec** (`25..35 s`) | `<= 5.0 / s` on OmniTiler owner/daemon | Proves 1000 Hz mouse ticks do not wake the tiling owner when `focusFollowsCursor = false` and no drag is active. |
| **Median (p50) frame-time delta** | `mean(B) - mean(A) <= max(+1.0%, +0.10 ms)` | Relative or absolute floor (whichever is larger, avoiding false fails at 300+ FPS where 1% is 0.03 ms). |
| **p99 frame-time delta** | `mean(B) - mean(A) <= max(+2.0%, +0.25 ms)` | Tail frame pacing under steady state + 1000 Hz mouse + WASD. |
| **1%-low FPS delta** | `mean(B) >= 0.98 * mean(A)` (`<= 2.0%` drop) | Standard perceptual stutter floor. |
| **Periodic stutter spikes** | `0` new periodic spikes (`> 2x` median) | Zero repeating spikes aligned to timers (100 ms, 500 ms, 1000 ms) in `B1`/`B2` absent from `A1`/`A2`. |
| **Wayland direct scanout** (KDE & GNOME) | `100%` preserved whenever `A1`/`A2` engages it | Direct scanout / Mutter `unredirect` must stay engaged with OmniTiler enabled; zero overlay actors breaking scanout. |
| **Windows `WH_KEYBOARD_LL` latency** (`WGM-04` / `M16`) | `p99 <= 50 us`, `max <= 500 us`, `0` drops/timeouts | Measured in a separate `--trace` WASD pass (never mixed into A/B/A/B frame-time capture). |
| **Overlays & unasked host writes** | `0` pixels, `0` writes | Zero border, group underlay, drag preview, or overlay panel pixels over game; zero unasked frame, show-state, stacking, focus, or workspace writes. |
| **Anti-cheat dynamic invariants** | `0` unauthorized process/input calls | Windows: `0` `OpenProcess` on game PID during 30 s play+sweep, `0` unsolicited `SendInput`; macOS: SIP on, `0` `CGEvent::post`/`SLPS`/AX writes on game PID; KDE/GNOME: `0` input injection. |

### 1.4 Generic Environment Reporting Rules (`AGENTS.md`)

Committed evidence records describe test conditions generically and **never**
contain local machine paths, hostnames, usernames, hardware serials, exact
personal SKU identifiers, or session controls:
- **Allowed**: OS release family/version class (e.g., `Windows 11 x64`, `KDE Plasma 6.6+ Wayland`, `GNOME 48+ Wayland`, `macOS 15+ arm64`), GPU vendor class (`AMD discrete`, `NVIDIA discrete`, `Apple Silicon integrated`, `Intel integrated`), display topology & refresh class (`single 1440p 144 Hz`, `dual 1440p 144 Hz + 1080p 60 Hz`), mouse polling class (`1000 Hz`), workload class (`3D Vulkan/DX12/Metal fixed-scene benchmark`), commit SHA, and build profile (`release` / packaged).
- **Forbidden**: `/home/...`, `C:\Users\...`, hostnames, machine resource limits, and session/approval controls.

---

## 2. Leg G1 -- Static CI & Dynamic Anti-Cheat Safety Audit (All 4 OSes)

### 2.1 Part G1-A: Automated Static Symbol & API Guardrail in CI

The static guardrail masks comments and literal text before matching whole
code tokens, and checks decoded string values separately for rules that name
runtime strings. CI runs the shrinking ratchet on pushes and pull requests:
unlisted, increased, or stale baseline entries fail. `--strict` requires zero
findings. The scan is lexical; it does not prove runtime behavior.

**Scanned production trees**:
- Rust: `src/` in Cargo workspace members with the product role (the default).
  Fixture and release-tool members, non-members such as
  `crates/tiler-macos-harness/`, and Rust test-only files and items are excluded.
- C++/TS/JS: `kwin/native-effect/`, `kwin/src/`, `gnome/src/`.

**Exact Static Blocklist & Narrow Allowlist**:

| Category | Blocked Symbols / APIs / Patterns | Scope | Narrow Allowlist (Only Permitted Sites) |
| --- | --- | --- | --- |
| **Process memory & code injection** | `PROCESS_VM_READ`, `PROCESS_VM_WRITE`, `PROCESS_VM_OPERATION`, `PROCESS_ALL_ACCESS`, `PROCESS_CREATE_THREAD`, `ReadProcessMemory`, `WriteProcessMemory`, `VirtualAllocEx`, `VirtualProtectEx`, `CreateRemoteThread`, `CreateRemoteThreadEx`, `NtCreateThreadEx`, `NtOpenProcess`, `ZwOpenProcess`, `Nt*VirtualMemory` (code token: `Nt`, zero or more `[A-Za-z0-9_]`, then `VirtualMemory` at the end), `OpenThread`, `SuspendThread`, `ResumeThread`, `RtlCreateUserThread`, `QueueUserAPC`, `SetThreadContext`, `LoadLibraryA`, `LoadLibraryW`, `LoadLibraryEx`, `LoadLibraryExA`, `LoadLibraryExW`, `DetourAttach`, `MH_CreateHook` | All Rust + C++ | **NONE (0 allowed)** |
| **macOS injection & debugger APIs** | `task_for_pid`, `mach_vm_read`, `mach_vm_write`, `mach_vm_allocate`, `mach_vm_protect`, `thread_create_running`, `ptrace`, `DYLD_INSERT_LIBRARIES`, `NSAppleScript`, `osascript` | `tiler-macos` + all | **NONE (0 allowed)** |
| **Linux injection & synthetic input** | `ptrace`, `process_vm_readv`, `process_vm_writev`, `/dev/uinput`, `uinput`, `ydotool`, `xdotool`, `wtype` and `dotool` (executable literals), `XTestFake*` (code token: `XTestFake` plus zero or more `[A-Za-z0-9_]`), `libei` (code token or exact library-name literal), `ei_device*`, `zwp_virtual_keyboard*`, `zwlr_virtual_pointer*` (bare name or `_` followed by one or more `[A-Za-z0-9_]`, as whole code tokens or complete decoded symbol literals; baseline by actual symbol), `org.freedesktop.portal.RemoteDesktop` (exact string value), `LD_PRELOAD` | All scanned trees except the Windows and macOS platform roots | **NONE (0 allowed)** in production binaries/scripts (`ydotool` is live-test harness only) |
| **Thread attach & DLL-injecting hooks** | `AttachThreadInput`, `WH_CALLWNDPROC`, `WH_CALLWNDPROCRET`, `WH_GETMESSAGE`, `WH_CBT`, `WH_SHELL`, `WINEVENT_INCONTEXT` | `tiler-windows` | **NONE (0 allowed)** (`AttachThreadInput` deleted from `ffi/window.rs:71` in `D4.3`; `SetWinEventHook` uses `WINEVENT_OUTOFCONTEXT` only) |
| **Low-level Win32 hook install** | `SetWindowsHookExW`, `SetWindowsHookExA` | `tiler-windows` | `crates/tiler-windows/src/ffi/llhook.rs` ONLY (`WH_KEYBOARD_LL` only; `SetWindowsHookExA` forbidden) |
| **Private COM cloaking & DWM writes** | `IVirtualDesktopManagerInternal`, `IApplicationViewCollection`, `IApplicationView`, `SetCloak`, `DwmSetWindowAttribute` | `tiler-windows` | **NONE (0 allowed)** (`ffi/cloak.rs` deleted in `D4.3`; all `DwmSetWindowAttribute` calls rejected per `docs/decisions/gaming.md:18`; read-only `DwmGetWindowAttribute(DWMWA_CLOAKED)` stays allowed) |
| **Windows synthetic input (`D4.1`)** | `SendInput`, `keybd_event`, `mouse_event` | `tiler-windows` | `SendInput` in `crates/tiler-windows/src/ffi/input.rs` ONLY, called strictly from `snapkey` `0xE8` Win-up release mask after an explicitly consumed `Win` chord (`keybd_event`/`mouse_event` forbidden; `prime_foreground_key` eliminated with zero synthetic retry on `SetForegroundWindow` failure per User 2026-12-04; test mouse helper gated `#[cfg(test)]`) |
| **Windows process handles** | `OpenProcess`, `PROCESS_SYNCHRONIZE`, `PROCESS_TERMINATE` | `tiler-windows` | `OpenProcess` only in `crates/tiler-windows/src/ffi/process.rs`; foreign opens strictly `PROCESS_QUERY_LIMITED_INFORMATION`. `PROCESS_SYNCHRONIZE` and `PROCESS_TERMINATE` only in constant `OpenProcess` arguments in `open_own_lifecycle`, after verifying the same executable, same user SID, same session, medium integrity, and exact creation key on a query-limited handle held across the privileged open. |
| **macOS synthetic events & focus** | `CGEvent::post`, code tokens `post_to_pid`, `post_to_psn`, `tap_post_event` (method or associated syntax), `CGEventPost`, `CGEventPostToPid`, `CGEventPostToPSN`, `CGEventTapPostEvent`, `AXUIElementPostKeyboardEvent`, `SLPSPostEventRecordTo` | `tiler-macos` | `CGEvent::post` in `crates/tiler-macos/src/space_switch_edges.rs` ONLY (Dock Space swipe & drag-transfer fallback per `docs/decisions/gaming.md`); `SLPSPostEventRecordTo` currently allowed in `crates/tiler-macos/src/ffi.rs`, to be narrowed to the dedicated focus-raise wrapper when `D3.4` splits `ffi/`; all other postings forbidden |
| **GNOME direct-scanout killer** | `disable_unredirect_for_display`, `disable_unredirect` | `gnome/src/` | **NONE (0 allowed)** |

Executable literals match the command word or an absolute path's basename,
including after simple `NAME=value` assignments. An assignment name alone
does not name an executable.

### 2.2 Part G1-B: Dynamic Runtime Anti-Cheat Verification (30 s Game + 1000 Hz Sweep)

Run on a physical host with a real 3D fullscreen game active for 30 s (10 s
steady-state + 10 s 1000 Hz mouse sweep + 10 s rapid WASD, **zero** OmniTiler
chords pressed):

- **Windows 11 x64 (Zero `OpenProcess` on Game PID + Zero `SendInput`)**:
  - **Inbox zero-install ETW check** (run from elevated PowerShell 7 solely for
    the kernel audit trace, while `omnitiler.exe` runs at ordinary medium
    integrity):
    ```powershell
    # 0. Resolve target PIDs before the 30 s play window (shipping binary: omnitiler.exe)
    $omnitilerPid = (Get-Process -Name omnitiler).Id
    $gamePid = (Get-Process -Name REPLACE_WITH_GAME_PROCESS).Id
    # 1. Start kernel OpenProcess audit session (keyword 0x10 narrows to OpenProcess)
    logman create trace omnitiler_ac -p Microsoft-Windows-Kernel-Audit-API-Calls 0x10 4 -o "$env:TEMP\omnitiler_ac.etl" -ets
    # 2. Play 30 s (10 s idle + 10 s 1000 Hz mouse sweep + 10 s rapid WASD, no OmniTiler chords)
    # 3. Stop trace, filter Event ID 5 (OpenProcess), and clean up temporary .etl
    logman stop omnitiler_ac -ets
    Get-WinEvent -Path "$env:TEMP\omnitiler_ac.etl" -Oldest |
      Where-Object { $_.Id -eq 5 -and $_.Properties[0].Value -eq $gamePid -and $_.ProcessId -eq $omnitilerPid } |
      Measure-Object
    Remove-Item -Force "$env:TEMP\omnitiler_ac.etl"
    ```
  - Optional user-owned supplement: Sysinternals Process Monitor (`Procmon64.exe`)
    filtered to `Process Name is omnitiler.exe` and `Operation is Process Open`
    with `Detail` containing the game PID (listed in
    [docs/windows-dev-environment.md](../windows-dev-environment.md) per
    Approved Decision `GD.2`).
  - **Pass**: `Count == 0` `OpenProcess` calls targeting `$gamePid` during the
    30 s steady-state/sweep window; `omnitiler` `--trace` diagnostic pass shows
    `snap-callback` `mask_sends == 0`, `dropped == 0`, `cb_outbox_dropped == 0`,
    and `0` writes to game HWND (also verify `Win+G`/`F11` Xbox containment
    behavior per `docs/decisions/gaming.md:30`).
- **macOS 15+ (`arm64`)**:
  - Confirm SIP and Gatekeeper enabled:
    ```zsh
    csrutil status
    spctl --status
    ```
  - Confirm zero injected dylibs (`DYLD_INSERT_LIBRARIES` unset; zero Dock SA).
  - Run 30 s fullscreen play (once native fullscreen Space, once borderless
    fullscreen) with OmniTiler diagnostic logging enabled on a separate pass.
  - **Pass**: SIP `enabled`, Gatekeeper `enabled`, `0` `CGEvent::post`, `0`
    `SLPSPostEventRecordTo`, and `0` `AXUIElementSetAttributeValue` calls
    targeting the game PID.
- **KDE Plasma (Wayland)**:
  - Verify no synthetic-input daemon (`ydotoold`) is running during the check.
  - Capture KWin user journal (`omnitiler:`) across the 30 s window.
  - **Pass**: `0` frame/focus/stacking/desktop writes targeting the game window,
    `0` border/underlay/preview repaints, `0` per-mouse-tick D-Bus dispatches.
- **GNOME (48+ Wayland)**:
  - Capture `gnome-shell` / `omnitiler` user logs across the 30 s window.
  - **Pass**: `0` `move_resize_frame`/`activate` calls targeting the game
    `Meta.Window`, all overlay `St.Widget` actors have `visible === false`, `0`
    synthetic input calls.

---

## 3. Leg G2 -- Exclusive & Borderless Fullscreen Non-Interference + Explicit User Control

Run on every platform with **two** subjects:
1. **`tiler-live-fixture` fullscreen** (scoped fixture leg per platform live
   testing guide: `--scope-class OmniTilerTestWindow` on KDE/GNOME,
   `--scope-exe tiler-live-fixture.exe` on Windows, signed bundle
   `--scope io.github.omnitiler.live-fixture` on macOS).
2. **1 real 3D game per OS** (user-run unscoped physical session), covering
   **both** **Borderless Windowed Fullscreen** and **Exclusive / Native
   Fullscreen** (on macOS: both borderless `AXFullScreen == false` covering
   `full_rect` with caption-button absence per [macos.md](../decisions/macos.md#borderless-fullscreen-detection)
   on a `User` Space AND native fullscreen Space `AXFullScreen == true`).

### Step-by-Step Acceptance Checklist (Run for Both Fullscreen Modes)

1. **G2.1 Launch & Steady-State Non-Interference**:
   - Stage 2 ordinary tiled windows on Workspace 1. Launch the subject in
     fullscreen on Workspace 1.
   - **Pass**:
     - Game/fixture occupies full monitor geometry uncropped.
     - `0` frame/size writes, `0` unasked focus changes, `0` stacking writes,
       and `0` workspace moves targeting the fullscreen window.
     - `0` OmniTiler border, group underlay, drag preview, or overlay panel
       pixels visible over the fullscreen window.
     - On dual-monitor hosts: focusing/tiling windows on Output 2 never resizes,
       refocuses, un-fullscreens, or overlays the fullscreen window on Output 1.
2. **G2.2 Explicit Workspace Switch Away & Return**:
   - With the fullscreen subject focused, press the explicit OmniTiler
     workspace-switch chord (`Meta+2` / `Ctrl+2`).
   - **Pass**: chord reaches `tiler-core` (not locally dropped), host switches
     cleanly to Workspace 2, desktop is immediately usable with zero black
     screen or stuck overlay.
   - Press `Meta+1` / `Ctrl+1` (or macOS indicator/return chord) to return.
   - **Pass**: fullscreen subject returns cleanly to foreground fullscreen with
     `0` frame writes, `0` overlay leaks, and intact input/audio.
3. **G2.3 Explicit Move Fullscreen Window to Another Workspace**:
   - With the fullscreen subject focused, press the explicit send-follow chord
     (`Meta+Shift+2` / `Ctrl+Shift+2`).
   - **Pass**:
     - **KDE, GNOME, Windows**: window moves to Workspace 2 remaining
       fullscreen with untouched geometry and zero overlays; Workspace 1's
       ordinary tiles reflow cleanly.
     - **macOS**: borderless fullscreen on a `User` Space moves cleanly (or
       refuses truthfully under multi-display/capability fence); native
       fullscreen Space (`AXFullScreen == true`) reports truthful refusal per
       [docs/decisions/macos.md](../decisions/macos.md#fullscreen-games) without
       exiting fullscreen or disrupting the game.
4. **G2.4 Fullscreen Exit, Windowed-Game Tiling, and Re-Entry**:
   - Switch the game from Fullscreen -> Windowed mode (ordinary bordered
     window).
   - **Pass**: OmniTiler immediately manages the windowed game as an ordinary
     tiled window (tiles cleanly, displays active border, responds to focus,
     move, and float chords).
   - Switch back Windowed -> Borderless Fullscreen and -> Exclusive/Native
     Fullscreen.
   - **Pass**: OmniTiler immediately drops border/underlay/tiling on the game
     with zero stale border residue and zero resize fight.
5. **G2.5 Windows `0xE8` Release-Mask Boundary (`D4.1`)**:
   - Over the focused fullscreen game, press an explicitly bound `Win` chord
     (`Win+2` -> `Win+1`): verify Start menu does **not** open on `Win`-up
     (single `0xE8` mask permitted). Press ordinary non-bound keys (`WASD`,
     `Shift`, `Space`, `Esc`): verify `0` `SendInput` events.

---

## 4. Leg G3 -- 60 s Fixed-Scene + 1000 Hz Mouse Sweep Performance Baseline (`34 M` / `WGM-04`)

### 4.1 Mandatory Pre-Measurement Code Prerequisites

Do **not** record Wave 4 baselines until each platform's known P0 gaming
regressions are fixed:

| Platform | Prerequisites That Must Land Before Leg G3 Measurement |
| --- | --- |
| **KDE Plasma** | Already landed: `ActiveWindowBorderEffect::onMouseChanged` early return, cached accent, `paintScreen()` removed, `isActive()` / `blocksDirectScanout()` returning `false`; event-driven tray snapshots and `kwinrc` watch instead of 1 Hz polling; asynchronously tracked `org.kde.KWin` owner in `presentationfacts.cpp` / `gesturefacts.cpp`; detach `cursorPosChanged` while the foreground window is fullscreen. Remaining Wave 2B (`J1`): remove local pre-core shortcut drops (`world-shortcuts.ts`). |
| **GNOME 48+** | Wave 3 M1-M3: strict `.hide()` (`visible = false`, never `opacity = 0`) on all `St.Widget` overlays during fullscreen/Overview; zero `disable_unredirect_for_display`; zero stage motion listener when `focusFollowsCursor` off (and fullscreen output short-circuit when on); `nonOverlayPager: true`. |
| **Windows 11** | Wave 0/2C: `FfcWakeFilter` recoupling fix (`raw_input.rs`); `SWP_ASYNCWINDOWPOS` (`D4.2`); remove pre-core fullscreen shortcut drops (`run_loop_tick.rs`); delete `ffi/cloak.rs` and `AttachThreadInput` (`D4.3`); migrate `log_sink.rs` onto `tiler-log`; ship binary as `omnitiler.exe` (`P1`). |
| **macOS 15+** | Wave 0/2D (`J1`, `L1`): park `cursor_observer.rs` indefinitely when FFC off or `game_paused == true`; replace 250 ms lock polling with event-driven session/lock notifications; drop residual idle wakeups from 17.4/s to `<= 2.0/s`; suspend 1.0 s `SCOPED_BACKSTOP_INTERVAL` during fullscreen; fix P1 Mission Control black main display and enable targeted Dock swipe (`D3.2`); ship binary as `omnitiler` (`P1`). |

### 4.2 Per-OS Tooling & Repeatable Commands

All commands respect `AGENTS.md` dependency rules (user owns external installs
on Windows/macOS and host Linux gaming tools; see Approved Decision `GD.2`).

#### Windows 11 x64 (`WGM-04` / `M16`)

- **Frame-time CSV** (A1, B1, A2, B2):
  - *Primary (approved `GD.2`, listed in [docs/windows-dev-environment.md](../windows-dev-environment.md))*:
    Intel PresentMon v2+ CLI (run from an elevated PowerShell 7 prompt):
    ```powershell
    PresentMon.exe --process_name Game.exe --output_file run_B1.csv --timed 60 --terminate_after_timed --no_console_stats
    ```
    Extract `MsBetweenPresents` median (p50), p99, true **1%-low FPS**
    (`1000 / mean(worst 1% of MsBetweenPresents)` - not `1000 / p99`), max spike
    count, and confirm `PresentMode` stays `Hardware: Independent Flip` /
    `Hardware Composed: Independent Flip` in `B1`/`B2` whenever it holds in
    `A1`/`A2`.
  - *Zero-install inbox fallback*: Game built-in benchmark CSV/summary (if
    supported).
- **OmniTiler CPU% & context switches** (zero-install inbox PowerShell 7, run
  concurrently with each `B1`/`B2` 60 s window; note `Context Switches/sec`
  aggregates voluntary + involuntary switches across all threads, so if
  `omnitiler-input` inflates the sum during WASD, verify owner-thread switches
  separately via `--trace` or WPR):
  ```powershell
  $p = Get-Process -Name omnitiler
  $t0 = $p.TotalProcessorTime.TotalMilliseconds
  $csw = Get-Counter '\Thread(omnitiler/*)\Context Switches/sec' -SampleInterval 1 -MaxSamples 60
  $p.Refresh()
  $t1 = $p.TotalProcessorTime.TotalMilliseconds
  [PSCustomObject]@{
      CpuPct1Core = [math]::Round(($t1 - $t0) / 60000.0 * 100.0, 4)
      SteadyCswPerSec = [math]::Round((($csw[0..24] + $csw[45..59]) | ForEach-Object { ($_.CounterSamples.CookedValue | Measure-Object -Sum).Sum } | Measure-Object -Average).Average, 2)
      SweepCswPerSec  = [math]::Round(($csw[25..34] | ForEach-Object { ($_.CounterSamples.CookedValue | Measure-Object -Sum).Sum } | Measure-Object -Average).Average, 2)
  }
  ```
- **Hook callback p99 latency** (separate 15 s diagnostic pass in a fresh
  `--trace` owner, with 10 s rapid WASD + Space, never combined with A/B/A/B
  frame-time runs): read the cumulative keyless histogram on the final
  `snap-callback` line. Require `cb_timing_count > 0`, `cb_timing_p99_us <= 50`,
  `cb_timing_max_us <= 500`, and zero `dropped`, `cb_outbox_dropped`,
  `cb_timing_saturated` and `mask_sends`. `cb_timing_bands` contains cumulative
  counts at inclusive upper bounds in ceiling microseconds; elapsed time
  includes the downstream hook chain on pass-through. The histogram covers all
  `WH_KEYBOARD_LL` invocations while armed and records no key identities.
  `entries[]` and its `max_duration_us` cover only the existing privacy-filtered
  diagnostic entries, not ordinary typing. Counts publish on ordinary owner
  turns, with no diagnostic wake; if needed, use a window/focus event after
  the typing window to flush the final summary before stopping the owner.
  Zero reported drops alone does not establish absence of silent hook eviction.

#### KDE Plasma (Wayland, KWin 6.6+, `34 M`)

- **Frame-time CSV** (A1, B1, A2, B2):
  - *Primary (host-side optional user tool per Approved Decision `GD.2`; never added to `devenv.nix`)*:
    Launch game with MangoHud headless CSV logging (`no_display` avoids adding
    an overlay):
    ```sh
    MANGOHUD=1 MANGOHUD_CONFIG="no_display,output_folder=$RUN_DIR,log_duration=60,autostart_log=5" <game_launch_cmd>
    ```
  - *Zero-install fallback*: Game built-in benchmark CSV.
- **OmniTiler & `kwin_wayland` CPU% + steady-state/sweep wakeups** (zero-install
  Linux `/proc`, sampled across the 60 s window):
  ```sh
  # Resolve KWin PID via D-Bus per docs/live-kwin-testing.md:
  # KWIN_OWNER=$(busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus GetNameOwner s org.kde.KWin | awk '{print $2}' | tr -d '"')
  # KWIN_PID=$(busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus GetConnectionUnixProcessID s "$KWIN_OWNER" | awk '{print $2}')
  # Sample /proc/$PID/stat (utime=field 14, stime=field 15, CLK_TCK=$(getconf CLK_TCK))
  # and sum voluntary_ctxt_switches across ALL threads (/proc/$PID/task/*/status,
  # NOT only main-thread /proc/$PID/status) at t=0s, t=25s, t=35s, t=45s, t=60s.
  ```
  Compute:
  - `cpu_pct_1core = ((u1+s1) - (u0+s0)) / (CLK_TCK * 60.0) * 100.0` for both
    `omnitiler` and `kwin_wayland`.
  - `steady_wakeups_per_s = ((vcsw_25 - vcsw_0) + (vcsw_60 - vcsw_45)) / 40.0`
    and `sweep_wakeups_per_s = (vcsw_35 - vcsw_25) / 10.0` for `omnitiler`.
- **Direct scanout proof (separate 10 s non-benchmarked pass)**:
  Verify direct scanout engages on the fullscreen game in both `A` and `B` via
  a short 10 s `QT_LOGGING_RULES="kwin_wayland_drm.debug=true"` journal capture
  confirming no scanout fallback is triggered when OmniTiler is enabled (avoid
  opening `showDebugConsole` on single-monitor hosts, as the debug window itself
  can inhibit direct scanout).

#### GNOME (48+ Wayland, `34 M`)

- **Frame-time CSV** (A1, B1, A2, B2): Same MangoHud `no_display` CSV route (or
  game built-in benchmark CSV) as KDE.
- **OmniTiler & `gnome-shell` CPU% + wakeups** (zero-install Linux `/proc`):
  Same `/proc/<pid>/stat` and all-thread `/proc/<pid>/task/*/status`
  (`voluntary_ctxt_switches` sum) sampling at `t=0, 25, 35, 45, 60 s` for
  `omnitiler` and `gnome-shell`.
- **Mutter direct scanout (`unredirect`) proof (separate 10 s non-benchmarked
  pass)**:
  Start a dedicated GNOME Wayland test session with `MUTTER_DEBUG=kms` exported
  before `gnome-shell` starts (cannot be toggled live on a running session) and
  inspect user journal during fullscreen game play with OmniTiler enabled:
  ```sh
  journalctl --user -u org.gnome.Shell@wayland.service --since "30 seconds ago" | grep -E "scanout|unredirect|direct"
  ```
  - **Pass**: Mutter actively assigns direct scanout to the fullscreen game
    surface with OmniTiler enabled (identical to OmniTiler disabled); zero
    compositing fallback caused by `St.Widget` border/underlay/preview actors.

#### macOS 15+ (`arm64`, `34 M`)

Run G3 for **native fullscreen Space** (`AXFullScreen == true`) and verify CPU +
wakeups in **borderless fullscreen** (`AXFullScreen == false` covering
`full_rect` with caption-button absence per [macos.md](../decisions/macos.md#borderless-fullscreen-detection))
as well. Commands are copy-pasteable in plain `zsh` with literal placeholders
(per [docs/live-macos-testing.md](../live-macos-testing.md#user-run-physical-checks)).

- **Frame-time capture**:
  - *Primary*: Use a 3D game/benchmark with a per-frame CSV output (zero HUD
    overlay drawn) so p50, p99, true 1%-low FPS, and `> 2x p50` spike counts are
    computed directly from per-frame durations across `A1`, `B1`, `A2`, `B2`.
  - *Secondary (sanity-only, not sufficient alone for p99/spike gates)*:
    `MTL_HUD_ENABLED=1 MTL_HUD_LOGGING_ENABLED=1` draws an overlay HUD and logs
    ~1 Hz aggregate summaries (`com.apple.MetalPerformanceHUD`), not per-frame
    timestamps.
- **OmniTiler CPU% & interrupt wakeups** (zero-install inbox sampling, run
  concurrently with `B1` and `B2`):
  - **Primary wakeup gate (`proc_pid_rusage` / `powermetrics` interrupt wakeups)**:
    because `top idlew` can read `0-1/s` while real process interrupt wakeups
    are > 100/s ([macos-idle-wakeups.md](macos-idle-wakeups.md)), gate
    `<= 2.0 / s` steady and `<= 5.0 / s` sweep on
    `max(interrupt_wakeups_per_s, top_idlew_per_s)` across windows `1..25` +
    `46..60` (steady) and `26..35` (1000 Hz sweep):
    - *User-run physical gate command (user-only, never agent-run)*:
      ```zsh
      sudo powermetrics --samplers tasks --show-process-energy \
        --pid REPLACE_WITH_OMNITILER_PID -i 1000 -n 60
      ```
      Read `Intr wakeups/s` for the OmniTiler PID across the steady and sweep
      windows.
    - *Non-privileged agent/fixture sampler (scheduled in Wave 0 macOS P0s)*:
      once the lightweight `proc_pid_rusage` (`ri_interrupt_wkups`) wakeup
      sampler helper lands (`docs/backlog.md`), agent/fixture runs can sample
      the same interrupt-wakeup counter without `sudo`.
  - **CPU% & corroboration** (inbox `top -d` delta mode):
    ```zsh
    top -d -l 62 -s 1 -pid REPLACE_WITH_OMNITILER_PID -stats pid,command,cpu,idlew,csw
    ```
    Discard the first 2 samples (initial `top` delta), verify mean `cpu <= 0.5%`
    across the 60 samples, and confirm `top idlew` also stays within gate.

---

## 5. Leg G4 -- Sleep / Wake & Display Churn With Active Fullscreen Game (`N3 M`)

User-run physical check on every platform (normal unscoped OmniTiler session,
default settings):

1. **Setup**: Stage 2 ordinary tiled windows on Workspace 1. Launch the real 3D
   game in fullscreen on Workspace 1 (or Workspace 2).
2. **G4.1 Sleep / Wake & Lock / Unlock**:
   - Suspend the host to sleep for ~10 s while the fullscreen game is active;
     wake and unlock the session.
   - **Pass**:
     - OmniTiler process stays alive (zero crash, zero permanent exit/wedge,
       zero lost hook/tap/D-Bus registration).
     - Fullscreen game remains untouched (not tiled, not resized, zero border,
       underlay, drag preview, or panel overlay leak).
     - Pressing an explicit OmniTiler chord (`Meta+2` -> `Meta+1`, or `Ctrl+2`
       -> `Ctrl+1` on macOS default) switches away cleanly and returns to the
       game on the first press without restarting OmniTiler (verifying macOS
       `CGEventTap` and Windows `WH_KEYBOARD_LL` post-wake recovery; if the
       game itself exits fullscreen on OS suspend identically without
       OmniTiler, verify OmniTiler leaves it untouched and re-entering
       fullscreen stays clean).
     - Ordinary tiled windows remain intact and responsive.
3. **G4.2 Display Hotplug / Output Churn** (on multi-monitor host, or single
   output disconnect/reconnect where supported):
   - Disconnect secondary monitor (or power-cycle output) for 3 s, then
     reconnect while the fullscreen game remains active on the primary display.
   - **Pass**:
     - Zero crash, zero black screen, zero stuck overlay.
     - Fullscreen game remains untouched on its output.
     - Reconnected output's workspace ring recovers cleanly and responds to
       explicit OmniTiler focus/move/workspace chords.
4. **Teardown**: Exit the game, confirm normal tiling resumes on Workspace 1,
   stop OmniTiler cleanly per the OS live-testing guide, and confirm zero
   residue.

---

## 6. Compact Evidence Record Template (Wave 4 Sign-Off)

Copy this section into the Wave 4 release-evidence record (keeping raw CSVs and
logs local / gitignored; commit only the compact summary tables with generic
environment classes per `AGENTS.md`).

### 6.1 Run Metadata (Generic Only -- No Local Paths/Hostnames)

| Platform | OS Release Class | GPU Class | Display & Refresh Class | Mouse Class | Workload Class (Game + Modes) | Commit SHA & Profile |
| --- | --- | --- | --- | --- | --- | --- |
| KDE Plasma | `KDE Plasma 6.6+ Wayland` | `<vendor class>` | `<topology/Hz>` | `1000 Hz` | `<3D engine, borderless + exclusive>` | `<sha> (release)` |
| GNOME | `GNOME 48+ Wayland` | `<vendor class>` | `<topology/Hz>` | `1000 Hz` | `<3D engine, borderless + exclusive>` | `<sha> (release)` |
| Windows | `Windows 11 x64` | `<vendor class>` | `<topology/Hz>` | `1000 Hz` | `<3D engine, borderless + exclusive>` | `<sha> (release)` |
| macOS | `macOS 15+ arm64` | `Apple Silicon integrated` | `<topology/Hz>` | `1000 Hz` | `<3D Metal, borderless + native FS>` | `<sha> (release)` |

### 6.2 4-Platform Leg Sign-Off Matrix

| Leg / Gate | KDE Plasma | GNOME 48+ | Windows 11 | macOS 15+ |
| --- | --- | --- | --- | --- |
| **G1-A**: Static CI symbol/API guardrail | `PASS/FAIL` | `PASS/FAIL` | `PASS/FAIL` | `PASS/FAIL` |
| **G1-B**: Dynamic anti-cheat (0 `OpenProcess` / 0 unapproved input / SIP-on) | `PASS/FAIL` | `PASS/FAIL` | `PASS/FAIL` | `PASS/FAIL` |
| **G2**: Fixture + real game (borderless + exclusive) non-interference & explicit chords | `PASS/FAIL` | `PASS/FAIL` | `PASS/FAIL` | `PASS/FAIL` |
| **G3**: 60 s A/B/A/B CPU, wakeups, frame-time, spikes & direct scanout / hook latency | `PASS/FAIL` | `PASS/FAIL` | `PASS/FAIL` | `PASS/FAIL` |
| **G4**: Sleep/wake + monitor hotplug with active fullscreen game | `PASS/FAIL` | `PASS/FAIL` | `PASS/FAIL` | `PASS/FAIL` |

### 6.3 Paired A/B/A/B Raw Metrics (One Table per Platform)

| Metric | `A1` (OFF) | `B1` (ON) | `A2` (OFF) | `B2` (ON) | `mean(B) - mean(A)` | Gate | Verdict |
| --- | ---: | ---: | ---: | ---: | ---: | --- | --- |
| OmniTiler CPU% (1 core, 60 s) | -- | `<v>` | -- | `<v>` | `<mean B>` | `<= 0.5%` | `PASS/FAIL` |
| Compositor CPU% (KDE/GNOME) | `<v>` | `<v>` | `<v>` | `<v>` | `<delta>` | `<= +1.0%` | `PASS/FAIL` |
| Steady wakeups/s (`0..25, 45..60 s`) | -- | `<v>` | -- | `<v>` | `<mean B>` | `<= 2.0 / s` | `PASS/FAIL` |
| 1000 Hz sweep wakeups/s (`25..35 s`) | -- | `<v>` | -- | `<v>` | `<mean B>` | `<= 5.0 / s` | `PASS/FAIL` |
| Frame-time p50 (ms) | `<v>` | `<v>` | `<v>` | `<v>` | `<delta ms (%)>` | `<= max(+1.0%, +0.10 ms)` | `PASS/FAIL` |
| Frame-time p99 (ms) | `<v>` | `<v>` | `<v>` | `<v>` | `<delta ms (%)>` | `<= max(+2.0%, +0.25 ms)` | `PASS/FAIL` |
| 1%-low FPS | `<v>` | `<v>` | `<v>` | `<v>` | `<delta %>` | `<= -2.0%` | `PASS/FAIL` |
| New periodic spikes (`> 2x` p50) | `0` | `<n>` | `0` | `<n>` | `<n>` | `0` | `PASS/FAIL` |
| Direct scanout / Indep. Flip | `<Y/N>` | `<Y/N>` | `<Y/N>` | `<Y/N>` | preserved | `100%` | `PASS/FAIL` |
| Platform extra (Win LL p99 us / macOS borderless idlew) | -- | `<v>` | -- | `<v>` | `<v>` | `<= 50 us` / `<= 2.0 / s` | `PASS/FAIL` |

---

## 7. Approved Decisions (`2026-12-02`)

1. **`GD.1` -- Quantitative Pass/Fail Gate Thresholds (Approved Option A)**:
   - Adopt the Section 1.3 0.1 quantitative gaming pass/fail thresholds:
     `OmniTiler CPU <= 0.5% of 1 core`, `compositor delta <= +1.0%`,
     `steady-state wakeups <= 2.0/s`, `1000 Hz sweep wakeups <= 5.0/s`,
     `p50 frame-time delta <= max(+1.0%, +0.10 ms)`,
     `p99 frame-time delta <= max(+2.0%, +0.25 ms)`,
     `1%-low FPS drop <= 2.0%`, `0` new periodic spikes (`> 2x` p50), `100%`
     Wayland direct scanout / Windows `Hardware: Independent Flip` preservation,
     Windows `WH_KEYBOARD_LL` `p99 <= 50 us` / `max <= 500 us` / `0` drops, and
     `0` unauthorized process/input calls (`0` `OpenProcess` on game PID, `0`
     unsolicited `SendInput`, SIP enabled on macOS).
2. **`GD.2` -- Optional External Frame-Time & Process-Audit Tools (Approved Option A)**:
   - **Windows**: Intel PresentMon CLI (`PresentMon.exe`, for Leg G3 frame-time
     and `PresentMode` verification) and optional Sysinternals Process Monitor
     (`Procmon64.exe`, supplement to inbox `logman` ETW for Leg G1-B) are listed
     in [docs/windows-dev-environment.md](../windows-dev-environment.md) as
     user-owned optional gaming verification tools (user performs installs).
   - **Linux (KDE & GNOME)**: Keep **MangoHud** (`no_display` CSV logger) as a
     host-side optional user tool outside `devenv.nix` (games run against the
     host driver stack), alongside zero-install `/proc` and `MUTTER_DEBUG=kms`.
   - **macOS**: Zero external tools (`MTL_HUD_ENABLED=1` / built-in game CSV +
     inbox `top` / optional `powermetrics`).
