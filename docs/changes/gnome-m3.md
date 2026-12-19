# GNOME M3 live-anchored overlays and pager

Deliver the Wave 3 M3 renderer in the GNOME Shell extension on the existing
world v4 connection. Core retains eligibility, group membership, preview
geometry and workspace selection. The extension owns native liveness, anchor
and stacking proof, actor visibility and the pager's display.
No new window writes, contract changes, lock lifecycle changes or idle motion
sources. Keep the overlay and pager implementations out of `extension.ts`.

- Feed truthful renderer observations through the shared capture and join
  accepted border descriptors to the live foreground and its frame events.
- Render the shared underlay and move-preview results; hide immediately when
  native evidence is lost, on Overview, and on fullscreen-occupied outputs.
- Use a Shell top-bar menu for the read-only logical workspace pager. Keep
  selection off pending a decision on the existing broker proof gap below.
- Cover the native boundary. The M2 shortcut warning and extension-level
  release conversion regression landed in `e713e18c`. Keep real compositor,
  animation and direct-scanout proof in the [fixture-only GNOME live
  guide](../live-gnome-testing.md#real-session-m3-acceptance); offline actor
  tests do not prove compositor behaviour.

## Pager command proof

Tentative: declare `nonOverlayPager: true` for the passive Shell
surface, but don't make a workspace row an actionable control. `DescribeWorld`
stamps `cmdSeq` and `command` null in
[`capture.rs`](../../crates/tiler-broker/src/world_broker/capture.rs); it
forwards `inlineCommands` as queued typed commands. Core's
[`world_run_v4.rs`](../../crates/tiler-core/src/world_run_v4.rs) sets
`renderer_input: None` for those commands, because only the report command
can carry its `RendererInput` today. The rendered output/workspace/revision
therefore cannot travel with the command as the world contract requires.
The passive pager is useful without bypassing core's stale-target fence.
Reverse the deferment only after approval of either a neutral wire lane
carrying per-command renderer proof or an explicit scope/contract waiver.

Tentative: show an output-grouped logical row list rather than a miniature
map. It directly represents the core's workspace order and current marker
without a second geometry and hit-test surface. Revisit when actionable
pager input is available. The separate Settings entry uses the planned
`com.omnitiler.Settings.desktop` ID and displays an unavailable row without
that entry; adding an executable fallback would bypass normal app launch
integration.

## Native underlay proof

Tentative: try the window-group sibling path, not Shell's private
background group. Only show if the resolved live child order places the
underlay below every visible member. Failed stack proof hides locally as
`unrepresentable` with the original `baseRev`; it must not misreport core
eligibility or add a wire lane. A build with failed Overview or scanout
evidence can turn `UNDERLAY_LIVE_TRIAL_ENABLED` off in
[`presentation.ts`](../../gnome/src/presentation.ts) without changing other
surfaces. Keep this path reversible until the real-session legs pass.

Mutter 48's [stack tracker](https://gitlab.gnome.org/GNOME/mutter/-/blob/48.0/src/core/stack-tracker.c#L1111-1115)
emits `restacked` after syncing compositor children. The
[compositor](https://gitlab.gnome.org/GNOME/mutter/-/blob/48.0/src/compositor/compositor.c#L560-638)
orders the lowest child first and explicitly leaves extra actors to plugins.
This establishes where to re-pin and what to check, not real-session paint
or scanout proof.

## Native anchors and preview freshness

Tentative: use the live `Meta.Window` frame for the border and mirror the
actor's translation and scale about its native pivot. Using the actor's
allocation as the frame would include compositor-specific surface offsets;
using it only for the pivot preserves the live frame anchor. Keep the
frame-only fallback hidden when a non-unit animation cannot be joined;
revisit if the animation leg exposes a transform the current join cannot
represent.

Tentative: update the preview only from covering publications. During
motion a superseded reply neither reapplies other overlays nor supplies a
new preview rectangle; the already painted preview can stay until a fresh
reply as long as its native safety fences still hold. Gesture termination
hides it immediately. Revisit with a separate, causally fenced preview
channel only if the fixture shows material lag.

The adapter invalidates retained paint synchronously on structural changes;
a covering reply must still match its native witness. Fullscreen retires
paint only on affected outputs. Overview entry fences in-flight overlay
replies, and a grab terminal hides its preview immediately. Report
construction lives in `report.ts`; `extension.ts` retains capture ownership
and native signal wiring, not renderer or pager implementation.

Unreadable Overview state and unproved native transforms suppress paint.
The pager's logical rows accept neither pointer nor keyboard focus, and
only changes to visible rows rebuild the menu.

## Offline evidence

GNOME: 257 tests passed, including producer/broker conformance and offline
Shell lifecycle tests. KWin: 1,585 passed; one pre-existing native-consumer
check skipped without its optional native binaries. Both TypeScript
checks, strict schema validation, Rust formatting, and the static
anti-cheat check passed. The real-session fixture legs and pager command
decision remain open.
