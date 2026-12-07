# Development, identity and licensing

### Development entry point
- Decision: `just dev [verbose|trace]` is foreground full-solution dogfooding entry: tiling, hooks, effects/overlays and tray, streamed terminal logs and verified Ctrl+C teardown. Root justfile conditionally imports OS recipes, requires just >=1.56. Linux case-insensitive colon-separated `XDG_CURRENT_DESKTOP`: KDE `dev-kde`, GNOME explicit unsupported stub, other desktops fail clearly. Windows normal `tile --user-start` via Explorer broker/readiness/provenance; trace adds tracing, verbose retains default logging; args pass through. Former Windows non-tiling 10-minute loop is lifecycle-smoke. Unsupported platforms fail explicitly.
- Why: not recorded.
- Assumes / revisit if: Windows `just dev` accepted 2026-10-14 including tray Stop and whole-desktop use; further issues are new backlog items. The macOS preview entry is active below; v4 native acceptance and other effects remain pending.
- Status: active, 2026-10-13
- Evidence: [dev entry implementation](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/dev-entry-point.md).

<a id="tentative-macos-development-preview"></a>
### macOS development preview
- Decision: `just dev [verbose|trace]` builds signed dev bundle and launches via LaunchServices, streams foreground logs with paths at start/end; bare dev runs on ordinary apps on each display's current user Space. Ctrl+C or `just dev-stop` requests bounded teardown through exact-run control dir; clean owner result, not process exit/stderr silence, proves stop. Scoped finite runs remain; other effects are later work.
- Why: retain a usable signed development route with observable readiness and bounded exact-run stop.
- Assumes / revisit if: v4 native rebuild, teardown, permission survival across rebuild, GUI-session recovery and readiness acceptance remain pending, as do visual and fixture Space/fullscreen/input acceptance. Clean teardown never authorizes native-Space cleanup: only core `exist:false` does (M6). Legacy helper exceptions retire only after fixture-harness replacement proof, not merely fixture tiling success.
- Status: active, confirmed 2026-11-10
- Evidence: User 2026-11-10; source-read pre-port review: `just/macos.just:81-104` (signed build/launch and stop), `crates/tiler-macos/src/input_session_physical.rs:65` (foreground logs), `crates/tiler-macos/src/dev_selection.rs:11-20` (current user Space/scoping); [preview guide](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/macos-dogfood-preview.md), [review limits](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-phase3-macos-port.md#pre-port-review-outcomes-2026-11-10).

### macOS live fixture harness cost
- Decision: At review, limit each new macOS live test arm to about 250 non-test lines. An arm only composes the shared safety and recovery primitives (`live_leg`, `owned_recovery`, `fixture_owned_space`); do not copy their helpers into arms. Keep zero fault-injection hooks in the product runtime. Retire one-shot probes in the promotion commit or its immediate follow-up. Default to a copy-pasteable user-run check if physical input, visual inspection, or more controller code than the bound is needed. Leave the existing guarded two-launch fixture controller frozen.
- Why: Prefer narrowly scoped evidence over expanding controller infrastructure.
- Assumes / revisit if: The frozen controller and its evidence remain available; the freeze is not a claim of broader native acceptance.
- The detached fullscreen regression uses one arm, [`detached-fullscreen`](../live-macos-testing.md#detached-fullscreen-regression), for both display roles. Each role proves exact restoration before proceeding; trailing Desktop reuse is exercised once per output.
- Harness extraction (User 2026-12-02, D3.4; seams ratified User 2026-12-07, H1): move the 49 fixture/probe/live-leg harness modules (~52,305 LOC) out of production `crates/tiler-macos/src/` into a dedicated workspace harness crate (`crates/tiler-macos-harness/` with `[package.metadata.omnitiler] role = "fixture"` and its own CLI binary, removing `tiler-macos-probe-target` from `tiler-macos` and `OmniTiler.app`), splitting shared production types (`mc_types.rs`, keeping `ownership.rs` and production swipe post in `tiler-macos`) first, and delete obsolete one-off diagnostic probes with no live trigger.
- Status: active, 2026-11-27; clarified 2026-11-30; harness extraction approved 2026-12-02 (D3.4), seams refined 2026-12-07 (H1).
- Evidence: User 2026-11-27 and 2026-11-30; [guarded controller and its results](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/macos-guarded-two-launch-fixture.md#outcome).

### macOS fixture receipt archival
- Decision: A retained receipt may be archived only when its cause has been diagnosed, the mechanism that caused it has been removed, or an open backlog item records the failure and still needs its evidence. The archive or recovery note must state which condition applies. Follow the [evidence preservation and move order](../live-macos-testing.md#fixture-first-live-tests). Delete an archived receipt once its findings are recorded in a change record or the backlog and no open item still needs its raw evidence.
- Status: active, User 2026-11-30; amended 2026-12-01.
- Evidence: User 2026-11-30 and User 2026-12-01.

### Project name
- Decision: project is OmniTiler for KDE, GNOME, Windows and macOS. Display/upper CamelCase `OmniTiler`; lower CamelCase `omniTiler`; lowercase IDs/packages/binaries/files/snake identifiers/KWin and KPackage IDs/systemd/Nix/shortcut prefixes `omnitiler`; env/macros `OMNITILER_`; reverse DNS `com.omnitiler.*`, object paths `/com/omnitiler/...`. Preserve functional suffixes; internal generic crate names unchanged; no host-format exceptions. GitHub repo `beefsack/OmniTiler`; Linux 4-package names `omnitiler`, `omnitiler-kde`, `omnitiler-kde-native-effect`, `omnitiler-gnome` (superseding pre-split `omnitiler-native-effect`). `omnitiler.com` belongs to project and backs reverse DNS, future homepage not live; package homepage remains GitHub. Pre-release rename has no migrations/shims; old installed state ceases use.
- Cross-OS shipping binaries, CLI contract & single-source versioning (User 2026-12-07, P1, P3):
  - Every platform ships `omnitiler` (`omnitiler.exe` on Windows, `OmniTiler.app/Contents/MacOS/omnitiler` on macOS, `/usr/bin/omnitiler` on Linux) + colocated `omnitiler-settings`; disable `autobins` / move probe binaries to harness crates so zero test/spike binaries ship in product crates.
  - Uniform CLI: `--help` / `--version` (accepting `--flag val` and `--flag=val`), `omnitiler restore --all` (and bare `restore`), `omnitiler diagnostics [--out <path>] [--redact-apps] [--no-journal]` across all 3 OSes; `omnitiler stop` on Windows/macOS; Linux-only `planner-service`, `tray` (KDE-only), `enable`/`disable` (auto-detecting KDE vs GNOME). Bare launch (no args) starts the single-instance production daemon on Windows and macOS, and prints concise usage/status on Linux.
  - Versioning & RC tags (P3): root `Cargo.toml` owns `[workspace.package] version` (`flake.nix` reads from it; `packaging/bump-version.sh` updates all versioned files across all 4 OSes). `release.yml` and `build-source-archive.sh` accept `-rcN` prerelease tags for GitHub Prereleases (unblocking signed/notarized `v0.1.0-rc1 -> v0.1.0-rc2` macOS TCC and Windows Inno upgrade tests) while strictly gating public package-manager publishing (OBS stable, AUR, EGO, `winget`, Homebrew Cask) to final `vX.Y.Z` tags.
- Why: reflect supported platforms, ensure uniform user/installer CLI behavior, and prevent release-day version drift.
- Assumes / revisit if: domain homepage not yet live.
- Status: active, 2026-10-11; cross-OS binaries, CLI, Linux 4-package names, and versioning/RC rules amended User 2026-12-07 (P1, P2, P3).
- Evidence: [repository naming and registered-domain record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/repository-record-hygiene.md).

### Debian package contact
- Decision (User 2026-12-03): use `232322+beefsack@users.noreply.github.com` in Debian maintainer and changelog fields, including generated entries. The [repository](https://github.com/beefsack/OmniTiler) is the project contact.
- Why: identify the public repository owner without publishing a personal mailbox.

### Licensing
- Decision: project default MIT, copyright Michael Alexander; Rust crates, KWin TypeScript, KCMs, tray/planner, scripts, packaging/docs MIT. The 15 audited KWin-free native effect logic/test sources are MIT. `activewindowborder.cpp/.h`, which include KWin headers, remain GPL-2.0-or-later; `metadata.json` and the combined effect binary remain GPL-2.0-or-later. Shared FFI/config inputs remain MIT. MIT source linked into a GPL binary retains its source license. Root LICENSE and copyright apply to MIT sources; MIT source files follow the project convention of no per-file license or copyright header. GPL source retains explicit SPDX headers; texts in LICENSES.
- Why: keep the source boundary at direct KWin header use or actual KWin code reuse; independently matching observed behavior is not code reuse. Linking does not require changing MIT sources.
- Rejected: GPL every file/test built into binary; decide boundary after Rust viability.
- Assumes / revisit if: independently matching observed KWin behavior is not code reuse. Revisit an affected source if it later reuses KWin implementation code or includes KWin headers. Allow MIT, Apache-2.0, Unicode-3.0, BSD-2-Clause, BSD-3-Clause, ISC; permissive notice obligations, App Store concern applies to copyleft.
- Status: active, 2026-11-01
- Evidence: [licensing research](../research/licensing.md#41-kwin-gpl-compatibility-required-headers-gpl-20-or-later), [native-effect license audit](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/native-effect-license-audit.md), [audit gate](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/licensing-audit-gate.md).

### Third-party notices
- Decision: CI license gate uses `licenses`, `bans`, `sources`. Before 0.1 provide generated third-party notices, including MIT/Apache texts for binary dependencies. Use `cargo-about` 0.9.0; expand `scripts/third-party-notices.sh` via dynamic `cargo metadata` workspace discovery to cover all four shipping targets (`omnitiler`, `omnitiler-settings`, `tiler-windows`, `tiler-macos`), full selected texts/copyright/NOTICE. The native effect has no Rust staticlib linkage. Manual `just third-party-notices`; CI regenerates to temporary location and fails differences without updating tracked file. Debian `/usr/share/doc/<pkg>/`, RPM `%license`, Arch `/usr/share/licenses/<pkg>/`, Rust Nix outputs `$out/share/licenses/<pkg>/`, Windows installer/portable zip, macOS `.app` bundle, and source archive root. Generated files may contain non-ASCII; upstream bytes verbatim, authored files ASCII.
- Workspace selection uses `cargo metadata`. Declare the Rust target triples enabled for notice generation as `targets` under `[package.metadata.omnitiler]`. Linux `omnitiler` and `tiler-windows` are enabled. The macOS root waits until the published objc2-family crate archives carry the upstream license texts added in [objc2#826](https://github.com/madsmtm/objc2/issues/826); no synthesized text substitutes. The future `omnitiler-settings` root needs its own targets. Product libraries need no marker. Set `role = "fixture"` for fixture/dev-only crates, or `role = "release-tool"` for non-product tools that participate in the source release version check. Neither role is a notice root or part of the production anti-cheat scan; fixture crates also skip archive version validation.
- The npm toolchains are development-only and are not distributed. Retire the standalone npm license scanner; [recheck the inventory](../research/licensing.md#3-npm-inventory) when a lockfile changes license families or `gnome/` adds its first lockfile (User 2026-12-03).
- Why: reverses earlier tentative no-notice choice and ensures all four shipping 0.1 platforms include complete third-party attribution.
- Assumes / revisit if: re-verify `cargo deny --locked` when adding new UI/broker crates (`iced`/`tiny-skia`).
- Status: active, 2026-10-13; expanded to all 4 shipping targets 2026-12-02 (D7.1-D7.3); User 2026-12-05: `[package.metadata.omnitiler]` selection (including the `release-tool` anti-cheat exclusion), the held macOS root, and checksum-pinned `about.toml` clarifications of the Microsoft MIT text the `windows-*` crates ship.
- Evidence: [licensing audit](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/licensing-audit-gate.md).

### Development environment tools
- Decision: Windows/macOS toolchains in one root `mise.toml`, invoked from project root; Linux/NixOS uses devenv/Nix including system libraries. OS-specific entries stay root; minimal AGENTS change. CLI selectors `latest`, Rust `stable`, no committed `mise.lock`; pre-1.0 track latest stable and fix breakage, revisit upgrade process at 1.0. CI verifies mise installs and tool/host/component smoke checks on Windows and macOS 15 arm64 with Windows Cargo gates; no exact mise/Nix equality. Windows PS7 via winget exact Microsoft.PowerShell (not Store); VS 2026 Build Tools or another 2026 edition, Desktop C++ workload, recommended x64/x86 MSVC and Windows SDK via Visual Studio Installer. Git/MSVC+SDK/Xcode+CLT/shell bootstrap remain manual/user-installed. Stable Rust via rustup, rustfmt/clippy, just/jq/gh/rg on Windows/macOS, yq Windows-only; process-local `RUSTUP_TOOLCHAIN`, no persisted override/toolchain files; Linux tools from devenv nixpkgs pin.
- Why: not recorded.
- Assumes / revisit if: Windows native offline gates validated chosen VS route, separate from live/clean-runtime acceptance; installations remain user-owned.
- Status: active, 2026-10-03
- Evidence: [AGENTS operational commands](../../AGENTS.md), [Windows environment](../windows-dev-environment.md), [macOS environment](../macos-dev-environment.md).

### Offline CI coverage boundaries
- Decision (User 2026-12-03): run strict `tiler-macos` Clippy and the portable tests on Linux, skipping only the enumerated failing integration tests by exact name. Keep the filters Linux-only and remove each as its fixture is repaired.
- Keep Windows PowerShell seam and mock checks out of CI until their paths and offline behavior are verified on Windows.

### Reference sources and design preference
- Decision: reference implementations remain inputs to functional spec; upstreams/revisions in reference matrix. cosmic-comp n-ary splits is user's favorite tiling UX.
- Why: not recorded.
- Assumes / revisit if: sources are inputs, not automatically adopted behavior.
- Status: active, 2026-10-03
- Evidence: [reference matrix](../spec/reference-outcomes.md).

### KDE development scope and live fixture
- Decision: development `--scope-class NAME` limits to exact case-sensitive KWin `resourceClass`/Wayland app_id; empty scope is whole-world; admission/focus/command fences/launcher remain KDE layer. Recommend `OmniTilerTestWindow`; allowlist only development bundles; installed builds unscoped. Malformed scope refuses, live scope change needs fresh controller. New live fixture uses pragmatic winit helper, native decorations, no GTK/Qt; common geometry/state plus small KDE/X11 type sample; isolate extensions. Use shared caller IDs/ordered batches, many windows/process, fullscreen display-mode/state not game-renderer parity, private local JSON-lines transport/subscriptions. Unix sockets Linux/macOS, owner-restricted named pipe Windows. Fixture expansion includes low-complexity level/focus/attention/bounded observation, preserve identity, honest unsupported/readback, no unsafe; history/elevated Windows/exclusive mode deferred.
- Why: not recorded.
- Assumes / revisit if: platform-specific fixture limits remain; signed-fixture macOS tiling passed 2026-10-20 (`crates/tiler-live-fixture/README.md:228-267`). The remaining gap is a chord/workspace harness on fixture windows with an explicit fixture ownership contract, not bundle scoping. New agent live legs scoped fixture-only first; foreign apps only for app-specific investigation. Legacy helper exceptions only for explicitly bound proofs (`run --hide`, bound macOS probe-target) until fixture-harness replacement is proved.
- Status: active, 2026-10-20
- Evidence: [dev usage](../dev-loop.md#linux-kde), [fixture README](../../crates/tiler-live-fixture/README.md#platform-status), [fixture expansion](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/live-fixture-api-expansion.md).

### Cross-platform logging and diagnostics
- Decision (User 2026-12-02, DE.1-DE.2): unify non-blocking zero-wakeup `2 x 5 MiB` rotating logging in `std`-only `crates/tiler-log/` with a manual `Debug logging` toggle + active warning badge in `omnitiler-settings -> System` (no auto-revert timer; resets to `INFO` on daemon restart) and a local 1-click Diagnostics Export `.zip` (`omnitiler diagnostics` / Settings UI) that includes app basenames/IDs by default with an unchecked `[ ] Redact app names` (`--redact-apps`) toggle ([observability and diagnostics](../changes/observability-and-diagnostics.md)).
- Panic and export scrubbing (User 2026-12-04, Q1-Q2): release builds suppress the chained previous panic hook while debug builds chain it; the export scrubber replaces scheme URLs with `<URL>` and whole home-rooted paths with `<HOME-PATH>`, keeping system paths and `/run/user/<UID>` ([never-log list and scrubber](../changes/observability-and-diagnostics.md#3-strict-privacy--redaction-rules)).
- CLI destination (User 2026-12-05): `omnitiler diagnostics` writes the UTC-timestamped archive to the current directory by default; `--out` accepts an existing directory or an explicit archive path, refuses a missing path ending in a separator, and never overwrites.
- KDE journal filter (User 2026-12-05; amended User 2026-12-05): the KWin category allowlist stays narrow, and KWin-script `QT_CATEGORY=js` rows (shared by all KWin scripts and QML) are admitted only when `_COMM` is the Wayland KWin process (`kwin_wayland`, or `.kwin_wayland-w` for the Nix-wrapped binary), the message starts with `omnitiler:` and the row passes the strict field sanitizer; `kwin_x11` and foreign or empty `_COMM` rows stay excluded. Evidence: a seven-day read-only journal query on a live Plasma Wayland session found 18,060 `js` rows, all from `_COMM=.kwin_wayland-w` with the `omnitiler:` prefix, while only 12 `kwin_scripting` rows mentioned OmniTiler.
- Status: active, User 2026-12-02 (DE.1-DE.2); amended 2026-12-04 and 2026-12-05.

macOS product and port choices live in [macOS decisions](macos.md).
