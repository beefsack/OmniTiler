# Windows jank and G3 timing

Track 2C removes blocking or periodic work from Windows actuation and input; it also makes bare keyboard callback cost measurable without identifying keys. This is an adapter change, not a new shortcut, host contract or gaming policy.

- G3: one trace-only, keyless duration distribution for all keyboard-hook callbacks; preserve existing privacy filters and verify the summary can evaluate the G3 thresholds without changing hook behavior or waking the owner for diagnostics.
- Chord lookup: flatten arm/polarity into exact modifier/key dispatch without changing approved chords, one-shot/repeat or release decisions.
- Drag: replace the 100 ms owner deadline with existing event-driven motion and verify progress without periodic wakeups or stale gesture application.
- Geometry: issue independent frame changes with `SWP_ASYNCWINDOWPOS` and settle through `EVENT_OBJECT_LOCATIONCHANGE` plus fresh native observations, not post success.
- Visibility: durably persist workspace recovery obligations as batches before hides and retire them only on positive proof; do not block owner progress on visibility polling.
- Commands: preserve press order through prepared core FIFO ingress and apply the latest world, preserving each command's proof and outcome.

Timing and chord lookup share input code and land in that order. Drag, visibility, frames and command ingress can be investigated separately; agree on existing report/wake interfaces before they integrate. No new lifecycle tracking, timer, contract or behavior without a settled choice. Protect scoped/fullscreen windows and preserve app-specific failure/recovery behavior on every path.

## Windows press-order FIFO — pending decision

[Ordered core commands](../decisions/commands.md#ordered-core-commands-and-latest-world-application) requires press order and independence from native application. Today [`run_loop_intake.rs`](../../crates/tiler-windows/src/tiling_sys/run_loop_intake.rs) partitions the hook FIFO into six buckets; [`run_loop_tick.rs`](../../crates/tiler-windows/src/tiling_sys/run_loop_tick.rs) dispatches those lanes in category order. [`world_sequencer.rs`](../../crates/tiler-windows/src/tiling_sys/world_sequencer.rs) sends one inline command and an empty queued slice. The existing checked prepared ingress in [`tiler-protocol`](../../crates/tiler-protocol/src/world_admission.rs) already accepts queued typed commands; no new ingress or protocol shape is needed to file a batch.

Three cases disambiguate choices:

- With A, B and C arranged left to right, two Right presses stamped on A currently can advance to C: Windows permits continuation only after proving an owned native focus advance ([`resolve_origin`](../../crates/tiler-windows/src/snapkey/queue.rs), [`keyboard_directional.rs`](../../crates/tiler-windows/src/tiling_sys/keyboard_directional.rs)). Preparing both as explicit A before one apply resolves both moves of focus from A, landing on B.
- Given a follow/select that focuses B, a subsequent Move still stamped on A is not automatically allowed to move B. Unconditional `CurrentFocus` can move B where Windows' native origin fence would refuse. Distinguish a proved, unchanged native cut (logical continuation is intentional) from an external foreground transition or a capture gap (never retarget).
- After `[Select workspace B, ToggleWorkspaceTiling]` with A visible at capture, choosing A at the press cut differs from choosing B at execution. The current [`workspace_mode.rs`](../../crates/tiler-windows/src/tiling_sys/workspace_mode.rs) resolves a concrete workspace before sending the [typed toggle](../../crates/tiler-core/src/world_report/commands.rs). Existing queued toggles compose on that explicit workspace; there is no implicit current-workspace selector for this command.

| Option | Consequence and impact |
| --- | --- |
| Prepare all with literal subjects | Adapter-only, but collapses chained directions and can select the wrong workspace; reject. |
| Unconditionally use `CurrentFocus` for implicit presses | Existing vocabulary handles directional chaining without native apply, but loses the origin boundary on stale/external focus. Still does not resolve workspace tiling at execution; reject. |
| Split at native application boundaries | Preserves today's native proof and selected targets where needed, but sequential host apply remains a command dependency, contrary to the ordered-core decision if used as the general mechanism. |
| Share the KDE coherent-cut semantics when Windows can prove the cut | Use existing `CurrentFocus` for implicit commands within each proved cut; retain explicit IDs and lifetime checks for explicit callers. Split on native foreground or selector transitions and gaps, without waiting to collect input. Never substitute a newer observation on retry. Requires a Windows capture/prepare design, not a new command transport. For workspace tiling, binding the cut's explicit workspace is adapter-only but changes select-then-toggle; execution-time workspace needs a neutral core subject and approved contract, codec and fixture cutover under [Layering](../principles.md#layering). |

Recommendation: adopt the [KDE rapid-input precedent](../decisions/commands.md#kde-rapid-input) for coherent implicit cuts, subject to proving continuous capture on Windows. Prefer execution-time active-workspace targeting if the select-then-toggle discriminator confirms it; first demonstrate why an existing typed target or adapter-local convergence cannot preserve it. Resolve retry ownership for non-admitted cuts, host-only launcher placement, and reporting of executed-but-not-natively-applied intermediate outcomes in the same design. Test intermediate command dispositions separately from the single latest native application.

Verify each production path with a focused regression, then Windows package format/strict lint/tests and the anti-cheat scanner. Use owned fixture windows for geometry, visibility and motion evidence; the separate protocol-defined physical G3 pass is not established by fixture or offline results.
