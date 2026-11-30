# macOS harness review 5

Close the Finder desktop authentication, detached-away trailing recovery, owned Space residue and receipt lifecycle, and launch/stop bookkeeping findings. Execute the existing decision to remove the float reply hold and its diagnostic arm without changing product float behavior.

Scope is the live harness and removal of the diagnostic runtime hook. Product selection routing, swipe fixture size, and remaining documentation reconciliation are out of scope. Teardown must remain exact-owner-only; the product must never write a fullscreen window.

Acceptance: reproduce each defect offline where possible and prove the resulting safety invariant in targeted regressions. Cover both trailing detours, every unremoved Space, interrupted and normal receipt finalization, and final product outcome readback. Verify locked macOS tests, strict all-target Clippy against the existing fixture restart diagnostic, and no new formatting drift. Use native fixture runs only if they add evidence beyond the deterministic tests.

Recovery has two distinct baselines. Successful retirement retains the staged
layout long enough for the fixture's post-exit proof; ordinary teardown then
restores the pre-leg currents. A fallback with a lingering surface must prove
the pre-leg currents before it hands off, including the sibling display. The
staged sibling source does not satisfy that fallback proof.

The product stop poll must preserve the graceful deadline if the terminal
body appears while the process is still alive. Only exit ends the poll
early. A final read after exit settles the publish race.

Independent review found that the post-request exit also needed the pinned
retirement proof before the sibling restore and full proof. It also confirmed
that the fixture-only swipe skips product launch; only actual product launch
paths resolve a product bundle. Fixture signer preflight remains universal.

## Outcome

- Finder file windows at layer zero fail ownership even when offscreen.
  Both regressions reproduced; the 19-test recovery filter then passed.
- Detached recovery distinguishes the actual home member, a windowless
  trailing target, and the pre-leg sibling current. The focused detached
  filter passed 31 tests; the route was independently reviewed. Native
  Mission Control and fullscreen transition evidence was not collected.
- Five live-leg regression tests reproduced missing SID residue, premature
  receipt removal, or the exit-time terminal evidence race, then passed.
  The live-leg filter passed 53 tests.
- The diagnostic float hold and its arm are removed. The retired arm
  refuses, normal float tests pass, and the fixture signer is checked before
  setup. Fixture-only swipe does not require a product bundle.
- Final locked macOS package tests: 2,128 passed, 3 ignored, 0 failed.
  Strict scoped Clippy has one pre-existing `type_complexity` diagnostic
  and none from this change. Workspace formatting has 592 outstanding
  entries (599 before this change), with no new drift in changed files.

The existing conservative receipt hold still applies if native retirement
cannot be positively proved, including a surface that disappears only after
fallback has moved the pinned current away from home.

For a new signed detached regression, use the [consolidated `detached-fullscreen` procedure](../../live-macos-testing.md#detached-fullscreen-regression).
