# GNOME M4 lock and recovery

Connect the Wave 3 GNOME Shell adapter to the existing
[GN5 lock lifecycle](../porting/world-contract.md#gnome-lock-lifecycle).
Keep extension enables independent, retain only broker/core state allowed by
GN5, and recover without polling. The second part adds GNOME Settings
integration, extension preferences, and diagnostics. The shortcut backend
and shortcut preimage restoration remain separate work.

- Fence Shell activity on disable and recovery boundaries. Use exact Mutter
  lifetimes and the physical roster; if resume cannot be proved, explicitly
  start a fresh world.
- Recover on logind sleep transitions, monitor changes and planner owner
  changes. Treat direct replacement of the selected Shell owner as loss of
  the old owner even without a separate vanish event.
- Exercise the production adapter with the real broker evaluator; leave
  compositor event ordering and physical acceptance to the
  [real-session leg](../live-gnome-testing.md#real-session-m4-acceptance).

## Membership evidence

The resume grant carries physical workspace IDs, not retained window homes.
Positive native evidence can exclude universally ungoverned surfaces. It
cannot tell whether a currently sticky window already had a retained home at
suspend. Ambiguous membership therefore takes the explicit fresh handshake
path rather than guessing which rows to omit. A lifetime closed during lock
cannot contribute positive close evidence after a stateless re-enable.

The GNOME opt-in to `broker_world_eval` exercises the armed broker and core
without touching a real session or durable stores. Transport and owner races
also need targeted tests because the evaluator serialises its input.

## Offline evidence

- A settled world resumes after workspace roster churn. The proof carries
  the surviving native IDs and a minimised member but omits a desktop
  surface. A lock-time close, birth or membership change rejects proof;
  stale capabilities, a different workspace count, and a lost grant also
  lead to explicit fresh handshakes.
- The evaluator imports an intent while its member is minimised. A retained
  proof with fresh minimised facts does not apply the intent; a later
  readable unminimised capture does. The Shell adapter imports no intent
  records on proof.
- Sleep and hotplug give up the old generation before fetching current
  monitor facts. Planner restart binds a separate evaluator process.
  Physical recovery and the frequency of fallbacks remain open.

## Settings, preferences and diagnostics

- Keep the GNOME preferences in GSettings, with one Rust writer and GN3
  schema discovery. Report an unavailable schema instead of substituting
  another settings store.
- Show status and current preferences read-only in the extension preferences
  window, and launch the full Settings application only when its desktop
  entry is installed. D6.1 keeps preference edits in Rust Settings. Use artwork
  generated from the same logo source as the full application.
- Mark extension journal messages with `[omnitiler]`; gate verbose output
  with the live `debug-logging` preference. The Rust backend sends the
  existing `SetLogLevel` call separately for broker logs. The RPC remains
  in-memory and does not write compositor settings.
- Export only extension records marked `[omnitiler]` from the exact
  `org.gnome.Shell@wayland.service` and `org.gnome.Shell@user.service` user
  units. The journal reader filters before the cap; the archive keeps the
  prefix and projects only scrubbed structural fields.
- Publish the existing v4 computational settings from GSettings on bind
  and on changes. Keep workspace mode tied to the native Mutter scope and
  leave unsupported cursor warp unauthorised.
- Keep preferences, log-level changes and export behaviour in the
  [real-session leg](../live-gnome-testing.md#real-session-m4-acceptance).
  Installing the desktop entry and wiring the backend into the unified
  Settings UI remain Track 2A work.

Offline, the isolated GSettings fixture verified a schema read, write and
native monitor notification. The real broker evaluator changed target
geometry after one live gap settings publication without a rebind. Archive
fixtures retain marked info, warning and debug events for both supported
units and reject unmarked or unsafe messages. The canonical and symbolic
logos reproduce with `node scripts/generate-icon.mjs --symbolic`.
