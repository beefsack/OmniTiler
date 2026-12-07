# Unified `omnitiler-settings` Architecture (`iced` + `tiny-skia`)

Technical design specification for Deep-Dive B (`D6.1`, `D6.2`, `D6.4`, `D7.4`,
`D8.4`, `DA.3`): standalone safe-Rust Settings application (`omnitiler-settings`),
shared non-GUI settings domain crate (`crates/tiler-settings/`), 4-OS backend
IPC and live-apply plumbing, fail-open key-chord recording handshake, system
theme/accessibility integration, and First-Run System Health UX.

Authority and related records:
- [VISION.md](../../VISION.md) (`Configurability`, `Simplicity`, `Performance And Responsiveness`, `Reliability`, `Rust First`, `One Core`)
- [docs/principles.md](../principles.md) (`Simplicity`, `Consistency`, `Layering`, `Resilience`, `Efficiency`, `Rust and Memory Safety`)
- [docs/decisions/settings.md](../decisions/settings.md) (`D6.1`, `D6.2`, `D6.3`, `D7.4`, `D8.4`)
- [docs/decisions/kde.md](../decisions/kde.md) (`D6.4`, `D7.3`), [docs/decisions/gnome.md](../decisions/gnome.md) (`D5.1`, `D5.2`, `D6.1`), [docs/decisions/windows.md](../decisions/windows.md) (`D7.1`, `D8.4`), [docs/decisions/macos.md](../decisions/macos.md) (`D3.2`, `D3.3`, `D7.2`)
- [docs/changes/shortcuts-catalog-and-profiles.md](shortcuts-catalog-and-profiles.md) (`D6.3`, `D8.4`, `DA.1`-`DA.4`)

---

## 1. `iced` + `tiny-skia` Technical Verification & Crate Split

### 1.1 Target `iced` Version and Feature Flags (Verify on Day 1)

Recommended crate version: **`iced = "0.14"`** (latest stable `0.14.0`,
introducing reactive rendering so an idle Settings window performs zero frame
redraws and consumes 0% CPU).

`iced 0.14`'s default feature set enables `wgpu` alongside `tiny-skia`. We set
`default-features = false` to exclude `wgpu` completely -- eliminating Vulkan,
DX12, Metal, OpenGL, and `naga` shader compilation, avoiding GPU driver/VM/RDP
failure modes, and keeping software rendering identical across all 4 OSes:

```toml
# crates/tiler-settings-ui/Cargo.toml (binary: omnitiler-settings)
[dependencies]
iced = { version = "0.14", default-features = false, features = [
    "tiny-skia",
    "crisp",
    "thread-pool",
    "canvas",
] }
tiler-core = { path = "../tiler-core" }
tiler-settings = { path = "../tiler-settings" }

[target.'cfg(target_os = "linux")'.dependencies]
# Verify exact iced 0.14 Linux Wayland/theme feature names against the upstream
# iced 0.14 Cargo.toml manifest during the Day-1 Track 2A smoke check (S4).
iced = { version = "0.14", default-features = false, features = [
    "tiny-skia",
    "crisp",
    "thread-pool",
    "canvas",
    "linux-theme-detection",
    "wayland",
    "x11",
] }
```

Feature rationale:
- **`tiny-skia`**: Pure-Rust 2D CPU renderer over `softbuffer` (GDI/Win32 on
  Windows, CoreGraphics/CALayer on macOS, Wayland `wl_shm` / X11 SHM on Linux).
  Zero GPU context, zero anti-cheat/overlay interaction, works reliably in VMs
  and remote sessions.
- **`crisp`**: Pixel-snapped layout and text alignment for sharp rendering at
  fractional scaling (`125%`, `150%`, `175%`).
- **`thread-pool`**: Lightweight `futures::executor::ThreadPool` for background
  I/O tasks (`Task::perform`) without dragging `tokio` into the workspace.
  Matches `crates/omnitiler/Cargo.toml` (`zbus` with `async-io` + `blocking-api`,
  zero `tokio`).
- **`canvas`**: Powers the live Active Border / Group Underlay mini-preview on
  the Appearance page (color selection uses simple hex input + RGBA sliders +
  curated swatches rather than a custom HSV canvas wheel, per `S4`).
- **`wayland`** + **`x11`** (Linux): Enables Wayland (`winit` dynamically loads
  Wayland client libraries and decorations under KWin and Mutter) and X11
  backends. Verify exact `iced 0.14` feature names against the upstream
  `iced` manifest during the Day-1 Track 2A smoke check (`S4`).
- **No `fira-sans` embedded font**: `cosmic-text` resolves system UI fonts via
  `fontconfig` (Linux), DirectWrite (Windows), and CoreText (macOS), avoiding
  embedded font bloat and matching desktop typography.

### 1.2 Dependency, License & Safety Audit (`deny.toml` & `#![forbid(unsafe_code)]`)

- **Core stack licenses (verified)**:
  - `iced` (`0.14.0`): `MIT`
  - `tiny-skia`: `BSD-3-Clause`
  - `cosmic-text`: `MIT OR Apache-2.0`
  - `softbuffer`: `MIT OR Apache-2.0`
  - `winit`: `Apache-2.0`
  - `mundy` (cross-platform light/dark + accent preference reader): `Apache-2.0`
  - Zero GPL, LGPL, or AGPL contamination anywhere in the `omnitiler-settings`
    dependency graph (the MIT boundary in `docs/decisions/development.md#licensing`
    stays intact).
- **`deny.toml` lockfile verification gate**:
  - Current `deny.toml` allows: `Apache-2.0`, `MIT`, `Unicode-3.0`,
    `BSD-2-Clause`, `BSD-3-Clause`, `ISC`.
  - Transitive graphics/compression/utility dependencies pulled by `iced 0.14` +
    `tiny-skia` + `cosmic-text` commonly include strictly permissive licenses
    such as `Zlib`, `BSL-1.0`, or `CC0-1.0`.
  - Wave 2A must run `cargo deny --locked check licenses bans sources` against
    the real resolved `Cargo.lock` across all 4 targets and update
    `scripts/third-party-notices.sh` (`cargo-about`) to include
    `omnitiler-settings`. See Approved Decision `DB.1`.
- **`#![forbid(unsafe_code)]` enforcement**:
  - Both `crates/tiler-settings/` and `crates/tiler-settings-ui/` inherit
    `[lints] workspace = true` (`unsafe_code = "forbid"`).
  - Neither crate contains any `unsafe` block. Platform backends rely solely on
    safe external crates (`zbus`, `mundy`, `serde`, `windows` safe WinRT/Registry
    wrappers, `objc2-*`) or delegate narrow OS FFI calls (e.g., macOS SkyLight
    Desktop-N SPI, Windows named-pipe DACL helper) to existing reviewed FFI
    modules (`crates/tiler-windows/src/ffi/`, `crates/tiler-macos/src/ffi/`).

### 1.3 Binary Size, Runtime Footprint & Packaging Impact

- **Daemon RAM & gaming overhead**: **0 bytes** in every tiling daemon
  (`omnitiler`, `tiler-windows`, `tiler-macos`). `omnitiler-settings` is a
  separate on-demand binary spawned only when the user opens Settings and
  exits completely on close.
