# macOS product review 5

- Trace the single-display indicator route before changing it; fix only a reachable Dock payload refusal.
- Keep managed-send key event diagnostics to operation and lifecycle metadata.
- Adopt an exact redundant detached reply after topology revision changes without dispatch; keep stale and unproved candidates refused.
- Keep explicit same-display fullscreen-to-fullscreen selection allowed, with no fullscreen window writes. Prove exact native arrival, focus and teardown with a bounded fixture leg or provide a user procedure if the leg cannot stay small and reuse the validated fixture contract.
- Leave basic input eligibility, indicator flicker and unhomed return out of scope.

Verify each code fix with a failing-then-passing regression, then run locked macOS tests, strict all-target Clippy and a changed-file formatting delta check.

## Route and proof decisions

- A nonredundant single-display Desktop-to-Desktop indicator select does not qualify for the targeted keyboard swipe. Detached Away/Return takes a different, already-pinned branch. Use pinned Mission Control for the existing-Desktop indicator case if the classic payload is unavailable and separate Spaces is proven; leave other admissions unchanged.
- Use core's existing exact, sequence-keyed redundant marker in the in-process prepare callback. Do not infer redundancy from an empty reply and do not add a wire field.
- The signed fixture path records one detached surface/member and one fullscreen exit obligation. A two-surface leg needs a different registration and recovery contract; the direct transition uses a bounded user-run check instead. No automated native acceptance is claimed.

## Regression evidence

- H4: the published single-display pin reached the ordinary Desktop owner, but a click was neither a targeted keyboard select nor a trailing reuse. The regression first hit the classic macOS 27 payload refusal; with the fix it hit the intended pinned UUID fence before FFI, with zero gesture posts. The existing pinned Mission Control route now also serves a bound Desktop click when separate Spaces is proven and the classic payload is unavailable. The Dock select test filter passed all 49 tests. Source and offline evidence do not identify the route taken by a previously successful physical click.
- M2.1: the managed-send lifecycle line failed its exact-output regression because it included the raw chord. The corrected line reports the operation, event stage and timing only; HID delivery is unchanged.
- E4: an exact-current detached selection initially took the stale-anchor refusal after a revision bump. It now adopts the exact staged marker without a View, transfer or focus effect. A mismatched member remains refused.
- M5: the typed policy test admits two distinct, exact fullscreen SIDs on the pinned display. Arrival and focus through the keyboard and indicator, with no fullscreen window writes and with restoration, still require the user-run check.

## Integrated verification

- Locked package tests passed: 2,886 core tests and 2,132 macOS tests; 3 macOS tests were ignored and none failed.
- Strict all-target Clippy passed for core. The macOS package-scoped run reports only the pre-existing fixture-restart `type_complexity`; unscoped dependency linting also reports the existing Windows development-dependency dead code.
- No new formatting drift relative to the changed files' baseline; existing workspace formatting debt remains.
- Independent review found no wrong-target dispatch or false marker adoption. No new native leg was run.

## Remaining acceptance

Run the bounded same-display two-fullscreen procedure physically; the one-surface signed fixture cannot provide that evidence. This does not change the existing selection policy.
