# OmniTiler

Faithful, jank-free auto-tiling for users of COSMIC, Hyprland, and Sway on
KDE Plasma, GNOME, Windows, and macOS - built around one platform-independent,
safe-Rust core.

## Overview

OmniTiler provides automatic tiling, active window and group highlights,
keybindings with Tier-1 tiling WM profiles (`COSMIC`, `Hyprland`, `Sway`),
workspace pagers, and multi-output workspaces across desktop environments that
do not ship an auto-tiler by default.

Architecture pillars ([VISION.md](VISION.md), [docs/principles.md](docs/principles.md)):

- **One Core**: `tiler-core` (`#![forbid(unsafe_code)]`) owns screens,
  workspaces, layout trees, focus, cursor policy, and presentation descriptors.
  Platform adapters stay thin: observe host facts, apply only the latest
  desired world state, and render what core describes.
- **Rust First**: safe Rust across core, protocol, Linux D-Bus broker,
  Settings UI, and native adapters; other languages are restricted to thin host
  shims (KWin script/effect, GNOME Shell extension).
- **Gaming & Fullscreen Safety**: state-based protection (never "is this a
  game"), zero unasked interference or overlays over fullscreen windows, strict
  anti-cheat mechanism limits, and measured near-zero runtime overhead.
- **Reliability**: fail open so the desktop stays usable, and recover
  automatically across sleep/wake, display hotplug, scaling changes, and
  compositor restarts.

## Platform Status (Pre-0.1)

OmniTiler is in active pre-0.1 development targeting a unified 4-platform
`v0.1.0` release. All adapters share the normative
[v4 world contract](docs/porting/world-contract.md); physical acceptance,
unified Settings, and release packaging are tracked in
[docs/backlog.md](docs/backlog.md).

| Platform | Minimum Target | Current Status | Notes |
| --- | --- | --- | --- |
| **KDE Plasma** | KWin 6.6+ (Wayland; per-output workspaces 6.7+) | In progress (v4 offline + scoped fixture legs) | [KDE port notes](docs/porting/kde-port-notes.md), [KDE decisions](docs/decisions/kde.md) |
| **GNOME** | GNOME Shell 48+ (Wayland) | Planned for 0.1 (Wave 3) | [GNOME decisions](docs/decisions/gnome.md) |
| **Windows** | Windows 11 x64 | In progress (v4 adapter landed; jank/packaging open) | [Windows port notes](docs/porting/windows-port-notes.md), [Windows decisions](docs/decisions/windows.md) |
| **macOS** | macOS 15+ (Apple Silicon `arm64`, SIP on) | In progress (v4 adapter landed; Native Spaces + UI open) | [macOS port notes](docs/porting/macos-port-notes.md), [macOS decisions](docs/decisions/macos.md) |

## Quick Development & Testing

OmniTiler uses `just` (>= 1.56) as the cross-platform development entry point.
Linux dependencies are managed by `devenv.nix` (devenv + Nix); Windows and
macOS CLI/Rust toolchains are declared in `mise.toml`.

- Foreground dev session on any supported host:
  ```sh
  just dev          # start foreground dev session (Ctrl-C tears down cleanly)
  just dev verbose  # bounded operational diagnostics
  just dev trace    # trace-level request/reply and timing logs
  ```
- Offline workspace checks:
  ```sh
  cargo test --workspace
  cargo clippy --workspace --all-targets -- -D warnings
  ```
- Environment setup and dev workflows:
  - [Development loop](docs/dev-loop.md) (`just dev`, KDE/Windows/macOS workflows, KDE scenario runner)
  - [Installation & packaging](docs/installation.md) (Nix flake, Linux OBS/AUR/EGO, Windows Inno/`winget`, macOS DMG/Cask)
  - [Windows dev environment](docs/windows-dev-environment.md)
  - [macOS dev environment](docs/macos-dev-environment.md)
- Live-testing protocols (read before running any live session tests):
  - [Live KWin/Plasma testing](docs/live-kwin-testing.md)
  - [Live Windows testing](docs/live-windows-testing.md)
  - [Live macOS testing](docs/live-macos-testing.md)
  - [Live GNOME testing](docs/live-gnome-testing.md)
  - [Live fixture reference](crates/tiler-live-fixture/README.md)

## Documentation Map

- [VISION.md](VISION.md) - project purpose, first-class requirements, and architectural pillars.
- [docs/principles.md](docs/principles.md) - durable trade-off rules and project record model.
- [docs/README.md](docs/README.md) - full documentation index.
- [docs/decisions.md](docs/decisions.md) - current product, architecture, and platform decisions (`docs/decisions/`).
- [docs/backlog.md](docs/backlog.md) - 5-wave roadmap to `v0.1.0`, post-0.1 deferrals, and active risks.
- [docs/spec/functional-spec.md](docs/spec/functional-spec.md) - cross-platform behavioral specification and [reference outcomes](docs/spec/reference-outcomes.md).
- [docs/porting/world-contract.md](docs/porting/world-contract.md) - normative v4 core/platform contract.

## Licensing

Default license is **MIT** (copyright Michael Alexander; see [LICENSE](LICENSE)
and [LICENSES/MIT.txt](LICENSES/MIT.txt)). All Rust crates, the KWin script
bundle, Settings UI, GNOME extension, scripts, and packaging recipes are MIT.

**Exception**: `kwin/native-effect/activewindowborder.cpp` and
`kwin/native-effect/activewindowborder.h` include KWin headers and are licensed
under **GPL-2.0-or-later** ([LICENSES/GPL-2.0-or-later.txt](LICENSES/GPL-2.0-or-later.txt)),
as are the native-effect plugin metadata and combined optional effect binary.
The KWin-free logic/test sources in `kwin/native-effect/` remain MIT.
