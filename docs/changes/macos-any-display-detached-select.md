# macOS detached keyboard selection on separate displays

Explicit keyboard selection to and from native fullscreen must not depend on a particular display count. A pinned selection resolves the reply-bound output through one published display identity and one fresh native row, with separate Spaces required. A bound trailing empty Desktop may be reused on that output; this does not broaden Space creation. Split View, sends, and indicator behavior are out of scope.

1. Map the pinned Mission Control, Dock swipe, detached Away/Return and exact-current routes and identify their distinct eligibility and native evidence.
2. Extend the owned fixture controller: its detached arm pins the main display and its general chord arm rejects select-0. Reuse the exact display and restoration fences to stage detached selection on a non-main display and a controller-owned empty trailing Desktop on each display. Accept the fixture contract before the signed run; a newly created Space must never count as reuse.
   Exercise both trailing legs with Desktop currents on all displays. An already-current fullscreen Space on another display remains unsupported and would prevent the ordinary pinned Mission Control leg from opening.
3. Decouple pinned and detached selection from any Dock-only limits while preserving exact native routing and ownership. Cover one, two and three or more displays offline, including absent and ambiguous joins, unified Spaces refusal and output-local trailing reuse.
   Preserve the proven pre-27 classic swipe and the macOS 27 targeted Dock swipe. Bound select-0 on a single display must not fall through to the classic swipe when that payload is unavailable; use pinned selection without broadening the post-create route.
4. Verify the macOS library and clippy baseline, and use the signed fixture to verify detached Away/Return on a non-main display, trailing reuse on each display, zero member writes, exact native arrival and independent restoration. Record limits of the native coverage separately from product eligibility.

## Offline evidence

The macOS library suite passed 1,964 tests, with 3 ignored. It covers exact one-, two-, and three-display joins, missing and ambiguous joins, separate-Spaces refusal, non-first-display trailing reuse, and the retained Dock payload limits. macOS all-target clippy reported only the ten baseline warnings. Core and protocol were unchanged. The captured live-member entry failed the former retained-absence-only gate and passed the corrected gate; negative cases cover conflicting absence, wrong foreground, wrong surface or Home, and missing or mismatched indicator evidence.

## First signed run: stopped before shortcut dispatch

The signed two-display fixture reached native fullscreen on the non-main display and published the exact detached surface. The controller timed out waiting for the retained-context marker and posted no shortcut. The member-write audit was clean during the observed span; it did not cover any selection.

Independent readback proved fullscreen retirement, restored display currents and Space order, closed Mission Control, and no remaining fixture processes, windows or Spaces. Exact pointer restoration failed after the fixture's own warp and restore. The receipt and residue were archived after evidence preservation and recovery review: the fixture warp/restore mechanism was removed, not diagnosed. The cause of the fractional difference is unproven. There was no subsequent pointer correction.

The capture distinguishes two entry paths: an exact retained-member absence joined to the completed observation, and a live member with an exact foreground and native inventory witness joined to the same detached surface and remembered Home. The fixture records which evidence path it verified and requires the detached Home indicator on either path. The corrected fixture stages windows on exact owned Desktops and routes keyboard actions by their proven focus without moving the pointer; teardown compares exact points and does not repair drift.

## Signed no-warp acceptance — 2026-11-29

The signed two-display retry passed non-main Redundant (zero dispatch), Away and Return (one dispatch each), exact native arrivals, direct Return focus, and the expected indicator phases. Select-0 reused the exact existing trailing empty Desktop on each display without appending a Space or changing the other display. The member retired to windowed state; the entire product audit found zero member writes and zero member frame setters.

The entry used the live-member branch with an independently matched Home and no member write or contradictory absence before the first shortcut. The product later published genuine retained absence after the first shortcut; the complete trace is not a live-only witness. Independent readbacks confirmed exact pointer equality without a warp, restored display currents and ordered Space rows, closed Mission Control, unchanged protected window bounds, no owned processes/windows/sockets, and no active recovery receipt.

Native verification was limited to two separate displays and signed fixture keyboard input. Single-display, three-or-more-display and pre-27 routing were not verified live. Physical input, visual inspection, apps fullscreen before startup and Split View were not exercised.

For a new signed run, use the [consolidated `detached-fullscreen` procedure](../live-macos-testing.md#detached-fullscreen-regression). This record describes the predecessor's non-main acceptance, not a signed run of the paired arm.
