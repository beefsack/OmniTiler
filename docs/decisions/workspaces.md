# Workspaces

### KDE workspace-policy authority
- Decision: KDE Planner is sole workspace-policy authority for scoped rings/history, trailing lifecycle, tiling modes, selection, sends, mapping, hotplug displacement and return. There is no silent TypeScript fallback; unavailable Planner refuses policy-changing requests narrowly while observation, safety and observed host state remain usable. Effect remains renderer.
- Why: not recorded.
- Assumes / revisit if: native observation/host safety stays usable without Planner.
- Status: active, 2026-10-16
- Evidence: [full-state replies](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/core-full-state-replies.md), [world model](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/core-world-model-rearchitecture.md#closing-outcome-2026-10-24).

### Transfer and view settlement
- Decision: Stable-identity targets remain outstanding until observed confirmation, newer external input or proven native refusal. Arm possibly-executed feedback before dispatch; hold ambiguous causality; never repeat possibly executed transfer without fresh unambiguous proof. Setter return is not confirmation. Focus/raise/stacking are at-most-once attempts; report partial multi-window application honestly. Follow requires arrival proof before switch and switch proof before focus.
- On the [shared-roster slot route](#dynamic-workspace-lifecycle-and-kde-pager-backing), desired backing does not replace the settled lookup until exact membership, roster and view proof. A partial apply is not permission to reinterpret windows or release a migration source.
- See [raw settlement](../porting/world-contract.md#raw-attempts-and-settlement) for bounded membership history and [recovery](../porting/world-contract.md#freshness-and-recovery) for zero-replay abandonment of held moves.
- Why: not recorded.
- Assumes / revisit if: this supersedes strictly one-shot settlement, not safety fences.
- Status: active, 2026-10-16
- Evidence: [full-state replies](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/core-full-state-replies.md).

### Idle external native selection
- Decision: When complete, known output-local native evidence reports a selection outside core and no retained core view or migration transfer owns that output's selection, adopt the observed selection into the retained view and ordinary scoped history. Never reassert the former core selection against that native switch. Unknown or incomplete selection evidence adopts nothing; existing write/deletion holds and in-flight transfer authority remain unchanged. Shared views retain their common mirrored selection; separate modes adopt only within the output's ring.
- Decision: Extending the idle rule above, on host-owned workspace routes a causally newer, complete known external selection may displace an unissued View; adopt it into scoped view and history without reasserting the older target. Resolve relative and Previous selection, selection change and departure, and detached selection correlation against the retained logical command view; this does not change observed current or grant native authority. An exact return that displaces an open selection retires its superseded selection and unissued focus even when no new native write is needed. Preserve shared coherence, migration ownership, and existing lifetime and safety fences. A gap withholds a new write. An unexplained published predecessor match or predecessor overflow never settles the latest selection from a bare echo or adopts it as external selection, but does not hold the latest selection: once the host actuator is free, its target applies from a fresh read. An unverified issued select is never replayed; a later late arrival is treated as observed selection.
- Ratification (User 2026-12-14): ratifies the 2026-12-13 extension above (logical selection and external adoption against the retained command view), with View predecessor handling replaced by [View supersession correlation](contract.md#state-centric-contract): unpublished or unevidenced superseded Views never block bare-echo settlement or adoption of a newer external selection; only an unresolved called receipt does, and there is no predecessor overflow.
- Decision: If lifecycle removes an invalid retained view, prefer a complete known native current in the surviving ring over the ring head when no transfer owns selection. Do not publish a known-unshown fallback without an owning transfer. With no known echo, preserve existing unknown-evidence fallback and holds. Positive local selection of a locally retired native still clears its marker and adopts a fresh logical identity before view reconciliation.
- On the shared-roster slot route, a pager click or other positively observed selection of tail padding materializes a real row at that slot on that output before recording scoped history. If it skips padding positions, materialize the intervening prefix needed to keep real rows contiguous. This is not re-adoption of a retired logical ID.
- Why: The next host report is reality for core to continue from, not an instruction to undo native user input. A retained/published view must not disagree indefinitely with known native selection while no effect owns convergence.
- Assumes / revisit if: Selection alone grants no native-removal authority. Shown empty desktops remain while shown and become ordinary prune candidates after leaving; the shown-native deletion veto stays.
- Status: active, User 2026-11-11; amended 2026-12-13; ratified and amended 2026-12-14.
- Evidence: [native-selection discriminator](../spec/reference-outcomes.md#idle-external-native-selection); [D2 correction](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/kde-dynamic-workspaces.md#idle-native-selection-correction-2026-11-11).

### Focusless switch completion
- Decision: A selection with no required focus target reports `focus:"unproven"` and `outcome:"complete"` once all visibility obligations are satisfied, with `failed:[]` when nothing failed. The same rule covers empty-to-empty selections with zero visibility members and native-owned focusless selections. An explicit selection whose resolved focus target fails route eligibility freezes a binding with no required focus target; visibility completes through the common path and focus reports `unproven`. Under the approved retained-focus target, independent focus authority uses the one global request, never a parallel direct focus effect; eligibility gates are unchanged. Focus-bearing switches still require proven focus for complete; empty/minimized-only workspaces retain no focused client.
- Why: use the existing completion rule without unnecessary branching or new wire vocabulary.
- Assumes / revisit if: no fake focus, fallback, retry, second completion path, new token or fixture change. Unsupported native terminal outcomes remain TBD.
- Status: active, 2026-11-04; retained-focus delivery amendment approved 2026-11-11 and implemented offline. Native acceptance remains separate.
- Evidence: [contract](../porting/world-contract.md#visibility-and-focus-ordering), [discriminator](../spec/reference-outcomes.md#empty-workspace-focus-across-outputs).

### Selection visibility accounting
- Decision: Each frozen visibility member needs its own proof, not necessarily a receipt. Correlated attempt evidence takes precedence, including failures. Otherwise a fresh complete observation can confirm the desired polarity at the frozen home; a hide requires project-owned suppression. Arrival and focus do not substitute for a missing visibility proof.
- Why: arrival readiness and visibility accounting prove different obligations, but a dropped idempotent write receipt does not invalidate readable host state.
- Follow-switch `switchSettled` terminal rule (User 2026-12-02, D2.2): readable observed arrival can prove focus without a separate receipt when the foreground, frozen destination, and all target views agree. The normal visibility and frame obligations still apply. This closes the KDE send-follow stall where KWin deferred focus as `not-ready` and core retired it as `already-target` before a separate arrival receipt arrived; see [desired-state settlement convergence](engine.md#core-derived-native-settlement).
- Rejected: blocking `switchSettled` indefinitely on receipt-only completion when observed host state already matches desired state, or adding a synthetic timeout.
- Assumes / revisit if: native delivery and equivalent reference-WM receipt protocols remain TBD; revisit if observed-arrival completion ever hides a genuine wrong-desktop landing.
- Status: active, 2026-11-06; observed-arrival `switchSettled` completion approved 2026-12-02 (D2.2).
- Evidence: [discriminator](../spec/reference-outcomes.md#selection-accounting-without-logical-echoes), [contract](../porting/world-contract.md#normative-apply-rule).
- [Private KWin evidence](https://github.com/beefsack/OmniTiler/blob/cca371e9c14ebfb2ba6ab0a911aa62dbe1885f2e/docs/changes/settlement-convergence-simplification.md#implementation-evidence): after dropping the issuing publication, a later correlated member move still reached `switchSettled` `complete/proven`, with no failed members or fallback.

### Capacity hold and best-effort policy
- Decision: Preserve topology when projection cannot allocate positive extents after gaps, using narrow recoverable `constraint-clamp` hold with complete held-lifetime rows; unaffected domains continue. Keep classification in one replaceable core policy location. No admission fallback is implied by this hold; see [layout and admission](layout-and-admission.md).
- Why: not recorded.
- Assumes / revisit if: geometric best-effort admission remains separately governed.
- Status: active, 2026-10-16
- Evidence: [functional spec](../spec/functional-spec.md).

### Workspace scope vocabulary
- Decision: `shared` means one logical ring and linked views: all displays show/switch the same workspace (COSMIC Global). `per-output-local` and `global-unique` have separate logical IDs, contents, layouts, selections and history per output (COSMIC OutputBound); `global-unique` keeps its cross-display selection/swap rule. KDE defaults to per-output-local. `equalCount` is a host limitation, never evidence of shared desktop IDs or linked views.
- V4 workspace reply rows are unique by `(output,id)`: one logical id may repeat across outputs, but a repeated pair refuses `duplicate-workspace` in both codecs. Preserve shared-ring identity without producer relabeling/deduplication or a fixture change.

| Host and effective mode | Workspace backing and lifecycle |
| --- | --- |
| Host-owned shared native roster, independently writable per-output selector, separate mode | Share only the native desktop list. Use [shared-roster slots](#dynamic-workspace-lifecycle-and-kde-pager-backing); `equalCount` applies to pager projections, not real ring lengths. |
| Independent native rosters, separate mode | Keep per-output bindings and lifecycle, including the existing `equalCount` logical-length exception when declared. Pruning or migrating on one output never repacks another. |
| User-selected `shared` | Keep one logical ring and linked views; no slot compaction. |
| Host-owned mode with only an all-output selector | No supposedly local switch. A requested separate mode retains its existing `unsupported-mode` diagnostic and effective shared behavior; do not rewrite the saved preference. |
| Host-owned mode with primary-only selector (`NativeSelectorScope::PrimaryOnly`, D5.2) | Only the primary has a mutable native workspace selector; each secondary has one static view (stock GNOME `workspaces-only-on-primary = true`). Re-handshake if selector coupling changes. **(a)** Requested `shared` and **(b)** requested `global-unique` each report `unsupported-mode`, run as `per-output-local`, and preserve the saved preference. **(c)** Explicit switches to a static secondary refuse, including an explicit numbered switch naming the static secondary. Clicking the static secondary's shown workspace is the one exception: it focuses that workspace's remembered window with no native view write, or focuses nothing when it is empty (User 2026-12-23). **(d)** User decision (2026-12-04): output-unspecified switches that resolve to a static secondary redirect to the primary; numbered, relative, previous, and trailing targets resolve there. Without a valid primary they refuse. **(e)** Whole-workspace migrations touching a static output refuse in either direction; single-window sends to existing workspaces are allowed. Clarification (User 2026-12-21, option A): for 0.1, implicit numbered follow sends (`CurrentFocus`/`HomeThenAction`, indices 1..=9 with existing primary targets) from a proved static secondary resolve on the primary's ring and use the cross-output send path; stay, relative and trailing sends from a static secondary keep the ordinary same-output path pending [post-0.1 primary-only research](../backlog.md#post-01--02-deferred). **(f)** Occupied trailing Append on a static output refuses. **(g)** A follow send to a static output is admitted only when the target matches both the core view and host-reported view; the native member transfer uses `follow=false`. **(h)** Hotplug never moves workspaces to or from static outputs; disconnected rings stay dormant. **(i)** On a primary role change, roles are re-derived without merging the old primary's ring, and automatic workspace writes pause on that host report only; pauses do not stack. |
| macOS output-local Spaces and Windows tiler-owned workspaces | Declare `sharedNativeRoster:false`; no slot-route padding, minimum desktop count or occupant relocation. |

- Clarification (User 2026-12-21): For D5.2(g), when the host reports no current view on a static secondary (`currentKnown: false`, `current: null`, `detachedCurrent: null`, as on an empty secondary or under fixture-scoped observation), freshly proved host-owned primary-only topology with a single adopted logical workspace counts as the host-reported view, provided the secondary's complete native row is either empty and unbound or a singleton already bound to that workspace before the dispatch report. That workspace and the core view must both match the destination, and settlement must re-prove the static shape freshly on arrival rather than relying on a dispatch-time latch. An arrival report may establish the singleton binding. Missing or incomplete reports, a held primary or target output, ambiguous primary designation, conflicting echoes, positive non-desktop or detached views (`currentKnown: true` with `current: null` or non-null `detachedCurrent`), multi-native or mismatched native rows, and multi-row former-primary rings still refuse. The native member transfer still uses `follow=false` and carries no native view authority.

- Amendment (User 2026-12-20, D5.2 static-secondary admission): Under host-owned `NativeSelectorScope::PrimaryOnly` with `nativeSticky: true`, when the incoming report proves a valid non-held primary output, `WindowFact.sticky: null` on a distinct valid non-held secondary output means the native user pin is unobservable on that static output rather than unreadable sticky. Core classifies such a window as not semantically sticky (unless OmniTiler retains semantic sticky intent for it), admitting and tiling it in the secondary's static workspace without recording or writing `sticky: false`; `SetSticky` and `ToggleSticky` continue to refuse with `StateUnknown` while the pin is unobservable. `sticky: true` remains sticky (for example intrinsic always-sticky surfaces), and `sticky: null` still holds fail-closed on the primary output, on held outputs, and whenever no valid primary is proved. Moving onto the primary or re-designating the output as primary re-classifies from freshly observed readable sticky facts before any workspace write.
- Amendment (User 2026-12-31): When the old primary becomes a static secondary with one used workspace and one empty trailing spare, remove the spare from its ring. The spare must have no windows, not be selected, and have no pending work or saved layout. This writes nothing to the host. Any other ring is kept as it is.
- Why: not recorded.
- Assumes / revisit if: all three modes remain valid across platforms; no new setting. Windows stored `shared` token remains unchanged.
- Status: active, 2026-10-24; amended 2026-12-04; static-secondary admission amended 2026-12-20; D5.2(e) clarified 2026-12-21; D5.2(g) clarified 2026-12-21, final wording ratified User 2026-12-22.
- Evidence: [workspace mode outcome](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/kde-world-v2-port.md#stage-7-workspace-modes-outcome-2026-10-28), [row-identity discriminator](../spec/reference-outcomes.md#shared-workspace-reply-identity); row identity approved 2026-11-06, external reference/native counterparts TBD.
- Amendment (User 2026-12-23): GNOME's `primary-only` mapping applies to native mode only. In GNOME tiler-owned mode, `sticky: null` on a non-primary output under a proved primary is admitted the same way. This includes moving or swapping a whole workspace: such windows move with it. Every other unknown sticky state still refuses (User 2026-12-30). Revisit if GNOME's "workspaces on primary display only" setting proves to conflict with tiler-owned mode; the alternative is asking users to turn it off.

### Separate-view labels
- Decision: Use `Displays have separate workspaces - own set per display` for per-output-local and `Displays have separate workspaces - swap across displays` for global-unique; `shared` remains `Workspaces span displays`. KDE adopts these labels; Windows distinct existing labels need no follow-up; macOS unchanged.
- Why: not recorded.
- Assumes / revisit if: Windows exposes both modes and adopts same labels then.
- Status: active, 2026-10-29
- Evidence: [Stage 7 workspace modes outcome](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/kde-world-v2-port.md#stage-7-workspace-modes-outcome-2026-10-28), [label approval](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/kde-world-v2-port.md#user-physical-checks-2026-10-28).

### Workspace scope persistence and hotplug
- Decision: Windows item 12 stores schema-v1 `core.workspace.mode` using per-output-local default, global-unique, shared; missing backfills local, invalid refuses. Settings has one three-choice selector. Apply saves immediately but running owner adopts only on restart and reports restart-required drift. Global-unique preserves scoped numbering and KDE visible-elsewhere swap rule, with no new addressing; a saved KDE `global-unique` mode does not fall back to per-output-local. Local/global-unique retain per-output history/rings; shared has one. Shared hotplug mirrors KDE without project displacement/return mapping; disconnected output history is discarded while shared history remains. Startup shared view uses first live output in stable key order, converges other output-bound domains and primes one history without recording startup. Whole-workspace migration refuses shared before writes or native settings mutation.
- Amendment (User 2026-12-28): In Shared mode, if every display is lost and a different one connects, it takes over the last shared workspace list and shown workspace. An old display that returns later joins the current list.
- Why: not recorded.
- Assumes / revisit if: primary/focused-output startup alternatives remain TBD; shared mode refuses whole-workspace migration before writes.
- Status: active, 2026-10-15
- Evidence: [scope policy](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-workspace-scope-policy.md), [hotplug](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-workspace-scope-hotplug.md).

### Workspace sends and floating state
- Decision: Sending intentional floats preserves floating state and size, destination tiles untouched, for follow/stay and numbered/relative sends. Same-output preserves exact frame without geometry write; explicit floating+fullscreen/maximized sends carry exact state and return to floating frame after leaving overlay. Sticky refuses. Automatic fixed-size float sends are slotless on every platform, with no admission opt-in, replacement capability or setting. Windows ordinary members born floating/fixed, maximized/fullscreen remain sendable with state preserved; separate-process Settings dialog is ordinary member, hides when workspace not shown, sends without tiling. Same-process owner/control, proof and generic owned-dialog fences remain.
- Why: Tier 1 Hyprland/i3/sway plus Tier 2 xmonad/qtile/awesome retain float against COSMIC fresh re-tile; COSMIC's alternative has no second Tier 1/2 support, so no setting.
- Assumes / revisit if: fullscreen carry is explicit-only; no unsolicited geometry/state writes. Native roundtrip/boundary acceptance remains pending.
- Status: active, 2026-10-30; platform opt-in removal approved 2026-11-12, implemented offline; native acceptance pending.
- Evidence: [floating transfer](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/d16-floating-transfer.md), [Windows sends](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-all-member-workspace-sends.md), [review R5](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md), [shared policy implementation](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-platform-switch-evidence.md#implementation-outcome).

### Workspace lifecycle, focus and history
- Decision: Closing or positively minimising the sole focused window retains the shown workspace without a focused client when no visible source window remains; workspace return restores remembered focus when verified. Showing occupied workspace without valid remembered focus chooses MRU eligible member, else first eligible by deterministic layout child order; empty/minimized-only retains no focus. Host-caused focus loss is not repaired. Directional focus without focused window uses existing topology and destination remembered tiled selection in all four directions to cross to an adjacent output, else no-op; it adds no current-workspace candidate, local-window, MRU/layout fallback or edge-nearest policy. A shown workspace may remain unfocused.
- Sole positive close or minimisation also retains source focused-output intent, including with another occupied output/workspace. No window on another display is activated. Hosts that declare `clearFocus` are asked to clear focus; other hosts aren't. (User 2026-12-29.) Readable survivors reflow independently of observed focus or activation eligibility. The bounded [close or minimisation correction](focus.md#automatic-focus-guards) is caused by that departure, not repair of unrelated host focus loss; native desktop/app foreground stays truthful. A visible source window, including a sticky window, can block clear even when it is ineligible for survivor focus.
- Why: not recorded.
- Assumes / revisit if: candidate eligibility and fullscreen gates unchanged; COSMIC directional outcome remains TBD; focus safety remains authoritative. Empty-workspace arrival across outputs (REQ-WS-04) is ratified as current core behavior (keep no-focus on empty arrival, User 2026-12-02, D8.3).
- Status: active, 2026-10-26; REQ-WS-04 empty arrival ratified 2026-12-02 (D8.3).
- Evidence: [reference discriminators](../spec/reference-outcomes.md#workspace-no-focus-discriminators), [directional focus](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/directional-focus-without-window.md).

### Workspace target insertion
- Decision: Returning workspace B inserts after remembered target anchor A; no before/after setting.
- Why: not recorded.
- Assumes / revisit if: target anchor semantics remain independent of destination migration insertion.
- Status: active, 2026-10-10
- Evidence: [R-WS-02 return-anchor discriminator](../spec/reference-outcomes/workspaces.md#r-ws-02-backfill-send-back-and-return-anchor-scrolling).

### Windows asynchronous arrival focus
- Decision: Windows remembers accepted asynchronous focus target's exact native identity and membership lifetime as in-flight, without blocking wait/timer/timeout. Foreground WinEvents clear on landing or another readable foreground superseding; target lifetime end, newer accepted setter and generation reset clear/replace. During later nonactivating switch, foreground change to exact in-flight identity is prior landing, not supersession; all others veto. Simultaneous user click on same target is indistinguishable and accepted as ours; unreadable identity never proves landing. Core chooses target; fullscreen/lifetime/at-most-once gates remain, no retry/replay.
- Why: not recorded.
- Assumes / revisit if: Replaces tentative queue-completion approach. Fixture bursts/native foreground/pager/genuine supersession were verified; physical acceptance remains distinct.
- Status: active, 2026-10-26
- Evidence: [arrival convergence](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/workspace-arrival-focus-convergence.md).

### Windows nonactivating focus application and rejection
- Decision: Remembered-focus view application uses full foreground-identity bracketing, including exact in-flight landing, and same-pass hidden foreground facts; retain existing scope/lifetime/safety/at-most-once gates. Command rejection/catchup-required refusal originally services owed observation-only catchup same turn without queue/replay; from v4 rejection needs no catchup because rejecting reply incorporates observation.
- Why: not recorded.
- Assumes / revisit if: no command queuing/replay; no change to focus safety.
- Status: active, 2026-10-26
- Evidence: [focus restore](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-workspace-focus-restore.md#alternative-native-mechanism-2026-10-25), [reply behavior](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-directional-focus-startup.md#evidence-and-decisions).

### KDE workspace tiling default adoption
- Decision: KDE tray writes only `defaultTiled` and requests KWin reconfigure; only running-KWin reread/snapshot confirms. Per-workspace overrides are session-only and reset on script reload; shared mode toggles backing workspace across displays. KGlobalAccel workspace-tiling action invoked by tray does not confirm application. No per-workspace history persists.
- Why: not recorded.
- Assumes / revisit if: persistence remains only for saved default, not override/history.
- Status: active, 2026-10-10
- Evidence: [workspace tiling](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-workspace-tiling.md).

### Per-workspace tiling, floating and bindings
- Decision: Tiled/floating mode is session-local per managed workspace; startup seeds saved default true, live default changes affect subsequently created workspaces only, overrides reset at owner restart, no binding for default itself. Floating preserves native frame, membership and hide/reveal while disabling domain tiling/navigation/group underlay/drop preview; active border is independent. Retile releases Engine domain without writes, then clean/tolerance-valid recursive fit or sequential long-edge seed, no center inference; preserve exact-lifetime float intent and cancel stale gesture effects on mode flip.
- Floating-mode occupants, including minimized occupants, publish `floating:true` with empty `float_origin`. This is scope classification, not per-window float intent or write authority; existing minimized holds remain. Full conversion into retained per-window floats is not selected.
- Why: removes the "not tiled but not floating" classification and aligns the W1 float union with COSMIC's workspace-floating conversion without adding per-window intent.
- Assumes / revisit if: COSMIC matches for unpinned workspaces; pinned/persistent workspaces are future scope grouped with shared restart store. Intentional float/sticky and maximize/fullscreen exceptions unchanged.
- Status: active, 2026-10-10
- Evidence: [workspace decisions](../spec/functional-spec.md#workspaces), [classification discriminator](../spec/reference-outcomes.md#workspace-floating-classification-diagnostic); classification approved 2026-11-06. Exact native/reference diagnostic counterparts remain TBD.

### Workspace selection keys
- Decision: Meta/Win+1..9 selects an existing workspace without creation; 0 reuses or creates trailing empty. Register US shifted aliases (`Meta+!` through `Meta+)`, and Win equivalents, alongside digit sends while preserving foreign shortcut records.
- Why: not recorded.
- Assumes / revisit if: shortcut registration does not establish physical delivery.
- Status: active, 2026-10-16
- Evidence: [follow/stay](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-workspace-send-follow-stay.md).

### Workspace send follow settlement
- Decision: Send follows by default; bindable send-and-stay counterpart is unbound. Relative sends resolve once against scoped ordinal ring before transfer. Exact follow needs fresh mover-absent-source/present-target proof, then switch-before-focus; unrelated async geometry/layout settling does not gate confirmed follow. KWin geometry and membership are non-atomic; setter returns and signal delivery alone are not proof. Cross-output follow-send and same-output follow-send take the same frozen selection binding as an ordinary explicit selection. Window membership settles the transfer independently; the binding owns destination visibility and focus through the existing selection completion. No follow-specific predicate or second completion path. The one retained request carries frozen [`afterShown` dependencies](../porting/world-contract.md#one-retained-focus-request) and waits until the destination is shown. Superseding focus does not cancel unrelated member/visibility obligations. Existing refusal and safety fences are unchanged.
- Shared-roster slot compaction can authorize a separate native membership write for a surviving occupant without sending it to another logical workspace. Follow still requires exact arrival. The guarantee is final visibility and focus, not uninterrupted visibility; no dual-membership bridge or bypass of arrival proof.
- Why: not recorded.
- Assumes / revisit if: stale, ambiguous, missing, no-op, wrong-target, owner, scope and hook failures do not follow; no retry/replay. Partial successes are reported honestly; rapid-use preference authorizes no ignored errors, retries, queue resets or uncertain-recovery change.
- Status: active, 2026-10-16; retained-focus delivery amendment approved 2026-11-11. Native acceptance remains platform-specific.
- Evidence: [follow/stay](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-workspace-send-follow-stay.md), [floating transfer](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/d16-floating-transfer.md), [retained-focus design](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/retained-focus-requests.md).

### Workspace history and scoped rings
- Decision: Local/global-unique keep per-output history/rings; shared keeps one. Accepted logical workspace changes update the scoped Previous toggle at command execution, without waiting for native application. Previous is a stable-ID two-view toggle, not MRU; it uses the logical current and previous left by preceding commands. Keep observed history separately: record every successful observed workspace change regardless of producer, not same-workspace activation or merely focusing another output. Own arrival or confirmation updates observed history without recording the same change again in the logical toggle. On proved external selection or genuine refusal of the latest selection, discard unconfirmed logical history and reconcile the affected toggle from observed history before the next command; ambiguity and holds do not roll it back. Surviving empty IDs remain valid, removed/unassigned/out-of-scope IDs clear with no ordinal reinterpretation/recreation. Ring is every existing scoped workspace including trailing empty and >9; first/last wrap; selection does not create. Reconnect selection never restores history; hotplug observations record normally; disconnect discards that output history and output identity is session-local.
- Shared-roster padding is outside durable rings and history. The KDE shared pager's [Next/Append edge](#dynamic-workspace-lifecycle-and-kde-pager-backing) does not change relative navigation on independent rosters.
- Why: not recorded.
- Assumes / revisit if: G-04 deliberately keeps per-output history rather than majority global-history models; COSMIC has no history verb. No setting for stable-ID retention or hotplug rules.
- Status: active, 2026-10-10; amended 2026-12-13; execution-time Previous ratified 2026-12-14.
- Evidence: [workspace history](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-workspace-history-ring.md).

### Workspace history shortcut mappings
- Decision: Previous-view is Meta+Ctrl+Tab on KDE / Win+Ctrl+Tab on Windows. Previous/next workspace use Meta/Win+Ctrl+arrows and Meta/Win+Ctrl+H/J/K/L: left/up previous, right/down next. Authentic takes over KDE stock KWin arrow actions and Windows Win+Ctrl+Left/Right; Compatible disables conflicting arrow forms, while letter forms remain. History is the source policy above, not MRU traversal.
- Why: not recorded.
- Assumes / revisit if: Windows native holder mapping is general knowledge and unverified in repository; physical/preset OS journeys remain pending.
- Status: active, 2026-10-10
- Evidence: [workspace history](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-workspace-history-ring.md).

### Workspace send shortcut mappings
- Decision: Numbered follow uses Meta/Win+Shift+digits. Relative send-and-follow uses Meta/Win+Ctrl+Shift+arrows and +H/J/K/L. Numbered and relative send-and-stay are bindable, unbound by default. KDE Authentic clears stock `Window One Desktop Down/Up/to the Left/to the Right` arrow holders; Compatible disables our arrows; letters remain. Windows Shift-arrow ownership is unknown. Windows movement/send repeats while modifiers held; toggles remain one action per press.
- Why: not recorded.
- Assumes / revisit if: Windows output-send held repeat uses original modifier/Shift polarity; exact stay Shift distinction remains only as currently approved. Physical containment remains pending.
- Status: active, 2026-10-14
- Evidence: [send follow/stay](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-workspace-send-follow-stay.md), [held-key discriminator](../spec/reference-outcomes.md#windows-output-send-held-key-discriminator).

### Workspace migration D1: bindings and scope
- Decision: Four directional active-workspace migration actions are bindable and unbound by default, follow-only; presets keep them empty and claim no foreign conflict. Strictly require `options.perOutputVirtualDesktops === true` and local/global-unique scope. Shared, false, or unreadable capability refuses with reason before any write; never mutate native settings.
- Why: not recorded.
- Assumes / revisit if: no capability fallback is selected.
- Status: active, 2026-10-08
- Evidence: [REQ-WS-12](../spec/functional-spec.md#workspaces).

### Workspace migration D2-D3: target selection
- Decision: Migrate only active workspace. Candidate output needs reciprocal edge-touch and positive overlap across full output rectangles; no output wrap. Unreadable topology refuses; no candidate is a no-op. Select largest shared edge, then ascending left/top tie-break, preserving stable output identity for equal positions.
- Why: not recorded.
- Assumes / revisit if: panel/work-area gaps do not affect adjacency; reference/native unsupported outcomes remain TBD.
- Status: active, 2026-10-09
- Evidence: [output selection](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/position-based-output-selection.md).

### Workspace migration D5: source refill
- Decision: Setting defaults to `last-remaining-workspace`, alternative `most-recently-used-workspace`; KDE `migrationSourceRefill`, Windows `core.migration_source_refill` schema-v1 missing defaults to last-remaining, no migration. Apply affects later migrations. MRU uses per-output history; snapshot previous stable ID before map mutation, eligible only if live, still assigned to source remaining ring and not migrated. Surviving empties qualify; missing/removed/migrated/out-of-scope falls back to last remaining. In both modes preserve a still-scoped live source current. Empty migration remains allowed and retains its backing ID except on the [shared-roster slot route](#common-v4-per-output-workspaces).
- User decision (2026-11-20): in supported v4, a retained paired source-refill view names its migration through required nullable `TransferTarget.parent`. Consumers match it to the migration's opaque `op`, never infer a parent from token spelling, and gate paired refill on migration arrival. An unparented view has no migration relation. The native-free binding in D6 is unchanged.
- User decision (2026-11-20): keep the eight active fixture updates for the explicit parent, leave frozen fixtures unchanged, and defer replacing the Windows `-refill` convention to the [typed Windows cutover](../backlog.md). See the [F3 evidence](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/pre-kde-external-review-fixes.md#deferred-and-unchanged).
- Why: not recorded.
- Assumes / revisit if: native lifecycle timing remains user testing.
- Status: active, 2026-10-10
- Evidence: [migration settings](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/reference-comparison-implementation.md), [Windows migration](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-workspace-output-migration.md).

### Workspace migration D6: focus settlement
- Decision: Retain moved active client only after all member arrivals and both view changes verify. Empty/sticky-active migration uses native output switching without fabricated client activation; minimized clients are not unminimized or explicitly focused. Native-free workspace migration takes one frozen selection binding covering both outputs. Member arrival settles membership; the binding owns target and source-refill visibility and focus through the existing selection completion, and the refill child is removed. Empty migration uses the zero-member completion rule. Native-owned migration keeps its native proof.
- Why: not recorded.
- Assumes / revisit if: no focus before verified arrival/view settlement.
- Status: active, 2026-10-08
- Evidence: [migration contract](../spec/functional-spec.md#workspaces).

### Workspace migration D7: floats and sticky windows
- Decision: Carry workspace-bound intentional/automatic floats with class and origin preserved via native output remap. Sticky all-desktop windows remain on source output, belong to output, and are not migration members.
- User decision (2026-11-20): retained migration membership controls a carried member's `member_auth` at its destination independently of `frame_auth`. A carried float keeps untouched frame authority; a minimized member keeps its frame hold. Require controlled row membership with no membership hold before native output or membership writes. Already-homed live readback may prove arrival without a setter; an unhomed unauthorized member still blocks migration arrival and dependent view changes.
- Why: not recorded.
- Assumes / revisit if: native carry acceptance remains pending; sticky is not converted to a workspace member.
- Status: active, 2026-10-09
- Evidence: [overlay carry](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/migration-overlay-carry.md).

### Workspace migration D8: overlays
- Decision: Carry fullscreen and maximized members, matching Hyprland/sway/i3/niri/COSMIC and native KWin send-to-output. Do not refuse moved members or affected views; issue only native move, no extra size/position/focus writes while fullscreen. Explicit user move, including moving game from wrong output, is not unwanted interference.
- Why: not recorded.
- Assumes / revisit if: physical carry/re-fit/focus checks remain pending.
- Status: active, 2026-10-10
- Evidence: [overlay carry](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/migration-overlay-carry.md), [Windows migration](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-workspace-output-migration.md).

### Workspace migration D9: history and automatic return
- Decision: Clear previous IDs leaving source scope; discard disconnected-output history and never consult/restore it on reconnect. Remove only explicitly moved ID from automatic hotplug-return associations; migrated IDs lose automatic return.
- Why: not recorded.
- Assumes / revisit if: reconnect selection policy remains unchanged; hotplug-driven observed changes still enter ordinary history.
- Status: active, 2026-10-08
- Evidence: [REQ-WS-12](../spec/functional-spec.md#workspaces).

### Common v4 per-output workspaces
- Decision: Per-output rings use stable logical workspace identities and preserve survivor order on prune. Migration inserts the moved logical workspace after destination current, preserving its ID, contents, layout, tiling mode and remembered focus; native backing is resolved separately. On the shared-roster slot route, migration reuses the assigned existing slot when present rather than requiring fresh backing. Relocating an existing occupant requires explicit core authority for that window; unreadable occupancy or refusal must not relabel the slot or release the source without proof. Independent-roster backing rules are unchanged.
- Decision: Reuse an existing empty final spare: showing/selecting it creates no additional spare. Occupying it supplies the next spare through ordinary lifecycle.
- Why: One common per-output model replaces the aligned-grid special cases.
- Assumes / revisit if: Native backing and physical delivery still require their own evidence; shared mode retains its shared ring.
- Status: active, 2026-11-08.
- Evidence: `world_commands.rs` migration/selection, `workspace_scope.rs::resolve_trailing`, `workspace.rs::plan_trailing`; [selection regressions](../../crates/tiler-core/src/world_selection_await_tests.rs), [workspace policy tests](../../crates/tiler-core/tests/workspace_scope.rs).

### Append to the adjacent spare
- Decision: Send-and-follow to the adjacent final empty spare is a no-op for both Append (`send-numbered` index 0) and an explicit digit resolving to that spare when the mover is provably the sole ordinary member of its penultimate local workspace. Do not change membership, view, focus, or backing. The guard is purely local, even if a sibling output protects the source's native backing. Known sticky windows do not count as ordinary members; held or otherwise unreadable occupancy that could affect the local proof leaves normal send behavior and safety gates in force. A workspace in between or a second ordinary member permits the send. Send-and-stay moves normally and keeps the source view for both targets, unlike COSMIC `epoch-1.11.0`, which refuses both numbered and last-workspace stay in this case. Relative next remains REQ-WS-14; no COSMIC relative fallback is imported.
- Why: Following into the adjacent spare can simply replace the sole member's source workspace, creating unnecessary workspace and pager churn. Staying leaves the vacated source visible, so the move has a distinct result.
- Generalised alternative: Suppress follow only when the move would actually replace the source workspace; otherwise send normally.
- Status: active for 0.1, User 2026-12-05 (tentative since User 2026-11-20); the generalised alternative is a post-0.1 review ([backlog](../backlog.md)).
- Evidence: [R-WS-03](../spec/reference-outcomes/workspaces.md#r-ws-03-trailing-empty-shortcut), including COSMIC `epoch-1.11.0` sources and the nonadjacent and two-member controls; no native run recorded for the amended behavior.

### Dynamic workspace lifecycle and KDE pager backing
- Decision: Prune ordinary empty, unshown logical rows, including leading and middle empties; retain the trailing real spare and never prune displaced or held units. On KDE, keep an empty workspace while removing it would renumber a workspace that is a pinned window's home. Remove it once that no longer applies. (User 2026-12-31; may be reassessed). Occupying the spare supplies the next spare; give each KDE trailing spare native backing immediately. There is no platform-independent native minimum. Independent native rosters keep their current per-output bindings and lifecycle, including equal logical lengths where `equalCount` is declared; no occupant relocation to compact gaps.
- Shared-roster slot decision: Only for `per-output-local` and `global-unique` on a host-owned shared native roster with an independently writable per-output selector, native slot k backs real row k on each output. Target native count is the maximum of the host floor and the longest real ring, within the host cap. Shorter outputs expose tail padding projections, not durable workspaces or owners of layout, history, occupancy or an extra spare. Here `equalCount` means equal pager projection lengths only. On KDE, Next from the last real row reaches and materializes the next padding position when present; Append targets the last real spare. See [idle selection](#idle-external-native-selection) for pager and other native selection.
- Slot lifecycle: At the same count, keep every native ID and order unchanged with zero roster writes. To grow, append only the deficit. To shrink, keep an order-preserving subsequence and remove only surplus proven evacuated and switched away from; fenced surplus is held, not success. No native list reorders for compaction. Core alone authorizes the exact membership changes and native operations under the [slot plan contract](../porting/world-contract.md#shared-native-roster-slot-plans).
- Native safety: Never delete a KDE desktop while it has non-sticky occupants on any output or any output shows it. On-all-desktops windows do not count as native occupants, but a managed sticky window's retained home still protects backing; non-sticky subset membership occupies every listed desktop. Preserve the host floor (two on KDE), pin and readability guards. Unmanaged, unreadable, ambiguous, held, in-flight or rules/pins conflicts fence the affected segment, as do minimized/overlay occupants without authority. A managed, proven unchanged sibling occupant is not a fence.
- Why: Keep each pager consistent with core's logical order without treating a desktop needed on one output as a logical workspace on every output.
- Status: shared-roster slots approved, User 2026-11-21; supersedes the 2026-11-11 identity-coupled padding and joint retirement rule on this route only. Implementation and native acceptance pending.
- Evidence: [earlier lifecycle](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/kde-dynamic-workspaces.md); [proposed slot outcomes](../spec/reference-outcomes/workspaces.md#shared-native-roster-slot-discriminators).

### Output disconnection
<a id="kde-common-model-output-disconnection"></a>
<a id="kde-aligned-output-disconnection"></a>
- Decision: The window in use never ends up focused but hidden. On every host, when a display disconnects and its focused window survives, the workspace holding it is shown on a remaining display, and that window keeps focus and stays visible. If the user is working on a remaining display, that display's view and focus do not change. Displaced layouts stay in separate workspaces and are never merged into a remaining layout. Exception: when GNOME keeps workspaces only on the primary display, GNOME moves a disconnected secondary display's windows into the primary's visible workspace. OmniTiler follows that, and doesn't restore the secondary display's earlier layout when it returns. Commandless policy views bind as focusless selections under their existing `op-dpv-*` parent, with no invented `cmdSeq` or focus effect, and retire through the common completion; native focus stays untouched. Windows rehomed off the disconnected output are never fresh admissions: no automatic-admission focus effect fires and native focus stays untouched, including when they join an existing survivor workspace.
- Why: The window in use must never end up focused but hidden. i3 and sway switch the remaining display's view to show it, and of the four T1 tilers only Hyprland leaves the focused window hidden. On the remaining display's view T1 splits 2-2: i3 and sway switch, Hyprland and COSMIC keep it (source reading, not live runs).
- Assumes / revisit if: Focus continuity deliberately keeps the window in use visible; selection among multiple survivors follows the reconnect rule.
- Status: active, User 2026-12-24; implemented offline; live KDE proof outstanding.
- Evidence: [physical reconnect/rehome](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-phase2-kde-physical-reconnect.md#disconnect-rehomed-members-are-not-admissions); earlier 2026-10-18 no-merge/return decision (hotplug origin retention and live probe remained open in the retired [workspace record](https://github.com/beefsack/OmniTiler/blob/480a473e11fd9e0bf66c8d0a0852b6b76def0f0b/docs/changes/kde-aligned-output-workspaces.md)); `world_model.rs` `take_admission_focus`, regression `disconnect_rehomed_members_mint_no_admission_focus`; [R-OUT-06](../spec/reference-outcomes/multi-output.md#r-out-06-disconnect-and-reconnect-an-occupied-output).

### Output reconnection
<a id="kde-common-model-output-reconnection"></a>
<a id="kde-aligned-output-reconnection"></a>
- Decision: On every host, when a display returns its workspaces go back to it automatically with their then-current contents. A window the user explicitly moved while it was away stays where they put it. No snapshot is restored and individually moved windows are not pulled back. Across overlapping displacement chains, original physical affinity is independent of the current host; an intermediary's return does not reclaim another origin's units. Choose among multiple survivors by nearest disconnect-time geometry, falling back to current primary then output order; never use post-disconnect frame geometry. The returning display shows its returning active workspace, or the one holding the focused window if that is among those returning, with focus retained; remaining displays keep their views and focus without focus stealing. When the workspace a remaining display was switched to at disconnect goes home on return, that display shows again the workspace it showed most recently before it last switched to that workspace, provided the workspace is still on it; if the user switched the display while it was away, their latest switch stands instead, and if that earlier workspace no longer exists or is no longer on the display, it falls back to its first workspace (ring head). If the user switched between several returning workspaces while away, the remembered one is also going home, so the display shows its first workspace instead of the one from before the disconnect. Only the remaining display's view changes: no focus effect, no invented command and no focus stealing, and the returning display's own view is unchanged by this restore. Commandless return-policy views use the same focusless binding under their existing `op-dpv-*` parent, without an invented `cmdSeq` or focus effect, and retire through the common completion with native focus untouched.
- Same-index reconnect (TD2): displaced units stay separate from the surviving display's same-index units and get their then-current contents back on return. Physical KDE RC proof remains required.
- Why: Three of the four T1 tilers (sway, Hyprland, COSMIC) return workspaces to a reconnected display; i3 does not. Of the three that return workspaces, Hyprland v0.57.2 never switched the remaining display's view at disconnect, COSMIC epoch-1.11.0 switched it only if the workspace it was showing was empty, and sway 1.12 shows the workspace most recently focused there; unplugging and replugging leaves the remaining display as it was (source reading, not live runs).
- Assumes / revisit if: Reconnect restores a remaining display's pre-displacement view from the same observed per-output history the previous-workspace toggle reads, so ordinary history and the restore agree; observed hotplug changes enter ordinary history. Spatial proximity is a deliberate COSMIC/six-reference deviation, discriminating only with 3+ outputs. No restart-persistent mapping or return guarantee. Reclaim still needs a readable panel identity (existing hold, unchanged).
- Status: active, User 2026-12-24; implemented offline; live KDE proof outstanding.
- Evidence: [physical reconnect/rehome](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-phase2-kde-physical-reconnect.md), [discriminator](../spec/reference-outcomes.md#kde-dual-output-admission-and-workspace-scope-discriminators).

### Windows owner, workspace storage and recovery
- Decision: Use one normal single per-user/session owner executable with standalone stop/restore. Persist `core.workspace.default_tiled` in schema-v1 Windows settings; older files backfill true. Tray changes only the saved field and settings polling confirms runtime adoption. The window-lifetime membership property is inert and distrusted.
- Recovery ledger (User 2026-12-18): v5 retains the min/max show state without geometry and records `hide_uncertain` before posting an asynchronous hide; it reads v1-v4, and older readers refuse v5.
- Recovery (User 2026-12-18): Stop and crash recovery finish the other claims and retain a still-visible marked claim for `restore` or the next owner, without a long-lived watcher. A replacement owner can adopt only verified still-visible marked residue under the same lease, before window admission. Existing window events let that owner reveal or retire the exact claim.
- Why (User 2026-12-18): an accepted asynchronous hide can arrive after its visibility poll or after owner exit; observing a visible window alone does not release a marked claim.
- Assumes / revisit if: multi-output remains separate; physical feel and other output/DPI arrangements remain user-owned.
- Status: active, 2026-10-02; amended User 2026-12-18.
- Evidence: [workspace tiling](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-workspace-tiling.md).

### Windows hidden-workspace presentation
- Decision: Managed workspaces use public `SW_HIDE`, nonactivating reveal, and a simple same-executable watcher. Keep `SW_HIDE` for 0.1; investigate only trivial configurability such as off-screen parking after 0.1. Switch-versus-pull remains open.
- Why: not recorded.
- Assumes / revisit if: the user is wary of complexity; add no machinery beyond the recorded simple watcher.
- Status: active, 2026-10-17
- Evidence: [Alt+Tab research](../research/windows-port/alt-tab-hidden-workspaces.md).

### Shell switcher scope
- Decision: REQ-WS-07 is NORMATIVE only as a scope deferral beyond 0.1, decided under the standing Tier 1 alignment rule (User 2026-11-13). Preserve User 2026-10-17 keep-SW_HIDE-for-0.1 and KDE's native TabBox ownership; no product listing override or switch-versus-pull activation policy is selected or added.
- Why: earlier hidden-presentation choice and post-0.1 triage already govern. COSMIC supplies external shell shortcuts plus compositor activation; Hyprland/i3/sway expose lists/activation protocols but no built-in Alt+Tab UI. Protocol availability is not a majority for a shell filter or an OmniTiler hidden-window representation.
- Assumes / revisit if: revisit after 0.1 with actual native switcher evidence and the existing complexity constraint. Future inclusion, activation and macOS shell behavior remain TBD; no native acceptance follows from deferral.
- Status: active scope deferral; latest-release compositor/default-binding evidence rechecked 2026-11-14, no runtime change.
- Evidence: [R-WS-07](../spec/reference-outcomes/workspaces.md#r-ws-07-shell-switcher-listing), [batches 4-8](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/c9-product-evidence.md#requirement-batches-4-8-absent-verbs-and-scope-2026-11-14).

### Windows workspace focus and command boundary
- Decision: Workspace focus uses exact foreground readback without `AttachThreadInput`; Terminal is ordinary. Per the 2026-12-02 [anti-cheat mechanism limits](gaming.md#anti-cheat-mechanism-limits) (D4.1), eliminate or strictly retry-gate `prime_foreground_key(0xE8)` so ordinary focus switches emit zero `SendInput` (keeping `vkE8` strictly for Start-menu release masking on consumed bound `Win` chords). CLI exposes `workspace --select N` / `workspace --send N`, opt-in `--scope-exe` / `--scope-host-child` proof fences, and exact-owner automation send; dispatch acknowledgement is not effect proof.
- Why: eliminates unsolicited synthetic input during ordinary focus switches while preserving reliable focus readback.
- Assumes / revisit if: physical feel and output/DPI arrangements remain user-owned; revisit only if `SetForegroundWindow` demonstrably fails on real Windows 11 desktops without a narrow fallback.
- Status: active, 2026-10-26; `0xE8` focus-priming narrowed 2026-12-02 (D4.1).
- Evidence: [focus startup](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-directional-focus-startup.md#physical-acceptance-2026-10-26), [workspace tiling](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-workspace-tiling.md).

### Reveal hidden windows on stop
- Decision: wherever OmniTiler owns the workspaces, stopping (quit, disable, mode off, or losing the authority that can show them) reveals every window it hid. On GNOME they gather on the current native workspace.
- Why: a hidden window with nothing left to show it is lost to the user ([Resilience](../principles.md#resilience)).
- Rejected: keeping windows hidden for a later owner; spreading them over native GNOME workspaces.
- Assumes / revisit if: a lock flash is acceptable; a crash of the owner is covered by each host's recovery.
- Status: active, User 2026-12-23. Windows already does this ([recovery](#windows-owner-workspace-storage-and-recovery), [window state](window-state.md)).
