# Return from unhomed fullscreen to the existing Desktop

## Scope and acceptance

A two-display dev trace, 2026-12-01, shows an enabled Desktop 1 click refused without native actuation while the same output's unhomed fullscreen slot is physically current. Desktop 2 succeeds from that state. Reproduce the exact selection and the numbered chord offline before changing routing. An explicit choice of the already-logical Desktop must select its exact existing binding from a proved fullscreen source through pinned Mission Control, with no invented Home or logical current and no write to the fullscreen window. Preserve unknown-source refusal and the exact indicator-claim check.

The completion-observed log must retain the submitted action and route even for fullscreen slot claims with no operation ID. No detached fixture or live harness changes.

The frozen detached fixture reads operation-correlated observation records. Preserve those byte-for-byte; only the operation-less pinned fullscreen observation uses its submitted labels.

## Cause and approach

Both inputs reproduced with Desktop 1 still logical and the unhomed native Space physically current. Core accepted the commands but its same-logical selection branch emitted no View flight: it recognized neither a native Desktop current nor a grounded detached destination. The adapter consequently bound neither an output nor a target; the grouped indicator refused correctly.

Keep exact-id and numbered resolution in core. When a capability-enabled selection already names the logical Desktop, and no detached destination supersedes it, retain an ordinary View flight only for a fresh unhomed source and a live existing Desktop binding. Keep the native source fence, exact display/claim checks and pinned Mission Control path unchanged.

## Verification

Reproduce both entry points in the offline core-to-adapter path, then verify the exact pinned claim and retained refusal gates. Run locked core/protocol and macOS library tests, KWin offline tests if core changes, strict Clippy against its baseline, and check formatting in touched hunks. Physical arrival remains a separate user check.

The indicator and numbered regressions went red under the original planner with an `op-1` claim but no target, native binding or source baseline. Both went green with the planner change. They now prove the exact grouped or keyboard display pin and the detached-to-Desktop route with typed pre/post evidence; no focus request or fullscreen Home is created.

Locked core/protocol passed (3,305); locked macOS library passed (2,014, three ignored), including the fullscreen-label regression and all 41 frozen detached fixture/oracle unit tests. KWin passed (1,485, one skipped). Strict Clippy reported only the nine existing Windows `dead_code` findings and, with dead code allowed, the existing macOS restart test `type_complexity`. No rustfmt changes intersect the follow-up hunks.

Physical check: with `⛶` current over logical Desktop 1, click Desktop 1; re-enter `⛶` and press the numbered 1 chord. Each should return to the same Desktop without affecting the other display or exiting the app's fullscreen mode.
