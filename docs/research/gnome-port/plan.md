# GNOME Port: Implementation Plan (v0.1.0)

Status: pre-implementation plan ratified across G1-G6 and synced into active
records (2026-12-07). Adopted core/platform choices live in
[GNOME decisions](../../decisions/gnome.md),
[settings decisions](../../decisions/settings.md),
[platform scope](../../decisions/platforms.md#unified-4-platform-01-release-scope),
and [world contract](../../porting/world-contract.md). Unproven GNOME 48-50
runtime mechanics remain explicit M1-M4 live verification gates.

Evidence labels used below:
- **LANDED**: verified present in this repository.
- **OBSERVED**: verified in reference GNOME Shell 48-50 extensions
  (`PaperWM@v50.0.1`, `tilingshell@17.3`, `MosaicWM@gnome-50`,
  `pop-os/shell@1.2.0`); upstream source is not runtime proof on our target.
- **OPEN**: unresolved decision, contract amendment, or live verification item.

---

## 1. Adopted Policy (Already Ratified)

- **Target floor & display server (`D5.4`)**: GNOME Shell 48+ on Wayland only
  (48, 49, 50+) with a minimal `compat.ts` shim; X11 and GNOME < 48 are
  unsupported ([gnome.md](../../decisions/gnome.md#gnome-support-floor-and-wayland-scope)).
- **Workspace strategy (`D5.2`)**: `v0.1.0` uses native Mutter workspaces
  (`host_owned: true`). Map `workspaces-only-on-primary = false` to
  `nativeSelectorScope: "all-outputs"` (`shared`) and stock
  `workspaces-only-on-primary = true` to `nativeSelectorScope: "primary-only"`
  (re-handshaking on setting change). Tiler-owned multi-monitor workspaces
  (`host_owned: false`) are deferred post-0.1
  ([gnome.md](../../decisions/gnome.md#gnome-workspace-strategy-01-vs-post-01),
  [workspaces.md](../../decisions/workspaces.md)).
- **PID & Flatpak (`D5.3`)**: GNOME declares `FactName::ProcessId` in
  `unavailableFacts` and reports `null` for own and window PIDs; zero
  GNOME-specific logic in `tiler-core`
  ([gnome.md](../../decisions/gnome.md#gnome-process-id-and-flatpak-handling)).
- **Shared Linux broker (`D5.1`)**: GNOME shares `omnitiler planner-service
  --host auto|kde|gnome` (`crates/tiler-broker/`), trusting `org.gnome.Shell`
  with cached `NameOwnerChanged` same-UID auth, optional `inlineCommands` on
  `DescribeWorld`, and same-owner lock-screen resume (zero `unlock-dialog`
  session mode, EGO-compliant)
  ([gnome.md](../../decisions/gnome.md#gnome-shared-broker-lock-screen-resume-and-packaging),
  [engine.md](../../decisions/engine.md)).
- **Unified Settings & packaging (`D6.1`, `D7.3`, `D8.1`, `D8.4`)**: Ship
  `omnitiler-gnome` in the Linux 4-package split (distro/Nix/GitHub day 1 +
  unminified EGO `.zip`); thin ~150-LOC GTK4/Adwaita `prefs.js` launches
  `omnitiler-settings`; `disable()` automatically restores reversible GSettings
  shortcut conflict overrides when `!Main.sessionMode.isLocked`; `Super+L` is
  never overridden
  ([gnome.md](../../decisions/gnome.md#gnome-shared-broker-lock-screen-resume-and-packaging),
  [omnitiler-settings-architecture.md](../../changes/omnitiler-settings-architecture.md),
  [shortcuts-catalog-and-profiles.md](../../changes/shortcuts-catalog-and-profiles.md)).
- **Gaming compatibility (`absolute`, `G1`-`G4`)**: Fullscreen non-interference,
  zero `disable_unredirect_for_display`, strict `.hide()` (`visible = false`,
  never `opacity = 0`), zero idle stage motion listeners when FFC is off,
  `nonOverlayPager: true`, CPU <= 0.5% of 1 core, `gnome-shell` delta <= +1.0%,
  steady wakeups <= 2.0/s (<= 5.0/s on 1000 Hz sweep), 100% Mutter direct
  scanout (`MUTTER_DEBUG=kms`)
  ([gaming.md](../../decisions/gaming.md),
  [gaming-verification-protocol.md](../../changes/gaming-verification-protocol.md)).

---

## 2. Current Repository Readiness (LANDED vs Missing)

### Already LANDED (do not re-implement)

| Component | Status & Scope |
| --- | --- |
| `crates/tiler-core/` | `NativeSelectorScope::PrimaryOnly` (all rules a-i + tests), `HostCapabilities.non_overlay_pager`, `FactName::ProcessId` unavailable / `pid-absent` vs `null`, `tiler-core::shortcuts` catalog. |
| `crates/tiler-protocol/` | v4 codecs and fixtures for `nativeSelectorScope: "primary-only"`, `nonOverlayPager`, `unavailableFacts: ["processId"]`, `window.processId` (`null`/`"pid-absent"`/opaque). |
| `crates/tiler-broker/` | `Host::Gnome` (`org.gnome.Shell`), `--host auto|kde|gnome` (`XDG_CURRENT_DESKTOP` detection), inert `GestureLane` for GNOME, cached `NameOwnerChanged` same-UID auth, `DescribeWorld.inlineCommands` + `inlineResults`, same-UID `SetLogLevel` & `GetSanitizedWorldSummary`, `broker_world_eval` stdin/stdout test binary. |
| `crates/tiler-settings/` | `HostPlatform::Gnome` labels/defaults/conflict rules, `SettingsHostBackend` / `ShortcutHostBackend` / `CapturePauseClient` traits, `Platform::LinuxGnome` diagnostics filtering (`[omnitiler]` token). |
| `crates/omnitiler/` | `planner-service` delegates to `tiler-broker`; `diagnostics` detects GNOME and reads `org.gnome.Shell@wayland.service` filtered to `[omnitiler]`. |
| `crates/tiler-live-fixture/` | Wayland `app_id = "OmniTilerTestWindow"`, sentinel titles, borderless fullscreen support (`--scope-class OmniTilerTestWindow`). |
| `scripts/check-anti-cheat.mjs` | Registers `gnome/src` as production TS/JS root; bans Linux input-injection tokens and `disable_unredirect_for_display` / `disable_unredirect`. |
| `devenv.nix` | Includes `nodejs_24`, `glib.dev` (`glib-compile-schemas`), `dbus`, `systemd`, `zip`/`unzip`. |

### Missing Rust / Contract / Infra Prerequisites

| Gap | Needed By | Notes |
| --- | --- | --- |
| Broker `"not-kwin-owner"` wire reason & `--host=<val>` CLI form (`engine.md` Wave 3 revisit) | M1 | `crates/tiler-broker/src/planner_service/{admission,interface}.rs` still emit `"not-kwin-owner"` under `--host gnome`; `host/mod.rs` rejects `--host=<val>`. |
| Per-window R12 native preimage generalization vs shortcut conflict preimage | M2 | `crates/tiler-broker/src/native_preimage_store.rs` is strictly KWin-typed (`maximize_mode: 0..3`, `desktops`, `stacking`, `deny_unknown_fields`) in `$XDG_RUNTIME_DIR`. GNOME needs distinct handling for per-window state recovery vs persistent `$XDG_CONFIG_HOME/omnitiler/gnome-shortcut-preimage.json` (see Decision G2). |
| `CapturePauseChanged(bool)` broker D-Bus signal + 10 s TTL + disconnect release | M2 / Track 2A | Required by `omnitiler-settings-architecture.md` so key recording temporarily removes OmniTiler keybindings without Wayland inhibit modals; not yet in `tiler-broker`. |
| Broker / handshake Shell-version reporting for Settings System Health | M4 / Track 2A | Settings health check requires verifying GNOME 48+ floor via broker Shell version; not yet exposed on `com.omnitiler.Planner1` or `GetSanitizedWorldSummary`. |
| M4 lock-screen resume contract + broker owner-loss reset | M4 | `world-contract.md` still requires fresh reset on every handshake; `DiscoverWorld` needs resume request/reply (`ready`, `sourceFloor`, `nativeInvalid`, `clock`, `settingsRev`); `retire_sender` must drop retained engine/session on `org.gnome.Shell` owner loss/disconnect and distinguish lock-suspend from manual disable (see Decision G5). |
| GNOME `SettingsHostBackend` + `ShortcutHostBackend` (`linux_gnome.rs`) | M4 / Track 2A | Must resolve `--schemadir` across EGO user install, system install, Nix, and dev tree (see Decision G3). |
| `docs/live-gnome-testing.md`, `just dev-gnome`, `gnome/` scaffold, CI `gnome` job | M1 / M4 | `just/linux.just` `dev-gnome` is currently a fail-closed stub; `.github/workflows/ci.yml` has no GNOME job; `devenv.nix` lacks `gjs` (and nested GNOME dev tooling if used locally). |

---

## 3. Verified GNOME Shell 48 / 49 / 50+ API Realities & Hazards

### 3.1 `compat.ts` Surface (GNOME 48 vs 49 vs 50+)

Prefer runtime feature detection (`typeof fn === 'function'`) over version number
switches (`Config.PACKAGE_VERSION` only as tiebreaker) [OBSERVED: `PaperWM`,
`tilingshell`].

| Area | GNOME 48 | GNOME 49 | GNOME 50+ | `compat.ts` Strategy |
| --- | --- | --- | --- | --- |
| `Meta.Window` maximize / unmaximize | `get_maximized()`, `maximize(flags)`, `unmaximize(flags)` | `is_maximized()`, `get_maximize_flags()`, `maximize()` (0-arg), `unmaximize()` (0-arg), `set_unmaximize_flags(flags)` | Same as 49 | Feature-check `is_maximized` / `get_maximize_flags` / `set_unmaximize_flags`; observe via `maximized-horizontally` & `maximized-vertically` GObject properties/signals (stable across 48-50). |
| `Main.wm.addKeybinding` handler | 4 args `(display, window, event, binding)` | Same | Same | 48+ floor avoids pre-48 3-arg split; ignore unused args cleanly. |
| `St.BoxLayout` orientation | `orientation: Clutter.Orientation.*` (`vertical` deprecated) | Same | Same | Use `orientation` directly (48+ floor). |
| Cursor setting | `global.display.set_cursor(Meta.Cursor.*)` | Same | `global.stage.set_cursor_type(Clutter.CursorType.*)` | Feature-check `global.stage.set_cursor_type` if custom cursors are ever set (avoid setting cursors unless needed). |
| Wayland-only removals | `Clutter.GrabState`, `grab.get_seat_state()`, `Meta.is_wayland_compositor()` exist | Same | Removed | Never call `Clutter.GrabState` / `get_seat_state()`; feature-check `Meta.is_wayland_compositor?.() ?? true`. |
| Nested dev session | `gnome-shell --nested --wayland` | `gnome-shell --devkit` (`mutter-devkit`) | `gnome-shell --devkit` | `just dev-gnome` probes `gnome-shell --help` for `--devkit`, falling back to `--nested --wayland`. |

### 3.2 High-Risk Mutter Mechanics to Design Around

1. **CSD shadows vs `Meta.WindowActor` geometry (corrects backlog M3 wording)**:
   - [OBSERVED: `tilingshell`, `MosaicWM`, `PaperWM`] `Meta.WindowActor` bounds
     include invisible CSD drop shadows (20-40 px) and lag on back-to-back
     `move_resize_frame`.
   - **Rule**: Size and position border/underlay widgets from
     `metaWindow.get_frame_rect()` on `Meta.Window` `'position-changed'` and
     `'size-changed'` signals (zero polling). Use `GObject.Binding` on
     `Meta.WindowActor` only for compositor transform/animation properties
     (`scale-x`, `scale-y`, `translation-x`, `translation-y`) and visibility.
   - **Crash guard**: [OBSERVED: `MosaicWM`] Calling `get_frame_rect()` or
     `move_resize_frame()` on a disposed `Meta.Window` or destroyed actor
     segfaults libmutter. Guard every access with liveness checks
     (`actor = win.get_compositor_private(); !!actor && !actor.is_destroyed()`
     and membership in `global.display.get_tab_list` / close-tracker).

2. **`workspaces-only-on-primary` sticky & `get_workspace() === null` trap**:
   - [OBSERVED: `MosaicWM`] Under stock `workspaces-only-on-primary = true`,
     Mutter sets `is_on_all_workspaces() === true` for EVERY window on a
     secondary monitor, and `window.get_workspace()` can return `null` during
     monitor transitions (`window-left-monitor` / `window-entered-monitor`).
   - **Rule**: Never conflate monitor-policy secondary windows with user-sticky
     windows (`WindowFact.sticky`). Distinguish real sticky
     (`is_always_on_all_workspaces()` vs `is_on_all_workspaces()` - verify exact
     Mutter 48-50 behavior live in M2) and guard `get_workspace() === null`
     during monitor-crossing transients (emitting neutral/held facts rather than
     crashing or misreporting).

3. **Mutter `dynamic-workspaces` vs `host_owned: true` workspaces**:
   - [OBSERVED: `PaperWM`, `MosaicWM`] Stock GNOME enables
     `org.gnome.mutter dynamic-workspaces = true`. Closing the last window on a
     non-trailing workspace causes Mutter to destroy that workspace and reindex
     later workspaces before deferred callbacks fire; calling
     `workspace.index()` on a destroyed `Meta.Workspace` crashes libmutter.
   - **Rule**: Never call methods on cached `Meta.Workspace` objects without
     verifying membership in `global.workspace_manager.get_workspace_by_index(i)`
     and pruning signal connections on `workspace-removed`.
   - **Policy question**: How `dynamic-workspaces = true` interacts with
     OmniTiler's v4 workspace ring (empty workspace retention, trailing spare,
     and `WeakMap` wrapper identity stability - `MosaicWM` notes GJS can return
     distinct JS wrappers for the same workspace) needs an explicit design
     decision and M2 live verification (see Decision G4).

4. **Group underlay Z-order & Mutter restacking**:
   - [OBSERVED: `tilingshell`, `MosaicWM`, `PaperWM`] `St.Widget` actors can live
     inside `global.window_group` via `set_child_below_sibling(underlay, lowestActor)`,
     but Mutter periodically resyncs `global.window_group` child order.
   - **Rule**: Re-pin border (above focused actor) and underlay (below lowest
     member actor) on `global.display` `'restacked'`, verifying
     `actor.get_parent() === global.window_group`. Hide all overlays with strict
     `.hide()` (`visible = false`, never `opacity = 0`) when any fullscreen
     window covers that output or `Main.overview.visible` is true.
   - **Fallback**: Per `docs/decisions/visuals.md`, if M3 live testing proves
     that inserting an underlay actor into `global.window_group` disrupts
     Overview or `MUTTER_DEBUG=kms` direct scanout (or cannot maintain
     below-member proof), degrade honestly to `unrepresentable` (or evaluate
     `Main.layoutManager._backgroundGroup` below all windows if proof holds).

5. **Grab ops, Escape-cancel (`REQ-DRAG-04`), and active-drag tracking**:
   - [OBSERVED: `PaperWM`, `tilingshell`, `MosaicWM`] `global.display`
     `'grab-op-begin'` / `'grab-op-end'` pass `(display, metaWindow, grabOp)`:
     - Ignore `COMPOSITOR`, `FRAME_BUTTON`.
     - Move ops: `MOVING`, `MOVING_UNCONSTRAINED` (handle `KEYBOARD_MOVING`
       separately or exclude from pointer-drop).
     - Resize ops: pointer + keyboard `RESIZING_*`.
   - **Zero idle polling**: Track drag pointer position ONLY while a move grab
     is active, driven by `metaWindow` `'position-changed'` +
     `global.get_pointer()` (re-checking `global.get_pointer()` synchronously
     inside `'grab-op-end'` for 0 ms terminal dispatch). Disconnect immediately
     on `'grab-op-end'`. Never install an idle `stage` `'motion-event'` listener
     or polling timer when not dragging.
   - **Escape-cancel gap (`OPEN`)**: Mutter's `'grab-op-end'` carries no
     cancelled boolean, and `global.display.end_grab_op` was removed in GNOME 44.
     Must verify in M2 whether a grab-scoped `global.stage` `'captured-event'`
     listener sees `Clutter.KEY_Escape` before Mutter ends the grab (or whether
     `REQ-DRAG-04` has a documented Mutter host limitation).

6. **Output identity (`OutputIdentity`)**:
   - [OBSERVED: `PaperWM`] Query `org.gnome.Mutter.DisplayConfig`
     `GetCurrentState` asynchronously on startup and `monitors-changed` to obtain
     `(connector, manufacturer, model, serial)` tuples, correlated to
     `Main.layoutManager.monitors` indices via
     `global.backend.get_monitor_manager().get_monitor_for_connector(connector)`.
   - On GNOME 48-50 this works uniformly without spawning subprocesses. While an
     async `GetCurrentState` call is in flight after hotplug, report connector
     identity (or hold until `GetCurrentState` settles without blocking the Shell
     main loop).

7. **Focus-follows-cursor (FFC) & cursor warp (`REQ-MOU-01..03`)**:
   - `Clutter.get_default_backend().get_default_seat().warp_pointer(x, y)` works
     across GNOME 48-50 [OBSERVED: `PaperWM`, `tilingshell`], so GNOME can
     advertise `cursorWarp: true` once verified live in M2 (including confirming
     whether synthetic `warp_pointer` emits a crossing/motion event so warp
     suppression prevents FFC feedback loops).
   - For FFC (`focusFollowsCursor: true`, default `false`): zero stage motion
     subscriptions when FFC is off (`gaming-verification-protocol.md`). When FFC
     is on, prefer event-driven actor `'enter-event'` on managed window actors
     (with fullscreen-output short-circuit) over high-rate `global.stage`
     `'motion-event'` to keep 1000 Hz mouse-sweep wakeups <= 5.0/s.

8. **Wayland async configure & settle behavior**:
   - `metaWindow.move_resize_frame(false, x, y, w, h)` sends a Wayland
     `xdg_toplevel.configure`; the client commits its new buffer asynchronously
     (and may clamp to client min-size or integer cell multiples).
   - Never add settle sleeps (`docs/principles.md#ordering-and-races`). Observe
     actual committed geometry on `'position-changed'` / `'size-changed'` and
     rely on v4 latest-state convergence.
   - Maximize/unmaximize before geometry writes: when tiling a maximized window,
     call `compat.unmaximize(win)` before `move_resize_frame`, following v4
     `StateTarget` ordering.

9. **EGO review & lifecycle rules**:
   - Unminified readable ESM output (no opaque minified bundles); include clean
     TypeScript source/build instructions.
   - Zero `unlock-dialog` in `metadata.json` `session-modes`.
   - Zero module-scope mutable state surviving `disable()`; disconnect every
     signal ID, destroy every `St.Widget` and `PanelMenu.Button`, remove every
     `GLib.Source` timeout/idle, remove every `Main.wm.removeKeybinding`, cancel
     every `Gio.Cancellable` / D-Bus proxy / `bus_watch_name`.
   - `prefs.js` imports only GTK4/Adwaita/Gio/GLib (never `Clutter`/`Meta`/`St`/
     `Shell`); launch `omnitiler-settings` via `Gio.DesktopAppInfo` (clean for
     EGO review) with fallback status message if the binary/desktop entry is not
     installed.
   - Modern GNOME 45+ EGO `.zip` excludes `schemas/gschemas.compiled` [OBSERVED:
     `tilingshell`, `MosaicWM`], whereas distro/Nix/dev installs compile it via
     `glib-compile-schemas`.

---

## 4. Proposed `gnome/` Architecture & Module Layout

```text
gnome/
  package.json                 # TypeScript + esbuild + node --test (see Decision G1)
  tsconfig.json                # Strict TS mirroring kwin/tsconfig.json, ESM output
  tsconfig.test.json
  metadata.json                # uuid: omnitiler@omnitiler.com, shell-version: ["48","49","50"]
  schemas/
    org.gnome.shell.extensions.omnitiler.gschema.xml
  src/
    extension.ts               # Extension subclass: enable()/disable(), lifecycle wiring
    compat.ts                  # GNOME 48/49/50+ feature-detected API shims
    dbus-client.ts             # Async Gio.DBus client + bus_watch_name + CapturePauseChanged
    world-client.ts            # Thin adapter binding to shared/local v4 wire + state machine
    observe.ts                 # Meta.Window / DisplayConfig / Workspace / scope-class snapshot
    apply.ts                   # Latest-state diff apply: move_resize_frame, maximize, fullscreen, sticky, focus, workspaces
    shortcuts.ts               # Main.wm.addKeybinding, inlineCommands batching, CapturePause, preimage restore
    drag.ts                    # grab-op-begin/end, active-drag position-changed tracking, 0 ms drop
    pointer.ts                 # Clutter.Seat.warp_pointer + event-driven FFC
    overlays.ts                # Live-anchored border, group underlay, drag preview, strict .hide()
    pager.ts                   # PanelMenu.Button top-bar pager (nonOverlayPager: true)
    log.ts                     # [omnitiler] console.* wrapper gated on GSettings debug-logging
    prefs.ts                   # ~150-LOC GTK4/Adwaita ExtensionPreferences shim
  tests/
    fake-shell.ts              # Deterministic Meta/Clutter/St/Gio mock matching real GNOME 48-50 shapes
    compat.test.ts             # 48 vs 49 vs 50 feature-detection unit tests
    observe.test.ts            # CSD frame rect, PrimaryOnly sticky trap, dynamic-workspace liveness, ProcessId=null
    apply.test.ts              # Latest-state drop, Overview deferral, fullscreen protection, ordering
    conformance.test.ts        # Shared v4 conformance against real tiler-broker (`broker_world_eval`)
    overlays-gaming.test.ts    # Strict visible=false (never opacity=0), restacked re-pinning, zero idle listeners
    lifecycle.test.ts          # enable/disable leak audit, screen-lock resume vs manual disable, daemon restart
```

Key architectural invariants (enforced by `omnitiler-review`):
- **Zero policy in TS**: all layout, classification, focus, workspace, and
  presentation decisions come from `tiler-core` via `tiler-broker`.
- **Single-hop overlays**: unlike KWin (script -> D-Bus -> C++ effect), GNOME
  renders borders, underlays, drag previews, and the top-bar pager in-process
  from `WorldReply.presentation` (zero extra D-Bus hop).
- **Explicit user commands always reach core**: `shortcuts.ts` never drops a
  chord on fullscreen, floating, or window-state checks.
- **Fail open + auto-recover**: broker disconnect, `PrepareForSleep`, Overview,
  or malformed reply hides overlays, keeps windows visible/usable, and recovers
  automatically via `bus_watch_name` / `monitors-changed` / `Overview.hidden`.

---

## 5. Fleshed-Out Milestones (M0-M4 & Wave 4 Handoff)

### M0 - Pre-flight Broker & Shared-Client Prep `[host: any, linux]`
- Extract protocol-pure v4 TS client modules from `kwin/src/` into a shared
  internal TS package (G1: IIFE bundle for KWin, ESM bundle for GNOME;
  `node --test` + `esbuild` + `typescript`; split `world-report.ts` so KWin-only
  `nativeGesture`/`cursorWindow` are not sent on `Host::Gnome` and expose real
  `scale`, `connector`, `primary`, `gestureIngress`, `pointerActivity`,
  `warpSpent`).
- Host-neutralize `"not-kwin-owner"` and add `--host=<val>` support in
  `crates/tiler-broker/` (updating affected tests/docs).
- Add `CapturePauseChanged(bool)` (10 s TTL + disconnect release),
  `RestoreShortcutPreimage` RPC (backed by shared `ShortcutPreimageLedger` in
  `crates/tiler-settings/`, G2), and connected compositor version reporting to
  `crates/tiler-broker/` (implementing `DaemonControlClient` per S1).
- Generalize `crates/tiler-broker/src/native_preimage_store.rs` for host-neutral
  per-window R12 state recovery (`maximize`, `fullscreen`, `sticky`,
  `workspaces`) across KDE and GNOME (G2).
- Write `docs/live-gnome-testing.md` (mirroring `docs/live-kwin-testing.md`
  fixture-first posture, real GNOME 48+ session + optional host
  `--devkit`/`--nested`, `--scope-class OmniTilerTestWindow`, safety/teardown;
  keep `devenv.nix` lean per G6).

### M1 - Minimal Vertical Slice & Offline Conformance `[host: linux, gnome]`
- Scaffold `gnome/` ESM TypeScript extension (`omnitiler@omnitiler.com`),
  GSettings schema (`org.gnome.shell.extensions.omnitiler`), `compat.ts`
  (48/49/50+), and `log.ts` (`[omnitiler]` prefix + `debug-logging` gate).
- Implement async `Gio.DBus` client (`com.omnitiler.Planner1`) + `bus_watch_name`
  bounded recovery (no KWin-style 25 s silent-drop watchdog hacks).
- Implement `observe.ts`: `Meta.Window` frame rects (`get_frame_rect()`),
  `DisplayConfig` `OutputIdentity`, stable workspace identity with liveness
  guards, `FactName::ProcessId` in `unavailableFacts` (`null`), `--scope-class
  OmniTilerTestWindow` dev fence (via dev GSettings key or env var).
- Implement `apply.ts`: `move_resize_frame`, maximize/unmaximize via `compat.ts`,
  fullscreen/focus application, Overview deferral (pause writes while
  `Main.overview.visible`, re-capture on `hidden`), 0 ms expedited capture on
  proven async arrival, latest-state drop.
- Replace `just/linux.just` `dev-gnome` stub with working build + schema compile
  + `--devkit`/`--nested` + live-session dev workflow.
- **Exit gate**: offline conformance tests pass against real `tiler-broker`
  (`broker_world_eval`); `node scripts/check-anti-cheat.mjs` passes on
  `gnome/src`; live `tiler-live-fixture` tiles/closes/reflows two scoped windows
  on GNOME 48+ Wayland.

### M2 - Workspaces, Keybindings, Drag, Pointer & Gaming Safety `[host: gnome]`
- Native Mutter workspaces (`AllOutputs` + `NativeSelectorScope::PrimaryOnly`),
  observing `changed::workspaces-only-on-primary` (re-handshake) and
  `dynamic-workspaces` pruning safely; distinguish user sticky from
  secondary-monitor policy sticky; guard `get_workspace() === null`.
- `Main.wm.addKeybinding` wired to per-action GSettings `as` keys + 1-RTT
  `inlineCommands` batching on `DescribeWorld` + `CapturePauseChanged` temporary
  unbind/rebind; live AZERTY `Shift+Digit1..9` verification.
- Reversible GSettings shortcut conflict backup/restore (`Super+L` never
  overridden; automatic restore in `disable()` when `!Main.sessionMode.isLocked`)
  and R12 per-window native state preimage strategy per Decision G2.
- Drag-and-drop via `grab-op-begin`/`grab-op-end` + active-drag
  `position-changed` pointer tracking + 0 ms terminal dispatch; verify
  `REQ-DRAG-04` Escape-cancel behavior live.
- `Clutter.Seat.warp_pointer` (`cursorWarp: true` with warp-loop suppression) +
  event-driven FFC (zero stage motion listeners when FFC is off, fullscreen
  short-circuit when on).
- Strict `is_fullscreen()` non-interference (zero unasked geometry/focus writes;
  explicit commands still reach core).
- **Exit gate**: multi-output `PrimaryOnly` + `AllOutputs` fixture tests pass;
  keybindings, drag-drop, FFC/warp, and fullscreen non-interference verified on
  GNOME 48+ Wayland.

### M3 - Live-Anchored Overlays & Top-Bar Pager `[host: gnome]`
- Active window border (`St.DrawingArea` or `St.Widget` sized from
  `get_frame_rect()` on `position-changed`/`size-changed`, transform-bound to
  `Meta.WindowActor`, re-pinned on `restacked`, liveness-guarded).
- Group underlay below lowest visible member in `global.window_group` (re-pinned
  on `restacked`, live-verified for Overview + `MUTTER_DEBUG=kms` direct scanout;
  degrade cleanly to `unrepresentable` if proof fails).
- Drag drop-zone preview widget (active only during move grabs, destroyed/hidden
  on `grab-op-end`).
- Strict `.hide()` (`visible = false`, never `opacity = 0`) on fullscreen and
  Overview; zero `disable_unredirect_for_display`.
- `PanelMenu.Button` top-bar workspace pager (`nonOverlayPager: true`), click
  routing through normal `WorldCommand`, plus quick-settings menu entry launching
  `omnitiler-settings`.
- **Exit gate**: live visual/animation verification + early `MUTTER_DEBUG=kms`
  direct-scanout smoke check proving overlays never block fullscreen unredirect.

### M4 - Lock/Wake Reliability, Settings Integration, Observability & CI `[host: linux, gnome]`
- Implement ratified lock-screen resume protocol (`DiscoverWorld` resume +
  broker owner-loss engine teardown + lock-suspend vs manual-disable distinction
  per Decision G5) and amend `docs/porting/world-contract.md`.
- `PrepareForSleep` (systemd-logind D-Bus), display hotplug, fractional-scale
  changes, and daemon-restart fail-open recovery.
- ~150-LOC GTK4/Adwaita `prefs.js` (daemon/extension health status, 3 quick
  prefs, "Open Full OmniTiler Settings" launcher via `Gio.DesktopAppInfo`).
- GNOME `SettingsHostBackend` + `ShortcutHostBackend` (`linux_gnome.rs`) in
  Track 2A `omnitiler-settings` (resolving `--schemadir` cleanly per Decision
  G3), live `debug-logging` toggle, and `omnitiler diagnostics` export
  verification.
- Add `gnome` CI job in `.github/workflows/ci.yml` (typecheck, build,
  `glib-compile-schemas --strict`, offline unit + `broker_world_eval` conformance
  tests, EGO zip sanity check, anti-cheat scan).
- **Exit gate**: repeated lock/unlock, sleep/wake, hotplug, fractional scale,
  and daemon-restart tests pass with zero leaked signals/actors; CI green.

### Wave 4 Handoff (Packaging & Physical/Gaming Acceptance)
- Linux 4-package split (`omnitiler-gnome` across RPM/DEB/AUR/NixOS/Home Manager
  + unminified EGO `.zip` without `schemas/gschemas.compiled`).
- Mandatory Gaming Verification Battery Legs G1-G4 (`MUTTER_DEBUG=kms` scanout,
  CPU/wakeups/frame-time) and physical acceptance checklist.

---

## 6. Resolved Planning Decisions (Ratified & Synced 2026-12-07)

All six pre-implementation decisions (`G1`-`G6`) were ratified by the user on
2026-12-07 and synced into [gnome.md](../../decisions/gnome.md),
[settings.md](../../decisions/settings.md),
[reference-and-shortcuts.md](../../decisions/reference-and-shortcuts.md),
[backlog.md](../../backlog.md), and active `docs/changes/` specs.

### G1. TypeScript Test Runner & Shared v4 Client Code (`kwin/` vs `gnome/`) - DECIDED (2026-12-07)
- **Decision (Option 1)**: Use `node --test` + `esbuild` + `typescript` in
  `gnome/` (matching `kwin/`, dropping Vitest) and extract the protocol-pure v4
  TS modules (`world-seq.ts`, `world-connection.ts`, `world-report.ts`,
  `world-state.ts`, `world-focus-changes.ts`, `world-command-context.ts`) into
  a shared internal TS package bundled to IIFE for KWin and ESM for GNOME.

### G2. Two Distinct Preimage Stores (`native_preimage_store.rs` Conflation) - DECIDED (2026-12-07)
- **Decision (Consolidated Rust `ShortcutPreimageLedger` + Broker RPC, no TS fallback)**:
  1. Build one shared safe-Rust `ShortcutPreimageLedger` in `crates/tiler-settings/`
     (minimal chord-level stripping rather than wiping whole multi-binding OS
     keys, explicit Apply-once with zero runtime/lock churn, first-touch original
     capture, `applied` tracking, conditional restore that preserves later user
     edits). Expose a broker RPC (`RestoreShortcutPreimage`) invoked by
     `extension.disable()` only when `!Main.sessionMode.isLocked`, keeping
     **zero** foreign GSettings writes or JSON preimage parsing inside the GNOME
     TS extension (if disabled while the broker is down, `omnitiler restore` or
     Settings still holds the durable ledger). Extend this ledger incrementally
     across platforms (GNOME + KDE first; macOS/Windows refactored onto it when
     touched).
  2. Keep `crates/tiler-broker/src/native_preimage_store.rs` in `$XDG_RUNTIME_DIR`
     strictly for ephemeral per-window R12 state recovery (`maximize`,
     `fullscreen`, `sticky`, `workspaces`), generalized across KDE and GNOME.

### G3. Settings Source of Truth & EGO `--schemadir` Resolution - DECIDED (2026-12-07)
- **Decision (Option 1)**: GSettings (`org.gnome.shell.extensions.omnitiler`) is
  the single source of truth on GNOME (no second JSON v2 file persisted on
  GNOME); `tiler-settings`'s `schema_v2` serves as the shared in-memory typed
  model/defaults/validator mapped to GSettings keys. `linux_gnome.rs` resolves
  `--schemadir` in order: `OMNITILER_GNOME_SCHEMADIR` (dev override) ->
  `$XDG_DATA_HOME/gnome-shell/extensions/omnitiler@omnitiler.com/schemas` ->
  `/usr/share/gnome-shell/extensions/omnitiler@omnitiler.com/schemas` ->
  system default schema path, failing closed with an actionable System Health
  message if missing or uncompiled.

### G4. Mutter `dynamic-workspaces = true` Behavior - DECIDED (2026-12-07)
- **Decision (Option 1)**: Coexist truthfully with stock
  `org.gnome.mutter dynamic-workspaces = true` (never force
  `dynamic-workspaces = false`). Observe Mutter's live workspace list, guard
  every `Meta.Workspace` access with liveness checks, report Mutter-pruned
  workspaces as removed via normal v4 `host_owned: true` convergence, test both
  `dynamic-workspaces = true` and `false` in M2, and verify
  `WeakMap<Meta.Workspace, string>` wrapper stability live in M2 (falling back
  to GObject-tagged IDs if GJS returns distinct JS wrappers).

### G5. M4 Lock-Screen Resume vs Manual Disable/Re-enable - DECIDED (2026-12-07)
- **Decision (Option 1)**: `extension.disable()` sends a lightweight
  `DiscoverWorld` lifecycle hint (`suspend-for-lock` when
  `Main.sessionMode.isLocked`, `reset` otherwise) and keeps zero module-scope
  state across `disable()`. On `enable()`, the extension sends
  `DiscoverWorld(resume)` with its current fixed capabilities
  (`nativeSelectorScope`, etc.). The broker resumes (returning `ready`,
  `sourceFloor`, `nativeInvalid`, `clock`, `settingsRev`) ONLY if the same
  trusted `org.gnome.Shell` owner is in `suspend-for-lock` AND fixed
  capabilities match; otherwise it falls back cleanly to a fresh `handshake`.
  Any `NameOwnerChanged` loss/change of `org.gnome.Shell` immediately drops the
  retained engine/session (no retention timer). Amend
  [world-contract.md](../../porting/world-contract.md) handshake/lifetime rules
  accordingly in M4.

### G6. GNOME Development & Live-Test Host Environment - DECIDED (2026-12-07)
- **Decision (Option 1)**: Keep `devenv.nix` lean for offline GNOME builds,
  GSettings schema compilation, and `node --test` + `broker_world_eval`
  conformance on any Linux host (no `gnome-shell`/`mutter` closure in
  `devenv.nix`; optionally add lightweight `gjs` later only if GJS-level
  offline tests prove useful). Run live M1-M4 fixture legs (`--scope-class
  OmniTilerTestWindow`) on a real GNOME 48+ Wayland session or GNOME host via
  `just dev-gnome` (supporting live session plus optional host
  `gnome-shell --devkit`/`--nested`), and reserve physical GNOME 48+ Wayland
  hardware for Wave 4 Gaming G1-G4 (`MUTTER_DEBUG=kms` scanout, CPU/wakeups)
  and multi-output acceptance.
