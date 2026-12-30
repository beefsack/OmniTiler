# GNOME M4 lock and recovery

Connect the Wave 3 GNOME Shell adapter to the existing
[GN5 lock lifecycle](../porting/world-contract.md#gnome-lock-lifecycle).
Keep extension enables independent, retain only broker/core state allowed by
GN5, and recover without polling. The second part adds GNOME Settings
integration, extension preferences, and diagnostics. The third part covers
the Rust shortcut backend and shortcut preimage recovery. The staged
preview and confirmation UI remains Track 2A.

- Fence Shell activity on disable and recovery boundaries. Use exact Mutter
  lifetimes and the physical roster; if resume cannot be proved, explicitly
  start a fresh world.
- Fence native-mode capture and writes on logind sleep; keep the binding
  and fetch fresh display facts on wake. Recover on monitor and planner owner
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
path rather than guessing which rows to omit. After a stateless re-enable,
absence from coherent complete proof inventory establishes an ordinary close
without an explicit close event.

The GNOME opt-in to `broker_world_eval` exercises the armed broker and core
without touching a real session or durable stores. Transport and owner races
also need targeted tests because the evaluator serialises its input.

## Offline evidence

- A settled world resumes after workspace roster churn. The proof carries
  the surviving native IDs and a minimised member but omits a desktop
  surface. A lock-time close is processed normally when the remaining proof
  matches. A birth, surviving home mismatch, stale capabilities, different
  workspace count or lost grant still leads to an explicit fresh handshake.
- The evaluator imports an intent while its member is minimised. A retained
  proof with fresh minimised facts does not apply the intent; a later
  readable unminimised capture does. The Shell adapter imports no intent
  records on proof.
- Native-mode wake fetches fresh display facts before capturing on the
  retained generation. A display change uses the existing monitor recovery
  path. Tiler-owned per-display mode still releases windows and handshakes
  fresh on wake. Planner restart binds a separate evaluator process.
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

## Appearance preferences

Apply stored border, underlay, drag preview and pager appearance in Shell
on enable and on settings events. Offline actor and Shell-entry tests cover
in-place repaint, independent theme switches, preview retirement and
signal teardown. Leave native pixels and Shell signal delivery to the
[real-session leg](../live-gnome-testing.md#real-session-m4-acceptance).
The settings schema, Rust writer and world contract are unchanged.

## Shortcut reconciliation and recovery

- Reuse GN3 discovery for the extension schema and resolve the desktop's
  foreign shortcut holders without changing their values during preview.
  Only explicit Apply persists the shortcut choice and authorises the
  minimum chord removals. Use the durable ledger before each native write.
- On unlocked disable, the existing selected-Shell-owner broker method
  conditionally restores non-empty ledgers. On fresh enable, the broker
  re-applies the saved authorisation, not newly discovered conflicts.
  On GNOME login with the extension disabled, a GNOME-package-only
  one-shot checks for orphaned preimages without starting the planner.
- Isolated tests cover first-touch preimages, least-change stripping, drift,
  stale previews and login recovery. On a private bus, the real Settings
  Apply feeds the same ledger that broker restore consumes and a fresh
  handshake re-applies the saved strip without a second Apply. The user-owned
  [real-session leg](../live-gnome-testing.md#real-session-m4-acceptance)
  needs separate authorisation for foreign-setting writes.

## Decisions for external review

### Appearance

- Use the Shell's native St accent for the border and existing current
  workspace pager label, with independent theme switches. Read the
  interface preference without writing it and only after proving its schema
  and key exist. Otherwise, use the configured colour. Shell itself
  refreshes St accent styles when the system changes. Keep the pager
  text-only; no new miniature or selection policy.
- Accept only the catalog hex forms before producing St styles. Preserve
  each stored alpha byte through St's RGBA conversion. Keep schema
  defaults as the paint fallback for malformed native values, without
  changing storage or accepting arbitrary CSS.
- Repaint only the retained, visible surfaces in place. Do not request a
  new world, change a menu selection proof, or revisit visibility from a
  style signal. Turning the drag preview off retires only its own lane;
  turning it on waits for the next accepted preview rather than restoring
  old geometry.

### Shortcut implementation

- Persist authored shortcut intent and the exact approved foreign vectors in
  one extension GSettings key, separate from the action arrays consumed by
  Shell. Deriving the choice from those arrays loses intent; a second
  settings store would violate GN3. Automatic re-apply uses those same
  holder/value pairs, not a new conflict scan or a new S1 call.
- Compare and strip only proven equivalent accelerators in stock GNOME
  shortcut schemas. Unknown spellings, layout-dependent digit keysyms and
  optional extension schemas are not stripped. Native registration can
  still refuse an action when a conflict cannot be proved in Rust.
- Use effective string vectors as preimages. This avoids inferring the
  active GSettings backend from the environment or depending on dconf
  directly. Restoring a vector that originally came from a default can
  pin that default. A fresh comparison rejects observed external edits;
  GSettings has no compare-and-set to exclude an unrelated writer between
  that comparison and the write.
- Require explicit Restore before an Apply that would stop claiming a
  previously owned strip. Restoring an undisclosed vector during Apply would
  hide a host mutation; leaving it stripped until disable would retain
  ownership the new choice does not ask for.
- Use a GNOME-only XDG autostart entry rather than a systemd-specific unit,
  a resident planner or a broker startup check that never runs when the
  extension stays disabled. The live dev installer stages the entry only
  when explicitly requested; production installation belongs to the
  GNOME package in Wave 4.
  The staged entry points to the development build rather than assuming the
  login PATH can find it. Teardown removes the owned entry independently of
  the extension install.
- Finish the approved re-apply before replying to the fresh handshake, so
  Shell does not register against bindings about to change. The sweep runs
  outside the world lock and yields to newer lifecycle requests. Slow
  native reads can still outlast the Shell discovery deadline.
- Check receipt currency and supersession before discovery, native reads,
  and each step leading to a write. A write already dispatched completes
  verification and ledger settlement; a later operation remains serialised
  behind it.
- Treat a drifted live value as outside the ledger's ownership. Keep its
  preimage, refuse to overwrite drift, and stop requiring Restore for the
  old strip once its saved approval is revoked.
- Preview saved approval revocation even when automatic restore already
  emptied the ledger. Validate the same saved state for preview and execution.
  For uninstall, a missing or corrupt own state cannot suppress recovery of
  a valid foreign preimage ledger.
- Use the same saved-approval rule for unavailable stock holders and
  externally drifted holders: carry the exact approval while Override OS
  still claims every removed chord, or require explicit Restore to revoke it.
  An unrecognisable approval cannot be released by Apply. Restore retains
  unreadable ledger rows for a later attempt; an unavailable holder is not
  authorised by the current preview.
- Settle a crash-pending entry without rewriting the host when a fresh
  comparison shows its exact pending intended value.
- Keep dev-staging ownership metadata out of the distributable autostart
  template. The live installer adds the marker before publishing its own
  entry; teardown still requires that marker.
- Keep the existing subprocess timeout and concurrent drains. Decode each
  byte stream lossily so one invalid UTF-8 byte does not hide the
  remainder of the diagnostics.
- Do not infer the absence of saved re-apply approvals from an empty
  preimage ledger. A successful automatic restore empties the ledger while
  deliberately retaining approvals in GSettings. Without separate
  authoritative evidence, a fresh handshake still resolves the own schema
  and reads the saved state.
