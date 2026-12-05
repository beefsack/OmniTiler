# Verify the macOS adapter stub on hosted Windows

Confirm that `Build portable crates`, `Test portable crates`, and `Rust strict Clippy` in the Windows CI job build and exercise the non-macOS `tiler-macos` stub.

## Integration blocker

Windows CI stops before the portable-crate steps: [`Test live fixture` fails with E0599](https://github.com/beefsack/OmniTiler/actions/runs/47507103143) because `win-probe` still calls `HeldProcess::open_terminate`, removed in `f71768bf`. Verify the stub after that separate [Windows backlog item](../backlog.md) lands.
