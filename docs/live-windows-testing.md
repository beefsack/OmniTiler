# Live Windows Testing Guide

Read this guide before planning or running live Windows work. It is the
repository's safety and operational contract; it does not grant mutation
authorization. The user selected writing it before the first Windows session
  (2026-09-30, option A). Owned-window graceful/forced-loss restore must be
  proven on the physical host before broader use; input and broader app
  acceptance remain pending.

For native tools, permissions and Sandbox limitations, use the
[Windows development environment](windows-dev-environment.md). Product scope
remains in [Windows decisions](./decisions/platforms.md#platform-scope).

## Safety Boundary

- Live work needs user authorization, which may be standing for the session.
  Note the permitted environment, resources,
  operations and end condition in ephemeral operational notes before execution.
  This guide grants no live
  scope; KWin authorization does not
  carry over; a build, successful preflight or this guide grants no live scope.
  Repository records contain work and evidence, never session grants, permissions,
  or other session controls.
- Durable default (user 2026-11-06): n is the max occupied workspace ordinal
  across the relevant inventory, inventoried fresh each run and never hardcoded;
  occupancy counts non-fixture native windows too, but that is occupancy only,
  never a full protected-window inventory; run tests on workspaces >n; use the live
  fixture with the exact platform filter so only fixture windows are managed.
  All-desktop/sticky membership is recorded as observed, never fabricated;
  unsupported outcomes stay TBD. The user accepts incidental stray effects on
  existing windows, so no routine baseline capture/compare, exact-restoration
  proof, protected-window inventory, or stop-on-baseline surprise. Stop on a
  crash-class surprise, a filter failure causing repeated non-fixture actuation,
  a real product/contract decision, or inability to safely establish ownership
  or clean only exact owned resources. Baseline drift alone never stops a leg.
- Crash-class probes (forced-crash/recovery, ABI-bound native loading where
  applicable) use an isolated environment (Sandbox/disposable session) where
  supported; otherwise they stay bounded to exact verified owned resources with
  the independently proven restore path first. Containment alone is not
  restoration proof.
- Agent tests use identified, owned disposable test windows only. Ordinary
  application acceptance is user-run dogfooding (user decision 2026-10-01). A
  global hook is a session-wide effect even when testing only one window;
  approval must bound the intercepted chords and test duration.
- Preserve unrelated windows, applications, displays, settings and processes.
  No broad cleanup, process-name kills, autostart, boot changes, logoff/restart
  or security exclusions. The user performs physical input, observations and
  session boundaries; agents do not synthesize those acceptance results.
- Never press Win+T during tests: it can open Windows Terminal, which may
  join an existing process the operator depends on. Avoid Win+G (Game Bar)
  and Win+F11 (Xbox full screen experience). Scope runs so Terminal is never
  managed; close only windows whose origin the run proved. Capture window
  preimages before moving test windows; restart Explorer only by exact shell
  PID. Do not rely on automatic relaunch: it did not occur within 30 s in
  the [pager recheck](../crates/tiler-live-fixture/README.md#windows-p0-fixture-recheck-2026-12-16).
  Plan one ordinary same-session relaunch if the shell remains absent. Verify a
  new same-session `Shell_TrayWnd` and visible taskbar; keep the scoped owner
  alive across recovery when measuring pager freshness.
- Games/anti-cheat, elevated or protected windows and the secure desktop are
  outside these experiments. Run at ordinary medium integrity, not elevated.
  Stop the experiment if those classes enter its scope; do not probe takeover.

## Required Preflight

- Read the approved experiment scope and inspect its executable entry points,
  build scripts and test targets for live effects. Building is not permission
  to launch a hook, overlay or window-control process.
- Record source revision plus relevant working-tree changes, artifact path
  and SHA-256, launch arguments, user/session and integrity. Bind the launched
  process to its executable and PID/start identity; a PID or filename alone
  is not ownership proof. Recheck identity before stop/kill or restoration.
- Capture only the owned test-window state needed to restore the approved
  resources (identities, geometry, visibility, styles). No routine full
  baseline capture/compare or protected-window inventory.
- Prove an accessible graceful-stop and exact-identity kill path first, using
  a non-hooking/non-hiding test process. Keep user mouse/Task Manager access
  and an out-of-hook recovery route available. Disable project dev autostart
  for crash probes; do not alter unrelated startup entries.
- Before a hiding/restyling experiment, prove the independent restore path
  with a bounded owned-window test. It must work after the primary process
  exits and restore only verified experiment-owned changes. Before broader
  hook use, prove release on disable/exit in the approved initial hook probe.
  Missing recovery commands or uncertain window identity block progression;
  proposed `tiler-windows` commands are not evidence that they exist or work.

## Recovery Ladder

Current CLI: `stop` requests verified owner exit; `emergency-stop` forces only
that exact verified owner. Both leave recovery state for independent `restore`.
`just stop` performs graceful stop then restore, resolving the current dev
payload pointer. Dev/test actors use Explorer's desktop broker, not the
protected Terminal tree.

1. Request graceful stop of the verified experiment owner. Check that hooks
   and overlays are released and affected owned windows return to recorded
   owned state.
2. If unresponsive, recheck executable/PID/start/session identity and terminate
   only that exact authorized test process. Never kill by broad name or guess.
3. Run the independently proven restore path. Revalidate window/process
   identity before restoring; reused HWNDs or PIDs must not authorize writes
   to another window. Process exit alone does not restore hidden windows.
4. If agent control is unavailable or identity cannot be established, stop
   agent actions and ask the user to use the out-of-hook recovery route,
   mouse/Task Manager or Ctrl+Alt+Del secure attention. An ordinary hook cannot
   replace that security path. Do not autonomously log off/reboot or claim
   that secure attention itself restores windows.

Verify owned resources after recovery. On uncertain ownership or failed
restoration, preserve evidence/residue and report the exact remaining state;
do not broaden cleanup or repeatedly restart the experiment.

## Input-Hook Rules

- Keep the installing thread's message loop running. Callbacks must return
  promptly: no blocking work, waits, synchronous logging or debugger pauses
  while the process has a live hook. Do not record raw keystrokes, typed text
  or application content; log bounded hook/action lifecycle summaries only.
- Microsoft documents that `LowLevelHooksTimeout` expiry can silently remove
  a low-level keyboard hook on Windows 7+. Windows 10 version 1709+ caps the
  timeout at 1000 ms. Do not change the timeout registry setting. Silent
  removal is neither a reliable recovery mechanism nor evidence of release;
  verify disable/exit behavior and physical delivery separately.
- Consume only the approved test chords. Product Meta/Win bindings take over
  Snap by default with a visible off setting; physical Snap/Start, key-down/up
  and disable/reversal evidence remain required. Sandbox redirected input or injected events do
  not prove the physical desktop's shortcut behavior.

## Agent Live-Test Practice

- A stray synthetic-input incident (keyboard priming into an unverified pre-existing foreground) occurred once; it is why the input-ownership invariant below exists.
- No synthetic keyboard or mouse input of any kind unless, immediately before
  each batch, the foreground HWND resolves to a process the test itself created.
  Bind creation provenance to executable/PID/start identity and revalidate the
  actual HWND-to-process mapping; an app name, new HWND, PID delta or existing
  shared application host is not creation proof. This includes priming keys,
  typing, motion, clicks, wheel, button/key releases and failure cleanup.
  Windows Terminal must never receive input. For every mouse batch, also verify
  `WindowFromPoint` at the target (current cursor for button-only events) and
  its root owner belong to a test-created process; capture alone is not proof.
  Negative virtual-desktop coordinates remain valid and must not bypass checks.
  Prefer acquisition with no input, such as an owner-granted
  `AllowSetForegroundWindow`; never prime an unverified foreground. Failed or
  uncertain verification aborts the batch with no input, never an elsewhere
  retry or fallback. Cleanup belongs in `finally` and obeys the same guards;
  if release is unsafe, report held state and stop for physical recovery.
  Input reaching the operator's terminal can interrupt the agent session. Dismiss
  menus without global keystrokes: click a verified owned test window or send
  an owned-window cancellation such as `WM_CANCELMODE`, then verify the menu
  is gone. Never leave a menu, dialog, or overlay open at a step boundary.
- Scope the tiler to the permitted test apps so it never manages terminals or
  other windows, for example:
  `mise exec -- just dev trace --scope-exe notepad.exe --scope-exe CalculatorApp.exe --scope-exe ApplicationFrameHost.exe --scope-exe mspaint.exe --scope-host-child ApplicationFrameHost.exe=CalculatorApp.exe`.
  Recovery and final cleanup: `mise exec -- just stop`, then confirm no owner,
  restored Mouse Snap/session settings, revealed hidden windows and a clean
  ledger.
- Desktop control runs through scripted PowerShell helpers (`Add-Type`
  P/Invoke SendInput/SetCursorPos, taskbar auto-hide changes via documented
  `SHAppBarMessage(ABM_SETSTATE)`, `System.Windows.Automation` dialogs,
  GetGuiResources handle checks); no special desktop-control tooling is
  required. Helper-only state changes stay inside the approved scope with a
  captured preimage and restore; the product pager itself only reads the
  switch (ABM_GETSTATE). This grants no new mutation authorization.
  ABM_SETSTATE: [Microsoft SHAppBarMessage](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/nf-shellapi-shappbarmessage).
- Reusable bounded-leg helpers are in
  [windows-live-lib.ps1](../scripts/windows-live-lib.ps1) (dot-source only;
  sourcing performs no live action). `mise exec -- just live-lib-check` and
  `mise exec -- just live-lib-mock` run offline parser/seam and fault-injection
  checks. Drivers must call leg cleanup and final cleanup from `finally`;
  the library does not launch a journey or replace its recovery procedure.
- The retired mouse-drag driver's mock covered containment, not live behavior.
  Keep input-dependent journeys manual until a replacement receives
  independent invariant review and proves foreground/cursor/caption stability
  on test-created windows under the scoped owner. Do not reuse the retired
  driver's priming methods.
- Never fall back to clicks: one pre-guard fallback click reached the operator
  terminal without injected keys. Park the leg instead.
- A restorable preimage is an actual settings byte copy plus taskbar auto-hide
  and Mouse Snap/SPI state, not hashes or visibility alone.
- Helper lifetimes must cover the whole journey; mid-leg expiry invalidates
  that leg.
- Use system-aware/PMv2 helpers for exact geometry: unaware windows show a
  one-pixel host-side offset at non-100% scale (host constraint; baseline
  `9fa32420`), not adapter error.
- Absolute injected mouse coordinates normalized against the virtual desktop
  require `MOUSEEVENTF_VIRTUALDESK` with `MOUSEEVENTF_ABSOLUTE`. Without it,
  Windows maps onto the primary output only. Verify cursor readback and the
  exact owned hit target before any button event; a requested point is not
  evidence that the pointer reached the other output.
- The absolute range maps 0..65535 across the virtual desktop, so each pixel
  owns an interval of normalised values. Encode the interval midpoint and
  forward-check the round trip before sending; truncating or interval-edge
  encodings can read back 1 px off and park a guarded leg. Treat a 1 px
  readback miss as a mapping defect, never a reason to loosen exact readback.
- Fixture min/max track size limits resizing, not caption moves. To hold a
  frame still during a drag, clamp translation in `WM_MOVING` on the mover and
  prove the hold with independent cursor and native-frame readbacks.
- PowerShell names are case-insensitive: a `$leg` loop variable is the same
  variable as a typed `[string]$Leg` parameter and coerces what it holds.
  Never reuse a parameter name, and run offline dry seams with the real
  typed parameter scope. Canonicalise executable paths with
  `(Get-Item -LiteralPath ...).FullName` before comparing them with a
  process `.Path`; forward-slash literals never match.
- Injected Win+M bypasses the owner entirely; shortcut chords stay physical
  and user-owned.
- Exhaustion fixtures use few large-declared-minimum helpers: a default-policy
  500-arrival roster never exhausted, so shrink victims never prove fresh
  no-space.
- The normal owner ignores injected keyboard input. Agent journeys use the
  exact-owner test CLI controls (`workspace --float`/`--sticky`/
  `--fullscreen`, select/send), tray callbacks or injected mouse input;
  keyboard shortcut journeys remain physical and user-owned. Keyboard-resize
  and OS-owned chords such as Win+M stay physical for the same reason;
  synthetic input cannot drive them. Never weaken window-scope filters for
  tests; scope to fixture windows instead. User 2026-10-29: that rule concerns
  window filters, not the injected-input filter; synthetic keypresses are
  acceptable in principle, but a stray key (especially Esc) reaching an agent
  terminal can disrupt or cancel the agent session, as has happened before.
- User 2026-10-20 accepted: `directional (--move|--focus) --direction
  (left|right|up|down)` queues one exact-owner request on the normal owner,
  resolves the live foreground and invokes the production directional handler
  without keyboard injection. It does not require keyboard takeover;
  production origin/lifetime/scope/arrival gates remain.
  Use the exact running executable, one request at a time; join its
  `directional` / `edge: cli` dispatch line to the production outcome and
  independent readbacks. CLI stdout is queue acceptance, not completion or
  physical shortcut evidence. Include `directional.request` in final residue
  checks alongside the existing control markers.
- User 2026-10-20 accepted: `send-output (--follow|--stay) --direction
  (left|right|up|down)` uses the same exact-owner, normal-owner-only control
  boundary and the existing production explicit-output-send handler. It retains
  proof/suspension/origin/lifetime/scope/topology/arrival gates and leaves
  injected-key filtering unchanged. Join its serial `send-output` / `edge: cli`
  wrapper to production `workspace-output` outcomes and independent frames;
  queue acceptance is not completion. Include `send-output.request` in final
  residue checks. A membership-only floating arrival can retain a frame on
  another output; the dispatch gate recognizes only proven admitted floats
  across that home/physical mismatch. Wrong-origin tiles and stale subjects
  still refuse. This is not permission to change output-targeting policy.
- **User-approved 2026-10-26:** dev-only `migrate-workspace
  --direction (left|right|up|down)` mirrors the exact-owner, normal-owner-only
  control boundary and invokes the production whole-workspace migration
  handler. Suspension, scope and topology fences remain.
  Source resolution uses the same live output context as the migration chord.
  It adds no binding, default chord, input hook or injected-key exception.
  Join its serial `migrate-workspace` / `edge: cli` dispatch to
  `workspace-migrate`, the retained Migration and refill View operations, and
  independent member/frame/view/focus readbacks. Queue acceptance and
  `migrate-applied` do not establish native completion. Include
  `migrate-workspace.request` in final residue checks. Controls are polled on
  owner ticks; an idle queued request is not proof of dispatch. Do not use a
  post-migration numbered select as a supposedly harmless wake: indices refer
  to the changed ring and can switch views.
- For timing measurements, use the optimised payload via `mise exec -- pwsh -NoProfile -File scripts/windows-dev.ps1 -Action dev -Mode trace -Release -TileArgs '--scope-exe tiler-live-fixture.exe'` (omit `-Mode trace` for trace-off measurements); the default build remains debug.
- Trace runs write run logs and provenance sidecars to
  `%LOCALAPPDATA%\omnitiler\session-1\`. Input queue age, owner work and
  render/drag-preview activity are summarized at most once per second, with
  immediate throttled outlier lines.
- Fixture conventions: numbered workspace operations are one-based and `0`
  selects the trailing empty workspace; opaque workspace tokens are creation
  identities, not ordinals; `float-mismatch` reports successful floating
  settlement with a frame delta. Compare native rectangles in one coordinate
  convention (do not mix DPI-virtualized and physical values).
- Core-world trace oracles: decode JSON before comparing output ids. Selection
  follows the configured cursor/focus target, not necessarily foreground; only
  resolved selection diagnostics identify that target. Legacy send `workspace`
  diagnostics can carry a cached output: join raw `world-apply` member/view
  rows and native observations instead. Already-proven no-write arrivals emit
  no attempt row. Prove retirement with a fresh accepted reply containing an
  empty `desired_transfers` and zero omitted rows, not quiet-log absence;
  rejected no-op focus probes have no desired snapshot. Emptied workspace
  pruning can change ordinals, and default migration refills the trailing empty
  rather than revealing an occupied hidden workspace.
- `world-apply` accepted-desire rows: `desired_windows` (separate
  `allocation` vs `effective_frame`, per-property authority, `floating`,
  homing, `frame_op`/`automatic_clear_pending`), `desired_outputs` (core-owned logical
  views), and `desired_workspaces` ride the exact accepted reply, distinct
  from mechanical `members`/`views`/`clears`/`frames` attempt rows
  (`pre`/`post`/`base` proof) and terminal `operation_settled` verdicts.
  `desired_geometry` screen rows (`output`, `full`/`work`, `gap`,
  `outer_gap`, `complete`, `primary`) ride the dispatched report only on a
  proven report/reply binding, with `geometry_status: paired` and numeric
  `desired_geometry_omitted`; a mismatched report emits empty geometry, a
  null omission (never a valid zero), `geometry_status: mismatch`, and the
  presented `geometry_report` provenance. Every section caps rows with honest
  `*_omitted` counts. `delivery` is the freshness gate (`accepted` fresh,
  `duplicate` cached with no new revision, `command-consumed` fresh
  observation with an already-consumed command and no re-execution): never
  read a `duplicate` row as fresh acceptance. Quiet-row absence is never
  settlement: only terminal events on an emitted row prove a binding retired.

## Fixture-First Live Tests

- Agent live legs test fixture windows only, scoped fixture-only, on
  workspaces >n (n inventoried fresh each run, never hardcoded). Start the
  fixture (`tiler-live-fixture serve`, pipe announcement), then scope the
  tiler before any mutation, e.g.
  `mise exec -- just tile --user-start --scope-exe tiler-live-fixture.exe ...`
  so only the fixture executable is managed; foreign windows stay untouched
  by construction. Full protocol, flags, fields and limits are in the
  [fixture README](../crates/tiler-live-fixture/README.md).
- Foreign (non-fixture) applications are only for application-specific
  investigations after first trying the fixture, with the approved scope
  naming them explicitly. Rationale: fixture windows are predictable,
  controllable and observable (caller ids, observed predicates, per-field
  outcomes), and fixture-only scope protects the operator desktop.
- Native Windows standalone and fixture-only integrated smoke passed on both
  outputs (2026-10-20): dynamic controls, directional focus/move, cross-output
  send/follow and workspace roundtrips, with independent native readbacks and
  clean teardown. The [fixture README](../crates/tiler-live-fixture/README.md#windows-live-evidence-2026-10-20)
  records coverage and limits. macOS standalone and integrated coverage are
  recorded there separately; Windows evidence does not establish macOS behavior.
- Use PMv2 physical rectangles throughout and distinguish client, outer and
  DWM frames. Cross-DPI placement can change physical client size; set exact
  size after placement and wait on observed geometry. Fullscreen mode remains
  unknown in fixture observations on Windows: confirm monitor-sized native
  frames rather than waiting on a cached mode. Min/max are track hints, not
  programmatic resize clamps; decoration changes need frame/client readback,
  not style bits alone. Ignore auxiliary winit/IME windows when joining IDs.
- Short first-use checklist: isolate (private run dir, fixture-only scope,
  user hand-over per leg); prove identity (announced pipe name plus PID,
  fixture caller ids, no Terminal/operator windows in scope); read back
  (`get` observed predicates, never accepted-setter echoes); clean up
  (`shutdown`, remove only the owned run dir -- the pipe endpoint is
  kernel-namespace, no file to delete -- `just stop`, verify owned resources
  and clean ledger).

### Fixture window recovery check

The opt-in lifecycle test commits one fixture window claim to an isolated
ledger, hides the window through the fixture, then uses the product reveal
path to verify the same window is visible at the original geometry and the
claim is retired. It does not start the tiler owner or exercise forced loss.

```powershell
mise exec -- cargo build --locked -p tiler-live-fixture
$env:TILER_LIVE_FIXTURE_EXE = (Resolve-Path target/debug/tiler-live-fixture.exe).Path
mise exec -- cargo test --locked -p tiler-windows --lib hidden_fixture_window_revealed -- --ignored
```

## Sandbox Registry And Policy Experiments (deferred to Phase 4)

- Registry/policy mutations are allowed only inside Windows Sandbox and only
  for the separately approved experiment. Sandbox use stays deferred to
  Phase 4 clean-runtime and guest-only experiments; historical 2026-09-30
  preflight state is not current proof. Confirm the command/process and
  target registry belong to the guest, not the host. If Sandbox is unavailable,
  defer; a separate account on the daily host is not this isolation boundary.
- Record the exact key/value preimage, including absence, type and contents.
  Bound the write, read back the result, then restore the exact preimage and
  verify both readback and the relevant behavior. Do not delete whole keys
  or overwrite drift from another owner to force restoration.
- Win+L policy can disable locking more broadly than one chord. Guest policy
  or locking-API results do not prove Win+L reaches the guest or that a
  replacement lock path works. Keep host locking unchanged; do not test
  secure-desktop takeover. Discarding a stuck guest contains the experiment,
  but is not proof that exact restoration succeeded.
- Use only the approved read-only payload mapping; no writable mapping of
  host settings, home or checkout. Preserve needed evidence before closing
  the disposable guest. Do not assume guest display/input/integrity behavior
  matches the physical host; use the runbook's isolation limits.

## Live Evidence

- Record date/OS build, physical host versus Sandbox, source
  and artifact identity, relevant owned preimages, bounded operations, stop/crash
  outcome and owned-restoration readbacks. Keep resource identifiers in the scoped
  test record; omit titles, application content, secrets, raw input logs, and
  session-control details.
- An API return, exit status, missing error or visual appearance alone is not
  feature evidence. Distinguish requested actions, observed effects, owned
  restoration and uncertainty; retain the machine responses that gate them.
- Physical shortcut/display/game acceptance remains user-owned. Record what
  was actually observed; Sandbox, synthetic input and hosted CI are not
  substitutes. Game/elevation/secure-desktop journeys need a later separately
  approved procedure, not an expansion of this initial protocol.
- Stop the leg on a crash-class surprise, repeated non-fixture actuation from
  filter failure, a real product/contract decision, or inability to safely
  establish ownership/identity or clean only exact owned resources; never
  broaden cleanup to compensate. Baseline drift alone never stops a leg.
  Revise the protocol from accepted Phase 1
  findings before relying on newly discovered behavior.
- Use a unique evidence directory per journey; reused screenshot filenames
  overwrite prior journey evidence.
- Independently verify screenshot/appearance conclusions; one pager miniature
  'missing' reading was an analysis error.
- External evidence groups stay on the run host, never in the repository;
  records here summarize them.
- Sequential per-window visibility confirmation serializes each app response
  latency (workspace switches observed around 0.5-1.3 s); posting all effects
  then confirming together under one event-driven deadline reduced this
  (around 0.1 s). Treat the figures as observed, not guaranteed.
- Process CPU-time sampling quantizes coarsely (around 7.8 ms/sample); treat
  near-zero idle-cost readings as granularity-limited, not proven zero.

### Transient Raw Input drag demand (2026-12-18)

Native Windows 11 build 26300, fixture-only management on a freshly empty
workspace, FFC and cursor warp off. Guarded injected mouse input was used,
not user-operated physical input. Compared trace builds of the same drag
demand with the 100 ms deadline present and with both the deadline and the
open-gesture wake promotion disabled locally. Exact build provenance,
guarded readbacks and traces were retained outside the repository.

| Gesture | Timer present | Timer disabled locally |
| --- | --- | --- |
| Ordinary caption move | Native frame moved. Two pre-END preview rectangles, a joined paint acknowledgement, committed END and native tile swap. | Both preview rectangles were independently visible before END; END committed and swapped the tiles. Only the first rectangle had a joined paint acknowledgement. |
| Clamped caption move | At all sampled guarded points, frame deltas matched pointer deltas. No pinned-frame interval qualified; the gesture was cancelled without changing tile order. | The frame followed the first move. The next guarded point hid the preview as refused, with no further posts before cancellation. No pinned-frame interval qualified. |
| Outline-only move | Show-contents-off readback and unchanged native frame during the hold; two pre-END preview rectangles and a committed END with a native swap. The shown acknowledgement lacked a correlation. | The frame stayed fixed and both preview rectangles were independently visible before END. END committed and swapped the tiles. Only the first rectangle had a joined paint acknowledgement; a release-adjacent location event prevents attributing the whole hold solely to Raw Input. |

The timer-present holds showed no gesture deadline expiry and about 350-445
owner wake-attribution rows per second, almost all staged. With the deadline
and promotion disabled, the ordinary and outline holds showed about 21 and
24 rows per second, respectively, including staged and notification activity.
These are trace rows, not process-wide wake counts. The staged activity and
missing paint joins are evidence gaps, not proof of failed rendering. Keep
the gesture deadline and its expiry-driven sampling until the
[drag timer removal gate](changes/windows-jank-g3.md#windows-drag-motion--resolved-user-2026-12-17)
passes. Guarded injected-mouse fixture trials on a physical Windows host
suffice for that gate; the holds above did not prove a genuinely pinned clamp.

Additional source attribution on one timer-present ordinary hold found 822
pager-sync-only rows out of 831 in 2.015 s. No gesture deadline expired.
Intake sync presented the last reply; preview refresh accepted a fresh
observation before deciding whether to post a rectangle, leaving pager sync
pending again. This also occurred after a refused preview, with no rectangle
post. The [matched recheck](#matched-staged-drag-wake-recheck-2026-12-19)
isolates the sampling gate without removing the deadline.

Graceful stop and independent restore left neither owned process running or
a button held. Settings bytes, Mouse Snap, taskbar state and the native
show-contents setting matched their preimages.

### Timer-present drag wake recheck (2026-12-18)

Two trace builds of the same revision differed only in whether an open
gesture promoted a wake to preview sampling without a genuine deadline
expiry. Both retained the armed 100 ms deadline. The fixture-only runs
used a freshly empty workspace, identical geometry and FFC and cursor
warp off. A fresh native occupancy read and a cold-start logical ring
put pre-existing windows no later than the initial workspace; the fixture
pair moved beyond it. The outline runs verified show-contents was off.

Both move types on both builds refused at the first preview target:
no preview rectangle was posted and no paint could be joined. The
guarded release ended each gesture with a refused drop and no tile swap.
The second target, fixed-frame outline hold and visible-preview acceptance
were not reached. These runs do not establish timer removal or clamp coverage.

The following is a diagnostic comparison of equal two-second windows
starting one second after the first refusal, not matched holds over a
valid preview. Columns show owner wake-attribution rows per second;
genuine gesture timeouts were 18 per window with the fix and zero with
old promotion. No location or input-wait rows occurred in these windows.

| Build and caption move | Pager-sync ACK / timeout | Gesture timeout | Pager timeout | Total rows/s |
| --- | ---: | ---: | ---: | ---: |
| Old promotion, ordinary | 187.5 / 187.5 | 0 | 0 | 375 |
| Expiry-only, ordinary | 9.5 / 9.5 | 9 | 0.5 | 28.5 |
| Old promotion, outline | 189.5 / 189.5 | 0 | 0 | 379 |
| Expiry-only, outline | 9 / 9 | 9 | 0 | 27 |

This shows that the fix removed the sustained pager-sync feedback after a
refusal; timer-driven sampling and associated pager sync remained. These
are not process-wide wake counts. No two-target hold or committed drop
qualified; see the [follow-up](#matched-staged-drag-wake-recheck-2026-12-19).
Independent restoration and hook-release checks passed. Final readbacks
showed matching settings bytes, Mouse Snap, taskbar state and native
show-contents setting, no held mouse button, no owned process and no ledger
or pending control request.

### Matched staged drag wake recheck (2026-12-19)

Passed the timer-present matched comparison. Both release trace builds
came from `41f3d0bc`, so both had the hidden-close fix needed for the
shared reset. They used the same fixture and attribution code and retained
the armed 100 ms deadline. Only the old-promotion build removed the
gesture-expiry condition from `09b51486`. Both owners managed only
fixtures, with FFC and cursor warp off.

Initial preflights stopped before input on trace rectangle decoding and a
Win32 rectangle type binding. A follow-up moved the pair to the empty
workspace, but pruning the vacated source renumbered the destination below
the harness's ordinal guard. A fixture sentinel kept the occupied source
in the ring, and native occupancy and pair placement then passed. The
pointer-only proof first parked on a one-pixel absolute-move mismatch.
With PMv2 coordinates and an interior-bin absolute mapping, the reviewed
driver proved exact cursor, owned foreground and caption hit over two
seconds on mixed-scale outputs, without a button or keyboard event.

In the fixed-build ordinary diagnosis, an orthogonal edge inside the
sibling and its far edge along the existing split each produced a distinct,
independently visible pre-END preview. The sibling centre had no visible
preview. END committed and independent native frame readbacks proved the
tile swap. The exact cursor point in the earlier refused runs remains
unverified; the centre result establishes a refusal mechanism, not the
historical aim point.

The initial `e977acef` runs stopped before comparison: first the native
clear check mishandled an empty result, then a closed sentinel retained an
`unreadable` workspace hold. On `41f3d0bc` the shared reset passed. Every
leg started with the pair alone on a fresh workspace, identical native
tile frames and no unsettled holds. Both aims gave distinct native
previews in all four legs. END committed, independent native frames
confirmed the swap, and post-END inspection found zero visible previews
without errors. Both outline legs read back show-contents off before and
after END and held the native mover frame fixed until release.

Owner wake-attribution rates from the equal two-second second-target
holds:

| Build and modality | All rows/s | Pager-sync rows/s | Gesture timeouts/s | Pager timeouts/s | Shared notify/s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Old promotion, ordinary | 1137 | 1137 | 0 | 0 | 1.5 |
| Expiry-only, ordinary | 38 | 18.5 | 9 | 0.5 | 1.5 |
| Old promotion, outline | 1147.5 | 1147.5 | 0 | 0 | 0 |
| Expiry-only, outline | 38 | 18.5 | 9 | 0.5 | 1.5 |

All old-promotion rows had staged wait source. Each expiry-only hold had
37 staged, 37 gesture and 2 pager wait rows; the 37 staged pager-sync
rows comprised 19 ACK and 18 timeout returns. The change cut owner wake
rows by about 97% in both modalities without losing native preview or
commit. None of the holds recorded effective location rows. Shared notify
returns do not establish Raw Input claims. Preview posts, joined ACK rows
and paint rows were counted separately; a shared tick correlation is not
a unique paint join. The old outline leg showed native previews and paint
rows despite no joined ACKs.

**Hidden workspace close (2026-12-19):** With `cb5f7036` and `41f3d0bc`,
the shared reset observed zero managed windows after close. The next
accepted world omitted the closed sentinel and its hold before a new
sentinel was admitted and settled. This verifies closed-sentinel
retirement, not HWND recycling.

Cleanup verified no owner, fixture windows, held button, ledger or pending
control request; settings bytes, Mouse Snap, show-contents and taskbar state
matched their preimages. Both builds included `ba742b57`, but no enumeration
failure occurred during these legs. The timer stayed enabled for this
comparison.

### Timer-free drag removal gate (2026-12-19)

The [drag removal gate](changes/windows-jank-g3.md#windows-drag-motion--resolved-user-2026-12-17)
passed on a physical Windows host with guarded injected mouse input,
fixture-only management, FFC and cursor warp off. The release trace owner
was built from `b8cd4fe3` (SHA-256 prefix `aa418b040ac2e3d0`), with only the
armed gesture deadline omitted locally. Raw Input demand and the
expiry-driven sampling predicate were unchanged. The product timer was
still enabled when this gate was run.

| Drag | Distinct native previews / joined paint ACKs before release | Pointer / native frame displacement between held aims, px | Committed END / native swap / preview clear | Owner wake rows/s, first / second hold |
| --- | --- | --- | --- | ---: |
| Ordinary | 2 / 2 | (+426, +460) / (+426, +460) | Yes / yes / yes | 0.5 / 2 |
| Outline-only | 2 / 2 | (+426, +460) / (0, 0) | Yes / yes / yes | 0.5 / 2 |
| Fully pinned clamp | 2 / 2 | (+426, +460) / (0, 0) | No / no / yes | 0.5 / 1.5 |
| Bounded clamp | 2 / 2 | (+426, +460) / (0, 0) | Yes / yes / yes | 0.5 / 2 |

Show-contents read back off before and after release in the outline leg
and on in both clamp legs. In the fully pinned fixture the native frame
never left its START rectangle. The native END logged `gesture-no-change`,
matching the [exact START-frame equality check](../crates/tiler-windows/src/tiling_sys/gesture_tick.rs#L374),
despite both preview ACKs. The bounded fixture constrained native
`WM_MOVING` translation to 32 px per axis from START on the mover alone.
It moved (+32, +32) px from START, then held the same native outer and
visible rectangles across both aims while the independently read cursor
moved (+426, +460) px. This qualifies as a pinned hold and allowed END
to commit. Preview clearance was independently read as zero visible
after the finish hide. Wake rates are attribution rows from equal
two-second interior windows, not process-wide wake counts. No gesture
deadline expiry or effective location row occurred in those windows;
shared notify returns do not count as exact Raw Input claims.

The second-zone ACK gap reproduced in the earlier timer-present traces
as a logging and join gap: geometry-only changes retain the renderer
transition key, so the later zone's ACK is sampled in a
`render-frame-summary` rather than logged as a separate `drag-preview`
transition. A tick correlation can be shared by both zones and does
not distinguish them. The exact December 18 timer-free rows were not
available for replay. In these trials each second zone was proved by a
pre-release summary sample tagged `source: ack`; each first zone had a
transition ACK. The join used the mover token and applied rectangle,
an earlier post with an unambiguous gesture and preview ID for that
rectangle, and independent visibility of the owner preview during the
corresponding hold. This joins ACKs at zone level, not individual
posts to renderer generations.

All trials stopped cleanly and restored the captured settings, Mouse
Snap, show-contents and taskbar state. User-operated drag feel remains
part of the separate physical 0.1 battery.

The product timer was removed in `95468311`. An ordinary guarded drag
on that release build (SHA-256 prefix `4f47a83ba1214562`) matched the
trial: both pre-release zones were visible and had joined paint ACKs,
END committed and swapped the tiles, and the preview cleared. The two
holds recorded 0.5 and 2 owner wake rows/s. Cleanup restored the
captured settings.

### Fixture settlement stalls (2026-12-18)

The [settlement live leg](changes/windows-jank-g3.md#live-results-2026-12-18)
records three responsive samples per size and direction, and separate
paused-target switch and reflow samples. Both responsive 10-window cases
exceeded the 16-33 ms owner budget: switch even under a favourable bound
on the unmeasured CLI preamble, and reflow on its inclusive observation
turn. The results do not establish physical G3 or heavy-app behaviour.

Hook facts: [Microsoft LowLevelKeyboardProc](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc),
checked 2026-09-30; other setup/API evidence is linked from the runbook.