- **Estimated stripped release binary**: ~8-14 MB with `tiny-skia` (compared to
  ~25-40 MB when `wgpu` + `naga` are enabled).
- **Per-OS packaging**:
  - **Linux (`D7.3`)**: Ships inside the `omnitiler` core package alongside
    `omnitiler` (broker/tray) plus `/usr/share/applications/com.omnitiler.Settings.desktop`.
    Links no GTK/GLib/Qt C libraries (`wayland` dynamic Wayland loading via
    `winit` + `fontconfig` only), so
    KDE-only users never install GTK4 and GNOME-only users never install Qt6.
    Add `fontconfig` (and `pkg-config` if required by `fontconfig-sys`) to
    `devenv.nix` and `flake.nix` before Wave 2A builds; advise a session restart
    per `AGENTS.md` once `devenv.nix` changes.
  - **Windows (`D7.1`)**: Colocated `omnitiler-settings.exe` beside
    `omnitiler.exe` in the per-user Inno Setup install dir and portable `.zip`;
    uses `#![windows_subsystem = "windows"]` (no console window flash) and
    `+crt-static` (verified by `dumpbin`, zero MSVC redistributable or WebView2
    dependency).
  - **macOS (`D7.2`)**: Bundled inside `OmniTiler.app/Contents/MacOS/omnitiler-settings`
    (`arm64`, macOS 15+), signed with the same Developer ID Team OU designated
    requirement inside the notarized `.dmg` and Homebrew Cask.

### 1.4 Clean Crate Split & Dependency DAG

```text
crates/tiler-core/          (0 deps, #![forbid(unsafe_code)])
  |- settings_catalog.rs    (portable fields, bounds, tokens, validation)
  |- settings_state.rs      (v4 SettingsState wire model)
  |- shortcuts.rs           (ActionId, Chord, ShortcutProfile, ConflictMode, resolution)

crates/tiler-settings/      (non-GUI domain/persistence/IPC, #![forbid(unsafe_code)])
  |- schema_v2.rs           (unified typed settings model & JSON v2 schema, Windows v1 & macOS DevSettings migration)
  |- storage.rs             (atomic temp-write + rename, optimistic expected_revision, corrupt & valid backup/reset)
  |- host_backend.rs        (SettingsHostBackend, ShortcutHostBackend, DaemonControlClient, CapturePauseClient, descriptors)
  |- preimage_ledger.rs     (shared ShortcutPreimageLedger: chord-level stripping, first-touch original, conditional restore)
  |- update_check.rs        (D7.4 opt-out passive daily GitHub Releases check, Win/macOS feature-gated)
  |- backend/
       |- linux_kde.rs      (zbus KGlobalAccel reconciler D6.4 + ShortcutPreimageLedger, direct kwinrc INI read, kwriteconfig6 write, dual KWin/Effects reconfigure, broker IPC)
       |- linux_gnome.rs    (gsettings CLI with --schemadir resolution, ShortcutPreimageLedger, broker IPC)
       |- windows.rs        (JSON v2, control named pipe, HKCU Run, positive-only Xbox status)
       |- macos.rs          (JSON v2, control Unix socket, DesktopPreimageFile -> ShortcutPreimageLedger, SMAppService, probes)

crates/tiler-settings-ui/   (standalone iced GUI binary `omnitiler-settings`, #![forbid(unsafe_code)])
  |- main.rs                (CLI --page routing, single-instance handoff, iced::application)
  |- state.rs               (AppState, Message, debounced save & type-separated staged host-apply machine)
  |- theme.rs               (iced built-in linux-theme-detection + WinRT/AppKit accent -> iced::Theme::custom + WCAG tokens)
  |- recorder.rs            (CapturePauseLease lifecycle + IME-disabled iced KeyPressed -> tiler-core Chord)
  |- pages/                 (6 shared pages: tiling, workspaces, appearance, keybindings, apps, system)
```

Architectural invariants:
1. `crates/tiler-core/` stays 100% dependency-free and platform-neutral.
2. `crates/tiler-settings/` owns all persistence, migrations, IPC, shortcut
   conflict probing, preimage management, and unit/contract tests -- runnable
   headlessly in CI with zero GUI/display server.
3. `crates/tiler-settings-ui/` contains zero `#[cfg(target_os = ...)]` branches
   in its page views; all OS-specific controls, labels, warnings, and actions
   arrive strictly through `SettingsHostBackend`, `ShortcutHostBackend`, and
   `DaemonControlClient`.

---

## 2. 4-OS Backend & Live-Apply IPC Architecture (`D6.1`, `D6.2`, `D7.4`, `D8.4`)

### 2.1 Unified Save Semantics (`D6.2`)

Every control falls into one of two unambiguous persistence lanes:

1. **Ordinary OmniTiler settings (instant live-apply)**:
   - Covers `Tiling`, `Workspaces`, `Appearance`, `Apps & Gaming`,
     `update_check` toggle, and non-host-mutating chord edits on Windows/macOS.
   - Toggles, dropdowns, color picks, and committed chord edits persist
     immediately via atomic write + daemon wake; continuous sliders (`gaps`,
     `border.width`, `border.radius`, `border.gap`, `underlay.extension`) use a
     120 ms trailing debounce while dragging (justified per `principles.md#simplicity`:
     avoids spawning dozens of `kwriteconfig6`/`gsettings` subprocesses and
     per-frame compositor re-tiles mid-drag) and commit immediately on pointer
     release.
   - UI feedback is a quiet 2-second inline `"Saved"` pill in the page header
     (zero modal `"Settings saved."` popups). Changing `workspace.mode` from the
     daemon's live startup value shows a calm inline restart callout.
2. **Host-mutating operations (explicit staged preview + Apply/Restore)**:
   - Covers KDE KGlobalAccel foreign clears / Lock Session relocation /
     `kwinrc [Windows]` ElectricBorder writes; GNOME Mutter/Shell GSettings
     conflict clears / `workspaces-only-on-primary`; Windows Mouse Snap
     prevention toggle; macOS SkyLight Desktop-N symbolic hotkey enablement.
   - Opening Settings, changing ordinary settings, or restarting OmniTiler
     NEVER mutates host OS state (`docs/decisions/settings.md#settings-correction-and-proof-owner-boundary`).
   - Every host mutation follows `plan_apply() -> SnapshotToken -> structured
     inline preview -> execute_apply(plan)` with durable preimage persistence
     BEFORE the first host write and stale-snapshot refusal (zero writes on
     drift).
3. **1-click Uninstall Revert (`D8.4`, `restore_all_for_uninstall()`)**:
   - Exposed in `Settings -> System` as **"Restore OS defaults before uninstall"**
     (showing a structured preview of every preimage that will be restored) and
     as the headless `omnitiler restore --all` CLI subcommand.

### 2.2 Per-OS IPC, Persistence & Host Shim Matrix

