# Focus

### Automatic focus guards
- Decision: core withholds automatic focus if newcomer focus would activate over a different focused floating/sticky window; automatic focus never targets fullscreen, sticky, floating or excluded rows except admission focus for ordinary float not fullscreen/maximized/sticky; newcomer focus never goes behind fullscreen/maximized sibling in same domain. Explicit focus and send-follow are exempt. Withheld effect is spent, not retried.
- Positive close of the observed focused lifetime freezes the pre-close source-domain tiled MRU survivor, excluding the close cohort, before native fallback convergence. Ordinary float close uses the same tiled policy. Existing automatic-focus, visibility, lifetime, fullscreen/game and shown-domain fences remain. Target equality satisfies without a setter; a different eligible same-report fallback or positively known no-client permits one bounded correction. Unknown foreground forbids it. A later observed user focus change from the close-report baseline supersedes, except target equality satisfies first; a newer focus decision or a view change or target loss making the target ineligible also supersedes, while non-focus commands never cancel pending focus. No unrelated host-loss repair, alternate candidate, retry, native clear or view switch.
- Refocus is one global retained request for every cause (explicit-command, automatic-admission, focus-follows-cursor, positive-close), not a one-shot: stable id/target/issuing revision until satisfied, superseded, ineligible or refused. Same-report candidates resolve explicit-command, then automatic-admission, then positive-close, then focus-follows-cursor. Non-focus commands never cancel pending focus in any batch, including refused commands without a focus decision; only a newer focus decision of any cause, an observed user focus change, a view change or target loss making the target ineligible supersedes. This amends the earlier rule under which newer commands superseded. Each bound adapter spends the id before one attempt or safety no-call, even when issuing/intermediate publications are skipped or feedback is lost. Accepted-but-unchanged focus may retain an inert row, never another call. Each fresh qualifying hover entry after leaving the live target and returning mints a new id; unchanged reports or pointer movement over the already-pending target keep the id and never retry. Same-report attribution deliberately permits one close-gap click override and cannot see entirely between-capture A->B->A flips; no input hook or causal guard is added.
- Why: one cross-platform rule replaces KDE adapter guards; follows D01 and Gaming Compatibility.
- Rejected: KDE-only adapter guards; moving only D01 fence.
- Assumes / revisit if: hosts report maximize/fullscreen truthfully; Windows maximize reporting and Windows/macOS current behavior unchecked.
- Status: active, 2026-10-30; generalized retained request implemented in core/protocol; coordinated adapter adoption and native acceptance incomplete
- Evidence: [review R5, F10](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md); [design](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/retained-focus-requests.md).

### Close focus stays on the closing display
- Decision (User 2026-12-23): when the focused window closes, focus goes to the most recently used surviving window on the same display and current workspace; if none survives, that workspace stays shown with nothing focused. A host fallback to another display is never followed, and a later user focus change still wins. This amends the positive-close rule above for a fallback on another output only: it no longer withholds the correction. Same-output fallbacks, fullscreen/game, lock, unknown-foreground and tiled-candidate rules are unchanged.
- Same-report attribution: the fallback counts as user intent when the cursor moved onto it in that report, or a complete focus-change interval shows it after another live window. Otherwise the correction applies. A click with no such evidence (GNOME or macOS with focus-follows-cursor off, or a cursor already resting on the clicked window) is therefore overridden: that needs a click inside one capture window, while the host jump happens on every such close.
- Empty display: GNOME clears focus locally from the exact sent capture, because the publication has no clear-focus instruction. KDE, Windows and macOS cannot yet.
- Why: hosts pick fallback focus without regard to display.
- Rejected: accepting the host fallback; a clear-focus wire instruction (contract change, not approved); treating any pointer activity as user intent (moving the mouse is not choosing a window).
- Assumes / revisit if: a host supplies focus cause or per-window input time; live testing shows same-report clicks being lost.
- Status: active, 2026-12-24; offline core and GNOME tests; no live verification.

