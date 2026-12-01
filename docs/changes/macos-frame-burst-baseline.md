# macOS fixture frame-burst baseline

## Goal and acceptance

Capture a failing fixture-only baseline for macOS tiled-frame supersession. Exercise batched spawn/close/resize traffic across two outputs and a separate guarded directional move burst. Run both without per-action completion waits, at zero and short fixed dispatch gaps. Compare repeated native geometry with product tile targets and account for bounce, overlap, settlement, later-leg fences and stale replies.

## Approach

Reuse the signed fixture controller’s owned-Desktop setup, exact bundle allowlist, identity checks and verified teardown. Socket actions are pipelined on one authenticated connection; chord actions use the guarded driver. Sample geometry independently of dispatch and bound post-burst observation to five seconds. Preserve trace and native samples for repeat comparison. Do not change product scheduling, shared core, fullscreen, or product workspace behavior.

Verify the diagnostic paths offline before native execution. Stop if isolation, presentation, or restoration cannot be proved.

## Handoff

Both bounded controller arms and the native sampling path are implemented.
Five selected burst tests and the locked macOS library suite (2,032 passed,
three ignored) passed. A signed fixture was built and verified, but the
native legs were not run. The failing baseline is still open: close the
live-safety review, run Clippy, and build and verify the signed product.
Then run the socket arm before the chord arm using the live-macOS testing guide.
