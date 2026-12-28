# AGENTS.md

## Functional Specification

- Resolve behavioral ambiguities with a minimal discriminating action-sequence row in [docs/spec/reference-outcomes.md](docs/spec/reference-outcomes.md); leave unsupported outcomes TBD for later user testing.

## Reference Sources

- Reference WM and KWin sources are cloned as sibling directories of this
  repository. Search them locally at the pin cited by the docs with
  `git show <pin>:<path>` or `git grep <pattern> <pin>` instead
  of web-fetching source files. Web links remain fine as citations in records.
- Add a missing source clone as a sibling directory with full history.
- Before reading reference WM source to answer a behaviour question, check the
  [outcome matrix](docs/spec/reference-outcomes.md). Only read source for
  outcomes that are missing, TBD, or need re-checking at the current release.
- Record what you find in the matrix as part of the same piece of work, even if
  it doesn't change a decision. Read-only agents report it for the caller to add.
  See [Checking reference behaviour](docs/spec/reference-outcomes.md#checking-reference-behaviour).
- New reference-WM matrix findings use latest stable release tags and inline source-version labels; see [reference source policy](docs/decisions/reference-and-shortcuts.md#reference-outcome-authority). Existing pins remain historical; KWin's separate policy is unchanged.

## Live KWin/Plasma Testing

- Before any live KWin/Plasma testing, read and follow
  [docs/live-kwin-testing.md](docs/live-kwin-testing.md). It does not grant
  mutation authorization. Once authorized for a session or task, follow its
  [Testing Posture](docs/live-kwin-testing.md#testing-posture-user-2026-11-15)
  as the default: real desktop session, minimal gates, optimise for efficiency
  and effectiveness. Do not add nested KWin, audit or accounting gates it does
  not require.
- Agent live legs use live fixture windows as test subjects in the posture's isolated (default) or real-session mode; see the
  [fixture reference](crates/tiler-live-fixture/README.md) and the
  [KDE fixture-first rules](docs/live-kwin-testing.md#fixture-first-live-tests).

## Live Windows Testing

- Before any live Windows testing (input hooks, moving/hiding/restyling other
  windows, desktop overlays, forced-crash recovery probes, or registry/policy
  writes), read and follow [docs/live-windows-testing.md](docs/live-windows-testing.md).
  It does not grant mutation authorization.
- Agent live legs use the live fixture scoped fixture-only; see the
  [fixture reference](crates/tiler-live-fixture/README.md) and the
  [Windows fixture-first rules](docs/live-windows-testing.md#fixture-first-live-tests).

## Live macOS Testing

- Before any live macOS testing (AX control, event taps or hotkey
  interception, moving/hiding/restyling other windows, desktop overlays,
  native-Space moves or focus changes, TCC consent and reset flows, or
  forced-crash recovery probes), read and follow
  [docs/live-macos-testing.md](docs/live-macos-testing.md).
  It does not grant mutation authorization.
- Agent live legs use the live fixture's signed macOS bundle for fixture-only
  scoping; direct executable launch has no bundle identity. See the
  [fixture reference](crates/tiler-live-fixture/README.md) and the
  [macOS fixture-first rules](docs/live-macos-testing.md#fixture-first-live-tests).

## Live GNOME Testing

- Before any live GNOME testing, read and follow
  [docs/live-gnome-testing.md](docs/live-gnome-testing.md).
  It does not grant mutation authorization. Agent live legs use live fixture
  windows scoped fixture-only (`--scope-class OmniTilerTestWindow`); see the
  [fixture reference](crates/tiler-live-fixture/README.md).

## Local-System Information

- Never commit local paths or information about local machines (paths, host names, hardware/resource details); describe test conditions generically.

## Branches

- Work directly on `main`. Feature, port and WIP branches diverge from
  parallel platform work and cause merge conflicts, so create one only in
  exceptional circumstances and with explicit user approval.
- Work in the main checkout, one writer at a time. Don't create clones or
  worktrees of this repository without explicit user approval. Temporary
  exports for testing a commit are fine if the script deletes them when it
  finishes.

## Repository Records

- Principles, spec behavior, contract shape, and active decisions
  (`docs/decisions/*.md`) change only with explicit user approval, per
  [Project Records](docs/principles.md#project-records); do not alter
  normative obligations or amend active decisions under a status-only or
  implementation edit without approval.
- Never record session controls in repository files or commit messages: commit/push permissions, autonomous or supervised modes, agent/model roles and routing, concurrency and approval gates, user availability, or machine-specific resource limits. Record only the work, its evidence, and product decisions.
- Put reusable findings in point-of-use documentation or relevant code
  comments; do not create generic learnings files.
- Delete finished or superseded documents instead of archiving them, even when
  a skill or workflow says to archive (no `archive/` directories); Git is the
  only archive. Links to a decision or piece of work that no longer exists at
  `HEAD` use a GitHub permalink pinned to the relevant commit, per
  [Project Records](docs/principles.md#project-records).

## Dependency Management

- Linux: system and toolchain dependencies for this project are managed by
  `devenv.nix` (devenv + Nix). Do not install dependencies globally or
  ad hoc.
- When a new Linux system dependency is required, `devenv.nix` must be
  updated to add it.
- After `devenv.nix` is changed, advise the user to restart the session
  so the new dependencies are loaded into the environment. Do not assume
  the dependency is available until that has happened.
- Windows: native dependencies, their install commands and Rust policy
  (pre-1.0 track latest stable, revisit at 1.0) are listed in
  [docs/windows-dev-environment.md](docs/windows-dev-environment.md). Use
  only listed tools. A new Windows dependency is added to that list first,
  with user approval. The user performs installs; ask before installing
  anything. Never add Windows tools to `devenv.nix`.
- macOS: native dependencies and install routes are listed in
  [docs/macos-dev-environment.md](docs/macos-dev-environment.md), same
  user-owns-installs rule as Windows. Never add macOS tools to `devenv.nix`.
- Windows/macOS CLI and Rust tooling is declared in root `mise.toml` with
  OS-filtered entries (run from root: `mise trust`, `mise install`,
  `mise exec -- <cmd>`); manual OS prerequisites (Git, MSVC Build Tools +
  SDK, Xcode/CLT, host shell bootstrap) stay manual per the OS docs.
  Linux ignores `mise.toml` and stays on the `devenv.nix` route.
- Rust crate dependencies belong in `Cargo.toml`. `devenv.nix` and the
  Windows list are for system-level and toolchain dependencies only.
- For a new workspace crate, declare its notice-enabled targets or mark
  non-product crates in `[package.metadata.omnitiler]` as described in
  [third-party notices](docs/decisions/development.md#third-party-notices). Run
  `just check-third-party-notices`, `bash scripts/build-source-archive.test.sh`,
  and `node scripts/check-anti-cheat.mjs` before pushing.
  See [workspace crate pre-push checks](docs/macos-dev-environment.md#workspace-crate-pre-push-checks)
  for where to run each check when developing on macOS.