### Foreground fallback during an own view switch
- Decision (User 2026-11-20): a foreground change caused by a retained focus request's own view switch does not cancel the request.
- Attribution boundary (active, User 2026-12-05): require the matching scoped view call and native readback of the fallback on that output and destination. Unknown causality does not qualify; newer independent eligible foreground intent still supersedes. The request keeps its identity and existing spend-once and readiness rules.
- Evidence: [v4 contract](../porting/world-contract.md#one-retained-focus-request) and [fixture replay](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/focus-intent-supersession.md#real-kde-selection-passed-after-the-qv4-fix).

### Workspace active-window memory
- Decision: core remembers lifetime-bound floating, sticky and tiled identities in one workspace slot. Restore eligible remembered target first without float/tile preference, then existing tiled MRU/layout fallback. Accepted focus choices, including admission newcomers, record before native effects; exception observations use tiled-observation safeguards. Sticky focus records only in workspace selected/observed focused, not every view where visible.
- Positive-close selection freezes tiled MRU before ingesting host fallback; accepted logical selection never fabricates observed/native foreground. Workspace-return float/sticky memory does not expand close candidate eligibility.
- Why: not recorded.
- Assumes / revisit if: unattributed foreground changes may replace intended memory even after unfinished arrival; this residual remains with unknown-foreground policy. Windows dispatching sticky away from home requires fresh lifetime/visibility proof and controlled home/shown scopes on same output; native homing/foreground vetoes remain authoritative.
- Status: active, 2026-10-28
- Evidence: [outcome](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-floating-return-focus.md).

### Command-owned linked-focus recording
- Decision: reuse existing session-binding gates; if recording returns false, preserve accepted effect without retry or promised repair. Observation/departure ingestion stays unchanged.
- Why: not recorded.
- Assumes / revisit if: existing binding gates remain sufficient.
- Status: active, 2026-10-28
- Evidence: [record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-workspace-return-focus.md#command-owned-memory-outcome-2026-10-28).

### Empty execution subject
- Decision (user 2026-11-12): when the execution cursor is empty and no pending retained focus request owns the subject, an implicit command uses the host-reported foreground only if core knows it as a live, bound window of the current generation. Unknown, unbound or stale-generation foreground cannot authorize the command; unresolved subjects refuse `focus-unknown` through the existing command path. Stale-generation ingress is rejected before execution.
- The existing single execution-subject owner resolves this read-only. It never overrides or outlives a logical focus decision or a pending retained request except for the unavailable-target exception below, changes neither canonical focus memory nor session eligibility, and mints no focus request. Automatic-focus withholding remains spent, not retried.
- Why: explicit no-target commands still act on a genuinely focused restored sticky or guard-withheld window when no logical subject exists, without restoring forbidden automatic activation.
- Boundary: a nonempty logical cursor still wins over different observed foreground. This does not resolve the separate macOS suppressed-admission question where core already has a subject.
- Status: active, 2026-11-12; offline core/KDE verification; native acceptance pending.
- Evidence: [implementation and discriminators](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/retained-focus-requests.md#empty-cursor-command-subject-2026-11-12).

### Unavailable pending-target execution subject
- Decision (user 2026-11-13, option 2): with an empty execution cursor and an unavailable pending focus target, a report newer than the request that still shows another live, bound, known window focused permits implicit commands to use that observed window. Keep the pending request; it may still complete later. A focus decision in the same batch does not authorize this fallback: without a newer report, the unavailable subject remains `focus-unknown`.
- Resolve in the existing execution-subject owner, without another subject or settlement owner. A nonempty logical cursor and available pending target retain their existing precedence. Unknown, unbound or stale foreground remains refused, and all per-command safety fences remain unchanged. A non-focus command's effect stays on its resolved window even if the retained request completes later; normal newer-focus-decision supersession still applies.
- Why: a held-only pending target must not indefinitely block commands on known focused windows, without abandoning delayed focus intent or retrying it.
- Rejected: indefinite `focus-unknown` on stable known foreground; canceling the pending request merely because its issuing foreground persists.
- Status: active, 2026-11-13; offline core/KDE verification; macOS adoption and native acceptance pending.
- Evidence: [implementation and discriminator](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/retained-focus-requests.md#unavailable-pending-target-command-subject-2026-11-13).

### Perpendicular directional focus
- Decision (user 2026-11-13, REQ-FOC-01): directional focus into a perpendicular split selects the child containing the most recently core-accepted focused eligible descendant, at every perpendicular level. Parallel descent still takes the bordering edge child. Without candidate history, use stable first-child; recency is not persisted across restart. In `H[V[A,B],C*]`, histories A,B,C and B,A,C produce B and A respectively on left.
- Why: history matches the qualifying Hyprland default, i3 and sway behavior rather than the old stable-first adaptation; COSMIC geometric descent is not generally stable-first.
- Boundary: focus-only per-workspace core recency records accepted logical focus, including hover before native confirmation; existing tiled MRU cannot represent that without changing move/send/admission consumers. Those consumers, workspace active-window memory, cross-output edge ranking and all eligibility/overlay guards stay unchanged.
- Rejected: stable-first when history exists; adding a setting or recency persistence.
- Status: active, User 2026-11-13; shared-core offline implementation, native adoption pending.
- Evidence / TBD: [batch 1](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/c9-product-evidence.md#requirement-batch-1-decisions-and-implementation-2026-11-13), [R-FOC-01](../spec/reference-outcomes/focus.md#r-foc-01-directional-tie-with-two-equally-placed-candidates); exact latest-release COSMIC/native fixtures remain TBD.

### Single-output focus edge
- Decision (user 2026-11-13, REQ-FOC-02): when directional focus exhausts the tree and there is no adjacent output in that direction, focus stays. No wrap or setting; existing adjacent-output crossing is unaffected.
- Why: retain the current edge behavior, consistent with COSMIC and Hyprland's named no-fallback variant, not a claim of Hyprland shipped-default agreement.
- Rejected: wrapping and a stay/wrap setting.
- Status: active, User 2026-11-13; existing shared-core behavior confirmed, native acceptance pending.
- Evidence / TBD: [R-FOC-02](../spec/reference-outcomes/focus.md#r-foc-02-directional-focus-at-a-single-output-edge). Hyprland v0.57.2 default false implies opposite-edge B only for the explicit zero-gap/no-reserved equal-half fixture; shipped-gap/reserved/native outcomes remain TBD.

### Cross-output directional focus
- Decision: crossing output boundary selects a destination linked member nearest the crossed edge, not destination MRU; shared-core policy on all adapters, no setting. Candidates include nested leaves touching the canonical projected entry edge; most recently focused wins. Without history, greatest overlap against source perpendicular span, then DFS child order. Never use observed frames. Fullscreen and maximized destination members are eligible and retain their overlay state; they rank by retained allocation. Eligibility/safety gates are unchanged. Destination internal tiled last-active then focus stack newest-first; only currently linked/homed candidates; stale closed/floated/moved entries miss. Admission/convergence seed history. Preserve workspace-return lifetime slot.
- Why: output crossing should reach an eligible overlay member without unmaximizing or exiting it.
- Rejected: excluding fullscreen/maximized destination members or changing their overlay state on focus.
- Assumes / revisit if: no-focus origin uses source output usable-area span; all four no-focus crossing directions retained. Ordinary focused tiled crossing remains horizontal-only; a fullscreen or maximized origin crosses all four directions under the [overlay rule](window-state.md#directional-maximize-and-fullscreen-operations). Ordinary float-origin stays local; fullscreen and maximized float origins use the existing remembered tiled target (composed-float inclusion ratified User 2026-12-02, D8.3). Empty/ineligible destination does not clear overlay state. No general ordinary float-crossing proposal is newly enabled.
- Status: active, 2026-11-01
- Evidence: [offline evidence](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/cross-output-edge-focus.md), [discriminator](../spec/reference-outcomes.md#cross-output-focus-edge-discriminator), [R-OUT-11](../spec/reference-outcomes/multi-output.md#r-out-11-directional-focus-between-fullscreen-or-maximized-outputs) sway destination-fullscreen target; Ours KDE/Windows selected outcome, [REQ-FOC-07](../spec/functional-spec.md#focus) and [macOS port note](../porting/macos-port-notes.md#approved-core-changes-and-deferred-questions).

### Cycle and container focus scope
- Decision (user 2026-11-14, REQ-FOC-03, REQ-FOC-04): both are NORMATIVE scope deferrals beyond 0.1.
  - REQ-FOC-03: no next/previous cycle verb in 0.1; defer beyond 0.1 (COSMIC delegates to an external switcher). No future cycle order, wrap, float inclusion or chord is selected.
  - REQ-FOC-04: leaf-only focus in 0.1; defer parent/child container focus beyond 0.1 (important after 0.1). Known Tier 1 3/4 divergence (COSMIC/i3/sway ship it; Hyprland has none). No future container-selection model or command scope is selected.
- Why: avoid adding substantial cycle command/shortcut surface or changing the leaf-only focus model in 0.1 while preserving both for post-0.1 consideration (parent/child container focus is important after 0.1).
- Rejected / historical alternatives: adding a 0.1 cycle verb (i3/sway tiled parent-orientation wrap, Hyprland creation-order cycle including floats; flat H[A,B,C] does not discriminate nested order) or 0.1 virtual container selection (requires child memory and command scope beyond current leaf/window IDs; native group actuation is not supplied by majority evidence).
- Assumes / revisit if: reconsider after 0.1. Cycle would require core command/codec/implicit-subject handling and synchronized shortcut catalogs; container focus needs a selection/child-memory/command-scope design beyond current leaf/window IDs, not a selected future architecture.
- Status: active scope deferrals, User 2026-11-14; no runtime change.
- Evidence: [R-FOC-03](../spec/reference-outcomes/focus.md#r-foc-03-nextprevious-window-cycle-order), [R-FOC-04](../spec/reference-outcomes/focus.md#r-foc-04-parentchild-focus-scope), [batch 2](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/c9-product-evidence.md#requirement-batch-2-focus-and-attention-2026-11-13).
