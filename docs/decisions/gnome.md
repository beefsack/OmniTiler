# GNOME

### GNOME support floor and Wayland scope
- Decision: Target GNOME Shell 48+ on Wayland only (48, 49, 50+) with a minimal `compat.ts` shim covering GNOME 48 vs 49/50 API differences. X11 GNOME sessions and GNOME < 48 are unsupported.
- Why: GNOME 48+ aligns with current LTS/rolling Linux targets and drops legacy X11/pre-48 extension compatibility drag while validating `tiler-core` on a fourth compositor before 0.1.
- Rejected: supporting GNOME 46/47 or X11 GNOME sessions.
- Assumes / revisit if: GNOME 48+ Wayland remains the active shipping target; revisit `compat.ts` when GNOME drops an older API or ships a new major release.
- Status: active, User 2026-12-02 (D5.4).

### GNOME workspace strategy (0.1 vs post-0.1)
- Decision: Pre-0.1 and `v0.1.0` use native Mutter workspaces (`host_owned: true`). Map GNOME's `workspaces-only-on-primary = false` to `AllOutputs` (`shared`), and add platform-neutral `NativeSelectorScope::PrimaryOnly` in core/contract for stock `workspaces-only-on-primary = true` (re-handshaking when the setting changes). Defer tiler-owned multi-monitor workspaces (`host_owned: false`) to post-0.1 behind safety gates.
- Why: validates One Core on native Mutter without inventing fragile multi-monitor window hiding before 0.1, while keeping the stock GNOME primary-only default truthful in core.
- Rejected: implementing tiler-owned multi-monitor workspace hiding in 0.1 or forcing users off stock `workspaces-only-on-primary = true`.
- Assumes / revisit if: native Mutter workspaces and `PrimaryOnly` satisfy 0.1 reliability and gaming safety; revisit tiler-owned multi-monitor workspaces post-0.1 once recovery/visibility gates are proven.
- Status: active, User 2026-12-02 (D5.2).

### GNOME process ID and Flatpak handling
- Decision: GNOME declares `FactName::ProcessId` in `unavailableFacts` (zero GNOME-specific core logic) because Wayland/Flatpak clients routinely report `pid == 0` or sandboxed PIDs. Pair this with a platform-neutral distinction in `tiler-core` between absent/sandboxed PID and unreadable PID so KDE and Linux Flatpak clients are never wrongly held.
- Why: preserves platform-neutral core classification without holding sandboxed Wayland/Flatpak windows or adding GNOME checks in `tiler-core`.
- Rejected: inferring process identity from heuristics or holding `pid == 0` windows.
- Assumes / revisit if: revisit only if Mutter exposes a trustworthy non-sandboxed process identity fact needed for own-process exclusion.
- Status: active, User 2026-12-02 (D5.3).

### GNOME shared broker, lock-screen resume and packaging
- Decision: GNOME shares the unified Linux binary (`omnitiler planner-service --host auto|kde|gnome`) backed by the host-neutral safe-Rust `crates/tiler-broker/` crate, parameterized by trusted compositor bus name (`org.gnome.Shell`), cached `NameOwnerChanged` same-UID auth, optional `inlineCommands` on `DescribeWorld` (1-RTT batched keypresses), and same-owner session resume across screen-lock `disable()`/`enable()` (zero `unlock-dialog` session mode, fully EGO-compliant). Ship `omnitiler-gnome` as part of the [Linux 4-package split](kde.md#native-effect-packaging-and-version-pin) (distro/Nix + unminified EGO `.zip`), with a thin ~150-LOC GTK4/Adwaita `prefs.js` launcher opening the unified [omnitiler-settings](settings.md#unified-settings-app-and-save-model) app; `disable()` restores reversible GSettings shortcut overrides automatically.
- Why: eliminates duplicate Linux daemon/settings machinery, avoids screen-lock `unlock-dialog` EGO rejection, and keeps GNOME first-class in `v0.1.0`.
- Rejected: a separate GNOME-only Rust daemon, a full GTK4/Adwaita reimplementation of Settings, or `unlock-dialog` extension permissions.
- Assumes / revisit if: Mutter/EGO review rules permit D-Bus communication to the user-session broker and `disable()` cleanly restores GSettings overrides; if EGO review lags tag `v0.1.0`, distro/Nix/GitHub artifacts ship day 1 and EGO goes live on approval.
- Status: active, User 2026-12-02 (D5.1, D6.1, D7.3, D8.1, D8.4).
