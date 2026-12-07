# GNOME

### GNOME support floor and Wayland scope
- Decision: Target GNOME Shell 48+ on Wayland only (48, 49, 50+) with a minimal `compat.ts` shim covering GNOME 48 vs 49/50 API differences. X11 GNOME sessions and GNOME < 48 are unsupported.
- Why: GNOME 48+ aligns with current LTS/rolling Linux targets and drops legacy X11/pre-48 extension compatibility drag while validating `tiler-core` on a fourth compositor before 0.1.
- Rejected: supporting GNOME 46/47 or X11 GNOME sessions.
- Assumes / revisit if: GNOME 48+ Wayland remains the active shipping target; revisit `compat.ts` when GNOME drops an older API or ships a new major release.
- Status: active, User 2026-12-02 (D5.4).

### GNOME workspace strategy (0.1 vs post-0.1)
- Decision: Pre-0.1 and `v0.1.0` use native Mutter workspaces (`host_owned: true`). Map GNOME's `workspaces-only-on-primary = false` to `AllOutputs` (`shared`), and add platform-neutral `NativeSelectorScope::PrimaryOnly` in core/contract for stock `workspaces-only-on-primary = true` (re-handshaking when the setting changes). Coexist truthfully with stock `org.gnome.mutter dynamic-workspaces = true` (never force `dynamic-workspaces = false`; liveness-guard `Meta.Workspace` accesses and report Mutter-pruned workspaces via normal `host_owned: true` convergence) (G4). Defer tiler-owned multi-monitor workspaces (`host_owned: false`) to post-0.1 behind safety gates.
- Why: validates One Core on native Mutter without inventing fragile multi-monitor window hiding before 0.1, while keeping stock GNOME primary-only and dynamic-workspaces defaults truthful in core with minimal OS-settings churn.
- Rejected: implementing tiler-owned multi-monitor workspace hiding in 0.1, forcing users off stock `workspaces-only-on-primary = true`, or overriding `dynamic-workspaces = false`.
- Assumes / revisit if: native Mutter workspaces and `PrimaryOnly` satisfy 0.1 reliability and gaming safety; verify `WeakMap<Meta.Workspace, string>` wrapper stability live in M2; revisit tiler-owned multi-monitor workspaces post-0.1 once recovery/visibility gates are proven.
- Status: active, User 2026-12-02 (D5.2); dynamic-workspaces coexistence ratified User 2026-12-07 (G4).

### GNOME process ID and Flatpak handling
- Decision: GNOME declares `FactName::ProcessId` in `unavailableFacts` (zero GNOME-specific core logic) because Wayland/Flatpak clients routinely report `pid == 0` or sandboxed PIDs. Pair this with a platform-neutral distinction in `tiler-core` between absent/sandboxed PID and unreadable PID so KDE and Linux Flatpak clients are never wrongly held.
- Why: preserves platform-neutral core classification without holding sandboxed Wayland/Flatpak windows or adding GNOME checks in `tiler-core`.
- Rejected: inferring process identity from heuristics or holding `pid == 0` windows.
- Assumes / revisit if: revisit only if Mutter exposes a trustworthy non-sandboxed process identity fact needed for own-process exclusion.
- Status: active, User 2026-12-02 (D5.3).

