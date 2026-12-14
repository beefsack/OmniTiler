# Live macOS Testing Guide

Read this guide before planning or running live macOS work. It is the
repository's safety and operational contract; it does not grant mutation
authorization. No build, successful preflight, or prior authorization on
another platform grants live macOS scope. Live work needs user authorization,
which may be standing for the session.

For native tools, permissions, signing identity, and sandbox limitations,
use the [macOS development environment](macos-dev-environment.md). Product
scope remains in [macOS decisions](./decisions/platforms.md#platform-scope).
Tier 2 (public plus scoped private APIs, SIP left enabled) is the only
selected route; Dock injection and SIP reduction are out of scope.

## Safety Boundary

- Live work needs user authorization, which may be standing for the session.
  Record the permitted
  environment, resources, operations, and end condition before execution in
  ephemeral operational notes; repository records contain work and evidence,
  never session permissions, grants, or other session controls.
  KWin and Windows authorization do not carry over.
- Durable default (user 2026-11-06): n is the max occupied Space ordinal across
  the relevant inventory, inventoried fresh each run and never hardcoded;
  occupancy counts non-fixture native windows too, but that is occupancy only,
  never a full protected-window inventory; run tests on Spaces >n; use the live
  fixture with the exact platform scope so only fixture windows are managed.
  All-desktop/sticky membership is recorded as observed, never fabricated;
  unsupported outcomes stay TBD. The user accepts incidental stray effects on
  existing windows, so no routine baseline capture/compare, exact-restoration
  proof, protected-window inventory, or stop-on-baseline surprise. Stop on a
  crash-class surprise, a filter failure causing repeated non-fixture actuation,
  a real product/contract decision, or inability to safely establish ownership
  or clean only exact owned resources. Baseline drift alone never stops a leg.
- Crash-class probes (forced-crash/recovery) stay bounded to exact verified
  owned resources with the independently proven restore path first; no
  virtualized macOS isolation is claimed. TCC, secure-desktop, elevation, lock-state
  and hook rules below are not weakened.
- Agent tests use identified, owned disposable test windows and Spaces
  only. Ordinary application acceptance is user-run dogfooding. An event
  tap is a session-wide effect even when testing one window; approval must
  bound the intercepted chords, tap placement, and test duration.
- Preserve unrelated windows, applications, Spaces, displays, settings,
  and processes. No broad cleanup, process-name kills, login-item or
  autostart changes, logoff/restart, or security-policy exclusions. The
  user performs physical input, observations, and session boundaries;
  agents do not synthesize those acceptance results.
- Never quit, terminate or close a process or window the run did not create,
  including a pre-existing windowless application during fixture recovery.
  Creating a document in an existing application does not confer ownership of
  its process or other windows.
- Never disable SIP or Gatekeeper, never inject into Dock or another
  process, and never write synthetic input to a window that is not an
  identified owned test window. Games and anti-cheat contexts, elevated or
  otherwise protected windows, fullscreen native Spaces under test by the
  user, and the lock screen are outside these experiments. Run as an
  ordinary user session, not elevated. Stop the experiment if those classes
  enter its scope; do not probe takeover.
- The terminal hosting the controlling agent session is absolutely
  protected: never move, resize, hide, minimize, close, quit, Space-move,
  or send keys or events to it, even when it appears to be an owned
  window. If the hosting terminal cannot be distinguished with certainty,
  stop and ask the user before any window-affecting step.
- Keep raw before/after records (PID, window ID, layer, onscreen, bounds) for
  every protected window, not just counts. CG bounds sampled while Mission
  Control is shown reflect its scaled thumbnails, not real moves: re-sample
  after Mission Control has closed before declaring drift, and stop on drift
  that persists.

## Required Preflight

- Read the approved experiment scope and inspect its executable entry
  points, build and signing steps, bundle identity, and test targets for
  live effects. Building or signing is not permission to launch a tap,
  overlay, or window-control process.
- Record source revision plus relevant working-tree changes, artifact path
  and SHA-256, bundle ID, signing identity and designated requirement,
  launch arguments, and graphical session. Bind the launched process to
   its executable, PID, and start identity; a PID, window ID, or filename
   alone is not ownership proof. Recheck identity before stop, kill, or
   restoration.
   For a directly spawned owned helper, the unreaped `std::process::Child`
   plus its PID and per-run nonce returned over that child's own pipe bind
   the run; a LaunchServices launch-date token is not required. Verify Child
   liveness and a fresh CG owner-PID/window join at each action. A separate
   command without that Child must freshly match the helper's nonce title
   (CG, or bounded AX when trusted), as well as its executable and PID;
   caller-to-record nonce equality alone does not prevent PID reuse.
- Capture only the owned test-window state needed to restore the approved
  resources (owning PID, AX/CG identity join, geometry, Space, focus, and
  only the owned settings changed). No routine full baseline capture/compare
  or protected-window inventory.
- Prove an accessible graceful-stop and exact-identity kill path first,
  using a non-tapping, non-hiding test process. Keep user mouse, keyboard,
  Force Quit, and Activity Monitor access available, plus an out-of-tap
  recovery route. Disable project login-item or autostart entries for
  crash probes; do not alter unrelated startup entries.
- Before a hiding, Space-move, or restyling experiment, prove the
  independent restore path with a bounded owned-window test. It must work
  after the primary process exits and restore only verified
  experiment-owned changes, including geometry carried in the preimage.
  Before broader tap use, prove release on disable and exit in the
  approved initial tap probe. Missing recovery commands or uncertain
  window, process, or Space identity block progression; proposed probe
  commands are not evidence that they exist or work.
- Confirm the stable signing identity before any TCC-dependent run: fixed
  bundle ID, fixed install path, and one persistent signing identity,
  with `codesign` display and designated-requirement output recorded. A
  rebuilt ad-hoc binary may lose TCC grants; path stability alone is not
  proof.
- Launch TCC-dependent probes through LaunchServices, attributed to the signed
  bundle, rather than executing its binary from the shell. Direct execution
  inherits the terminal's responsible-process attribution: `ax_trusted:false`
  there does not establish that the bundle lacks consent. Use
  `mise exec -- just preflight-app` and `mise exec -- just launch -- <args>`.
  The underlying route is `open -n --stdout <file> --stderr <file>
  target/macos/OmniTilerProbe.app --args <args>`. `open -W` failed for this
  bundle; the launch wrapper polls output and process quiescence with a bounded
  deadline. It cannot observe the app's exit status: inspect the JSON outcome,
  not the wrapper status alone. After rebuilding, require `ax_trusted:true`
  through this route before AX effects; a lost grant is a stop condition.
- Use fresh `--stdout` and `--stderr` file paths for every `open` launch.
  Observed behavior: `open` appends to existing files; a rerun's stderr was
  appended to the previous run's file, mixing captures.
- Duration limits: `tile --seconds` accepts scoped `1..=120`, or unscoped
  `0..=120` with `0` meaning unbounded
  ([validation](../crates/tiler-macos/src/tile.rs#L223-L249),
  `MAX_TILE_SECONDS = MAX_PROBE_SECONDS`). General bounded probes use `1..=120`
  ([config](../crates/tiler-macos/src/config.rs#L100-L107)); the separate
  `MAX_TAP_SECONDS = 30` limits `validate_intercept` to `1..=30`
  ([input](../crates/tiler-macos/src/input.rs#L108-L114)). Split longer bounded
  captures into several runs; do not substitute an unbounded run.

## Recovery Ladder

1. Request graceful stop of the verified experiment owner. Check that taps
   and overlays are released and affected owned windows return to
   recorded owned geometry, Space, visibility, and focus.
2. If unresponsive, recheck executable, bundle ID, PID, start, and session
   identity and terminate only that exact authorized test process. Never
   kill by broad name or guess.
3. Run the independently proven restore path. Revalidate window, process,
   and Space identity before restoring; reused window IDs or PIDs must not
   authorize writes to another window. Process exit alone does not restore
   hidden, parked, or Space-moved windows.
4. If agent control is unavailable or identity cannot be established, stop
   agent actions and ask the user to use the out-of-tap recovery route
   (physical keyboard and mouse, Force Quit or Activity Monitor, alternate
   Space or display). Do not autonomously log off, restart, or claim that
   an OS attention path itself restores windows.

Verify owned resources after recovery. On uncertain ownership or
failed restoration, preserve evidence and residue and report the exact
remaining state; do not broaden cleanup or repeatedly restart the
experiment.

## Event-Tap And Hotkey Rules

- Keep tap callbacks prompt: no blocking work, waits, synchronous logging,
  or debugger pauses while a tap is live. A disabled or timed-out tap is
  neither a reliable recovery mechanism nor evidence of release; verify
  disable and exit behavior plus physical delivery separately.
- Consume only the approved test chords. The event tap is the sole hotkey
  route; the Carbon registration/delivery diagnostic is retired. Use an
  intercepting tap only where suppression is proven needed and separately
  approved, with its consent requirements recorded per tap mode.
- Do not record raw keystrokes, typed text, window titles beyond what
  identity proof requires, or application content; log bounded
  tap-and-action lifecycle summaries only.
- Respect Secure Input and lock states: stop interception experiments when
  Secure Input is active rather than attempting to work around the
  blackout. Never synthesize system chords outside the approved owned
   test scope.

## User-Run Physical Checks

- User direction 2026-10-16: where automated live testing is hard, fiddly or
  unreliable, prefer user-run physical checks with a short procedure, bounded
  lifetime, explicit expected readbacks and cleanup. Do not invest in repeated
  synthetic substitutes for a physical-input or shell discriminator.
- A deliberately stalled callback is allowed only in the explicit bounded
  diagnostic fixture (`input-session --physical-stall --stall-once-ms`), never
  the product path. A real timeout notification, verified re-enable and
  subsequent suppression remain the strict fixture oracle. The physical run of
  2026-10-16 disabled the tap without any notification; health-check re-enable
  recovered it and is the accepted product route, so do not repeat the stall
  fixture expecting a notification without a changed hypothesis.
- User procedures must be copy-pasteable in any shell: no POSIX-only variable
  assignments, functions or subshell syntax; inline literal values instead.
- Agent live legs keep the display awake with a bounded `caffeinate -d` child,
  reaped afterwards; check the session lock state before each leg and stop on lock.
- Agents never run the unscoped `just dev` (it manages ordinary apps on each
  display's current Space, which can include the controlling terminal); use the
  scoped `just tile --scope ...` route. Stop only
  processes the leg started, by exact PID; never `pkill -f` or `killall` by name.
  Leave pre-existing processes (including another `caffeinate`) untouched.
- Screen capture needs the Screen Recording permission (and window access
  without the picker) for the terminal hosting the agent, and the grant only
  takes effect after that terminal restarts. Restarting it ends the agent
  session, so ask the user to grant and restart at a planned pause.
- Synthetic product chords for TextEdit legs use the diagnostic disposable-
  document route (documents in a run-owned temporary directory, refused when
  any other app is frontmost); the helper-ownership route remains for helpers.
- Launch physical probes through the signed bundle. Use the launcher's `--stream`
  option for real-time press instructions and a wrapper timeout longer than the
  probe budget. Ctrl+C stops this launch wrapper, not the LaunchServices child;
  wait for its bounded teardown before starting another probe. Inspect terminal
  JSON rather than inferring success from wrapper exit status.
- Working latency-measurement route: [user-run stage-timing captures](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/macos-responsiveness-investigation.md#user-run-bounded-captures) with `TILER_MACOS_STAGE_TIMING=1`.
- For a main-display blackout after a fullscreen-to-Desktop selection, run `just dev trace` and read the [pinned Mission Control presentation records](../crates/tiler-macos/src/mc_presentation_trace.rs) around the blackout.
  A refused press records its result but starts no sampler. A subsequent
  successful press supersedes the prior sampling window, so correlate
  samples using `press_ms`, not the presence or absence of later log lines.
- Current [physical procedure](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/macos-dogfood-hardening.md#user-run-physical-script)
  covers timeout recovery, manual Space transfers and the same-application
  focus/gap/logging dogfood recheck. Its Carbon delivery step is retired: the
  diagnostic code and `input-register` command have been removed; retain the
  recorded 0/3 physical-delivery result, but do not run that step.

## Fixture-First Live Tests

- Keep each new live test arm to about 250 non-test lines at review. Compose
  the shared safety and recovery primitives (`live_leg`, `owned_recovery`,
  `fixture_owned_space`); never copy their helpers into the arm. Keep
  fault-injection hooks out of the product runtime. Retire one-shot probes
  in the promotion commit or the immediate follow-up. Default to a
  copy-pasteable user-run check if it needs physical input, visual
  inspection, or more controller code than the bound.
- Agent live legs test fixture windows only, on Spaces >n (n inventoried
  fresh each run, never hardcoded). Start the fixture
  (`tiler-live-fixture serve`, Unix-socket announcement) and drive it over
  its control socket. Full protocol, flags, fields and limits are in the
  [fixture README](../crates/tiler-live-fixture/README.md).
- For scoped tests build with `mise exec -- just fixture-app 'OmniTiler Mac Dev'`
  (the existing persistent signer), verify with `fixture-verify`, and launch
  `target/macos/OmniTilerLiveFixture.app` through LaunchServices. The exact
  allowlist is `--scope io.github.omnitiler.live-fixture`; use no other app
  scopes in fixture-only legs. See the [bundle launch procedure and native
  evidence](../crates/tiler-live-fixture/README.md#macos-bundle-launch-and-scope).
  Native read-only scope inspection proved bundle identity, launch date and
  standard-window `Tile` classification. A subsequent fixture-scoped tap run
  verified one-to-three tiling, socket/native geometry, exact native focus,
  close/reflow and clean teardown; see the [integration evidence](../crates/tiler-live-fixture/README.md#macos-with-omnitiler-active-2026-10-20).
- Direct `cargo run`/binary launch still has no LaunchServices bundle entry
  (`APP_ID` is Linux-only) and cannot match a bundle allowlist. Keep the
  fixture bundle's regular activation policy: an accessory/`LSUIElement`
  bundle is excluded by classification. Do not weaken bundle or lifetime
  checks to admit directly spawned fixture processes.
- Compare socket physical inner size and outer position against native logical
  outer frames using the observed scale and measured chrome difference. Join
  caller IDs through native fixture sentinel titles and AX/CG window IDs;
  exclude auxiliary offscreen AppKit CG entries from caller-window counts.
- The existing `owned-post`/`owned-focus` diagnostic controls still authenticate
  legacy probe/helper records only; stay/trailing injections are TextEdit-only.
  They are not fixture input routes. The guarded `fixture-leg` controller
  owns fixture chord and workspace automation for its documented cases.
  Socket focus and resize, or a clean tap lifetime without deliveries, do
  not establish coverage of product chords outside those cases.
- The development-only `fixture-leg` controller is the guarded automation
  entrypoint; standalone `fixture-post`/`fixture-focus` refuse. It checks
  the fixture bundle and signing requirement before creating its receipt,
  and resolves each product bundle before recording a pending launch. It
  owns the launches and checks restoration after stopping the product.
  Space-mutating legs must first execute the owned away/return probe. Native
  product destinations are restricted to controller-created Spaces; creation
  is refused in the gated product and cleanup remains controller-owned.
  So a product Desktop append cannot be exercised through the fixture.
  Before a send or append leg, read the active display list: with a second
  active, non-mirrored display, the [single-display send fence](decisions/macos.md#managed-native-spaces-input-and-transfers)
  refuses sends before admission and the fixture refuses append setup.
  The protected-window check excludes only WindowServer's runtime cursor level; pointer-moving legs check their owned pointer preimage separately.
  An offline-accepted controller still needs its first native proof. A missing
  owned preimage, probe failure, permission shortfall, residue or mismatch stops the
  leg; never remove a pending receipt merely to retry.
  Successful cleanup clears the receipt only after explicit finish proves
  restoration and reaps the awake companion. Unwind cleanup retains the
  receipt even if best-effort restoration succeeds, and a failed detached
  fullscreen measurement retains its receipt even after proved restoration.
  The residue lists every owned Space
  whose removal was not proved, including those skipped after a refusal.
  A retained receipt may be archived manually when its cause is diagnosed,
  the mechanism that caused it has been removed, or an open backlog item
  records the failure and still needs its evidence. Preserve the evidence
  first, state which condition applies in the archive or recovery note,
  and move the receipt last. Delete an archived receipt once its findings
  are recorded in a change record or the backlog and no open item still
  needs its raw evidence (User 2026-12-01).
- Foreign (non-fixture) applications are only for application-specific
  investigations after first trying the fixture, with the approved scope
  naming them explicitly. Rationale: fixture windows are predictable,
  controllable and observable (caller ids, observed predicates, per-field
  outcomes), and fixture-only scope protects the operator desktop.
- The macOS probe target is retained only for proofs explicitly bound to it
  until ported; it is not the default for new agent legs.
- Short first-use checklist: isolate (private run dir, explicit fixture-only
  scope for any integrated leg, `caffeinate -d` bounded leg,
  user hand-over per leg); prove identity
  (announced socket path plus per-run nonce, fixture caller ids, fresh CG
  owner-PID join; never the hosting terminal); read back (AX/CG/Space membership,
  never dispatch returns alone); clean up (fixture `shutdown`, remove only
  owned socket/run dir, stop only leg-started PIDs by exact PID, verify
  owned resources and remaining residue).

### macOS 27 bridged send and post-append exit evidence

A single-display signed-fixture run with a disabled destination Desktop-N
holder verified one bridged send-follow. Product dispatch settled `Applied`;
independent reads found the subject's exact singleton destination membership,
the same SID current, and the same subject as the native `AXFocusedWindow`.
The holder stayed disabled without a settings write.

Two controller-owned trailing append runs verified the exact new SID and
Mission Control closure, but the production Dock `AXExposeExit` watcher did
not observe the notification within its 2 s bound. The second run serviced
the observer continuously on a separate thread during the append. Both
stopped before a swipe post. AX/CG closure is not proof of Dock exit, and
these controller runs did not launch the product's creation path. If the
product misses the same notification, it retains the append proof but leaves
the current Desktop unchanged; it does not replay the switch.

Two follow-up signed cycles on macOS 27 identified WindowManager as the
owner of the actual open `mc.display` tree before each append. Each cycle
armed observers on authenticated Dock and WindowManager application
elements before opening Mission Control and serviced them through the
append and for two seconds afterward. Dock accepted `AXExposeExit` but
delivered none. WindowManager rejected it as `kAXErrorNotificationUnsupported`.
Neither observer delivered any of its other registered candidates,
including Dock's Exposé entry notifications and WindowManager's application
element destruction and focus-element notifications. This does not rule out
notifications on child AX elements. The open AX group and WindowManager
presentation windows were visible before the press and absent after the
close. Each append was an exact one-SID extension with the source still
current; neither leg posted a swipe.

Two further signed cycles armed observers on the exact open `mc.display`
for the joined display, its `mc.spaces`, its add and list controls, and the
last pre-append Space button. The group had no enclosing `AXWindow` value
and WindowManager exposed zero `AXWindows`, so its CG presentation windows
had no AX window targets to subscribe to. Each cycle accepted four of 40
registrations: `AXSelectedChildrenChanged` on the display, group, and
list; `AXUIElementDestroyed` on the list only. All 36 others were
unsupported, including destruction on `mc.display`. None of the accepted
registrations delivered a callback through closure and a further two
seconds of run-loop servicing. Invalid-element responses at removal
confirmed the handles were no longer valid, not that an event was delivered.

The exact open tree was still present after the append press, and the
immediate SLS row still lacked the new SID. After the close request, the
first AX-absent reads were at 62 and 69 ms, while WindowManager CG
presentation windows remained. The first independently empty CG reads
were at 405 and 392 ms, respectively. These are sampled observations,
not notification times. WindowManager identity stayed stable and the
final row proved one new SID at the tail, with the source still current.
No swipe was posted. AX disappearance alone would have authorized a
switch while the presentation was still visible.

Neither changing the watch's application owner nor replacing it with one
of these element notifications establishes exact exit. An append-keyed
AX-and-CG disappearance check is a different fence, not equivalent to
`AXExposeExit`. Before adopting it, obtain approval and test that transient
or unreadable state, owner or tree replacement, an unrelated close, and
an unexpected post-append row all refuse without posting.

A separate controller-owned append verified that the production gesture
preparation refused with Space swipe disabled, posted nothing, and left
the source current and the appended row unchanged. It isolated preparation
after independently verifying Mission Control closure; the post-append Dock
watch had already held dispatch. This does not prove product creation,
adoption, or passage through the shared exit fence. Verify creation and
adoption in a user-run non-fixture leg; do not open the fixture creation gate.

The controller removed the exact owned Spaces and returned to Desktop 1
after each run. The disabled swipe preference values were restored exactly.

#### `CompositeReadback` qualification (single display)

On the macOS 27+ WindowManager-owned route only, `CompositeReadback` names
a weaker exit proof than Dock `AXExposeExit`. Before pressing the exact
`mc.spaces.add` control, bind it to the verified WindowManager PID. After
one accepted press, a fresh would-post check requires all of the following:

- The same authenticated PID's readable AX namespace has no `mc.display`
  node, including replacement nodes. A partial or unreadable tree refuses.
- A complete, title-free CG inventory has **zero** windows of that PID at
  `layer >= 0` on **any** display. No display bounds or onscreen filter is
  applied. Unknown ownership or an incomplete inventory refuses; an unknown
  layer for that PID counts as presentation, not absence.
- The fresh Space row is exactly the original row plus the owned new SID
  at its tail, the source is still current, and other rows and display
  identities are unchanged. The oldest read in the fresh sample set must
  be at most **25 ms** old at the would-be post decision.

The signed controller logged the following on one active display. Times
are sampled from the accepted add press, not Dock notifications or visible
animation completion.

| Leg | Observed result |
| --- | --- |
| Closed baseline | **220/220** samples showed AX and global CG absence: 20 before each of 11 trials, over 631-655 ms per trial. |
| Normal append and exit | **8/8** fresh checks would post, with no observed false refusals. First qualifying samples: **371, 387, 396, 399, 400, 402, 403, 408 ms** (median **399.5 ms**). Final sample-to-decision ages were **6-8 ms**. |
| Transient AX disappearance | **83/83** AX-absent, CG-present samples refused as `cg-present`, among 142 append samples across the trials. |
| Immediate Mission Control reopen | After a valid closed check, the controller reopened Mission Control; the open was verified **169 ms** after that check. The new sample refused as `ax-present` (age **7 ms**). |
| Unrelated window close while Mission Control was open | The owned fixture window on a disposable Desktop disappeared from CG. Mission Control remained open and the **7 ms** sample refused as `ax-present`. |
| Unexpected post-append row | A second, independently owned append changed the exact tail. The **6 ms** sample refused the first candidate as `topology-drift`. |

There were no observed false acceptances and **zero Dock swipe posts**.
Each invocation restored Desktop 1 and left no owned Space, window, or
process residue. The fixture never launched the product or enabled its
creation gate. At qualification time, production still kept the armed
Dock `AXExposeExit` gate and posted nothing when exact exit was not
observed. The polling result cannot prove internal WindowManager transition
teardown or rule out a reopen after sampling; the
[approved route](decisions/macos.md#managed-native-spaces-input-and-transfers)
does not treat the proofs as interchangeable.

To repeat, follow the signed bundle preflight and use `fixture-leg --chord
composite-readback --preset compatible --seconds 60 --signer '<fixture
designated requirement>'` with the signed launcher. Use each of
`composite-readback-reopen`, `composite-readback-unrelated-close`, and
`composite-readback-unexpected-row` alone for the negative trials. Begin
on Desktop 1. Check the reported verdict and clean teardown before the
next invocation; the launcher status is not proof of either.

#### `CompositeReadback` qualification (two extended displays)

The signed fixture now joins the active, non-mirrored displays to distinct
native Space rows, requires separate Spaces and Desktop 1 current on each,
and pins the append to the main display unless explicitly targeting its
unique sibling. The other row must remain unchanged. The AX and CG
absence checks still cover the entire WindowManager presentation, not
just the pinned display.

| Leg | Append samples / transient `cg-present` refusals | First would-post after press | Fresh age | Negative verdict (age) |
| --- | ---: | ---: | ---: | --- |
| Main: normal | 14 / 9 | 392 ms | 3 ms | N/A |
| Main: reopen | 14 / 9 | 389 ms | 3 ms | `ax-present` (4 ms) |
| Main: unrelated close | 25 / 9 | 771 ms | 4 ms | `ax-present` (4 ms) |
| Main: unexpected row | 14 / 8 | 373 ms | 4 ms | `topology-drift` (3 ms) |
| Secondary: normal | 13 / 8 | 386 ms | 4 ms | N/A |
| Secondary: reopen | 14 / 9 | 396 ms | 8 ms | `ax-present` (4 ms) |

All **120/120** closed-baseline samples had AX and global CG absence,
20 per invocation. Reopen was verified 184 ms after the closed proof on
the main display and 185 ms on the secondary. In the unrelated-close
case, the fixture independently proved the owned window gone from CG
while Mission Control was still open. All decision samples were within
the 25 ms freshness limit. There were no observed false acceptances and
**zero Dock swipe posts**. Every leg restored Desktop 1 on both displays,
closed Mission Control, and left no owned resources or retained receipt.

The passing appends and samples exercised the live `proc_pidinfo` start-time
and `proc_pidpath` executable continuity checks for the authenticated
WindowManager. They establish readability and continuity during these
samples, not resistance to an induced live PID replacement. No product
gate changed.

Use the same signed procedure as above, one chord per invocation.
On two extended displays, `composite-readback-secondary` and
`composite-readback-reopen-secondary` pin the non-main display.

#### User-run product trailing append

The signed qualification above was controller-only; it is not a product
append pass. Use a physical, user-run leg for product creation. The gated
fixture product still cannot create Desktops. Do not change display
arrangement or System Settings to run this check; use an available
single-display session for the append and the extended session for the
two-display checks.

1. Start on Desktop 1 on each active display. Note the Desktop order in
   Mission Control. For the append check make sure there is room through
   Desktop 9 and the last Desktop is occupied (a disposable TextEdit
   window suffices); an empty last Desktop can be reused instead.
2. Build and sign with `mise exec -- just app 'OmniTiler Mac Dev'`, then
   run `mise exec -- just preflight-app` and require `ax_trusted:true`.
   Start the signed product in trace mode with
   `mise exec -- just dev trace --scope com.apple.TextEdit --input tap --seconds 120`.
   Focus a disposable TextEdit window on the display under test. Use the
   product's configured trailing-select binding (default Ctrl+0) once.
3. On one display require exactly one new tail Desktop, a
   `route=composite-readback phase=accepted` for that target, and exact
   arrival on the new Desktop. Match `route=dock-swipe-27 phase=posted` and
   `phase=settled` to that operation and target. If the exit proof refuses
   or expires after append, require the `no gesture dispatched` refusal,
   no post or fallback selection for that action, and the source still
   current. If a pre-dispatch gate refuses, expect no append. Neither
   refusal counts as an arrival pass. Ctrl+Shift+0 tests send-follow
   separately; it does not establish this selection fence.
4. With two extended displays and separate Spaces, focus each display in
   turn. An existing bound empty tail may be reused, without a new Desktop
   or an append proof. With no reusable tail the product must refuse
   creation without posting and leave both rows unchanged. This is a
   negative capability check, not a two-display product append pass.
5. Return to Desktop 1 on each display. Stop the exact test run using
   `mise exec -- just dev-stop` if it is still running and check its clean
   terminal outcome. Close the disposable TextEdit windows. If the run's
   exact new empty tail remains, remove only that Desktop via Mission
   Control; verify the starting rows and currents are restored.

### Detached fullscreen regression

Use `fixture-leg --chord detached-fullscreen` with two extended displays
and separate Spaces. Leave room for three owned Desktops on the non-main
display and two on the main display within the selectable Desktop range.
The controller first exercises the main display, then the non-main display
after the first case has proved exact restoration. It uses the same Entry,
Redundant, Away and Return checks for both, then proves trailing `select-0`
reuse on both outputs once. Neither case moves the pointer.

After the signed fixture and product preflight, pass the complete fixture
designated requirement from `fixture-verify` as one argument:

```sh
mise exec -- just launch -- --timeout 300 -- fixture-leg --chord detached-fullscreen --preset authentic --seconds 90 --signer 'designated => REPLACE_WITH_FIXTURE_REQUIREMENT'
```

Require both case reports, exact Return focus, independent pager and
zero-member-write evidence, retired fullscreen Spaces and clean restoration.
If a case fails after the baseline is admitted, retain its receipt even
when teardown proves exact restoration. The residue records the failed
proof and whether restoration was proved. Preflight refusal creates
neither a receipt nor a residue.
The wrapper's exit status alone does not establish acceptance. Do not reuse
the former detached chord names or combine this one with other chords.

### Unhomed detached fullscreen pager (D3.1)

A signed single-display fixture leg, based on `7807395`, put an owned
member in a new native fullscreen Space before launching the fixture-scoped
product. The product and fixture used their persistent, leaf-pinned
development signing identity and LaunchServices bundle identities
(`io.github.omnitiler.macos.probe` and `io.github.omnitiler.live-fixture`).
Native reads proved the fullscreen Space was current, its type was
Fullscreen, and the same fixture member was the exact AX-focused window
with singleton membership. The first complete pager render showed one
selectable, current detached slot alongside five numbered Desktops.

The AX mirror-menu trial stopped before opening the menu: the exact
product AX application's `AXExtrasMenuBar` returned `kAXErrorNoValue`.
The product recorded zero indicator clicks and zero input dispatches.
Neither that refusal nor the prior system-hosted pointer-hit refusal
proves Redundant, Away, or Return. It does not establish that the
mirror-menu row is absent or that product selection is broken.

The complete startup-through-shutdown audit (9,420 bytes) found zero
setter records for the member. Shutdown was clean with zero failed
workers. The controller retired the fullscreen Space, removed both owned
Desktops, reaped the product, fixture and awake companion, and restored
Desktop 1 and the exact starting Space order. The failed measurement
receipt was retained until the restoration evidence and stopping cause
were preserved.

For the user-run check, start on Desktop 1 with one active
display and room for two owned Desktops. Build both bundles with the same
persistent development identity. Verify the product's AX trust with
`mise exec -- just preflight-app` and pass the entire designated
requirement from `mise exec -- just fixture-verify`:

```sh
mise exec -- just launch -- --timeout 300 --stream -- fixture-leg --chord detached-born-fullscreen --preset authentic --seconds 120 --signer 'designated => REPLACE_WITH_FIXTURE_REQUIREMENT'
```

The controller stages native fullscreen before starting the fixture-only
product with the indicator set to All. At each streamed prompt, physically
left-click once: the current fullscreen glyph, the prompted owned Desktop
number, then the same fullscreen glyph. Reveal the menu bar with the
pointer if needed. Do not use a chord, right-click, or open the mirror
menu. Each prompt allows 15 seconds for one click.

Require a successful report for all three legs: Redundant with zero native
dispatch, exact native Desktop arrival, and Return to the same fullscreen
Space and exact member. Require the whole-run three-click witness, zero
member setter calls through clean shutdown, fullscreen Space retirement,
and clean teardown with Desktop 1 current and no retained receipt.

A user run at `c1ce121c` (2026-12-13, one display) completed all three
legs. Redundant: one left release on the current fullscreen slot, a
`redundant-select` refusal and zero native dispatch. Away: one release on
the prompted owned Desktop and exact native arrival. Return: one release
on the fullscreen slot, arrival on the same fullscreen Space and the exact
member AX-focused. The whole-run witness counted three physical pointer
events and three product indicator clicks. The startup-through-shutdown
audit found zero member setter records, with clean shutdown and zero
failed workers. The controller retired the fullscreen Space without
lingering, restored Desktop 1, left no residue and removed the receipt.
The only teardown mismatches were benign same-process offscreen window
replacements by an unrelated app. The wrapper's exit status 1 follows its
documented stderr-diagnostic contract; the JSON outcome was `completed`.

### Fullscreen directional stay regression

Use `fixture-leg --chord detached-focus-stay` by itself under Authentic.
This reuses the detached fullscreen controller on the main display only.
It requires two extended displays with separate Spaces and no unique
vertical neighbor of the main display; the harness checks this before
preparing the owned Desktops. Use the signed fixture requirement as above:

```sh
mise exec -- just launch -- --timeout 300 -- fixture-leg --chord detached-focus-stay --preset authentic --seconds 90 --signer 'designated => REPLACE_WITH_FIXTURE_REQUIREMENT'
```

Require `focus-k` then `focus-j` reports (Ctrl+K/J with the default Ctrl
modifier). Each must join the exact reported fullscreen subject to a core
focus reply with no focus request. Check unchanged AX/CG foreground,
fullscreen membership and CG bounds before and after both chords, no writes
to the fullscreen member through product EOF, exact restoration, and a
cleared baseline receipt. The same receipt retention rules apply on failure.
This arm does not prove crossing to a vertically adjacent display.

### Frame-convergence bursts

Use `fixture-leg --chord socket-burst` alone for spawn, close and resize churn
on two extended displays with separate Spaces. It launches a fixture-scoped
product with input off, establishes an owned Desktop on each output and runs
the same operations with zero and 25 ms dispatch gaps. Before launching the
product, it proves a temporary fixture window can be placed on each owned
Desktop and closes those windows. Each measured burst uses one fixture
connection; replies are checked after dispatch, not treated as completion.
Use `socket-burst-wide` for the one higher-window-count variant.

After the signed fixture and product preflight, use the complete designated
requirement from `fixture-verify`:

```sh
mise exec -- just launch -- --timeout 180 -- fixture-leg --chord socket-burst --preset compatible --seconds 90 --signer 'designated => REPLACE_WITH_FIXTURE_REQUIREMENT'
```

`socket-burst-main` declares all measured windows on the main display's
owned Desktop, with the other display's current Desktop unchanged. It is
the single-display stimulus for per-application convergence when the
two-display birth placement cannot be established. It does not count as
two-display coverage; it neither weakens the membership gate nor allows
bypassing a retained controller receipt.

On two extended displays, startup misplacement reproduced before the
product's first frame write: non-main windows first appeared on the main
display and remained members of its Desktop. The independent calibration
had passed because it used a runtime position setter rather than relying
on the window creation position. For positioned macOS windowed fixture
spawns, the fixture now creates the window hidden, sets its outer position
on the existing native window, and only then shows it. The burst's origins
fit their target under either display scale; the setter does not promise
an exact physical origin across scales.

The signed rerun proved all six startup windows were exact singleton
members of their assigned Desktop at each cadence. It captured 319/338
startup/churn frame samples at the nominal zero gap and 323/381 at 25 ms.
All 12 final frames matched the product's last applied targets, with no
missing, off-target, or overlapping windows. No swipe was posted. The
controller restored both starting Desktops and shell presentation, reaped
its processes, and left no owned residue or retained receipt.

Use `fixture-leg --chord frame-burst` alone for guarded directional move
chords. It stages multiple fixture windows on one owned Desktop and applies
the same two cadences without waiting for one chord's effect before posting
the next. Guard overhead is part of the observed cadence; the zero-gap case
does not remove the normal pre-post proofs. Use `frame-burst-wide` for the
one higher-window-count and higher-action-count variant. Neither burst arm
posts product workspace, fullscreen or pointer actions.

```sh
mise exec -- just launch -- --timeout 180 -- fixture-leg --chord frame-burst --preset compatible --seconds 90 --signer 'designated => REPLACE_WITH_FIXTURE_REQUIREMENT'
```

Compare the title-free native CG frame samples with the tile targets in the
retained product trace. A stable native frame is not necessarily an exact
tile. Check per-leg fence causes, partial results, stale-observation replies,
off-target or missing windows, overlap, and movement after first reaching a
target. Treat clean restoration and frame convergence as separate results.
Require an exact display join and proof that Mission Control is closed at
both checkpoints. After setup, each display must have onscreen wallpaper
or an onscreen Finder desktop, and its menu bar must be onscreen if it was
onscreen before setup. Teardown must also restore every shell surface
that was onscreen before setup. Unreadable evidence refuses; a matching
current Space ID alone does not rule out a blank display. A setup,
presentation, or restoration failure stops further legs.

### Directional focus burst

Use `fixture-leg --chord focus-burst` alone for directional focus. It uses
the same owned-Desktop setup, the same presentation and restoration gates,
and two 24-post series at nominal 0 and 25 ms gaps. It alternates Ctrl+L/H
with the default modifier. Product stage timing is enabled by the arm.

```sh
mise exec -- just launch -- --timeout 180 -- fixture-leg --chord focus-burst --preset compatible --seconds 90 --signer 'designated => REPLACE_WITH_FIXTURE_REQUIREMENT'
```

Only this arm may reselect once before key-down when the exact selected
oracle identifies a different joined window of the same verified fixture
lifetime. It repeats full authentication, the exact selected-window proof
and final commit on the new window. Any further disagreement refuses the
post; no action is retried after an edge. Use actual post spacing for cadence
analysis; a product receipt is not proof the window was painted.

### Rapid workspace selection

After the signed bundle preflight, use each chord in a separate Compatible
leg. The controller launches one signed fixture window in its opt-in
all-Desktops mode. Don't start a standalone fixture for this procedure.
The window can be present outside the test ring, but the controller may
only post on its newly created Desktops. Native membership does not
authorize input: every press still needs the exact fixture lifetime,
window incarnation, selected WID, and foreground proof.

Keep the pointer on the first native display row throughout the run.
That row must have room for five contiguous owned Desktops through Desktop 9.
The arm uses the freshly observed ordinals, not the literal Desktop numbers
in the reference scenarios. It does not move the pointer or write settings.
Compatible with the default Ctrl role leaves numbered selections to macOS.
Pass `--ctrl=meta` (Command) for the numbered, issued Previous and burst
arms; the role changes for that invocation only. Shift would merge the
product's focus and move chords and is refused before setup.

```sh
mise exec -- just launch -- --timeout 180 -- fixture-leg --chord rapid-numbered --preset compatible --ctrl=meta --seconds 90 --signer 'designated => REPLACE_WITH_FIXTURE_REQUIREMENT'
```

Start with `rapid-right-once` to qualify the fixture and record a timing
baseline. Before the product launches, this arm focuses the window once,
visits all five owned Desktops through the proved native route, checks the
same exact foreground and onscreen window without refocusing, and returns
to position 1. A window with no single native home must not pin a Desktop;
require the subsequent native issue and arrival to show the staged View
can switch. Replace only the chord and the invocation's Ctrl role in the
command above. All positions below are relative to the first owned Desktop.

| `--chord` | Ctrl role | Presses | Expected native dispatches | Final current |
| --- | --- | --- | --- | --- |
| `rapid-right-once` | default | Right | 1 → 2 | 2 |
| `rapid-numbered` | `meta` | 5, 2, 3, 4 | 1 → 5, then 5 → 4 | 4 |
| `rapid-right-x3` | default | Right ×3 | 1 → 2, then 2 → 4 | 4 |
| `rapid-previous` | `meta` | 2, Previous | 1 → 2, then 2 → 1 | 1 |
| `rapid-burst13-first5` | `meta` | 5, then (2, 3, 4) ×4 | 1 → 5, then 5 → 4 | 4 |
| `rapid-burst13-first4` | `meta` | 4, then (2, 3, 4) ×4 | 1 → 4 only | 4 |

The controller focuses the fixture before the measured sequence. The launch
wrapper keeps the exact fixture focus audit visible on stderr and treats it
as non-ambiguous only when the completed leg proves the same process and
window for every audit line. Any other probe stderr still fails closed.

The controller waits for the first native issue, then posts the follow-ups
without a per-key settle. The stage trace must show every follow-up executing
in core between the first issue and the first verified native arrival to
establish the issued-before-arrival stimulus. The live oracle may report a
timing refusal before it checks the final state. For late-stimulus
convergence evidence, compare the complete select trace through product exit
with the classified span, verify exact target and output, and independently
require the expected current and all pinned rows. Stop on any wrong final,
intermediate, stale, or wasted dispatch, or unproven restoration; a timing
refusal alone does not establish a product mismatch or validate convergence.
Compare admitted input → core → issue → verified native current; none of
these intervals measures animation or physical input.

Each command bounds the product leg to 90 seconds with a 180-second launch
wrapper deadline. Require product stop, exact fixture window close and
fixture exit, removal of only the owned empty Desktops, independent
starting-current restoration and no residue before the next run. If a
second display is present, check that its native row and current remain
unchanged. This is a single-row test even with two displays: it cannot
exercise cross-display interleave, a deterministically unissued selection,
manual adoption ahead of a pending select, or recovery from a deliberately
unverified swipe.

#### Signed fixture evidence

These runs used the one all-Desktops window, exact trace through product exit,
and clean teardown. Counts below exclude setup or shutdown refusals.

| Arm | Runs | Native result | Issued-before-arrival stimulus |
| --- | ---: | --- | --- |
| Right once | 3 | All five owned Desktops qualified; exact 1 → 2, no stale or wasted dispatch | Single-hop calibration only |
| Numbered | 3 | Exact 1 → 5 → 4 in all three; no stale, wasted, or intermediate dispatches | Not established |
| Right ×3 | 1 | Exact 1 → 2 → 4; no stale, wasted, or intermediate dispatches | Not established |
| Previous, after selector-gap fix | 3 | Exact 1 → 2 → 1 with two posts each | Not established; Previous acknowledged after arrival in all three |
| 13 presses, first 5 | 1 | Exact 1 → 5 → 4 with two posts | Not established |
| 13 presses, first 4 | 1 | Exact 1 → 4 with one post | Not established |

The patched runs included a passing Right-once calibration (counted above).
Previous and both bursts had no stale, wasted, or intermediate dispatches.
Native readback matched the expected final Desktop and pinned rows, and
restoration was clean in all six runs. Before the fix, a late Previous was
acknowledged but never dispatched and left the current Desktop at position
2. In the three patched Previous runs, core acknowledged Previous
12.138, 18.393, and 12.486 ms after the first verified arrival. Each trace
showed `current_known=false` on the selected output after that
acknowledgement and before the return dispatch. The offline
`stale_previous_select_survives_held_selector_gap_and_posts_once` regression
checks that the original select survives being held and posts once. The
signed runs prove the native result for that after-arrival variant, not
execution inside the issued-before-arrival window.

The issued-rapid rows remain unproven with guarded synthetic input on the
tested host: the required guard reads dominate the available window. In
numbered runs the first arrival was about 52–66 ms after issue. Controller
down-to-down gaps closely tracked tap intake gaps; the native down call
itself took under 0.1 ms for the measured follow-ups. On the first follow-up
of the per-read run, pre-pin proof took about 40 ms, the pin 8 ms, and the
post-pin commit 27 ms, including 21 ms in the fixture application's
`AXWindows` read. Even removing that read entirely would have left the
acknowledgement about 9 ms late. An earlier post-pin interval took 60 ms;
the per-read run did not reproduce it, so its cause is not known.

The guard still checks exact fixture identity and window incarnation on
each down. When `AXWindows` cannot supply a title, the per-app
`AXFocusedWindow` can do so only if it joins the exact native WID. Replacing
the list check with that focused read alone would miss contradictory list
evidence, and it is not known to avoid the same delay. Prefetching the
title and later checking only PID/WID would miss title or incarnation drift
with those IDs unchanged. Neither alternative is used.

The clean single-Right baseline separates main-thread wake from input
cadence: three native request waits previously paced by the roughly
one-second recovery tick were each around 0.6 ms after the descriptor was
rearmed and drained before checking whether to park. This fixes the missed
wake when an external run-loop pump consumes the one-shot descriptor; it
does not establish that multiple guarded presses can reach core before a
native arrival. A different eligible foreground PID likewise must pass a
fresh attestation against its own receipt; it never inherits the previous
PID's grant.

## TCC, Signing, And Permission Experiments

- Request only the TCC services the approved experiment needs
  (Accessibility first; Input Monitoring only where the chosen tap mode
  proves it needs it; no Screen Recording capture for baseline tiling).
  Consent shortfalls are stop conditions, not prompts to widen scope.
- `tccutil reset` commands are scoped to the experiment's own bundle ID
  only; never reset a service for all apps and never touch the TCC
  database directly. After a scoped reset the user relaunches and regrants
  in System Settings; agents do not perform the grant.
- Keep the stable-identity rule across runs: same bundle ID, install path,
  and signing identity. Verify grant survival across real rebuilds where
  the experiment depends on it. Never store certificate secrets in the
  repository.
- SIP and Gatekeeper stay on. Treat unsigned or ad-hoc dev-build friction
  as dev-only; it is not a shipping state and never justifies a bypass.

## Live Evidence

### Scoped screenshots

- When screen capture is available, use `screencapture -x -R X,Y,W,H -t png
  CAPTURE.png` for a tightly bounded owned-window or indicator region, or
  `screencapture -x -l WINDOW_ID -t png CAPTURE.png` for an owned window. A
  window-only capture may omit a separate border overlay; use a region covering
  the target and border for that check. Never capture the controlling terminal's
  contents or the whole desktop unnecessarily.
- Immediately before each capture, revalidate the owned target's process/window
  identity, liveness and current frame. A cached rectangle is not capture scope:
  after the target exits, that region may expose unrelated terminal content.
- Store captures in an approved temporary directory, inspect a few images per
  leg, and verify real application UI is visible rather than wallpaper or blank
  pixels. Use `sips` to inspect dimensions or downscale large captures if needed.
  Keep indicator crops tight: nearby menu extras can contain unrelated content.
- Pair each image with native focus, target/overlay frames and indicator state;
  pixels alone do not prove identity or effects. Delete capture files after
  inspection, never commit them, and retain the title-free native readbacks.
  If capture fails, shows a consent picker or produces blank content, stop that
  visual leg and record a user-assisted check instead. Do not trigger or work
  around permission changes. A retry is appropriate only after a separately
  confirmed capture-permission change, not as a repeated blind attempt.

### Native readbacks and acceptance

- Record the date, supported release family when relevant, physical versus VM
  test conditions (without the development host's OS version),
  source and artifact identity (including bundle ID and signing
  requirement), relevant owned preimages, bounded operations,
  stop and crash outcome, and owned-restoration readbacks. Keep resource
  identifiers in the scoped test record; omit titles, application content,
  secrets, raw input logs, session-control details, and machine-specific
  paths or hardware details.
- An API return, exit status, missing error, or visual appearance alone is
  not feature evidence. Distinguish requested actions, observed effects
  (with AX, CG, and Space-membership readback), owned restoration, and
  uncertainty; retain the machine responses that gate them.
- Owned AppKit helpers must complete `finishLaunching()` and pump AppKit events
  as well as their run loop. CG-visible windows alone do not prove an AX
  hierarchy or functional activation. To test AX destruction notifications,
  close the owned window while its app remains alive; process termination alone
  did not deliver that notification. A closed window may retain an offscreen CG
  entry until app exit. Distinguish notification delivery, on-screen absence,
  lingering records, and final process/window cleanup.
- Physical shortcut, display, game, and shell-acceptance checks
  (Mission Control, Dock, Cmd-Tab, focus behavior) remain user-owned.
  Record what was actually observed; synthetic input, hosted CI, and
  upstream source text are not substitutes. Fullscreen, elevation, and
  anti-cheat journeys need a later separately approved procedure, not an
  expansion of this initial protocol.
- Stop the leg on a crash-class surprise, repeated non-fixture actuation from
  filter failure, a real product/contract decision, or inability to safely
  establish ownership/identity or clean only exact owned resources; never
  broaden cleanup to compensate. Baseline drift alone never stops a leg.
  Revise the protocol from accepted
  Phase 0 findings before relying on newly discovered behavior.
