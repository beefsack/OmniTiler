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

- **Windows P0s**:
  - `[host: windows]` Restore the Windows CI `Test live fixture` step: `f71768bf` removed `HeldProcess::open_terminate` but `crates/tiler-live-fixture/examples/win-probe.rs:3475` still calls it (E0599), so hosted Windows CI fails before the portable-crate steps; move the probe onto the verified-lifecycle-target open from that change without widening foreign-process access rights ([anti-cheat limits](decisions/gaming.md#anti-cheat-mechanism-limits)).
  - `[host: windows]` Verify the `tiler-macos` non-macOS stub in hosted Windows `Build portable crates`, `Test portable crates` and strict Clippy once the `Test live fixture` E0599 blocker above is fixed (the Unix-only intent store is target-gated in `26818d1a`), then delete [the change note](changes/macos-linux-ci.md).
  - `[host: windows]` Fix `FfcWakeFilter` same-window mouse recoupling bug in `crates/tiler-windows/src/ffi/raw_input.rs` (`on_probe` latches `woke_unfocused` against pre-focus `last_fg` on an `A -> B` crossing and suppresses recoupling after a keyboard refocus `B -> A` while the cursor stays in `B`): track an owner-bumped `fg_seq: AtomicU64` on foreground changes (no extra side-thread wake) and add an offline regression test covering `A -> B` crossing, `B -> A` keyboard refocus, and refused-focus latch retention; also add explicit thread-local reset hygiene for `LOCATION_SNAPSHOT_SUSPENDED` in `crates/tiler-windows/src/tiling_sys/observe.rs:1914` (and optionally pack `Shared` mode + `arm` atomically in `raw_input.rs` to eliminate transient torn snapshots).
  - `[host: windows]` Physically verify the Raw Input motion witness, pager/identity gating, and prime-free focus: real 1000 Hz sweep before/after (defaults; focus-follows-cursor on, including under fullscreen and watching `LOCATIONCHANGE` wake rates while suspended) against the 2.0/s steady and 5.0/s sweep wake thresholds, elevated G1-B `OpenProcess`/`SendInput` audit (watching windowed elevated/anti-cheat processes for uncached `AccessDenied` opens in `OBSERVED_PROCESSES`), physical `Win`-chord and non-`Win`-chord focus-right versus background CLI focus landing between fixture windows with zero `SendInput` and Start staying closed (defer `AllowSetForegroundWindow(owner_pid)` for CLI and non-synthetic shortcut grants unless refusals reproduce), and fixture checks for fast crossings, gap re-entry, same-window motion after keyboard refocus, border-jitter feel (uncapped unless measured jank), fullscreen exit re-arm, warp versus later motion, and pager freshness after auto-hide or Explorer restart.
- **macOS P0s**:
  - `[host: macos]` Reduce residual idle process interrupt wakeups from 17.4/s to `<= 2.0/s` in the signed Compatible fixture: attribute remaining sources (candidates: LaunchServices discovery, AX fact reads, input session checks) without dropping necessary recovery deadlines, repeat paired chord timing and verify exact teardown; amend the [Phase 1 observer decision](decisions/macos.md#phase-1-skeleton-and-observer) in place to describe owner wakes, real deadlines and cancellation (20 ms slices superseded in `f0a8459e`; amendment approved User 2026-12-06, apply once the `f0a8459e` wake design is confirmed unchanged). Native pump polling removed in `f0a8459e` (139.3 -> 17.4/s; [change note](changes/macos-idle-wakeups.md)).
  - `[host: macos]` Verify the three macOS 27 Space/send fixes from `7c05478c` and their fallback gate/cancel fixes from `e31755e3` live: on one display, use the signed fixture with a disabled Desktop-N holder to prove exact bridged membership, current Space, subject focus read back from the focused window (not only the destination front call) and clean restoration; separately prove trailing Desktop selection after Dock exit without weakening the fixture creation gate, and that from a windowless Space or with trackpad Space swipe disabled the trailing Desktop is created and adopted but the post-append switch refuses without posting, and verify exact teardown.
  - `[host: macos]` Stop dropping creation receipts on the two pre-adoption refusal exits in `crates/tiler-macos/src/world_dispatch.rs`: `build_dispatch_report` drains creation attempts and clears `creation_receipt_pending` before the stale detached-anchor refusal (`stale_fence.refusal`, known before the build) and before `dispatch_with_prepare` can return `Err(())` without core adoption, so core never sees those receipts and the Desktop stays unbound. Short-circuit the known refusal before building the report, clear the pending hint only after core adopts, and restore un-adopted attempts to `pending_creations`; add deterministic regressions for both exits. Also exercise the immediate-receipt deferral behind an already-current snapshot (`tile.rs` `refresh_publication_read`, `01fe7358`) under a live observer.
  - `[host: macos]` Refuse title-bar drag sends for windows under the derived borderless fullscreen inference ([borderless detection](decisions/macos.md#borderless-fullscreen-detection), `247f51e9`): the drag fallback's fullscreen check (`runtime_core.rs` engine managed facts, `workspace_send_native.rs` subject facts, `workspace_send_effect.rs`) reads raw `AXFullScreen`, so a captionless full-display window passes it although [drag sends refuse with fullscreen focus](decisions/macos.md#managed-native-spaces-input-and-transfers). Gate only the drag route on the derived state; keep bridged User Space sends available and keep raw `AXFullScreen` as the native Space and exit authority. Add an offline regression.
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
  - `[host: any, macos]` `D3.1`: Project macOS unhomed detached fullscreen slots through `WorldReplyV4.presentation.pager` (`detached_fullscreen_view: true`), route clicks via normal `WorldCommand` -> `WorldReplyV4.transfers`, emit redundant detached selection via `BatchDisposition`, and delete all 6 out-of-band Rust-only `WorldEngine` methods (`world_unhomed_fullscreen.rs`) ([detached fullscreen](decisions/contract.md#detached-fullscreen-return)).
  - `[host: any, windows, macos]` Member `refused-before-call` disposition: merge reviewed member-only refusal for hotplug-invalidated sends (covering exhaustive `MemberDisposition` match on Windows, `retire_refused_follow` focusless binding, `ambiguous` exclusion, and macOS `PreCallDisplayRefusal` wiring).
  - `[host: any, windows]` Dead v3/transitional cull & splits: delete `ScreenView`, `view_echoes`, `WorldCommand::SwitchView`, `WorldCommand::Focus.direction`, 11 dead `CoreCommand` variants, `RequestFreshness`, `WORLD_CONTRACT_VERSION_V4`, `StagedV4Census::echoes`; crate-internalize `OneShotEffect`; migrate `tiler-windows` off `BatchSettlement` and delete it; move `world_stress*` out of `tiler-protocol` public API; fix `O(I*W)` scans in `project_intent_desired`; deduplicate `WorldEngine`/`WorldTransaction` queries; split `world_protocol.rs` and `world_report.rs`; replace `stderr`/`OnceLock`/4 `thread_local!` sinks in `world_diagnostics.rs` with zero-dependency `DiagnosticSink` ([observability spec](changes/observability-and-diagnostics.md)).
  - `[host: any]` Triage legacy tentative clauses in [macOS](decisions/macos.md) (2026-10-15 observation focus oracle, bridged subject-follow in trailing-Space send, accessory/sheet classification candidates, three-way classification and `None` membership) and [world rendering](decisions/world-rendering.md) (explicit tile intent over automatic transient float): retire clauses superseded by v4 or unified chord admission and index any still-provisional item under Tentative decisions in [decisions.md](decisions.md).
- **Portable settings, `tiler-core::shortcuts` & shared observability (`D6.3`, `D8.4`)**:
  - `[host: any]` Write a short per-app rules design note before the Wave 2A UI, then promote platform-neutral rules into `tiler-core::settings_catalog` ([settings](decisions/settings.md#unified-settings-app-and-save-model)). Today macOS startup-only exact `excluded_bundles` excludes from management; KDE `scopeClass` and Windows `--scope-exe`/`--scope-host-child` are fixture fences; GNOME has none. Starting point for user approval: adapter-normalized stable app ID (`app_id`/`resourceClass`/exe basename/bundle ID), exact match first, per-rule `float` or `exclude`, precedence `exclude` > `float` > core classification with explicit user float overrides winning. The note must also settle, with these preferred answers: explicit user shortcuts on an excluded window still reach core; a live `exclude` edit releases already-tiled windows on the next report (desired-state convergence, no restart); Windows case-insensitive matching via adapter-normalized lowercase IDs, with no case-insensitivity flag or OS check in `tiler-core`.
  - `[host: macos]` `DA.4` macOS startup `TIS`/`UCKeyTranslate` letter table: today `crates/tiler-macos/src/input_policy.rs` assumes US ANSI positions. Add the lookup to `crates/tiler-macos/src/ffi.rs`, translate mnemonic keys via `tiler_core::shortcuts::{ResolvedKeymap, KeyCode::class}` before building `TapChordSpec`s in `src/native_input.rs`, and use the same resolved keys for the toggle key-up checks in `src/runtime_input.rs`. Pure mapping unit-tests on Linux; the FFI build needs a macOS host with Xcode SDK and an Apple Rust target.
  - `[host: any]` Define per-app, update-check and platform-section JSON v2 persistence shapes when Wave 2 consumers adopt v2.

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
    - `[host: windows]` Windows: delete ~4,000-LOC raw Win32 `settings_ui/` + `ffi/settings_*.rs` and launch `omnitiler-settings` from tray; carry the legacy catalog's `Win+Shift+V` (notification cycle) OS reservation into the shortcut spec table and Windows conflict rules before deleting the legacy catalog.
    - `[host: macos]` macOS: launch `omnitiler-settings` from menu-bar indicator (`Cmd+,`), adopt unified JSON v2 with live hot-reload (closing 15/21 missing settings, including live `drag-preview` and pager highlight), and surface Stage Manager / `mru-spaces` warnings.
- **Track 2B - KDE performance, layering & safe-Rust reconciler (`D2.2`, `D6.4`)**:
  - `[host: linux, kde]` `D6.4`: Replace 5,952-LOC C++ `shortcutreconciler` with ~600-LOC safe-Rust (`zbus`) KGlobalAccel reconciler in the KDE settings backend; collapse `-arrow`/`-symbol` duplicates into multi-sequence logical actions, unlocking inline KDE rebinding ([KDE reconciler](decisions/kde.md#kde-safe-rust-shortcut-reconciler)).
  - `[host: linux, kde]` Eliminate KDE jank: expedite drag motion/terminal release at 0 ms (removing 120 ms debounce lag); remove double synchronous `capture()` on resize/migration shortcuts; index `windowList()` once per apply pass; replace `kreadconfig6` subprocesses in `tray.rs` with direct INI reads.
  - `[host: linux, kde]` Fix layering/reliability defects: delete adapter-side B9 `submitFloat` policy, dead `isFixedSizeWindow`, and dead `bspwm` stub; remove local pre-core shortcut drops over fullscreen/state; fix sticky-from-tile placement (`E10`); add script-side output scale/geometry listener for effect-absent mode (`N1`); split `world-entry.ts` into cohesive modules; clean 129 QV4 startup warnings, add runtime `debugLogging` gate + filtered `journalctl` reader, and retire `/tmp/omnitiler-planner-dev.*.log` accumulation ([observability spec](changes/observability-and-diagnostics.md)).
- **Track 2C - Windows jank, layering, reliability & cleanup (`D4.2`, `D4.3`)**:
  - `[host: windows]` `D4.3`: Delete `winarrow`, `cloak` + `ffi/cloak.rs`, `test_window` + `ffi/test_window.rs` + `tiler-test-window`, legacy `*-proof` dual paths, dead `attach_thread_input`, and obsolete Windows PowerShell proof scripts; migrate remaining `lifecycle.rs` helper test onto `tiler-live-fixture`; move `ffi/pager_trace.rs` out of `ffi/`; gate `fake.rs` under `#[cfg(test)]`; delete the affected G1-A baseline entries ([Windows retirement](decisions/windows.md#windows-spike-and-legacy-harness-retirement)).
  - `[host: windows]` Eliminate Windows jank: adopt `SWP_ASYNCWINDOWPOS` non-blocking multi-window moves settled via `EVENT_OBJECT_LOCATIONCHANGE` (`D4.2`); batch workspace hide/reveal recovery ledger commits and remove blocking 25 ms `poll_visibility` sleeps; replace 6-bucket category reordering with press-order core FIFO batching (`run_accepted_v4_batched`); replace 100 ms `GESTURE_SAMPLE_MS` drag timer with event-driven motion; replace `snapkey` arm-polarity remapper with flat `HashMap<(ModifierMask, VirtualKey), ActionId>`.
  - `[host: windows]` Reliability & layering: remove pre-core command drops over fullscreen/elevated (`run_loop_tick.rs` + 11 dispatchers); add `WM_POWERBROADCAST` + `WM_WTSSESSION_CHANGE` sleep/wake/lock recovery and silent `WH_KEYBOARD_LL` eviction recovery; migrate `tiler-windows` from synchronous `log_sink.rs` onto `tiler-log` (`daemon.log`) + control-pipe `SetLogLevel`/`GetSanitizedWorldSummary` ([observability spec](changes/observability-and-diagnostics.md)); fix `tiler-live-fixture/src/win.rs` maximize-clear readback; update Windows first-float-in-place unit tests; split `world_diff.rs` and `world_tick.rs`.
  - `[host: windows]` Capture-on-recurrence: attribute sporadic pre-existing idle owner-thread context-switch bursts (~330/s for 1-3 s, observed before and after the motion/pager wake fixes; 0/5 reproductions in quiet pairs, max 22/s with recurring Explorer-owned `OleMainThreadWndClass` destroy) via an elevated circular WPR trace (`CSwitch`/`ReadyThread` stacks, sampled CPU, Win32k message/WinEvent delivery) alongside the owner wake trace without filtering window classes or lifecycle events; confirm `0 periodic spikes` in Gaming Leg G3.
- **Track 2D - macOS speed, 0.1 features, reliability & cleanup (`D3.2`, `D3.3`, `D3.4`)**:
  - `[host: macos]` `D3.4`: Move 49 fixture/probe/live-leg modules (~52,305 LOC) out of `crates/tiler-macos/src/` into `crates/tiler-macos-harness/`; delete dead `engine.rs` and obsolete probes (`textedit_post.rs`, `space_direct_probe.rs`, and `mc_presentation_trace.rs` after black-screen fix); extract ~3,800 safe LOC out of `ffi.rs` into `#![forbid(unsafe_code)]`, split `ffi/` submodules, and consolidate onto `objc2-core-*`; delete the harness G1-A baseline entries ([harness extraction](decisions/development.md#macos-live-fixture-harness-cost)); split production modules over the [file-size soft cap](principles.md#file-size) when next touched (largest: `world_dispatch.rs`, `runtime_thread.rs`, `ffi.rs`, then `world_builder.rs`, `native_tile_backend.rs`, `mc_lifecycle.rs`, `world_runtime.rs`, `dock_swipe_select.rs`, `workspace_send_native.rs`).
  - `[host: macos]` `D3.2` & `D3.3` Native Spaces acceleration & bug fixes: universalize targeted Dock swipe (`os_major >= 27` with automatic zero-post MC AX fallback + Settings toggle) across indicator clicks, trailing reuse, bridged sends, and N displays; centralize `CGEvent::post` in `space_switch_edges.rs` and delete the candidate's G1-A baseline entry; replace 200 ms `await_snapshot`/`bridged-send` polls with `SpaceSelectLatch` (until then, make `await_snapshot_cancellable` in `dock_swipe_select.rs` honour `latch.cancelled()` as well as the cancel flag, matching `fresh_gate_fence` and `send_select_stopped`); diagnose and fix P1 Mission Control black main display and Desktop-selection-while-other-display-fullscreen gate; fix detached-fullscreen entry `?` flash transition hold and pending/refusal indicator feedback; batch `InputAction`s via `handle_report_checked(..., &batch)` and stop waking idle workers (`world_dispatch.rs`); migrate `tiler-macos` from `StderrSink` + hot-path `eprintln!` onto `tiler-log` (`~/Library/Logs/OmniTiler/daemon.log`) + `control.sock` `SetLogLevel`/`GetSanitizedWorldSummary` ([observability spec](changes/observability-and-diagnostics.md)); deduplicate `cg_window_list_basic()`.
  - `[host: macos]` Missing 0.1 first-class features & reliability: wire production group underlay (`GroupUnderlayCarrier` + `chord_held`); implement passive native title-bar drag producer (`DRAG_LIVE_ACCEPTED`); lift single-display send fence for multi-display bridged sends and M8 cross-output moves; wire `NSWorkspaceWillSleepNotification` / `DidWake` and TCC-loss open-failure recovery loop (instead of permanent exit); fix `ToggleWorkspaceTiling` pre-core drop; wire `tiler-core::shortcuts` custom rebinding into `CGEventTap`.
  - `[host: macos]` Capture-on-recurrence: `empty_observation_removes_all_and_cancels_batches` failed once while a parallel stress loop overlapped the macOS integration run and passed in isolation; on any recurrence in hosted or local runs, keep the log and diagnose the ordering before retrying.

## Wave 3: GNOME 48+ Pre-0.1 Core Validation (M1-M4)

M1-M3 depend only on Wave 1 and run in parallel with Wave 2; M4 joins Track 2A
(`omnitiler-settings`). Exit gate: GNOME 48+ Wayland runs end-to-end on shared
`tiler-core` + `tiler-broker` + `omnitiler-settings` with zero GNOME-specific
core logic and passes fixture, lock/unlock, and direct-scanout checks
([GNOME decisions](decisions/gnome.md)).

- `[host: linux, gnome]` **M1 (Minimal vertical slice)**: `gnome/` TypeScript ESM extension (`omnitiler@omnitiler.com`, `compat.ts` for GNOME 48/49/50+, `just dev-gnome`), async `Gio.DBus` client + `bus_watch_name` bounded recovery, `observe.ts` (`Meta.Window`, `DisplayConfig` `OutputIdentity`, `WeakMap` workspace IDs, `--scope-class OmniTilerTestWindow`, `FactName::ProcessId` in `unavailableFacts`), `apply.ts` (`move_resize_frame`, Overview deferral, 0 ms expedited capture), offline Vitest v4 conformance suite.
- `[host: gnome]` **M2 (Workspaces, keybindings, drag & gaming safety)**: Native Mutter workspaces (`AllOutputs` + `NativeSelectorScope::PrimaryOnly`, `workspaces-only-on-primary` re-handshake, `is_always_on_all_workspaces()` sticky), `Main.wm.addKeybinding` with 1-RTT `inlineCommands` batching + reversible GSettings conflict backup via `NativePreimageStore` (never overriding `Super+L`, automatic restore in `disable()`), `grab-op-begin/end` drag-and-drop (0 ms terminal dispatch), `Clutter.Seat.warp_pointer` + FFC, strict `is_fullscreen()` non-interference.
- `[host: gnome]` **M3 (Live-anchored overlays & pager)**: `St.Widget` live-anchored border (`GObject.Binding` on `Meta.WindowActor`), group underlay below lowest member, drag preview, strict `.hide()` (`visible = false`, never `opacity = 0`) on fullscreen/Overview (zero `Meta.disable_unredirect_for_display`, zero idle stage motion subscriptions), `PanelMenu.Button` top-bar pager (`nonOverlayPager: true`).
- `[host: linux, gnome]` **M4 (Lock/wake reliability, `prefs.js`, observability & CI)**: Same-owner broker resume across screen-lock `disable()`/`enable()` (zero `unlock-dialog` session mode, EGO-compliant), designed against real GNOME 48+ lock callbacks: the resume reply returns broker watermarks (`ready`, `sourceFloor`, `nativeInvalid`, `clock`, `settingsRev`) so the extension keeps no transport state across `disable()`, trusted-owner loss or disconnect drops the retained engine/session (today `retire_sender` clears only sender state), no retention timeout, and the `DiscoverWorld` resume type amends the handshake contract; `PrepareForSleep` + hotplug + daemon-restart fail-open recovery, `[omnitiler]` log prefix + GSettings `debug-logging` gate + filtered journal reader ([observability spec](changes/observability-and-diagnostics.md)), ~150-LOC GTK4/Adwaita `prefs.js` status/quick-prefs + "Open Full OmniTiler Settings" launcher (`D6.1`), `gnome` CI job in `.github/workflows/ci.yml`.

<a id="pending-live-checks"></a>
<a id="multi-output-setup"></a>
## Wave 4: Multi-OS Release Pipelines, Signing & Risk-Based Physical/Gaming Acceptance (v0.1.0)

Depends on Waves 2 & 3 plus Wave 0 signing/OBS approvals.

- **Compliance & third-party notices**:
  - `[host: linux]` Enable `tiler-macos` notice targets once published objc2-family archives ship the upstream license texts from [objc2#826](https://github.com/madsmtm/objc2/issues/826): today `block2` 0.6.2, `dispatch2` 0.3.1, `objc2` 0.6.5, `objc2-encode` 4.1.0 and twelve `objc2-*` 0.3.2 framework crates omit them; bump, regenerate, no synthesized text ([notices](decisions/development.md#third-party-notices)).
  - `[host: linux]` Declare `omnitiler-settings` notice targets when the crate lands and verify `cargo deny --locked` with `iced`/`tiny-skia`.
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
  - `[host: kde]` **KDE**: Real fullscreen game (`D28/DG/34 M`), sleep/wake (`N3 M`), dual-output reconnect (`RC`), scale change (`SC/N4`), loaded-effect paint/border/drag (`FB/47 M/UC`), KWin restart (`48 M`), effect-absent (`N1 M`), Flatpak `pid == 0` window classified normally (not held, not own-excluded; `pid-absent`, `D5.3`), installed broker diagnostics (`broker.log` startup, rotation and panic capture; live `SetLogLevel` / `GetSanitizedWorldSummary`, `D5.1`), `omnitiler-settings` + physical shortcuts, OBS/AUR/Nix install.
  - `[host: kde, external]` Report and retest Plasma `plasma-apply-colorscheme -a`: on 6.8.3 it notified before saving and left the old border accent, while the Colors KCM save-then-notify sequence repainted it ([evidence](https://github.com/beefsack/OmniTiler/blob/0673355751edf99cd0ba2c4fbc5f8edc13554144/docs/changes/archive/kde-border-compositor-overhead.md#live-result)).
  - `[host: gnome]` **GNOME**: Multi-monitor (`PrimaryOnly` + `AllOutputs`), lock/unlock resume, sleep/wake, hotplug/fractional scale, daemon restart, `MUTTER_DEBUG=kms` direct scanout & gaming cost, `omnitiler-settings` + `prefs.js`, EGO + distro/Nix install.
  - `[host: windows]` **Windows**: `WGM-01..05` (`WGM-04`), `WLC-02/03` sleep/wake/lock, `W2M-*` multi-output/hotplug/mixed-DPI/Explorer restart, visual/border/underlay/drag feel, `omnitiler-settings` + physical shortcuts, `WDS-15` Inno install -> autostart -> in-place upgrade over running daemon -> uninstall+restore.
  - `[host: macos]` **macOS**: Single-display **macOS 15 VM floor check**, physical M8/M9 multi-display & reconnect, D6 lock/sleep/wake/logout lifecycle, borderless + native fullscreen gaming cost (`34 M`), a real 3D borderless game left untouched under the captionless full-display inference (`247f51e9`) plus a titled exact-full-display window if one can be constructed (AppKit clamped the fixture attempt) + same-display fullscreen-to-fullscreen / unhomed fullscreen slot / Split View physical check, group underlay + passive drag + `omnitiler-settings`, signed/notarized `.dmg`/Cask install + **TCC Accessibility survival across test upgrade (`0.1.0-rc1 -> 0.1.0-rc2`)**.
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
