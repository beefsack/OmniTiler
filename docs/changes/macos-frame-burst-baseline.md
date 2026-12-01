# macOS fixture frame-burst baseline

## Goal and acceptance

Capture a failing fixture-only baseline for macOS tiled-frame supersession. Exercise batched spawn/close/resize traffic across two outputs and a separate guarded directional move burst. Run both without per-action completion waits, at zero and short fixed dispatch gaps. Compare repeated native geometry with product tile targets and account for bounce, overlap, settlement, later-leg fences and stale replies.

## Approach

Reuse the signed fixture controller’s owned-Desktop setup, exact bundle allowlist, identity checks and verified teardown. Socket actions are pipelined on one authenticated connection; chord actions use the guarded driver. Sample geometry independently of dispatch and bound post-burst observation to five seconds. Preserve trace and native samples for repeat comparison. Do not change product scheduling, shared core, fullscreen, or product workspace behavior.

Verify the diagnostic paths offline before native execution. Stop if isolation, presentation, or restoration cannot be proved.

## Verification

The original burst harness passed five targeted tests and the locked macOS
library suite (2,032 passed, three ignored). The signed fixture was built
and verified.

Setup and teardown previously proved logical current Spaces without proving
that the shell had presented them. Both burst arms now require affirmative
onscreen wallpaper on every exactly joined display before product launch
and again before clearing the teardown receipt. The checks report Finder
desktop and menu-bar states as supporting evidence. Five presentation
tests cover absent, offscreen and unreadable evidence, lock state and
ambiguous display joins; the runner also rejects a missing proof.

The signed product built and verified. Signed preflight proved Accessibility
trust and an unlocked session. The default socket leg stopped at post-setup
before starting the product: wallpaper was reported offscreen on both
displays, while the Finder desktop and menu bars were reported onscreen.
This is a presentation-proof refusal, not an observation of a black display.
The pre-setup baseline had both wallpaper and Finder desktop onscreen on
both displays. The independent Desktop-selection trace also reported
wallpaper offscreen in 22 of 57 samples, with Finder and menu bar always
onscreen and no reported blackout.
Teardown restored both current Spaces, proved wallpaper onscreen on both
displays, and reaped the awake companion. It reported no owned residue and
four benign offscreen-window churn records. The controller kept its receipts
because setup had failed.

No burst dispatched, so there is no frame-convergence baseline. Do not run
the chord or wider legs against this receipt. Compare presentation by
display and shell role against pre-setup, not just wallpaper. A candidate
post-setup proof is an onscreen desktop surface (wallpaper or Finder
desktop), with independent proof that Mission Control is closed. Require
restoration to preserve the original shell presentation and validate the
setup predicate against the observed healthy and Dock-only cases before
another live run.

Strict Clippy stopped on nine existing Windows dead-code diagnostics and
two macOS harness diagnostics, both addressed after the run. The existing
restart-test complexity diagnostic was not reached.