| Platform | Settings Store & Atomic Write | Live-Apply Wake Path | Control / Health / Pause IPC | Host Mutation & Preimage | Thin Native Host Shim |
| --- | --- | --- | --- | --- | --- |
| **KDE Plasma** | `$XDG_CONFIG_HOME/kwinrc` (`[Script-omnitiler-kwin]` + `[Effect-omnitiler-active-border]`): direct safe-Rust INI reads (parsing decimal `r,g,b[,a]` and `kcfg` `#AARRGGBB` hex defaults), `kwriteconfig6` read-compare-write (`omnitiler-kde` runtime dep; not atomic across concurrent KWin writes, preserves `KConfig` locking, `S2`) | Dual `zbus` no-reply/async D-Bus: `org.kde.KWin /KWin reconfigure` + non-blocking async `org.kde.kwin.Effects /Effects reconfigureEffect("omnitiler-active-border")` (`S2`) | Session D-Bus `com.omnitiler.Planner` (`/com/omnitiler/Planner`, `com.omnitiler.Planner1`) via `zbus` (`DaemonControlClient`, `S1`) | `zbus` `org.kde.KGlobalAccel` (`D6.4`) + shared `ShortcutPreimageLedger` (`GN2`, minimal chord-level stripping, exact preimages for KGlobalAccel & `kwinrc [Windows]` ElectricBorders) | ~80-LOC C++ `KCModule` status/launcher (replaces ~3,500 LOC Qt KCM + ~1,684 LOC exporter [replaced by ~80-LOC offline drift test for `main.xml`/`activeborderconfig.kcfg`] + ~5,952 LOC C++ reconciler); tray `Settings` spawns `omnitiler-settings` directly |
| **GNOME** | GSettings schema `org.gnome.shell.extensions.omnitiler` as single source of truth via `gsettings` CLI (read-compare-write, not atomic) with `--schemadir` resolution (`OMNITILER_GNOME_SCHEMADIR` -> `GetExtensionInfo(uuid).path/schemas` -> `$XDG_DATA_HOME/...` -> `$XDG_DATA_DIRS` -> system default; `GN3`; zero C `libgio` link in `omnitiler-settings`) | GSettings `changed::*` signals received natively by the GNOME extension | Same session D-Bus `com.omnitiler.Planner1` broker (`D5.1`, `DaemonControlClient`, `S1`) via `zbus` | Shared `ShortcutPreimageLedger` (`$XDG_CONFIG_HOME/omnitiler/gnome-shortcut-preimage.json`, `GN2`, distinct from `tiler-broker`'s `$XDG_RUNTIME_DIR` per-window `native_preimage_store.rs`) BEFORE writing Mutter/Shell GSettings; restored on non-lock `extension.disable()` via broker `RestoreShortcutPreimage` RPC (zero foreign GSettings writes in TS) | ~150-LOC GTK4/Adwaita `prefs.js` (daemon status, 3 quick prefs: Gaps/Border/Workspace Mode, and `"Open Full OmniTiler Settings"` button via `Gio.DesktopAppInfo` for clean EGO review); top-bar menu spawns `omnitiler-settings` |
| **Windows** | `%LOCALAPPDATA%\omnitiler\settings.json` unified JSON v2 (atomic `.tmp` + replace, opaque `RevisionToken` backed by `revision`, `save_ordinary` preserves persisted `shortcuts` verbatim, automatic v1 migration, corrupt & valid backup-and-reset writing `current_revision + 1`) | Existing `FindFirstChangeNotificationW` directory watch (`run_loop.rs:768`) + `NotifySettingsChanged` nudge over control pipe (`S1`) | Owner-restricted named pipe `\\.\pipe\omnitiler-control-<sid>` (user-SID DACL, versioned JSON-lines `DaemonControlClient`, `S1`) | `WH_KEYBOARD_LL` is non-destructive (0 registry shortcut writes); session-only `SPI_SETWINARRANGING` preimage coupled in `session-<N>/ledger.json` (restored by `omnitiler restore --all` even when no daemon runs); `HKCU\...\Run` autostart toggle; read-only positive-only Xbox/Game Bar status; Inno `[UninstallRun]` calls `omnitiler stop` + `omnitiler restore --all` | Tray `Settings` / conflict row spawns `omnitiler-settings.exe` (deletes ~12,550 LOC legacy Win32 `settings_ui/`, `ffi/settings_*.rs`, and v1 `settings/`) |
| **macOS** | `~/Library/Application Support/OmniTiler/settings.json` unified JSON v2 (same schema as Windows; auto-migrates legacy `DevSettings` with `.v1.bak` backup, opaque `RevisionToken`, `save_ordinary` preserves persisted `shortcuts` verbatim, valid reset writes `current_revision + 1`) | `NotifySettingsChanged` over control Unix socket wakes daemon immediately (replaces startup-only load, `S1`) | Owner-only (`0600`) Unix socket `~/Library/Caches/com.omnitiler.macos/control.sock` (`LOCAL_PEERCRED` same-UID check, versioned JSON-lines `DaemonControlClient`, `S1`) | `CGEventTap` is non-destructive (0 plist writes); SkyLight Desktop-N SPI backed by `DesktopPreimageFile` v1 (`desktop_shortcuts.rs`, migrating onto shared `ShortcutPreimageLedger` `GN2`); `SMAppService.mainApp` autostart toggle; read-only TCC / Spaces / `mru-spaces` / Stage Manager probes | Menu-bar indicator `Settings...` (`Cmd+,`) spawns `OmniTiler.app/Contents/MacOS/omnitiler-settings` |

#### JSON v2 library scope (Wave 1)

`tiler-settings` is headless. The linked host integrations, daemon wake-up,
legacy v1/`DevSettings` migrations, first-run UI and in-process host changes
remain Wave 2. KDE and GNOME do not adopt JSON v2.

- Settled envelope: top-level integer `version: 2` and monotonic unsigned
  `revision`, plus the [`shortcuts` section](shortcuts-catalog-and-profiles.md#16-serialization-schema-json-v2-gsettings-kconfig).
  `shortcuts` has `profile`, `conflict_mode`, `primary_modifier` and sparse
  `overrides` keyed by action token; an absent action inherits, `[]` disables,
  and a nonempty array supplies ordered canonical chords.
- **Approved (User 2026-12-05):** split a catalog field ID at dots to obtain
  its path below the root, keeping hyphens.
  The resulting sections and leaf keys are:

  | Section/path | Catalog leaf keys (and JSON keys) |
  | --- | --- |
  | `gaps` | `inner`, `outer` |
  | `move` | `same-axis` |
  | `admission` | `born-maximized`, `fixed-size` |
  | `migration` | `refill` |
  | `border` | `enabled`, `width`, `gap`, `radius`, `color`, `use-theme` |
  | `underlay` | `enabled`, `color`, `extension` |
  | `drag-preview` | `enabled`, `color` |
  | `pager.highlight` | `color`, `use-theme` |
  | `workspace` | `default-tiled`, `mode` |
  | `output` | `switch-target`, `fresh-placement`, `focus-follows-cursor`, `cursor-warp` |

  Catalog IDs, types and defaults remain owned by `tiler_core::settings_catalog`.
  Per-app rules, the update-check toggle, and host-only settings are approved
  capabilities, but their JSON v2 paths and encodings are not approved. No
  placeholder sections are persisted. Define them with their first real
  backend consumers; keep OS mutation preimages separate from portable settings.
- Draft saves use a same-directory temporary file and atomic replacement under
  the host's single-writer contract. Missing documents start at revision 0;
  each successful ordinary save increments the persisted revision. Field
  refusals keep valid siblings and use defaults for missing or refused leaves; an
  ordinary save of a repaired draft writes a clean document.
- Live-diff compares effective fields using the catalog's `Timing` and
  reports stored shortcut changes separately. Neither claims that a running
  daemon has adopted the change.
- A corrupt document returns a distinct load error with the path and reason,
  so callers can run with safe defaults. Merely loading does not overwrite
  the file. Explicit reset backs up the corrupt original as
  `settings.json.corrupt.<ts>.bak` before publishing defaults. Unsupported
  versions are not corruption and are not reset.

### 2.3 Control IPC Wire Messages (`DaemonControlClient`, `S1`)

All four platforms implement ONE shared `DaemonControlClient` trait + versioned
control-plane request/reply enum in `crates/tiler-settings/` (mapped to
`com.omnitiler.Planner1` on KDE/GNOME, JSON-lines named pipe on Windows, and
JSON-lines `control.sock` on macOS):

1. **`GetHealthSnapshot() -> DaemonHealthSnapshot`**:
   - Returns daemon running/version, connected compositor/Shell version (for
     GNOME 48+ floor checks), active startup `workspace.mode`, live
     compositor/hook/tap armed state, host-specific health flags (effect ABI,
     `PerOutputVirtualDesktops`, `workspaces-only-on-primary`, Xbox positive-only
     state, macOS TCC/Spaces/`mru-spaces`/Stage Manager/native-Spaces
     availability), and count of active host preimages.
   - If the daemon is unreachable, `omnitiler-settings` still opens cleanly in
     **offline config mode**, displays a clear `"OmniTiler daemon is not
     running"` health item, and allows full editing and saving.
2. **`NotifySettingsChanged { revision: u64 }`**:
   - Tells the daemon to reload settings immediately (used on Windows/macOS;
     KDE uses dual `/KWin reconfigure` + `/Effects reconfigureEffect` and GNOME
     uses GSettings `changed::*`).
3. **`BeginCapturePause { client_pid: u32, lease_id: u64, ttl_ms: u32 } -> CapturePauseAck`**,
   **`RenewCapturePause { lease_id: u64, ttl_ms: u32 }`**, and
   **`EndCapturePause { lease_id: u64 }`** (with typed `RecordedKeyEvent` relay
   stream on Windows/macOS):
   - Fail-open chord-recording pause lease (detailed in Section 3).
4. **`SetLogLevel { level: "info" | "debug" }`** and
   **`GetSanitizedWorldSummary() -> String`**:
   - Live manual `Debug logging` toggle and 1-click Diagnostics export
     ([observability-and-diagnostics.md](observability-and-diagnostics.md)).
5. **`RestoreShortcutPreimage()` (GNOME Linux broker)**:
   - Invoked by `extension.disable()` when `!Main.sessionMode.isLocked` to run
     the shared Rust `ShortcutPreimageLedger` conditional restore with zero
     foreign GSettings writes in GNOME TS (`GN2`).

Single-instance **`FocusExistingSettings { page: Option<SettingsPageId> }`**
lives on `omnitiler-settings`'s own single-instance IPC channel (not the tiling
daemon) so relaunching Settings focuses and routes even when the daemon is
stopped.

### 2.4 Typed Host Injection Interface (`crates/tiler-settings/src/host_backend.rs`)

Platform-specific controls and health checks plug cleanly into the 6 shared
pages without leaking OS types into `tiler-core` or `omnitiler-settings`:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsPageId {
    Tiling,
    Workspaces,
    Appearance,
    Keybindings,
    AppsAndGaming,
    System,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformFieldKind {
    Toggle { value: bool },
    Select { selected: String, options: Vec<(String, String)> },
    ReadOnlyStatus { badge: String, severity: HealthSeverity },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformFieldDescriptor {
    pub id: String,
    pub label: String,
    pub description: String,
    pub kind: PlatformFieldKind,
    /// True if mutating this field alters host OS state (routes through
    /// explicit Apply/Restore preview rather than silent auto-save).
    pub mutates_host_os: bool,
    pub advanced: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformActionDescriptor {
    pub id: String,
    pub label: String,
    pub style: ActionStyle, // Primary | Secondary | Destructive
    pub enabled: bool,
    pub confirmation_preview: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformSettingsSection {
    pub id: String,
    pub page: SettingsPageId,
    pub title: String,
    pub subtitle: Option<String>,
    pub fields: Vec<PlatformFieldDescriptor>,
    pub actions: Vec<PlatformActionDescriptor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HealthSeverity {
    Healthy,
    Advisory,
    ActionRequired,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HealthRemediation {
    None,
    OpenUri { label: String, uri: String },
    OpenSettingsPage { label: String, page: SettingsPageId },
    RunHostAction { label: String, action_id: String, confirm: bool },
    BackupAndResetConfig { label: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthCheckItem {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub severity: HealthSeverity,
    pub mandatory: bool,
    pub remediation: HealthRemediation,
}

pub trait SettingsHostBackend: Send + Sync {
    fn platform_name(&self) -> &'static str;
    fn load_portable(&self) -> Result<LoadedSettings, SettingsLoadError>;
    /// Saves ordinary OmniTiler settings only (separated from staged ShortcutSettings).
    /// `expected` is an opaque `RevisionToken` (numeric revision for JSON v2, hash of
    /// owned `kwinrc` groups for KDE, hash of schema keys for GNOME; `kwriteconfig6`/
    /// `gsettings` writes are read-compare-write, not atomic). On JSON v2 hosts,
    /// `save_ordinary` reads the current persisted `shortcuts` section and preserves it
    /// verbatim so staged UI shortcut edits never leak into `settings.json` (`S1`).
    fn save_ordinary(&self, expected: &RevisionToken, draft: &OrdinarySettingsDraft) -> Result<RevisionToken, SettingsBackendError>;
    /// Backs up the existing config (corrupt OR valid) before resetting to defaults.
    /// On valid JSON v2 files, publishes `current_revision + 1` (never `1`) so stale
    /// tokens from before the reset cannot match (`S1`).
    fn backup_and_reset(&self) -> Result<LoadedSettings, SettingsBackendError>;
    fn platform_sections(&self, page: SettingsPageId) -> Vec<PlatformSettingsSection>;
    /// Non-host-mutating platform field setter only; host-mutating fields use plan/execute below.
    fn set_platform_field(&self, id: &str, value: PlatformFieldValue) -> Result<(), SettingsBackendError>;
    fn plan_platform_field(&self, id: &str, value: PlatformFieldValue) -> Result<PlatformMutationPlan, SettingsBackendError>;
    fn execute_platform_field(&self, plan: &PlatformMutationPlan) -> Result<String, SettingsBackendError>;
    fn run_platform_action(&self, action_id: &str) -> Result<String, SettingsBackendError>;
    fn health_items(&self) -> Vec<HealthCheckItem>;
    fn shortcuts(&self) -> &dyn ShortcutHostBackend;
    fn control(&self) -> &dyn DaemonControlClient;
    fn first_run_completed(&self) -> Result<bool, SettingsBackendError>;
    fn set_first_run_completed(&self, completed: bool) -> Result<(), SettingsBackendError>;
    fn update_check_supported(&self) -> bool; // true on Windows/macOS, false on Linux
    fn update_check_enabled(&self) -> Result<bool, SettingsBackendError>;
    fn set_update_check_enabled(&self, enabled: bool) -> Result<(), SettingsBackendError>;
    fn subscribe_external_changes(&self) -> Option<ExternalChangeWatch>;
}
```

Wave 1 hardens this trait, `DaemonControlClient`, `ShortcutPreimageLedger`, and
its typed descriptors in
[`tiler_settings::host_backend`](../../crates/tiler-settings/src/host_backend.rs)
(`S1`, `GN2`); host backend implementations land in Wave 2 / Wave 3.

Example placements via `platform_sections(page)`:
- `Workspaces`: KDE `PerOutputVirtualDesktops` mismatch callout + `[Open Virtual
  Desktops Settings]`; GNOME `workspaces-only-on-primary` status/toggle.
- `Appearance`: Windows `Show taskbar workspace pager` toggle; macOS
  `Workspace indicator` (`All Spaces` / `Current Space` / `Hidden`) + `Show app
  icons` toggle.
- `Keybindings`: macOS `Primary Modifier` (`Control` / `Command` / `Option`)
  selector; Windows `Override OS` reserved-chords warning banner (`DA.3`).
- `Apps & Gaming`: Windows positive-only Xbox/Game Bar advisory card (when
  positively detected) with `Open Game Bar Settings` / `Open Gaming Settings` /
  `Recheck`.
- `System`: System Health checklist, KDE Edge Snapping Fix/Restore, Windows
  Keyboard Takeover / Mouse Snap / Autostart / `Allow Win+L (experimental)`,
  macOS Desktop 1-9 SkyLight Apply/Restore / macOS 27+ Dock-swipe fallback
  toggle / Launch at Login, Windows/macOS passive daily update toggle (`D7.4`),
  and 1-click **"Restore OS defaults before uninstall"** (`D8.4`).

---

## 3. Key-Chord Recording Pause Handshake & `iced` Physical/Mnemonic Mapping

### 3.1 Fail-Open Capture-Pause Handshake (`CapturePauseLease`)

When the user clicks a chord chip or `[+ Add]` on the Keybindings page,
`omnitiler-settings` must prevent the running tiler (and host shortcut grabs)
from executing the chord being recorded -- while guaranteeing hotkeys can
**never** stay wedged paused if the Settings window loses focus, hangs, or
crashes.

```text
omnitiler-settings                               Daemon / Broker
      |                                                 |
      |-- BeginCapturePause(pid, lease_id, 10_000ms) -->|  Arm host pause/recorder mode
      |<-- CapturePauseAck(mode: Direct | Relayed) -----|  Watch peer disconnect + 10s TTL
      |                                                 |
      |   (User presses chord; renewed at 4s only       |
      |    while recorder open AND window focused)      |
      |                                                 |
      |<-- [Win/macOS] RecordedKeyEvent(raw_key) -------|  (or local iced KeyPressed on Linux)
      |                                                 |
      |-- EndCapturePause(lease_id) ------------------->|  Immediately restore normal hotkeys
```

Five independent fail-open release triggers (zero-wedge guarantee):
1. **Explicit release**: `EndCapturePause` sent immediately on chord capture,
   `Escape`, clicking outside, or page switch.
2. **Window focus loss**: `iced::window::Event::Unfocused` immediately cancels
   recording and sends `EndCapturePause`.
3. **Peer disconnect / process death**:
   - Linux (KDE/GNOME): `omnitiler` broker tracks the caller's unique D-Bus
     name via `NameOwnerChanged`; if `omnitiler-settings` exits or is
     `SIGKILL`ed, the broker releases the pause immediately.
   - Windows: Named pipe EOF (`ERROR_BROKEN_PIPE`) releases Recorder-Capture
     Mode immediately on the owner thread.
   - macOS: Unix socket EOF releases Recorder-Capture Mode immediately on the
     control listener.
4. **Hard 10-second lease TTL**: If `omnitiler-settings` hangs without closing
   its socket/D-Bus connection, the daemon automatically expires the lease
   after 10 s (justified per `docs/principles.md#simplicity`: bounds a hung-UI
   client without keeping any timer running outside active chord capture).
   While actively recording and focused, `omnitiler-settings` sends a lightweight
   keepalive every 4 s; zero timers exist when not recording.
5. **Non-persistent in-memory state**: Leases are never written to disk; a
   daemon restart always begins unpaused.

### 3.2 Per-Host Pause & Capture Mechanics

| Host | Why Simple Passthrough Is Not Enough | Concrete Capture Mechanism During Active Lease |
| --- | --- | --- |
| **KDE Plasma (Wayland)** | KWin/`kglobalacceld` grabs registered `Meta+*` shortcuts before Wayland clients see them. | The **broker** (`omnitiler`) calls `org.kde.KGlobalAccel /kglobalaccel blockGlobalShortcuts(true)` on `BeginCapturePause` and `blockGlobalShortcuts(false)` on release/crash/TTL. Holding the block in the broker (not directly in `omnitiler-settings`) guarantees `kglobalacceld` is unblocked even if `omnitiler-settings` is `SIGKILL`ed. `omnitiler-settings` receives normal `iced::keyboard::Event::KeyPressed` events directly. |
| **GNOME (Wayland)** | Mutter's `Main.wm.addKeybinding` grabs OmniTiler chords before Wayland clients see them; Wayland `zwp_keyboard_shortcuts_inhibit_v1` triggers a jarring GNOME permission modal. | The **broker** emits `CapturePauseChanged(true)` to the GNOME extension, which temporarily calls `Main.wm.removeKeybinding` on OmniTiler's own actions and re-adds them on `CapturePauseChanged(false)`, broker disconnect, `disable()`, or 10 s TTL. Zero permission modals; `omnitiler-settings` receives `iced` `KeyPressed` directly. Stock Mutter grabs that remain enabled (e.g. `Super+Arrows`, `Super+1..9`) cannot reach `iced`, so inline `[Manual entry]` is surfaced alongside `[Record]` (`S4`). |
| **Windows (`WH_KEYBOARD_LL`)** | Passing `Win+E` or `Win+Left` through to Windows Shell would open File Explorer or Snap the Settings window instead of recording the chord. | While the lease is active **and** `GetForegroundWindow()` belongs to `client_pid` (`omnitiler-settings.exe`), `WH_KEYBOARD_LL` runs in **Recorder-Capture Mode**: consumes any non-OS-locked chord (suppressing Explorer/Snap/Start menu via `vkE8`, never touching unshifted `Win+L` or `Ctrl+Alt+Del`) and streams one typed `RecordedKeyEvent { scan_code, vk_code, modifiers }` over the control pipe, translated via the foreground thread's active HKL (`MapVirtualKeyExW`/`ToUnicodeEx`) off-hook (`S4`). |
| **macOS (`CGEventTap`)** | Passing `Ctrl+Left` / `Ctrl+1..9` through triggers Mission Control / Space switch instead of recording the chord. | While the lease is active **and** `frontmost_pid == client_pid`, `CGEventTap` runs in **Recorder-Capture Mode**: consumes non-system-abort modifier+key chords (never blocking `Escape` or `Cmd+Q`) and streams `RecordedKeyEvent { cg_keycode, flags, base_char }` over `control.sock` using the `TIS`/`UCKeyTranslate` table refreshed on `kTISNotifySelectedKeyboardInputSourceChanged` (`S4`). |

**Universal Offline / OS-Grabbed Fallback**: When the daemon is stopped, or when
a user wants to bind a chord held by the OS shell itself (e.g., GNOME Shell
`Super+Arrows` / `Super+A` or Windows `Win+L` when opt-in is enabled), the
inline expandable recorder row includes a compact `[Manual entry]` toggle
(`[Primary] [Ctrl] [Alt] [Shift]` modifier chips + searchable `KeyCode` picker,
`S4`). Users are never blocked from entering any valid chord.

### 3.3 Exact `iced::keyboard::Event::KeyPressed` -> `tiler-core::shortcuts` Mapping

`iced 0.14` delivers `keyboard::Event::KeyPressed { key, modified_key,
physical_key, location, modifiers, text, repeat }`. While recording is active,
IME is explicitly disabled (`set_ime_allowed(false)`, `S4`) so dead keys and
CJK/European preedit buffers do not swallow chord presses. The recorder ignores
`repeat == true` and bare modifier presses (`Shift`, `Control`, `Alt`, `Super`),
cancels on bare `Key::Named(Named::Escape)`, and maps into
`tiler_core::shortcuts::{ModifierMask, KeyCode}` following Deep-Dive A's
Positional vs Mnemonic split (`shortcuts-catalog-and-profiles.md` Section 3.1):

1. **Modifiers -> `LogicalModifier` (`ModifierMask`)**:
   - Extract physical `(modifiers.logo(), modifiers.control(), modifiers.alt(),
     modifiers.shift())` into `PhysicalModifiers`.
   - Convert uniquely via `active_primary_role.unresolve(physical)` (bijective
     permutation from `shortcuts-catalog-and-profiles.md` Section 1.3; e.g., on
     macOS `Primary = Control`, physical `Ctrl+Cmd` unresolves cleanly to
     `Primary+Ctrl`, never `Ctrl+Ctrl`).
2. **Positional keys first (`physical_key: key::Physical::Code(code)`)**:
   - `Code::Digit1..Digit9`, `Code::Digit0` -> `KeyCode::Digit1..Digit9`,
     `KeyCode::Digit0`.
   - Crucially, this reads `physical_key` **before** inspecting `key` or
     `modified_key`! On US QWERTY `Shift+1` (`!`), German QWERTZ `Shift+6`
     (`&`), and French AZERTY unshifted `&` / shifted `1`, `physical_key` is
     always `Code::Digit1..Digit0`, guaranteeing zero hardcoded US shifted
     symbols (`!@#$%^&*()`) and zero AZERTY/QWERTZ collisions.
   - `Code::ArrowLeft/Down/Up/Right`, `Code::Home/End/PageUp/PageDown`,
     `Code::Tab`, `Code::Enter`, `Code::Space`, `Code::Escape`,
     `Code::Backspace`, `Code::Delete`, `Code::Insert`, `Code::F1..F24` ->
     matching positional `KeyCode`. (Numpad digits `Code::Numpad0..9` are
     distinct from top-row `Digit0..9` and rejected with a clear hint until
     numpad keys are added to `KeyCode`.)
3. **Mnemonic letters (`key: keyboard::Key::Character(s)`)**:
   - Inspect **unmodified** logical `key` (not `modified_key`, so `Shift+H`
     still yields `"h"`/`"H"`, and `AltGr` dead-key compositions do not corrupt
     the base letter).
   - If `s` is a single ASCII Latin letter `'a'..='z'` / `'A'..='Z'`, map to
     `KeyCode::KeyA..KeyZ`.
   - Non-Latin layout fallback: if `key` is a non-ASCII letter (e.g., Cyrillic
     or Greek), fall back to `physical_key` `Code::KeyA..KeyZ` so bindings stay
     recordable and consistent with Windows/macOS non-Latin behavior.
4. **Base punctuation (`key: keyboard::Key::Character(s)` with `physical_key` fallback, `S4`)**:
   - Match unmodified base punctuation (`-`, `=`, `[`, `]`, `;`, `'`, `` ` ``,
     `\`, `,`, `.`, `/`) to `KeyCode::Minus..Slash`, falling back to
     `physical_key` `Code::Minus..Slash` when a non-US layout requires `Shift`
     or `AltGr` to produce those punctuation characters (e.g., QWERTZ/AZERTY).
5. **Immediate validation & inline duplicate check**:
   - Enforce `Chord` invariant: at least one non-Shift modifier (`primary || ctrl
     || alt`) for non-function keys; otherwise show inline helper
     `"Add a modifier key (e.g., Super, Ctrl, or Alt) to avoid blocking normal typing."`
   - Run `tiler_core::shortcuts::detect_duplicates` immediately: if the chord
     belongs to another action, expand an inline row banner (`S4`, no floating
     popover clipping inside scrollables):
     `"<Chord> is already used by '<Other Action>'. [Swap] [Cancel]"`.

### 3.4 Windows `DA.3` Warning Placement (`Override OS` & OS-Locked Rows)

Per approved decision `DA.3`:
1. **Keybindings header warning banner (Windows only, shown when `ConflictMode::OverrideOs` is selected)**:
   - Compact amber inline notice directly beneath the `Profile | Conflicts (Override OS / Keep OS)` control bar:
     - `"Windows reserves certain system shortcuts (such as Win+L to lock the screen, and Xbox Game Bar when enabled) that cannot be reliably overridden. Use Keep OS to avoid Windows conflicts automatically."`
2. **Inline OS-locked row indicators (Windows)**:
   - Any action carrying an OS-locked chord (`FocusRight` when `Win+L` is
     present, or any user rebind targeting unshifted `Win+L`) displays a muted
     lock badge `[OS-locked: Win+L]` on the chip.
   - Clicking the chip opens the inline conflict drawer explaining:
     - `"Windows reserves Win+L for Lock Screen and blocks third-party interception by default. Use Win+Right, rebind this action, or enable experimental Win+L override in System -> Advanced."`
   - Positive-only Xbox Game Bar rows (`Win+G`, `Win+F11` when Game Bar is
     positively detected) show an amber `[! Xbox Game Bar]` chip badge with
     `[Use Win+Ctrl+G]`, `[Rebind]`, and `[Open Game Bar Settings]` -- keeping
     the positive-only rule from `docs/decisions/reference-and-shortcuts.md:47`.

---

## 4. System Theme, Light/Dark, Accent & Accessibility

### 4.1 Safe-Rust System Theme & Accent Matching

- **Detection & live updates**: Use `iced`'s built-in `linux-theme-detection`
  on Linux (avoiding a duplicate portal listener) and `mundy` (`Apache-2.0`,
  100% safe Rust) only on Windows/macOS in `crates/tiler-settings-ui/src/theme.rs`
  for **color scheme** (`Light` / `Dark`) and **system accent color** (`S4`):
  - **KDE Plasma 6.6+ & GNOME 48+**: XDG Desktop Portal
    (`org.freedesktop.portal.Settings`, namespace `org.freedesktop.appearance`,
    keys `color-scheme` and `accent-color`) over session D-Bus -- works
    identically on both KDE and GNOME with zero GTK/Qt toolkit dependencies.
  - **Windows 11**: WinRT `UISettings` (`GetColorValue(UIColorType::Accent)` and
    foreground/background polarity) + live `ColorValuesChanged` events.
  - **macOS 15+**: `NSAppearance` effective dark/light check +
    `NSColor.controlAccentColor` + `AppleInterfaceThemeChangedNotification`.
  - **Fallback**: When accent color is unavailable or unreadable, fall back to
    OmniTiler's canonical accent `#2a82da` (`tiler-core::settings_catalog`
    `border.color` default) and `iced`'s detected light/dark scheme.
- **Palette construction**:
  - Build one `iced::Theme::custom("OmniTiler", palette)` with clean,
    high-contrast neutral surfaces (matching COSMIC Settings' calm card
    hierarchy) tinted only on interactive primary controls, active sidebar pill,
    focus rings, and toggle tracks by the system accent color.
  - Enforce WCAG AA contrast (`>= 4.5:1` body text, `>= 3:1` UI borders and
    focus rings) by computing relative luminance of the system accent color and
    selecting white or dark text on primary buttons automatically (critical when
    a user chooses a bright yellow/cyan OS accent).

### 4.2 Keyboard Navigation, HiDPI & Accessibility

- **Full keyboard traversal**:
  - `Tab` / `Shift+Tab` traverses sidebar items, page controls, chord chips, and
    action buttons via `iced::widget::operation::focus_next` / `focus_previous`
    (disabled only while the chord recorder is actively capturing a chord so
    `Primary+Tab` / `Primary+Ctrl+Tab` can be bound!).
  - Every focusable widget renders a clear 2 px accent focus ring when keyboard-focused.
  - Built-in window shortcuts: `Ctrl+F` (`Cmd+F` on macOS) focuses Keybindings
    search; `Escape` cancels recording or collapses open inline drawers;
    `ArrowUp`/`ArrowDown` moves sidebar selection when the nav rail has focus.
- **HiDPI & fractional scaling**:
  - `winit` handles `WM_DPICHANGED` (Windows mixed-DPI monitor drags),
    `wp_fractional_scale_v1` (KDE/GNOME Wayland), and Retina `backingScaleFactor`
    (macOS) natively.
  - Window enforces minimum logical size `780 x 560` (default `920 x 660`) with
    responsive flex layout and scrollable content panes -- eliminating both
    Windows' proportional distortion bug and KDE's clipped unscrollable KCM.
- **Screen-reader / AccessKit posture**:
  - `iced 0.14` upstream AccessKit support is still maturing; every control uses
    explicit plain-English text labels (never icon-only unlabeled buttons),
    semantic grouping, and keyboard operation, and we track upstream `iced`
    AccessKit stabilization as a drop-in enhancement without blocking `v0.1.0`.

---

## 5. First-Run Onboarding & System Health Checklist

### 5.1 Non-Annoying Auto-Surface Policy

OmniTiler never forces a multi-step wizard or nagging startup modal. Instead,
**System Health** is a permanent, scannable checklist card at the top of
`Settings -> System`, plus a compact one-time First-Run card:

- **Auto-open conditions** (strictly bounded):
  1. **First run** (no `first_run_completed` marker in user settings): opens
     `omnitiler-settings` once to a single compact card combining:
     - Keymap profile picker (`COSMIC` default / `Hyprland` / `Sway`),
     - Conflict mode (`Override OS` / `Keep OS`, with `DA.3` Windows note), and
     - Mandatory host prerequisites (only those not yet green).
     Clicking `[Start Tiling]` or closing saves the choice, writes
     `first_run_completed = true`, and never auto-opens again.
  2. **Mandatory prerequisite broken** (e.g., macOS TCC Accessibility revoked,
     corrupt `settings.json`, or daemon unreachable when user clicks a tray
     warning badge): tray/menu-bar shows a distinct warning badge; opening
     Settings lands directly on `System` with the failing check pinned at top.
- **Healthy state**: Once all mandatory checks are green and `first_run_completed`
  is set, `omnitiler-settings` **never** opens automatically on login or start.

### 5.2 Complete 4-OS System Health Matrix

| Platform | Check Item | Tier | Detection Source | Plain-English Message & Inline Remediation |
| --- | --- | --- | --- | --- |
| **KDE Plasma** | Broker daemon connected | Mandatory | D-Bus `com.omnitiler.Planner` ping | `"OmniTiler background service is not running."` + `[Start Service]` / CLI hint |
| **KDE Plasma** | KWin script enabled | Mandatory | `kwinrc [Plugins] omnitiler-kwinEnabled` + live broker session | `"OmniTiler KWin script is disabled."` + `[Enable Script]` / `[Open KWin Scripts]` |
| **KDE Plasma** | Native border effect & ABI | Advisory | Live broker effect status (`D7.3`) | `"Active border effect is not loaded (tiling still works)."` or `"Border effect needs an update for this KWin version (tiling unaffected)."` |
| **KDE Plasma** | KWin screen-edge snapping | Advisory | `kwinrc [Windows]` `ElectricBorderTiling/Maximize`, `ElectricBorders` | Plain-English toggles with `[Fix]` / `[Restore KDE Default]` (never raw config keys as primary labels) |
| **KDE Plasma** | Per-display virtual desktops | Advisory | `kwinrc` `PerOutputVirtualDesktops` vs `workspace.mode` & KWin 6.6 floor | `"KDE per-display virtual desktops are off."` + `[Open Virtual Desktops Settings]` (`kcmshell6 kcm_kwin_virtualdesktops`) |
| **KDE Plasma** | Plasma shortcut conflicts & XKB layout | Advisory | `ShortcutHostBackend::probe_conflicts` + `org.kde.keyboard` layout compare | `"N shortcuts conflict with KDE defaults."` + `[Review in Keybindings]`; hint if keyboard layout changed since last Apply |
| **GNOME** | Broker daemon connected | Mandatory | D-Bus `com.omnitiler.Planner` ping | `"OmniTiler background service is not running."` + `[Start Service]` |
| **GNOME** | GNOME Shell extension enabled | Mandatory | `gsettings get org.gnome.shell enabled-extensions` + live broker session | `"OmniTiler GNOME extension is disabled."` + `[Open Extensions]` |
| **GNOME** | Wayland & GNOME 48+ floor | Mandatory | `XDG_SESSION_TYPE` + Shell version from broker | `"OmniTiler requires GNOME Shell 48 or newer on Wayland."` |
| **GNOME** | Multi-monitor workspaces | Advisory | `gsettings get org.gnome.mutter workspaces-only-on-primary` (`D5.2`) | Explains primary-only vs all-displays behavior with reversible toggle |
| **GNOME** | Mutter/Shell shortcut conflicts | Advisory | `ShortcutHostBackend::probe_conflicts` | `"N shortcuts conflict with GNOME defaults."` + `[Review in Keybindings]` |
| **Windows** | Tiling daemon & keyboard hook | Mandatory | Control pipe `GetHealthSnapshot` | `"OmniTiler is not running"` / `"Keyboard hook paused"` + status detail |
| **Windows** | Settings file integrity | Mandatory | JSON v2 parser on `%LOCALAPPDATA%\omnitiler\settings.json` | If corrupt: banner `"Your settings file could not be read (<reason>). Running with safe defaults."` + `[Backup & Reset File]` + `[Open Config Folder]` |
| **Windows** | Start automatically on sign-in | Advisory | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` | Simple toggle (default per installer choice) |
| **Windows** | Prevent Windows Snap drag conflicts | Advisory | Session-only `SPI_SETWINARRANGING` state | Toggle with `"Applies while OmniTiler is running; restored automatically on stop."` |
| **Windows** | Xbox / Game Bar conflicts | Advisory (positive-only) | Exact Appx `Registered` + `GamingHomeApp` `Enabled` check | Shown **only** on positive detection: plain-English `Win+G`/`Win+F11` note + `[Open Game Bar Settings]` + `[Open Gaming Settings]` + `[Recheck]` (zero registry writes) |
| **Windows** | OS-reserved chords (`DA.3`) & Updates (`D7.4`) | Advisory | `ConflictMode` + passive daily GitHub Releases check | Clear `Override OS` / `Win+L` note; opt-out `"Check for updates daily"` toggle + quiet version badge |
| **macOS** | Accessibility permission (TCC) | Mandatory | `AXIsProcessTrusted()` readback from daemon/app | `"Accessibility permission is required to tile windows and capture shortcuts."` + `[Open Privacy & Security]` (`x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility`) |
| **macOS** | Native Spaces capability | Mandatory | Daemon startup/runtime capability probe (`docs/decisions/macos.md:135`) | If unavailable: `"Native workspaces unavailable on this macOS"` (matches menu-bar indicator; fail-open per-action refusal) |
| **macOS** | Settings file integrity | Mandatory | JSON v2 parser on `~/Library/Application Support/OmniTiler/settings.json` | Same corrupt-file `[Backup & Reset File]` + `[Open Config Folder]` recovery banner as Windows |
| **macOS** | Displays have separate Spaces | Advisory (multi-display) | Read-only `com.apple.spaces` `spans-displays` (`false` = separate Spaces on) | `"Enable 'Displays have separate Spaces' in Desktop & Dock for independent monitor workspaces."` + `[Open Desktop & Dock Settings]` (never mutates plist) |
| **macOS** | Automatic Space rearrangement | Advisory | Read-only `com.apple.dock` `mru-spaces` (`docs/decisions/macos.md:135`) | `"Turn off 'Automatically rearrange Spaces based on most recent use' so workspace numbers stay stable."` + `[Open Desktop & Dock Settings]` (never mutates plist) |
| **macOS** | Stage Manager active | Advisory | Read-only `com.apple.WindowManager` `GloballyEnabled` (`docs/decisions/macos.md:135`) | `"Stage Manager is enabled and conflicts with tiled layouts."` + `[Open Desktop & Dock Settings]` (never mutates plist) |
| **macOS** | Primary Modifier & Desktop 1-9 hotkeys | Advisory | `PrimaryModifierRole` + SkyLight SPI readback (`desktop_shortcuts.rs`) | Quick selector (`Control` / `Command` / `Option`); `[Enable Desktop 1-9 Hotkeys]` / `[Restore macOS Defaults]` with preimage preview |
| **macOS** | Launch at Login & Updates (`D7.4`) | Advisory | `SMAppService.mainApp` status + passive daily GitHub Releases check | `"Launch at Login"` toggle + opt-out `"Check for updates daily"` toggle |

All 4 platforms also expose **`Reset All Settings to Defaults`** (backs up
current config before resetting) and **`Restore OS defaults before uninstall`**
(`D8.4`, invoking `ShortcutHostBackend::restore_all_for_uninstall()` plus host
edge/Snap preimage restore with a confirmation preview) at the bottom of
`Settings -> System`.

---

## 6. Approved Decisions (`2026-12-02`)

1. **`DB.1` -- `deny.toml` Permissive License Additions (Approved Option A)**:
   - Pre-approve strictly permissive transitive SPDX IDs (`Zlib`, `BSL-1.0`,
     `CC0-1.0`) if required by `cargo deny --locked` for `iced 0.14`, keeping
     `MPL-2.0` and all copyleft (`GPL`/`LGPL`) denied unless explicitly
     reviewed.
2. **`DB.2` -- Single-Instance Settings Window & Deep-Link Page Routing (Approved Option A)**:
   - Single-instance `omnitiler-settings` per user session with `--page <page>`
     focus and deep-link handoff over `omnitiler-settings`'s own local
     single-instance IPC channel (independent of the tiling daemon so
     relaunching Settings focuses even when the daemon is stopped).
3. **`DB.3` -- First-Run Auto-Open Policy (Approved Option A)**:
   - One-time auto-open First-Run card on fresh install (absent
     `first_run_completed`), plus auto-surface only when a mandatory host
     prerequisite later breaks; never auto-open again once completed and
     healthy.

### 2026-12-07 Architecture Amendments (`GN2`, `GN3`, `S1`-`S4`)

- **`S1`**: Unified `DaemonControlClient` + versioned control-plane enum across
  Linux D-Bus, Windows named pipe, and macOS `control.sock`; `SettingsHostBackend`
  hardened with opaque `RevisionToken`, separated staged `ShortcutSettings`
  (`save_ordinary` preserves persisted `shortcuts` verbatim in `settings.json`),
  `plan_platform_field`/`execute_platform_field`, valid-config backup-and-reset
  writing `current_revision + 1`, `first_run_completed`, `update_check`, and
  external-change watch seam.
- **`S2`**: KDE backend reads `kwinrc` directly in safe Rust (parsing decimal
  `r,g,b[,a]` and `kcfg` `#AARRGGBB` hex defaults), writes
  `[Script-omnitiler-kwin]` and `[Effect-omnitiler-active-border]` via
  `kwriteconfig6` (read-compare-write; KConfig tools required by `omnitiler-kde`),
  triggers both `/KWin reconfigure` and non-blocking async
  `/Effects reconfigureEffect("omnitiler-active-border")`, and replaces
  `tiler-kde-settings-exporter` with a lightweight offline drift test in
  `crates/tiler-settings/`.
- **`S3`**: Platform-neutral per-app rules (`AppRule { key: AppId | Class |
  Executable, action: Exclude | Float }`) in `tiler-core` keeping
  `WindowFact.app_id` strictly native (preserving `world-contract.md` and `W4`)
  with typed field matching so Windows `executable` rules never shadow behind
  always-present Win32 `class` names, tracking `float_origin`, live-converging
  on next report, retiring macOS `excluded_bundles`, and adding a normative row
  to `docs/spec/functional-spec.md`.
- **`S4`**: Canonical crate path `crates/tiler-settings-ui/`, 6-page
  `settings_catalog.rs`, RGBA/hex/swatches + inline expandable rows, single
  theme listener (Linux `iced` built-in, Windows/macOS `mundy`), Day-1
  `iced 0.14` manifest feature + `cargo deny` gate, and
  IME/punctuation/HKL/TIS/GNOME manual-entry recording fixes.
- **`GN2`/`GN3`**: Shared Rust `ShortcutPreimageLedger` (minimal chord-level
  stripping, broker `RestoreShortcutPreimage` RPC on GNOME non-lock `disable()`,
  zero foreign GSettings writes in GNOME TS) and GSettings single source of
  truth on GNOME with `--schemadir` resolution (`GetExtensionInfo` +
  `$XDG_DATA_DIRS`).
