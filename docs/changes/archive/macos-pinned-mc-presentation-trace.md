# macOS pinned Mission Control presentation trace

Distinguish Mission Control remaining or reappearing from a current Desktop not being presented after a pinned selection. `--log trace` enables the diagnostic; the existing stage-timing switch is unchanged. The record format lives with the emitter.

The first target arrival from the select lane's existing SLS reads or the sampler starts a two-second diagnostic window. Each press has its own read-only sampler off the select lane. The sampler reuses one title-free CG inventory, checks the exact WindowManager owner around it, and filters presentation and shell windows by the target display. Production selection, dismissal, and arrival predicates remain unchanged.

Persistent or renewed target AX presence or onscreen WindowManager presentation supports the Mission Control hypothesis. Proven target arrival with both presentation probes absent and matching shell windows offscreen supports the Desktop hypothesis. Unreadable data, or shell windows with no exact match, is inconclusive. Native reads and pixels are not atomic; a user trace is still needed to determine the cause.

## Offline evidence

The locked macOS library suite passed (2,019 passed, three ignored), including the sampler deadline and evidence classification tests. Strict Clippy reported only the Windows `log_sink.rs` dead-code baseline and, when that lint was allowed, the macOS restart test type-complexity baseline. No native run was made; the physical blackout item remains open.
