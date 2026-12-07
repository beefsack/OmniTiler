# Settings, tray and first-run

### Unified Settings app and save model
- Decision: Replace per-platform C++/Qt and raw Win32 Settings UIs with one shared safe-Rust `omnitiler-settings` app (`crates/tiler-settings-ui/`, `iced` with `default-features = false` + `tiny-skia` software renderer, `#![forbid(unsafe_code)]`), launched from the tray/menu bar on all four platforms (User 2026-12-02, D6.1). Keep only thin host entry shims (~80-LOC KDE `KCModule` launcher, ~150-LOC GNOME GTK4/Adwaita `prefs.js` status/launcher). Each platform backend injects typed platform-specific setting descriptors and host-action callbacks through a shared `SettingsHostBackend` trait in `crates/tiler-settings/`.
- Save model (User 2026-12-02, D6.2): instant live-apply with a quiet inline "Saved" indicator (zero modal confirmation popups) for ordinary OmniTiler settings; retain explicit Apply/Restore preview confirmation for external host OS mutations (OS shortcut overrides, Mouse Snap, KWin ElectricBorders, etc.). Include a 1-click "Restore OS defaults before uninstall" action in `System` for macOS/Linux (D8.4) alongside the opt-out passive daily update-check toggle for Windows/macOS (D7.4).
- Portable settings promotion (User 2026-12-02, D6.3): promote `drag-preview.{enabled, color}`, `pager.highlight.{color, use-theme}`, platform-neutral per-app exclusion/float rules, and shared [`tiler-core::shortcuts`](reference-and-shortcuts.md#shared-shortcut-defaults-and-conflict-model) into `tiler-core` pre-0.1; back Windows and macOS with a unified versioned JSON v2 schema (`crates/tiler-settings/`) with live-diff and corrupted-config recovery banner.
- Architecture and lifecycle (User 2026-12-02, DB.1-DB.3): `iced 0.14` + `tiny-skia` (pre-approving strictly permissive `Zlib`/`BSL-1.0`/`CC0-1.0` transitive licenses if needed by `cargo deny`), fail-open `CapturePauseLease` during chord recording, single-instance `--page <page>` routing over local control IPC, and a one-time First-Run card (auto-surfacing later only if a mandatory host prerequisite breaks) ([settings architecture](../changes/omnitiler-settings-architecture.md)).
- Why: eliminates ~12,200 LOC of fragmented C++/Qt KCM and raw Win32 UI code, closes 15/21 missing macOS settings, unifies Keybindings UX across all four OSes, and aligns with [Rust First](../../VISION.md#rust-first) and [Simplicity](../principles.md#simplicity).
- Rejected: maintaining separate Qt/C++, Win32, AppKit, and GTK4 full Settings UIs, or keeping modal "Settings saved." popups for ordinary edits.
- Assumes / revisit if: `iced` + `tiny-skia` passes `cargo deny check licenses` and delivers clean cross-platform rendering without GPU driver conflicts; revisit only if a host platform blocks standalone settings windows.
- JSON v2 key paths (User 2026-12-05): a catalog field ID split at dots gives its JSON path below the root, keeping hyphens ([key paths](../changes/omnitiler-settings-architecture.md)). MacOS adopts live `drag-preview` and pager-highlight updates with the Wave 2A JSON v2 hot-reload.
- Control-plane IPC, backend hardening, KDE boundary, per-app rules & UI simplifications (User 2026-12-07, G3, S1-S4):
  - **Shared control-plane & backend contract (S1)**: Define one shared `DaemonControlClient` trait + versioned request/reply enum in `crates/tiler-settings/` (`GetHealthSnapshot`, `NotifySettingsChanged`, `Begin/Renew/EndCapturePause` + typed `RecordedKeyEvent`, `SetLogLevel`, `GetSanitizedWorldSummary`, plus GNOME `RestoreShortcutPreimage`) across Linux D-Bus, Windows named pipe, and macOS `control.sock`. Complete `SettingsHostBackend` with optimistic `expected_revision` saves, type-separated staged `ShortcutSettings`, `plan_platform_field`/`execute_platform_field` for host-mutating toggles, valid-config backup-and-reset, `first_run_completed`, `update_check`, and an external-edit/daemon-health watch seam.
  - **Native single store per Linux DE (G3, S2)**: `schema_v2` is the shared in-memory typed model/defaults across all four OSes (persisted as JSON v2 on Windows/macOS, mapped to GSettings `org.gnome.shell.extensions.omnitiler` with `--schemadir` resolution on GNOME, and mapped to `kwinrc` on KDE). KDE reads `kwinrc` directly in safe Rust, encodes `QColor` as decimal `r,g,b[,a]`, writes both `[Script-omnitiler-kwin]` and `[Effect-omnitiler-active-border]` via `kwriteconfig6` (preserving `KConfig` locking), calls both `/KWin reconfigure` and `/Effects reconfigureEffect("omnitiler-active-border")`, and replaces `tiler-kde-settings-exporter` with a lightweight offline drift test in `crates/tiler-settings/` against `main.xml` and `activeborderconfig.kcfg`.
  - **Per-app rules (S3)**: Each adapter normalizes its stable app identifier into `WindowFact.app_id` (KDE/GNOME Wayland `app_id`/desktop ID without `.desktop` falling back to `resourceClass`/`wm_class`, Windows lowercase exe basename, macOS bundle ID); `tiler-core` evaluates exact-match `AppRule { app_id, Exclude | Float }` with zero OS checks (`Exclude` > `Float` > core classification, explicit user float/tile overrides winning over `Float`, explicit shortcuts on excluded windows still reaching core), live-converging on the next report and retiring macOS startup-only `excluded_bundles`.
  - **`omnitiler-settings` UI & recording scope (S4)**: Canonical crate path is `crates/tiler-settings-ui/`; align `tiler-core::settings_catalog` from 4 legacy tabs to the 6 canonical pages; use RGBA sliders + hex input + curated swatches (no custom HSV canvas wheel) and inline expandable rows for duplicate-swap and manual entry (no floating popovers over scrollables); use `iced`'s built-in `linux-theme-detection` without a duplicate `mundy` listener; run a Day-1 `iced 0.14` `cargo deny --locked` check; disable IME and add `physical_key` punctuation fallback during chord capture, translate Windows relayed keys via active HKL off-hook, and surface `[Manual entry]` alongside `[Record]` for GNOME Wayland OS-grabbed chords.
- Status: active, User 2026-12-02 (D6.1, D6.2, D6.3, D7.4, D8.4, DB.1-DB.3), amended 2026-12-05 and 2026-12-07 (G3, S1-S4); supersedes the earlier native Win32/Qt KCM UI and modal-dialog choices below (retained as historical baseline until Wave 2 cutover completes).

### Shared settings catalog and platform ownership
- Decision: Pre-0.1 route D uses dependency-free Rust core catalog and native Windows tabbed Settings renderer. Catalog owns stable tab/section/field IDs, types, tokens, defaults, bounds, functional labels/help, validity and timing; widgets, storage, load policy and operations stay platform-owned. Toolkit types/serialized JSON stay out of core. Windows v1 nested snake_case retains strict refusal/last-good; KDE keys/tolerant decoding and saved/requested/confirmed state remain. Startup-only/next-admission notes describe actual adoption, not Save confirmation. Windows tabs: Tiling & Workspaces (gaps, workspace defaults/scope, move, admission/refill); Appearance (border/underlay); Shortcuts (takeover, Win+L, presets, bindings, Xbox/Game Bar); Desktop Integration (mouse Snap/taskbar pager). Preserve persistent status/conflict feedback and scrolling long notes; Windows-only fields/native panels stay adapter-owned.
  Adapters choose which fields to expose and on which surfaces; the shared catalog carries no host exposure flags.
- Why: shared semantics stay consistent without duplicating the exposure already described by adapter UI and storage mappings.
- Assumes / revisit if: KDE catalog migration uses generated descriptors and drift checking; macOS participation stays consumer-driven. Existing platform storage/adoption contracts remain authoritative.
- Status: active, 2026-10-16
- Evidence: [Windows catalog](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/shared-settings-catalog-windows-tabs.md), [KDE catalog](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/kde-settings-core-catalog.md).

### Settings correction and proof-owner boundary
- Decision: Apply/Force/Revert is the only correction flow. Ordinary Save never mutates shortcuts/host keys; install/startup never mutates global shortcuts. A generic field setter never invokes takeover/remediation, presets, conflict operations or KDE Fix/Force/Revert. Proof owners stay isolated from normal configuration.
- Why: not recorded.
- Assumes / revisit if: KDE behavior unchanged by Windows catalog migration; macOS settings participation is consumer-driven, not probe-flag migration. Catalog-driven live apply is launch blocker except startup-only KDE `workspaceMode`.
- Status: active, 2026-10-16
- Evidence: [shared-settings boundary and compatibility](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/research/shared-settings-schema.md#recommended-boundary-and-compatibility), [Windows catalog implementation](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/shared-settings-catalog-windows-tabs.md).

### KDE settings package ownership
- Decision: Distro `omnitiler` core ships both KWin-independent Settings KCMs, providing tiling and Settings/Apply/Revert without optional effect; `omnitiler-native-effect` carries only KWin-ABI-bound effect. Core means distro package; no KDE code in `crates/tiler-core`. Nix exposes independent native-settings and effect-only native-effect; NixOS module installs both with script. Removing effect leaves Settings/Revert; after removing core, recovery requires reinstalling core.
- Why: not recorded.
- Assumes / revisit if: package ownership boundary unchanged.
- Status: active, 2026-10-11
- Evidence: [release packaging](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/release-0.1-core-settings.md).

### P2 settings follow-up scope
- Decision: Post-0.1 P2 settings include approved D09, D10 and D27, with their labels/options/tooltips in Move commands and Activation requests. D03, D12, D13, D16, D22, D23, D25 and D28 have no setting.
- Why: not recorded.
- Assumes / revisit if: names/options remain functional names; reference WMs only in tooltips.
- Status: active, 2026-10-12
- Evidence: [approved P2 settings scope](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/release-0.1-triage-decisions.md).

### Windows Settings surface and persistence
- Decision: Windows schema-v1 JSON is validated at `%LOCALAPPDATA%` by the app; normal owners load at startup and poll on the existing pump, explicit CLI switches win per field, and malformed live files retain last-good state. Apply validates and atomically saves; Revert discards the draft and reloads saved state; Close never saves. Save does not claim runtime delivery; presets stage changes and Revert never undoes an earlier Apply or restores shortcut defaults.
- Why: not recorded.
- Assumes / revisit if: external stale edits continue to trigger reload/refusal; mouse prevention uses session-only preimage/readback/conditional restoration, without policy writes.
- Status: active, 2026-10-08
- Evidence: [Settings evidence](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-settings.md), [dialog evidence](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-shortcut-settings-dialogs.md).

### KDE unified settings and host conflicts
- Decision: One KDE Settings page serves tray, KWin Scripts Configure and Desktop Effects Configure. Saving changed gaps requests reconfigure and rereads validated values; request alone is not confirmation. `workspaceMode` startup-only with restart note. Removed `tilingAlgorithm`/`automaticSplitTarget`/`dropOutlinePreview` neither read nor rewritten; hidden `shortcutProfile` saved value/startup read untouched until distinct profiles exist. On open, read `kwinrc [Windows]` ElectricBorderTiling, ElectricBorderMaximize, ElectricBorders with short explanations. Two Boolean rows always visible: Fix writes false when on; Revert removes local key when off so KDE 6.7.5 default true applies. ElectricBorders row only if nonzero; sole Fix removes local key so default 0 applies. No prior-value journal/ownership tracking.
- Why: not recorded.
- Assumes / revisit if: explicit KConfig changes send reconfigure/read back effective config; failed write/send shown/logged; queued send is not proof compositor applied. Startup/Save never mutate host keys. Host warning badge + top menu row opens Settings; left-click still menu, snapshot loss separately NeedsAttention; no notification/direct Settings-on-icon-click. Before uninstall, docs/package descriptions/post-removal note tell user press Revert; automatic revert parked after 0.1.
- Status: active, 2026-10-10
- Evidence: [KDE host conflict record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/kde-shortcut-result-dialogs.md).

### Settings result dialogs
- Decision: KDE explicit Apply Shortcuts acts immediately when conflict-free; conflict opens one scrollable modal preview with Force Apply/Cancel. Apply/Force/Revert applies immediately and shows result. Success text is `Shortcuts applied.` for Apply/Force and `Shortcuts reverted to defaults.` for Revert; no overall Settings Apply/OK instructions. Errors are single-line reason, max 240 chars with `...` truncation; full diagnostics remain journaled. No preliminary Apply or second Force confirmation; conflict dialog sole Force confirmation, accepted-for-now; Revert keeps custom-binding-loss confirmation. Windows owned modal results say `Settings saved.` / `Reverted to saved settings.`; single-line errors preserve full diagnostics; save isn't runtime delivery. Advisory Apply/Cancel preview, no extra confirmation; whole-draft discard.
- Why: not recorded.
- Assumes / revisit if: shipped UX remains accepted-for-now; later UX review is nonblocking. Errors stay single-line, capped at 240 characters for KDE, with full diagnostics in journal.
- Status: active, 2026-10-17
- Evidence: [KDE dialogs](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/kde-shortcut-result-dialogs.md), [Windows dialogs](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-shortcut-settings-dialogs.md).

### Tray ownership and status
- Decision: KDE uses a portable Rust StatusNotifierItem, alive without watcher and registering to the live-confirmed watcher owner. It accepts outbound state snapshots only from current KWin's unique D-Bus owner; reject/log lower same-generation revisions, permit equal-revision heartbeat refresh, revoke trust on equal-revision content conflict. Fresh authenticated snapshot means Active; missing/stale means NeedsAttention. Host-conflict badge is distinct. Use Home Manager systemd user unit with Restart=on-failure; no supervisor; second instance exits successfully.
- Why: not recorded.
- Assumes / revisit if: no shell/input/general helper-to-KWin route; narrow action-name toggle and saved-default/reconfigure writes remain. Diagnostics go to stderr/journal.
- Status: active, 2026-09-28
- Evidence: [tray implementation](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/kde-settings-core-catalog.md).

### Windows tray, pager and first run
- Decision: One normal owner owns one official Shell_NotifyIcon icon with stable GUID; both clicks open menu. TaskbarCreated revalidates/re-adds it; proof owners never create tray/prompt. Menu has conflict row, status, workspace tiling, new-workspace default, Settings and Stop; Settings/conflict open singleton UI, Stop tears down and deletes icon with recovery-lease dead-owner cleanup. Explorer may initially place icon in overflow. Stop menu handler uses 50ms menu-thread check and EndMenu.
- Why: not recorded.
- Assumes / revisit if: tray pager remains single-output stopgap; embedded taskbar pager is separate. Tray number/menu stays available when taskbar pager suppressed.
- Status: active, 2026-10-17
- Evidence: [tray](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-tray-first-run.md).

### Windows tray workspace pager
- Decision: Tray icon overlays focused-output active workspace number on existing glyph, preserving warning badge. Menu adds plain `Workspace N` row for each focused-output workspace in order before Settings; active row radio-checked. Both left/right click retain existing menu; no popup, app icons or urgency. Existing tray remains for settings/toggles.
- Why: not recorded.
- Assumes / revisit if: this is single-output native accepted stopgap, distinct from visual taskbar pager.
- Status: active, 2026-10-15
- Evidence: [tray evidence](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-tray-first-run.md).

### Windows taskbar pager placement and geometry
- Decision: Default-on `core.taskbar_pager` opt-out places a numbered Plasma-style pager inside each output taskbar showing only its workspaces, miniature window rectangles/icons, click-to-switch. Host it as nonactivating topmost external tool-window overlay anchored left of tray, not Explorer child. Always anchor left of tray; may overlap app icons when crowded but never tray, never shrink/hide for app crowding. If fixed-width cells exceed entire tray-left span, hide pager, log reason, retain tray number/menu. Never guess secondary-anchor or non-bottom-taskbar geometry.
- Why: not recorded.
- Assumes / revisit if: AppBar reservation and Explorer/XAML injection/hooks rejected (maximized-window interactions, shell/update stability, AV/anti-cheat/security). Tray placeholders rejected (position not guaranteed/icons hideable). Native rendering, click, refresh and managed-fullscreen hide/return passed one output; child-parenting failure unexplained but not blocking. Multi-output, games, real Explorer restart, DPI/auto-hide and over-wide strips unverified.
- Status: active, 2026-10-16
- Evidence: [product overlay](../research/windows-port/taskbar-workspace-indicator.md#product-overlay-2026-10-16).

### Windows taskbar pager artwork and typography
- Decision: Obtain window/class/executable artwork asynchronously; omit unavailable or too-small icons without changing geometry. Cap icons at 16 logical px, minimum 8 logical px, DPI-scaled, with one physical border and one padding pixel clear per side. Miniature icons render at 50% opacity (128/255 artwork weight over existing background, preserving source alpha); workspace numbers are 10pt Segoe UI Bold. Use centered black halo: eight symmetric text copies at one DPI-scaled logical pixel radius (1 physical px at 96 DPI, 2 at 144/192 DPI), then centered white glyph. Keep label centering, cells, strip geometry and tray gap unchanged.
- Why: not recorded.
- Assumes / revisit if: exact packaged artwork deferred; plain gray miniature initially retained, then focused-window styling superseded gray only for focused miniature. Wider visual variants remain pending.
- Status: active, 2026-10-19 to 2026-10-24
- Evidence: [pager dogfood](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-taskbar-pager-icons.md), [single-output acceptance](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-single-output-dogfood.md).

### Windows taskbar pager focus color and focus source
- Decision: Focused miniature uses independently resolved full highlight border and dimmer fill; opaque channels scale by 0x66/255; unfocused miniatures retain gray border/fill. Focus comes from accepted reply foreground token, not another focus-policy owner. Active-cell fill always uses available Windows accent regardless border-theme switch, fallback `#2a82da`; use documented WinRT source and broadcast-driven refresh, no pager theme setting.
- Why: not recorded.
- Assumes / revisit if: system accent physically accepted after 10/10 starts; broader broadcast/fault paths remain unverified. Correct native stacking accepted; physical acceptance does not cover wider variants.
- Status: active, 2026-10-19 to 2026-10-24
- Evidence: [pager dogfood](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-single-output-dogfood.md).

### Windows taskbar pager suppression and safety
- Decision: Hide pager throughout taskbar auto-hide, even while taskbar temporarily appears; retain tray number/menu; when disabled restore from fresh geometry. Suppression also drops queued clicks, including managed fullscreen. Elevated-foreground gate suppresses only successfully read integrity >= high (`0x3000`), not low/AppContainer/medium; process-open/integrity-read failure fail closed. Keep no-foreground/own-process skips and fullscreen/game suppression. This is integrity classification, not Explorer/Start/window-class exemption; tiling admission/dispatch/fullscreen manageability retain separate medium-only policy. Transition-only native readbacks after actual shows plus existing topmost recovery report visibility, checked topmost, and bounded above/below/unknown order relative to the primary taskbar; no timer/polling is added.
- Why: not recorded.
- Assumes / revisit if: normal transition-only readbacks after actual shows, plus existing topmost recovery, report visibility, checked topmost and bounded above/below/unknown order to primary taskbar; no timer/polling. A policy gate is not proof of presentation.
- Status: active, 2026-10-17 to 2026-10-19
- Evidence: [pager evidence](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-taskbar-pager-icons.md).

### Windows taskbar pager bounded work
- Decision: Fixed five-second overlay and icon-worker spawn retries; identity-deduplicated icon queues without arbitrary entry caps; retain only latest pending click. Positive artwork refresh every ten seconds because Windows has no icon-change event; negative retry every five seconds because apps often set icons after creation.
- Why: not recorded.
- Assumes / revisit if: no added polling timer beyond specified positive icon refresh; pending click is latest only.
- Status: active, 2026-10-16
- Evidence: [pager implementation](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-taskbar-pager-icons.md).

### macOS workspace indicator
- Decision: The select-only native menu-bar indicator lists existing Space numbers in native order. `all` is default; `current` and `off` are alternatives. Per-window icons are deferred past 0.1; the opt-in representative app icon (`workspace_indicator.icons`, default false) remains available outside the 0.1 gate. Current highlight is independent of occupancy. Selection checks exact output and workspace identity and refuses stale identities; numbers beyond armed 1-9 remain visible but disabled.
- Multi-display uses one shared menu-bar item in both workspace modes, with one group per output, ordered left to right by global frame origin, primary first on a tie. One status-button image contains the groups, separators and independent current markers. Left-click selects the exact numbered workspace on its output only; right-click and Control-click open the native Tiled and workspace mirror menu. Native Spaces selection stays SIP-on; virtualised routing is proven with that mode. Unknown or held state is group-local; hide the item when output-to-workspace scope is ambiguous, not merely because it spans displays. One display has no separator.
- A proven native detached fullscreen Space is not a Desktop and never becomes Desktop currency. A member with a retained Home keeps the uniquely proven Home highlight in `all` and `current`, without a separate slot. When core proves that all accepted members of a detached Space have no retained Home, `all` includes a fullscreen glyph in that output's group in native order; `current` shows only the current row on each output, so the glyph appears only while that Space is current there. An unproven detached current has no highlight in `all` and is omitted in `current`. Keep live bound Desktop rows usable in `all` without enabling an unbound spare while detached. Numbered clicks keep their exact-workspace route; the glyph has no Desktop-N binding and selects the exact fullscreen Space through pinned Mission Control.
- For one display, a bound Desktop click uses pinned Mission Control if the classic Dock gesture payload is unavailable and separate Spaces is proven on. The pre-27 Dock route and detached selection fences are unchanged.
- Targeted Dock swipe (User 2026-12-02, D3.2): universalized for `os_major >= 27` across indicator clicks, trailing reuse, and bridged sends with automatic zero-post Mission Control AX fallback (superseding the 2026-11-28 parked grouped-indicator Dock route).
- This is a cross-platform consistency exception: Windows and KDE present a pager per output, but public AppKit cannot bind a status item to a display. No app-owned desktop strip. The trade-off is width: macOS can silently hide an item that does not fit on notched displays, without overflow. A compact mode may be considered later.
- Why: not recorded.
- Assumes / revisit if: membership means retained managed-window membership, not all desktop apps. Before the first coherent accepted inventory, defer startup paint; during a mixed capture keep an existing item but disarm its inputs. Real safety hides still remove it, and a coherent occupancy gap still shows unknown once startup has settled. A native unbound spare is disabled with several displays. No independent Space lifecycle policy or idle polling loop. Physical numbered Away/Return clicks passed on one display and on both displays of two; the unhomed glyph and startup appearance need separate physical checks.
- Status: active; detached Home presentation amended 2026-11-29, unhomed slots and bound single-display fallback clarified 2026-11-30, targeted Dock swipe universalized 2026-12-02 (D3.2, superseding the 2026-11-28 grouped-Dock park; stale status cleaned 2026-12-07, C1).
- Evidence: User 2026-11-26 (icon scope); [indicator record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/macos-workspace-indicator.md).
