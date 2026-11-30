# Fullscreen directional focus and macOS command ingress

Close REQ-FOC-07 for vertical adjacent-output focus and the macOS pre-core window-state gating gap. Preserve the fullscreen origin, directional skip over local siblings, existing destination selection, and native effect safety. The detached-entry occupancy transient and unrelated fixture/backend work are out of scope.

1. Extend shared fullscreen-origin focus through the existing four-direction overlay route. Add a core discriminator with local siblings, vertical crossing, no-adjacent retention, and unchanged horizontal behavior for tiled and floating fullscreen and composed-maximized floats. Assert that navigation never writes the origin.
2. Use one macOS admission gate for every armed explicit chord: keep live session, foreground scope and identity, cache freshness, and readable typed current topology. AX publisher availability, focus, show state and membership do not enter this verdict; observation and native effect proofs remain unchanged. Add ingress-to-core regressions for empty-Space tiling, absent/lagging focus, fullscreen directional focus, mechanical refusal, and refusal to actuate an unattested target after admission.
3. Run locked core/macOS tests, strict all-target Clippy against the recorded baseline, and changed-file formatting checks. Independently review the diff before the signed fixture proof. Require independent native focus readback, zero fullscreen-member writes, exact restoration and a cleared receipt; report unsupported native legs separately.
4. Keep `detached-focus-stay` as a permanent regression arm. It composes the existing main-display setup, signed posting, owned recovery and EOF audit, with no product fault injection.

The ingress change does not amend the empty execution-subject rule: macOS directional input still uses `CurrentFocus`. With no resolvable subject, core reports `focus-unknown`; the separate originless REQ-FOC-05 route is not part of this change.

The core regression matrix reproduced four misses (Up and Down from each tiled and floating fullscreen origin); Left/Right, no-adjacent retention, and the composed-float controls already passed. World dispatch and both layout-pair direction checks had to permit fullscreen for the same route. The targeted core matrix then passed 10/10 with no origin frame/state/transfer authority; composed controls still passed in all four directions.

The admission fences were checked with targeted mutations. A fresh cached grant alone let the dequeued hit through after the SLPS foreground changed; restoring the fresh PID bind made the same test pass. Skipping an absent current row incorrectly returned a known empty set; requiring the row restored the unknown result and the regression passed. The controls retain authorization when the exact fresh foreground still agrees and accept a typed all-fullscreen context.

The real-core adapter fixtures exercise Ctrl+Y on a known empty Desktop and Ctrl+K/J from a fullscreen origin to the vertically adjacent output. The crossing reply grants focus to the other output but no frame, state, or transfer operation for the origin. For absent or lagging AX focus, the same dispatch path reports the typed `FocusUnknown` refusal without creating a subject. In a separate native consumption fixture, a genuine reply is minted with a live target; removing only the target identity after minting stages `NotCalled(IdentityStale)` without issuing a focus setter, distinct from an earlier core scope refusal.

The existing signed post route requires a selected owned fixture window and refuses to target another app. It cannot prove either a windowless, in-scope Ctrl+Y press or the foreign-foreground negative contrast without changing the fixture contract. Keep those as physical checks, along with actual vertical crossing on vertically adjacent displays.

## Offline gates

- Locked package tests: **2,900 core and 2,157 macOS passed**, 0 failed; 3 macOS tests ignored (5,057 passed total in 26 suites).
- Strict locked all-target Clippy showed the nine pre-existing Windows dependency `dead_code` errors. Reaching the macOS test target with only that lint allowed exposed exactly the existing `fixture_restart/tests.rs:819` `type_complexity` error. No new diagnostics after lint cleanup.
- None of the 26 checked Rust files introduced new formatting drift relative to their baselines.

## Signed fixture evidence — stay passed; leg failed restoration

Both bundles passed signature and designated-requirement verification. The signed preflight showed an unlocked session, inactive Secure Input, AX trust and event-post access. Executable SHA-256:

- Product: `453fe1923ea778c29480aeb0a12ef7d129b27f2115a37e376729575f65e0c562`
- Fixture: `71a6cd0d7bc1d4307f9490a1fce8e035bb19c65c50fa9a2c11ad1c1fe2dda642`

The main output had no vertical neighbor. Both signed synthetic segments passed: Ctrl+K/Up at stderr bytes `24150..27524` (request 6, observation 14), then Ctrl+J/Down at `27524..30901` (request 7, observation 15). Each joined the exact foreground subject to `internal=unchanged` and one `envelope-absent` focus route, not just a successful transport reply. The SLPS/direct AX focus and CG ownership matched fixture PID 60615, window 14719 before and after each chord. Native membership stayed `[523]` and CG bounds stayed `(0, 0, 2240, 1260)` in points. The byte audit `14954..32468` reached clean product EOF, with zero member write records and zero worker failures.

The post-quiesce windowed request was refused before posting because the fixture's bundle identity was unreadable at the fresh proof. The same process later matched its registered executable and launch identity during shutdown; why the earlier read was empty is unproved. The bounded fallback did not prove windowed retirement. Teardown later retired the owned surface, reaped the owned processes, restored the pointer, verified Mission Control was closed, and reported no owned residue. The final native comparison matched the exact ordered Space rows and original currents. It did not prove full restoration: nine protected windows with unchanged bounds and layer no longer read as onscreen. That visibility change is not known to be benign. No unrelated windows were adjusted. The failed receipt and its diagnostic residue remain, and the leg was not retried. This run is not end-to-end native acceptance.

Independent review confirmed fail-closed command admission and unchanged target fences. The initial harness treated the healthy absent-focus envelope as a request and could mistake a core command refusal for a stay. The signed proof required the exact joined direction, refusal and absent-focus envelope; the failed teardown was not relaxed.

Keep `detached-focus-stay` as a permanent arm, not a one-shot probe. Sharing the measurement context between the detached selection and stay paths keeps the addition to about 250 non-test lines including wiring. The signed run preceded that wiring-only consolidation; the stay oracle and restoration checks are unchanged.
