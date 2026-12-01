# macOS Review 7 correctness

Keep fullscreen pager transitions stable, require a coherent capture before painting, and withhold stale foreground focus before mapping input actions. Keep the Mission Control diagnostic, but bound each sampler to a successful press and to the trace lifetime. Report first-size rejoin refusals without changing frame authority. The launch wrapper already forwards nonempty stage timing through both launch paths and has coverage for empty and nonempty values.

The shared unhomed Desktop-return proof was verified separately and is held for independent review, not included in the adapter changes. It requires complete inventory, withholds a surface on an intrinsically held peer, and checks each affected Shared output. This change does not alter frame convergence policy.

## Offline evidence

- Focused pager, stale-focus, sampler, and frame-diagnostic regressions passed. The locked macOS library suite reported 2,053 passed and 3 ignored.
- The mock-launch suite passed all 109 assertions, including unset, empty, and nonempty stage-timing arguments.
- The separate shared-core patch passed eight focused checks and all 2,907 locked core tests; the applied worktree contains only the adapter and documentation changes.
- Clippy stopped on the nine existing Windows `log_sink.rs` dead-code diagnostics before completing the macOS lint pass.
- No native desktop verification was performed. Keep the blackout diagnostic for the next authorized capture.
