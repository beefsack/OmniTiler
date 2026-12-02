# Backlog

Pending work only, organized around the 5-wave roadmap to a unified 4-platform
`v0.1.0` release. Completed and superseded history lives in Git.

Live testing follows the applicable platform guide
([KDE](live-kwin-testing.md), [Windows](live-windows-testing.md),
[macOS](live-macos-testing.md)): fixture-driven live legs use
`tiler-live-fixture` scoped fixture-only, and physical acceptance is
user-owned.

Host-environment tags mark the technical environment required to build, test,
or verify an item:

- `[host: any]`: platform-independent Rust (`tiler-core`, `tiler-protocol`,
  `tiler-settings`, `tiler-log`); builds and tests offline on any OS.
- `[host: linux]`: Linux toolchain (`devenv`/Nix, Callgrind, C++ ASan/UBSan,
  KWin/GNOME offline TS tests, Linux packaging checks); no live DE required.
- `[host: kde]`: live KDE Plasma / KWin Wayland session.
- `[host: gnome]`: GNOME 48+ Wayland host (`gnome-shell --devkit`/`--nested`
  or live GNOME session).
- `[host: windows]`: Windows 11 x64 host (MSVC/Win32 build/tests, Inno Setup,
  Windows live fixture / physical checks).
- `[host: macos]`: Apple Silicon macOS 15+ host (AppKit/AX/SkyLight
  build/tests, signed bundle, macOS live fixture / physical checks).
- `[host: all]`: requires verification across all four target hosts.
- `[external]`: external account/service action (SignPath.io, Apple Developer
  ID/Notary, OBS, EGO, release publication).

## Current goals

