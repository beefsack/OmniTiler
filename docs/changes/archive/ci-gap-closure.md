# CI gap closure

Add the missing offline checks to the existing jobs: Node script tests, module boundary, portable core, locked Linux Rust, frozen-fixture integrity, Windows PowerShell seams where verifiable, and the gaming protocol's G1-A static gate. No live verification or unrelated product changes.

Verify each added command on Linux and validate the workflow. Separate Windows seams only when offline Linux verification is unavailable. The existing Callgrind, native sanitizer and Rust format gates must remain in place.

G1-A will run as a ratchet: audit against the full protocol, reject new or stale baseline entries, and map every current violation to its removal item. Strict zero-baseline remains the 0.1 gate. Do not change production behavior in this work.

The hash manifest enumerates the four families named as frozen in the world contract (651 files). Their initial bytes match the restored immutable v4 baseline, `5a81e33a7729321f5639930b609758554a3beec8`; active families are not pinned.

PowerShell seam and mock recipes require Windows verification before being added to CI. Their shared paths use Windows separators, and the Linux tool environment does not include PowerShell.

The first locked workspace run exposed a broker facts-only test with a null `req` and a fullscreen suspension test with a null baseline `preview`. Both reproduced at `01c6a6cb` and after each of `2304d25`, `de5ff405`, `730e4313`, and `3f948939`; neither was introduced by those core commits. Strict Linux Clippy is blocked by the existing Windows log-sink `dead_code` item.

Repaired the two library test inputs without changing application code or test oracles: set required nullable `pointerActivity` and `warpSpent` on facts-only capture and `detachedSurface` on ordinary window rows. The locked workspace command then passed all 226 broker/library tests and stopped on four separate `focus_arrival` integration tests (no logical workspaces bound to the seeded native desktops), reproduced at `01c6a6cb`.

The module-boundary Nix check, `just check-portable`, locked tray build, `cargo fmt --all -- --check`, and `sha256sum --check --strict --quiet test-fixtures/frozen.sha256` passed. The portable scan retains checks for actual `extern "C"` declarations and `/proc/` paths while ignoring diagnostic text that quotes them.

G1-A now scans the declared production trees in Linux, Windows and macOS CI. The Linux audit passed with 23 occurrences in 13 exact baseline entries, all mapped to removal work in the backlog. Strict mode returned exit 1 as expected and remains the 0.1 gate. This is a lexical check, not a proof of runtime behavior or indirect calls.

The Node CI command passed all 211 tests, including 18 for G1-A. The workflow parsed with `yq`. Windows and macOS jobs were not executed locally.

The Windows offline seam recipes, pre-existing Rust failures, and baseline removals have separate backlog entries; the CI closure item is complete.