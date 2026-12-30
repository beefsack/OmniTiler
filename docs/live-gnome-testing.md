# Live GNOME Testing Guide

Read this guide before planning or running live GNOME work. It is a procedure,
not a contract, and it does not grant mutation authorization: live work needs
user authorization per session or task. Per GN6, the venue for M1-M4 fixture
legs is a real GNOME 48+ Wayland session, and for Wave 4 Gaming G1-G4 physical
GNOME 48+ Wayland; nested and devkit instances are iteration venues only.
Product scope is in [GNOME decisions](./decisions/gnome.md#gnome-support-floor-and-wayland-scope);
the milestone plan is in the [GNOME port plan](research/gnome-port/plan.md);
fixture protocol and limits are in the
[fixture README](../crates/tiler-live-fixture/README.md).

## Status: Landed Vs Planned M1

| Piece | State |
| --- | --- |
| `omnitiler planner-service --host gnome` (`--host auto\|kde\|gnome`, `--host=<v>`, `--debug`); trusted name `org.gnome.Shell` | Landed (`crates/tiler-broker/src/host/mod.rs`) |
| Broker D-Bus interface `com.omnitiler.Planner1` | Shared Linux broker; the extension connects asynchronously and watches for owner changes |
| Diagnostics journal scrub for `[omnitiler]` on the exact Shell unit | The extension emits the marker; verbose extension diagnostics use its `debug-logging` schema key |
| Fixture Wayland `app_id` `OmniTilerTestWindow` | Landed; see [Fixture-First](#fixture-first-live-tests) |
| `gnome/` extension, UUID `omnitiler@omnitiler.com` | M1 observation and apply; M2 workspace commands and keybindings, M3 overlays, and M4 lock and recovery are implemented; [real-session evidence](#live-evidence) covers M1 and parts of M2-M4 |
| `just dev-gnome` | Foreground dogfooding by default; explicit flags retain staging-only and devkit/nested iteration |
| Private fixture iteration | Verified with `--devkit` on GNOME 51.1: the extension was active and the owned planner bound. Dismiss the overview in the devkit viewer before spawning fixtures; the extension defers frame writes while it is visible. Two fixtures tiled without overlap, and closing one expanded the survivor. |
| Real GNOME Wayland tiling, close and reflow | Passed with scoped fixtures on the [GNOME 51 series](#live-evidence) |

## Safety And Hygiene

- Agent legs test fixture windows only, scoped fixture-only with the exact
  default `--scope-class OmniTilerTestWindow`. Foreign applications are only
  for app-specific investigations after trying the fixture, named explicitly
  in the approved scope. Never touch the terminal hosting the agent session:
  if it cannot be distinguished with certainty, stop before any
  window-affecting step.
- Preserve unrelated windows, applications, workspaces, displays, settings,
  and processes. No `sudo`, no system-path writes, no broad cleanup or
  process-name kills, no display-configuration changes, and never close
  or kill user windows. Do not write the user's stored tiler settings. The
  ordinary fixture legs allow only the targeted Mutter keys in
  [Recovery](#recovery-and-teardown), with preimages. The optional M4 shortcut
  recovery leg has its own separate authorisation and is user-owned.
- Do not overwrite an existing extension install, and do not toggle a
  pre-existing live OmniTiler setup (enabled extension or running broker) by
  default. Record prior state first: install present, extension enabled or
  not, broker already running or not, and both targeted keys' nullable
  user-value preimages (see [Recovery](#recovery-and-teardown)).
  Anything that pre-existed is prior state to respect at teardown, not run
  property to replace.
- Physical actions stay user-owned: log out/in (the normal Wayland reload
  path), lock/unlock, sleep/wake, monitor hotplug, chords, and observations.
  Agents do not perform or synthesise them, and a user-owned relogin inside
  an approved leg is normal procedure, not a violation. Fullscreen games
  and lock/unlock are legitimate venues for the G1-G4 and M4 legs that name
  them; they are only out of scope for legs that do not.
- Stop on a Shell crash-class surprise, repeated non-fixture actuation from
  filter failure, a real product/contract decision, or lost ownership.

## Fixture-First Live Tests

Create a fresh private run directory and start the fixture with
`tiler-live-fixture serve --dir <run-dir>`, then bind ownership to its single
announcement line (`socket`, `pid`, `nonce`) and scope the tiler fixture-only
before any mutation. Drive windows over the
fixture socket; read back fixture `observed` state joined to native Shell
state by caller id, `OmniTilerTestWindow:<id>:<run-tag>` sentinel title, and
Wayland `app_id`. Do not join by process ID: GNOME declares window PIDs
unavailable and reports `null` by design.

Wayland fixture limits to plan around (retain `unknown`/`unsupported` in
evidence, never upgrade them to claims): no outer/global position
(`position_outer_px` unsupported; sizes negotiated, min/max are hints not
clamps); no show/hide and no restore-from-minimize (`visible` unsupported,
minimize state unknown); exclusive fullscreen unsupported (borderless and
maximized come from compositor configures); focus requests unsupported (read
`observed.focused`); non-normal window types and levels unsupported. The
field-by-field contract is in the
[fixture README](../crates/tiler-live-fixture/README.md#settable-fields-types-defaults-and-backend-limits)
and its [honest host limitations](../crates/tiler-live-fixture/README.md#honest-host-limitations).

## Extension Lifecycle And Nested Iteration

Install dependencies with `npm ci --prefix gnome`. On real GNOME Wayland,
`just dev [verbose|trace]` and bare `just dev-gnome` run the same foreground
session. Dogfooding is unscoped unless you pass an exact Wayland app ID, for
example `just dev verbose --scope-class OmniTilerTestWindow`. The first run
stages the extension without enabling it. When prompted, log out and back
in and rerun the same command. A disable/enable cycle cannot reload new
JavaScript, and a change to the baked-in scope counts as an extension change.
An unchanged extension stays usable across foreground runs in the same
login, including after a Rust rebuild. The launcher checks that the staged
files match the build, the Shell process has changed since staging, and
Shell recognises the staged path. If it can't prove this, it asks for another
login. The launcher refuses packaged or unmarked installs and won't adopt a
broker it didn't start.

While running, the command follows broker and extension diagnostics together
and prints the private log path at start and end. As on KDE, `verbose`
keeps the broker at its normal log level and `trace` adds broker debug
records. Both modes show GNOME extension debug records. Ctrl+C or TERM
disables the extension before stopping the broker. A broker exit also tears
down the extension.
If the launcher turned on `debug-logging`, it resets the key to its default
of `false` at teardown (an explicit `false` becomes unset). A user value that
was already `true` is left alone. Explicit `--live` and `--live-restage` still
only stage; see the manual fixture procedure below.

After a hard kill, rerun the same command. If a broker still owns the bus
name, the launcher refuses and leaves it alone. Wait for that broker to exit;
if it remains, verify it is the leftover worktree broker before stopping
that exact process. Once the name is free, the launcher disables an enabled
marked install and resets `debug-logging` if it was left on by the launcher.
A hard kill can leave log followers behind; ordinary Ctrl+C, TERM and broker
exit stop them. Don't kill Shell to recover.

For isolated iteration, use `gnome-shell --help` to pick a mode the host
provides:

```sh
just dev-gnome --devkit --scope-class OmniTilerTestWindow
just dev-gnome --nested --scope-class OmniTilerTestWindow
```

The launcher builds the extension, compiles its schema and starts a fresh
Shell and planner service on a private session bus. It uses run-private XDG
data, config, state and cache directories; the nested Shell still displays
through the parent Wayland compositor. Use the printed
`DBUS_SESSION_BUS_ADDRESS` and `WAYLAND_DISPLAY` only on commands for the
nested leg, not the whole terminal session. Verify that the named nested
socket exists and that `gnome-extensions info omnitiler@omnitiler.com` on the
printed bus shows the extension active before spawning fixtures. End the
fixture server before closing the nested Shell. Nested runs do not prove
physical chords, performance or real-session acceptance. The fixture-only
bundle omits foreign window observations and is not a gaming test venue.

To change an extension setting in a running devkit session, write it with
the same backend the nested Shell uses: the launcher exports
`GSETTINGS_BACKEND=keyfile`, so the Shell reads its settings from a keyfile
under the runroot config directory, not from dconf. A plain `gsettings set`
or `dconf write` uses the default dconf backend and lands in a store the
nested Shell never reads (it still reads back correctly on the command
line, which makes the mistake easy to miss). Instead, point
`GSETTINGS_BACKEND=keyfile`, `XDG_CONFIG_HOME` at the runroot config
directory and `GSETTINGS_SCHEMA_DIR` at the staged extension schemas, then
`gsettings set org.gnome.shell.extensions.omnitiler <key> <value>`. Give the
write a few seconds to reach the Shell before launching anything that
depends on it, and set the key back afterwards.

### Two-Output Devkit

The devkit can run with a second virtual output, so multi-output bugs can be
reproduced and fixed before a physical second monitor is available. This was
verified on GNOME Shell/Mutter 51.1 for the D1 static-secondary work
(2026-12-20): two fixtures tiled on the empty secondary and reflowed on close,
and a directional send onto the empty secondary was reproduced as refused and
then proved fixed.

- Add the output with the Mutter devkit's `--add-monitor`, passed through
  `gnome-shell --devkit-args=--add-monitor`. The launcher has no flag for it,
  so use a temporary `gnome-shell` wrapper early on `PATH` that appends the
  argument only to the exact private `--devkit` invocation, and remove it at
  teardown. The viewer's **Monitors > Add monitor** menu does the same by
  hand.
- Verify the private bus before any call, as for any nested leg. Then confirm
  both outputs with `org.gnome.Mutter.DisplayConfig.GetCurrentState` on that
  bus (no arguments on 51; `GetResources` returns empty arrays on the devkit
  backend) and in the broker summary. The second output appears a fraction of
  a second after the first, so a query straight after launch can still show
  one.
- Both virtual outputs had the same size and scale, side by side with the
  first primary. Mixed scale and hotplug have not been tried in the devkit.
- Moving owned fixtures to the secondary needs a Shell-side call such as
  `move_to_monitor`, the same call the product makes in
  [`compat.ts`](../gnome/src/compat.ts). Through `Eval`, that requires adding
  `--unsafe-mode` to the same private invocation; never enable it on the real
  Shell. Command-driven sends need the real capture path, not a fabricated
  owner request.
- Known artefacts: the broker's output IDs (`out-N`) and Mutter connector names
  (`Meta-N`) are different namespaces, so join by fixture title, stable
  sequence and frame rather than comparing IDs. Summary `w-*` IDs are
  positional and can renumber after a close.

#### Tiler-owned mode in the devkit (stage 4 developer switch)

The per-display tiler-owned mode (design stage 4) can be exercised in this
private devkit only, behind a developer switch. It is not the user-facing
setting (that GSettings key and Settings toggle are stage 5) and it is off
unless the launcher flag is given:

```sh
just dev-gnome --devkit --owned-dev --scope-class OmniTilerTestWindow
```

Combine it with the `--add-monitor` wrapper above for two outputs. The flag
is refused with `--live`, `--live-restage`, `--nested`, `--live-remove-autostart`,
`--live-remove-settings-desktop` and the bare foreground mode (plain `just
dev`), before anything is staged or
spawned. The launcher sets `OMNITILER_DEV_OWNED_MODE=1` only for this devkit
launch, where it reaches the spawned Shell through `dbus-run-session`
inheritance; in every other mode it strips any inherited value from its own
environment. Never export the variable into a login session: the extension
reads it from the Shell process environment at enable, so a login Shell that
carries it would enter owned mode when the extension is enabled there.

Verify on the private bus that the Shell journal shows
`[omnitiler] event=owned-mode-on source=dev-env` and the broker summary shows
the owned declaration (`hostOwned: false`). On a Shell below 50 (no
`inhibit_mapped` trio) the extension logs one
`event=owned-mode-refused ... needs=GNOME-50+ fallback=native` line and stays
in native mode. Known stage 4 limits: GNOME's own workspace keys are not taken
over yet and the pager cells are not actionable in this mode, so drive
per-display switches with the OmniTiler chords (focus a window on the target
display first): `Super+1`..`Super+9` select, `Super+Shift+1`.. send and
follow, and `Super+Ctrl+Alt+arrow` send to another output and follow. The
`workspace-stay-*`, `send-output-*-stay` and `migrate-workspace-*` actions
have no default binding, so bind them on the private bus first if needed.

A two-output devkit result is reproduction and development evidence. The D1
follow-send retest on physical outputs passed separately; see
[Live Evidence](#live-evidence).

## Real-Session M1 Acceptance

Loaded JavaScript cannot unload, and Wayland cannot restart Shell in-session.
A disable/enable cycle is not proof new code loaded.

1. Record the preimages listed under [Safety](#safety-and-hygiene). Refuse a
   pre-existing OmniTiler install or setup; this leg does not need to change
   either Mutter setting. Run:
   ```sh
   npm ci --prefix gnome
   just dev-gnome --live --scope-class OmniTilerTestWindow
   ```
   This stages the compiled extension and schema in the user extension
   directory; it does not enable the extension or start the broker.
   It also builds the Settings UI with the broker and stages an owned
   `com.omnitiler.Settings.desktop` in the user applications directory
   (left alone, with a warning, if a foreign entry is already there);
   remove it with `just dev-gnome --live-remove-settings-desktop`.
   After a Nix garbage collection or devenv refresh, rerun the staging
   command so the launcher wrapper beside the cargo binaries is regenerated
   with current library and helper paths.

   To replace a build previously staged and marked by this script, use
   `just dev-gnome --live-restage --scope-class OmniTilerTestWindow`.
   Restaging refuses unmarked or mismatched installs, leaves the shortcut
   recovery autostart entry alone, and does not reload the running Shell.
   Builds staged before the ownership marker was added must be removed
   separately before a fresh `--live` install.
2. Log out and back into GNOME Wayland. Confirm Shell sees the new
   UUID with `gnome-extensions info omnitiler@omnitiler.com`. Record the
   journal cursor, then start the owned broker in a separate terminal:
   ```sh
   cargo run --locked -p omnitiler -- planner-service --host gnome --debug
   ```
   Enable with `gnome-extensions enable omnitiler@omnitiler.com`. Verify it's
   active and check the Shell journal and broker output for the fresh binding.
3. Start the private fixture server and send:
   ```json
   {"v":1,"request_id":"spawn","op":"spawn","windows":[{"id":"a"},{"id":"b"}]}
   {"v":1,"request_id":"close","op":"close","ids":["b"]}
   ```
   Capture evidence between requests: join each fixture by caller ID, title
   and app ID to its native frame, verify the two non-overlapping tiled frames,
   then close `b` and verify `a` reflows into the recovered space. Use the
   fixture `get` response for client size. It cannot report outer/global
   Wayland positions. For native frames, the user can open Looking Glass and
   enter this read-only expression before and after the close:
   ```js
   JSON.stringify(global.get_window_actors().filter(a => !a.is_destroyed()).map(a => a.get_meta_window()).filter(w => w?.get_wm_class() === 'OmniTilerTestWindow').map(w => [w.get_title(), w.get_frame_rect()]).map(([title, {x, y, width, height}]) => ({title, frame: [x, y, width, height]})))
   ```
   Close Looking Glass after each readback. Do not use unrelated windows as
   test subjects.
4. Follow [Recovery and Teardown](#recovery-and-teardown). Disable the
   extension before stopping the owned broker; leave unrelated state intact.

## Real-Session M2 Acceptance

Extend the [M1 leg](#real-session-m1-acceptance) with the same fixture-only
build, owned broker and read-only Mutter readbacks. Use a real GNOME 48+
Wayland session with two existing outputs; do not reconfigure them. Use a
disposable session with no unrelated user windows before testing a global
workspace switch or either Mutter setting. Capture the two nullable user
values and restore them as in [Recovery](#recovery-and-teardown). Record the
Mutter version for each run; repeat the roster and native maximize checks on
the 48 floor and the 51 series rather than treating one as proof of both.
Physical input, setting changes and the relogin are user-owned.

1. **Workspace authority.** After M1 reflow succeeds, spawn a second owned
   fixture with a fresh ID, then place one on each output using native
   controls. Use read-only Mutter
   observations of the physical workspace order, current index, each
   fixture's monitor and workspace (including `null`), and both
   `is_always_on_all_workspaces()` and `is_on_all_workspaces()`. Repeat with
   `workspaces-only-on-primary` false and true, toggling while the extension
   is enabled. Verify a fresh broker binding on each toggle. Select another
   backed workspace using a registered OmniTiler shortcut: in all-output
   mode both output views follow the native selector; in primary-only mode
   only the primary changes and the secondary fixture remains visible.
   Across both modes test a user-sticky fixture and an otherwise ordinary
   fixture crossing the output boundary. On the primary and in all-output mode
   check that readable user sticky is preserved. Mutter's secondary policy can
   mask user sticky. Verify the ordinary fixture tiles on the proved static
   secondary without treating its masked pin as a readable sticky value.
   Do not force a `null` workspace; if observed, retain it as such and verify
   ordinary operation recovers on the next readable event.
   To record the joined workspace facts, substitute the exact titles from the
   owned fixture responses in this read-only Looking Glass expression:
   ```js
   (() => {
     const titles = new Set(['<owned title 1>', '<owned title 2>']);
     const m = global.workspace_manager;
     const roster = Array.from({length: m.get_n_workspaces()}, (_, i) => m.get_workspace_by_index(i));
     const windows = global.get_window_actors()
       .filter(a => !a.is_destroyed())
       .map(a => a.get_meta_window())
       .filter(w => w?.get_wm_class() === 'OmniTilerTestWindow' && titles.has(w.get_title()))
       .map(w => {
         const ws = w.get_workspace();
         return {title: w.get_title(), monitor: w.get_monitor(),
           workspace: ws === null ? null : roster.indexOf(ws),
           always: w.is_always_on_all_workspaces(), all: w.is_on_all_workspaces(),
           fullscreen: w.is_fullscreen()};
       });
     return JSON.stringify({count: roster.length, current: m.get_active_workspace_index(),
       primary: global.display.get_primary_monitor(), windows});
   })()
   ```
   A workspace index of `-1` is an unjoined observation, not a workspace.
   If the reported primary cannot be joined and only one secondary output
   survives observation under primary-only, verify it isn't promoted to
   primary authority and that the next readable event recovers. Do not force
   a monitor failure; report this case as unverified if it doesn't occur.
2. **Roster ownership.** In each selector mode, repeat with
   `dynamic-workspaces` true and false; verify a fresh binding when toggled.
   With dynamic on, start on an occupied workspace with an observed spare.
   Select or send to that spare, then use or close owned fixtures to make a
   non-current native workspace empty. Compare native order before and
   after Mutter's prune; surviving fixtures must not move to a newly
   inherited ordinal. Do not credit a disappearance to OmniTiler. With
   dynamic off, verify an explicit operation that needs a new native
   workspace and later retirement of an empty inactive workspace, where
   no other output or window is using its backing. On both Mutter versions,
   also toggle maximize for an owned fixture and verify its native state and
   restored frame, not just that the extension stayed loaded.
   On GNOME 49+, verify the combined `set_unmaximize_flags(3)` and
   `unmaximize()` path leaves the fixture unmaximised at its restored frame.
3. **Shortcuts and capture pause.** Focus a fixture and press successive
   known workspace/focus chords (no synthetic keys). Check arrival in
   press order, including a shifted numbered send on an AZERTY layout if
   available. A native conflict is a refusal, not a successful binding.
   If a probe release is unproved at the end of a bind pass, verify an
   already-bound winner stays bound; do not force a native release failure.
   Record the refused action token and status from the journal (not the
   raw chord). For the pause diagnostics, enable `debug-logging` on the staged
   extension schema after saving its nullable preimage. Never reassign
   `Super+L` to test it. Use a supported
   capture-pause recording client in the same session to hold a lease,
   first with the extension enabled and then before enabling it. In the
   second case check that binding remains gated across the broker's joining
   `CapturePauseChanged(true)` seed. The recorder
   must keep the same D-Bus connection open through the keypress; a one-shot
   bus call releases the lease on disconnect. Keep the
   recorder focused while testing; the chord should reach the recorder
   during the lease and not change a fixture's workspace. End the lease,
   return focus to the fixture and check the chord works again. Repeat
   once with the recording peer disconnected rather than ending the
   lease. With no active recording, stop only the owned broker and check
   bindings come down until a fresh handshake proves the new owner's pause
   state. If no recording client is available, mark the lease legs unverified.
   An empty-ledger acknowledgement is not evidence that anything was
   restored. Do not manually remove foreign chords in the fixture leg.
   See the separately authorised M4 shortcut recovery leg below.
4. **Drag.** Put two owned fixtures in adjacent tiles. Drag one across the
   other and release, then repeat between outputs with a fixture at the
   destination. Record the settled native frames, output and membership of
   both fixtures. For the release point, use terminal `report.gestureIngress.cursor`;
   `report.cursor` is null during grabs and whenever focus-follows-cursor is off.
   Repeat the same drag,
   press Escape before releasing, and record whether
   Mutter delivered a cancellation the extension could observe; there
   must be no OmniTiler drop plan. Also check that closing only the owned
   dragged fixture cancels the drop without rearranging a destination tile.
   For keyboard move/resize, test Return separately from Escape and report
   any terminal path whose current-event witness is missing. Try a separate
   shared-edge resize and
   compare the settled sizes of both neighbours. Treat a native snapback
   followed by a tiler rearrangement as a failure, not as cancellation.
5. **Pointer and fullscreen.** With default FFC off, cross fixture frames
   without clicking, and check focus does not follow the pointer. In the
   disposable session, the user can enable `focus-follows-cursor` on the
   staged extension schema (`gsettings --schemadir <installed-schemas>
   set org.gnome.shell.extensions.omnitiler focus-follows-cursor true`).
   Record and restore that key's nullable user value as for the Mutter keys.
   Check focus follows entry between fixtures and an explicit focus change
   is not undone while the pointer stays still. GNOME does not
   currently advertise cursor warp; don't count its absence as evidence of
   warp-loop suppression. Once a hardware-motion witness is proved, also
   check that one command-induced warp causes no extra focus change and the
   next physical crossing still works. For example, send the following to
   the owned fixture server (replace `a` if using a different fixture ID):
   ```json
   {"v":1,"request_id":"m2-fullscreen","op":"set","ids":["a"],"patch":{"mode":"borderless_fullscreen"}}
   ```
   Verify `fullscreen:true` in the native readback on one output.
   Use idle and pointer sweeps (and an ordinary fixture change on the
   other output) to check no unasked geometry, state, membership or focus
   write to the fullscreen fixture. Record an explicit workspace chord
   still reaching core. Send another `set` with a fresh request ID and
   `patch: {"mode":"windowed"}`; verify ordinary operation resumes. Fixture
   fullscreen is not exclusive fullscreen, direct scanout or gaming
   performance proof; those remain separate
   [G1-G4 legs](changes/gaming-verification-protocol.md).

Follow [Recovery and Teardown](#recovery-and-teardown) and retain a separate
pass, failure or unverified result for each leg. Do not infer compositor
event ordering, cancellation, or input latency from Node tests.

## Real-Session M3 Acceptance

Use the [M1 leg](#real-session-m1-acceptance) for the fixture-only install,
relogin, broker, identities and teardown. Reuse the [M2 drag and fullscreen
legs](#real-session-m2-acceptance) for setup and terminal evidence. Use a
disposable real GNOME 48+ Wayland session with no unrelated windows. The
following steps, physical interactions and visual observations are user-owned.

1. **Border and stacking.** Put two owned fixtures in adjoining tiles. In
   ordinary view, focus each in turn and check that only its native frame
   is outlined, not any client-side shadow. Move and resize while
   watching the outline, including a native window animation; record
   detachment, lag or an orphaned outline as failures. Close the focused
   fixture and check that its outline disappears and never reattaches to
   the dead actor. Read native frames using the join in M1.
   Repeat with `scale-monitor-framebuffer` and a fractional scale. Check the
   border width, corner radius and outsets against the logical frame for
   double scaling.
2. **Underlay and Overview.** With an owned tiled group and its member
   focused, begin a native title-bar move. Require a visible underlay
   extending around the group and occluded by every visible member. Repeat
   after raising each fixture in turn; check the relationship while the
   underlay is visible, not after ending the grab. The read-only Looking
   Glass Actors tree is supplementary: only count its order if the
   overlay is still active and joins to the owned actors. If inspection
   ends the grab, record order readback as unverified. Use the normal
   Overview control while overlays are visible where Mutter permits it;
   also run a separate Overview entry/exit with a focused border. Confirm
   no window-group overlay leaks into Overview or its animations, and
   none paints after leaving until the live anchors are current. Don't
   infer mid-grab coverage if Mutter ended the grab before Overview.
3. **Drop preview and pager.** While moving a fixture, pause over opposing
   sides of another tile and then release over a different side. Check
   the preview changes with the core target, disappears immediately on
   release, and settled placement follows the actual release, not the
   previous preview. Repeat with Escape and with the dragged fixture
   closed; no preview or commit survives either cancellation. Switch
   workspaces with a native control and check the top-bar menu's current
   marker against the native active workspace on each switch. Activate a
   bound, non-current row and check that Shell selects that exact workspace
   and updates the marker. Repeat with keyboard menu activation. Confirm
   opening and rebuilding the menu do not select anything on their own.
   With dynamic workspaces enabled, leave the menu open on a non-current
   workspace containing a single fixture and close that fixture so its
   workspace vanishes. Try to activate the old row after the workspace is
   gone: it must disappear, be inert, or refuse as `stale-render-target` if
   the click reaches core. Check that an ordinal replacement is never
   selected. If the row disappears too quickly to deliver a stale click,
   record the UI check and mark the stale-click delivery unverified.
   Check the separate numbered pager on the left of the top bar. With
   multiple outputs, confirm that the groups follow monitor position, have
   separators, and show bordered fixture rectangles in their positions on
   each monitor. On a 16:9 output the miniatures should use nearly the full
   cell height; if an existing portrait output is available, check that
   its narrower picture is centred and fills the same height. Check that
   adjacent windows stay distinct and that the bold white number is centred
   over them with a black halo. Check a bound cell selects its workspace;
   with workspaces on the primary only, check that a secondary's single
   cell does not switch the primary. Drag a fixture and watch for redraw
   jank or the strip crowding the clock. When Shell reveals its top bar over
   a focused fullscreen fixture, that output's cells should remain visible
   without miniatures or any window-group overlay.
   For an owned fixture whose Shell app has an icon, check that the artwork
   is centred, square and half-opacity, with the 1px border and another
   1px of padding clear on all sides. Resize the fixture so its miniature
   crosses the 8px icon threshold; the icon should disappear below 8 logical
   pixels, never grow beyond 16, and not change the miniature's geometry.
   Check an owned fixture with no resolved icon keeps its plain rectangle.
   Overlap owned floating fixtures and check that the front rectangle
   covers the rear icon where they overlap, and that the workspace number
   and halo remain above the artwork. Click through the artwork on a bound
   cell and verify it still selects that workspace. If an existing output
   uses fractional scaling, repeat the placement and resize checks there.
   If the scoped fixtures cannot demonstrate resolved artwork, record those
   checks as unverified; do not substitute unrelated windows.
   In the app icon menu, check the current-workspace tiling toggle and the
   new-workspace default choices separately. After changing the default,
   wait for the menu's workspace selection to become available again and
   check that the next selection works. Restore the original default.
   If the Settings desktop entry is installed, verify `Settings...`
   launches it; otherwise verify the item is disabled.
   In a disposable fixture-only login with the Settings app available, the
   user records and restores the original **Top-bar pager** and **Replace
   Activities button** settings on the **System** page. With both at their
   defaults (on), verify the strip replaces Activities, and check that Super
   and the hot corner (if enabled in GNOME) still open the Overview. Check
   that the button stays replaced when returning from a user-owned lock and
   unlock. Switch **Replace Activities button** off: Activities should
   return immediately alongside the strip and still open the Overview.
   Switch replacement on again, then turn **Top-bar pager** off: the strip
   and its artwork should disappear immediately, Activities should return,
   and the app icon menu should still list workspaces. While the strip is
   off, open or close an owned fixture, then turn the pager back on: the
   strip should show only the current windows and artwork and replace
   Activities without reloading Shell. Finally, disable OmniTiler with
   both settings on and check the strip and its artwork are removed and
   Activities returns.
4. **Direct-scanout smoke.** Use a separate physical Wayland login with
   `MUTTER_DEBUG=kms` set before Shell starts, as in [Lock Screen And
   Direct Scanout](#lock-screen-and-direct-scanout). Reuse the exact same
   fixture surface, output and fullscreen mode for disabled, enabled,
   then disabled observations. With the extension enabled, first exercise
   the border, underlay and preview in windowed mode. In each arm use the
   M2 `borderless_fullscreen` fixture request, confirm native fullscreen and
   focus, then close Overview, the pager, Looking Glass, and any other
   visible chrome. Keep three separate 10-second, hands-off journal intervals
   and the raw scanout assignment or rejection lines joined to the fixture
   and output; the Shell journal filter must not be restricted to
   `[omnitiler]` here. Return the fixture to `windowed` between arms. Require
   positive assignments in the enabled interval if both controls positively
   assign scanout.
   If the fixture never achieves scanout with the extension disabled,
   the fixture smoke is unverified, not proof of a regression or a pass.
   Do not substitute an unrelated application under this authorisation.
   This is not exclusive fullscreen or the Wave 4 physical gaming leg.

If the underlay cannot stay below the members, leaks into Overview, or
breaks otherwise proven direct scanout, capture the smallest joined evidence.
Disable the extension for teardown. For a follow-up fixture build, set
`UNDERLAY_LIVE_TRIAL_ENABLED` to `false` in `gnome/src/presentation.ts`,
rebuild and load it on a fresh login. Repeat the failing leg and verify the
underlay stays hidden as `unrepresentable` even when core requests it; the
border, preview and pager remain independent. Keep the underlay off on the
affected build unless the stacking, Overview and scanout proof is restored.
After the final disable, check that the app icon, pager and all owned
overlay actors are gone, then use
[Recovery and Teardown](#recovery-and-teardown). Record separate pass,
failure or unverified results for each step.

## Real-Session M4 Acceptance

Use the [M1 fixture-only setup](#real-session-m1-acceptance) and a
disposable real GNOME 48+ Wayland session. Use an owned broker, a private
fixture server and two settled owned fixtures. Record joined native frames
and stable sequences (`Meta.Window.get_stable_sequence()`) before and after
each transition. Keep a Shell journal cursor and broker output. Do not
infer resume versus fresh handshake from matching frames alone: if the
available diagnostics don't distinguish the two, mark that part unverified.

1. **Lock/unlock.** The user locks and unlocks without changing the
   fixtures or monitor roster. Verify the extension is inactive on the
   lock screen, its UI and bindings return only in the user session, and
   the same two lifetimes recover. Verify a resumed rather than fresh
   world from lifecycle evidence. Once unlocked, a fresh fixture event
   should still produce normal tiling. Check that any retained pending
   intent acts only with fresh facts and not from a pre-lock receipt;
   if no eligible pending intent can be arranged or identified, record
   that separately as unverified.
   Repeat with an owned user-sticky fixture and compare with the
   ordinary fixture run. Record the number of retained resumes and fresh
   handshakes for each case, and the reported fallback reason when
   available. On an existing secondary display in primary-only mode,
   also run with an ordinary fixture on the secondary: Mutter can hide
   user-sticky provenance there. If native readback or diagnostics cannot
   establish the reason, record that limit.
2. **Close while locked.** Repeat with one owned fixture closed through
   the private fixture protocol while locked. Do not interact with the
   lock screen or any foreign window. On unlock, verify the missing
   lifetime is not resumed and the adapter takes a fresh handshake.
   Check the survivor rejoins ordinary tiling and no stale target is
   applied.
3. **Sleep/wake.** The user sleeps and wakes the system with the owned
   fixtures open, then unlocks if required. Check there are no stale
   geometry, focus or workspace writes from the pre-sleep world and
   that the first ordinary fixture change is handled after the fresh
   bind. Record the sleep and lock transitions separately if both occur.
4. **Monitor hotplug.** Using an expendable secondary display only,
   the user disconnects and reconnects it. Compare fresh monitor and
   fixture readbacks on each edge. During missing or ambiguous output
   evidence, check the adapter does not act through the retired roster;
   once the monitor state is readable, check ordinary fixture tiling
   recovers. Do not change display configuration or use foreign windows.
5. **Broker restart.** Stop only the owned planner service, leaving Shell
   and the fixtures running. Verify OmniTiler leaves no live shortcuts
   or overlays while the service is absent and makes no native writes.
   Restart the owned broker and check that a fresh bind restores tiling
   for the same live fixtures. Record the old and new owner evidence;
   do not restart Shell to induce an owner change.
6. **Extension preferences.** Open OmniTiler's preferences from Extensions.
   Confirm the status and logo render. Change a displayed preference in full
   Settings and check its read-only value updates in the preferences window.
   Confirm the workspace scope agrees with Mutter. Restore any changed
   preference in full Settings.
7. **Debug logging.** Select a repeatable fixture action that emits an
   extension debug record. With debug off, verify the action emits no
   debug record. Turn debug on, repeat the action without restarting Shell
   or the broker, and check for `[omnitiler]` debug records. Turn debug off
   and repeat once more; verify verbose output stops immediately.
8. **Journal export.** Run `omnitiler diagnostics` (also test the full
   Settings export when available). Check that the Shell journal in the
   archive contains the marked fixture evidence from the active unit,
   excludes unrelated Shell messages, and contains no unsanitised personal
   data. Record which Shell unit was active.
9. **Full Settings launcher.** With the application installed, activate
   `Open Full OmniTiler Settings` and confirm the full application opens.
   In a disposable setup without its desktop entry, verify the action is
   unavailable and does not try to run a fallback command.
10. **Shortcut recovery.** This is a separate user-owned leg. It requires
    explicit authorisation for foreign-setting writes in a disposable
    GNOME login, not the user's regular desktop. Stage with
    `just dev-gnome --live --shortcut-recovery-autostart` before logging
    out and back in. Ordinary `--live` does not install the hook. If no
    Settings client exposes the shortcut Apply API, leave these checks
    unverified.
    - Choose a non-reserved chord that shares a foreign binding with an
      unrelated chord. Record the foreign key's effective and nullable
      user values. Preview taking the chord and read back the foreign key
      before Apply: nothing should change. Apply explicitly and check that
      the unrelated chord remains in place.
    - With the owned broker running, disable OmniTiler while unlocked.
      Check that the foreign binding returns to its preimage. Re-enable
      and check that the prior authorised strip is re-applied without a
      new Apply. Repeat the disable check after making an independent
      edit to that foreign key; neither disable nor subsequent re-enable
      should overwrite the edit.
    - On a separate run with an applied conflict and a non-empty ledger,
      stop only the owned broker, then disable OmniTiler while unlocked.
      Verify that the foreign binding is still stripped before logout.
      Log in normally with OmniTiler disabled and check that the GNOME
      autostart recovery restores the key without starting the planner.
      Do not kill the user's Shell to simulate a fresh login.
11. **Appearance.** In the disposable fixture-only login, the user records
    and restores the original OmniTiler appearance and GNOME accent
    settings. With the extension enabled, change the border and underlay
    colours and verify each changes on the appropriate visible surface
    without rebinding. Set different custom colours for the border and
    pager highlight. Check that the focused miniature uses a full-strength
    highlight border and a dimmer fill, and that the current cell always
    uses the system accent. Set the pager highlight to follow the system
    accent and check that the focused miniature remains visible on that cell.
    Change the GNOME accent and check that the current cell and only the
    opted-in border and focus colours follow it. Open the menu before
    changing appearance; check inactive rows stay unchanged and selection
    still works.
    During an owned fixture drag with a valid preview, change the preview
    colour, switch the preview off and back on, and verify no stale
    preview after cancel or release. With fullscreen suppressing the
    overlays, change the colours and check they stay hidden. Disable the
    extension and verify no OmniTiler chrome remains; change the appearance
    again while disabled and confirm a fresh enable uses the new values.

Record separate pass, failure or unverified results; follow
[Recovery and Teardown](#recovery-and-teardown).

## Diagnostics And Journal

- Use the user journal filtered to the exact Shell unit: discover it per
  session (`systemctl --user list-units 'org.gnome.Shell@*'`; upstream
  Wayland units are commonly `org.gnome.Shell@wayland.service`). Where
  `/usr/bin/gnome-shell` exists, `journalctl --user /usr/bin/gnome-shell` is
  a fallback executable filter. The foreground launcher uses the PID of the
  running Shell's session bus owner, so it doesn't depend on that executable
  path. For manual legs, filter on `[omnitiler]` as well (for example,
  `--grep '\[omnitiler\]'`) and keep a pre-start cursor. Read unfiltered Shell
  records when chasing load errors or JavaScript exceptions, and read broker
  evidence from its own log output.
- Diagnostics export matches the exact `org.gnome.Shell@wayland.service` and
  `org.gnome.Shell@user.service` user units, then retains only marked,
  scrubbed OmniTiler records. It does not export the rest of the Shell journal.
- Looking Glass (`Alt`+`F2`, then `lg`) runs arbitrary JavaScript in the live
  Shell process via its Evaluator. Prefer the read-only Windows/Extensions/
  Actors pages; evaluator writes to foreign windows, settings, or the hosting
  terminal are live mutations needing the same authorization, and a mistake
  can crash the desktop. Close it (`Esc`) before handing the session back.

## Lock Screen And Direct Scanout

- The extension must never declare an `unlock-dialog` session mode; while
  locked it does not run. M4 lock-resume legs are user-operated physical
  checks (user locks and unlocks); agents never drive the locked session.
- Mutter debug topics are selected with `MUTTER_DEBUG` (upstream
  [debugging doc](https://github.com/GNOME/mutter/blob/main/doc/debugging.md);
  `kms` is a topic name in `src/core/util.c`). For G1-G4 scanout proof, use a
  dedicated physical Wayland session with `MUTTER_DEBUG=kms` exported before
  Shell starts, per the
  [gaming verification protocol](changes/gaming-verification-protocol.md).
  Evidence is positive and comparative: journal lines showing Mutter assigning
  direct scanout to the fullscreen surface with OmniTiler enabled, against
  the same capture with it disabled. Absence of fallback lines alone proves
  nothing. Exact log wording on GNOME 48-51 is unverified; record raw lines.

## Recovery And Teardown

Targeted settings are `org.gnome.mutter dynamic-workspaces` and
`org.gnome.mutter workspaces-only-on-primary`, and, when used for M2,
`org.gnome.shell.extensions.omnitiler focus-follows-cursor` and
`org.gnome.shell.extensions.omnitiler debug-logging` with the staged schema.
Before any edit, capture each key's user value with
`Gio.Settings.get_user_value(key)`, which is nullable:
`null` means no user override, a variant means that exact user value (see the
[`get_user_value` reference](https://docs.gtk.org/gio/method.Settings.get_user_value.html)).
In GJS: `new Gio.Settings({schema: 'org.gnome.mutter'}).get_user_value('dynamic-workspaces')`;
on dconf-backed hosts `dconf read /org/gnome/mutter/<key>` is the shell
equivalent (empty output means no user value). `gsettings get` alone shows
only the effective value and cannot establish the user value. If a key's
user-value preimage cannot be captured, do not edit that key. At teardown,
restore the captured nullable preimage per changed key: `gsettings set` the
exact value when non-null, otherwise `gsettings reset`, which removes the
user override (`get_user_value` then returns `null`); the effective value
that follows comes from lower-priority defaults and may reflect system or
vendor overrides, not necessarily the schema default. Verify by comparing
`get_user_value` after restore with the preimage, `null` included.

1. Copy the bounded journal slice and broker logs.
2. Disable the extension (`gnome-extensions disable`, never while locked)
   while the test broker is still running. Where the GN2 broker-side shortcut
   restore is implemented, let it complete before stopping the broker.
3. Stop only the broker process this run started, re-verifying executable,
   PID, and start identity first. A pre-existing or D-Bus-activated broker is
   left running and reported, never killed by name.
4. Dispose fixtures (`shutdown`), verify owned windows and socket are gone,
   and remove only the run directory and any extension install this run
   created. A pre-existing install stays. Run
   `just dev-gnome --live-remove-autostart` to remove the owned recovery
   entry and `just dev-gnome --live-remove-settings-desktop` for the owned
   Settings entry before deleting the staged build. If ownership cannot be verified,
   leave the entry alone and report it. If the build was already removed,
   the stale entry cannot recover anything; it still needs teardown.
5. Restore targeted settings as above and verify the restored
   `get_user_value` matches the preimage, `null` included.
6. Respect prior state: return the extension to its pre-run state only if
   this run toggled it; leave pre-existing setups untouched.

If control is lost mid-leg: disable the extension via the tool or the user's
Extensions app, keep physical input available, and let the user log out/in if
needed. Terminate only exact run-started test processes; never kill the
user's `gnome-shell`. On uncertain ownership, preserve residue and report the
exact remaining state instead of broadening cleanup.

## Live Evidence

Record generically: GNOME 48+ Wayland family and physical vs nested venue,
source and artifact identity, owned preimages, bounded operations, stop/crash
outcome, and restoration readbacks. Omit titles, application content, secrets,
raw input, session controls, and machine-specific details. An API return,
exit status, or visual appearance alone is not evidence: distinguish requested
actions, observed effects joined to native state, owned restoration, and
uncertainty, retaining `unknown`/`unsupported` where the fixture reports them.
Do not inject synthetic captures into the live broker; decode and stamp proofs
stay offline. Physical chords, display, game, and lock/unlock acceptance
remain user-observed.

### 2026-12-21 to 2026-12-22: Two-output real session

GNOME 51-series Wayland, fixture-only, with physical user input, a scaled
primary and a static secondary. The 2026-12-22 manual retest ran
[`0ba9a627`](https://github.com/beefsack/OmniTiler/commit/0ba9a62795a09a710f3a2dd54ee1f9a4a6f0fd22)
with `workspaces-only-on-primary` and `dynamic-workspaces` both enabled. These
results cover only the listed legs, not full M2-M4 acceptance or the GNOME 48
floor.

| Leg | Result |
| --- | --- |
| M1 capture, apply and reflow | Pass: after relogin, scoped fixtures tiled without overlap, and survivors reflowed on close. Broker-owner recovery is recorded under M4.5. |
| M2 F4, F5, F6 and focus-left | Pass on [`b60af78b`](https://github.com/beefsack/OmniTiler/commit/b60af78b62b5cf2a14e8d51915ac9e707e38be9e): unmaximize restored the tile; send with follow switched to the destination workspace (with a brief cosmetic resize on arrival); title changes alone did not wake the idle extension; focus-left worked. |
| M2 D1 static-secondary follow sends | Pass after [`9bde3e98`](https://github.com/beefsack/OmniTiler/commit/9bde3e985a1bd7e1de3d8d074a2768e97bc3f4a6): numbered follow sends from the static secondary and directional output follow sends in both directions. |
| M2 fullscreen slot and native workspace switch | Pass on retest after [`3e3d09f3`](https://github.com/beefsack/OmniTiler/commit/3e3d09f3d710442c004a223703ef35f79008914d). A fullscreen fixture kept its tiled slot while a sibling was sent with follow to workspace 2 and back, then returned to its original frame when windowed. Native next/previous workspace switching preserved the stacked layout without visible jumping. Both paths had failed earlier. |
| M2 native restore and move-to-monitor | Pass: a fixture restored from minimize returned to its previous tile; native move-to-monitor tiled a fixture on the secondary and returned it to its previous tile on the primary. |
| M3 border, underlay and pager | Pass for the border, underlay and native workspace pager checks exercised. This does not establish full restack, Overview, fullscreen, stale-row or teardown coverage. |
| M2 drag / M3 drop preview | The preview had failed earlier; retest passed after [`3413fc5b`](https://github.com/beefsack/OmniTiler/commit/3413fc5bd25e66ae64fbeccdc2dc3c2bc8768366). The user saw the preview where the window landed. Escape mid-drag cleared it and left the layout unchanged; closing the dragged fixture cleared it and the survivors reflowed. A drag to the secondary committed without leaving a preview behind. |
| M4.1-M4.2 lock/unlock and close while locked | Unverifiable in this session: the GNOME lock screen was unavailable. |
| M4.3 sleep/wake | Earlier: the session rebound, but two fixtures swapped outputs. On retest, all fixtures stayed on their outputs in one trial with the broker stopped and one with it running. In the running trial the session rebound and frames were already at target. The swap did not recur; its cause remains undetermined. |
| M4.4 hotplug | Pass in one disconnect/reconnect of the secondary. On disconnect its fixture joined the primary and all three tiled; on reconnect it returned to the secondary and both outputs retiled. Each edge retired the session and rebound in about half a second. Transient log noise before retirement: Mutter monitor-index assertions on disconnect and a burst of `report-encode-refused` warnings on reconnect. |
| M4.5 broker restart | Pass: the extension picked up the restarted broker without being re-enabled. |
| M4.6 preferences | Workspace scope passed; full Settings readback was unverifiable without the installed app. |
| M4.7 debug logging | Pass: verbose fixture records followed the off/on/off toggle without a restart. |
| M4.8 journal export | CLI diagnostics passed; full Settings export was not exercised. |
| M4.9 full Settings launcher | Unavailable-state check passed without the desktop entry; installed launch was not exercised. |
| M4.10-M4.11 shortcut recovery and appearance | Not run. |

### 2026-12-22: Two-output real session, drag, focus and appearance

GNOME 51.1 Wayland, fixture-only, with physical user input, a fractionally
scaled primary and a static secondary. The appearance, Overview, pager and
shared-edge legs ran
[`b9375486`](https://github.com/beefsack/OmniTiler/commit/b9375486de33a6deb0900737aa2817624fb94c48).
Later legs ran the extension from
[`9ea2a5e5`](https://github.com/beefsack/OmniTiler/commit/9ea2a5e57eb0a383873ac4e5d64c9ec5a6684865)
or, where a row names a later fix, a build containing it.

| Leg | Result |
| --- | --- |
| Shared-edge resize | Pass in both directions with three tiles. |
| Drag to another output | Pass to an empty and an occupied secondary, including a release on a different side from the first hover. Rapid directional output sends kept their order. |
| Preview onto an empty output | Pass after [`500a7ea2`](https://github.com/beefsack/OmniTiler/commit/500a7ea207b91384786db1ddfc01e92b41141396). The preview appears only once Mutter reports the window on that output. |
| Preview after the source output empties | Failed first: no preview once Mutter moved the only window off the secondary. Pass after [`9c497fe4`](https://github.com/beefsack/OmniTiler/commit/9c497fe4312c754470c73056ff3106bbde954325) on every side of both primary tiles. |
| Refused drop snap-back | Failed first: one drop onto the window's own slot was held as `constraint-clamp` for about 1.5 s. Pass after [`d2b1dc77`](https://github.com/beefsack/OmniTiler/commit/d2b1dc7767ba7da60a803f71d14d3cf7f725ae65): five drops and three Escape cancels all retiled at once with no clamp hold logged. The original write counts were not logged, so the live cause is inferred from the offline reproduction. |
| Keyboard move and resize | Pass for Return and Escape, one trial each. An earlier build once left a keyboard move untiled until the next event; the cause is unproven and it did not recur. |
| Focus follows cursor | Pass: entering a window focused it, keyboard focus held with the pointer still or moving inside the same window, re-entry refocused, and switching the setting off took effect at once. |
| Modal dialog | Pass: a tiled fixture turned modal and back, settling in about 0.3 s each way. |
| Overview and fullscreen | Pass: the border hid in the Overview and returned; a fullscreen fixture stayed fullscreen while the other output maximized and restored. |
| Pager | Pass for keyboard activation, the active marker and removal of a vanished row while the menu was open. Refusal of a click on a stale row is unverified. |
| Appearance and teardown | Pass: border, underlay, preview and pager colours and the GNOME accent updated live; drops still worked with the preview switched off; disabling removed the border and pager and kept window frames. |

Not covered: native animation under fractional scale. User sticky, selector
modes, roster settings and rebinds are in the next section. Many default
shortcuts were refused as conflicts with existing GNOME bindings.

### 2026-12-22: Two-output real session, selector modes and roster

Same outputs and conditions, running
[`d2b1dc77`](https://github.com/beefsack/OmniTiler/commit/d2b1dc7767ba7da60a803f71d14d3cf7f725ae65)
fixture-only. Native workspace counts and active indexes were read alongside
the user's observations.

| Leg | Result |
| --- | --- |
| Primary-only, dynamic on | Pass: follow sends moved the fixture and the primary's view while the static secondary stayed put. GNOME pruned each emptied workspace and the survivor kept its workspace. |
| Primary-only, dynamic off | Pass for growth: sends past the last of four workspaces added a trailing spare each time, ending at seven. |
| All outputs, dynamic off and on | Pass: both outputs followed the selector. Turning dynamic on pruned seven workspaces to four at once, with every fixture still on its own workspace. |
| Setting toggles | Pass: each toggle of either Mutter key produced a fresh binding in under 0.2 s with tiles unchanged. |
| User sticky | Pass on the primary and secondary for following workspace switches, and for retiling only on the current workspace when unpinned. Failed for size: a tiled fixture that had never floated kept its tile size instead of the [centred 60% placement](decisions/window-state.md#sticky-floating). Fixed in [`bd97d87c`](https://github.com/beefsack/OmniTiler/commit/bd97d87cb8284417f74ab46f51ea1d276b42b8e1), [retested below](#2026-12-22-real-session-pinned-window-size). |
| Maximize and restore | Pass: the fixture returned to its exact earlier size. |
| Rebind | Pass: after changing the float shortcut while running, the old chord did nothing and the new one floated and retiled the window. |
| Removing empty workspaces, dynamic off | Unverified: a fixture-scoped build reports unknown occupancy, so core rightly never removes a workspace. |

With dynamic workspaces off, Mutter saves the new count to the user's
`org.gnome.desktop.wm.preferences num-workspaces` whenever a workspace is
added or removed. Capture that key's user value before a static-roster leg and
restore it at teardown.

### 2026-12-22: Private devkit, static workspace roster

Unscoped build of
[`bd97d87c`](https://github.com/beefsack/OmniTiler/commit/bd97d87cb8284417f74ab46f51ea1d276b42b8e1)
in private two-output GNOME 51.1 devkits, run once per
`workspaces-only-on-primary` value with the same results. Dynamic workspaces
were confirmed off inside the Shell, with four native workspaces, before the
extension was enabled.

| Leg | Result |
| --- | --- |
| Occupied and emptied workspaces | Pass: a workspace survived while one fixture remained on it and was removed once the last fixture left. The active workspace and the secondary fixture did not move. |
| Configured workspace count | As designed: enabling the extension reduced four mostly empty workspaces to two, and Mutter changed `num-workspaces` from 4 to 2. OmniTiler workspaces are dynamic on every platform, and KWin likewise saves its desktop count on every create and remove. The earlier count is not restored on disable. |
| Pinned window size | Unverified: neither Clutter virtual keys nor a private Mutter RemoteDesktop session triggered the extension's shortcuts. |

### 2026-12-22: Real session, pinned window size

GNOME 51.1 Wayland, fixture-only build of
[`6c004b3e`](https://github.com/beefsack/OmniTiler/commit/6c004b3e4669b80a8532603061d943802e62ae21), physical
shortcuts and two tiled Wayland fixtures on one output. Sizes are fixture
client sizes; positions are the user's observations.

| Leg | Result |
| --- | --- |
| Pin a tile that had never floated | Pass: it went from 1009x1068 to 1216x626, about 60% of the work area, and moved to the centre. The other tile took the freed space. |
| Unpin | Pass: both windows returned to equal tiles. The unpinned window took the right-hand slot, as a fresh admission. |
| Drag while pinned, unpin, pin again | It returned to the centre, not to where it was dragged. This is shared core behavior: a drag does not update the saved placement of a pinned window. |

### 2026-12-22: Private devkit, full Settings

One private GNOME 51.1 devkit per run, with product input sent only through
its own compositor. This is development evidence and does not replace the
real-session M4 legs.

| Check | Result |
| --- | --- |
| Installed launch from preferences | Pass at [`52b2b5c2`](https://github.com/beefsack/OmniTiler/commit/52b2b5c2bc) with the Nix package: 10 of 10 launches, two from the unchanged desktop entry and eight through a logging copy of it. Shell matched the window to `com.omnitiler.Settings.desktop` and showed the OmniTiler icon. Preferences report only a refused launch, not an app that exits straight after starting. |
| Settings to preferences | Pass at [`f3e51979`](https://github.com/beefsack/OmniTiler/commit/f3e519792c) with a local build: open preferences updated without reopening. Full Settings shows an external settings write only after Reload. |
| Debug logging toggle | Pass at `f3e51979` by keyboard, off/on/off, followed by an ordinary save without a revision conflict. |
| Diagnostics export | Pass at `f3e51979`: archive members matched the preview, no home path, user name or host name was found, and a second save to the same path was refused. |

### 2026-12-22: Private devkit, inactive-workspace writes

Direct `move_resize_frame` calls on owned windows, bypassing the extension's
deferral. Private sessions start in the overview, whose live thumbnails can
keep hidden windows drawing: close it before each trial and record its state
with every write.

| Host and client | Result |
| --- | --- |
| Mutter 51.1, Wayland client waiting on a frame callback | Five real resizes with the overview closed and a callback outstanding for about 3 s. All five were acknowledged promptly; two committed while still inactive (about 2.3 s and 3.9 s later) and three only after the workspace was shown. The callbacks were requested before hiding, so a request made while hidden is untested. |
| Mutter 51.1, moves on an inactive workspace | Settled in the sampled frames with no focus, active-workspace or stacking change. Visible jumps and MRU order were not checked. |
| Mutter 51.1, XWayland resize | Unverified: no real in-range resize was recorded with proof of the normal view. |
| Mutter 48.3.1 | Inconclusive: the overview was open in the sampled states and no callback was outstanding at any write. |

From source, Mutter flushes a hidden client's pending callback on configure in
49.6-49.8 and from 50.1, but not in 48.0-48.8, 49.0-49.5 or 50.0. The 51.1
result shows that this flush does not guarantee settlement.

### 2026-12-22: Private devkit, asynchronous Wayland resizes

GNOME 51.1 with the overview closed, counted from core's consumed state rather
than the `ConstraintClamp` label, which also covers a transient hold.

| Case | Before | After reporting no readback until the size settles or a retry at least 500 ms later |
| --- | --- | --- |
| Prompt client | 50 of 50 resizes recorded as clamps, 20 with a false learned minimum | Same-origin shrink: none in 10 |
| Client committing about 300 ms late | 20 of 20 recorded as clamps, 10 with a false minimum | Shrink: none in 10 |
| Three-tile shrink | Not run live; an offline broker test shows the sibling resized and then undone | None in 10, and no sibling reversal |
| Client that refuses to shrink | Not run | Clamp and minimum learned in 10 of 10, on the first eligible event about 1 s later |

A real refusal is learned only when a later event causes a retry. A client
slower than 500 ms can still be misread if a retry arrives before its commit.

### 2026-12-25: Private devkit, owned mode first run

GNOME 51.1, two equal virtual outputs, `--owned-dev`, synthetic input only.
Screenshots showed end states; nothing here shows whether a flash is visible.

| Check | Result |
| --- | --- |
| Switching on one display leaves the other alone | Pass |
| New windows into a shown or newly switched workspace | Hold releases in ms. First run: unscoped Wayland windows released inside `mapped` never painted; fixed by releasing before the next redraw, rechecked with batch spawns and a GTK app |
| Dialog under a hidden parent, unscoped | Wayland and X11 modal stay inhibited past 2 s until the family shows |
| Sends: stay, other display with and without follow | First run: left sends failed, because a Wayland window's `move_to_monitor` alone never landed; fixed by writing the arrival frame after any accepted move. Both directions pass for Wayland and X11; left from the leftmost display is refused |
| Modal families, Wayland and X11 | Hide, show and send together |
| Non-modal dialog and app on different workspaces | Sending either moves only that window; no new log lines in 3 s |
| Minimised window focused again | Unminimised; if hidden meanwhile it stays hidden (activation is stage 5) |
| Broker SIGKILL, SIGTERM; extension disable | All shown within about 40 ms |
| Broker SIGSTOP | All shown when the pending call's deadline expires: about 2 s after a keypress, up to 25 s when idle in the long poll (10 to 17 s seen) |
| 300 rapid switches, dialogs open, unscoped | No crash, JS errors or stuck window; logs settled. One earlier empty restore is not reproduced or explained |
| Window moved by `move_to_monitor`, then switch away and back | First run: stayed inhibited, because a stale minimised slot claimed its row; fixed in core, passes, also when then minimised. A real drag or native move key is untested |
| Focus after switching to a workspace with windows | First run: empty. Fixed in core (including a minimised remembered window); plain, floating and sticky restore, sticky slowly |
| Output removal and return | Not possible: `ApplyMonitorsConfig` removal crashes the 51.1 devkit |

- Under `--scope-class`, a Wayland window's class is unknown at
  `window-created`, so the new-window hold never engages. Test the hold
  unscoped.
- X11 modality needs `_NET_WM_STATE_MODAL` set before mapping.
- Without clearing the private keyfile's `wm`, `mutter` and `shell`
  keybindings, chords silently do nothing. The launcher suppresses the
  welcome dialog in the private settings.
- Mutter ignores `move_to_monitor` on an already minimised Wayland window; X11
  honours it.

### 2026-12-30: Two-output real session, lock, sleep and per-display workspaces

GNOME 51.1 Wayland, two outputs, physical user input, unscoped build of
[`80dd16c1`](https://github.com/beefsack/OmniTiler/commit/80dd16c1157c9460da147453ec38646bf4c316ab)
with ordinary applications as well as fixtures. Results are the user's
observations; resumes, fresh handshakes and timings come from the logs.

| Leg | Result |
| --- | --- |
| M4.1 lock/unlock | Pass for layout and focus, with a resumed session. The border was missing after one unlock; it did not recur and the cause is unknown. |
| M4.1 with a pinned window | Pass when no empty workspace had been visited: the session resumed and the window stayed floating and pinned. After visiting an empty workspace, the resume proof failed and a fresh handshake retiled everything, losing the pinned float and the layout. |
| Dialog whose parent closed, across a lock | Pass: it stayed floating in place and kept focus and border. |
| M4.2 close while locked | Pass: the resume proof failed, a fresh handshake followed and the survivors filled the gap. The gap stayed visible for about half a second. |
| M4.3 sleep/wake | The session rebound, but a floating window came back tiled. The adapter drops its session before sleep, so floats, pins and layout are not kept. |
| Print dialog | Pass: directional focus and move worked from the dialog and its parent, and closing it returned focus and border to the parent. |
| Per-display workspaces on | Pass for switching each display on its own, and for a quick minimise and restore. |
| Per-display workspaces off | Pass: windows on two occupied workspaces of one display gathered onto its single workspace and tiled, with none lost. |
| Alt+Tab to a window on a hidden workspace | Pass, including to an open print dialog, for windows opened after per-display workspaces was turned on. Failed for windows already open: the pick did nothing. |
| Per-display toggle in full Settings | Failed: the toggle is not shown. The legs above set the key with `gsettings`. |
| Unpin after GNOME's own shortcut | Failed: after pinning with OmniTiler and then unsticking with GNOME's move-to-workspace shortcut, the OmniTiler unpin did nothing. |

Each fresh handshake took about 0.5 to 0.65 s to reach its first settings
snapshot, against about 10 ms for a resume. The gap seen after unlock lasted
about as long, but the two were not measured together.

M4.10 and M4.11 are still not run.
