# Scope and platform goals

### Platform scope
- Decision: initial Windows target is Windows 11 x64; Windows/macOS require managed per-monitor workspaces for feature completeness, though tiling-only previews are allowed. macOS work started 2026-10-14; KDE 0.1 does not block it. macOS uses public and private window-management APIs with SIP enabled; no reduced-SIP or Dock-injection tier.
- Why: not recorded.
- Assumes / revisit if: Windows distribution channel remains selected by most-obvious/unsurprising criterion after research; macOS follows the [0.1 distribution decision](#macos-01-distribution). Develop on native Windows, not VM; retain NixOS/Linux flow. Multi-monitor live work requires multiple displays.
- Status: active, 2026-09-30; deeper SIP-off tier permanently rejected 2026-11-27.
- Evidence: [Windows plan](../research/windows-port/plan.md), [macOS kickoff](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/macos-port-kickoff.md).

### Windows safety and sandbox
- Decision: elevated/admin windows stay unmanaged by default and float in native position while others tile; elevated tiler opt-in may be considered, not default. Phase 1-3 proof runs in native Windows session with owned disposable windows first; Sandbox deferred to Phase 4.
- Why: not recorded.
- Assumes / revisit if: elevated-tile mode remains future opt-in question.
- Status: active, 2026-09-30
- Evidence: [Windows plan](../research/windows-port/plan.md).

### macOS Phase 0 and host foundations
- Decision: all Rust including UI; unsafe exception policy per [Rust and Memory Safety](../principles.md#rust-and-memory-safety). Main thread AppKit/UI only; dedicated input thread with minimal tap callbacks, per-app AX thread, engine thread owning core, channels between; hung AX app cannot stall others. Ctrl default/configurable Meta; preserve per-binding conflicts and Compatible/Authentic presets; Mission Control Ctrl+arrow/digits expected conflicts. Apple Silicon only, macOS 15 minimum (TD6); the [2026-10-14 Homebrew 30-day OS events](https://formulae.brew.sh/analytics/os-version/30d/) sample (period starting 2026-09-14) had 12,461,979 macOS 15+ events / 13,361,038 macOS events (93.27%); newer-only coverage was 71.72%. This opt-in event-weighted sample is not all active Mac users or an arm64-only panel. [StatCounter](https://gs.statcounter.com/os-version-market-share/macos/desktop/worldwide) warns modern releases are misreported as Catalina; AX/Carbon/tap APIs predate 15 and yabai private-Space workarounds cover 15, but private APIs need per-release tests and a newer development OS does not validate the floor. Revisit with better population data. Persistent self-signed development identity initially, stable bundle ID/path/designated requirement, no paid membership initially; use the separate [release distribution decision](#macos-01-distribution). Owned probes retain exact Child, verify PID, per-run pipe nonce, executable and fresh CG owner-PID/window association; separate commands also require a current nonce-title match and unreadable titles fail closed. No LaunchServices launch-date token or alternative process-start machinery. Phase 0 uses capability-first spikes, one registration and one interception hotkey path from the non-native host-interaction research. Live work follows macOS guide.
- Why: not recorded.
- Assumes / revisit if: macOS 15 native behavior is unverified until the [required pre-release VM check](macos.md#macos-0-1-scope-and-gate); multi-display on 15 is not proven by that check. Native/private APIs and OS floor remain subject to per-release validation; Homebrew data limitation remains.
- Status: active, 2026-10-03; floor reaffirmed and release check required 2026-11-27.
- Evidence: [macOS dev setup](../macos-dev-environment.md#persistent-self-signed-development-identity), [live guide](../live-macos-testing.md), [Phase 0](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/macos-phase-0.md).

### Unified 4-platform 0.1 release scope
<a id="macos-01-release-scope"></a>
- Decision: `v0.1.0` ships all four target platforms together (User 2026-12-02, D8.1): KDE Plasma (KWin 6.6+), GNOME Shell 48+ Wayland, Windows 11 x64, and macOS 15+ Apple Silicon (`arm64`), matching [VISION.md](../../VISION.md#purpose) and validating One Core across four distinct window systems before the first public release. If GNOME Extensions (EGO) review lags the `v0.1.0` tag, GNOME distro/Nix/GitHub artifacts ship day 1 and EGO goes live on approval.
- Common 0.1 gate categories are VISION reliability, `absolute` gaming/fullscreen noninterference and measured cost (Legs G1-G4), core journeys, failure/missing companion leaves tiling working, unified Settings/shortcuts, and install/upgrade/uninstall lifecycle.
- macOS 0.1 ships only native Spaces with SIP enabled, in [full multi-display scope](macos.md#macos-0-1-scope-and-gate) (D3.3). If a feature cannot conform in native Spaces, document a Spaces-mode limitation. Exactly two workspace modes are approved: SIP-on native Spaces and virtualised workspaces. After 0.1, virtualised becomes the fresh-install default only once its safety gates pass; native remains selectable and becomes opt-in. This does not select a migration policy for existing installations.
- Before flipping the macOS virtualised default, require an out-of-process watchdog with a durable pre-park frame journal that restores after `SIGKILL`; overlap-minimising edge/corner parking with a global outermost-corner fallback; "Displays have separate Spaces" kept on; a focus fence for empty workspaces; and read-only native Space and fullscreen exclusion.
- GNOME 0.1 uses [native Mutter workspaces](gnome.md#gnome-workspace-strategy-01-vs-post-01) on 48/49 and defaults to tiler-owned per-display workspaces on 50 and later (D5.2). Native mode remains selectable on 50 and later.
- Why: locks One Core across four diverse desktop environments before 0.1 freezes external expectations, while preserving native security/compatibility boundaries on macOS and GNOME.
- Rejected: deferring GNOME to 0.1.1/0.2 or adopting a permanent SIP-off/Dock scripting-addition tier on macOS (Dock code injection violates [anti-cheat limits](gaming.md#anti-cheat-mechanism-limits) and conflicts with [notarized Developer ID distribution](#macos-01-distribution)).
- Assumes / revisit if: exact host parity is not presumed. Virtualised safety gates and native release probes are requirements, not observed passes.
- Status: active, 2026-11-27; unified 4-platform 0.1.0 release approved 2026-12-02 (D8.1).
- Evidence: User 2026-11-27, User 2026-12-02 (D8.1); [mode review and gated default](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/macos-virtualised-workspaces-mode.md); [approved common gates](../changes/windows-0.1-gate-proposal.md#user-decisions).

### Risk-based physical acceptance gate (0.1)
- Decision: Extend KDE's streamlined risk-based physical acceptance battery (D2.3) across all four platforms (KDE, GNOME, Windows, macOS) for `v0.1.0` sign-off (User 2026-12-02, D8.2): mandatory Gaming Verification Battery (Legs G1-G4: static/dynamic anti-cheat audit, borderless + exclusive fullscreen non-interference, measured 60 s CPU/frame-time/scanout baseline, sleep/wake with fullscreen game), sleep/wake/lock recovery, multi-output/hotplug/DPI/scaling transitions, live visual/border/underlay/drag feel, unified `omnitiler-settings` + physical shortcuts, and install/upgrade/uninstall/TCC-survival lifecycle. Automated offline conformance suites and `tiler-live-fixture` cover remaining combinatorics.
- Why: focuses user physical verification time on real hardware, gaming, compositor, and packaging risks that offline/fixture suites cannot prove.
- Rejected: maintaining large legacy per-row manual checklists (KDE 53-row, Windows 45 M + WX1-WX8, full per-row macOS) for combinatorics already verified offline.
- Assumes / revisit if: offline and fixture coverage stay green and every `absolute` gaming check runs on real hardware before release.
- Status: active, User 2026-12-02 (D2.3, D8.2).

### macOS 0.1 distribution
- Decision: Apple Silicon (`arm64`) only, macOS 15+; Developer ID signed and Apple-notarized `OmniTiler.app` (`com.omnitiler.macos`, `SMAppService.mainApp`, stable Team OU designated requirement forbidding `cdhash` so TCC Accessibility survives upgrades) in `.dmg` on GitHub Releases and Homebrew Cask (`beefsack/homebrew-tap`, then upstream `homebrew-cask` once notable). No Mac App Store and no Sparkle auto-updater in 0.1.
- Why: notarized DMG + Homebrew Cask is standard for macOS power-user utilities without App Store sandbox restrictions or Sparkle complexity in 0.1.
- Rejected: x86_64/Universal builds, Mac App Store, or Sparkle 2 in 0.1.
- Assumes / revisit if: TCC Accessibility survives test upgrade (`0.1.0-rc1 -> 0.1.0-rc2`); revisit Sparkle 2 post-0.1.
- Status: active (TD5, 2026-11-26); finalized 2026-12-02 (D7.2).

### Passive update notification (Windows and macOS)
- Decision: Include an opt-out passive daily GitHub Releases API version check on Windows and macOS (zero downloads or execution, zero telemetry, disabled on Linux distro builds, toggleable in Settings -> System), showing a quiet tray/Settings badge with the upgrade command or Release link.
- Why: gives Windows and macOS users visibility into fixes without bundling an invasive auto-updater before 0.1.
- Rejected: silent auto-downloading/executing updaters in 0.1 or shipping zero update visibility on Windows/macOS.
- Assumes / revisit if: GitHub Releases remains the canonical version feed; Linux package managers continue handling Linux updates.
- Status: active, User 2026-12-02 (D7.4).

### KDE 0.1 release gate and delivery
- Decision: KDE 0.1 gate includes sleep/wake, output plug/unplug, resolution/scaling, fullscreen apps and underlying configuration changes; gaming/fullscreen noninterference; tiling, focus/move, workspaces, multi-output, border, shortcuts, settings/restart; missing/failed/removed effect leaves tiling working and KWin stable. Other checks may ship only as listed known issues with no crash/silent tiling stop; no separate dogfood period. Triage only 0.1-relevant requirements before release. 2026-10-12 approved 57 checks: 43 must-pass, 12 known-issue-allowed, 2 Windows-release; D28 native fullscreen send including real game counted once; multi-output must-pass needs two outputs; known issue rules above. On 2026-10-18 this gate template became common cross-platform.
- Why: not recorded.
- Assumes / revisit if: Windows 0.1 gate accepted separately: base 45 M/7 K/5 excluded, WX1-WX8 must-pass, only Authentic Win+G/Win+F11 exact-chord containment listed limitation; native/physical acceptance and delivery pending. This is not release acceptance.
- Status: active, 2026-10-10
- Evidence: [triage](../research/release-0.1-triage.md#proposal-b---pending-live-checks-53-top-level-m39--k12--w2), [Windows gate](../changes/windows-0.1-gate-proposal.md#user-decisions).

- Decision: KDE install paths: Nix flake/Home Manager, GitHub Release, OBS distro packages; KDE Store excluded from 0.1. OBS release tags to one stable repo; openSUSE Tumbleweed, Fedora 43/44 updates, Arch via AUR PKGBUILD (not OBS pacman); Ubuntu 26.04/26.10 selected; KDE neon attempt ended in 2026-10-18 delivery decision. External NixOS/Home Manager validation and mainstream packaging P1. User-operated physical second-monitor PC, no VM, for multi-output development/must-pass testing; also hotplug/sleep-wake; check 2 still needs third output; general reference environments parked.
- Why: not recorded.
- Assumes / revisit if: Windows package/update channel deferred to Windows release planning and short research refresh.
- Status: active, 2026-10-10
- Evidence: [two-output route research](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/research/two-output-test-environment.md), [KDE support floor](kde.md#kde-support-floor).
