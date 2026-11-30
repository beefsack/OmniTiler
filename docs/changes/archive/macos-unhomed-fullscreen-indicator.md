# macOS unhomed fullscreen slots and indicator startup continuity

## Goal and scope

Expose an unhomed native fullscreen Space as an output-local indicator slot in native Mission Control order. The slot is not a Desktop, never has a Desktop-N binding, and must not create logical membership or authorize a write to a fullscreen window. Keep the existing Home presentation for a homed detached member. Prevent indicator removal and temporary unknown-occupancy rendering during initial settlement without hiding truthful unknown after settlement. No special Split View behavior or multi-surface fixture work.

## Acceptance and approach

- Derive eligibility and exact physical current in core from the accepted report and retained Homes, including off-current detached facts. Publish that decision through the in-process API, not v4. Insert eligible slots in native order from the live SLS inventory. A typed click command validates the accepted slot revision and exact detached identity in core without creating a logical selection or focus request. The adapter then uses the existing pinned native route and revalidates the SID/UUID and physical arrival. Test placement, modes, highlight, exact selection, stale identity and native exit.
- Join live native topology, core pager, and occupancy to the same consumed report. Before startup settles, do not paint an incomplete inventory. When a newer native revision is settling, keep any existing status item but disarm its inputs; a true safety hide still removes it. End startup gating on a coherent accepted capture, not on the absence of `?`. A complete capture can legitimately lack an occupancy domain; steady-state unknown still paints.
- Verify slot eligibility and the typed grant in core, then placement, click refusal, native routing and arrival in macOS tests. Reproduce startup churn before applying the fix. Run locked tests and strict all-target lint against the existing baseline, and check changed files for new formatting drift. The physical acceptance separately checks exact Away/Return on one and two displays, slot removal on exit, and startup appearance.

## Existing evidence

- A counted render trace showed a visible three-row publication followed by a topology update, an explicit contradictory-current hide, then a fresh visible three-row publication after the accepted owner observation. It repeated in the opposite direction with an unprovable row/current hide. The code's hidden branch destroyed the status item, whereas `rebuild` changed the button image and mirror menu on the existing handle.
- Separate grouped traces showed a successful paint followed by two transient unknown occupancies on the topology ahead of its accepted observation, then known occupancy after convergence. These traces distinguish publication and AppKit handle behavior from the user's visual startup observation; they are not a pixel measurement.

The signed detached fixture currently launches and proves a windowed Home before entering fullscreen. Its controller does not inject a fullscreen indicator binding; the existing internal injection is restricted to the trailing slot, and the separate scripted click proof expects a legacy numbered Desktop. Prior grouped automation also refused before clicking on a system-hosted status item ([readback](../macos-0.1-native-spaces-prior-art.md#follow-through-dock-swipe-and-mission-control)). Do not weaken ownership or add a product injection hook to stand in for the physical check.

## Regression evidence

- The initial adapter integration replaced the clicked stamp with the engine's latest stamp. Replaying a click from observation N after N+1 still recognized the same SID incorrectly staged a native claim. The adapter now carries the rendered generation, revision and observation through the typed click. Regression cases cover same-SID eligibility at N+1, retirement/reuse, a missing stamp, and a matching grant. Separately, the pinned-route tests check zero dispatch for bad source, SID, revision, display proof or type and exact physical arrival for a valid grant. Core's next-observation regression observes no Home, selection, focus request or logical current from the route.
- The startup sequence failed before the inventory gate (`Paint` instead of `Defer` on a coherent incomplete capture). It now defers until the first coherent accepted complete capture, retains a disarmed item across mixed topology/pager/occupancy, and resumes on a matching capture. Coherent sparse or incomplete inventory still represents unknowns truthfully after settlement.
- Locked offline tests passed: `tiler-core` 2,889 passed; `tiler-macos` 2,145 passed and three ignored; neither package had failures. Strict all-target Clippy found only the existing fixture `type_complexity` error and nine Windows dependency `dead_code` warnings. No new Rust formatting drift in the 31 changed files. Independent route review found no violations of the authorization, arrival or startup capture fences.

The native fullscreen glyph and visual startup remain physical acceptance checks. The offline tests do not establish macOS Mission Control arrival or pixel-level continuity.
