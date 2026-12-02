# macOS adapter coverage in Linux CI

Restore offline Linux test and strict Clippy coverage for `tiler-macos`, following the [fixture Linux check](archive/macos-fixture-linux-check.md). Keep portable test assertions and the native macOS runtime, including audit identity and store ownership checks, unchanged. Native compilation and live validation are out of scope for this Linux change.

1. Make durable-intent fixtures use the owner of the actual Unix test files; separate native-only callers and helpers from portable test code using the existing target gates.
2. Remove the adapter's Linux CI exclusions. Keep only unrelated verified lint blockers out of the strict gate and track their removal in the backlog.
3. Verify the locked adapter tests, strict all-targets adapter Clippy, locked workspace tests and the parsed workflow commands in devenv.

The `tiler-windows` dev-dependency is also linted by the exact adapter Clippy gate. Its Windows-only routine log sink must be gated before restoring Linux workspace Clippy; keep the portable panic lane compiled and Windows verification tracked separately. No `just` recipe uses the macOS exclusion.

Review caught two macOS-only callers that Linux could not see: the native tile tap-edge tally and the macOS controller submit test helper. Both keep their macOS definitions and the portable tally test still builds on Linux. This was checked by source inspection, not by compiling for macOS.

The package library gate now passes all 1,983 runnable tests, including the 14 previously failing durable-intent cases. The prior run stopped there, so it did not reach the integration suite. The restored package gate exposed 34 integration failures (119 passed), mainly scripted worker settlement and runtime diagnostic expectations. Diagnose their shared portability boundary; keep the integration assertions and full Linux test gate.

The same integration break appears in macOS CI after `0286563c`, which implements [fresh facts for completed dispatch attempts](../porting/world-contract.md#raw-attempts-and-settlement). The older fakes either deliberately fail snapshots to own the entire observation stream or expect equal post-attempt facts to be deduplicated. Adapt them to publish fresh facts with attempted frames and preserve ordinary observation deduplication. Do not change the production pairing rule.

## Integration blocker

Two fixture approaches did not meet the current contract. A separate manual sequence namespace (`1 << 32`) avoids collisions but makes subsequent worker readbacks out of order at engine ingress and made the scoped fixtures flaky in parallel. Mailbox settlement alone does not prove that core saw the fresh facts. A single scripted owner stream avoids that defect, but `scoped_tile::deleted_space_retires_domain_and_reseeds` still holds both creation authorizations: the first app reports while its peer's inventory is stale under the appended topology, and an equal re-poll after the peer refreshes is deduplicated. Keep the two-output receipt and geometry oracles intact; a valid follow-up must establish what fresh host evidence drives the complete inventory and verify it through the owner lane.

The deletion test's fixture passes the same retained geometry, membership, focus and topology revision in both A publications; only its manual sequence argument differs, and the worker ingress assigns its own sequence. The fixture does not model any changed native fact after B refreshes. It does not establish whether macOS emits such a fact or whether deduplication blocks progress on a real host.

Linux strict Clippy has no exclusions. Linux tests run the adapter's library and integration suites separately from workspace tests. The single Cargo integration target combines both green and failing cases; libtest filters only the 34 known Linux failures. Native macOS CI remains unfiltered.

## Linux verification

All Cargo commands below ran in `devenv shell --impure --`:

- `cargo test --locked --workspace --exclude tiler-macos`: 4,566 passed.
- `cargo test --locked -p tiler-macos --lib`: 1,983 passed, 3 ignored.
- `cargo test --locked -p tiler-macos --test integration --` with the workflow's 34 case filters: 119 passed.
- `cargo clippy --locked -p tiler-macos --all-targets -- -D warnings`, workspace strict Clippy and `cargo fmt --all -- --check`: passed. The workflow parsed with `yq`.

Neither macOS nor Windows was compiled. Unfiltered package and workspace tests remain blocked by the integration failures above.
