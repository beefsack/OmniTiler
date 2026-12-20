# Track 2A Settings implementation plan

[Architecture](omnitiler-settings-architecture.md) and [active decisions](../decisions/settings.md#unified-settings-app-and-save-model) define behaviour. This plan sequences implementation and evidence; it does not change either.

1. **GNOME ordinary settings.** Ship the six-page shell, using the system light/dark scheme and keyboard navigation. Wire Tiling, Workspaces & Displays and Appearance to the typed GNOME settings backend. Ordinary edits only: serial optimistic saves, slider debounce/release, inline success and failure, no host changes. Keep Keybindings, Apps & Gaming and System present without unfinished controls. Verify the two Settings crates on Linux and launch on Wayland with isolated GSettings.
2. **GNOME Keybindings and staged changes.** Add profile and chord editing, capture leases and manual entry. Preview and explicitly confirm host changes, including the GNOME Restore-first path. Verify the fail-open capture lifecycle and stale-preview refusal before enabling live host operations.
3. **GNOME System, app rules and cutover.** Wire Apps & Gaming and live app rules, System Health/first run, diagnostics and backup/reset/restore. Add independent single-instance page routing and packaging. Prove the installed launcher, diagnostics and settings reflection before removing any legacy surface.
4. **Host adoption.** Add KDE after its native settings reader and staged host operations are ready. Wire Windows after Track 2C and macOS after Track 2D deliver their settings and control interfaces; respect the macOS build/notice hold. Prove host functionality, lifecycle, theme and packaging before each cutover.

GNOME workspace scope comes from Mutter, as recorded in [D5.2](../decisions/gnome.md#gnome-workspace-strategy-01-vs-post-01). The extension [does not adopt](../../gnome/src/runtime-state.ts#L495-L501) portable `workspace.mode` or `output.cursor-warp`. Do not offer them as writable controls or show a restart prompt for the ignored key; show the backend's read-only Mutter scope descriptor.

Milestone 1 is implemented. "Saved" requires an optimistic write and matching readback. Follow-up slider saves still wait for the debounce or release, and a failed recovery read shows Reload on every page. Conflicting or unverified readbacks never replay queued edits or call shortcut or host-mutation lanes.

Linux verification: Settings build and both crates' all-target Clippy passed. Unit tests passed (212 backend, 46 UI, one existing opt-in fixture ignored), including channel mapping, keyboard direction, cross-page recovery and in-flight slider debounce. A native Wayland launch presented a frame. Isolated light and dark captures of all three wired pages showed card and preview outlines, slider tracks and handles, and a visible keyboard focus ring. No settings were written during the visual checks. Dependency policy, notice freshness, source archive and anti-cheat checks passed.

Wire the external GSettings change subscription with the GNOME Keybindings or System work. Move excluded-field reporting onto the host backend before multi-host adoption.
