# Multi-output (reference outcomes)

Part of the [outcome matrix index](../reference-outcomes.md). Notation, profiles, evidence legend, and variant hooks live in the index; `S()`/`D()` keys below resolve there. Scenarios below are GWT with one Then bullet per profile (14).

## 9. Multi-output

Column Given bullets are separate fixtures, never H/V ancestry claims.
karousel two-output fixtures are inapplicable per `S(S-kar-single)`;
paneru legs distinguish the native Space from virtual rows.

<a id="scrolling-backfill-additive-wide-rows-above-preserved"></a>
<a id="r-out-01-scrolling-assessment-move-left-onto-an-occupied-output"></a>
### R-OUT-01: move left onto an occupied output

- Given (tree profiles): `L=X`, `R=H[A*,B]`

- Given (column profiles): `L=COL[C0[X]]`, `R=COL[C1[A*],C2[B]]` at shipped
  defaults; viewport recorded. Native verbs (same semantic
  directional move-left as the tree leg above, not explicit
  monitor transfer): niri `MoveColumnLeft`; PaperWM `move-left`;
  paneru `Swap(West)`.

- When: Move A left (occupied target)

- Observe: Cross vs wrap; target split shape

- Then COSMIC: `L=H[X,A]`, `R=B` R4; [S20-01](../../cosmic-move-conformance.md#sequence-s20---horizontal-output-crossing) authored observation
- Then Hyprland/Dwindle: Off-monitor focal transfers via `assignToSpace` to the focal monitor's active workspace; exact L split shape TBD (L work area/X geometry, vertical alignment, and drop half unrecorded). Mechanism: 1px-beyond-edge focal, containing-else-nearest monitor query, fallback default true, then Dwindle re-admission anchor; `S(S-hyp-move)`
- Then bspwm: Crosses to L via configured `-s west --follow`: the west-neighbor search spans all monitors' focused desktops, so X qualifies; cross-monitor node swap puts A sole on L and X in A's R slot (`L=A`, `R=H[X,B]`), `--follow` focuses A on L; exact L split/frames TBD (monitor/X geometry unrecorded); `S(S-bsp-flt-focus)` + `S(S-bsp-flt-swap)`
- Then i3: Crosses to L: workspace-level H has no left swap, so `move_to_output_directed` attaches A to L's visible workspace at TAIL (nodes `[X,A]`, flat `H[X,A]` under the profile splith with default `workspace_layout` and no custom rules; the directed path inserts directly with no `workspace_attach_to` wrapper); R collapses to sole B; mover-focused follow via `workspace_show` focuses A on L; `S(S-i3-move)` + `S(S-i3-outmove)`
- Then xmonad/Tall+Navigation2D: Exact occupied-target crossing TBD (Tall target geometry unrecorded); analogous policy only: profile move is same-layer `windowSwap` (geometric target via `navigableWindows`; `swap` exchanges stack positions retaining mover focus, miss is no-op with wrap False); cross-screen carry via the separate `windowToScreen` (`W.shift`) verb is not exercised here; exact L split/frames TBD; `S(S-xmo-out)` + `S(S-xmo-nav)` + `S(S-xmo-layout)`
- Then sway: Crosses to L: workspace-level H has no left swap, so the next-output attach moves A to L's active workspace at TAIL (nodes `[X,A]`) via `container_move_to_workspace_from_direction` (parallel-LEFT flat insert else perpendicular focus-inactive recursion); R collapses to sole B; focus stays on the mover A on L (no workspace-switch call in this path); `S(S-sway-move)` + `S(S-sway-outmove)` + `S(S-sway-wsdefault)`; exact L wrapper stays TBD (F: L output geometry/aspect unrecorded, so the geometry-following default layout and the workspace layout parallelism branch are unspecified; shipped defaults with no custom rules here)
- Then qtile/Columns: No-op: leftmost sole-column A has no adjacent column and no shared column to split, so shuffle_left returns with tree and focus unchanged; no directional cross-screen carry in Columns (screen placement is togroup/toscreen, not exercised here); `S(S-qti-shuffle)` + `S(S-qti-group)`
- Then awesome/tile: Profile directional move is `swap.global_bydirection` (local `swap.bydirection` miss then screen cross; single-output miss is no-op). From A west local misses (A leftmost under strict-origin geometry), global crosses to L: `focus.global_bydirection` activates the encountered L peer X first, then A/X screen exchange via `move_to_screen` (no tag write, so the mover re-activate emits while mistagged and writes nothing), followed by delayed screen-consistency retag landing A on L's selected tag and X on R's selected tag (`permissions.tag` via `to_selected_tags`); tile recalc on both screens over retained global order (X at its retained position; exact R order/pixel frames TBD (F: global insertion order and work area unrecorded)). Focus ends on X. `S(S-awe-swap)` + `S(S-awe-focus)` + `S(S-awe-tile)`
- Then niri: stays (`move_left` reorders strip columns and returns
  false at index 0; A is already first, so no reorder and no cross;
  crossing needs the separate `MoveColumnToMonitor*` verb, an
  R-OUT-04 leg). `S(S-nir-move)` + `S(S-nir-mon)`.
- Then PaperWM: stays (`move-left` is same-space `swap(LEFT)` and
  returns at the first column; no cross; crossing needs
  `switchMonitor`/`moveToMonitor`, R-OUT-04 legs).
  `S(S-pap-mon)`.
- Then karousel/Lazy: fixture-inapplicable (single-screen profile; no
  counterpart). `S(S-kar-single)`.
- Then paneru: stays (`Swap(West)` resolves a same-strip peer and A
  has none; West/East never fall through to another display, only
  North/South do). `D1`/`D2` displays keep their strips.
  `S(S-pan-swap)`.
- Then Ours KDE: exhausted horizontal R4 into output's current workspace,
  `L=H[X,A*]`, `R=B`, whole-target wrap nearest source per REQ-MOV-08
  ([discriminator](../reference-outcomes.md#kde-occupied-r4-target-shape-discriminator));
  empty takes the mover alone. Reciprocal FULL
  rectangle selection now includes sole root leaves; work-area placement and
  commit/arrival fences retained. [Item-5 offline record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/four-direction-output-transfer.md);
  production trace proves nested same-axis return with native mover focus;
  exact named-leaf order and physical delivery remain TBD. User decision 2026-10-09 window-based selection
  delivered offline ([selection record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/position-based-output-selection.md)); single-target crossing stands.
- Then Ours Windows: exhausted horizontal crossing to the target current
  workspace delivered offline in the [foundation](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-multi-output-foundation.md).
  Shared window-based selector audited/regressed `fda618f`, 2026-10-14
  ([record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-position-based-output-selection.md));
  selected 2026-10-14 whole-target R4 wrap nearest source shared with core
  (no remembered-leaf insertion, no flat append; empty takes mover alone)
  and work-area placement retained. Native gates
  1,892 passed, zero failed, one ignored; physical two-output journey pending.
- Variant hook: V-R4-DIR.

<a id="r-out-02-scrolling-assessment-perpendicular-move-at-an-output-edge"></a>
### R-OUT-02: perpendicular move at an output edge

- Given (tree profiles): `L=X`, `R=V[A*,B]`

- Given (column profiles): `R=COL[C1[A*,B]]` with A above B both visible,
  `L=COL[C0[X]]`; shipped defaults; viewport recorded. Same
  directional verbs as the R-OUT-01 column leg.

- When: Move A left (perpendicular)

- Observe: In-output wrap wins vs cross

- Then COSMIC: No cross; `R=H[A,B]` R1; [S21-01](../../cosmic-move-conformance.md#sequence-s21---perpendicular-wrapno-cross-case) authored observation
- Then Hyprland/Dwindle: Exact cross-vs-local TBD (monitor arrangement/edge adjacency and vertical alignment unrecorded, so the 1px focal may sit on L or R). Policy: focal off-monitor with fallback crosses via `assignToSpace`, else local remove+reinsert ordered by focal half; `S(S-hyp-move)`
- Then bspwm: Crosses rather than local-wrapping under `-s west --follow`: the west search spans monitors, so full-height X qualifies west of A (shared vertical range) while B sits south; A swaps with X (`L=A`, `R=V[X,B]`), `--follow` focuses A on L; no R1-style local wrap in source; exact frames TBD; `S(S-bsp-flt-focus)` + `S(S-bsp-flt-swap)`
- Then i3: No cross: perpendicular LEFT finds no HORIZ parent, so the workspace force-wraps to H and A inserts above its V parent (`H[A,V[B]]`, lone `V[B]` wrapper persists); focus stays A; `S(S-i3-move)` + `S(S-i3-outmove)`
- Then xmonad/Tall+Navigation2D: Exact perpendicular `V` fixture has no active-Tall counterpart (no nested V; Tall is fixed master/stack side-by-side, `Mirror Tall` not assumed in this profile); analogous policy only: no local-wrap primitive exists (selection is purely geometric line/side/center, never tree-orientation), so a qualifying western X still swaps rather than wrapping locally; exact cross-vs-local TBD (output/monitor geometry unrecorded); `S(S-xmo-out)` + `S(S-xmo-nav)`
- Then sway: No cross: perpendicular LEFT finds no HORIZ parent, so the workspace force-wraps to H and A inserts above its V parent (`H[A,V[B]]`, lone `V[B]` wrapper persists); focus stays A; `S(S-sway-move)` + `S(S-sway-outmove)`
- Then qtile/Columns: No cross: `shuffle_left` on the single column carrying A above B prepends a new column holding A (local split into `COL[C0[A*],C1[B]]` at equal `initial_ratio` widths, focus staying A via `layout_all`), never crossing screens. `S(S-qti-shuffle)` + `S(S-qti-colwidth)`
- Then awesome/tile: Exact `V[A,B]` fixture has no ordinary tile counterpart (tile with 2 clients is side-by-side master/stack, not top/bottom V); exact axes/frames TBD. Policy: no local-wrap primitive (move is geometric swap only); west local from A misses, so profile `swap.global_bydirection` crosses to L (A/X screen exchange, focus retained on A) rather than wrapping locally; `S(S-awe-swap)` + `S(S-awe-focus)` + `S(S-awe-tile)`
- Then niri: stays (`move_left` is strip-local column reorder with
  edge-false; single-column fixture has no reorder and no monitor
  leg). `S(S-nir-move)` + `S(S-nir-mon)`.
- Then PaperWM: stays (`swap(LEFT)` swaps columns within the space
  and returns at the first column; no row/column cross).
  `S(S-pap-mon)`.
- Then karousel/Lazy: fixture-inapplicable (single-screen profile; no
  counterpart). `S(S-kar-single)`.
- Then paneru: stays (single-column strip has no western peer for
  `Swap(West)`; no display fall-through on West). `S(S-pan-swap)`.
- Then Ours KDE: Local R1 wins first; selected Wrap locally, no setting (User 2026-10-12 D13, [decision](../../decisions/layout-and-admission.md#directional-moveoutput-transfer-and-selection)); native fixture TBD. `D(D-dec-cos)`.
- Then Ours Windows: same selected Wrap locally, no setting; shared local-before-cross verification-only evidence 2026-10-13 ([record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-item22-verification.md)); native fixture TBD ([D13 decision](../../decisions/layout-and-admission.md#directional-moveoutput-transfer-and-selection)). `D(D-dec-cos)`.
- Variant hook: V-R4-DIR.

## New scenarios (GWT; fixtures/actions/discriminators per the approved expansion record)

Notation, profiles, baselines, legend, and projection rules live in the
index. Each scenario below has exactly one Then bullet per profile (14).
`S()` tags attach only to the established sub-leg; anything else on that
line stays TBD. Column Given bullets are separate fixtures, never H/V
ancestry claims. karousel two-output fixtures are inapplicable per
`S(S-kar-single)` (single-screen profile). paneru legs distinguish the
native macOS Space from virtual rows. Ours cells cite Engine + adapter
source at `9241c94` plus the new `S(S-ours-out)` model key; selected
intent and doc assertions are never evidence.

Output-send verbs (shared inventory for R-OUT-04; each When below sends
the responsive client via its native explicit output-transfer route, not
an edge move): COSMIC `MoveToOutput` (follow) / `SendToOutput` (stay)
(`S(S-cos-out)`); Hyprland `movetoworkspace` to L's workspace in follow
form, silent refocuses the source (`S(S-hyp-movews)`); bspwm
`node -m west` unflagged (without `--follow` stays on the source; `--follow`
follows) (`S(S-bsp-send)` + `S(S-bsp-xfer)`); i3
`move container to output` (`S(S-i3-move)` + `S(S-i3-outmove)`); xmonad
`windowToScreen` (`S(S-xmo-scope)`); sway `move container to output`
(`S(S-sway-move)` + `S(S-sway-outmove)`); qtile `togroup` to L's group
in the shipped follow form (`S(S-qti-group)`); awesome `move_to_tag`
with screen (`S(S-awe-tag)`); niri `MoveWindowToMonitorLeft`
(`S(S-nir-mon)`); PaperWM `switchMonitor` with window carry, not the
whole-space `moveToMonitor` (`S(S-pap-mon)`); karousel has no output
verb (single-screen, `S(S-kar-single)`); paneru `window nextdisplay`
(Follow; `nextdisplaysend` is the Stay variant) (`S(S-pan-display)`);
Ours has distinct `send-to-output` follow/stay commands (item 5, delivered
offline); workspace send still refuses cross-output (`S(S-ours-out)` pinned baseline).

### R-OUT-03: focus left across outputs

- Given (tree profiles): `L=H[X]`, `R=H[A*,B]`, equal aligned outputs.
  Ordinary windows, no rules. Record target workspace MRU before acting.
- Given (column profiles): `L=COL[C0[X]]`, `R=COL[C1[A*],C2[B]]` at
  shipped defaults; viewport recorded.
- Given (paneru): display `D1` owns strip `S1=COL[C0[X]]`, display
  `D2` owns strip `S2=COL[C1[A*],C2[B]]`; each display keeps its own
  strip and native Space. A focused on D2.
- When: focus left from A. Native verbs per profile: COSMIC
  `Focus(Left)`; Hyprland `movefocus l`; bspwm `node -f west`; i3
  `focus left`; xmonad Navigation2D `windowGo L`; sway `focus left`;
  qtile Columns `left()`; awesome `focus.global_bydirection("left")`;
  niri `FocusColumnLeft`; PaperWM `switchLeft(false)`; karousel
  `focus-left`; paneru `Focus(West)`; Ours Engine directional focus
  via the adapter `focus` op (`S(S-ours-focus)` + `S(S-ours-out)`).
- Observe: cross-output target and focus history vs local wrap or stay.
  Compare geometry with target workspace MRU.
- Then COSMIC: crosses to X on L: leftmost A exhausts the tiling walk
  (None), and under the shipped Vertical workspace layout the fallback
  runs `SwitchOutput(Left)`; `next_output` keeps the y-overlapping L by
  nearest origin distance, activates L and focuses its MRU-last target
  (sole X), with no layout or membership write.
  `S(S-cos-tilefocus)` + `S(S-cos-focus-fallback)` + `S(S-cos-move-out)`.
- Then Hyprland/Dwindle: crosses to X on L: the west query admits cross-monitor X under default-true fallback (full-height western overlap, no same-workspace competitor), else the monitor fallback selects L by STICKS longest-intersect with focus candidate X (sole window). No local wrap or stay. `S(S-hyp-focus)`.
- Then bspwm: focuses X on L (west search spans all monitors'
  focused desktops; X is the sole western candidate).
  `S(S-bsp-flt-focus)` + `S(S-bsp-move-target)`.
- Then i3: crosses to L (A is leftmost, so the walk climbs to the
  workspace level and `get_tree_next_workspace` returns L's visible
  workspace; `tree_next` shows it and focuses descended X).
  `S(S-i3-outfocus)` + `S(S-i3-flt-focus)`.
- Then xmonad/Tall+Navigation2D: crosses to X (`navigableWindows`
  covers all visible screens via `sortedScreens`, so the western X
  is a directional candidate of `windowGo L`). `S(S-xmo-scope)`.
- Then sway: crosses to L (output fallback after the tree walk;
  L sole X is the directional node). `S(S-sway-focus)`.
- Then qtile/Columns: A retained (`left()` steps in-group columns
  only; cross-screen needs `toscreen`, not this leg).
  `S(S-qti-focus)` + `S(S-qti-group)`.
- Then awesome/tile: crosses to X via `global_bydirection` (local
  miss then screen cross with mover re-activation). `S(S-awe-focus)`.
- Then niri: A retained (`FocusColumnLeft` returns false at index 0;
  cross-monitor needs the separate `FocusMonitor*` verb, not this
  leg). `S(S-nir-focus)` + `S(S-nir-mon)`.
- Then PaperWM: A retained (`switchLeft(false)` returns false at the
  first column; cross-monitor needs `switchMonitor`, not this leg).
  `S(S-pap-focus)` + `S(S-pap-mon)`.
- Then karousel/Lazy: fixture-inapplicable (single-screen profile).
  `S(S-kar-single)`.
- Then paneru: A retained (first-column A has no western peer for
  `Focus(West)`; West never falls through to another display, only
  North/South do); focus unchanged. `S(S-pan-focus)`.
- Then Ours KDE: crosses to X on L (Engine cross-output proposal
  selects the adjacent output domain's last-focused tiled leaf, and
  sole X is that leaf; actuated via `setActive`).
  `S(S-ours-focus)` + `S(S-ours-out)`.
- Then Ours Windows: same Engine cross to X as Ours KDE, actuated
  via `actuate_focus`. Foundation delivered offline; selector audit `fda618f`,
  2026-10-14 ([record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-position-based-output-selection.md));
  physical journey pending. `S(S-ours-focus)` + `S(S-ours-out)`.
- Target-policy note: the last-focused rule above describes the historical
  implementation. D1/D2 2026-10-28 is now delivered offline: directional
  crossing ranks entry-edge tiled leaves by candidate focus history, then
  perpendicular overlap and DFS order, no setting. Sole X is the same
  window under both rules, so this fixture cannot discriminate them;
  multi-tile destinations discriminate via the
  [cross-output focus edge discriminator](../reference-outcomes.md#cross-output-focus-edge-discriminator).
  Native acceptance remains pending; the sole-tile result is unchanged.
- Variant hook: the
  [cross-output focus edge discriminator](../reference-outcomes.md#cross-output-focus-edge-discriminator)
  (multi-tile destinations; sole X here cannot discriminate).

### R-OUT-04: explicitly send a window to the other output

- Given (tree profiles): `L=H[X]`, `R=H[A*,B]` with A focused.
  Ordinary windows, no rules.
- Given (column profiles): `L=COL[C0[X]]`, `R=COL[C1[A*],C2[B]]` at
  shipped defaults; viewport recorded.
- Given (paneru): display `D1` owns strip `S1=COL[C0[X]]`, display
  `D2` owns strip `S2=COL[C1[A*],C2[B]]`; each display keeps its own
  strip and native Space.
- When: explicitly send A to L with the profile verb from the
  inventory above (not an edge move).
- Observe: carry/re-admit vs cross-output swap; follow vs retained
  source focus. Action differs from edge move.
- Then COSMIC: carries A to L's active workspace via `move_current`;
  `MoveToOutput` follows with focus on A, `SendToOutput` retains
  source focus (same send anchor as workspace send). `S(S-cos-out)`
  + `S(S-cos-send)`.
- Then Hyprland/Dwindle: carries A to L's workspace via
  `movetoworkspace`; follow switches monitor and focuses A,
  silent refocuses the source. `S(S-hyp-movews)`.
- Then bspwm: carries via `transfer_node` (unlink plus insert at L's
  focus X, second child, not a swap); unflagged form without `--follow`
  stays on the source, `--follow` focuses A on L.
  `S(S-bsp-send)` + `S(S-bsp-xfer)`.
- Then i3: carries A to L's visible workspace (at TAIL); the explicit
  verb then restores focus to the source workspace - step 7 of
  `con_move_to_workspace` leaves focus on the current workspace
  (`src/con.c:1427-1470`). Correction 2026-12-28 (transcript audit):
  follow on an exhausted directional move is the R-OUT-01 outcome,
  not this verb's; the earlier mover-focused wording was wrong.
  Historical `S(S-i3-move)` + `S(S-i3-outmove)` pins superseded.
- Then xmonad/Tall+Navigation2D: carries via `windowToScreen`
  (`shiftWin`: `insertUp` A above L target focus X, so L order `[A*,X]`
  with A the focused element there; source `delete'` is `filter (/=A)`,
  so source refocuses positionally down to sole B); no view switch
  (stay-like; no follow variant). `S(S-xmo-scope)` + `S(S-xmo-close)`.
- Then sway: carries A to L's active workspace (at TAIL); the explicit
  verb restores focus to the source workspace's focus-inactive node
  when the mover was focused (`sway/commands/move.c:598-608`, in
  `cmd_move`'s move path, `sway/commands/move.c:963`). Correction
  2026-12-28 (transcript audit): follow is the directional-exhausted
  outcome (R-OUT-01), not this verb's; the earlier mover-focused
  wording was wrong. Historical `S(S-sway-move)` + `S(S-sway-outmove)`
  pins superseded.
- Then qtile/Columns: carries via `togroup` (source `remove`, target
  `add`, not a swap); shipped follow form switches via `toscreen`
  with mover focus. `S(S-qti-group)` + `S(S-qti-add)`.
- Then awesome/tile: carries via `move_to_tag` (sets screen plus
  tags, no view switch); focused mover emits activate raise, so
  focus stays A. `S(S-awe-tag)`.
- Then niri: carries via `move_to_output` to L's active workspace
  plus `focus_output`, following A rather than swapping with X.
  `S(S-nir-mon)`.
- Then PaperWM: carries via `switchMonitor` with window carry
  (removes from the R space, changes to L's space, activates with
  focus on A); not the whole-space `moveToMonitor` swap fallback.
  `S(S-pap-mon)`.
- Then karousel/Lazy: fixture-inapplicable (single-screen profile;
  no output verb). `S(S-kar-single)`.
- Then paneru: carries by appending A to D1's selected strip with
  width-ratio preserved; Follow keeps A focused with the mouse
  warped to it. `S(S-pan-display)`.
- Then Ours KDE: explicit `send-to-output` carries A to L's current workspace
  using ordinary remembered-leaf/focus-history/root admission, not a swap or
  directional edge insertion. Follow Meta+Ctrl+Alt+arrows/HJKL focuses A;
  bindable unbound stay keeps source selection and focuses source MRU (B
  here). Sticky/intentional floats excluded; floating-workspace boundaries
  transfer membership only, tiled sides reflow. Shared core/protocol, KDE
  arrival/visibility fences and native catalog/presets delivered offline;
  [record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/four-direction-output-transfer.md).
  Current world-route native callbacks pass both directions: follow focuses A,
  stay focuses the source peer with unchanged views and quiet later observations.
  The discarded Engine focus result was corrected with
  [producer-shaped regressions @ d102f436](https://github.com/beefsack/OmniTiler/blob/d102f436/crates/tiler-core/tests/world_output_send_stay_focus.rs);
  [native evidence and remaining physical/floating gates](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/kde-dual-output-live.md#current-continuation-2026-10-19).
- Then Ours Windows: distinct output send delivered offline `fda618f`,
  2026-10-14 ([record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-explicit-output-send.md)).
  Win+Ctrl+Alt+arrows/HJKL follows; four unbound stay rows keep source MRU/null
  focus. Target current workspace uses ordinary remembered-leaf/history/root
  admission. Sticky/intentional floats excluded; floating boundaries preserve
  mover frames and reflow tiled sides. Candidate Engine/membership publish
  after fresh final fences; failure does not replay native writes. Native gates
  1,892 passed, zero failed, one ignored; physical two-output/DPI/suppression TBD.
- Variant hook: V-WS-FOLLOW (follow vocabulary reused from
  R-WS-01; follow/stay outcomes remain profile-specific).

### R-OUT-05: open a window with two occupied outputs

- Given (tree profiles): L focused `H[A*]`, R `H[B]`; pointer on R,
  no destination rules. Ordinary windows, scale 1.
- Given (column profiles): L focused `COL[C1[A*]]`, R
  `COL[C2[B]]` at shipped defaults; pointer on R; viewport recorded.
- Given (paneru): display `D1` focused with strip `S1=COL[C1[A*]]`,
  display `D2` with strip `S2=COL[C2[B]]`; pointer on D2; each
  display keeps its own strip and native Space.
- When: open C (ordinary admission, no rules).
- Observe: focused output vs pointer output vs app/startup
  assignment; newcomer focus and source view.
- Then COSMIC: landing TBD absent a recorded active output: ordinary
  no-token admission takes `seat.active_output()`, which is the cursor
  output only after motion and is NOT fixed by keyboard focus plus
  pointer position (`S(S-cos-cursor)` + `S(S-cos-out)`). Conditional: L
  when active output is still L (no motion ran), R after motion moves it
  to R ([R-OUT-05a](#r-out-05a-motion-then-ordinary-open)). Newcomer
  focus per `S(S-cos-mapfocus)` when admitted; source view unchanged.
- Then Hyprland/Dwindle: landing TBD absent a recorded focus monitor:
  initial map takes the focus monitor with no cursor branch absent rules,
  but the focus monitor itself follows the pointer after motion via
  `rawMonitorFocus`, so keyboard focus plus pointer position alone do
  not fix it (`S(S-hyp-newfocus)` + `S(S-hyp-cursor)`). Conditional: L
  while the focus monitor is L, R after motion moves it
  ([R-OUT-05a](#r-out-05a-motion-then-ordinary-open)). Newcomer focus
  unless silent/no-focus rule; source view unchanged.
- Then bspwm: lands on the focused desktop L with newcomer focus
  (ordinary admission anchors at the desktop focus). `S(S-bsp-insert)`.
- Then i3: lands on the focused workspace with newcomer focus
  (manage admits to focus unless assigned). `S(S-i3-admit)`.
- Then xmonad/Tall+Navigation2D: lands on the current screen with
  newcomer focus (`Operations.manage` on the focused workspace).
  `S(S-xmo-admit)`.
- Then sway: lands on the focused workspace with newcomer focus
  (seat focus-inactive anchor). `S(S-sway-ins)`.
- Then qtile/Columns: lands on the current group (L's screen) with
  newcomer focus (`group.add`). `S(S-qti-add)` + `S(S-qti-group)`.
- Then awesome/tile: lands on the selected tags (focused screen L)
  with newcomer focus (manage rule focus plus raise).
  `S(S-awe-manage)`.
- Then niri: lands on the focused output L (no-rule default is the active
  monitor; `open_on_workspace`, `open_on_output`, fullscreen-request and
  parent legs precede in that order); ordinary C admits as a new column
  after the active column at the default width with existing widths kept,
  and under Smart with no pending fullscreen it activates with focus to
  C with the view animating minimal-fit under shipped `Never`. Pointer
  on R plays no role. `S(S-nir-ins)` + `S(S-nir-base)` +
  `S(S-nir-wsopen)` + `S(S-nir-view)`.
- Then PaperWM: lands on the selected space (focused L; fresh
  windows redirect there) and activates on show. `S(S-pap-ins)`.
- Then karousel/Lazy: fixture-inapplicable (single-screen profile;
  no second output). `S(S-kar-single)`.
- Then paneru: C lands on the focused display D1's active strip after A
  (strip-end append: no rule insertion index under shipped defaults, and
  after-focus at the strip end appends); newcomer C focused (`dont_focus`
  false default); the pointer on D2 plays no role in routing.
  `S(S-pan-spawn)` + `S(S-pan-fresh)`.
- Then Ours KDE: focused-output routing delivered offline, with exact-birth,
  shown-target and eligibility fences plus synchronous known-managed focus
  capture before debounce. Sampled opposite-pointer native admissions land on
  the focused output and focus C in both directions; the inverse correction
  has routed/native membership evidence. Remaining timing/game variants TBD
  ([record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/kde-dual-output-live.md#focused-output-admission-correction-and-breadth-repeat-2026-10-14)).
  `S(S-ours-admit)` + `S(S-ours-out)`.
- Then Ours Windows: same Engine anchor leg as Ours KDE; output
  routing plus native activation TBD. `S(S-ours-admit)` +
  `S(S-ours-out)`; queued.
- Variant hook: provisional/TBD (contrast rule-targeted R-INS-07,
  which uses an explicit destination rule).

### R-OUT-06: disconnect and reconnect an occupied output

- Given (all profiles): L and R occupied with distinct workspaces;
  R focused. Record output identity and workspace mapping before
  acting. karousel excluded (single-screen, `S(S-kar-single)`).
- Given variant (empty survivor view): as above, but L's shown
  workspace is empty when R disconnects.
- Given variant (survivor focused): L focused with an occupied shown
  workspace, R occupied with distinct workspaces, when R disconnects.
- When: disconnect R (host output removal); then reconnect the same
  output. No agent hotplug; user host only. The return leg follows the
  R-focused disconnect, with focus wherever the disconnect left it.
- Observe: per leg, what L shows and where focus is after disconnect;
  on return, what R shows, what L shows and where focus is; return
  affinity vs fresh reassignment on reconnect.
- Then COSMIC: `epoch-1.11.0` (source reading, not a live run)
  (i) R focused disconnects: kept workspaces append to the first
  remaining output L (`can_auto_remove` needs empty plus no token/pin);
  with L's shown workspace occupied, L keeps showing it and the frame
  fixup retargets keyboard focus to that workspace's stack-last entry
  (else first mapped). (ii) L's shown workspace empty: L switches to
  R's active workspace and R's focused window stays focused and
  visible. (iii) L focused disconnects: unchanged if L's active
  workspace is occupied; the empty-L switch in (ii) applies regardless
  of focus. (iv) R returns: workspaces preferring R reclaim via
  `output_stack` into a fresh set showing the first reclaimed entry;
  L keeps its active workspace (adjusted only if its active left);
  focus stays L-side. `cosmic-comp epoch-1.11.0`:
  `src/shell/mod.rs:975-1014,883-951,511-533,733-779`,
  `src/shell/workspace.rs:498-500,589-645`,
  `src/shell/focus/mod.rs:639-706,799-806,861-879`, `src/lib.rs:340-362`;
  `S(S-cos-outremove)` + `S(S-cos-focusfix)` (historical pins retained
  in the index).
- Then Hyprland/Dwindle: `v0.57.2` (source reading, not a live run) (i) R focused disconnects: R workspaces move to the first remaining monitor with return address recorded and active remembered, via whole-workspace reassignment with `carryFocus=false` and `replace=false`, so L keeps showing its own occupied workspace; no refocus is issued, R's window keeps keyboard focus hidden on the inactive workspace now on L, and only the focused monitor moves to L. (ii) L's shown workspace empty: L keeps its own empty workspace. (iii) L focused disconnects: L view and window focus unchanged. (iv) R returns: workspaces return by recorded address and R shows its remembered active workspace; L is unchanged; activation is `internal=true`, so no focus is stolen. `Hyprland v0.57.2`: `src/state/workspace/LifecyclePolicy.cpp:95-119,39-93`, `src/state/workspace/LifecyclePolicyAdapter.cpp:146-150,152-161`, `src/state/workspace/PlacementController.cpp:267-300,337-369`, `src/output/Monitor.cpp:453-478,1330,1347,1362-1393`, `src/desktop/state/FocusState.cpp:272-291`; `S(S-hyp-monlife)` (historical pin retained in the index).
- Then bspwm: retains R's monitor/desktops in place at shipped
  `remove_unplugged_monitors=false` (no evacuation: L keeps showing its
  current desktop, and the removal path writes no focus so R/L focus
  objects stay); reconnect with the same RandR identity reuses that
  monitor via `update_root` (return affinity, not fresh reassignment).
  Named remove-unplugged=true variant merges desktops into L
  before removing R, not destruction. `S(S-bsp-monrm)`.
- Then i3: `4.25.1` (source reading, not a live run) (i) R focused disconnects: the destination is the primary else first active remaining output; `move_content` saves the focused con, evacuates R workspaces there (empty-unfocused destroyed, rest detached/attached with floating-coordinate fix, docks moved), then `con_focus` plus `workspace_show` restores it, so L shows R's focused workspace and that window keeps focus visible. (ii) L's shown workspace empty: same switch (`workspace_show` closes the empty old workspace). (iii) L focused disconnects: the saved focused con is on L, re-focused and re-shown - no change. (iv) R returns: `init_ws_for_output` moves only assignment-matching workspaces to R, else first assigned else first free; evacuated workspaces stay on L (no return affinity), and focus is restored to the pre-return focused workspace. `i3 4.25.1`: `src/randr.c:80-99,866-895,456-525`, `src/workspace.c:530-535`, `src/con.c:250-262`; `S(S-i3-ws)` (historical pin retained in the index).
- Then xmonad/Tall+Navigation2D: no window/workspace migration in
  source: root `ConfigureEvent` runs `rescreen`, which reassigns the
  retained workspaces (stacks intact) across the new screen rects
  positionally via `getCleanedScreenInfo`/`nubScreens` and keeps the
  current workspace; the disconnected screen's workspaces become hidden
  with contents retained, never merged into L; reconnect reassigns
  positionally with no identity/affinity store (fresh reassignment, not
  return affinity). Focus stays with the retained current workspace,
  actuated via `setTopFocus` (`peek`, else root).
  `S(S-xmo-rescreen)` + `S(S-xmo-topfocus)`.
- Then sway: `1.12` (source reading, not a live run) the active
  workspace is derived from the seat focus stack (first tiling child of
  the output, else `items[0]`; focusing pushes parents, workspace, then
  container). (i) R focused disconnects: evacuate to the priority
  highest-available else fallback output, destroying empties; no
  `seat_set_focus` is issued, so the stack head (R container) is now
  on L, L shows R's active workspace and that window stays focused
  and visible. (ii) L's shown workspace empty: same - the empty L
  workspace is destroyed en route and R's workspace wins. (iii) L
  focused disconnects: stack head and derived active workspace stay
  on L - no change. (iv) R returns by output priority: R shows the
  stack-derived workspace (R's disconnect-time focused workspace if
  still in the stack, else `items[0]`), L shows the next stack
  workspace for L, focus unchanged, never consulting previous-workspace
  history. `sway 1.12`: `sway/tree/output.c:205-256,31-57`,
  `sway/desktop/output.c:76-86`,
  `sway/input/seat.c:1177-1192,1408-1428,1431-1440`,
  `sway/tree/workspace.c:314-332,799-819`; `S(S-sway-evac)`
  (historical pin retained in the index).
- Then qtile/Columns: no evacuation merge in source: on host output removal the `screen_change` hook runs `reconfigure_screens`, which re-keys the remaining outputs and `hide`s groups whose screen left (contents retained, never merged into L; L keeps showing its group), with no focus retarget in the removal path (retained-`current_window` `layout_all` only). Reconnect re-runs the same assignment (`get_available_group` config-order scan, affinity-gated, no identity/affinity store), so the return mapping is fresh assignment, not stored return affinity. Exact evacuated focus and return identity stay TBD (F: R/L contents, focus history and group numbering unstated). `S(S-qti-screen)` + `S(S-qti-ws)`; focus/identity queued.
- Then awesome/tile: evacuates R clients to L's first tag via the shipped-default screen-removed fallback (tags emit `request::screen` with no rc handler, then `removal-pending` plus `request::tag`, then `delete` into the first tag of a remaining screen; history cleared); exact evacuated focus stays TBD (F: R-side focused client unstated, and the fallback path writes no focus). Reconnect creates fresh per-screen tags with no identity/affinity store (fresh reassignment, not return affinity). `S(S-awe-ws)`; focus queued.
- Then niri: disconnect moves R's workspaces to L before the trailing
  empty (`append_workspaces`) by preferred-output fallback to the primary
  (no remaining preferred when R is gone); L keeps showing its current
  workspace and focus resolves to L's active window. Reconnect returns
  workspaces to R by preferred-output affinity with the stored
  last-active workspace reactivated (return affinity, not fresh
  assignment). Exact focused node stays TBD (F: R/L contents and focus
  history unstated). `S(S-nir-ws)`; node queued (F).
- Then PaperWM: evacuation and return TBD (host GNOME Shell/Mutter output
  removal owns window/workspace migration; `workspacesChanged` only mirrors
  add/remove and establishes no window outcome). TBD; queued (host).
- Then karousel/Lazy: fixture-inapplicable (single-screen profile;
  no hotplug counterpart). `S(S-kar-single)`.
- Then paneru: TBD (macOS display disconnect is host-owned;
  virtual-row vs native-Space fate untraced). TBD; queued.
- Then Ours KDE: selected (User 2026-12-24, [output
  disconnection](../../decisions/workspaces.md#kde-common-model-output-disconnection)):
  legs (i)-(iii) keep a surviving focused window visible on a remaining
  display, or leave a working survivor's view and focus unchanged;
  leg (iv) returns workspaces with then-current contents. Showing the
  focused workspace on the survivor at disconnect is implemented offline
  on KDE (shared-roster producer journeys: focused workspace shown on
  the current leg, return pulls displaced windows home, explicitly
  moved/sent windows stay; the non-current leg is covered offline in
  core); live KDE proof outstanding. When the workspace a remaining
  display was switched to at disconnect goes home on return, that
  display shows again the workspace it showed most recently before
  it last switched to that workspace, if that workspace is still
  on it (implemented offline on both routes, User 2026-12-24); a
  switch the user made while it was away stands instead, and if the
  earlier workspace is gone it falls back to its first workspace
  (ring head). If the user switched between several returning
  workspaces while away, the remembered one is also going home, so
  the display shows its first workspace instead of the one from
  before the disconnect. Reclaim still needs
  a readable panel identity (existing hold, unchanged).
- Then Ours Windows: TBD (host topology journey untraced; single
  configured output in this profile). TBD; queued.
- Variant hook: provisional/TBD (host-topology hook, to discuss;
  distinct from R-WS-12 whole-workspace reassignment).

### R-OUT-06a: occupied same-index evacuation, explicit member move, return

- Given: occupied L/R; L index 1 has T1, R index 1 has T2 and R index 2
  has F/T3. L focused. In per-output-index profiles the two index-1 units
  are distinct objects. For global-namespace profiles use distinct global
  workspace identities instead: this is an analogous evacuation leg, not
  evidence of a same-index collision. Ordinary non-sticky windows, no rules.
- When: disconnect R; select the evacuated F/T3 unit; explicitly move T3
  into L's T1 unit; prove membership, then reconnect R.
- Observe: separate layout versus member merge; return of then-current
  contents versus a saved member snapshot; explicit-move exclusion.
- Evidence: source-only at the pins below, not native execution. Exact focus,
  client-visible settlement and pixel layout remain TBD.
- Then COSMIC: shipped `OutputBound` has distinct per-output workspace sets;
  removal appends each retained workspace object to the survivor rather than
  merging equal indices. Reconnect reclaims objects through `prefers_output`;
  their then-current contents return, so T3 moved into L's object does not
  ride R's object back. `cosmic-comp` @
  `3d55cba06c9cf6f27609cdefb520f7857dba20af`:
  `cosmic-comp-config/src/workspace.rs:28-44`,
  `src/shell/mod.rs:867-935,937-1029,3164-3200,3300-3440`,
  `src/shell/workspace.rs:589-645`; `S(S-cos-outremove)`.
- Then Hyprland/Dwindle: numbered workspace IDs are globally unique, not
  independent per-output index-1 objects. Analogous distinct-ID leg moves whole
  workspaces to the backup and returns them by recorded monitor address, with
  remembered active workspace restored. Explicit T3 membership move removes
  it from the returned object; no saved member-list pullback. `Hyprland` @
  `19fb395d45314960e6f79f17994a84094f1cd4f6`:
  `src/state/workspace/State.cpp:44-59,95-110`,
  `src/state/workspace/LifecyclePolicy.cpp:39-120`,
  `src/state/workspace/PlacementController.cpp:259-329`,
  `src/config/shared/actions/ConfigActions.cpp:380-436`; `S(S-hyp-monlife)`.
- Then bspwm: TBD (this member-move discriminator not investigated).
- Then i3: identical workspace names resolve globally, not per output
  (`1:foo` and `1:bar` are different names, not independent local `1`s).
  Analogous distinct-name leg detaches/attaches whole workspace objects to the
  first remaining output, without merging their trees. Reconnect initializes
  a workspace through assignment/first-free policy, not automatic return
  affinity; evacuated objects remain on L with their then-current contents.
  Explicit T3 move changes its object membership; no saved member-list pullback.
  `i3` @ `903bcd518df32b0e055b17f5da3f988a0187fd3d`:
  `src/workspace.c:30-44,131-165`, `src/randr.c:456-525,860-888`,
  `src/con.c:1415-1464,1569-1580`; `S(S-i3-ws)`.
- Then xmonad/Tall+Navigation2D: TBD (this discriminator not investigated).
- Then sway: names/numbered lookup are global, not independent local `1`s.
  Analogous distinct-identity leg evacuates whole occupied workspace objects;
  priority affinity returns those objects with their then-current members.
  T3 moved into L's object is no longer in R's returned object, so no pullback.
  `sway` @ `1652c54b73f67df17b7b4ab0b0f7048204aa8104`:
  `sway/tree/workspace.c:493-535,808-822`,
  `sway/tree/output.c:31-57,205-257`, `sway/commands/move.c:198-242`;
  `S(S-sway-evac)`.
- Then qtile/Columns: TBD (this discriminator not investigated).
- Then awesome/tile: TBD (this discriminator not investigated).
- Then niri: TBD (this discriminator not investigated).
- Then PaperWM: TBD (host-owned evacuation/member-move leg untraced).
- Then karousel/Lazy: fixture-inapplicable (single-screen profile).
- Then paneru: TBD (native display/Space leg untraced).
- Then Ours KDE: exact producer sequence reproduces F staying on L after a
  settled T3 send; T3 stays on L offline. Receipt homing loses the displaced
  unit association before return eligibility is tested. Separate-versus-merged
  absence policy remains TBD; no merge exception selected. Physical T3 pullback
  cause remains unproved; [investigation](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-phase2-kde-physical-reconnect.md#2026-11-10-offline-leg-2-discriminator).
- Then Ours Windows: TBD (this discriminator not executed).
- Variant hook: separate displaced layouts versus same-native member merge;
  unresolved, not a setting or a product selection. COSMIC supplies the direct
  per-output-index comparison; the other Tier 1 legs are analogies only.

## Selected addition (USER 2026-10-07; delivery status per profile)

[Item 5](../../decisions/layout-and-admission.md#directional-moveoutput-transfer-and-selection) selects R-OUT-04's
explicit follow/stay output send; follow Meta/Win+Ctrl+Alt+arrows and +H/J/K/L,
stay bindable unbound. Four-direction reciprocal edge-touch and
positive-overlap adjacency uses FULL output rectangles; window-based selection
(User decision 2026-10-09): shared edge containing the moving window centre
projection, else larger window-span overlap, final left/top tie-break;
unreadable topology refuses, no candidate no-op, no wrap. Destination current workspace, ordinary
workspace-send admission and command follow/stay; initially tiled-subject
eligibility, sticky excluded, floating boundaries membership-only with tiled
sides reflowing; ordinary float transfer OPEN. Shared core/KDE selection
delivered offline 2026-10-09 with a real-Engine non-left/top send fixture
([record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/position-based-output-selection.md)).
Windows wiring delivered offline `fda618f`, 2026-10-14
([record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-explicit-output-send.md)); physical
journeys pending. Pinned baseline source keys remain historical; dated delivery
evidence is linked separately in the platform cells.

### R-OUT-06b: return after the disconnect-active workspace is gone

- Given (all profiles): L/R occupied with distinct workspaces; R shows
  r1, r2, r3 and r3 is R's active workspace at disconnect. Disconnect R
  (as in R-OUT-06). While R is away, r3 is destroyed (its last window
  closes or it is explicitly removed). Reconnect R. No window focused
  at return is on a returning workspace (that leg is R-OUT-06 (iv)).
- When: reconnect R after r3's removal.
- Observe: which workspace R shows on return; whether a fresh empty
  workspace is created instead of showing a surviving returning one.
- Then COSMIC (`epoch-1.11.0`): a fresh `WorkspaceSet` is created with
  `active = 0`, reclaimed workspaces are appended, and index 0 is
  activated - always the first reclaimed workspace, never a remembered
  active one (`src/shell/mod.rs:899-950`).
- Then Hyprland/Dwindle (`v0.57.2`): `workspaceDestroyed` erases both
  the remembered active workspace and the return-monitor entry for
  r3 (`LifecyclePolicy.cpp:122-125`), so no remembered-active restore
  is possible. On reconnect (`LifecyclePolicy.cpp:39-93`): surviving
  returning workspaces are rebound to R first; then, only if the
  monitor has no active workspace yet (`:76-79` early return), the
  default is selected - a configured default workspace wins and is
  shown (moved to R if needed); otherwise the lowest free numbered
  identity (candidates skip existing workspaces,
  `LifecyclePolicyAdapter.cpp:104-120`) is created fresh on R and
  activated. So a fresh workspace is created exactly when no
  configured default exists, no remembered active survives, and R
  acquired no active workspace during rebind; another returning
  workspace is shown only via the configured-default or
  already-active paths, never as a remembered-active fallback.
- Then bspwm: TBD; no source audit of this leg.
- Then i3 (`4.25.1`): no automatic return affinity (static
  `workspace ... output` assignments only); assigned workspaces moving
  to R show the first (`TAILQ_FIRST`) if none is visible, then
  `previous_focus` is restored (`src/randr.c:456-525`).
- Then xmonad/Tall+Navigation2D: TBD; no source audit of this leg.
- Then sway (`1.12`): the shown workspace is the most recently focused
  surviving workspace on R from the seat focus stack, else the first
  workspace (`items[0]`) (`sway/tree/output.c:31-58`,
  `sway/desktop/output.c:76-86`).
- Then qtile/Columns: TBD; no source audit of this leg.
- Then awesome/tile: TBD; no source audit of this leg.
- Then niri: TBD; no source audit of this leg.
- Then PaperWM: TBD (host GNOME Shell/Mutter owns reconnect; see
  R-OUT-06).
- Then karousel/Lazy: fixture-inapplicable (single-screen profile).
- Then paneru: TBD (macOS display reconnect is host-owned; see
  R-OUT-06).
- Then Ours KDE: workspaces return with then-current contents
  ([output reconnection](../../decisions/workspaces.md#output-reconnection));
  which workspace a returning display shows when its disconnect-active
  workspace is gone is not established there - native outcome TBD.
- Then Ours Windows: same shared return rule; native outcome TBD.
- Variant hook: returning-display fallback when the remembered active
  workspace no longer exists (distinct from R-OUT-06 (iv)).

### R-OUT-07: explicit send before local exhaustion with remembered Y

- Given (tree leg): aligned full rectangles L `(0,0,1920,1080)` and
  R `(1920,0,1920,1080)`, unique reciprocal adjacency. Source L
  `H[A*,B]` has a local right neighbor B; destination R's current workspace
  `H[X,Y]` has valid remembered leaf Y. Ordinary tiles, no rules or minimum
  constraints; Y's projected rectangle is tall.
- Given (column leg): source `COL[C1[A*],C2[B]]`, destination
  `COL[CX[X],CY[Y]]` with Y remembered; native model/admission distinction
  recorded, never substituted for recursive long-edge splitting.
- When: explicitly send A right with follow, before any local move;
  fresh reset, repeat with stay.
- Observe: transfer vs local restructure/swap, remembered Y admission vs
  root or X, current destination workspace, and follow/stay.
- Then COSMIC: transfers A to R's active workspace via `move_current`
  (source unmap, not a local restructure; local B never gates); the
  direction branch root-wraps (Vertical for Right, newcomer first, so
  `H[A,H[X,Y]]`), ignoring remembered Y (MRU split is the
  direction-less path only). `MoveToOutput` follows with focus on A,
  `SendToOutput` retains source focus (B sole). Exact pixel frames TBD
  (work area, decorations and native response unrecorded). `S(S-cos-out)` + `S(S-cos-send)` +
  `S(S-out07-cos-dirwrap)`.
- Then Hyprland/Dwindle: carries A to R's workspace via `movetoworkspace`
  (remove plus `assignToSpace` move/add; explicit send, so local B never
  gates); re-admission anchor is the mouse closest-node because the
  active-window candidate must share the target workspace while A lives
  on the source, so remembered Y is not a stored anchor; drop order
  follows the `force_split=0` pointer half. Follow switches monitor and
  focuses A with cursor warp; silent refocuses the source (B sole).
  Exact anchor/order and split frames TBD (cursor unrecorded).
  `S(S-hyp-movews)`.
- Then bspwm: carries via `node -m east` `transfer_node` (unlink with
  sibling promotion on L, so B sole; insert at R's desktop focus, not a
  swap; local B never gates); anchor is destination focus Y with A as
  second child under the longest-side axis (tall Y gives HORIZONTAL
  `(Y,A)`). Unflagged stays on the source; `--follow` focuses A on R.
  `S(S-bsp-send)` + `S(S-bsp-xfer)` + `S(S-bsp-insert)` + `S(S-out07-bsp-mon)`.
- Then i3: carries A to R's visible workspace via `move_to_output_directed`
  (closest east output; explicit send, so local B never gates); RIGHT
  attaches at HEAD (`[A,X,Y]`, focus TAIL) with mover-focused follow via
  `workspace_show` (no stay variant in this verb). Source detaches with
  percent fix (L sole B). Exact pixel frames TBD (work area, decorations
  and native response unrecorded). `S(S-i3-outmove)`.
- Then xmonad/Tall+Navigation2D: carries via `windowToScreen` (`shiftWin`:
  `insertUp` above target focus plus `delete'` source; separate verb from
  `windowSwap`, so local B never gates); A becomes the focused element
  on R's stack with no view switch (stay-like; no follow variant).
  Anchor is above target focus (Y's slot only when Y is target focus;
  no remembered-Y store). Source collapses to sole B. `S(S-xmo-scope)` +
  `S(S-xmo-shift)`.
- Then sway: carries via `move container to output right` to R's active
  workspace (adjacent output only; explicit send, so local B never
  gates); destination is the seat focus-inactive on R (Y when Y is MRU)
  with attach-after (`[X,Y,A]`) or workspace append. Outcome stays on
  the source (mover focus restored to source inactive B; no follow
  variant in this command, distinct from the directional-exhaustion
  next-output path). Exact frames TBD. `S(S-out07-sway-out)` +
  `S(S-sway-movews)`.
- Then qtile/Columns: carries via `togroup` to R's group (hide plus source
  `remove` plus target `add`, not a swap; local B never gates); Columns
  admits into Y's column at Y's slot (insert at current, newcomer
  focused; `insert_position` 0 puts A above Y when Y is current).
  Shipped follow (`switch_group=True`) switches via `toscreen` with mover
  focus; stay keeps the source view with source refocus (B). Source C1
  empties, so the column drops. `S(S-qti-group)` +
  `S(S-qti-add)` + `S(S-qti-remove)`.
- Then awesome/tile: carries via `move_to_tag` (screen plus tags set, no
  view switch; tile recalc on both screens over retained global order with no remembered-Y anchor; local B never gates);
  focused mover emits activate raise and stays visible on the destination tag, so focus stays A (view never
  follows; no stay/follow split). Exact tag order/pixel frames stay TBD (F: global insertion order and work area unrecorded). `S(S-awe-tag)` + `S(S-awe-tile)`.
- Then niri: carries via `MoveWindowToMonitorRight` (`move_to_output`
  remove/insert into R's active workspace plus `focus_output`; always
  follows, no stay variant; local B never gates); target admits as a new
  column after active (`active+1`; after Y when Y is active, so
  active-relative, not a remembered-Y store). Column leg: source C1
  sole-tile column drops whole (B remains, focus B). `S(S-nir-mon)` +
  `S(S-nir-ins)` + `S(S-nir-close)`.
- Then PaperWM: carries via `switchMonitor` with window carry (removes
  from the source space, `change_workspace` to R's space with
  `add_handler` re-inserting the existing window at the open position,
  `activateWithFocus`; always follows, no stay-with-window variant;
  local B never gates, not the whole-space `moveToMonitor` fallback).
  The open position is selected+1 under the shipped RIGHT default, so
  remembered Y is ignored (no memory store). `S(S-pap-mon)` +
  `S(S-pap-moveverbs)` + `S(S-pap-ins)`.
- Then karousel/Lazy: fixture-inapplicable (single-screen profile; no
  output verb, never a transfer vote). `S(S-kar-single)`.
- Then paneru: carries via `window nextdisplay` / `nextdisplaysend`
  (`ToNextDisplay`: removes from the source strip, appends to the target
  display's selected strip with width-ratio preserved; local B never
  gates); anchor is strip-end append (after CY, not at Y's slot; no
  remembered-Y store). Follow keeps A focused with the mouse warped;
  Stay refocuses the source neighbour (B here). `S(S-pan-display)`.
- Then Ours KDE: source collapses to B; A transfers to R's current workspace
  and admits at remembered Y (long-edge vertical split here); follow focuses
  A on R, stay keeps L selected and focuses B. Local neighbor B does not gate
  explicit send. Remembered/focus-history/empty-root admission, follow/stay
  and production-entry/Engine geometry/arrival tested offline;
  [record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/four-direction-output-transfer.md). Exact native
  child-order journey TBD; item 5.3/5.4.
- Then Ours Windows: explicit transfer before local exhaustion delivered
  offline `fda618f`, 2026-10-14. Real-Engine remembered-leaf geometry differs
  from nearest-source R4 landing; follow/stay/current-view and failure fences
  pass ([record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-explicit-output-send.md)).
  Exact physical child-order, suppression and mixed-DPI journey TBD.
- Variant hook: V-WS-FOLLOW.

### R-OUT-05a: motion then ordinary open

- Given (tree profiles): L focused `H[A*]`, R `H[X,Y]` with Y the
  workspace MRU; focus-following disabled (COSMIC shipped default;
  Hyprland `input:follow_mouse=0` with `misc:mouse_move_focuses_monitor`
  at shipped default; i3 `focus_follows_mouse no`; sway
  `focus_follows_mouse no`). Move the cursor L -> R onto X by motion
  only (no click); keyboard focus stays A. Ordinary windows, no rules.
- Given (column profiles): same focus/cursor split at shipped defaults
  with focus-following disabled as above; viewport recorded.
- Given (paneru): display `D1` focused, pointer moved to `D2` by motion
  only; each display keeps its own strip and native Space.
- When: open ordinary C (no rules, no startup token). Reset leg
  (same output, no cross-output motion): L `H[A*,B]` with A focused and
  the cursor on B on L; open C. Launch-context leg (reset to the opposite
  cursor fixture): use built-in `Spawn` / ordinary shortcut exec for a new
  process C, propagate its startup token, and keep focus, cursor and shown
  workspaces unchanged until map. No existing-instance handoff.
- Observe: target output (cursor R vs focused L), destination anchor,
  newcomer focus.
- Then COSMIC: lands on R: motion sets `seat.active_output()` unconditionally and no-token admission takes it (`S(S-cos-cursor)` + `S(S-cos-out)`); anchor is R's MRU Y via `last_active` (`S(S-cos-last)`), newcomer splits Y with focus to C (`S(S-cos-axis)` + `S(S-cos-mapfocus)`). Reset leg: C splits A (`last_active` resolves the focused A on L). Launch-context leg: `Spawn` captures R's workspace in the activation token; C targets R with default activation policy `Focus` (`S(S-cos-cursor)`).
- Then Hyprland/Dwindle: lands on R: motion switches the focus monitor via `rawMonitorFocus` while window focus stays A, and initial map takes the focus monitor (`S(S-hyp-cursor)` + `S(S-hyp-newfocus)`); anchor is the cursor-closest node (A is not on R's workspace, so the active-window branch fails and `getClosestNode` applies): pointer over X splits X despite MRU Y (`S(S-hyp-ins)`). Reset leg: C splits the same-workspace active window A with newcomer focus (`S(S-hyp-ins)` + `S(S-hyp-newfocus)`). Launch-context leg: exec captures R's workspace; unchanged launch/map context does not set silent, so C targets R and takes focus (`S(S-hyp-cursor)`).
- Then bspwm: TBD (Tier2/3 not investigated).
- Then i3: lands on L: with FFM disabled, motion changes neither focus nor output (`S(S-i3-ffmoff)`); ordinary admission anchors at the focused workspace with newcomer focus (`S(S-i3-ffmoff)` + `S(S-i3-geometry)`). Reset leg: C inserts after focused A as flat `H[A,C,B]` (`S(S-i3-geometry)`). Launch-context leg: exec captures L's focused workspace in startup context; C targets L and takes focus (`S(S-i3-ffmoff)`).
- Then xmonad/Tall+Navigation2D: TBD (Tier2/3 not investigated).
- Then sway: lands on L: with `focus_follows_mouse no`, motion leaves seat focus on L (`S(S-sway-ffmoff)`); ordinary admission anchors after the seat focus-inactive node with newcomer focus (`S(S-sway-ins)`). Reset leg: C inserts after focused A as flat `H[A,C,B]` (`S(S-sway-ins)`). Launch-context leg: exec captures L's seat-focused workspace; C targets L and takes focus (`S(S-sway-ffmoff)`).
- Then qtile/Columns: TBD (Tier2/3 not investigated).
- Then awesome/tile: TBD (Tier2/3 not investigated).
- Then niri: TBD (Tier2/3 not investigated).
- Then PaperWM: TBD (Tier2/3 not investigated).
- Then karousel/Lazy: fixture-inapplicable (single-screen profile; no second output). `S(S-kar-single)`.
- Then paneru: TBD (Tier2/3 not investigated).
- Then Ours KDE: TBD (cursor-first variant not established).
- Then Ours Windows: TBD (cursor-first variant not established).
- Variant hook: provisional/TBD (cursor-first targeting; no R-OUT-05 override without user selection).
- Launch scope: arbitrary GUI launchers, reused application instances and
  clients that fail to propagate startup context remain TBD. Launch-time
  captured destinations are not a promise to re-target after later cursor
  motion; the no-token leg instead resolves at map time.

### R-OUT-05b: keyboard move then pointer round trip

- Given: occupied L and R, keyboard focus and pointer on L. Use a
  successful keyboard focus move to R. If the reference also moves the
  pointer, use that arrival as the R leg; otherwise move the pointer onto R.
- When: move the pointer back to L without clicking, then open an ordinary
  window with no rules or startup context. In the OmniTiler leg, the two
  crossings happen between readings.
- Observe: the output where the new window opens. Reference results are
  source-derived; no live runs.
- Then COSMIC `epoch-1.11.0`: L. Keyboard output switch sets the seat's
  active output and moves the pointer on success. Motion back onto L updates
  the active output; no-token placement uses it (`src/input/actions.rs:535-602`,
  `src/input/mod.rs:738-745,821-829`, `src/shell/mod.rs:3048-3064`).
- Then Hyprland `v0.57.2`: L with monitor focus following pointer motion,
  including `input:follow_mouse=0` with `misc:mouse_move_focuses_monitor` on.
  Motion changes the focus monitor; ordinary map starts there
  (`src/managers/input/InputManager.cpp:300-322`,
  `src/pointer/PointerController.cpp:15-29`,
  `src/desktop/view/window/Window.cpp:1168-1177`).
- Then i3 `4.25.1`: L with focus-follows-mouse enabled; R with it disabled.
  Pointer enter or root motion can transfer focus to L, and unassigned
  windows use the currently focused position (`src/handlers.c:85-116,151-181,204-221`,
  `src/manage.c:333-351`).
- Then sway `1.12`: L with focus-follows-mouse enabled; R with it disabled.
  Motion focuses the workspace or visible view under the pointer and
  ordinary placement uses the seat's focused workspace
  (`sway/input/seatop_default.c:538-596,611-613`,
  `sway/tree/view.c:675-681`).
- Then OmniTiler: R under either active-output placement when neither
  crossing is read. If a reading catches the pointer on R and the next
  reads it back on L before the open, placement is on L.
- Variant hook: Other profiles and native timing are TBD.

### R-OUT-08: numbered switch versus send with opposite cursor

- Given (tree profiles): L shows numbered ws 1 `H[A*]` focused (plus
  hidden ws 2 on L); R shows numbered ws 5 `H[X]` (plus hidden ws 6 on
  R); number 9 unassigned anywhere. Focus-following disabled as in
  R-OUT-05a (Hyprland `misc:mouse_move_focuses_monitor` at shipped
  default). Move the cursor L -> R by motion only; keyboard focus stays
  A. Ordinary windows, no rules. (COSMIC numbers are per-output
  positions, not global names: its fresh leg uses the trailing-empty
  index and its relative legs the plain non-directional forms, with shipped
  `OutputBound` workspace mode.)
- Given (column profiles): same focus/cursor split and numbering;
  viewport recorded.
- Given (paneru): display `D1` focused, pointer on `D2`; each display
  keeps its own strip and native Space.
- When (fresh switch): switch to fresh number 9 (COSMIC: trailing-empty
  index). When (relative switch, reset): per-output next
  (COSMIC plain `NextWorkspace`; Hyprland `workspace,m+1`; i3/sway
  `workspace next_on_output`). When (relative send, reset): send focused
  A one step forward (COSMIC plain `SendToNextWorkspace`; Hyprland
  `movetoworkspace,+1`; i3/sway `move container to workspace
  next_on_output`).
- Observe: which output each verb acts on (cursor R vs focused/source L);
  for sends, subject source versus target scope.
- Then COSMIC: fresh switch shows R's trailing-empty index (numbered shortcuts address `seat.active_output()`); relative switch advances R's active workspace (plain form acts on the active output); relative send targets L's ws 2 (plain form takes `focused_output` active index + 1). Direction/layout-gate legs TBD. `S(S-cos-cursor)` (+ trailing-empty per `S(S-cos-send)`).
- Then Hyprland/Dwindle: fresh `workspace,9` is created on the focus monitor R; relative `workspace,m+1` resolves monitor-relative from R (5 -> 6 on R); relative `movetoworkspace,+1` resolves 5 + 1 = 6 while the subject stays focused A from L (source L vs target R encoded, not agreed). `S(S-hyp-cursor)`.
- Then bspwm: TBD (Tier2/3 not investigated).
- Then i3: fresh `workspace number 9` is created on the focused output L (`workspace_get` falls back to the focused output); relative switch and relative send both resolve on L (1 -> 2) with A as the send subject (`workspace_next_on_output` scans the focused output). `S(S-i3-ffmoff)`.
- Then xmonad/Tall+Navigation2D: TBD (Tier2/3 not investigated).
- Then sway: fresh `workspace number 9` is created on the focused output L (initial-output fallback); relative switch and relative send both resolve on L (1 -> 2) with A as the send subject (resolution from the seat-focused workspace). `S(S-sway-ffmoff)`.
- Then qtile/Columns: TBD (Tier2/3 not investigated).
- Then awesome/tile: TBD (Tier2/3 not investigated).
- Then niri: TBD (Tier2/3 not investigated).
- Then PaperWM: TBD (Tier2/3 not investigated).
- Then karousel/Lazy: fixture-inapplicable (single-screen profile; no second output). `S(S-kar-single)`.
- Then paneru: TBD (Tier2/3 not investigated).
- Then Ours KDE: TBD (cursor-first variant not established).
- Then Ours Windows: TBD (cursor-first variant not established).
- Variant hook: provisional/TBD (cursor-first targeting; no selection).
- Caveat (outside the main fixture): switching to an existing
  global number follows its owner in Hyprland/i3/sway (the workspace is
  not moved by the pointer); COSMIC numbered shortcuts are per-output
  positions on the active output.

### R-OUT-09: click on empty area of the other output

- Given (tree profiles): L focused `H[A*]`, R `H[B]`; focus-following
  disabled as in R-OUT-05a. Move the cursor L -> R onto empty desktop
  area by motion only; keyboard focus stays A. Use uncovered workspace
  background/gap, not a panel, layer-shell surface or overview.
- Given (column profiles): same focus/cursor split; viewport recorded.
- Given (paneru): display `D1` focused, pointer on empty area of `D2`.
- When: plain-click the empty area on R (no window under cursor; click-focus leg reuses [R-MOU-01](mouse.md#r-mou-01-pointer-hover-vs-click-focus)).
- Observe: keyboard focus (retains A vs moves to R) and target output.
- Then COSMIC: retains A: press resolves its target via `seat.active_output()` but `set_focus` runs only inside `if Some(target)`, so empty R writes no focus; active output is already R from motion (`S(S-cos-cursor)`).
- Then Hyprland/Dwindle: retains A with monitor R: button press requires a window for refocus and empty motion clears keyboard focus only on refocus or with no focused window (`S(S-hyp-cursor)`); the click still updates the focus monitor to R.
- Then bspwm: TBD (Tier2/3 not investigated).
- Then i3: focuses R: any click in a workspace focuses that workspace (`workspace_show` plus activate) (`S(S-i3-ffmoff)`).
- Then xmonad/Tall+Navigation2D: TBD (Tier2/3 not investigated).
- Then sway: focuses R's workspace via `seat_set_focus` on empty-workspace click (`S(S-sway-ffmoff)`).
- Then qtile/Columns: TBD (Tier2/3 not investigated).
- Then awesome/tile: TBD (Tier2/3 not investigated).
- Then niri: TBD (Tier2/3 not investigated).
- Then PaperWM: TBD (Tier2/3 not investigated).
- Then karousel/Lazy: fixture-inapplicable (single-screen profile; no second output). `S(S-kar-single)`.
- Then paneru: TBD (Tier2/3 not investigated).
- Then Ours KDE: TBD (cursor-first variant not established).
- Then Ours Windows: TBD (cursor-first variant not established).
- Variant hook: provisional/TBD (cursor-first targeting; no selection).

### R-OUT-10: focus/cursor coupling defaults

- Given (all profiles): L `H[A*]` focused, R `H[X]`; two occupied
  outputs, shipped defaults, no custom rules. karousel excluded
  (single-screen, `S(S-kar-single)`).
- When (hover leg): with coupling options off, move the cursor onto X on
  R by motion only (no click); repeat at shipped defaults and with only the
  focus-follows option on. When (keyboard leg, reset with cursor on L): explicitly focus X on R via a
  keyboard focus verb; repeat with only the cursor-follows option on.
- Observe: whether hover alone moves keyboard focus (and to which
  output), and whether keyboard focus moves the cursor; defaults versus
  isolated-option behavior.
- Then COSMIC: shipped both off (`focus_follows_cursor=false`, `cursor_follows_focus=false`, delay 250): hover leaves focus on A and keyboard focus leaves the cursor; focus-follows on focuses after the delay; cursor-follows on warps to the focused window (`S(S-cos-cursor)`).
- Then Hyprland/Dwindle: shipped coupled (`input:follow_mouse=1`, `misc:mouse_move_focuses_monitor=true`): hover focuses the window and the monitor; warps gated (`cursor:no_warps=false` master gate, `warp_on_change_workspace=0`, `warp_on_monitor_change=-1` inherits workspace); explicit directional/monitor focus verbs warp; with `follow_mouse=0` (plus `mouse_move_focuses_monitor=false`) hover moves neither window focus nor monitor (`S(S-hyp-cursor)`).
- Then bspwm: TBD (Tier2/3 not investigated).
- Then i3: shipped coupled (FFM enabled by zero-init default; `mouse_warping` output): enter/motion focuses, cross-output motion focuses, workspace switch warps; with `focus_follows_mouse no` plus `mouse_warping none` hover moves no focus and switches warp nothing (`S(S-i3-ffmoff)`).
- Then xmonad/Tall+Navigation2D: TBD (Tier2/3 not investigated).
- Then sway: shipped coupled (`focus_follows_mouse yes`, `mouse_warping output`): hover focuses including across outputs; focus-change warp skipped when the cursor is already on the focus output; with `no` plus `none` hover moves no focus and no warp (`S(S-sway-ffmoff)`).
- Then qtile/Columns: TBD (Tier2/3 not investigated).
- Then awesome/tile: TBD (Tier2/3 not investigated).
- Then niri: TBD (Tier2/3 not investigated).
- Then PaperWM: TBD (Tier2/3 not investigated).
- Then karousel/Lazy: fixture-inapplicable (single-screen profile). `S(S-kar-single)`.
- Then paneru: TBD (Tier2/3 not investigated).
- Then Ours KDE: TBD (cursor-first variant not established).
- Then Ours Windows: TBD (cursor-first variant not established).
- Variant hook: provisional/TBD (optional coupling settings supported;
  focus-following defaults off in COSMIC but on in all other Tier 1
  references; output-warp defaults differ from general cursor-following;
  no selection).

### R-OUT-11: directional focus between fullscreen or maximized outputs

- Given: L and R are adjacent, occupied outputs with ordinary tiled members.
  Fresh fullscreen leg: focus fullscreen A on L and fullscreen B on R. Fresh
  maximize leg: focus maximized A on L and maximized B on R. Use each profile's
  normal per-window/output fullscreen mode, not global fullscreen. Record
  destination tiled allocations and native focus/overlay state before acting.
- When: From A, issue directional focus toward R using the profile's native
  focus verb.
- Observe: Whether focus crosses outputs, whether B or an ordinary tiled member
  is selected, and whether either overlay state changes.
- Then COSMIC: Both legs follow `next_focus`: current keyboard target is
  resolved against the tiled tree, then falls back to the workspace's last
  active tiled window. A local directional miss propagates to output switch;
  the source path does not identify the destination fullscreen/maximized
  candidate. Final target/state TBD. `S(S-cos-fs-actions)`.
- Then Hyprland/Dwindle: Both legs enter `moveFocus`'s directional query and
  monitor fallback. Fullscreen windows are in the visible-window query, but
  candidate gates, source-fullscreen blocking, `isAllowedOverFullscreen`, and
  focus preference affect eligibility/rank; whether destination B wins is
  TBD. Native state after focus TBD. `S(S-hyp-fs-actions)`.
- Then bspwm: Fullscreen leg TBD; maximize has no native window-state
  counterpart. Cross-output fullscreen-target focus and overlay state are not
  source-established. `S(S-bsp-fs)`.
- Then i3: Fullscreen directional focus can climb from the focused fullscreen
  con to the output-directed workspace path. That path shows the adjacent
  output's visible workspace and focuses its descended con; whether descent
  selects B or an ordinary member, and overlay settlement, remain TBD.
  Maximize has no native action/state counterpart. `S(S-i3-fs-actions)`.
- Then xmonad/Tall+Navigation2D: Both legs TBD; no native maximize state and
  the EWMH fullscreen float's cross-output directional focus target has not
  been traced. `S(S-xmo-ewmh)`.
- Then sway: Workspace-fullscreen leg sends directional focus to the adjacent
  output; when its active workspace has a fullscreen container, output-entry
  lookup directly returns that fullscreen node. Maximized leg is not a native
  state. Overlay state after focus and native settlement TBD.
  `S(S-sway-fs-actions)`.
- Then qtile/Columns: Fullscreen leg TBD; maximize/fullscreen are floating
  layer states, but cross-output directional focus with overlay candidates
  has not been audited. `S(S-qti-fs)`.
- Then awesome/tile: Both legs TBD; no cross-output fullscreen/maximized
  focus result established for this fixture. `S(S-awe-fs)`.
- Then niri: Both legs TBD; fullscreen/maximized state is column-held, but
  cross-output directional focus eligibility is untraced. `S(S-nir-maxfs)`.
- Then PaperWM: Both legs TBD; cross-output focus between fullscreen or
  maximized windows is not established. `S(S-pap-fsframe)`.
- Then karousel/Lazy: Fixture-inapplicable for the second output (single-screen
  profile); no cross-output result. `S(S-kar-single)`.
- Then paneru: Fullscreen strip focus leg and host-zoom/maximize analogue
  TBD; cross-display focus does not use the ordinary tiled output path.
  `S(S-pan-model)` + `S(S-pan-fsfocus)`.
- Then Ours KDE: From a focused fullscreen or maximized A, directional focus
  skips same-output siblings and crosses to eligible B on adjacent R, whether
  B is fullscreen/maximized or ordinary; a fullscreen/maximized B retains its
  overlay state. With no adjacent output focus stays. Retained-allocation
  ranking and eligibility/safety are unchanged; native focus/state acceptance
  remains TBD. Selected policy: [window-state decision](../../decisions/window-state.md#directional-maximize-and-fullscreen-operations),
  [cross-output decision](../../decisions/focus.md#cross-output-directional-focus).
  `S(S-ours-focus)` + `S(S-ours-out)`; [focus decision](../../decisions/focus.md#cross-output-directional-focus).
- Then Ours Windows: Same selected origin/destination focus and state policy
  as Ours KDE. Retained-allocation ranking and eligibility/safety are
  unchanged; native focus/state acceptance remains TBD.
  `S(S-ours-focus)` + `S(S-ours-out)`;
  [focus decision](../../decisions/focus.md#cross-output-directional-focus).
- Variant hook: fullscreen/maximized destination-focus eligibility and rank.

### R-OUT-12: total output loss, then a different replacement output

- Given (all profiles): every output disconnects (total loss), with
  occupied workspaces and windows preserved by the WM. A different
  output (new identity, not the original) then connects. The original
  output returns later, after the replacement.
- When: disconnect all outputs; connect the replacement; use it; then
  reconnect the original output.
- Observe: whether the replacement adopts the preserved workspaces and
  windows (and shows the preserved active workspace) or mints blank
  workspaces while the old list waits; what reconnecting the original
  output then does.
- Then COSMIC (`epoch-1.11.0`): on last-output removal the whole
  `WorkspaceSet` is saved as `backup_set`; any new output takes it,
  binds it to that output preserving preferred outputs, and activates
  its preserved active index. In OutputBound mode a returning original
  output later pulls back workspaces preferring it
  (`src/shell/mod.rs:975-1041,892-898,943-949,924-938`).
- Then Hyprland/Dwindle (`v0.57.2`): last-monitor disconnect creates a
  headless FALLBACK monitor holding the workspaces. A different real
  monitor connecting recovers orphaned workspaces onto it (the
  FALLBACK disconnect moves all remaining workspaces there without
  overwriting return addresses); a returning original monitor moves
  its workspaces back (`src/state/FallbackState.cpp:27-40,56-66,114,134-139`;
  `src/state/workspace/LifecyclePolicy.cpp:39-61,113-115`).
- Then bspwm: TBD; no source audit of this leg.
- Then i3 (`4.25.1`): with no active RandR outputs the root output
  holds all workspaces via `move_content`; a different output
  appearing disables the root output and moves all workspaces and
  windows onto it. The original output returning does not auto-return
  workspaces (`src/randr.c:860-918,931-940,991-1018`).
- Then xmonad/Tall+Navigation2D: TBD; no source audit of this leg.
- Then sway (`1.12`): on last-output disable all non-empty workspaces
  move to `root->fallback_output` keeping output priorities; any
  different output enabling drains them unconditionally via
  `restore_workspaces`. A returning original output later pulls back
  workspaces whose highest-priority available output it is
  (`sway/tree/output.c:205-256,279-299,59-86,31-57`).
- Then qtile/Columns: TBD; no source audit of this leg.
- Then awesome/tile: TBD; no source audit of this leg.
- Then niri: TBD; no source audit of this leg.
- Then PaperWM: TBD (host GNOME Shell/Mutter owns output loss; see
  R-OUT-06).
- Then karousel/Lazy: fixture-inapplicable (single-screen profile).
- Then paneru: TBD (macOS display loss is host-owned; see R-OUT-06).
- Then Ours KDE: in separate modes preserved rings stay intact on
  total loss and a different joining display receives the displaced
  workspaces while physical-return identity is kept, so the original
  display's workspaces go back on its return
  ([output reconnection](../../decisions/workspaces.md#output-reconnection)).
  In Shared mode, the replacement takes over the last shared workspace
  list and shown workspace. An original display returning later joins
  the current list ([workspace scope persistence and hotplug](../../decisions/workspaces.md#workspace-scope-persistence-and-hotplug)).
  Native outcome TBD.
- Then Ours Windows: same Shared-mode outcome; native outcome TBD.
- Variant hook: total-loss adoption by a replacement output (distinct
  from R-OUT-06, which keeps one survivor output).
