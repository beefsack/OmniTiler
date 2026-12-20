# GNOME M4 lock and recovery

Connect the Wave 3 GNOME Shell adapter to the existing
[GN5 lock lifecycle](../porting/world-contract.md#gnome-lock-lifecycle).
Keep extension enables independent, retain only broker/core state allowed by
GN5, and recover without polling. Settings, shortcut preimage restoration,
and observability follow-ups are outside this change.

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
