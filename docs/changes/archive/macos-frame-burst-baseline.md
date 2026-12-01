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

Logical current Space is not proof of shell presentation. The first
version checked every exactly joined display for onscreen wallpaper
before product launch and again before clearing the teardown receipt.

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

No burst dispatched in that attempt. The presentation reader inventories
current CG windows for each checkpoint and does not use pre-setup
wallpaper window IDs. The archived receipts document a diagnosed false
refusal: an offscreen wallpaper reading alone could not distinguish a
presented Desktop from the earlier Dock-only blackout. The old attempt
proved restoration; preserve its evidence when archiving the receipts.

The revised setup proof requires Mission Control closed, an onscreen
wallpaper or Finder desktop on each exactly joined display, and menu bars
that were onscreen at the preimage still onscreen. Teardown requires each
original onscreen surface to present again, with the same Mission Control
and desktop-surface checks. Unreadable evidence refuses at either boundary.

Strict Clippy stopped on nine existing Windows dead-code diagnostics and
two macOS harness diagnostics, both addressed after the run. The existing
restart-test complexity diagnostic was not reached.

## First run with the corrected presentation gate

Independent review and six focused presentation tests passed. The signed
fixture and product built and verified; signed preflight again proved
Accessibility trust and an unlocked session.

The default socket leg passed setup presentation, started the fixture-only
product with input off, and dispatched the six-window zero-gap opening
burst. The native placement proof then stopped the leg: three windows
expected on the secondary owned Desktop were joined to the main owned
Desktop instead. The display/SID pairs stayed current and identity-fenced;
the refusal came from fresh CG/SLS membership, not a product reply. The
spawn request supplies a position, not membership. The receipt lacks
pre-product placement evidence, so it cannot distinguish creation-time
placement from subsequent frame actuation. No churn, 25 ms, chord or
wider burst ran.

The retained startup trace shows six exact setter readbacks,
`position_fence=none` and `size_fence=none` six times each, no partials,
and no stale-observation replies. The completed native sampler was dropped
when placement refused, so terminal geometry, settle times and bounce are
unmeasured. This is not a failing frame-convergence baseline.

Teardown restored both original current Desktops and all three shell
surfaces on both displays with Mission Control closed. The product and
awake companion were reaped, with no owned residue and four benign
offscreen-window churn records. The controller retained both receipts.

The locked fixture package passed 124 tests; the locked macOS package
passed 2,191 with three ignored. Clippy exited 101 on nine existing
Windows dead-code diagnostics and did not reach the existing macOS
restart-test complexity diagnostic.

Before another socket leg, prove guarded fixture placement with one
calibration window per joined owned Desktop without the product, record
geometry and membership, and close the calibrations. Preserve the
successful setup gate and completed startup sampler if a later stage
refuses. Keep the measured bursts pipelined and their expected membership
bound to the owned display/SID mapping. If only the measured two-display
placement still refuses and teardown is proved, use the explicit main-only
socket variant. It retains the per-app supersession stimulus while
testing one declared owned Desktop rather than silently accepting drift.

The guarded calibration passed on both owned Desktops and both calibration
windows closed before product launch. The post-setup receipt proved
Mission Control closed, Finder desktop and menu bar onscreen on both
displays, and wallpaper offscreen on both. The next position-only opening
burst still placed all six measured windows on the main owned Desktop;
three had been declared for the secondary Desktop. The guard refused
before churn, retained the native startup sampler and exact membership
ledger, and proved clean restoration again. This is a two-display
fixture stimulus limitation, not a failed presentation gate.

The sampled opening phase did converge to the targets the product issued
on the main display: six frame sets, all fences `none`, no partial or
stale reply, no off-target, overlap, unsettled window or target bounce in
320 samples, and exact settlement 636 ms after the last fixture reply.
This does not validate two-display convergence.

## Failing live baseline

The declared main-only socket arm completed both cadences with exact
owned-Desktop membership and clean teardown. The guarded directional
arm completed both 24-chord series, independently proved restoration,
and reconciled all 48 dispatches. Its wrapper exited nonzero because
the controller emitted a single owned-fixture focus trace to stderr;
the completed JSON, product exit report, and cleared receipt establish
what actually ran. No wider arm was needed.

Fence counts cover the burst through observation. “Settle” is the first
confirmed repeat in the terminal stable suffix, timed from the last
fixture reply (socket) or last post (chord). A dash means the final
frames were not all exact within five seconds. Bounce counts are sampled
departures after reaching the terminal target, including during dispatch.

| Burst | Frame sets | Position fence | Final size fence | Partials | Stale replies | Off-target / overlaps / unsettled | Exact settle | Bounce |
| --- | ---: | --- | --- | ---: | ---: | --- | ---: | ---: |
| Main-only socket, 0 ms startup | 6 | 6 none | 6 none | 0 | 0 | 0 / 0 / 0 | 560 ms | 0 |
| Main-only socket, 0 ms churn | 6 | 6 none | 6 none | 0 | 0 | 0 / 0 / 0 | 427 ms | 12 |
| Main-only socket, 25 ms startup | 6 | 6 none | 6 none | 0 | 0 | 0 / 0 / 0 | 682 ms | 0 |
| Main-only socket, 25 ms churn | 14 | 14 none | 14 none | 0 | 0 | 1 / 0 / 0 | — | 13 |
| Directional, 0 ms | 15 | 11 superseded, 4 none | 13 superseded, 2 none | 13 | 1 | 1 / 1 / 0 | — | 1 |
| Directional, 25 ms | 16 | 12 superseded, 4 none | 12 superseded, 4 none | 12 | 1 | 0 / 0 / 0 | 121 ms | 4 |

The directional arm reproduced later-leg `frame-superseded` with
identical requested targets on repeated attempts. At zero gap, eight
partial writes were off target; a stable mispositioned tile still
overlapped its neighbor at the end of observation. At 25 ms, six
partial writes were off target, but all windows ultimately converged.
The zero-gap series took 590 ms with normal guard overhead; the 25 ms
series took 1,324 ms. The main-only socket run did not reproduce the
fence; its 25 ms churn instead left one externally resized window
stably undersized with no later setter in the trace. Its stable suffix
began 342 ms after the last reply; the directional zero-gap suffix began
704 ms after the last post. Stable does not mean converged.

Both completed arms proved Mission Control closed and restored both
current Desktops and each baseline shell surface. The product and
awake companion were reaped; no blocking receipts or owned residue
remained. Preserve the trace and native samples for the after-fix
comparison, especially the zero-gap directional series.

The calibrated harness passed 224 focused fixture tests and the locked
macOS suite (2,193 passed, three ignored). The signed product and fixture
were rebuilt and verified before the live sequence.
The final receipt-only change also passed the targeted failed-finish
regression: a proved setup checkpoint survives in the retained receipt
without being counted as residue.
