# macOS Review 6 product correctness

Review 6 found gaps in indicator recovery, explicit chord targeting, and fullscreen focus/selection. Correct the product paths without changing the detached fullscreen harness, REQ-FOC-05, or the detached entry and teardown defects.

- Indicator: bound startup deferral to five seconds, repaint after a topology revert, hide an unreportable settled item, and present current unhomed fullscreen as active with no selection effect or unbound spare. After the deadline, paint unproven occupancy as unknown where coherent pager rows exist; otherwise stay hidden rather than invent rows.
- Focus and admission: give fullscreen precedence over composed maximize, support slotless fullscreen origins in every direction, and reject stale focus from the previous foreground application. Retry the input-admission topology after a transient type read failure even at the same snapshot revision.
- Selection: withhold uncertain unhomed facts, exclude closing and held lifetimes, and refuse when the live topology revision cannot be proved.
- Regressions belong at the shared engine, indicator controller, or affected macOS input/selection boundary. Correct the documented decisions and fixture references without expanding the harness.

Verify with the locked core/protocol and macOS library suites, KWin tests for shared changes, strict Clippy against the existing baseline, and formatting of changed Rust hunks. Native behavior remains subject to the existing physical checks.

The foreground fence relies on already-published app identity and does not infer new window focus. The same-revision retry covers the admission store; runtime domain derivation performs its own type reads and remains keyed to topology change.

The first offline gate exposed two distinctions the regressions now check: an exception's stored placeholder flags are not its observed fullscreen and float state, and a window held solely for lack of a detached Home can still prove its Space. Only an intrinsic fact hold disqualifies it from proving that slot; neither hold authorizes a window effect.

The cross-output matcher permits the mismatch between the born-fullscreen origin's retained placeholder and its observed non-floating state only for that focus origin. Move, send, and other layout validators keep their original contract.

## Verification

- Locked core/protocol tests and macOS library tests passed.
- KWin tests passed in offline verification.
- Strict Clippy reported the existing Windows `log_sink.rs` errors. Allowing that lint for the macOS dependency exposed only the existing restart test type-complexity error.
- No fixture, signed or desktop test was run.

## Follow-through

Keep the physical Part D indicator, startup flicker, vertical fullscreen focus, and chord-admission checks open.