Prioritise by return toward these goals
([Focus and Return on Investment](principles.md#focus-and-return-on-investment)):

- Ship a unified 4-platform `v0.1.0` release covering **KDE Plasma (KWin 6.6+)**,
  **GNOME Shell 48+ (Wayland)**, **Windows 11 x64**, and **macOS 15+ (arm64)**
  ([release scope](decisions/platforms.md#unified-4-platform-01-release-scope)).
- Prove **One Core** and **Rust First** across all four platforms: zero
  OS-specific logic in `tiler-core`, shared Linux `tiler-broker`, unified
  safe-Rust `omnitiler-settings`, and shared `tiler-core::shortcuts` with real
  `COSMIC`, `Hyprland`, and `Sway` keymap profiles.
- Satisfy `absolute` [Gaming Compatibility](principles.md#gaming-compatibility)
  on every platform: fix hot-path polling/overhead first, then prove near-zero
  cost and anti-cheat safety on real hardware via Gaming Legs G1-G4 before 0.1.
- Protect 0.1 scope: tabbed window groups (`REQ-GRP-01..03`), KDE R21 steps
  0-2, macOS Virtualised workspaces, and GNOME tiler-owned workspaces remain
  cleanly post-0.1.

<a id="open-work"></a>
## Wave 0: Stop-the-Bleeding P0s, CI/Safety & Signing Kickoff

All lanes below can run in parallel. Exit gate: hermetic CI 100% green
(including Callgrind, C++ ASan/UBSan, `cargo fmt`, `module-boundary`, and
`*.test.mjs`) and all P0 live bugs fixed with offline regressions.

- **Core P0s & hygiene**:
  - `[host: any]` Fix `AttemptLaneV4::State` missing cap and duplicate-identity check (`crates/tiler-core/src/world_report_v4_checks.rs`).
  - `[host: any]` Pass already-computed `graded_effective_v4` from `world_admit_v4.rs` into `world_run_v4.rs` to eliminate duplicate grading/cloning.
  - `[host: any]` Apply review 7/8 M4 Desktop-return proof in `proves_bound_desktop_return` (including `staged.held_screens` non-empty check and unaffected-output / Shared-mode / non-explicit selection regressions).
  - `[host: any]` Fix post-exact-readback mismatch pinning a permanent frame clamp in `world_frames.rs` (avoid permanent `FrameMemory.clamped = true` after exact setter readback; rely on `FrameBurst` for real fighting).
  - `[host: any]` Land dedicated `cargo fmt --all` cleanup pass across the workspace.
- **CI, C++ safety (`D2.1`) & repo hygiene**:
  - `[host: linux]` Update `devenv.nix`: add `valgrind` (hermetic Callgrind report-cost CI) and `glib` (GNOME `glib-compile-schemas`); drop unused `license_finder`.
  - `[host: linux]` Remove owning raw pointers in KDE C++ (`activewindowborder.h`, `unifiedsettings_module.h`) and enable `-DOMNITILER_SANITIZERS=ON` (ASan + UBSan) in `kwin/native-effect/CMakeLists.txt`, `flake.nix`, and `.github/workflows/ci.yml` ([R21 decision](decisions/engine.md#kde-effect-rust-migration-sequence-r21)).
  - `[host: linux, windows]` Close CI gaps: run `node --test scripts/*.test.mjs`, `nix build .#checks.x86_64-linux.module-boundary`, `just check-portable`, `--locked` on Linux Rust CI, Windows PowerShell offline seam/mock checks, frozen-fixture SHA-256 verification, and Leg G1-A static anti-cheat audit ([gaming protocol](changes/gaming-verification-protocol.md)).
  - `[host: linux]` Clean repo/recipe baggage: remove tracked `dist/omnitiler-kwin.kwinscript*` and untracked root `CMakeFiles/` + empty `tests/`; strip Rust crates/`THIRD-PARTY-NOTICES` from `flake.nix` `nativeEffectSource`; drop dead `OMNITILER_VENDOR_DIR` / `THIRD-PARTY-NOTICES` from `omnitiler-native-effect` recipes; replace placeholder `noreply@example.com`.
- **KDE P0s**:
  - `[host: linux]` Fix `discover()` permanent-wedge bug (`kwin/src/world-entry.ts`) with offline recovery regression.
  - `[host: linux, kde]` Fix 4 live-broken v4 Appearance settings (`borderWidth`, `borderGap`, `borderRadius`, `underlayExtension` + `borderEnabled`/`underlayEnabled` in `kwin/src/world-settings-live.ts` and `activewindowborder.cpp`).
  - `[host: linux, kde]` Eliminate `ActiveWindowBorderEffect` gaming/compositor overhead (`onMouseChanged` early return when chord state unchanged, cached accent color in `updateBorder`, `addRepaintFull()` only on real change, remove empty `paintScreen()` override).
- **Windows P0s**:
  - `[host: windows]` Fix 1000 Hz `WM_INPUT` (`RIDEV_INPUTSINK`) owner-thread wake + `SHAppBarMessage` + `OpenProcess` storm on game PIDs (`ffi/tray.rs`, `observe.rs`, `run_loop.rs`, `pager_host.rs`).
  - `[host: windows]` Skip `EVENT_OBJECT_LOCATIONCHANGE` `snapshot_delivery` (`GetPropW`) when `--trace` is off and short-circuit while suspended.
  - `[host: windows]` Reconcile `SendInput(0xE8)` per [anti-cheat limits](decisions/gaming.md#anti-cheat-mechanism-limits) (`D4.1`): eliminate or strictly retry-gate `prime_foreground_key(0xE8)` so ordinary focus switches emit zero `SendInput`.
  - `[host: linux, windows]` Fix 9 `dead_code` Clippy warnings in `crates/tiler-windows/src/log_sink.rs` ([observability spec](changes/observability-and-diagnostics.md)).
- **macOS P0s**:
  - `[host: macos]` Fix `CFRunLoop::run_in_mode(..., true)` + self-pipe wake on `tap_runloop_pump`, `Phase1Observer::pump`, and `DockExitWatch::pump` (`ffi.rs`) to eliminate 20-40 ms stalls and 25-50 Hz idle worker wakes.
  - `[host: macos]` Fix 50 Hz idle/gaming wakeup bug in `crates/tiler-macos/src/runtime_log.rs:469,504` (replace `rx.recv_timeout(20ms)` with blocking `Condvar`/channel wait so idle wakeups satisfy the `<= 2.0/s` gaming gate; [observability spec](changes/observability-and-diagnostics.md)).
  - `[host: macos]` Fix the 3 live macOS 27 Space/send bugs (`workspace_send_native.rs` bridged `select_space`, `dock_swipe_select.rs` post-create trailing select, `workspace_send_managed.rs` false Desktop-N requirement before `bridged_available()`).
  - `[host: macos]` Protect borderless fullscreen games (`AXFullScreen == false` covering full display on a `User` Space) from auto-tiling (`native_facts.rs`, `world_builder.rs`, `native_tile_backend.rs`).
  - `[host: macos]` Fix ~1.0 s window-close freeze with bounded exponential CG-only recheck (`50 -> 100 -> 200 ms`) while `cg-alive` holds an AX-absent window; suspend 1 s `SCOPED_BACKSTOP_INTERVAL` during fullscreen games.
- **External signing & OBS lead-time kickoff**:
  - `[external]` Submit SignPath.io OSS application (verify Azure Artifact Signing fallback) ([Windows distribution](decisions/windows.md#windows-01-distribution-signing-and-uninstall-revert)).
  - `[external]` Verify Apple Developer ID Application certificate and App Store Connect Notary API key readiness ([macOS distribution](decisions/platforms.md#macos-01-distribution)).
  - `[external]` Provision OBS stable project (`home:omnitiler:stable` / `isv:omnitiler`) ([KDE packaging](decisions/kde.md#offline-packaging-and-release-delivery)).

## Wave 1: One Core Hardening, Shared Broker & Portable Settings/Shortcuts

Critical-path unlock: once Wave 1 lands, Wave 2 tracks (2A-2D) and Wave 3
(GNOME M1-M3) run in parallel. Exit gate: workspace tests, v4 conformance
fixtures, Callgrind report-cost gate, and `unsafe_guardrail` all green.

- **One Core & v4 contract cleanup**:
  - `[host: any, windows]` `D1.1`: Move Win32 shell/desktop/XAML surface strings out of `crates/tiler-core/src/window_classify.rs` into `tiler-windows` (`observe.rs`/`world_capture.rs`), keeping `tiler-core` 100% OS-string free ([classification](decisions/engine.md#classification-and-convergence-ownership)).
  - `[host: any, kde]` `D1.2`: Simplify idempotent `SettlementState` lanes (visibility/switch completion) to settle on observed desired-state match while keeping strict correlation for non-idempotent effects (focus, warp, native create/delete, ambiguous moves); bound/prune `member_predecessors`; add clean transient-fault recovery clearing ([settlement](decisions/engine.md#core-derived-native-settlement), [spec](changes/settlement-convergence-simplification.md)).
  - `[host: any, macos]` `D3.1`: Project macOS unhomed detached fullscreen slots through `WorldReplyV4.presentation.pager` (`detached_fullscreen_view: true`), route clicks via normal `WorldCommand` -> `WorldReplyV4.transfers`, emit redundant detached selection via `BatchDisposition`, and delete all 6 out-of-band Rust-only `WorldEngine` methods (`world_unhomed_fullscreen.rs`) ([detached fullscreen](decisions/contract.md#detached-fullscreen-return)).
  - `[host: any]` `D5.2` (core): Add platform-neutral `NativeSelectorScope::PrimaryOnly` to `tiler-core`, `tiler-protocol`, `world-contract.md`, and conformance fixtures; cover `non_overlay_pager: true` + `detached_fullscreen_view: false` and `warp: true` + `pointer_activity: None`.
  - `[host: any]` `D5.3` (core): Add platform-neutral absent/sandboxed PID vs unreadable PID distinction in `window_classify.rs` so KDE and Linux Flatpak clients (`pid == 0`) are never wrongly held ([GNOME PID](decisions/gnome.md#gnome-process-id-and-flatpak-handling)).
  - `[host: any]` `D8.3` (`REQ-SPC-04d`): Implement hydrated fixed-override durable tile base beneath native maximize across hint loss in shared core ([fixed-override decision](decisions/layout-and-admission.md#fixed-size-d7-durable-maximize-base)).
  - `[host: any]` `REQ-FOC-05` originless directional focus: resolve directional `CurrentFocus` to `NoFocus` in core only when authoritatively windowless (no logical cursor, no batch focus, no pending retained focus, no global focused window, complete inventory) with discriminating tests.
  - `[host: any, windows, macos]` Member `refused-before-call` disposition: merge reviewed member-only refusal for hotplug-invalidated sends (covering exhaustive `MemberDisposition` match on Windows, `retire_refused_follow` focusless binding, `ambiguous` exclusion, and macOS `PreCallDisplayRefusal` wiring).
  - `[host: any, windows]` Dead v3/transitional cull & splits: delete `ScreenView`, `view_echoes`, `WorldCommand::SwitchView`, `WorldCommand::Focus.direction`, 11 dead `CoreCommand` variants, `RequestFreshness`, `WORLD_CONTRACT_VERSION_V4`, `StagedV4Census::echoes`; crate-internalize `OneShotEffect`; migrate `tiler-windows` off `BatchSettlement` and delete it; move `world_stress*` out of `tiler-protocol` public API; fix `O(I*W)` scans in `project_intent_desired`; deduplicate `WorldEngine`/`WorldTransaction` queries; split `world_protocol.rs` and `world_report.rs`; replace `stderr`/`OnceLock`/4 `thread_local!` sinks in `world_diagnostics.rs` with zero-dependency `DiagnosticSink` ([observability spec](changes/observability-and-diagnostics.md)).
- **Shared Linux broker (`D5.1`)**:
  - `[host: linux]` Extract host-neutral safe-Rust `crates/tiler-broker/` (`#![forbid(unsafe_code)]`) from `crates/omnitiler/`, keeping `omnitiler` as the unified Linux binary (`omnitiler planner-service --host auto|kde|gnome`) ([shared broker](decisions/engine.md#shared-linux-broker-tiler-broker)).
  - `[host: linux]` Cache immutable session `bus_id` and compositor/same-UID auth via `NameOwnerChanged` (zero steady-state `dbus-daemon` auth RTTs).
  - `[host: linux]` Return lightweight summary metadata from `WorldBroker` (no hot-path JSON re-parsing for logging/`WorldWake`), wire `tiler-log` (`broker.log`), and add `SetLogLevel` / `GetSanitizedWorldSummary` control RPCs ([observability spec](changes/observability-and-diagnostics.md)).
  - `[host: linux]` Support optional `inlineCommands` on `DescribeWorld` (1-RTT batched keypresses) and same-owner session resume across GNOME screen-lock `disable()`/`enable()`.
- **Portable settings, `tiler-core::shortcuts` & shared observability (`D6.3`, `D8.4`)**:
  - `[host: any]` Promote `drag-preview.{enabled, color}`, `pager.highlight.{color, use-theme}`, and platform-neutral per-app exclusion/float rules into `tiler-core::settings_catalog`.
  - `[host: any, macos]` Build `crates/tiler-core/src/shortcuts.rs`: 73 logical `ActionId`s (53 primary + 20 advanced) across 7 categories, portable `Chord` parser/formatter/duplicate-detector, real `ShortcutProfile::{Cosmic, Hyprland, Sway}` tables (`DA.1`, `DA.2`), orthogonal `ConflictMode::{OverrideOs, KeepOs}` (`DA.3`), `BTreeMap<ActionId, Vec<Chord>>` user overrides, physical key-code based `Shift+Digit1..9` (`D8.4`), and macOS startup `TIS`/`UCKeyTranslate` letter table (`DA.4`) ([shortcuts](decisions/reference-and-shortcuts.md#shared-shortcut-defaults-and-conflict-model), [spec](changes/shortcuts-catalog-and-profiles.md)).
  - `[host: any]` Create `crates/tiler-settings/` (safe Rust): unified versioned JSON v2 schema (Windows + macOS), validation via `settings_catalog`, live-diff, corrupted-config backup/recovery, and `SettingsHostBackend` trait.
  - `[host: any]` Create `crates/tiler-log/` (`std`-only zero-wakeup `2 x 5 MiB` rotating sink, lock-free `PanicDiagGuard`, live `AtomicU8` level switch, `Scrubber`) plus `crates/tiler-settings/src/diagnostics.rs` and `omnitiler diagnostics` 1-click local `.zip` exporter ([observability spec](changes/observability-and-diagnostics.md)).

## Wave 2: Unified Settings App & KDE/Windows/macOS Modernization

Tracks 2A-2D run in parallel with Wave 3 (M1-M3). Exit gate: unified
`omnitiler-settings` runs on KDE, Windows, and macOS with full Keybindings UX
and Tier-1 profiles; all three ports pass offline and fixture suites with major
responsiveness gains.

- **Track 2A - Unified `omnitiler-settings` (`D6.1`, `D6.2`, `D7.4`, `D8.4`)**:
  - `[host: all]` Build `crates/tiler-settings-ui/` -> colocated safe-Rust `omnitiler-settings` binary (`iced` with `default-features = false` + `tiny-skia`, `#![forbid(unsafe_code)]`; verify `cargo deny check licenses`, add `fontconfig` to `devenv.nix` if needed) ([unified Settings](decisions/settings.md#unified-settings-app-and-save-model), [spec](changes/omnitiler-settings-architecture.md)).
  - `[host: all]` Implement 6-section sidebar UX (`Tiling`, `Workspaces & Displays`, `Appearance` with live mini-preview and color pickers, `Keybindings` with search/category pills/click-to-record multi-chord chips/inline conflict drawers, `Apps & Gaming`, `System` with System Health checklist, corrupted-config recovery banner, `Diagnostics` card with manual `Debug logging` toggle + 1-click Export ([observability spec](changes/observability-and-diagnostics.md)), 1-click "Restore OS defaults before uninstall" `D8.4`, and Windows/macOS opt-out passive daily GitHub Releases check `D7.4`).
  - `[host: all]` Implement `D6.2` save semantics: instant live-apply with quiet inline "Saved" indicator (no modal popups) for ordinary settings; explicit Apply/Restore confirmation for host OS mutations.
  - Wire thin host entry shims and delete legacy UIs:
    - `[host: linux, kde]` KDE: replace ~3,500-LOC C++ KCM UI + `tiler-kde-settings-exporter` + legacy `kwin/contents/ui/config.ui` with ~80-LOC `KCModule` launcher + tray Settings spawn + `.desktop`.
    - `[host: windows]` Windows: delete ~4,000-LOC raw Win32 `settings_ui/` + `ffi/settings_*.rs` and launch `omnitiler-settings` from tray.
    - `[host: macos]` macOS: launch `omnitiler-settings` from menu-bar indicator (`Cmd+,`), adopt unified JSON v2 with live hot-reload (closing 15/21 missing settings), and surface Stage Manager / `mru-spaces` warnings.
- **Track 2B - KDE performance, layering & safe-Rust reconciler (`D2.2`, `D6.4`)**:
  - `[host: linux, kde]` `D6.4`: Replace 5,952-LOC C++ `shortcutreconciler` with ~600-LOC safe-Rust (`zbus`) KGlobalAccel reconciler in the KDE settings backend; collapse `-arrow`/`-symbol` duplicates into multi-sequence logical actions, unlocking inline KDE rebinding ([KDE reconciler](decisions/kde.md#kde-safe-rust-shortcut-reconciler)).
  - `[host: linux, kde]` Eliminate KDE jank: stop blocking `applyWorldReply` on serial `TakeCommandResult`; expedite drag motion/terminal release at 0 ms (removing 120 ms debounce lag); remove double synchronous `capture()` on resize/migration shortcuts; index `windowList()` once per apply pass; replace `kreadconfig6` subprocesses in `tray.rs` with direct INI reads.
  - `[host: linux, kde]` Fix layering/reliability defects: delete adapter-side B9 `submitFloat` policy, dead `isFixedSizeWindow`, and dead `bspwm` stub; remove local pre-core shortcut drops over fullscreen/state; implement observed-arrival `switchSettled` completion (`D2.2`); fix sticky-from-tile placement (`E10`); add script-side output scale/geometry listener for effect-absent mode (`N1`); split `world-entry.ts` into cohesive modules; clean 129 QV4 startup warnings, add runtime `debugLogging` gate + filtered `journalctl` reader, and retire `/tmp/omnitiler-planner-dev.*.log` accumulation ([observability spec](changes/observability-and-diagnostics.md)).
- **Track 2C - Windows jank, layering, reliability & cleanup (`D4.2`, `D4.3`)**:
  - `[host: windows]` `D4.3`: Delete `winarrow`, `cloak` + `ffi/cloak.rs`, `test_window` + `ffi/test_window.rs` + `tiler-test-window`, legacy `*-proof` dual paths, dead `attach_thread_input`, and obsolete Windows PowerShell proof scripts; migrate remaining `lifecycle.rs` helper test onto `tiler-live-fixture`; move `ffi/pager_trace.rs` out of `ffi/`; gate `fake.rs` under `#[cfg(test)]` ([Windows retirement](decisions/windows.md#windows-spike-and-legacy-harness-retirement)).
  - `[host: windows]` Eliminate Windows jank: adopt `SWP_ASYNCWINDOWPOS` non-blocking multi-window moves settled via `EVENT_OBJECT_LOCATIONCHANGE` (`D4.2`); batch workspace hide/reveal recovery ledger commits and remove blocking 25 ms `poll_visibility` sleeps; replace 6-bucket category reordering with press-order core FIFO batching (`run_accepted_v4_batched`); replace 100 ms `GESTURE_SAMPLE_MS` drag timer with event-driven motion; replace `snapkey` arm-polarity remapper with flat `HashMap<(ModifierMask, VirtualKey), ActionId>`.
  - `[host: windows]` Reliability & layering: remove pre-core command drops over fullscreen/elevated (`run_loop_tick.rs` + 11 dispatchers); add `WM_POWERBROADCAST` + `WM_WTSSESSION_CHANGE` sleep/wake/lock recovery and silent `WH_KEYBOARD_LL` eviction recovery; migrate `tiler-windows` from synchronous `log_sink.rs` onto `tiler-log` (`daemon.log`) + control-pipe `SetLogLevel`/`GetSanitizedWorldSummary` ([observability spec](changes/observability-and-diagnostics.md)); fix `tiler-live-fixture/src/win.rs` maximize-clear readback; update Windows first-float-in-place unit tests; split `world_diff.rs` and `world_tick.rs`.
- **Track 2D - macOS speed, 0.1 features, reliability & cleanup (`D3.2`, `D3.3`, `D3.4`)**:
  - `[host: macos]` `D3.4`: Move 49 fixture/probe/live-leg modules (~52,305 LOC) out of `crates/tiler-macos/src/` into `crates/tiler-macos-harness/`; delete dead `engine.rs` and obsolete probes (`textedit_post.rs`, `space_direct_probe.rs`, and `mc_presentation_trace.rs` after black-screen fix); extract ~3,800 safe LOC out of `ffi.rs` into `#![forbid(unsafe_code)]`, split `ffi/` submodules, and consolidate onto `objc2-core-*` ([harness extraction](decisions/development.md#macos-live-fixture-harness-cost)).
  - `[host: macos]` `D3.2` & `D3.3` Native Spaces acceleration & bug fixes: universalize targeted Dock swipe (`os_major >= 27` with automatic zero-post MC AX fallback + Settings toggle) across indicator clicks, trailing reuse, bridged sends, and N displays; replace 200 ms `await_snapshot`/bridged-send polls with `SpaceSelectLatch`; diagnose and fix P1 Mission Control black main display and Desktop-selection-while-other-display-fullscreen gate; fix detached-fullscreen entry `?` flash transition hold and pending/refusal indicator feedback; batch `InputAction`s via `handle_report_checked(..., &batch)` and stop waking idle workers (`world_dispatch.rs`); migrate `tiler-macos` from `StderrSink` + hot-path `eprintln!` onto `tiler-log` (`~/Library/Logs/OmniTiler/daemon.log`) + `control.sock` `SetLogLevel`/`GetSanitizedWorldSummary` ([observability spec](changes/observability-and-diagnostics.md)); deduplicate `cg_window_list_basic()`.
  - `[host: macos]` Missing 0.1 first-class features & reliability: wire production group underlay (`GroupUnderlayCarrier` + `chord_held`); implement passive native title-bar drag producer (`DRAG_LIVE_ACCEPTED`); lift single-display send fence for multi-display bridged sends and M8 cross-output moves; wire `NSWorkspaceWillSleepNotification` / `DidWake` and TCC-loss open-failure recovery loop (instead of permanent exit); fix `ToggleWorkspaceTiling` pre-core drop; wire `tiler-core::shortcuts` custom rebinding into `CGEventTap`.

## Wave 3: GNOME 48+ Pre-0.1 Core Validation (M1-M4)

M1-M3 depend only on Wave 1 and run in parallel with Wave 2; M4 joins Track 2A
(`omnitiler-settings`). Exit gate: GNOME 48+ Wayland runs end-to-end on shared
`tiler-core` + `tiler-broker` + `omnitiler-settings` with zero GNOME-specific
core logic and passes fixture, lock/unlock, and direct-scanout checks
([GNOME decisions](decisions/gnome.md)).

- `[host: linux, gnome]` **M1 (Minimal vertical slice)**: `gnome/` TypeScript ESM extension (`omnitiler@omnitiler.com`, `compat.ts` for GNOME 48/49/50+, `just dev-gnome`), async `Gio.DBus` client + `bus_watch_name` bounded recovery, `observe.ts` (`Meta.Window`, `DisplayConfig` `OutputIdentity`, `WeakMap` workspace IDs, `--scope-class OmniTilerTestWindow`, `FactName::ProcessId` in `unavailableFacts`), `apply.ts` (`move_resize_frame`, Overview deferral, 0 ms expedited capture), offline Vitest v4 conformance suite.
- `[host: gnome]` **M2 (Workspaces, keybindings, drag & gaming safety)**: Native Mutter workspaces (`AllOutputs` + `NativeSelectorScope::PrimaryOnly`, `workspaces-only-on-primary` re-handshake, `is_always_on_all_workspaces()` sticky), `Main.wm.addKeybinding` with 1-RTT `inlineCommands` batching + reversible GSettings conflict backup via `NativePreimageStore` (never overriding `Super+L`, automatic restore in `disable()`), `grab-op-begin/end` drag-and-drop (0 ms terminal dispatch), `Clutter.Seat.warp_pointer` + FFC, strict `is_fullscreen()` non-interference.
- `[host: gnome]` **M3 (Live-anchored overlays & pager)**: `St.Widget` live-anchored border (`GObject.Binding` on `Meta.WindowActor`), group underlay below lowest member, drag preview, strict `.hide()` (`visible = false`, never `opacity = 0`) on fullscreen/Overview (zero `Meta.disable_unredirect_for_display`, zero idle stage motion subscriptions), `PanelMenu.Button` top-bar pager (`nonOverlayPager: true`).
- `[host: linux, gnome]` **M4 (Lock/wake reliability, `prefs.js`, observability & CI)**: Same-owner broker resume across screen-lock `disable()`/`enable()` (zero `unlock-dialog` session mode, EGO-compliant), `PrepareForSleep` + hotplug + daemon-restart fail-open recovery, `[omnitiler]` log prefix + GSettings `debug-logging` gate + filtered journal reader ([observability spec](changes/observability-and-diagnostics.md)), ~150-LOC GTK4/Adwaita `prefs.js` status/quick-prefs + "Open Full OmniTiler Settings" launcher (`D6.1`), `gnome` CI job in `.github/workflows/ci.yml`.

<a id="pending-live-checks"></a>
<a id="multi-output-setup"></a>
## Wave 4: Multi-OS Release Pipelines, Signing & Risk-Based Physical/Gaming Acceptance (v0.1.0)

Depends on Waves 2 & 3 plus Wave 0 signing/OBS approvals.

- **Compliance & third-party notices**:
  - `[host: linux]` Expand `scripts/third-party-notices.sh` via dynamic `cargo metadata` workspace discovery to cover all 4 shipping roots (`omnitiler`, `omnitiler-settings`, `tiler-windows`, `tiler-macos`) across all 4 targets; verify `cargo deny --locked` with `iced`/`tiny-skia` ([notices](decisions/development.md#third-party-notices)).
- **Multi-OS packaging & release pipelines (`D7.1`-`D7.3`, `D8.4`)**:
  - `[host: linux]` **Linux (`D7.3`)**: Implement 4-package split (`omnitiler`, `omnitiler-kde`, `omnitiler-kde-native-effect`, `omnitiler-gnome`) across RPM/DEB/AUR/Nix; relax Ubuntu effect to `libkwin6 (>= 4:6.6)`; add `omnitiler enable`/`disable` + first-run Settings banner + `.desktop`; build unminified EGO `.zip`; add `omnitiler-gnome` NixOS/Home Manager module; sync `flake.lock`/`devenv.yaml`; wire OBS Route 3 (`scripts/obs-release.sh`) + AUR `.SRCINFO`; deduplicate `just/linux.just` into `scripts/dev-planner-helpers.sh` and clean up `scripts/dogfood-install.sh`.
  - `[host: windows, external]` **Windows (`D7.1`, `D8.4`)**: Author `packaging/windows/omnitiler.iss` (per-user Inno Setup, `+crt-static` verified via `dumpbin`, pre-upgrade `omnitiler stop` + `restore`, `[UninstallRun]` automatic `omnitiler restore`, optional `HKCU\...\Run`); wire SignPath.io OSS (or Azure Artifact Signing fallback) + portable `.zip` + `winget-releaser` in `.github/workflows/release.yml`.
  - `[host: macos, external]` **macOS (`D7.2`)**: Build production `OmniTiler.app` (`com.omnitiler.macos`, `arm64`, macOS 15+, `SMAppService.mainApp`, zero probe binaries); wire Developer ID signing + Team-OU designated-requirement check (forbid `cdhash`) + `.dmg` + `xcrun notarytool` + `stapler` + `spctl` + `beefsack/homebrew-tap` Cask bump in `release.yml`.
- **Mandatory 4-Platform Gaming Verification Battery (Legs G1-G4 - `absolute` gate, [protocol](changes/gaming-verification-protocol.md))**:
  - `[host: all]` **G1 (Anti-cheat audit)**: Static/code audit against [gaming.md](decisions/gaming.md#anti-cheat-mechanism-limits) (zero injection/memory reads/unapproved `SendInput`); Windows 30 s ETW/ProcMon check confirming 0 `OpenProcess` calls on game PID during 1000 Hz mouse sweep.
  - `[host: all]` **G2 (Fullscreen non-interference & explicit actions)**: Borderless + exclusive fullscreen (fixture + 1 real 3D game per OS): zero unasked writes/overlays, explicit workspace switch away/return and cross-output focus clean, windowed game behaves ordinarily.
  - `[host: all]` **G3 (Measured cost baseline, `34 M` / `WGM-04`)**: 60 s fixed-scene 3D GPU workload + 10 s 1000 Hz mouse sweep + rapid WASD (stopped vs running): OmniTiler CPU < 0.5% of 1 core and < 2 idle wakeups/sec; no meaningful p50/p99/1%-low FPS drop; KDE Wayland & GNOME `MUTTER_DEBUG=kms` direct scanout (`unredirect`) actively engaged; Windows PresentMon + `WH_KEYBOARD_LL` p99; macOS Metal HUD + `top` idle wakeups.
  - `[host: all]` **G4 (Sleep/wake with active fullscreen game, `N3 M`)**: Suspend/resume or lock/unlock with fullscreen game active -> game untouched, shortcuts responsive on wake.
- **Risk-based physical & installed-lifecycle acceptance (`D2.3`, `D8.2`)**:
  - `[host: kde]` **KDE**: Real fullscreen game (`D28/DG/34 M`), sleep/wake (`N3 M`), dual-output reconnect (`RC`), scale change (`SC/N4`), loaded-effect paint/border/drag (`FB/47 M/UC`), KWin restart (`48 M`), effect-absent (`N1 M`), `omnitiler-settings` + physical shortcuts, OBS/AUR/Nix install.
  - `[host: gnome]` **GNOME**: Multi-monitor (`PrimaryOnly` + `AllOutputs`), lock/unlock resume, sleep/wake, hotplug/fractional scale, daemon restart, `MUTTER_DEBUG=kms` direct scanout & gaming cost, `omnitiler-settings` + `prefs.js`, EGO + distro/Nix install.
  - `[host: windows]` **Windows**: `WGM-01..05` (`WGM-04`), `WLC-02/03` sleep/wake/lock, `W2M-*` multi-output/hotplug/mixed-DPI/Explorer restart, visual/border/underlay/drag feel, `omnitiler-settings` + physical shortcuts, `WDS-15` Inno install -> autostart -> in-place upgrade over running daemon -> uninstall+restore.
  - `[host: macos]` **macOS**: Single-display **macOS 15 VM floor check**, physical M8/M9 multi-display & reconnect, D6 lock/sleep/wake/logout lifecycle, borderless + native fullscreen gaming cost (`34 M`) + same-display fullscreen-to-fullscreen / unhomed fullscreen slot / Split View physical check, group underlay + passive drag + `omnitiler-settings`, signed/notarized `.dmg`/Cask install + **TCC Accessibility survival across test upgrade (`0.1.0-rc1 -> 0.1.0-rc2`)**.
- `[external]` **Release**: Tag `v0.1.0`, verify fail-closed GitHub Release assets, publish OBS/AUR/EGO/`winget`/Homebrew tap.

## Post-0.1 / 0.2+ (Deferred)

Explicitly excluded from `v0.1.0` to protect release scope and quality:

- **Tabbed / stacked window groups (`REQ-GRP-01..03`, `REQ-INS-02`, `REQ-LAY-04`)**: first scheduled post-0.1 feature (`0.2`), coordinated with a visibility-ready protocol bump.
- **Parent/child container focus (`REQ-FOC-04`)**: important post-0.1 follow-up; 0.1 stays leaf-only.
- **KDE R21 effect Rust migration (`D2.1`, steps 0-2, ~2,793 C++ LOC)**: deferred to `0.2` (C++ RAII + ASan/UBSan guard 0.1).
- **macOS Virtualised / tiler-owned workspaces (`D3.3`, `host_owned: false`)**: becomes fresh-install default only after out-of-process `SIGKILL` watchdog + durable pre-park frame journal + safety gates pass.
- **GNOME tiler-owned multi-monitor workspaces (`D5.2`, `host_owned: false`)**: post-0.1 prototype behind safety gates.
- **Deferred layout, focus, activation & column features**: `REQ-FOC-03` (window cycle), `REQ-INS-08` (preselect split), `REQ-RSZ-04` (equalize/balance), `REQ-LAY-02/03` (rotate/mirror/promote-to-master), `REQ-ACT-01` Windows `D27` fullscreen-activation amendment (`D8.3`) + `D09`/`D10`/`D27` P2 settings, `REQ-ACT-02` (product-owned urgency indicators), `REQ-WS-07` (shell switcher listing / hidden-workspace presentation configurability), `REQ-COL-01..10` (scrollable columns), `REQ-RST-02` (cross-login intentional-float persistence), KDE Activities, Windows elevated-tiler opt-in, host-settled geometry (`TD4`, unless dogfooding reproduces shortfalls), `REQ-SPC-05b` runtime minimum-hint reflow revisit.
- **Core & adapter polish**: `sticky_saved_incomplete` per-window/self-clearing latch & narrower intent save-failure isolation; local-only adjacent-spare follow guard review; non-US keyboard layout auto-detection (beyond Wave 1 physical key-code `Shift+Digit1..9`); live workspace-mode switching without restart; live sibling reflow while dragging; KDE multithreaded interaction research; Windows `windows-sys` -> safe `windows` crate sweep; macOS project-owned native `AXFullScreen` (unadvertised until exact restore/arrival proven); macOS per-window indicator icons; fixture `--nonce` off argv on non-Windows; recurring stable Rust toolchain tracking (revisit at 1.0).
- **Distribution extras**: Microsoft Store MSIX / Velopack (`D7.1`), macOS Sparkle 2 auto-updater (`D7.2`), upstream `homebrew/homebrew-cask` graduation (once notable), KDE Store, automated OBS SCM webhook bot.
- **Deferred verification/research**: 302 residual reference-WM matrix cells & live reference VMs (revisit only when a concrete decision or tabbed-stack design needs them).

## Future

Unprioritised ideas; not scheduled.

<a id="pinned-persistent-workspaces"></a>
- **Pinned/persistent workspaces** (COSMIC pin, Hyprland `persistent`, niri named workspaces), coordinated with a shared restart store.
- **Gap-drag anchor** for positive gaps (gap zero remains edge-drag).
- **Windows alternate Game Bar shortcut** experiment for keyboard/mouse players.
- **Experimental macOS pager bar color** from prominent app-icon color.

## Known issues and risks

- **Zero measured gaming baselines yet (`absolute` gate)**: none of the four platforms has run Gaming Leg G3 (`34 M` / `WGM-04`) yet; all pre-measurement P0 fixes in Wave 0/2/3 must land before benchmarking.
- **External signing & review lead times**: SignPath.io OSS approval (1-2 weeks), Apple Developer ID/notarization verification, OBS target provisioning, and GNOME EGO review can sit on the critical path if not kicked off in Wave 0.
- **macOS Mission Control black main display**: reproduced on macOS 27 when alternating indicator clicks between native fullscreen Spaces and Desktops; blocks fullscreen signed legs until diagnosed and fixed in Wave 2D.
- **Windows Authentic `Win+G`/`Win+F11` Game Bar containment**: accepted 0.1 known limitation when Xbox Game Bar is registered/enabled (positively detected and warned in Settings/tray; Compatible preset avoids the collision).
- **macOS SIP-on native Spaces foreign-window sticky (`checks 6/32`)**: documented 0.1 SIP-on host limitation (no foreign per-window all-Spaces API without Dock injection); output-local sticky lands in post-0.1 Virtualised mode.
- **Session-scoped intentional-float memory (`REQ-RST-02` / `D26(b)`)**: documented 0.1 known limitation; intentional-float memory survives tiler restart within a session but does not persist across logout/login.
- **KWin same-IID C++ ABI drift**: relaxing Ubuntu `libkwin6` avoids `apt upgrade` holds and KWin's versioned IID guards version changes, but same-version distro ABI patches still require an OBS rebuild.
- **Ghostty-class client shortfalls & fractional-scale drift**: monitor during dogfooding; reopen host-settled geometry (`TD4`) only if visible gaps or resize oscillation reproduce on real hosts.
