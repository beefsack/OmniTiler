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

**Amendment (User 2026-12-19):** A whole-window enumeration failure hides
the preview but keeps Raw Input demand only when live settings are available
and the currently armed identity matches the gesture. It never arms or
rearms demand on failure; preserving the packed word avoids reusing a retired
identity. The roughly 4 ms motion coalescer and the single pending drag bit
bound outage wakes; the owner identity check is not a rate limiter. Other
retirement paths and the matched recheck and timer-removal evidence gates
are unchanged.

[Native guard-checked drag trials](../live-windows-testing.md#transient-raw-input-drag-demand-2026-12-18)
observed moving previews and committed END with ordinary and outline drags in
both builds. The clamped case did not qualify, and the timer-free trace could
not join a paint acknowledgement for the second zone in either passing
native readback. The deadline stayed enabled after those trials.

**Timer removal (2026-12-19):** The
[timer-free removal gate](../live-windows-testing.md#timer-free-drag-removal-gate-2026-12-19)
passed for ordinary, outline-only and pinned clamp drags. The owner no
longer arms the 100 ms gesture deadline or samples on its expiry. Preview
sampling still follows Raw Input drag demand and native location
events; native END still settles the gesture.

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

Allow about 25 minutes including preflight and cleanup. Follow the
[fixture-first Windows procedure](../live-windows-testing.md#fixture-first-live-tests),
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

For the combined leg, first qualify the route unpaused. It must retain a
non-yielding standalone View and leave the marked Untouched member's reveal
to the combined switch. Window float changes member authority, not workspace
tiling mode. CLI, shortcut and pager selections freeze explicit-command
focus and yield to staging even with a responsive tiled companion. Window
send-follow and migration also do not grant this View ownership. The
[visibility ownership gate](../../crates/tiler-windows/src/tiling_sys/world_diff/visibility.rs#L221)
and [yield predicate](../../crates/tiler-windows/src/tiling_sys/world_diff/proof.rs#L56)
distinguish these routes. The
[topology-displacement policy](../../crates/tiler-core/src/world_model.rs#L1343)
can retain a focusless View, but was not exercised and is not a switch-back
procedure for this leg.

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
   not a sender-side timestamp. If precisely one candidate shares the
   windowed-proof tick, a caption-bearing fixture `last_external_style`
   also proves that delivery landed outside borderless fullscreen.
   If several exit-bracket candidates appear, the last receipt cannot
   order the earlier ones. A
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

#### Timed-out hide live results (2026-12-19)

Fixture-only scope, FFC and cursor warp off, with the paused subject and
responsive windows in separate fixture processes. Fixture reads bracketed
each 10 s pause. The owner's `tile-start.clock_calibration` joined the
native hide and reveal stamps to the fixture pause; repeated trace rows
were counted once per native call. No measured subject visibility-post
rows were omitted.

| Case | Hide poll, ms | Inclusive owner turn, us | Outcome |
| --- | ---: | ---: | --- |
| Tiled switch-back | 2014 | 2060980 | Pass, per-window lane. Native hidden trace 76 ms after resume; one observed show 2 ms later. |
| Floating switch-back | 2018 | 2066779 | Inconclusive for the combined lane. Native hidden trace 64 ms after resume; one observed staged show 5 ms later. |
| Graceful stop | 2014 | 2061862 | Pass. Replacement recovered the sole seed 120 ms after resume. |
| Forced owner loss | 2016 | 2064567 | Pass. Exact-owner emergency stop and watcher sweep; replacement recovered the sole seed 96 ms after resume. |
| Standalone restore | 2018 | 2062333 | Pass. Restore refused while visibly marked; the native hide was sampled 215 ms after resume and a second restore revealed one window and cleaned the ledger. |

The timed-out hides used `SetWindowPos`, 80 poll sleeps and 3 ms of
ledger commits each. Both switch-backs retained the original lifetime
and View with no early subject show, focus dispatch or shown receipt.
After resume, the same View gained homing and view receipts and retired
in a fresh accepted reply; native visibility and foreground settled.
Both reveals had `staged_reveals:1`, `views:[]` and no relevant
omissions. Neither exercises combined View ownership.

Both owner exits left the responsive companion visible and one marked v5
window row under the old identity. Each same-path replacement adopted
that mark, held the still-visible subject out of admission, then reported
one recovery and admitted the subject after resume. Forced loss waited
for the old watcher to finish before judging the residue. Standalone
restore returned exit 1 with `verified_visible_holds=1` and preserved the
row before resume; the second call returned `windows:1` and
`ledger_cleaned:true`. Settings bytes and session readbacks matched
their preimages; cleanup left no owner, hidden fixture or recovery ledger.

#### Size-hint live results (2026-12-19)

Fixture-only trace runs with a floated subject and an independent responsive
comparison window. The owner-off controls showed no candidate growth during
quiet, fullscreen transitions, companion changes, a mixed-DPI move or the
responsive and paused resize stimuli. A real owner-on windowed resize
increased the candidate count by one.

| Case | Candidate delta | Observed outcome |
| --- | --- | --- |
| Fullscreen entry and dwell | 0 | Captionless native monitor coverage and fresh owner observations, without a hold. |
| App-owned fullscreen exit | +1 | First run inconclusive by receipt tick alone. The repeat on the other-scale output tied the sole exit candidate to a caption-bearing native style at receipt, despite sharing the first windowed proof's tick. |
| Tiler-owned fullscreen toggle | 0 entry and dwell; +1 exit | Exact-owner `--fullscreen` entered and exited cleanly. The workspace stayed tiled without a held scope; the exit candidate arrived captioned. Owner turns were 27482 us on entry and 35739 us on exit. |
| Unchanged sample | 0 | Five fresh applies driven by companion changes, with no change to the subject's sample. |
| Mixed DPI | +1 moved; 0 stable | Same floating lifetime moved from 120 to 96 DPI. Native PMv2 frames and the new DPI were observed; the owner-off move had no deliveries on either window. |
| Matched responsive and paused resize | +1 responsive; 0 after resume | Fresh observations of the new size, no subject frame or visibility posts in either sample, and independent fixture progress before the 5000 ms pause ended. |

The exact-owner toggle correctly refused to exit the app-owned fullscreen
window; fixture control returned it to windowed. The separate tiler-owned
round trip exercised both successful CLI transitions. The exit repeat's
receipt style establishes state at delivery, not when a sender began work
or which process sent the message.

The first accepted changed-size observations joined to owner turns of
18159 us responsive and 14479 us paused by tick and trace order. The
independent fixture admission completed in a following 18097 us turn
inside the same pause. These are owner work times, not a measured hint
timeout or evidence of a send that never reached the receiver. Settings
bytes and session readbacks matched their preimages, and no owner, watcher,
fixture, recovery ledger or control request remained.

#### Batched visibility live results (2026-12-19)

Fixture-only runs of the uncommitted phase-batched implementation on
`8daac86b`, on one output, with focus follows cursor and cursor warp off
and no injected input. Three round trips and three reflows per tile count,
excluding the sentinel from that count. Switch time sums owner work in
the dispatch and any follow-up departure turn, not wall-clock latency.
Poll and ledger costs are summed from unique batch trace records.

| Responsive tiles | Hide median / max, ms | Reveal median / max, ms |
| --- | ---: | ---: |
| 2 | 42.1 / 44.6 | 42.7 / 46.4 |
| 5 | 49.6 / 50.1 | 59.7 / 59.9 |
| 10 | 64.9 / 66.9 | 83.4 / 95.0 |

The 10-tile switch was about 377-402 ms before batching. Shared readback
now took 8-9 ms on hide and 17-19 ms on reveal, with no sleeps; durable
ledger writes took 7-8 ms. About 47-68 ms remained unattributed after
subtracting poll and ledger time. Native visibility, foreground and
reveal geometry settled without corrective rehide. The 10-tile switch
still misses the 16-33 ms target.

Responsive reflow actuation took about 16-28 ms across the tile counts.
At ten tiles it took 23.4 ms median and 27.8 ms max; including the
preceding owner turn gives 46-51 ms. Each actuation turn had two
synchronous frame setters and no visibility batch. In a separate paused
stack-tile reflow, one synchronous setter took 3,020 ms during a 3 s pause;
that measures geometry, not visibility settlement.

With one of ten tiles paused, the hide phase posted ten hides and waited
one shared 2,002 ms deadline in one 2,031.7 ms owner turn. Nine peers hid
and the slow tile stayed visibly marked. On switch-back the nine responsive
arrivals revealed first. After the queued hide landed, a native hidden
read preceded the slow tile's sole show; subject focus was dispatched
before the sentinel hide. Stop and restore left no recovery residue and
settings matched their preimages.

**Paused or hung switch-back (User 2026-12-19):** Keep the existing
staged-authority foreground-proof guard. The departing sentinel was
still visible about 7.8 s after switch-back while the arriving focus
subject was paused behind `after_shown`. This overlap is a known
limitation for paused or hung targets, not a change to the guard. The
pre-batch source has the same guard; no matched baseline live timing was
taken. Revisit only with physical G3 feel evidence.

**Combined-view late reveal (User 2026-12-19):** Keep the combined lane.
The [live switch-backs](#timed-out-hide-live-results-2026-12-19) reached
only the staged lane: shortcut, pager and CLI returns did not produce a
non-yielding standalone View. The offline
[`combined_view_focusless_float_marked_owns_late_reveal`](../../crates/tiler-windows/src/tiling_sys/world_native_seam_tests.rs)
regression exercises a focusless View on a controlled workspace: it holds
the marked floater while visible, then the combined lane alone reveals
it after the late hide lands, without dispatching focus. This closes the
live qualification item without claiming the route was exercised live.

**Remaining budget gap (User 2026-12-19):** Attribute residual owner
work and apply the remaining cheap fixes under Windows jank and G3 in the
[backlog](../backlog.md) before remeasuring. D4.2 remains deferred under the
[existing settlement](#windows-geometry-and-visibility-settlement-user-2026-12-18-option-1).

## Verification

Offline Windows regressions cover visibility poll attribution and capped rows,
frame setter timing, owner-turn emission, and fixture pause validation.
Both Windows feature configurations and the fixture crate passed their tests;
scoped strict Clippy, formatting and anti-cheat passed. The fixture live
legs and offline checks do not establish physical G3 or heavy-app
behaviour.

## Optimised release fixture results (2026-12-19)

The same fixture and native settlement checks measured responsive 2-, 5-
and 10-window switches and reflows in debug and optimised release builds.
There were six samples per cell, before the topmost preimage optimisation.
Trace-on owner busy time includes the unique relevant turns, not the idle
gap between them. The reflow total sums the preceding and actuation turns
per sample. Medians (maxima), ms:

| Windows | Operation | Debug owner busy | Release owner busy |
| ---: | --- | ---: | ---: |
| 2 | Hide | 45.0 (48.6) | 33.3 (34.1) |
| 2 | Reveal | 44.7 (59.0) | 30.0 (43.0) |
| 2 | Reflow, both turns | 26.8 (34.4) | 32.0 (45.7) |
| 5 | Hide | 54.1 (70.5) | 37.9 (38.7) |
| 5 | Reveal | 63.6 (66.5) | 47.1 (55.3) |
| 5 | Reflow, both turns | 40.0 (48.3) | 26.7 (28.1) |
| 10 | Hide | 73.1 (80.7) | 54.4 (61.7) |
| 10 | Reveal | 86.4 (87.3) | 72.3 (76.8) |
| 10 | Reflow, preceding | 25.8 (30.0) | 17.2 (19.5) |
| 10 | Reflow, actuation | 23.6 (25.3) | 16.3 (18.1) |
| 10 | Reflow, both turns | 49.0 (54.8) | 33.4 (36.5) |

The median longest single release switch turn was 35.0 ms on hide and
42.1 ms on reveal. The 10-window reflow moved one existing tile plus
the arrival; only three of six two-turn sums met 33 ms. Shared visibility
polling was 10.0/21.5 ms on hide/reveal and durable ledger work 10.5/8.5 ms.
The per-sample native apply remainder after those two costs was 18.1/19.7 ms
at the median, including setters and proof work. Process metadata alone
was 7.9/8.5 ms inside apply (overlapping subset), and visibility setters
were 0.7/2.3 ms. Core tick time fell from 8.1/8.5 ms in debug to 2.4/2.6 ms
in release; receipt reproof still took 5.2/6.5 ms. The reflow's two frame
setters took 5.8 ms. Individual span medians need not sum.

Receiver send-to-final bounds measure native changes, not owner busy time.
Below are median midpoints [median lower, median upper] in ms, six samples
per 10-window cell. A negative lower bound reflects the send bracket, not a
negative duration.

| Event | Debug trace off | Release trace off | Debug trace on | Release trace on |
| --- | ---: | ---: | ---: | ---: |
| Hide | 69.1 [52.6, 84.9] | 57.6 [42.8, 72.8] | 71.6 [55.8, 87.0] | 60.3 [41.7, 76.0] |
| Reveal | 83.0 [68.3, 96.9] | 74.5 [60.5, 89.1] | 84.3 [68.3, 99.6] | 75.2 [60.2, 91.0] |
| Reflow spawn | 30.9 [-1.9, 61.9] | 29.6 [-1.8, 60.9] | 28.9 [-1.9, 59.7] | 28.2 [-2.2, 58.2] |
| Reflow close | 29.1 [19.5, 39.2] | 13.3 [3.6, 23.4] | 25.3 [15.6, 34.8] | 12.8 [3.0, 22.4] |

Trace-off release first-to-last bounds were [34.9, 39.6] ms on hide and
[51.1, 54.1] ms on reveal. The bounds do not resolve trace overhead or
measure trace-off owner stalls. These results are fixture evidence only;
the physical G3 and heavy-app feel checks remain open. The topmost
preimage optimisation has offline coverage, not a measured live gain.

## Windows settlement amendment (User 2026-12-19)

Keep 16-33 ms as the responsive target. Accept the optimised release
fixture results as the 0.1 baseline for 10 responsive windows: 54.4 ms
hide, 72.3 ms reveal, and 33.4 ms reflow across both turns (maxima
61.7/76.8/36.5 ms; reflow actuation alone 16.3 ms median, 18.1 ms max).
This amends the [2026-12-18 budget condition](#windows-geometry-and-visibility-settlement-user-2026-12-18-option-1)
and supersedes the remaining cheap-wins directive above. The target is
not a pass claim. Keep synchronous native settlement on the owner and
defer off-owner actuation past 0.1. Do not pursue the remaining read-view,
intent and receipt-proof micro-optimisations. Attribute and fix regressions
above the recorded baseline first; they do not automatically reopen
worker actuation.

Use physical G3 or dogfooding evidence to match any escalation to its
symptom:

- Objectionable paused/hung-target visibility stalls or heavy-app
  visibility-poll stalls: consider off-owner synchronous visibility posts,
  polling and readback only, with geometry still on the owner. Before
  implementation, write a standalone design note proving cross-report
  retirement and non-blocking owner input and observation service.
- Off-owner geometry stays deferred unless physical testing finds
  objectionable hung-target or multi-setter reflow stalls.

These are prerequisites for a worker design, not an approved design:

- Bound queued work and bind each immutable job to the exact window
  lifetime, nonce, revision and target. Revalidate before posting, make
  the recovery preimage durable before any effect, and join the actual
  readback to current authority before retiring a claim.
- Preserve arrival, visibility proof, focus, foreground proof and departure
  ordering. Cancel only unposted jobs. Fence conflicting writes while a
  native call may still land; never turn ambiguous or superseded work
  into a success or retry it automatically. Prove retirement across
  reports, including when an owning flight retires before the evidence.
- Keep input and observation responsive without a synchronous owner join.
  Bound the owner wait, not the foreign call: a wedged worker must not
  admit overtaking posts, spawn replay workers or block shutdown and
  recovery. The design must cover late return, lifetime reuse and recovery
  while a call is pending.
