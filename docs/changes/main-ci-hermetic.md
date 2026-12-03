# Restore hermetic main CI

Make the Linux-hosted CI jobs and the portable Windows gates pass without weakening test coverage. Report native macOS failures without changing that job or its fixtures. Windows-only failures need runner evidence; do not add Windows tools to the Linux environment.

- Reproduce the Rust and KWin private-bus failures with CI-equivalent commands and fix the bus fixture or its prerequisites.
- Reproduce the headless shell failure and fix the failed test or build prerequisite without changing native effect behavior.
- Reproduce stable Clippy on portable crates, repair verified lints, and confirm the unfiltered macOS adapter tests execute on Windows.

Use the failed CI log as the baseline and targeted local checks for each fix. Confirm `rust`, `kwin`, `shell`, `notices`, `licenses`, `native` and `windows` on the final main run, and compare `macos` failure cases against the baseline. Existing Linux macOS adapter integration exclusions are outside this change.

## Accepted evidence

- Shell: run `47076575501` failed the owned and preloaded `just dev` cycles because the fixture left the shared planner identity helper reading real `/proc`. An isolated `devenv shell --impure` run reproduced `PASS=202 FAIL=2`; staging the sourced helper with the existing proc-root substitution yielded `PASS=204 FAIL=0` (`7c15e6fc`). The archive suite's earlier `npm run build failed` message is an intentional failure case.
- Windows baseline: run `46936997674` stopped at live-fixture strict Clippy in four portable bool guards, before the portable test step. The portable-crate Clippy command on Rust 1.100.1 reproduced the same four diagnostics on Linux, then exposed two more in test targets. The all-targets portable check and workspace formatting pass after `98aad4d2`. The live fixture does not pull in the same dependencies on Linux.
- macOS comparison: `46936997674` and `47076575501` show the same 35 failed integration cases (118 passed). `47078752815` shows the same set except that `focus_gaps_trace::native_focus_walk_retains_at_edge_per_tier1` passed (119 passed, 34 failed).
- Shell follow-on: `47081759574` confirms the native-effect suite passed and exposed the 6.6 API guard. The guard had stale audited symbols and mistook the report key `slots` for a workspace slot command. After `4ac5aecc`, the guard and all later shell suites passed under the headless workflow environment. The new negative case still rejects unaudited workspace commands.
- KWin: with fresh Cargo sources, the workflow's original setup leaves `broker_world_eval` unable to resolve `async-broadcast` offline. With both examples built (`df2f74b5`), the full Node command passed 1,495 tests with one pre-existing conditional native-helper skip.
- Windows follow-on: `47082503639` passed live-fixture strict Clippy, then failed to build `tiler-macos` because its durable store unconditionally uses Unix file-owner, permission, and open-flag APIs. The unfiltered test step was not reached. Narrow gating reaches the runtime's storage fields and mixed portable test fixtures; no security checks or workflow coverage were changed.
- Rust: `46936997674` reports seven private-bus panics. On Ubuntu 26.04 the Nix daemon reports `Failed to open "/etc/dbus-1/session.conf"` with its implicit config; the shared fixture uses the config packaged with the executable instead. The same workspace configuration already provides D-Bus; no added system packages.
- Another macOS run (`47082503639`) stopped before integration at `live_leg::tests::ls_product_stop_uses_terminal_evidence_and_unblocks_repeat_begin` because the repeat begin still saw the previous baseline lock.
- Ubuntu parity after consolidation: 17 of 17 planner/tray private-bus tests passed with the Nix daemon and no `/etc/dbus-1/session.conf`. Removing the daemon from `PATH` makes the tray test fail, rather than pass without running.
- On `47083275114`, GitHub confirmed both `kwin` and `shell` passed. `windows` continues to need the [macOS-owned repair](../backlog.md#wave-0-stop-the-bleeding-p0s-cisafety--signing-kickoff).
