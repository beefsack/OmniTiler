# GNOME tiler-owned workspaces per display (approved, opt-in implemented)

Goal: on GNOME 50+, OmniTiler owns a workspace list per display and hides
windows with `MetaWindow.inhibit_mapped()`. GNOME 48/49 keep today's native
workspaces. User 2026-12-23: the mode ships in 0.1 but is
**off by default** until lock and unlock have been tested on a suitable setup.
User 2026-12-24: lock resume (G5) is [deferred](#decisions-user-2026-12-23-and-2026-12-24);
it must be built and tested on a real lock before the mode is on by default.
User 2026-12-24: core's level-triggered visibility rule ships in GNOME
tiler-owned mode only in 0.1, behind `levelTriggeredVisibility`; Windows adopts
it after 0.1.
The approved wording has landed in the project records ([wording
landed](#wording-landed)); [GNOME workspace
strategy](../decisions/gnome.md#gnome-workspace-strategy-01-vs-post-01) as
amended states the tiler-owned mode.

Activation over a fullscreen window is settled (User 2026-12-24): GNOME's own
freshness rule, with no extra guard.

**This is materially harder than the prototype's "hide with one call" suggests.** Core's suppression
route was built around Windows: it hides only at a switch, skips maximised and
fullscreen windows, ignores dialog parents, and forgets every window's
workspace on a fresh handshake, which GNOME performs on monitor change and
sleep.

A throwaway prototype has since run the mechanism on GNOME Shell/Mutter 51.1,
in a private devkit with two virtual outputs. It is not in this repository.
`[live]` marks what was observed there. `[M]` marks what is read from Mutter or
Shell source (51.1; 50.7 spot-checked) and was **not observed**. Nothing has run
on 48-50, on physical displays or through a lock. Round 4 (Stage 0 rule
verification, 51.1 devkit) has since run the whole-family rule in section 5;
its observed notes are marked `[live]` below and its pass claims rest only on
final-code logs. All round-4 input was synthetic, not hardware input.

## 1. Core and contract

`host_owned:false` does not cover GNOME end to end.

What works: per-output views and history, select/relative/numbered/previous,
send, send-directional and workspace migration resolve without any host branch
(`world_commands.rs` `resolve_positional_selection`). The broker passes
`windowSuppression` targets and receipts through unread
(`world_broker/capture.rs` `gate_decoded_attempts_by_clock`). Settings no longer
force a workspace mode (`settings_state.rs`, the `AllOutputs`/`PrimaryOnly`
match).

The extension would declare `hostOwned:false`, `windowSuppression:true`,
`nativeSelectorScope:"per-output"`, `nativeDynamicRoster:false` and
`sharedNativeRoster:false`, and send no native facts (core refuses them,
`world_admit_v4.rs`).

Gaps (paths under `crates/tiler-core/src/` unless stated):

| # | Gap | Evidence | Fix |
|---|---|---|---|
| G1 | Visibility targets exist only for a selection. A send without follow, a restored window or a new window on a hidden workspace is never hidden | `world_selection/command.rs` `apply_one_pending_selection`; `world_sends.rs` `settle_send`. Windows covers membership moves in its own crate: `move_membership` in `tiler-windows` (`world_native_ops.rs`) hides when the target workspace is not that output's current view, and reveals and writes the frame when it is | `levelTriggeredVisibility`: an eligible window is shown iff its home is its output's current view |
| G2 | Maximised (GNOME declares `maximize`), fullscreen and minimised windows get no hide target. Settlement also requires not minimised and not host-hidden, so relaxing targets alone would leave a hide that can never confirm | `command.rs` `decorate_selection_visibility`, `selection_member_blocked`, `selection_route_eligible`; `terminal.rs` `switch_confirms_target`, `prove_selection_arrival`; `feedback.rs` `observed_member_confirms`; `world_commands.rs` `staged_hidden` | Capability `stateNeutralSuppression` ("suppression leaves window state untouched") relaxes the state facts in all of these, except that arrival proof for shows (`prove_selection_arrival`) stays strict: stage 4 must check that a minimised hidden window given focus is unminimised. The report stays truthful (`hostHidden`, `suppressionOwned` both true), so layout never writes to hidden windows |
| G3 | A dialog is homed to the current view, not its parent's workspace | `world_members.rs` `reconcile_members`. GNOME reports the parent as `owner` (`observe.ts` `transientFor`); `WindowFact.parent` is unused | Where core assigns homes (`hostOwned:false`), a modal dialog takes the home of the window it blocks, moves with it, and follows it for visibility whatever its own sticky value. Sending the dialog sends that window, and both move together; if that window cannot be moved, the send is refused and neither moves. Any other window with a parent is an ordinary window with its own home, and is sent individually. General behaviour, no capability |
| G4 | A fresh handshake puts every window on current views; nothing can seed a workspace | `world_members.rs` `reconcile_members` | Persist homes (§4) |
| G5 | Lock resume refuses `host_owned:false`, and the whole proof is native-order based | `world_retention.rs` `capture_snapshot`, `physical_order`, `verify_proof`; the grant also drives GNOME's workspace seeding (`capture-loop.ts`) | **Deferred** (User 2026-12-24); required before default-on, tested on a real lock. Until then unlock makes a fresh handshake that restores stored homes and float/sticky choices; tile order, workspace history and which workspace each display was showing are not retained. Later fix: a second resume arm (same connector set, stable window ids, per-output workspaces rebound by ordinal, empty native roster, no seeding loop) |
| G6 | `focus` on a hidden-workspace window is refused and does not switch | `world_commands.rs` `Focus` arm, `staged_hidden` | `focus{win}` on a window whose suppression we own selects its workspace first. General behaviour, no capability |
| G7 | No clear-focus instruction ([backlog](../backlog.md)) | `FocusRequest` always names a window | Not needed here: the extension already calls `unset_input_focus` (`gnome/src/selection-lane.ts`) |
| G8 | Focus arrival cannot be proved. The TS encoder only writes native-arm brackets, and core refuses that arm when `host_owned:false` | `ts/world-client/src/encode-attempts.ts` `encodeV4ArrivalBracket`; `world_admit_v4.rs` `arrival-host-mismatch`; `terminal.rs` | Add the output-arm encoding, and a ledger-based arrival check in the GNOME lane |

Gating, checked against what Windows and KDE send today:

- **G2** sits under `stateNeutralSuppression`, with the apply-rule focus-clear
  relaxation. Nothing else does. The relaxation is only in the selection-route
  and selection-decorate visibility gates: there, the minimised, host-hidden,
  fullscreen and maximised facts, and the derived hidden, overlay-fullscreen
  and overlay-maximised flags that copy those facts, do not withhold a target.
  Classification is unchanged (the overlay flags still derive straight from
  the facts in `window_classify.rs`), and every other use of the overlay and
  hidden flags - frame writes, presentation, born clears, gestures - is
  unchanged, so layout still never writes to a hidden window.
- **G1** would change Windows, which also declares `hostOwned:false` and
  `windowSuppression:true` and hides and reveals on membership moves in its own
  crate (`move_membership` in `tiler-windows` hides when the target workspace
  is not that output's current view, and reveals and writes the frame when it
  is). It stays opt-in in 0.1 under a second capability,
  `levelTriggeredVisibility`, true only for GNOME tiler-owned mode (settled
  User 2026-12-24); Windows adopts the rule after 0.1.
- **G3** is general for `hostOwned:false`. Windows sends `owner`, `parent` and
  `modal` as null (`tiler-windows` `world_capture.rs` `window_fact`), so it
  does not change. KDE and native GNOME are `hostOwned:true` and keep native
  homes.
- **G6** is general. No production Windows code builds `WorldCommand::Focus`
  (only tests do), and KDE owns no suppression, so neither changes.

A required capability field still touches every handshake builder and the
conformance fixtures.

Extension-side gaps (`gnome/src/`):

- Report: `intentRecords: []` and `hostOwned: true` are hard-coded
  (`report.ts`), and `suppressionAvailable` / `suppressionOwned` are hard-coded
  false (`ts/world-client/src/report.ts`). All four become mode inputs.
- Readback: every reader of `is_hidden()` must separate "hidden by us" from
  other hiding: `observe.ts` `normalizedHiddenOf` and the deferred-show
  collector (it needs `showing_on_its_workspace()`, false while inhibited
  `[M]`), the `apply.ts` state and frame vetoes, and `selection-lane.ts`
  focus and arrival (which hard-codes `suppressionOwned: false`).
- Settling: `hidden` changes at Mutter's next visibility pass, not in the call
  `[M]`. Read arrival after one redraw, as `compat.ts` `scheduleBeforeRedraw`
  already allows. Frame writes to hidden windows stay deferred.
- Roster: core's trailing spare and pruning work natively without the host
  (`world_settle/logical_lifecycle.rs` `converge_synthetic_lifecycle`).

## 2. Version selection

Probe `Meta.Window.prototype` for `inhibit_mapped`, `uninhibit_mapped` and
`is_mapped_inhibited` at enable, following the `compat.ts` rule of never reading
version numbers. All three present makes tiler-owned mode available; the
`per-display-workspaces` setting (§9, default off) selects it. The API first
appears in 50.alpha and is absent from 48.8 and 49.8 `[M]`; it is present and
works on 51.1 `[live]`.

Keep the observation and pager paths and add one `visibility` module (ledger,
hide, show, release). The fork is larger than the handshake: the GNOME focus,
arrival and view lanes assume native workspace bindings and references
(`selection-lane.ts`, `apply.ts`), so they need their own tiler-owned arm.

- **Keeping 48/49** means keeping `workspace-bindings.ts`, the native
  create/remove/transfer/view lanes in `apply.ts` and `selection-lane.ts`, the
  primary-only static proof (`shell-host.ts` `liveStaticProof`), GN5's native
  proof, and in core `PrimaryOnly` and `nativeDynamicRoster`, which only GNOME
  uses. Every GNOME change is tested twice, and 48/49 needs its own live pass.
- **Raising the floor to 50** deletes all of that after the new mode ships, but
  drops users on 48/49 and reverses the
  [floor decision](../decisions/gnome.md#gnome-support-floor-and-wayland-scope).

## 3. Native workspaces

All managed windows live on whichever native workspace is active. Do not force
`dynamic-workspaces` or `workspaces-only-on-primary`.

An inhibited window stays hidden across a native switch away and back, and
inhibit works on the secondary windows GNOME forces sticky under
`workspaces-only-on-primary` `[live]`. The carry rule below has not been run.

- **Something switches native workspace** (keys, swipe, overview, another
  extension): on `active-workspace-changed`, `change_workspace` every managed
  window, hidden and shown, to the new one. Skip on-all-workspaces windows. The
  switch then has no lasting effect.
- **One window is moved away** (overview strip drag): move it back, once per
  event. If another extension keeps moving it, stop and report the conflict.
- **GNOME's workspace keys** (decision 3): take over whatever chords the user
  has on `switch-to-workspace-*` and `move-to-workspace-*`, customised ones
  included, and bind them to the matching OmniTiler action: left and up to
  previous, right and down to next, numbers to numbered, last to trailing; the
  move keys send the window. Up and down are included whatever the layout,
  because GNOME uses them instead of left and right when an extension makes
  workspaces vertical (User 2026-12-24). The existing shortcut ledger holds and restores
  the originals (`crates/tiler-settings/src/linux_gnome/shortcut_backend.rs`).
  Any native switch that still gets through is harmless because of the carry
  rule.
- **Dynamic workspaces:** hidden windows count as occupying `[M]`, so after the
  carry GNOME prunes down to the occupied one plus its spare. Static extra
  workspaces just stay empty. Observed with hidden windows present: count
  3 to 2 on switching away, 2 on return with the active workspace restored,
  20/20 `[live]`.
- **`workspaces-only-on-primary`:** secondary windows are already on all native
  workspaces, so nothing moves them. Keep `nativeSticky:true`, designate the
  primary, and report them truthfully as `nativeStickyOf` does today: `sticky:
  null`, as the
  [2026-12-20 amendment](../decisions/gnome.md#gnome-workspace-strategy-01-vs-post-01)
  requires. Core admits that null only for a `hostOwned:true` primary-only
  selector (`world_classification.rs` `proved_primary`), so in this mode it
  would hold every ordinary secondary window. Core needs the same admission for
  `hostOwned:false` with a proved primary: null on a non-primary display is an
  unobservable pin, not a held window. As in native mode, a native pin cannot be
  seen there, and `SetSticky`/`ToggleSticky` on such a window refuse
  `StateUnknown`; retained OmniTiler sticky intent is preserved.
- **Overview strip:** left as is. It shows native workspaces, which now mean
  nothing. Hiding it would be a Shell patch.
- The rebind on changes to these two settings (`signal-wiring.ts`) is skipped in
  this mode.

## 4. First start, upgrade and disable

Store each window's home in the broker's per-session intent file
(`float_intent_store.rs`, used by KWin; GNOME does not use it yet). Core
deliberately excludes home from intent today (`intent_data.rs`), so this is a
contract change:

- The home is `{workspace ordinal, output identity}`. The identity is the
  screen report's `manufacturer`, `model`, `serial` and `connector`, matched
  with the rules core already uses for a returning display
  (`workspace_scope.rs` `match_physical_return`). `OutputId` is a live handle,
  and core has no single derived reconnect string to store: the "stable output
  key" in its workspace maps is that handle.
- A stored home whose display is missing when the window is first admitted is
  treated as if that display had just been unplugged. The window is homed to a
  separate workspace on a surviving display, that display's current view does
  not change, and the stored home is kept. When the missing display returns,
  the window returns to its stored workspace under the ordinary return rules.
  If a connected display might be the stored one but cannot be matched with
  certainty, the window joins the current view and its home is replaced.
- Core emits the home in `intentDesired` whenever homing changes. The extension
  stores the bytes and does not invent them.
- GNOME adopts KWin's intent controller, including holding apply until the write
  lands (`kwin/src/world-entry.ts`), so a broker death cannot strand a stale
  home behind a completed hide.
- Extend the existing `v:1` record in place with an optional `home` key: one
  decoder, no second version. Records without it still read. This matters
  because the file outlives a package upgrade within a login, and KDE writes it
  today. Four 256-byte identity fields can exceed `MAX_INTENT_DATA_BYTES`
  (1024), so raise it and the store's matching limit to fit the worst case.
- An unknown ordinal creates rows up to the ordinal where needed.

One mechanism then covers disable and enable, upgrade, broker restart and a
fresh handshake after lock. The file is deliberately lost at logout, when
Wayland windows die too.

First start with an empty store: each `WindowFact` carries a nullable
`homeSeed` (the native workspace index, for switching displays only). Core
reads it only on a window's first admission with no stored intent, creates the
logical rows, and the carry rule then gathers the windows onto the active
native workspace. Relative order is kept; numbers may compact when gaps are
pruned. Secondary windows under primary-only have no native history and join
the current view. Seeds do not belong on the handshake, which carries only
connection identity and capabilities.

Disable releases every window and leaves all of them on the current native
workspace (decision 2). Re-enable restores OmniTiler workspaces from the
store.

Interim limitation: disable, including lock, releases the visibility ledger
and makes no new native moves. If a window's carry is still pending, was
refused, or was blocked, it stays on its previous native workspace, visible
there and reachable through GNOME. A converged desktop already has its
managed windows on the active native workspace.

## 5. Focus and ordering

A **family** is a window plus its chain of modal dialogs, followed
transitively over modal owners. It hides and shows as one, decided by its
root's home (output and workspace), whichever display each member is on. The
walk follows modal owners (`get_modal_transient`) over every `Meta.Window`,
not only those OmniTiler manages. It is all or
nothing: if any ancestor or member cannot be hidden (excluded, unmanaged by
OmniTiler, held, unreadable, or the root is user-sticky), the whole family
stays shown. The one exception is a leaf override-redirect or popup window,
such as an open menu: it has no transients and cannot be a modal dialog's
ancestor, so it is ignored rather than blocking the family. A native pin is
judged on the root only (§8). Inhibiting only a parent leaves its attached
modal dialog visible and focused `[live]`.
Core side: a modal dialog takes its root's home and moves with it; sending
the dialog sends its root, and a refused root refuses the send with neither
moving. A modal dialog whose root owner is unreadable or unmanaged is not
homed from that root, core publishes no controlled hide for it, and the
family stays shown ([Resilience](../principles.md#resilience)).

Switch sequence, extending the contract's
[apply rule](../porting/world-contract.md#normative-apply-rule). Today
`applyWorldReply` is synchronous and spends focus first (`apply.ts`), so this is
a new two-phase apply with a redraw in the middle. Departing windows stay
visible and clickable during the gap, so step 4 re-reads focus and family
membership. `disable()` or a newer reply cancels the pending second phase.

1. Uninhibit entering families.
2. After one redraw, write deferred frames.
3. Activate the focus target, if any.
4. In one synchronous block: recompute departing families; if the focused window
   belongs to one, or the target is empty or refused and focus is stale, call
   `unset_input_focus`; then inhibit each departing family, parent first.

### The crash

Inhibiting a focused modal dialog whose parent was still shown segfaulted Shell
51.1, twice; the same inhibit after clearing focus survived (once) `[live]`.
Round 4 reproduced the raw form 3/3 and the guarded whole-family form passed
20/20 per case with no crash `[live]`.
The coredump repeats `meta_window_update_visibility` ->
`focus_ancestor_or_mru_window` -> `try_to_set_focus_and_check` ->
`meta_window_focus` -> `meta_display_flush_queued_window` ->
`update_window_visibilities` until the stack runs out. In 51.1 source `[M]`,
with dialog D and ancestor P:

1. The visibility pass hides D. D still has focus, so `meta_window_hide` asks
   for a new focus window, avoiding D (`window.c:2704-2726`).
2. `focus_ancestor_or_mru_window` picks the nearest ancestor that is focusable,
   should be showing and is not hidden (`workspace.c:1467-1479,1672-1689`) and
   calls `meta_window_focus(P)` (`workspace.c:1624-1628`).
3. `get_modal_transient(P)` follows modal-dialog children back to D and focuses
   D instead (`window.c:5025-5060,5170-5181`).
4. That first flushes D's queued visibility (`window.c:5183,1978-1990`). The
   queued flag is cleared only after a whole pass (`display.c:3288`), so D's
   hide runs again inside itself, D still focused. Back to step 1. Neither the
   "is it hidden" check (`window.c:5185`) nor the focus check
   (`workspace.c:1643`) is ever reached.

**Precondition:** a visibility pass hides window D while all of these hold:

- D has input focus;
- D is on the active workspace (always true of sticky windows) and show-desktop
  is off (`window.c:2720-2722`);
- the nearest still-showing ancestor of D is P;
- following modal-dialog children from P ends at D. Intermediate dialogs may be
  hidden, because this walk ignores visibility.

So nested modals qualify, parent-first ordering does not by itself protect, and
a focused non-modal window does not recurse (inhibiting one was clean `[live]`,
as was an unfocused dialog). If P is inhibited in the same block it stops
counting as showing at once (`window.c:1801`), whichever pass order follows.

### Rules

- **Whole families.** No ancestor of a hidden member stays shown. This is the
  main protection, and it does not depend on where focus is. It replaces leaving
  one held or unreadable member shown beside hidden relatives.
- **When families are recomputed.** No `notify::transient-for` ever fired on a
  reparent `[live]`, so recompute at the points that already run: each capture,
  both phases of a switch, window mapped and window unmanaged. No polling timer.
  Membership can be stale until the next of these; reparenting onto and off a
  hidden window did not crash 20/20 `[live]`. The Stage 0 held member was a synthetic harness flag, not a
  product held condition `[live]`.
- **One hide function** for every inhibit, including the new-window hold. It
  computes the family at call time, clears focus, re-reads
  `display.get_focus_window()` and refuses the whole family if any member still
  has it (an unset with a stale timestamp is silently ignored,
  `display.c:1373`, and a focus handler may refocus). Inhibit ancestors first.
- **Rollback.** If an inhibit throws midway, uninhibit only what this call
  inhibited, deepest first, and stop at the first uninhibit that throws; log it
  and retry at the next capture. This cannot recreate the crash `[M]`: the
  whole block is synchronous; inhibit and uninhibit only queue a visibility
  recalculation (`window.c:8999-9030`), so no pass runs in between; focus was
  cleared before the first inhibit and the block never calls
  `meta_window_focus`. A completed rollback leaves every count as before. A
  stopped one leaves only hidden ancestors, never a hidden dialog under a shown
  ancestor. Ordinary release of a family uses the same order and stop rule.
- **No await** between the check and the inhibits. Inhibit only queues a pass
  (`window.c:8999-9005`), so nothing can move focus between two hides in the
  block.
- **The gap before the pass.** Hiding applies at Mutter's later visibility pass.
  `meta_window_focus` (click, activate, modal redirect) flushes the queued hide
  and then refuses the window (`window.c:5183-5191`), so it cannot refocus a
  queued member. `meta_display_set_input_focus` and X11 `FocusIn`
  (`x11/events.c:911`) skip that check. Clear focus synchronously in the
  `notify::focus-window` handler whenever it names a hidden window; whole
  families keep this from recursing meanwhile. Observed qualifier: a synthetic
  click sent immediately after the hide still reached the still-drawn dialog
  (13/20 and 14/20; 0/20 after a 0.8 s settle), and X11 `XSetInputFocus` moved
  X server focus with no `notify::focus-window` at all `[live]`.
- **Exception: the new-window hold** can inhibit a dialog under a shown parent.
  It is safe only because the dialog has never had focus. Until it is released,
  focusing the parent redirects to the hidden dialog and does nothing `[M]`.

The Shell fake fails a test on any inhibit of a focused family member, and on
any block that leaves a member hidden under a shown ancestor (hold excepted).
It also throws from each inhibit and uninhibit in turn. Cover nested modals, a
held member, an ancestor OmniTiler does not manage, an open menu, a parent on another display, and dialog
open, focus and close at each step of the sequence. Observed in Stage 0: the
family rule held for focused and nested modals and at every switch point with
the dialog closed and left open, 20/20 each `[live]`. A focused modal split
across displays with `attach-modal-dialogs=false` hid 20/20, and nested splits
hid 40/40 with the parent on the primary `[live]`. With the parent on a
secondary and dialogs on the primary, judging every member's pin refused the
family 40/40, because the dialogs inherit the forced on-all-workspaces value;
judging the root only hid them 20/20 per case `[live]`. Under the default
`attach-modal-dialogs=true` the split cannot occur: Mutter centres an attached
dialog on its parent's centre, and the centre picks the monitor
(`constraints.c:1272-1274`, `meta-monitor-manager.c:3716-3718`) `[M]`. The same
split with a focused modal and the rule off crashed Shell (once) `[live]`.

- **Empty workspace:** focus is cleared, then departures hide. Clearing first
  left no focused window; hiding first bounced focus to the other display for
  about 300 ms; hiding without clearing left it there `[live]`. Today the
  product clears after the reply, so the order must change. Core reports
  `focus:"unproven"`
  ([focusless completion](../decisions/workspaces.md#focusless-switch-completion)).
- **Several windows:** one reply, one batch, one redraw. Mutter applies the
  visibility changes together `[M]`.
- **Rapid switches:** latest wins in core; a superseded hide or show is dropped
  before issue. Thirty back-to-back toggles were clean `[live]`.
- **Dialog opened mid-switch:** it is inhibited at `window-created` and released
  only if its family is shown at that moment (below). One released before step 4
  is picked up because step 4 recomputes families. Without the hold, a dialog of
  a hidden parent would appear `[M]`.
- **Focus from outside** onto a hidden window: clear it as above and treat it as
  activation (§6).

**New windows.** In `window-created`, inhibit the window object (skip
override-redirect, and types already known to be non-application surfaces). A
window held this way never showed in 55 samples; the title is still null there,
and a title-keyed first attempt showed it `[live]`. On Wayland parent, class and
modality are also unknown then `[M]`. At `notify::mapped`, which fires even
while inhibited `[M]`, keep it hidden if its family is hidden, otherwise release
it. A one-shot 2 s deadline releases it if that never fires, except when its
parent is known and hidden; then it stays in that family. Stage 0 checked the
release and focus: Wayland fresh, dialog under a hidden parent, the 2 s
deadline case, X11 fresh, X11 dialog under a shown parent and under a hidden
parent each passed 20/20 with no flash before release where measured `[live]`.
The hold inhibits only the new window, so the ledger must be keyed by window
object `[live]`. The known-hidden-parent deadline exception was not exercised
as a deadline (mapped fired first in those runs); the deadline release itself
ran only for a parentless fresh window `[live]`. A new X11 transient
reads monitor 0, primary, and on-all-workspaces for about 5-10 ms before
moving to its parent's display, and the mapped-time check inside that window
refused it as sticky 20/20 when every member's pin was judged; judging the root
only, it stayed hidden 20/20 `[live]`. Core
homes newcomers to the current view, so no broker round trip is needed.

**Refusal on an already hidden family.** A newcomer that cannot be hidden (held
or unreadable) never reveals its hidden relatives by itself. They stay hidden,
the newcomer stays held, and the family is judged again on
`window-entered-monitor`, `notify::on-all-workspaces` or the next capture. At
the hold's 2 s deadline at latest, the whole family is shown. This bounded
recheck has not been run.

## 6. Activation

Synthetic pointer and key input never reached a hidden window once the
visibility pass had applied the hide `[live]`, so a new
`user-time` on one comes from an activation request or from an X11 client
setting `_NET_WM_USER_TIME` itself. In the gap before that pass a synthetic
click still reached the still-drawn dialog (see section 5) `[live]`.
For a hidden toplevel the click did nothing 20/20. For a dialog, 19/20 did
nothing; once the dialog got a fresh `user-time` and its client received the
click, though it stayed hidden `[live]`. With the handler below armed that would
switch back (inferred, not run). That matches what the user clicked, so 0.1 does
not handle it and adds no timer ([Ordering and races](../principles.md#ordering-and-races));
recheck with real hardware. Mutter raises `user-time` before it tries to
focus (`window.c` `meta_window_activate_full`). These raised it and switched,
with no Shell patch `[live]`: `Main.activateWindow`, `Meta.Window.activate`,
picking from the window switcher (driven with Alt+grave), clicking an overview
thumbnail, X11 `_NET_ACTIVE_WINDOW` and `Shell.App.activate_window` with a fresh
timestamp.

- This applies over a focused fullscreen window too, with no extra guard (User
  2026-12-24): OmniTiler follows GNOME's own freshness rule, the same policy as
  KDE's
  [native activation exception](../decisions/activation-requests.md#kde-native-activation-exception).
  Mutter refuses a timestamp older than the last user interaction and marks the
  window demands-attention (51.1 `window.c:3974-3984`) `[M]`. Key press, button
  press and touch begin on a window update user time
  (`events.c:243-261`) `[M]`.
- `notify::user-time` on a hidden window: submit `focus{win}` (G6). Accept a
  value newer than the one recorded at hide time and not in the future by the
  compositor's monotonic clock in milliseconds, compared as wrap-safe 32-bit
  times. Mutter has already refused stale activation requests by then, so there
  is no age limit. `get_current_time()` cannot serve as the clock: it read 0
  outside an input event.
- X11 apps can write `_NET_WM_USER_TIME` without a click, and a fresh value
  switches; a stale one raised no event `[live]`. Such a write does not go
  through the activation refusal: `meta_window_set_user_time` compares only
  with the window's own previous value (51.1 `window.c:6733-6752`) `[M]`, so
  an old-but-newer write would pass. Such an app can pull you to its workspace.
- Native GNOME only marks a non-transient window on another workspace as
  demanding attention when `meta_window_activate_full` receives timestamp 0
  (`window.c:4001-4008`). Here all windows are on the active native workspace,
  so that refusal does not apply: the request is given the current time and
  switches (source read, not run) `[M]`. `Shell.App.activate_window` refuses a
  stale time itself, before this point (`shell-app.c:404-408`) `[M]`.
- `demands-attention` alone did not switch `[live]`. Mutter sets it only if the
  window counts as obscured, and stale requests set it instead of `user-time`
  `[M]`. It cannot distinguish a dash click from an app asking for attention, so
  do not switch on it.
- Bare `Shell.App.activate()` with no input event gave only `demands-attention`
  `[live]`: Shell passes timestamp 0, which it then treats as stale
  (`shell-app.c`) `[M]`. A real dock or notification click carries a time and
  should switch, but real hardware clicks are **untested**. A notification click goes through
  `Main.activateWindow` `[M]`. Synthetic (RemoteDesktop) dash icon, app-switcher
  pick and GApplication notification clicks on a fully hidden app each raised
  a fresh user-time on some window of the app, 20/20, with no switch handler
  armed; synthetic input is not hardware input `[live]`. If a real app-icon click only signals attention,
  revisit.
- A stale self-raise on a hidden, uncovered window raises neither signal, so it
  is lost `[M]`. An X11 `_NET_ACTIVE_WINDOW` with no timestamp is given a
  current one and will switch (`window-x11.c:3602-3612`,
  `meta_window_activate_full`) `[M]`; observed on a hidden X11 window with
  ts 0 and with a fresh ts: user-time raised, no focus given, 20/20 `[live]`.
  A stale non-zero X11 request is untested. A GTK `present()` or
  `present_with_time()`, stale or fresh, on a hidden Wayland dialog did
  nothing (19 valid reps, 1 setup race) `[live]`; a cross-app activation
  token is untested.
- During a switch, the command joins the same queue; latest wins.
- Hidden windows stay listed: the overview and the window switcher draw them
  live, and the app switcher shows their app `[live]`; the dash likewise `[M]`.
  Picking one is an activation. Writes already wait for the overview to close.
- If an activation gets no answer within 1 s, release that family where it is. A
  prompt refusal from core cancels that timer and leaves the family hidden.

Still needs real input: dash and app-grid icon, notification, app switcher pick,
an app raising itself, an XWayland app, and xdg-activation between two apps.
Synthetic-input versions of the dash, switcher, notification and self-raise
checks above have now run `[live]`; the real-input versions have not.

## 7. Lifecycle safety

Inhibit counts live on the window and outlive the extension: a disable that
skipped release left the window hidden across re-enable. They stack (each
inhibit needs its own uninhibit) and only a boolean can be read back `[live]`.
Nothing in Mutter releases them. Invariant: **every hidden window has a live authority that
can show it, or it gets shown.** The ledger never stacks a second count (guard
with `is_mapped_inhibited()`).

| Event | Behaviour |
|---|---|
| `disable()`, including lock | First, before any other teardown (`extension.ts` `teardown`): release the ledger including held newcomers, cancel their 2 s timers, then sweep `list_all_windows()` for anything still inhibited. Each release in its own `try` |
| Lock and unlock | As above; windows are unhidden behind the shield. On enable, a fresh handshake restores stored homes and float/sticky choices and hides them again; tile order, workspace history and which workspace each display was showing are not retained (G5 deferred). Expect a brief flash; keeping them hidden through lock would strand them if re-enable failed |
| `enable()` | The same sweep first, before the early returns for unreadable settings or malformed scope (`extension.ts`) |
| `enable()` throws | Catch, release all, rethrow |
| Broker exit, session lost, invalid settings gates | Release all. `fenceLocalAuthority` serves both this and rebinds (`capture-loop.ts`), so it needs a reason argument |
| Broker hung | Every broker request already has a D-Bus reply deadline (`world-client.ts` `transportCall`: 2 s, 25 s for the `Wait` long poll). A timeout or transport failure on any of them, not only on activation, releases all and rebinds |
| Sleep | Release all on `PrepareForSleep(true)`, as on disable. After wake, fresh `DisplayConfig` and handshake, hide again from stored homes. Nothing then depends on the wake signal arriving (`logind.ts`) |
| Other rebinds | Stay hidden while rebinding, then release all if not rebound within 5 s |
| Display removed or returned | Do **not** retire the session (`signal-wiring.ts` `monitors-changed`, now shared with GNOME-owned mode); pause capture until `DisplayConfig` is fresh. The 5 s release deadline starts at the pause and is cancelled only by a successful fresh capture. Core has displaced-origin reclaim (`world_model.rs`), but whether it beats adoption onto the survivor is untested; stored homes are the fallback. Untested: removing an output through `ApplyMonitorsConfig` crashes the plain 51.1 devkit with no extension (`meta-eis-client.c`) `[live]`, so it says nothing about this design; physical unplug is release gate 1 |
| Shell crash | Wayland session and windows end with it: killing the devkit Shell severed every client `[live]` |
| Window closes while hidden | Drop the ledger entry on `unmanaged`; nothing to release |

A sweep is `while (w.is_mapped_inhibited()) w.uninhibit_mapped()`, bounded per
window. Only a boolean can be read back, so it also drains a count another
extension placed; Shell 51.1's own JavaScript places none `[M]`.

[Lock retention](../porting/lock-retention.md) rules are otherwise unchanged:
no authority survives in the extension across `disable()`, and resume still
needs the same Shell owner, identical declaration and proof before writes.
Tiler-owned mode has no resume in this version; unlock makes a fresh handshake.

## 8. Window kinds

- **Sticky:** a family whose root is sticky is never hidden. A pin on a modal
  dialog alone is ignored and it hides with its parent. Observed `[live]`: a user's `stick()` sets
  `is_on_all_workspaces()`, not `is_always_on_all_workspaces()`, so the test is
  the existing `gnome/src/observe.ts` `nativeStickyOf` (which ignores the forced
  value on secondaries under primary-only). Dialogs of a secondary-display
  parent inherit that forced value when they are on the primary, hence the
  root-only test. Root-only was run with `stick()` pins, not with an
  always-on-all window `[live]`.
- **Minimised:** hidden with its workspace too, so unminimising from the dash
  goes through activation instead of appearing on the wrong workspace.
- **Fullscreen and games:** hidden on an explicit switch (decision 4) or an
  accepted activation (§6). A
  hidden fullscreen window keeps its state and frame, and one on the other
  display keeps focus and input `[live]`. Hidden windows are suspended after
  about 3 s and cost the same as windows on an inactive native workspace
  `[live]`; they also drop direct scanout `[M]`. A game may pause, as when
  minimised. No geometry or state is written. An accepted activation for a
  hidden window on another display takes focus from a fullscreen window without
  hiding it.
- **Picture-in-picture:** follows its workspace unless pinned. No PiP-specific
  core path was found (UNVERIFIED).
- **Held or unreadable windows:** left shown, with their whole family (§5).
- **Drag between displays:** joins the destination's current view (existing core
  drop; UNVERIFIED for this mode).
- **Send:** existing `send`, `send-relative`, `send-numbered`,
  `send-directional` and `migrate-workspace`; `levelTriggeredVisibility`
  hides a window sent without follow to a non-current workspace.

## 9. UI

- **Turning it on:** one new boolean GSettings key, `per-display-workspaces`,
  default false, shown as a toggle "Workspaces per display (GNOME 50+)" in the
  existing Settings "GNOME workspaces" section, with help text "Experimental:
  lock and unlock are untested". On 48/49 it is a read-only "Needs GNOME 50"
  badge. A change re-handshakes, as `workspaces-only-on-primary` does; turning
  it off reveals every hidden window first. `workspace-mode` cannot be the
  switch: it already defaults to per-output.

- Pager and menus keep `select-workspace`. Each display gets its own numbers;
  the single static secondary cell no longer occurs in this mode
  (`pager-strip.ts`).
- Settings: the per-output/shared workspace choice becomes effective. Replace
  "OmniTiler uses the primary-only scope"
  (`crates/tiler-settings/src/linux_gnome.rs`) and the "Primary only" badge and
  `prefs.js` "Workspaces only on primary" row with "OmniTiler manages workspaces
  on each display" in this mode.

## 10. Queued work

- **Focus after close** works unchanged (`world_close_focus.rs`). Mutter's own
  fallback skipped hidden windows `[live]`.
- **Clear-focus on other hosts** stays queued. This design does not depend on it,
  but should it land, GNOME implements it with the same call.

## Prior art

Read-only source review; none of these were run. No surveyed extension uses
`inhibit_mapped`; GNOME Kiosk does (`kiosk-window-config.c` at 50.1, guarded by
`is_mapped_inhibited`), and Mutter added it for that case
([MR 4692](https://gitlab.gnome.org/GNOME/mutter/-/merge_requests/4692)).

| Project (licence) | Method | Relevant trouble |
|---|---|---|
| [Workspace Islands](https://github.com/mbwilding/gnome-workspace-islands) v0.1.3 (GPL-2+), 50/51 | Minimises parked windows on secondaries | Rejected actor hiding; unminimisable windows broke its model (#18) |
| [Active Monitor Workspaces](https://github.com/outi10/active-monitor-workspaces) 1.4.2, Simulate switching (MIT) | Moves windows between native workspaces | Sticky windows moved (#18); focus on wrong display (#14) |
| [PaperWM](https://github.com/paperwm/PaperWM) v51.0.0 (GPL-3) | Clones, hides actors, forces Mutter settings | Lock leaks (#1176), crash on raise (#1233), contested model (#1049) |
| [Material Shell](https://github.com/material-shell/material-shell) at `4c0cfcf` (GPL-3), 45/46 | Clones into its own layout and minimises the rest. Primary lists map by index to native workspaces; each external display has a single one; forces `workspaces-only-on-primary` on | Windows lost on unplug or unreachable on a powered-off display (#647, #975); wake crash (#780); windows forget their workspace after lock (#576); session with no visible window (#737) |
| [Forge](https://github.com/forge-ext/forge), [Pop Shell](https://github.com/pop-os/shell), [Tiling Shell](https://github.com/domferr/tilingshell) (GPL-3) | One shared native workspace; no hiding | Leaks per lock cycle; layout lost on hotplug while locked; native keys not restored |
| [Space Bar](https://github.com/christopher-l/space-bar) (no licence stated), [Workspace Matrix](https://github.com/mzur/gnome-shell-wsmatrix), [V-Shell](https://github.com/G-dH/vertical-workspaces) (GPL-3) | Native switching | Fighting over key handlers; forced settings destroyed workspaces |

Upstream has not shipped per-monitor workspaces:
[mutter#37](https://gitlab.gnome.org/GNOME/mutter/-/issues/37) has been open
since 2018, and unmerged 2026 work (mutter !4855/!5194, shell !4557) touches
stacking, focus, EWMH, Alt+Tab and overview. Maintainers' reasons are
unverified. Those seams are where any simulation leaks.

| Lesson | Verdict |
|---|---|
| Do not hide actors; Shell re-shows them | Covered: inhibit goes through Mutter's showing test. An actor-hidden window reappeared on a native switch and could take focus `[live]` |
| Dialogs do not follow an inhibited parent | Adopt: families (§5, G3) |
| Alt+Tab lists parked windows; Islands filters it | Reject filtering for 0.1: needs a Shell patch; picking switches (choice 5) |
| Gate on what can actually be parked | Adopt: skip override-redirect, sticky, held |
| Guard each call and keep a ledger | Adopt |
| Every lock is a disable; leaks recur | Adopt: release first; repeat-cycle test |
| Key displays by connector | Adopt (§4) |
| One owner per native shortcut; restore originals | Covered by the shortcut ledger |
| Do not force Mutter settings | Adopt |
| Never write to a closing or unmapped window | Covered by existing apply vetoes; hide/show get the same guard |
| Freeze changes during overview | Covered |
| Native switches and gestures defeat simulations | Adopt: carry rule |
| Minimise-parking is the proven alternative | Reject: overwrites the user's minimised state, animates, and cannot park some windows; activation unminimised the parked window `[live]` |
| A powered-off or woken display strands windows | Adopt: gate 1 covers power-off as well as unplug |
| Stored state can leave nothing visible | Covered: a missing display's windows wait on a surviving display's workspaces, and homes that cannot be matched fall back to the current view (§4) |
| Cloning windows into a separate layout | Reject: a second copy of focus, stacking and dialogs to keep true |
| Giving an external display only one workspace | Reject: per-display lists are the goal |

Nothing found contradicts `inhibit_mapped` or is clearly better. The costs
versus minimising are dialogs, including the crash in §5, and Alt+Tab; both are
handled above.

**Running alongside:** any other workspace-moving, per-monitor or tiling
extension will fight over the same windows and keys (PaperWM and Workspace
Islands also require opposite values of `workspaces-only-on-primary`). Warn in
System Health. Native-workspace pagers will show one workspace.

## Plan

Each stage lands with the mode off by default, and it stays off by default in
0.1.

| Stage | Change | Tests | Where |
|---|---|---|---|
| 0 | Done on 51.1 devkit with synthetic input, except as noted: whole-family rule with nested modals and outside focus requests held 20/20 per case; held-new-window release and focus, dialog under a hidden parent, stale/fresh and untimestamped self-raise, and dynamic pruning with hidden windows ran (see sections 5-6). Modal splits and the root-only pin test ran (section 5). Still unrun: the bounded recheck for a refusal on a hidden family. Mutter recursion report drafted, not submitted. Still for the user: real hardware dash/notification clicks and a cross-app Wayland token | Observations recorded (spike report section 8) | Devkit; real clicks and token by user |
| 1 | Core: both capabilities, G1-G3, G6, secondary `sticky:null` admission; contract wording; every handshake builder | Core and conformance fixtures; no behaviour change elsewhere | Offline; KWin, Windows, macOS builds |
| 2 | Core and TS client: homes (G4), `homeSeed`, output arrival arm (G8). The resume arm (G5) is deferred. Done offline: homes and seeds are gated on `levelTriggeredVisibility` (Windows is also `hostOwned:false` and stores intent); the GNOME ledger arrival check and seed producer move to stage 4, whose intent controller needs the 8192-byte bound; a stored home whose display is missing at start is kept, and its window waits on a displaced row on a surviving display until that display returns, as after an unplug | Old and new intent records, restart, resume refusal fixtures; KWin unchanged | Offline |
| 3 | Extension `visibility` module, families, release paths. Done offline, unreachable until stage 4 arms it. 4b-1 (below) landed the held/grab/overview predicate and arming before the enable sweep. Done offline: new-window hold (section 5), inhibit at `window-created`, `notify::mapped` and 2 s deadline release, refusal rejudge. | Node tests with crash invariant; inject throws at each step | Offline, then devkit kill/disable |
| 4 | Owned mode behind a developer switch (still off by default): handshake, two-phase apply behind the intent gate (phase 1 uninhibits arrivals; phase 2 at the next redraw writes deferred frames, spends focus, then inhibits departing families), `visibility.ts` arming with held/grab/overview deferral converging on existing events, release on disable/lock/sleep/broker failure with the 5 s rebind deadline, and owned send settlement: same-output sends spend the already-at-target receipt; cross-output sends move the live modal family to the target monitor (never a native workspace) and report the called receipt; workspace migration expands over its committed rows on the same lane. Follow focus rides the frozen afterShown envelope on same- and cross-output sends alike (core freezes the in-flight mover at the destination; the request is spent only on proven foreground at the destination). Hidden targets: the inhibit precedes the move in the same phase-2 block, the frame lane vetoes ledger-hidden windows, one receipt is spent, and the frame is written when the workspace is later shown. At-most-once spend per (operation, window) with whole-family preflight before any monitor call. The developer switch landed offline: `OMNITILER_DEV_OWNED_MODE=1`, set only by `just dev-gnome --devkit --owned-dev` (refused in every other mode and stripped when inherited); refused with one log line when the inhibit trio is missing (pre-50 shells), native handshake unchanged with the switch absent. Left: hotplug live behaviour (`monitors-changed` capture pause landed offline), the GSettings key, activation carry. First devkit run 2026-12-25 ([evidence](../live-gnome-testing.md#2026-12-25-private-devkit-owned-mode-first-run)): switching, sends to the right, Wayland and X11 modal families, non-modal separation, broker kill/terminate/stop, disable and an unscoped 300-step soak passed; new windows are seeded from the native workspace only if present at arming. The run's failures (a window moved outside OmniTiler staying hidden, failed cross-display sends, Wayland windows held at creation never painting, empty focus after a switch) were fixed and rechecked live the same day. Not run live: output removal and return, sleep, lock | Node tests incl. real-broker rigs (cross-output follow, cross-output hidden target order and later-show frame); fakes need scale and non-zero primary | Devkit, two equal outputs |
| 5 | Hidden-window activation, first-start gathering and native-workspace carry landed. Settings now offers the off-by-default toggle and explains when OmniTiler manages workspaces on each display. The pager uses the per-output rows from core. Native workspace key takeover remains pending. Default on still requires G5 built and tested on a real lock, lock/unlock testing and a new user decision | Real-enable Node regressions; two-output key enable, independent selection and reveal on disable verified in the devkit without the developer switch | User hardware still pending |

Stage 5 prerequisite: a hidden window that becomes excluded from capture no
longer keeps its inhibit. The release also covers any still-connected modal
family. Verified offline through the real-enable fixture.

Stage 5 activation: the real-enable fixture covers timestamp acceptance,
Mutter's unminimise-before-capture ordering, and cancellation. In 10 fresh
51.1 two-output devkit sessions with all managed fixtures gathered onto the
active native workspace, native requests switched the view, revealed and
focused the target, and unminimised it where applicable. Focus failures:
0/5 first and 0/5 later picks in each case (hidden and minimised-hidden).
The gather was fixture setup, not the implemented carry rule. Each pick used
one activation with a six-second observation window.

Before carry, a managed window left on an inactive native workspace could
make a later pick reveal its target without focusing it. With one fixture
left there, 18 fresh sessions had 0/9 first-pick focus failures and 9/9
later-pick focus failures in each case. The adapter deferred focus because
the other window was not shown. A separate trace confirmed that core then
retired the request when the next snapshot showed no focused client. The
original first-pick failure did not recur and remains unexplained.

Stage 5 carry: in 10 fresh two-output GNOME 51.1 devkit sessions, OmniTiler
gathered the fixtures at startup and again after an external native
workspace switch, preserving their logical homes and view. There was no
fixture-side gathering after enable. Each cohort had 0/5 failures on the
session's first pick and 0/15 on later picks, including 0/10 per cohort after
the external switch. There were 0/20 startup and 0/20 after-switch
pickback failures to the baseline window, which was off the native active
workspace at enable. All 20 minimised-hidden targets unminimised. The 80
counted picks used one activation and a six-second observation window each;
none was excluded. In each of the two scenarios per session, the driver
focused the already shown baseline once before the first pick, never between
a forward pick and its pickback. Two more fresh sessions after a skip-log
deduplication fix had 0/2 first-pick failures and 0/14 later-pick failures.
This is synthetic activation evidence, not a live lock, physical input or
visual flash check.

Known carry limitation: Mutter's public workspace move can also move native
transient relatives, including non-modal ones, and can clear an existing pin
even when a relative is already on the destination. If any affected member
is excluded, unreadable, pinned or not provably unpinned, fullscreen or not
provably out of fullscreen, that group stays where it is. Other groups still
gather. The next relevant event can rejudge the group. A managed window left
on an inactive native workspace can still block focus for a later
hidden-window pick on its display, even if the target is revealed. The
devkit fixture can set a modal hint but cannot create a native parent link
for a non-modal transient, so it cannot verify that cascade live.

A fresh timestamp requested after 32 seconds switched the view; a future
`user-time` reached the window but did not switch. Equal and older native
requests did not switch, but the devkit did not isolate the adapter's
acceptance check for those values.

The devkit cannot cover mixed scale, hotplug, lock or real dash and
notification clicks; synthetic pointer input does work there `[live]`
([guide](../live-gnome-testing.md)).

## Release gates (user hardware)

Live lock/unlock tests cannot run on the current setup and are deferred to a
dedicated one. Items marked **[lock setup]** need it. Shipping 0.1 without it
means the lock behaviour, including hiding again after unlock, is untested
live.

1. Unplug, power off and replug each display, awake and asleep, while unlocked
   and locked (**[lock setup]** for the locked half): no window stays invisible
   and workspaces return. A brief dropout (disconnect and return within a second
   or two) is the known issue in `docs/backlog.md` ("GNOME: window may not go
   home after a brief display dropout").
2. Real dash, app-grid and notification clicks, overview and Alt+Tab picks.
3. Mixed scale and a non-leftmost primary.
4. 50 disable/enable cycles and 50 lock/unlock cycles (**[lock setup]** for
   lock/unlock): no leaks; windows keep their own workspaces after unlock, but
   the workspace each display shows, tile order and history may change until
   lock resume is built.
5. A real game: switch away and back, fullscreen and windowed, Wayland and
   XWayland; no crash, stall or forced focus. Also test whether another app on a
   hidden workspace can pull the user out of the fullscreen game.
6. Kill and stop (SIGSTOP) the broker while windows are hidden, including in the
   middle of a switch; disable or lock during a switch (**[lock setup]** for
   lock).
7. Modal, nested and attached dialogs during rapid switches; no Shell crash.
8. First start with windows across several native workspaces, and carry after
   a native workspace switch. In both cases verify that all managed windows
   are on the active native workspace (except those already on all workspaces).
   Pick a hidden window and then pick back to the workspace containing the
   previously off-native window. Run with both a hidden and a minimised-hidden
   target: the view switches, the target is shown and focused without a second
   activation, and it is unminimised where applicable.
9. An XWayland app raising itself does not yank you across workspaces beyond
   what choice 1 accepts.
10. Before the mode is on by default: a real game, played with keyboard/mouse and
    with a controller, while background apps request focus, including for a
    hidden window on another display (which takes focus from the game without
    hiding it); record whether any request interrupts play.
11. **[lock setup]** Before the mode is on by default: lock resume (G5, deferred,
    User 2026-12-24) is built and tested on a real lock.
12. Before the mode ships: a repeated live test with a non-modal dialog and
    its app on different workspaces, in both focus states - sending either
    moves only that window, with no Shell crash and no repeated writes.

## Wording landed

The approved wording (User 2026-12-24) has landed in [GNOME
decisions](../decisions/gnome.md), [workspaces](../decisions/workspaces.md),
[window state](../decisions/window-state.md), [activation
requests](../decisions/activation-requests.md), [principles](../principles.md),
[reference and shortcuts](../decisions/reference-and-shortcuts.md), [world
contract](../porting/world-contract.md), [reference
outcomes](../spec/reference-outcomes.md) and [backlog](../backlog.md).

## Decisions (User 2026-12-23 and 2026-12-24)

1. **A hidden app's focus request switches to its workspace.** An app raising
   itself with a stale timestamp is ignored; an X11 request with none counts as
   fresh. The same applies over a fullscreen window, with no extra guard (User
   2026-12-24).
2. **Disabling gathers windows on the current native workspace.** In general,
   wherever OmniTiler owns the workspaces, stopping reveals every hidden window,
   as Windows already does ([window state](../decisions/window-state.md)).
3. **OmniTiler takes over GNOME's workspace keys**, including the user's
   customised bindings, and restores them later.
4. **A fullscreen window hides with its workspace.** No extra protection now;
   gate 5 tests whether another app can pull the user out of a fullscreen game.
5. **Alt+Tab lists all windows.** The user prefers visible workspaces only, but
   not at the cost of patching GNOME; revisit if a supported filter appears.
6. **GNOME 48/49 stay on native workspaces.**
7. **Lock resume (G5) is deferred** (User 2026-12-24). Unlock makes a fresh
   handshake that restores stored homes and float/sticky choices; tile order,
   workspace history and which workspace each display was showing are not
   retained. Condition: G5 is built and tested on a real lock before the mode is
   on by default.
8. **Level-triggered visibility is GNOME-only in 0.1.** Core's rule, an eligible
   window is shown iff its home is its output's current view, sits behind
   `levelTriggeredVisibility`, true only for GNOME tiler-owned mode in 0.1
   (User 2026-12-24). Windows moves to it after 0.1, implemented and live tested
   on a Windows host.

### Tension with standing records

- [Activation requests](../decisions/activation-requests.md), "Hidden-window
  activation default": an unsolicited request "defaults to `Mark urgent only`:
  mark urgent without switching workspace or changing focus where OmniTiler owns
  outcome (Windows)". Decision 1 differs where OmniTiler also owns the outcome.
- [Consistency](../principles.md#consistency): "A behavior difference that is a
  product choice is a user setting with one shared default, never a per-platform
  behavior." Decision 1 stands only as a host limitation (Mutter reports picks
  and requests the same way); the landed GNOME tiler-owned activation
  decision records that reason.
- [Gaming compatibility](../principles.md#gaming-compatibility): "Keep exclusive
  or borderless fullscreen windows untouched (never tiled, resized, refocused,
  overlaid with borders, highlights or panels, or moved unasked)", yielding to
  explicit user actions; [VISION](../../VISION.md#gaming-and-full-screen-applications)
  says a full-screen window is never refocused "unless the user asks". Decision
  4 on an explicit switch is a user action. Decisions 1 and 4 together let an
  app's accepted request switch away from a fullscreen window. The User accepted
  this on 2026-12-24; the landed wording adds the exception to
  `principles.md`. `VISION.md` is unchanged.
- [Window state](../decisions/window-state.md), "Fullscreen workspace and layout
  actions", keeps a "fullscreen suppression veto, not new hide/show authority";
  the landed wording amends it for this mode.

## Largest remaining risk

The crash, now narrowed but not closed. The raw form reproduced 3/3 in
Stage 0 and the guarded whole-family rule plus the focus-window clear held
20/20 per case with no crash `[live]`; the cause is read from source and the
backtrace matches, but it remains a Mutter bug we step around, not one we
fix: any path that leaves a focused modal hidden under a shown ancestor ends
the Wayland session and every app in it, and a Mutter change could open a new
path. The bounded recheck for a refused newcomer (section 5) is designed but
unrun.

Next is what nobody has run: GNOME 50, physical unplug, lock (needs its own
setup), real hardware dash and notification clicks, mixed scale and a real game. All Stage 0
input was synthetic. A
miscounted inhibit is quieter but bad too: a window stays invisible and only the
extension's ledger knows the count.

The third risk is size: GNOME's focus and view lanes and core settlement all
assume native or Windows-style hiding.
