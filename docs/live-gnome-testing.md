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
| Broker D-Bus interface `com.omnitiler.Planner1` | Landed (shared Linux broker); the GNOME extension is its future client |
| Diagnostics journal scrub for `[omnitiler]` on the exact Shell unit | Landed in the scrubber/exporters; M1 must emit the marker |
| Fixture Wayland `app_id` `OmniTilerTestWindow` | Landed; see [Fixture-First](#fixture-first-live-tests) |
| `gnome/` extension, uuid `omnitiler@omnitiler.com` | Planned for M1 (compat shim, async D-Bus client, observe/apply); no scaffold exists yet |
| `just dev-gnome` | Fail-closed stub; M1 replaces it |

Do not present a planned command as working. Until M1 lands, live GNOME work
is read-only host queries and fixture-only checks needing no extension;
re-verify this guide against the landed scaffold before the first mutating leg.

## Safety And Hygiene

- Agent legs test fixture windows only, scoped fixture-only with the exact
  default `--scope-class OmniTilerTestWindow`. Foreign applications are only
  for app-specific investigations after trying the fixture, named explicitly
  in the approved scope. Never touch the terminal hosting the agent session:
  if it cannot be distinguished with certainty, stop before any
  window-affecting step.
- Preserve unrelated windows, applications, workspaces, displays, settings,
  and processes. No `sudo`, no system-path writes, no broad cleanup or
  process-name kills, no display-configuration changes, and never close or
  kill user windows. Do not write the user's stored tiler settings; the only
  settings a leg may write are the targeted Mutter keys in
  [Recovery](#recovery-and-teardown), with preimages.
- Do not overwrite an existing extension install, and do not toggle a
  pre-existing live OmniTiler setup (enabled extension or running broker) by
  default. Record prior state first: install present, extension enabled or
  not, broker already running or not, and both targeted keys' nullable
  user-value preimages (see [Recovery](#recovery-and-teardown)).
  Anything that pre-existed is prior state to respect at teardown, not run
  property to replace.
- Physical actions stay user-owned: log out/in (the normal Wayland reload
  path), lock/unlock, chords, and observations. Agents do not perform or
  synthesize them, and a user-owned relogin inside an approved leg is normal
  procedure, not a violation. Fullscreen games and lock/unlock are legitimate
  venues for the G1-G4 and M4 legs that name them; they are only out of scope
  for legs that do not.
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

Planned M1 procedure; verify against the landed scaffold.

- Install user-locally only, into
  `$XDG_DATA_HOME/gnome-shell/extensions/omnitiler@omnitiler.com/` by copy,
  symlink, or `gnome-extensions install <bundle>`, and only when no install
  already exists there. Compile the schema in place with
  `glib-compile-schemas` for dev installs (the EGO zip excludes
  `gschemas.compiled`). Toggle with `gnome-extensions enable|disable|info
  omnitiler@omnitiler.com`, probing `gnome-extensions help <command>` for
  local syntax; confirm through `info` and the journal, not exit status.
- Code edits need a new Shell process: loaded JavaScript cannot unload, and
  Wayland cannot restart Shell in-session, so real-session legs pick up
  changes after a user log out/in. A disable/enable cycle is not proof new
  code loaded.
- Iterate nested/devkit instead (commands verified in the
  [GJS debugging guide](https://gjs.guide/extensions/development/debugging.html)
  and [Mutter's building docs](https://github.com/GNOME/mutter/blob/main/doc/building-and-running.md)):

  ```sh
  dbus-run-session gnome-shell --devkit --wayland   # GNOME 49+
  dbus-run-session gnome-shell --nested --wayland   # GNOME 48
  ```

  Pick by `gnome-shell --version`/`--help`, not assumption. The nested Shell
  displays its window through the parent display, so parent-display access is
  expected; isolation comes from the separate `dbus-run-session` bus and from
  run-private `XDG_DATA_HOME`/`XDG_CONFIG_HOME`/`XDG_STATE_HOME` where
  supported, so its installs and settings never touch the host session's.
  Nested instances are still not fully isolated, and shortcuts may not reach
  a nested compositor, so nested runs prove neither physical chords nor
  acceptance or performance.

## Diagnostics And Journal

- Use the user journal filtered to the exact Shell unit: discover it per
  session (`systemctl --user list-units 'org.gnome.Shell@*'`; upstream
  Wayland units are commonly `org.gnome.Shell@wayland.service`). Where
  `/usr/bin/gnome-shell` exists, `journalctl --user /usr/bin/gnome-shell` is
  a fallback executable filter. Filter also on the planned `[omnitiler]`
  marker, for example `--grep '\[omnitiler\]'`; keep a pre-start cursor so a
  leg's records stay bounded, and read unfiltered Shell records when chasing
  load errors or JavaScript exceptions. Until M1 emits the marker, broker
  evidence comes from the broker's own log output.
- Diagnostics export limitation: the exporter (`crates/tiler-log/src/scrub.rs`,
  `GNOME_SHELL_UNIT`) exports only records from
  `org.gnome.Shell@wayland.service` carrying `[omnitiler]`; records under any
  other unit name are excluded, whatever the journal itself shows.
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

Targeted settings are only `org.gnome.mutter dynamic-workspaces` and
`org.gnome.mutter workspaces-only-on-primary`. Before any edit, capture each
key's user value with `Gio.Settings.get_user_value(key)`, which is nullable:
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
   created. A pre-existing install stays.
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