### GNOME shared broker, lock-screen resume and packaging
- Decision: GNOME shares the unified Linux binary (`omnitiler planner-service --host auto|kde|gnome`) backed by the host-neutral safe-Rust `crates/tiler-broker/` crate, parameterized by trusted compositor bus name (`org.gnome.Shell`), cached `NameOwnerChanged` same-UID auth, and optional `inlineCommands` on `DescribeWorld` (1-RTT batched keypresses).
- Lock-screen resume and owner teardown (User 2026-12-07, G5): zero `unlock-dialog` session mode (EGO-compliant) and zero module-scope state surviving `disable()`. `extension.disable()` sends a `DiscoverWorld` lifecycle hint (`suspend-for-lock` when `Main.sessionMode.isLocked`, `reset` otherwise); `enable()` sends `DiscoverWorld(resume)` with current fixed capabilities (`nativeSelectorScope`, etc.), resuming only when the same `org.gnome.Shell` owner is in `suspend-for-lock` and fixed capabilities match (otherwise falling back to a fresh `handshake`). Any `NameOwnerChanged` loss/change of `org.gnome.Shell` immediately drops the retained engine/session (no retention timer).
- Settings, preimages, TS client and dev posture (User 2026-12-07, G1-G3, G6):
  - **Shared v4 TS client & runner (G1)**: Use `node --test` + `esbuild` + `typescript` (no Vitest) and extract protocol-pure v4 TS client modules from `kwin/src/` into a shared internal TS package (IIFE bundle for KWin, ESM bundle for GNOME).
  - **Shortcut vs window preimages (G2)**: `extension.disable()` never writes to foreign Mutter/Shell GSettings schemas directly; when `!Main.sessionMode.isLocked`, it calls a broker `RestoreShortcutPreimage` RPC backed by the shared safe-Rust `ShortcutPreimageLedger` in `crates/tiler-settings/` (minimal chord-level stripping, first-touch original capture, conditional restore; if disabled while the broker is down, `omnitiler restore` or Settings holds the durable ledger). Keep `crates/tiler-broker/src/native_preimage_store.rs` (`$XDG_RUNTIME_DIR`) separate and generalized for ephemeral per-window R12 recovery.
  - **GSettings single source of truth (G3)**: `org.gnome.shell.extensions.omnitiler` is the sole persisted settings store on GNOME (`schema_v2` is the shared in-memory typed model/defaults only); `linux_gnome.rs` resolves `--schemadir` (`OMNITILER_GNOME_SCHEMADIR` -> `$XDG_DATA_HOME/gnome-shell/extensions/omnitiler@omnitiler.com/schemas` -> `/usr/share/gnome-shell/extensions/omnitiler@omnitiler.com/schemas` -> system default).
  - **Lean dev env (G6)**: Keep `devenv.nix` lean for offline TS/schema/broker tests; run live M1-M4 fixture legs on a real GNOME 48+ Wayland session/host (`just dev-gnome` supporting live session plus optional host `--devkit`/`--nested`) and physical GNOME 48+ Wayland for Wave 4 Gaming G1-G4.
- Packaging: Ship `omnitiler-gnome` as part of the [Linux 4-package split](kde.md#native-effect-packaging-and-version-pin) (distro/Nix + unminified EGO `.zip` excluding `schemas/gschemas.compiled`), with a thin ~150-LOC GTK4/Adwaita `prefs.js` launcher opening the unified [omnitiler-settings](settings.md#unified-settings-app-and-save-model) app via `Gio.DesktopAppInfo`.
- Why: eliminates duplicate Linux daemon/settings/v4-TS machinery, avoids `unlock-dialog` and foreign-schema-write EGO friction, keeps manual disable/re-enable clean, and keeps GNOME first-class in `v0.1.0`.
- Rejected: a separate GNOME-only Rust daemon, a full GTK4/Adwaita reimplementation of Settings, `unlock-dialog` extension permissions, Vitest in `gnome/`, dual JSON v2 + GSettings persistence, or foreign GSettings fallback writers in TS.
- Assumes / revisit if: Mutter/EGO review rules permit D-Bus communication to the user-session broker; if EGO review lags tag `v0.1.0`, distro/Nix/GitHub artifacts ship day 1 and EGO goes live on approval.
- Status: active, User 2026-12-02 (D5.1, D6.1, D7.3, D8.1, D8.4); amended User 2026-12-07 (G1, G2, G3, G5, G6).
- Evidence: [GNOME implementation plan](../research/gnome-port/plan.md).
