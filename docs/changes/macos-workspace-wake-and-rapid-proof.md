# Open finding: acknowledged macOS Previous did not return

In a signed Compatible fixture leg, select Desktop 2 from Desktop 1, then
post Previous. Both guarded presses were posted and acknowledged by core.
The first hop issued and reached Desktop 2; the complete select trace had
no second issue, dispatch, arrival, or stale refusal. Independent native
readback confirmed final Desktop 2, not the expected Desktop 1. The staged
row itself stayed unchanged. This is an open product finding, not a proven
failure of the issued-before-arrival scenario: the guarded Previous press
had already missed that window.

| Event | Time after first native issue |
| --- | ---: |
| First verified arrival at Desktop 2 | 50.892 ms |
| Previous tap intake | 57.860 ms |
| Previous core acknowledgement | 60.945 ms |

The oracle classified `stimulus-not-established`. The independent
convergence check rejected the wrong final and stopped the sequence. Both
13-press arms were not run, pending investigation of Previous. Restoration
was independently verified with no residue. The `omnitiler-rapid-final.4GchuugI`
evidence directory retains `rapid-previous.json`, `rapid-previous-eof-select.log`,
and the archived product log and receipt under `rapid-previous-restoration`.

[Live macOS testing](../live-macos-testing.md#rapid-workspace-selection)
records the fixture guard, cadence limits, and other signed results.
