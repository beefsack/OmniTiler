# macOS fixture Linux check

Restore locked Linux workspace checking by guarding native fixture code at the existing platform boundary. Keep portable fixture logic and tests available and preserve macOS behavior. Do not change restart semantics or address unrelated Linux workspace test or lint failures.

First isolate the native imports and consumers; then verify locked Linux workspace check, strict all-targets `tiler-macos` Clippy, and `tiler-macos` tests in devenv. Use the package results to decide which Linux CI exclusions can be removed. Check the macOS target only if the toolchain already supports it without installation.

## Outcome

Guarded the macOS-only fixture imports and their live consumers with the crate's existing target gates. Kept pure frame, zoom, and restart checks buildable on Linux and moved the pure tile snapshot helpers outside the native module so their existing test still runs. No macOS behavior or test assertions changed.

- `devenv shell --impure -- cargo check --locked --workspace` passed. Linux CI now runs it without exclusions; the workflow was parsed with `yq` to verify the command and the retained exclusions.
- `devenv shell --impure -- cargo fmt --all -- --check` passed.
- `devenv shell --impure -- cargo test --locked -p tiler-macos` compiled and ran the library suite: 1,969 passed, 14 failed, 3 ignored. The failures were in `intent_store` (6), `runtime_thread::trailing_join_tests` (2), and `world_dispatch` (6); the test intent-store helper falls back to UID 0 when the macOS audit identity is unavailable, so ownership verification can fail on Linux. The failed library suite stopped Cargo before integration tests. Keep the Linux test exclusion.
- `devenv shell --impure -- cargo clippy --locked -p tiler-macos --all-targets -- -D warnings` stopped on 211 `dead_code` diagnostics and `clippy::needless_return` in `fixture_leg.rs`. Keep the Linux Clippy exclusion.
- No macOS cross-check: neither Darwin Rust standard library target was installed. No live run.

The test and Clippy exclusions are tracked as separate follow-up work.
