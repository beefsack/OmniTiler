# Windows jank and G3 timing

Track 2C removes blocking or periodic work from Windows actuation and input; it also makes bare keyboard callback cost measurable without identifying keys. This is an adapter change, not a new shortcut, host contract or gaming policy.

- G3: one trace-only, keyless duration distribution for all keyboard-hook callbacks; preserve existing privacy filters and verify the summary can evaluate the G3 thresholds without changing hook behavior or waking the owner for diagnostics.
- Chord lookup: flatten arm/polarity into exact modifier/key dispatch without changing approved chords, one-shot/repeat or release decisions.
- Drag: replace the 100 ms owner deadline with existing event-driven motion and verify progress without periodic wakeups or stale gesture application.
- Geometry and visibility: keep the current settlement lanes and measure owner stall before changing either.
- Commands: preserve press order through prepared core FIFO ingress and apply the latest world, preserving each command's proof and outcome.

Timing and chord lookup share input code and land in that order. Drag, visibility, frames and command ingress can be investigated separately; agree on existing report/wake interfaces before they integrate. No new lifecycle tracking, timer, contract or behavior without a settled choice. Protect scoped/fullscreen windows and preserve app-specific failure/recovery behavior on every path.

## Windows drag motion — resolved (User 2026-12-17)

The existing location pump reaches the production owner wait and refresh path; the offline sink-to-drain check proved that an emitted `EVENT_OBJECT_LOCATIONCHANGE` can wake an open gesture without an armed deadline. This does not prove coverage: [Windows only emits location notifications for geometry changes](https://learn.microsoft.com/en-us/windows/win32/winauto/event-constants). When only a drag outline moves, or the dragged frame is clamped and the pointer still moves, the preview can change without a frame event. Core resolves drop zones within one root, so even an existing FFC root-crossing signal is insufficient. These are source/API findings, not measured physical drag behavior.

- **Location-only:** no new subscription, but loses live preview updates in those cases until another wake or END; do not replace the 100 ms timer with this partial route.
- **Transient Raw Input drag demand (approved, User 2026-12-17):** reuse the [existing off-owner witness](../decisions/windows.md#windows-focus-follows-cursor-motion-source) and its coalescing, with a separate pending drag wake (separate from FFC filtering) while a scoped managed native gesture is open. Register on proved START, retire demand on END, cancellation, lifetime or scope loss, suspension and stop; no registration for drag at idle or while suspended. Keep the FFC filter unchanged. Registration is asynchronous, so START-to-registration motion is not guaranteed; keep current END cursor proof and verify outline, clamp and ordinary moves on a physical host. Approved as a narrow amendment to the decision's allowed registration and wake conditions, not a new v4 lane.
- **Force FFC on while dragging:** incurs the same registration-policy change without covering within-root motion; reject.

Keep the 100 ms armed-only timer until physical outline, clamp and ordinary drag moves verify coverage; then remove it. Guarded injected-mouse fixture trials on a physical Windows host satisfy this gate (User 2026-12-18) once the staged drag wake feedback is fixed and, without the timer, a genuinely pinned clamp (pointer delta differs from frame delta) and ordinary and outline drags each show correlated multi-zone preview paint and a committed END. User-operated drag feel stays in the physical 0.1 battery.

The transient demand is implemented on the off-owner witness. A scoped START
must pass the existing preview lifetime and scope proofs before registration
is requested. The pending drag wake is bound to that gesture, separate from
FFC; retirement does not change the END cursor proof. If observation fails
even transiently, Raw Input wakes retire for the rest of that drag so a
delayed producer cannot publish into a rearmed copy of the same gesture.
Location notifications and END remain available. Offline regressions cover
START, pending wake consumption, retirement and FFC independence.

[Native guard-checked drag trials](../live-windows-testing.md#transient-raw-input-drag-demand-2026-12-18)
observed moving previews and committed END with ordinary and outline drags in
both builds. The clamped case did not qualify, and the timer-free trace could
not join a paint acknowledgement for the second zone in either passing
native readback. The 100 ms deadline and its expiry-driven sampling stay.

## Windows geometry and visibility settlement (User 2026-12-18, option 1)

Keep synchronous `SetWindowPos` for geometry and the existing visibility
posts followed by `poll_visibility` (immediate `IsWindowVisible` readback,
25 ms sleeps, 2 s budget). Measure before changing either lane. Do not
change claim recovery or arrival-before-focus, or fold in hung-app reveal.

There is no sound completion witness for these posts.
[`ShowWindowAsync`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-showwindowasync)
[reports initiation only](https://devblogs.microsoft.com/oldnewthing/20120509-00/?p=7673);
[`SWP_ASYNCWINDOWPOS`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowpos)
can post across input queues. Neither returns a request ID, handle or
callback that reports completion. Rejected substitutes:

- `SendMessageCallback` and `SendMessageTimeout(WM_NULL)` acknowledge only
  their own message. No contract orders it after the request; nested message
  pumping can acknowledge it while earlier work is still in progress.
- A `PostMessage` marker needs target cooperation or a prohibited hook.
- `SHOW`, `HIDE` and `LOCATIONCHANGE` WinEvents plus readback describe
  observed state, not which request caused it; clamped or no-op posts may
  emit nothing. Exact lifetime end proves only that there can be no future
  delivery to that lifetime.
- `DwmFlush`, `DeferWindowPos`, `IsHungAppWindow` and `WaitForInputIdle`
  expose compositor, batching or responsiveness signals, not completion
  of a particular post.

An unproved frame post can make an old frame look like a clamp or make a
new target equal to the old frame look like a no-op. For visibility, an
unsettled hide can land after `AlreadyVisible` retires its recovery claim;
an unsettled show can land after a new hide is skipped. Off-owner
synchronous actuation is the only sound alternative identified: it retains
a native return boundary without blocking the owner, but needs explicit
lifetime, ordering, cancellation and hung-worker handling. It would amend
[D4.2](../decisions/windows.md#windows-async-window-positioning-swp_asyncwindowpos)
and the [owner-thread architecture](../decisions/windows.md#windows-owner-thread-architecture)
and is deferred.

Measure per-window visibility poll duration and sleep count, durable
ledger commit time, synchronous `SetWindowPos` duration, and inclusive
owner stall for workspace switch and tiled reflow. Use 2, 5 and 10
responsive fixture windows and a separate case with one UI thread paused
for 200-500 ms. For the responsive 10-window cases, aim for one to two
60 Hz frames (about 16-33 ms). Defer off-owner actuation past 0.1 if switch
and reflow are within that budget, or if cheap fixes bring them within it.
If they remain over after cheap wins, reopen D4.2. Candidates are waking
visibility readback on `SHOW`/`HIDE` via `MsgWaitForMultipleObjects`
(not treating events as proof), and batching ledger commits with fresh
per-window admission and recovery-preimage validation before each post
and safe retirement of claims that never post. Heavy-app feel stays in
the physical 0.1 battery.

### Live leg: measure switch and reflow owner stalls

Allow about 25 minutes including preflight and cleanup. This can share the
[matched drag recheck](windows-staged-drag-wakes.md) session but is an
independent leg. Follow the [fixture-first Windows procedure](../live-windows-testing.md#fixture-first-live-tests),
including the restore preflight, fresh workspace occupancy and exact PID/HWND
joins. Use one output, FFC and pointer warp off, and only windowed tiles.
Start the fixture as in the [PowerShell example](../../crates/tiler-live-fixture/README.md#windows-powershell-start)
and launch `mise exec -- just dev trace --scope-exe tiler-live-fixture.exe`.
Use the verified running owner executable as `$owner`; leave the keyboard
alone. Store traces and provenance outside the repo.

1. **Switch, N = 2, 5, 10.** Spawn N tiled fixtures on the run workspace
   and one extra sentinel. Focus the sentinel with fixture `set` (`focus:
   true`) and confirm it is foreground. Use `& $owner workspace --send 0`
   to move it to the trailing empty workspace and follow. Alternate
   `& $owner workspace --previous` between the two occupied workspaces.
   Take three settled round trips at each size, checking native visibility
   and foreground each way. Record the N-window hide and reveal separately;
   the sentinel proves the destination is occupied but is not in N.
2. **Reflow, N = 2, 5, 10.** Start with N-1 tiled fixtures, then use
   `Send-Fixture` with `{"v":1,"request_id":"reflow","op":"spawn","windows":[{"id":"arrival"}]}`.
   Require N admitted tiles and changed PMv2 frames on existing tiles.
   Do this three times per size, closing `arrival` with fixture `close`
   and waiting for the old roster and frames between runs. Count actual
   frame writes; do not assume every tile moved. Discard initial staging
   and reset samples.
3. **Slow target.** Repeat both legs at N = 10 with one existing target in
   its own fixture process. Use the fixture README's `pause_ui` procedure
   with separate announcements and a prebuilt fixture client. Start with
   `{"v":1,"request_id":"pause","op":"pause_ui","duration_ms":500}` and
   immediately issue `workspace --previous` or send the reflow `spawn` to
   the responsive fixture. Bracket the pause with successful `get` calls
   on the slow fixture. Require the slow HWND's actual visibility or frame
   write to overlap the conservative unpumped interval, from receipt of
   the pause acknowledgement through the pre-request timestamp plus the
   requested duration. Convert the write's `call_mono_ms` to a UTC range
   using `tile-start.clock_calibration`: the offsets range from
   `unix_ms - mono_ms_hi` to `unix_ms - mono_ms_lo`. Require the projected
   call-start range to lie inside the pause interval with at least 5 ms
   margin at each end for timestamp granularity. Discard missing
   calibration, a wall-clock jump, an empty interval or a missed overlap.
   Queue acceptance and a delayed client response alone do not qualify.
   Keep the slow readings separate from the threshold.

Read the trace as follows:

- For switches join the `workspace` CLI dispatch, fresh `world-apply`
  and independent arrival readbacks. For reflow join the admitted fixture
  HWND and changed native frames to the fresh observation apply. Use that
  turn's `owner-work-turn.busy_us` as the total; join by `seq`,
  `tick_at_start` and trace order. A single dispatch on this idle CLI leg
  lands at `tick_at_start + 2`: the empty-events wake runs
  `reconcile_tick` and `workspace_maintenance` (each a full observe pass)
  before `poll_workspace_cli_request`, and the reconcile and
  CLI-dispatch ticks advance the counter past `tick_at_start` while the
  settled maintenance pass does not. Its `owner-work-turn.busy_us`
  therefore includes two extra observe passes a real hook turn does not
  pay, so a CLI result under budget is a conservative pass; a result over
  budget must subtract the preamble (from the preceding
  `observe`/`world-apply` `mono_ms` stamps) before reopening D4.2.
  Multiple applies can share one turn. Count that
  turn once and discard samples with unrelated work. This time includes
  intake, capture, dispatch, native apply, receipts and border/underlay
  refresh, not prior wait/pump callbacks, later control service/taskbar
  work or the owner-sample log write.
- In `world-apply.visibility_posts` read `hwnd`, `hide`, `posted`,
  `poll_wait_ms`, `poll_sleeps`, `poll_outcome` and `ledger_ms`.
  `ledger_ms` counts timed durable commits on that attempt to whole-ms
  precision; a ledger-only path without a post has no per-window row.
  Read `world-apply.frame_posts[].duration_us` for synchronous
  `SetWindowPos`, joining by `hwnd` and call order to `frames` and the
  fixture roster. Use native readback, not post return, as the oracle.
  Track corrective `rehide-trace` posts separately by their call stamps,
  not flush time. A nonzero omission count means attribution is
  incomplete; don't treat a missing row as zero work.
- Report the three responsive samples and their median and maximum for
  each size and direction, with per-window costs beside, not added to,
  the inclusive owner total. For the N = 10 reflow, also report
  `median(frame_posts[].duration_us) * 10` as a projected 10-write stall
  alongside the observed `busy_us`, since spawning one tile may move
  only 1-2 siblings. Apply the 16-33 ms decision budget to the
  responsive 10-window switch and reflow, not a favourable average
  across directions or the slow-target results.

Run `mise exec -- just stop` while the fixtures are still present and
responsive, verify reveal and an empty recovery ledger, then send `shutdown`
to each owned fixture, verify exit and control/pipe residue, and restore
only captured settings and owned run directories. Keep the measured
results separate from the physical G3 and heavy-app acceptance.

#### Live results (2026-12-18)

Fixture-only trace run on one output with FFC and cursor warp off. Fresh
native occupancy and the cold-start logical ring placed the test beyond
the initial workspace. Three settled samples per responsive case join
fresh production applies to PMv2 readbacks. Switches proved visibility and
foreground each way; observation reflows proved admission and a changed
frame on an existing tile.

`busy_us` is the inclusive owner turn; the poll, ledger and frame columns
attribute parts of it, not additional costs. For CLI switches, the trace
shows the preceding reconcile observation but does not independently stamp
the end of the settled maintenance observation. The exact CLI preamble
cannot be subtracted. The `floor` column shows a deliberately favourable
approximation: subtract everything up to the first native post, including
legitimate switch work. The true corrected time lies between that floor
and the raw time. Reflows were observation-driven, so no CLI preamble was
subtracted.

| Case | Raw busy_us samples; median / max | CLI floor samples, ms; median / max | Poll ms / sleeps, median (max) | Ledger ms, median / max | Frame posts, count / median / max us |
| --- | --- | --- | --- | --- | --- |
| 2 hide | 92785, 122576, 118758; 118758 / 122576 | 74, 105, 102; 102 / 105 | 50 / 2 (50 / 2) | 8 / 12 | 0 |
| 2 reveal | 96510, 119566, 117530; 117530 / 119566 | 74, 101, 101; 101 / 101 | 50 / 2 (50 / 2) | 9 / 15 | 1 / 1252 / 1252 |
| 5 hide | 228200, 227552, 227757; 227757 / 228200 | 207, 204, 205; 205 / 207 | 125 / 5 (125 / 5) | 24 / 24 | 0 |
| 5 reveal | 229082, 226848, 195463; 226848 / 229082 | 208, 205, 174; 205 / 208 | 125 / 5 (125 / 5) | 30 / 33 | 2 / 2015 / 2860 |
| 10 hide | 400957, 407837, 401796; 401796 / 407837 | 375, 381, 374; 375 / 381 | 250 / 10 (250 / 10) | 56 / 57 | 0 |
| 10 reveal | 408433, 377722, 369153; 377722 / 408433 | 379, 349, 340; 349 / 379 | 250 / 10 (250 / 10) | 59 / 64 | 3 / 1259 / 1391 |
| 2 reflow | 58526, 59883, 56900; 58526 / 59883 | n/a | 0 / 0 | 0 | 6 / 10751.5 / 13748 |
| 5 reflow | 40406, 38675, 35173; 38675 / 40406 | n/a | 0 / 0 | 0 | 6 / 2159.5 / 3561 |
| 10 reflow | 50213, 55154, 50291; 50291 / 55154 | n/a | 0 / 0 | 0 | 6 / 2045 / 2781 |

Each responsive visibility post observed its target after one 25 ms sleep.
One 2-window hide had one post (25 ms and one sleep); the other two had
two posts. Ledger commits cost 3-13 ms per responsive post. First reveals
included frame writes with other frames held; native visibility and
foreground still settled. No corrective rehides or measured-attribution
omissions. The 10-window reflow made two frame writes per arrival:
`2045 us * 10 = 20450 us` projected for ten setters. The inclusive
50-55 ms reflow and even the favourable 340-381 ms CLI switch floor exceed
the 16-33 ms budget, regardless of the shorter setter projection. This is
the baseline before the cheap fixes, not an off-owner decision.

In separate 10-window cases, the calibrated slow HWND's show or frame
call started inside the conservative 500 ms unpumped bracket with more
than 5 ms margin at both ends; successful fixture reads bracketed the
pause and native visibility or changed geometry confirmed the write.
The reveal turn was 654846 us raw (CLI floor about 564 ms), with 451 ms
polling over 18 sleeps, 45 ms ledger time and one 1180 us frame write.
The slow HWND's show needed 226 ms and nine sleeps. Reflow was 505042 us
inclusive, with no visibility poll or ledger work. Its six frame writes
had median 1562 us; the paused target's setter took 433530 us versus
1034-2166 us for responsive setters in that turn. These are not budget
samples.

Graceful stop released the hook and revealed every remaining owned
window before both fixtures exited. Settings bytes and SPI state matched
their preimages, and no owner, fixture, ledger or control residue remained.

### Live legs: timed-out hide recovery and size hints

Allow 35-45 minutes for both legs, including restore preflight and cleanup,
with builds outside the timed samples. Follow the [Windows fixture-first
procedure](../live-windows-testing.md#fixture-first-live-tests); keep a fresh
occupancy inventory, use workspaces greater than its maximum occupied ordinal
and prove the independent restore path first. Use only
`--scope-exe tiler-live-fixture.exe`, with FFC and cursor warp off and no
synthetic input. Save settings bytes and session readbacks, plus exact owner,
watcher and fixture process identities, fixture HWND joins and physical
window preimages. Keep raw evidence outside the repo. Use separate fixture
processes for the slow subject and the responsive windows: `pause_ui` stops
message pumping for every HWND of its server, not just one.

Prebuild the fixture and the `tiler-windows` owner with `windows-product`.
Use one hashed `omnitiler.exe` payload in a dedicated run directory.
Dot-source `scripts/windows-dev.ps1` and use `Start-ExplorerGui` for the
initial launch and all restarts with
`tile --user-start --trace --scope-exe tiler-live-fixture.exe`. The
replacement must launch from the same exact path as the dead owner:
startup recovery rejects a different path, even with identical bytes.
Bind each launch to its source, hash, executable, PID/start, medium
integrity, session and Explorer parent, and retain `ready` owner/log
provenance. Check `ffc_enabled:false` on the first `world-apply`.
Do not use `just dev`: its automatic stop/restore can consume the residue
before adoption. Use the same prebuilt path for every owner CLI call.
Run the timed sequences from a prepared driver, rehearsed unpaused;
do not type commands or build under the 10 s deadline. Discover the
ledger directory with `identity`; use `ready` for status, recording
stdout, stderr and exit code.

Use the [prebuilt fixture controls](../../crates/tiler-live-fixture/README.md#pausing-the-windows-ui-thread-pause_ui)
and record pause start/end evidence and a successful `get` on each side.
Use an independent observer that does not send window messages to sample
native visibility, PID and PMv2 frames during the pause. The dot-sourced
`scripts/windows-live-lib.ps1` supplies `Read-LivePaired` for the
geometry/visibility readback. Use
`tile-start.clock_calibration` as above to put trace call stamps on the
same clock as the pause; reject missing calibration, a clock jump or any
overlap within 5 ms of either endpoint. Use actual CLI dispatch, native
proof and fresh `world-apply` rows, not CLI queue acknowledgement, sleeps,
cached replies or omitted trace rows.

#### Timed-out hide: switch back while visible

Use one output with a slow subject on workspace A and a responsive sentinel
on workspace B (a separate fixture process). Use the settlement leg's
setup to move the sentinel into a second occupied workspace. Begin on A;
prove the subject's exact token and native visibility. Repeat from clean,
settled state with a normal tiled subject (`Controlled`) and with A's sole
subject floated (`Untouched`). To float it, use fixture `focus:true`,
verify the exact native foreground HWND, then issue `workspace --float`.
Read the actual authority in `held_scopes` and `desired_windows`; float
alone does not identify which native lane owns reveal.

1. Request `pause_ui` with `duration_ms:10000` and immediately issue
   `workspace --previous` to B. Require a `world-apply.visibility_posts`
   row for the exact HWND with `hide:true`, `posted:true`,
   `poll_outcome:"timeout"` and roughly 2000 ms of `poll_wait_ms`, during
   the pause. Record `api`, `flags` or `cmd`, `call_mono_ms`, `ret_mono_ms`,
   `poll_wait_ms`, `poll_sleeps`, `ledger_ms` and the omission count.
   Independently read the subject still visible. Copy the committed
   `ledger.json` v5: exact `owner` and `windows[]` `hwnd`, `process`,
   `tag`, `kind:"product"`, `show` and `hide_uncertain:true`. The bit
   alone is not evidence of timeout: a successful hide can leave a
   conservatively marked durable row until the next natural commit.
2. Once B's dispatch is observed and the request slot is free, issue
   `workspace --previous` back to A before pause end. Join the retained
   `desired_transfers` row (`kind:"view"`, `op`, `target_workspace`),
   A's `desired_outputs` and the subject's `desired_windows` to its
   original token. Require the same lease, mark and lifetime, no
   `visibility_posts` show or `focus_dispatch` with `dispatched:true`
   for the subject, and no shown `receipt_views` for A or
   `receipt_homing` for the subject.
   Require the token to remain present without removal or subsequent
   re-admission. The trace doesn't expose `pending_closed` or the
   internal spent bit: no early post plus the same retained View
   later completing without another command is the unspent witness.
   In the combined lane also require no accepted `views` write for A
   while the `Untouched` entering member is visibly marked.
   Save the accepted rows and native foreground/visibility before pause end.
3. Resume with no new workspace command. Capture the actual late hide
   and one observed reveal (`hide:false`, `posted:true`,
   `poll_outcome:"observed"` for that HWND). Require native visible/focus
   settlement, `receipt_views` for A, a matching `receipt_homing` row
   with `receipt_proof_mono_ms` and a subsequent `delivery:"accepted"`
   reply with no matching `desired_transfers` row and zero transfer
   omissions. Identify the actual reveal lane: the per-window lane has
   `stats.staged_reveals` and no combined `views` attempt for A; the
   combined lane has a `views` attempt for A joined to the subject's
   show post. Require one qualified run of each: if both use the same
   lane or relevant rows are omitted, record the missing lane as
   inconclusive. Count posts across the whole interval, including any
   corrective `rehide-trace`; duplicates are not a pass.
   The original claim must be retired without inventing a new lifetime.
   A reveal while marked-visible, an early shown proof/closure, repeated
   posts or a stranded hidden subject fails. No confirmed pause/dispatch
   overlap or insufficient trace attribution is inconclusive.

#### Timed-out hide: graceful stop and forced owner loss

Run each branch from a fresh scoped owner and clean fixture state. Use the
same first switch and timeout witness. Put a responsive companion on A to
also exercise normal claim cleanup, from a different fixture process than
the slow subject. Prepare the relaunch before pausing. In the timed
sequence, confirm the mark and independent visible readback, capture
`ready:true` from the live owner and copy its `watcher-<creation>.ready`
marker (owner creation, watcher PID, watcher creation) before exit.

1. **Graceful:** issue `stop` from the exact old executable and capture
   `stopped:true`, `owner_exited:true`, `recovery_required:true`. This
   exercises owner teardown. **Forced:** in the independently preflighted
   crash environment, use `emergency-stop` from the exact old executable
   after rechecking the full owner identity; capture
   `emergency_stopped:true`, `owner_exited:true`, `recovery_required:true`.
   This exercises the watcher's sweep, not owner teardown. If isolated
   coverage is unavailable, apply the live guide's exact-owned crash
   boundary and proven restore prerequisite before proceeding.
2. Both branches must restore the responsive companion, resolve any owned
   Mouse Snap mutation and leave a slim v5 ledger with just the same
   still-visible marked subject under the old owner identity. Allow the
   watcher sweep to finish after forced owner exit; boundedly wait for
   the exact saved watcher PID/creation to exit and its marker to
   disappear before assessing residue. `ready` must return `ready:false`,
   exit 0. Do not run `restore` between old exit and adoption.
3. Before pause end, relaunch the same prebuilt path with identical
   scope via the broker. Read the committed ledger at the ownership
   transition: require the new full owner identity, the same exact
   subject row and mark, and the replacement's `ready:true` with
   `startup-hidden-claims` (`outcome:"seeded"`, `count:1`) in its own log.
   This is evidence of adoption, not a clean startup after recovery:
   capture the new owner's held interval while the subject is still
   visible and unadmitted. Do not claim atomicity from filesystem polling
   alone; adoption publishes one replacement under the startup lease.
4. After unpause, require one `startup-claim-recovery` with
   `outcome:"revealed"`, native visibility regained on the same
   lifetime, the adopted row removed and normal admission in a later
   accepted reply. The row has no HWND, so isolate the one seed and join
   by exact identity, native observations, ledger and trace order. An
   early or repeat reveal, premature admission or unresolved residue
   fails. If the late hide overtakes the adoption attempt, a safe
   refusal or clean recovered startup is not proof of adoption.
5. As a separate standalone restore sample, repeat the graceful branch
   but keep the owner down. Run exact old executable `restore` while
   visibly marked: require exit 1 and `uncertain: restore incomplete`
   on stderr with `verified_visible_holds=1`, preserving the row. Independently
   observe the hide after unpause, then run `restore` again: require
   `restored:true`, `windows:1`, `ledger_cleaned:true`, native visible
   with its saved show state and no live owner. Never use test fixture
   show/hide to make recovery appear successful.

#### Fullscreen guard and event-driven hints

Use a responsive subject and a second stable fixture window for comparison.
For hint refresh and paused-target work, float the subject to avoid
geometry writes from a tiled reflow. Verify native geometry and DPI using
PMv2 readbacks. Use the fixture's Windows `WM_GETMINMAXINFO` witness, not
 fixture setter acceptance or generic owner notifications. Use the
`observed.getminmaxinfo.external_send` candidate count, which does not
identify the sender. Collect an owner-off background/transition control
for each stimulus and a responsive owner-on, windowed sample with a
real size/style change that increases the counter. A missing witness or a
failed positive control invalidates zero-count claims.

1. **Fullscreen entry and exit.** Use fixture `set` to enter
   `borderless_fullscreen` and then return to `windowed`, keeping the same
   HWND. Sample immediately before entry, while monitor-sized, and after
   exit; confirm captionless monitor-full PMv2 geometry independently.
   Require zero candidate cross-thread `WM_GETMINMAXINFO` deliveries
   across entry and the fullscreen dwell. For exit, timestamp the
   independent PMv2 reads with `GetTickCount64` in the same system-uptime
   clock domain as `last_external_send_mono_ms`. Require zero additional
   candidates in the transition, or one received only after the first
   native windowed proof, outside the 75 ms query budget and clock
   granularity. That is consistent with a permitted windowed refresh,
   not a sender-side timestamp. If several exit-bracket candidates
   appear, the last receipt tick cannot order the earlier ones. A
   confirmed tiler send while fullscreen fails; a candidate without
   reliable source or boundary timing is inconclusive. Internal/system
   messages are not themselves tiler probes. An unscoped cover that
   suspends observation instead of exercising a scoped fullscreen
   subject is not this guard test.
2. **Unchanged sample.** After all windowed work settles, record the
   subject and its counter across at least three fresh owner observations
   of the same size, style, DPI, visibility and lifetime. Produce changed
   observations on a different responsive fixture if needed, without
   reflowing or revealing the subject. An idle interval alone is not
   a per-tick test. Require no new cross-thread deliveries to the subject.
3. **Mixed DPI.** With the same HWND and a settled sample, move the
   floating subject via `set position_outer_px` to a different-scale
   output. Record actual window and output DPI and PMv2 frames before
   and after, the exact fixture receiver delta and fresh owner
   observation of the new sample. Require a new cross-thread delivery
   on the moved HWND with no such change on the stable comparison
   window. This proves a repeat query for the mixed-DPI move, not which
   sample field changed first or which answer was merged. If there
   is no second output at a different DPI, record `not available`.
4. **Paused target.** Run a matched responsive sample first: resize
   the floated subject by a small, verified amount, with no native
   owner frame or visibility write, and require a corresponding
   counter increase. For the paused sample, send the equivalent
   size change and `pause_ui` (`duration_ms` at least 500, well past
   the 75 ms query timeout) as two consecutive requests on the
   same connection (not a `batch`); require the owner's first fresh
   observation of the changed PMv2 sample to be inside the pause.
   Drive an independent, responsive fixture observation during the
   same bracket. Join accepted applies to `owner-work-turn` by `seq`,
   `tick_at_start` and trace order. Save `busy_us`, native readbacks,
   pause duration and the corresponding responsive timings. Require
   both observation and independent progress before resume, with no
   pause-length owner turn. Compare with matched responsive turns;
   a material unexplained increase is inconclusive, not a pass. Treat
   turns with owner `frame_posts` or `visibility_posts` on the paused
   target as contaminated; do not count the hide timeout from the
   previous leg as hint stall.

There is no hint dispatch/completion row in the product trace. A
receiver witness cannot show a send that timed out before delivery,
and generic `notify` cannot prove its source. Report the observed
owner timings and progress on a changed sample while the target is
paused, not a measured hint timeout or proof of the worker thread.
If the sample change arrives outside the pause, or if the responsive
positive control did not query, do not report a pass.

Use `finally` for cleanup: if the verified owner is still alive, stop
only that owner and confirm its saved watcher exits. Run independently
proven `restore` with the exact owning executable and verify native
visibility and show state before shutting down the fixture
processes. Verify owner, watcher, fixture HWNDs and pipe endpoints are
gone, the ledger and pending control markers are absent, and settings
and session readbacks match the preimages. Remove only exact owned
artefacts. If restoration or ownership proof fails, follow the
[recovery ladder](../live-windows-testing.md#recovery-ladder) and preserve
the residue; do not close the fixtures to hide a failed restoration.

## Verification

Offline Windows regressions cover visibility poll attribution and capped rows,
frame setter timing, owner-turn emission, and fixture pause validation.
Both Windows feature configurations and the fixture crate passed their tests;
scoped strict Clippy, formatting and anti-cheat passed. The fixture live leg
above measures baseline owner stalls; neither it nor the offline checks
establish physical G3 or heavy-app behaviour.
