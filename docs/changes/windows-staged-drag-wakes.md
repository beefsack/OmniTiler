# Windows staged drag wakes: matched live recheck

Compare the [timer-present drag attribution](../live-windows-testing.md#transient-raw-input-drag-demand-2026-12-18)
with the expiry-only preview sampling gate. Use two trace builds of the same
Raw Input revision and attribution code: one with the old open-gesture
promotion restored, one with the fix. Keep the armed 100 ms deadline in both.
Use identical fixture builds, window geometry and FFC/warp-off settings.

Follow the [fixture-first Windows procedure](../live-windows-testing.md#fixture-first-live-tests)
on a freshly empty workspace with only fixture windows in scope. On each build,
perform one ordinary caption move and one outline-only caption move (verify
show-contents-off and a fixed native frame in the latter). Visit two distinct
preview targets and hold the second for about 2 seconds before releasing.
Keep matched trace and native readbacks from START through END; budget about
20 minutes for preflight, four legs, setting restoration and teardown.

Compare equal pre-END hold intervals: owner wake-attribution rows per second by
staged source and wait outcome, genuine gesture timeouts, effective location
and Raw Input wakes, and preview outcomes (posts, refusals and paint joins).
Check that genuinely quiet holds no longer sustain pager-sync-only feedback,
that both preview positions are visible before release, and that END commits
with the expected native tile swap. Record missing paint joins separately from
native visibility; trace rows are not process-wide wake counts. Restore the
owned resources and settings and record the matched evidence in the live guide,
then delete this note. This comparison does not test timer removal or establish
physical clamp coverage.

The [timer-present recheck attempts](../live-windows-testing.md#timer-present-drag-wake-recheck-2026-12-18)
isolated the old pager-sync feedback after a refused preview. All four
attempts stopped at the first target, with no visible preview or committed
swap. Keep this plan open: first establish a guarded target that the native
gesture resolves to the sibling, then repeat the two-target comparison.
