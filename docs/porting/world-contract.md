# World contract (v4)

Status: normative supported report/command v4 contract across `tiler-core`, `tiler-protocol`, `tiler-broker`, KDE, Windows, and macOS, with GNOME 48+ Wayland planned for Wave 3; see [migration and platform decisions](../decisions/contract.md#contract-authority-and-v4-migration) and [backlog](../backlog.md).
v4 is the implemented v3 wire plus the approved deltas below, nothing else.

## Contract authority rule

Current amended v4 is authoritative now for all supported consumers (`tiler-core`, `tiler-protocol`, `tiler-broker`, KDE, Windows, macOS, and planned GNOME). There are no dual message shapes, compatibility shims, or old-v4 fallbacks: unsupported `v:3` messages and frozen `v:4` reports missing required fields such as `propertyAttempts` refuse on supported routes. Frozen `test-fixtures/world-wire/v4`, `test-fixtures/stage5`, `test-fixtures/stage5-v4`, and `test-fixtures/kde-v4` (and historical [world-contract-v3.md](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/porting/world-contract-v3.md)) are historical only.
See the [authority decision](../decisions/contract.md#contract-authority-and-v4-migration).

## Per-host applicability

Rules link [handshake](#handshake-and-lifetime), [report fields](#worldreport), [results](#commands-and-results), and [apply/recovery](#freshness-and-recovery).

| Route / host | Producer | Actuator | Results and retry | Capability and evidence |
| --- | --- | --- | --- | --- |
| Shared v4 baseline | Bound handshake with capabilities (`sharedNativeRoster` and `nativeDynamicRoster` required on wire), revisioned settings, fresh correlated observations; screen/window inventory and completeness, `closed` as positive evidence, `foregroundKnown`, unified `propertyAttempts` (empty when none), separate focus feedback and creation proof | Apply only latest eligible desired state within authority, subject/lifetime, generation and freshness fences; report exact attempts or real no-calls and independent readbacks; never choose substitute targets | Queue ACK is filing only; disposition is separate from world. Retry by the route's identity; capture incorporation does not imply native apply or command execution | Capabilities, not port names, choose selector/roster, above, native sticky, warp and unavailable-fact behavior; no unsupported setters |
| KDE / Linux broker | V4 envelope `v,adapter,gen,source,sourceSeq,nativeInvalid,report`; outer envelope alone carries `v`, `report` holds unversioned capture facts, and `tiler-broker` constructs the v4 standalone report with correlation, clock and sequences | Apply only eligible bound capture; renderer projection confers no setter authority | Exact remembered source bytes replay before drain; requester-only Take, Wait is wakeup; retry unremembered rejection with a fresh source | Implemented offline + scoped fixture legs; shared native roster, capability-gated selector, no KDE warp; physical risk-based battery pending ([backlog](../backlog.md)) |
| GNOME / Linux broker (Wave 3) | GNOME 48+ Wayland extension via shared `tiler-broker` (`--host gnome`) with optional `inlineCommands` on `DescribeWorld`; declares `FactName::ProcessId` in `unavailableFacts` | 50+ with `per-display-workspaces`: tiler-owned per-output with `windowSuppression` and mapped-inhibition hiding; otherwise native Mutter workspaces (`all-outputs` or `primary-only`; `nativeDynamicRoster` reflects `dynamic-workspaces` per [GN4](../decisions/gnome.md#gnome-workspace-strategy-01-vs-post-01)), live-anchored `St.Widget` overlays, `nonOverlayPager: true`; Amendment (User 2026-12-24) | Same broker replay/wakeup contract plus [same-owner lock-screen suspend and verified resume](#gnome-lock-lifecycle) | Planned Wave 3 ([GNOME decisions](../decisions/gnome.md)) |
| Typed shared route | Same facts and bound connection using typed values; caller-owned ordered commands; no wire stamps manufactured for JSON | Prepared typed publication and explicit incorporation; same outbound semantics, independent latest-only apply fence | Typed report-only replay with no new command execution; returned per-sequence outcomes, caller owns issuer delivery | Shared implementation proved offline |
| macOS | Typed in-process route (`tiler-macos`) with bound handshake, revisioned settings, AX/CG observations, and `detachedFullscreenView: true` (`sharedNativeRoster: false`, `maximize: false`) | SIP-on Native Spaces (targeted Dock swipe `os_major >= 27` + MC AX fallback), composed maximize, active border; passive drag and group underlay in Wave 2D | Preserve per-issuer outcomes and in-flight evidence. The v4 pager carries unhomed detached slots for explicit selection. | Adapter landed on `main` (offline + signed fixture legs); signed acceptance of unhomed detached indicator selection, Wave 0/2D fixes, and physical risk-based battery pending ([macOS notes](macos-port-notes.md)) |
| Windows | Typed in-process route (`tiler-windows`) with bound handshake, revisioned settings and source-first reports; retained warp declared (`warp: true`, `sharedNativeRoster: false`) | Tiler-owned `SW_HIDE` workspaces + crash ledger, dedicated input/render threads, `SWP_ASYNCWINDOWPOS` moves (Wave 2C), exact-once `SetCursorPos` warp lane | Preserve per-issuer outcomes and in-flight evidence | Adapter landed on `main` (offline + unit/live legs); Wave 0/2C fixes and physical risk-based battery pending ([Windows notes](windows-port-notes.md)) |

<a id="approved-not-yet-implemented-v4"></a>

## Approved v4 deltas

| Delta | Rule location | Authority |
| --- | --- | --- |
| Raw facts; core classification and intent | [Facts](#report-facts), [intent](#opaque-intent-storage) | [Facts](../decisions/contract.md#facts-versus-classification), [classification](../decisions/engine.md#classification-and-convergence-ownership), [intent](../decisions/contract.md#intent-ownership-and-persistence) |
| Capability handshake, lifetime and settings | [Handshake](#handshake-and-lifetime), [settings](#revisioned-settings) | [Split](../decisions/contract.md#host-capabilities-and-settings), [R12/R13 detail](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-103-122) |
| Primary output, scale, physical identity | [Screens](#screenreport) | [Primary](../decisions/contract.md#primary-output), [R10](../decisions/contract.md#size-units-and-scaling-r10), [R11](../decisions/contract.md#output-identity-r11) |
| Shared policy; unconditional fullscreen suspension | [Ownership](#ownership-and-g4-exceptions), [presentation](#presentation-and-renderer-input) | [R5](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-132-158), [suspension](../decisions/world-rendering.md#focused-fullscreen-presentation-suspension) |
| Typed vocabulary and reduced/promoted commands | [Types](#wire-conventions-and-bounds), [commands](#commands-and-results), [attempts](#raw-attempts-and-settlement) | [R6](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-159-186), [send source](../decisions/contract.md#send-source-fallback) |
| Rejected command in accepted reply; narrow diagnostics | [Results](#commandresult-and-diagnostics) | [Result](../decisions/contract.md#command-outcome-in-reply), [R13](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-103-122) |
| Recoverable native writes; independent suppression | [Recovery](#freshness-and-recovery), [visibility](#visibility-and-focus-ordering) | [R12](../decisions/contract.md#native-writes-difficult-to-undo-r12), [visibility](../decisions/windows.md#state-centric-v4-visibility) |
| Fullscreen/sticky world commands | [State](#window-state-policy) | [R14](../decisions/contract.md#window-state-commands-r14), [Windows baseline](../changes/windows-fullscreen-exit-baseline.md) |
| Native backing and consolidated references | [Native facts](#native-observation), [attempts](#raw-attempts-and-settlement) | [R19](../decisions/layout-and-admission.md#native-workspace-adoption-and-r19), [G1 reconciliation](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-migration.md#b-reconciliations-and-open-points) |
| Named decorations, shared revision, anchored border | [Presentation](#presentation-and-renderer-input) | [Decorations](../decisions/contract.md#decorations), [R20](../decisions/contract.md#anchored-border-r20) |
| Exact conformance and shared scripting verbs | [Conformance](#conformance), [commands](#commands-and-results) | [Testing](../principles.md#testing), [R18](../decisions/contract.md#scripting-command-surface-r18) |
| One retained focus request | [Foreground](#worldreport), [focus request](#one-retained-focus-request) | [Approved design](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/retained-focus-requests.md) |

- The pre-release v4 close-focus amendment is an in-place breaking change:
  `foregroundKnown` and required nullable `focusRequest` are present, with
  no version bump or dual-shape fallback. Core, codecs, fixtures, and KDE's
  strict reply reader implement the amended shape offline; deferred macOS and
  Windows ports adopt it on their native rebuilds. The amended shape carries no
  `closeFocus` and no `Focus` effects. A matching component set is required for
  execution; offline conformance is not native acceptance.
- The pre-release shared-roster amendment also keeps version 4 and requires
  `sharedNativeRoster` on every handshake, without a missing-key default or
  dual-shape fallback. Current connection conformance uses
  `test-fixtures/world-wire/v4-active`; unchanged vectors reference the frozen
  `v4` family. Historical handshakes remain unchanged and explicitly reject the
  amended strict shape. Genuine current production-route recordings use
  `test-fixtures/stage5-v4-active` and `test-fixtures/kde-v4-active`; existing
  `stage5` and `stage5-v4` recordings remain historical.
- The pre-release retained `dragPreview` and command-result amendment
  ([Q1=B](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/retained-command-result.md#user-decisions-2026-11-15))
  also keeps version 4 with no alias or dual shape: `WorldReplyV4` carries the
  required nullable retained identity-bound `dragPreview` (`DragPreviewV4`)
  lane and removes `result` (and `CommandResult::DragPreview` is removed from
  `CommandResult`). Per-command outcomes originate in the issuing
  `TransitionResult.dispositions` (`Vec<BatchDisposition>`, covering the
  normalized inline entry and queued commands in order). The broker delivers
  queued outcomes via requester-only `TakeCommandResult`
  (`MAX_SETTLED_RESULTS = 1024`) and [inline batch outcomes](#linux-broker-inline-command-batches)
  in the originating capture reply.
  Offline conformance is not native acceptance.
- Amendment (User 2027-01-01): the pre-release active display setting rename is
  an in-place breaking change with no version bump or alias. Display selection
  behaviour is unchanged.
- Amendment (User 2026-12-24): the GNOME tiler-owned additions to this
  contract are not yet implemented.

## Ownership and G4 exceptions

- One `WorldEngine` owns logical outputs, workspaces, order, views, membership,
  lifecycle, classification, user intent, focus/cursor policy and presentation.
  Adapters capture/normalize native facts, execute authorized native mechanics,
  store opaque records and render. Native workspace domains are observations,
  not mapping owners. No adapter target selection, classification verdict,
  settlement verdict or rejection-recovery replan crosses this boundary.
  [Boundary](../decisions/engine.md#core-owned-world-and-platform-boundary).
- The exhaustive G4 no-round-trip exception list is:
  1. Mechanical last-moment safety veto for vanished/replaced lifetime, stale
     identity/facts/handle, unreadable scope, native permission failure or live
     game/fullscreen safety. Veto the affected action only; report actual
     refusal/unknown. Do not substitute another target or outcome.
  2. Same-host-turn application of an already core-decided result when another
     round trip would cause jank, excessive cost or unsafe execution. This
     executes a decision; it never creates one.
  Every other adapter decision requires its own decision entry and backlog item
  moving it into core. Observation, coordinate conversion, recovery and native
  paint are mechanics, not additional policy exceptions.
  [G4](../decisions/engine.md#core-owned-world-and-platform-boundary).
- Automatic-focus guards are the [core rules](../decisions/focus.md#automatic-focus-guards)
  on every host. Automatic fixed-size float sends are allowed everywhere; host
  limits must not reintroduce platform policy opt-ins. No send-admission flag,
  replacement capability or setting exists. Maximized-origin directional focus
  skips same-output candidates and crosses to an eligible adjacent output in
  the requested direction, otherwise stays, on native and core-composed routes;
  no maximized-focus fence or replacement capability exists. The
  [composed-float interpretation](../decisions/window-state.md#directional-maximize-and-fullscreen-operations)
  is explicitly assumed; ordinary float and fullscreen precedence are unchanged.
  [R5](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-132-158).

## Wire conventions and bounds

- Objects are closed: unknown keys/enum values and wrong JSON types refuse,
  except the per-field settings and identifiable fact-row validation specified
  below. Duplicate object keys at any depth refuse as `malformed` on
  capture, discovery, queue, take, wait and presentation-read. For the last
  four endpoints, size and authorization precede JSON decoding, then the
  envelope's keys, version and field values are checked in that order.
  Where required, serving generation is checked before command semantics
  or state access. Required means present; nullable does not mean optional.
  Tables use `no`, `yes`, `omit`, or `empty` in the Null/absence column; `empty`
  means the existing empty-string sentinel, not JSON null. Keys grouped in one
  row each have that row's type. Message field order is table order; a grouped
  row uses the listed key order. Compact UTF-8 JSON has no insignificant
  whitespace or trailing newline; escape quote/backslash, encode C0 controls as
  lowercase `\u00xx`, pass other Unicode through. Decoders accept insignificant
  whitespace and object order differences. Exact duplicates compare decoded
  content, not whitespace. [Codec baseline](../../crates/tiler-protocol/src/world_protocol.rs).
- Canonical JSON numbers use finite IEEE-754 binary64 values. Choose the
  shortest decimal significand that round-trips to that value; among equally
  short choices choose the closest decimal, with an even last digit breaking
  an exact tie. Expand any exponent into ordinary decimal notation, strip
  redundant fractional trailing zeros and the decimal point if integral, and
  encode either signed zero as `0`. Never emit an exponent, leading plus or
  redundant leading zeros. Examples: `1.25`, `1.5`, `3` (not `3.0`), and
  `0.0000001` (not `1e-7`). Decoders accept any finite JSON number in range
  for number-valued fields, including fractional, exponent and signed-zero
  spellings; this does not relax integer-only fields or Counter strings.
- `Counter` is a canonical decimal `u64` string (`0` or a nonzero leading digit
  followed by digits), never a JSON number. Overflow refuses; counters never
  wrap. `Id` is 1..128 ASCII bytes from `[A-Za-z0-9-_.]`. `WindowId` already
  denotes a native lifetime and must not be reused within an adapter lifetime.
  `OutputId`, logical `WorkspaceId`, `NativeWorkspaceId`, operation/effect ids
  and node ids remain distinct types despite identical string encoding. A
  native id may be adapter-minted but must survive host reindexing in that
  lifetime. `gen` is 1..64 lowercase ASCII letters/digits/hyphens. Core-derived
  tokens (generation-local gesture IDs, independent leaf mints, bounded rebind
  generations) stay within their `Id`/`gen` bounds without truncating or
  narrowing valid 128-byte window IDs or 64-byte generations; correlations stay
  in typed fields rather than parsed token spellings.
  [Baseline bounds](../../crates/tiler-core/src/bounds.rs), [identity](../../crates/tiler-core/src/ids.rs),
  [R6](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-159-186).
- Adapters mint `win` only while exact native-subject continuity is proved.
  macOS retains remote AX element identity, compares with CFEqual and fences the
  process; PID/CG window id/title alone never rebind an old token. Stale callbacks,
  replaced AX subjects and restart reacquisition cannot inherit the old binding.
  Hold uncertain subjects with incomplete inventory; positive close or proved
  subject replacement retires the old token through `closed`, then a fresh subject
  receives a fresh token. AXWindows omission/off-Space absence is not positive
  close evidence. Reconnect already discards the old connection's identities.
- `Rect` is `[x,y,w,h]` with integer coordinates in one shared half-open
  coordinate space: inclusive endpoint bounds `-32768..32768` (`x >= -32768`,
  `y >= -32768`, `x + w <= 32768`, `y + h <= 32768`) and positive extents
  `1..16384`, checked without clamping; `Point` is `[x,y]` under the same
  `-32768..32768` axis bounds. Screens, work areas, frames, cursor
  and absolute presentation share one coherent adapter coordinate space.
  Native/client/frame conversions stay adapter-side; size hints are normalized
  with actual decoration extents, never another host's compensation. Exact
  arrival remains exact.
  [Baseline geometry](../../crates/tiler-core/src/bounds.rs),
  [coordinates and safety](#coordinates-and-safety).
- Requests and replies are independently <=4 MiB, validated before candidate
  mutation and checked against exact encoding before commit. No partial
  oversized state applies. Retain caps: screens and `actionOutputs` 16 each; windows/closed 10000 each;
  unified `propertyAttempts` 1024 per kind (`frame`, `member`, `view`, `state`)
  and 10000 for `visibility` (14096 total); creation attempts 256;
  native rows 4096 with <=256 ids per output; occupancy <=10000 per desktop;
  pager order and frame sources 1024 each; `intentRecords` and `intentDesired`
  <=10000 each; `focusFeedback` <=1024; at most four state targets per window;
  arrival brackets <=10000 total per report; one renderer input at most.
  Failed-window lists are subsets of the frozen <=10000-window roster;
  diagnostics have at most one entry per held row, never unbounded queues.
  Metadata text below is UTF-8 <=4096 bytes each (display identity <=256).
  error messages and diagnostic text inherit this bound; producers emit fixed, non-echoing error messages.
  Over-bound values are unreadable row facts, not silently truncated identity.
  [Bounds](../../crates/tiler-core/src/world_report.rs),
  [transport](../decisions/engine.md#world-transport-authority-and-boundedness).

### Coordinates and safety

- One coherent adapter coordinate space per report: screens `full`, work areas,
  window frames, cursor, and presentation shapes all agree. The adapter owns
  all DPI conversion before the report and all native conversion when actuating
  or rendering. Never mix client, outer, and visible-frame spaces; join them
  explicitly per platform.
- Size hints are client sizes; convert to decorated frames using the platform's
  own live frame facts (for example KWin `clientGeometry` vs `frameGeometry`),
  never another platform's compensation. Core prefers a readable later staged
  frame over immediate setter readback for the observed pair. A stable clamp
  requires an accepted setter and an inexact immediate readback matching that
  observed frame. A later mismatch after exact readback is drift; repeated
  fighting against a tiled frame or active composed float overlay is subject
  to core's burst budget. Learning minima is separate and remains tiled-only:
  exact immediate readback followed by eligible same-origin growth can still
  establish a minimum, but does not prove completion.
- Gaming safety wins over every overlay and input route: suppress border,
  underlay, pager, and preview work while a focused fullscreen window holds the
  output. Never add game-costing hooks or polling; honor explicit user commands
  without unsolicited fullscreen writes or activation/focus stealing.

### New typed references

| Record | Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- | --- |
| `AuthorityScope` | `kind` | `output` or `workspace` | no | Scope arm, replaces parsing composite text. |
| | `out` | OutputId | no | Owning live output. |
| | `ws` | WorkspaceId | omit for output arm | Exact logical workspace for workspace arm. |
| `WorkspaceRef` | `kind` | `logical` or `native` | no | Namespace, not inferred from string. |
| | `out` | OutputId | no | Output at sampling time. |
| | `ws` | WorkspaceId or NativeWorkspaceId | no | Id in the tagged namespace. |
| `DetachedRef` | `kind,out,surface` | `"detached"`, OutputId, DetachedSurfaceId | no | Exact object; bounded opaque `surface` uses native workspace ID grammar but lives in a separate namespace. |
| `ViewRef` | native or detached | `{kind:"native",out,ws:NativeWorkspaceId}` or `DetachedRef` | no | Exact tagged physical view. No logical arm. |

`DetachedRef` is valid only where explicitly typed. It is never accepted as an
ID in Desktop order, occupancy, current, workspace binding or membership. An
identical bare ID in a Desktop position remains a Desktop ID.

- `ScopeAuthority` keeps `controlled/untouched/hold`; a hold reason is one of
  `unreadable,incomplete-inventory,gesture-barrier,refused-target,ambiguous-creation,occupied-removal,constraint-clamp,minimized`.
  Existing flattened auth/reason pairs remain flattened. Non-hold reason is `""`.
  [Types](../../crates/tiler-core/src/world_report.rs).

## Handshake and lifetime

- Connection-family messages have `type`; existing report/reply/error
  discriminants and short keys remain. The connection authenticates one adapter
  lifetime, named by `adapter` in the handshake. Core mints `gen`; reports no
  longer carry `owner` or mint/rebind generations. A handshake always starts
  fresh core state and counters and cancels correlations, flights, caches and
  ordering. The [GNOME lock lifecycle](#gnome-lock-lifecycle) is the only
  retained-model rebind; it never changes the handshake shape or carries old
  authority across adapter lifetimes.
  [Lifetime split](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-103-122).

| Record | Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- | --- |
| `HandshakeRequest` | `type` | `handshake` | no | New routing tag. |
| | `v` | integer 4 | no | Exact contract version. |
| | `adapter` | Id | no | Sole adapter lifetime. |
| | `req` | Id | no | Handshake correlation. |
| | `applicationIdentity` | ApplicationIdentity | no | Neutral adapter application identity, fixed for this connection. |
| | `capabilities` | HostCapabilities | no | Fixed hard host limits. |
| `ApplicationIdentity` | `appId` | bounded application id | yes | Own native bundle/application id; null when absent or unreadable, never a fallback verdict. |
| | `executable` | executable identity | yes | Own normalized executable; null only when executable is unavailable. |
| | `processId` | Id | yes | Own native process identity in the window processId namespace; null only when processId is unavailable. |
| `HandshakeReply` | `type` | `handshake-reply` | no | New routing tag. |
| | `v` | integer 4 | no | Selected version, not negotiation of dual shapes. |
| | `adapter,req` | Id | no | Request correlation. |
| | `gen` | generation string | yes | Core-minted on accepted handshake; null on refusal. |
| | `ready` | bool | no | False: no world writes/effects authorized. |
| | `kind` | `""` or ProtocolKind | empty | Empty on acceptance; refusal kind otherwise. |
| `HostCapabilities` | `hostOwned,equalCount,birthClear` | bool | no | Existing native-domain/equal-count/automatic-birth-clear mechanisms. `equalCount` ordinarily applies to logical lengths; on the slot route it applies to pager projection lengths. |
| | `sharedNativeRoster` | bool | no | One native desktop identity roster across outputs; ignored when hostOwned=false. Independent of `equalCount` and view-selector coupling. Does not alone enable the slot route. |
| | `nativeDynamicRoster` | bool | no | The host alone creates and removes native workspaces. True requires `hostOwned:true` and `nativeSelectorScope:"all-outputs"` or `"primary-only"`, regardless of `sharedNativeRoster`. No missing-key default. KDE, Windows and macOS declare false. |
| | `nativeSelectorScope` | `per-output/all-outputs/primary-only` | no | Effective native view selector coupling, not just API availability; ignored when hostOwned=false. Other values are invalid. |
| | `windowSuppression` | bool | no | Independent recoverable per-window hide mechanism. |
| | `stateNeutralSuppression` | bool | no | hiding changes no window state. Requires `hostOwned:false` and `windowSuppression:true`. Maximised, fullscreen and minimised windows are then eligible to hide, a hide is confirmed by `hostHidden` with owned suppression, and the apply rule's focus clear applies. In the selection-route and selection-decorate gates only, the derived hidden, overlay-fullscreen and overlay-maximised flags do not withhold a target either; classification and all other overlay uses are unchanged. Amendment (User 2026-12-24). |
| | `levelTriggeredVisibility` | bool | no | core publishes visibility for every eligible window on every publication, from its home, not only for a selection: shown iff its home is its output's current view. Requires `hostOwned:false` and `windowSuppression:true`, and in 0.1 is true only for GNOME tiler-owned mode. Eligible means homed, not held, excluded or own-excluded, not user-sticky (a modal dialog is judged by its root's home and sticky value), not native-owned where ownership is supplied, with readable suppression and visibility facts and a readable home domain. No controlled target is published while the home output's current view is unknown. With `stateNeutralSuppression`, maximised, fullscreen, minimised and host-hidden facts do not block a hide or a show; without it, they block as today. Windows adopts this rule after 0.1. Both capabilities are false for KDE and macOS, and for Windows in 0.1. Amendment (User 2026-12-24). |
| | `maximize,fullscreen,nativeSticky,above,warp` | bool | no | Native state/stacking/cursor actuation support, not semantic command support or permission. |
| | `tiledFloatTransfer` | bool | no | Tiled source can become a float while crossing outputs without unsupported remap. |
| | `unavailableFacts` | FactName[] | no | Fixed unsupported classification inputs, unique and in FactName catalog order, <=22 entries. |
| | `detachedFullscreenView` | bool | no | True requires `hostOwned:true` and `nativeSelectorScope:"per-output"`. No missing-key default. macOS declares true for [signed explicit single-window selection](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/macos-fullscreen-probe.md#signed-review-3-acceptance); KDE and Windows declare false. |
| | `nonOverlayPager` | bool | no | Static OS-hosted pager surface that does not draw over fullscreen content. Required; no missing-key default. macOS, KDE (for the tray workspace list) and GNOME (when the top-bar pager is mounted) declare true; Windows declares false. |
| | `clearFocus` | bool | no | Can explicitly clear native keyboard focus without activating another window. Required; no missing-key default. GNOME declares true in native and tiler-owned modes; KDE, Windows and macOS declare false. User 2026-12-29. |
| | `attachedModalDialogs` | bool | no | The host locks a modal dialog to the window it blocks, so directional focus and move from the dialog act on that window. Required; no missing-key default. GNOME declares true in native and tiler-owned modes; KDE, Windows and macOS declare false. User 2026-12-30. |

- `maximize` selects native actuation, not command availability: true uses the
  existing native overlay; false permits core-composed maximize through available
  frame writes. No extra composition/frame-support capability is added; existing
  per-window frame authority and safety gates determine whether writes are usable.
  Adapters never implement their own maximize policy. See [window-state policy](#window-state-policy).
- `ready:false` is normal after an accepted handshake; readiness requires a
  complete usable report and initial settings. Hard support cannot flip per
  report. Unsupported versions use the bounded error shape below.
  Readiness latches for the connection lifetime after accepted initial settings (field diagnostics do not block) and a complete usable report; later incomplete/unreadable reports retain `ready:true` with narrow scope holds, and only a new connection/handshake resets readiness.
  A valid report before initial settings returns an empty, correlated `ready:false` reply with no desired state or write/effect authority; it is not retained as authority, and readiness requires a complete usable report processed after initial settings are accepted.
  Before readiness latches, an incomplete report after settings returns the same empty, correlated `ready:false` reply; nothing is minted or retained as authority, and a later complete usable report initializes and latches readiness.
  [Capabilities](../decisions/contract.md#host-capabilities-and-settings).
- `nativeSelectorScope:all-outputs` makes core's effective workspace mode
  `shared`, preserving the existing global-selector behavior. Retain the raw
  requested mode and diagnose an incompatible separate-output mode; adapters
  never substitute settings or select policy.
  KWin advertises `per-output` only when `currentDesktopForScreen` exists
  and `options.perOutputVirtualDesktops` is strictly `true`. Otherwise it
  advertises `all-outputs`, including on KWin 6.6. KWin option notifications
  trigger a new handshake; a one-output write also rechecks the live option
  just before the setter and never falls back to a global switch.
  On newer KWin, shared actuation also requires a readable `false`; an
  unreadable option does not prove a global switch. The 6.6 shared setter
  remains available without the option.
- `nativeSelectorScope:primary-only` means native workspace switching acts on
  the primary output; each secondary output keeps one static workspace
  ([D5.2](../decisions/workspaces.md#workspace-scope-vocabulary)).
  Only a designated, valid live screen has primary selector authority. If
  the designation is absent, held, or not a valid live screen, fail closed:
  no output may switch the native view or run the automatic workspace
  lifecycle. A lone valid screen with no held screens is the exception: it
  remains primary even without a valid designation.
  When a valid non-held primary output is designated on the incoming report and `nativeSticky: true`, `WindowFact.sticky: null` on a distinct valid non-held secondary output means the user pin is unobservable on that static output: core classifies the window as not semantically sticky (preserving any OmniTiler-retained semantic sticky intent) without recording or writing `sticky: false`, while `SetSticky`/`ToggleSticky` still refuse `StateUnknown`. `sticky: null` continues to hold fail-closed on the primary output, on held outputs, and whenever no valid primary is proved.
  Amendment (User 2026-12-24): the `sticky: null` secondary admission also
  applies to `hostOwned:false` with `nativeSticky:true` and a proved primary.
- A change to native selector coupling requires a new handshake before further
  world writes ([D5.2](../decisions/contract.md#host-capabilities-and-settings)).
- `above:false` forbids persistent project stacking targets; `warp:false`
  forbids any non-null `warpRequest`, even when cursorWarp is requested, and
  such hosts emit and accept only `null`. Read-only
  stacking observations are independent of actuation support. K1-K4 are
  [technical resolutions approved 2026-11-02](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-migration.md#k1-k5-technical-resolution-pending-0c-approval).
- `tiledFloatTransfer` is exactly the existing `float-no-remap` limitation: a
  report-time tiled source becoming floating during a cross-output transfer,
  not a ban on same-output or already-floating transfers. KDE's mechanism is
  established as true; Windows's no-remap route is false. macOS provisionally
  declares false until cross-output frame plus native Space membership is proved.
  Its broader cross-output move limit is a macOS port gate, not another capability:
  implement frame writes onto the target display, settled by W2 native arrival
  observation. Until proved, such attempts settle as failed with native observation;
  no remap, guessed destination membership or adapter-local replan is allowed.

### GNOME lock lifecycle

[GN5](../decisions/gnome.md#gnome-shared-broker-lock-screen-resume-and-packaging)
applies only to a Linux broker with GNOME selected and a continuously
authenticated lease for the selected `org.gnome.Shell` owner. The broker owns
the lease epoch; caller identity is not wire data. Lifecycle commits revalidate
the owner epoch and binding at the same linearisation point as other authority
commits.
Commit-time owner-epoch revalidation applies to all armed Linux broker hosts; session-drop teardown (`drop_selected_owner_session`) and discovery-order supersession remain GNOME-only.
A valid discovery operation superseded in receive order refuses as
`request-superseded`; a stale hint remains fenced by its retiring binding.
Only accepted binding-changing operations supersede; malformed, binding-stale and in-band-refused decodable operations never supersede an earlier receipt.
A delayed hint or grant cannot replace a newer binding. Selected-name loss or
replacement drops the affected session immediately, even when the same unique
sender reacquires the name. This does not change KDE owner replacement or wait
recovery.

The extension sends `suspend-for-lock` on locked disable and `reset` otherwise,
asynchronously, with `NO_AUTO_START` and without a cancellable it cancels
during teardown. It retires callbacks and native apply authority locally
without waiting for the hint reply. It does not use `unlock-dialog` mode or
carry module-scope or GObject-tagged state across disable.

#### Lifecycle wire

These are closed `DiscoverWorld` records, not new D-Bus methods and not
alternate handshake shapes. Keys below are required and non-null, in canonical
wire order. `v` is the integer `4`, `adapter` and `req` are `Id`s, and `gen`
uses the existing generation grammar.

| Record | Keys in order | Additional rules |
| --- | --- | --- |
| Suspend or reset hint | `type,v,adapter,req,gen` | `type` is `suspend-for-lock` or `reset`; `adapter,gen` identify the retiring binding. |
| Resume request | `type,v,adapter,req,applicationIdentity,capabilities,workspaceCount` | `type` is `resume`; `adapter` is the new enable lifetime. Fixed declarations use the handshake grammar. `workspaceCount` is the physical Mutter workspace count, a JSON integer from 1 to 256 including the trailing spare. |
| Hint acknowledgement | `type,v,adapter,req,gen` | `type` is `lifecycle-reply`; echo the accepted hint's correlation and retired generation. |
| Resume grant | `type,v,adapter,req,gen,ready,sourceFloor,clock,settingsRev,nativeRoster` | `type` is `resume-reply`; echo the request correlation and bind a fresh generation. `ready` is literally `false`. The three counter fields are canonical quoted `Counter`s. `nativeRoster` is a non-empty array of at most 256 distinct `NativeWorkspaceId`s. |

The roster is the last verified complete physical order, counted once, not
logical pager order or a sum of output projections. The grant does not select
a workspace or authorise any native write. `sourceFloor` is exclusive; the new
adapter sends a fresh source correlation at `sourceSeq > sourceFloor`.
`clock` samples the continuing broker clock, not adapter time or proof of
freshness. Counter exhaustion does not wrap. `settingsRev` is the last
accepted revision.

#### Phases and refusals

- From active, suspend requires the exact current binding and previously
  latched readiness. It retires flights, waits, commands, correlations,
  replay and presentational authority without native writes. A pre-ready
  session is not eligible to suspend for retained resume. Reset drops the
  affected in-memory session; an initial handshake or a fallback handshake
  always starts fresh. Settings capture-pause leases and durable stores are
  separate and no GN5 engine snapshot is persisted.
- Resume requires a suspended, previously ready session, a fresh adapter
  lifetime, exact equality of the complete normalised fixed declaration
  (including `nativeDynamicRoster` and application identity), and the
  physical roster count above. It explicitly rebinds retained state with a
  new generation and enters `awaiting-proof`. An ineligible authorised
  resume returns the five-key setup refusal `resume-unavailable` with empty
  `gen`. A lost grant has no resume-ack replay. The client explicitly
  handshakes on unavailability or failed proof; the broker does not
  synthesise the handshake.
- Preserve effective/requested settings and last accepted revision across
  the rebind. Send a fresh full snapshot through `settings` at a checked
  `rev > settingsRev` before proof, respecting existing restart-required
  handling. A settings acknowledgement cannot release the proof gate.
  Settings on a suspended or proof-sealed binding cannot advance its floor.
- During suspension and proof, old publications, queues, results and
  renderer targets are not usable. Old parked waits complete without a
  lease timer. Old generation-scoped work returns `generation-mismatch`
  when the generation differs; a current but phase-blocked operation
  returns `lifecycle-unavailable` in the route's refusal envelope. A
  well-formed failed proof returns the bound `resume-proof-failed` refusal
  and seals that proof slot, with no publication. Transport-busy and
  syntactically refused requests don't consume the slot.

#### First capture proof

The first post-resume `DescribeWorld` is a commandless transaction: send no
attempt, gesture, focus-history or warp feedback and no intent import rows.
Check the binding and proof phase before replay, and check the fresh capture against the
immutable pre-adoption projection before any adoption, command drain,
attempt consumption or publication. Only successful verification and
commit of the bounded normal capture reply enter active authority again.

Recheck the physical roster count and order after provisional ordinal
rebinding. Under `primary-only`, require the same proved primary output before
and after lock, except for the display changes allowed below; apply the
physical roster count and order check to the
primary output's roster. Validate a coherent complete governed inventory,
including retained members currently ineligible for tiling. Encode
`get_stable_sequence()` exactly as canonical unsigned decimal `win` text;
never truncate, round or substitute another identity when exact encoding is
unavailable. Use a bounded index by stable window ID. For windows homed on an
output with a mutable native roster (including the primary under
`primary-only`), compare each live member's actual native workspace ordinal
with its retained home translated through the accepted native bindings. For a
window homed on a proved static secondary under `primary-only` whose retained
ring contains only its single static workspace, home proof is exact stable
window ID plus exact output identity and non-contradictory readable facts
(`sticky: null` is admissible for an ordinary secondary member; `sticky: true`
for a non-sticky retained member is contradictory); do not use the primary's
active-workspace proxy as home proof. On an output with a mutable native
roster and `nativeSticky: true`, a window recorded as pinned before the lock,
with or without a home, is proved by exact stable window ID, exact output,
`sticky: true` and a readable native workspace. The value of that workspace is
not compared, because it only reflects the active workspace, and a pinned
window never anchors a workspace. A retained window with no pin recorded
before the lock must return `sticky: false` and then pass the ordinal check.
An unreadable pin, before or after the lock, requires a fresh handshake. Don't
infer missing proof from geometry or current selection. A live-but-homeless
window that was not recorded as pinned, a newly born window, unreadable or
contradictory facts, a primary-designation or output mismatch not allowed
below, a multi-workspace static ring (for example an unmerged former primary), or a
home mismatch requires a fresh handshake. A retained homed or pinned
lifetime absent from the coherent complete proof inventory is an ordinary
close, even when it is not listed in `closed`. Incomplete or held inventory
cannot prove a close.

An unanchored workspace on an output with a mutable native roster rebinds
by ordinal, including when it retains a selected view, a non-default tiling
mode or history. Count equality alone does not establish workspace identity:
a later surviving member shifted to another ordinal still fails proof. With
no surviving anchor to distinguish two empty workspaces, retained empty
workspace state may follow the ordinal. A single-workspace static secondary
under the same proved primary rebinds by output identity, including after
its last member closes; a multi-workspace static ring still fails closed.

The set of displays may change between lock and proof if at least one display
remains and the fresh display details are complete. Check every window and pin
on a remaining display as above. A window from a removed display must be on a
connected display with a readable native workspace. Where native workspaces
identify its home, its workspace ordinal and pin state must also match. If
every check passes, apply the change through the ordinary display disconnect
and return rules in the same transaction. Otherwise require a fresh handshake.

Under `primary-only`, the primary may change only if:

- the old primary was removed, and the new one was a secondary with a single
  workspace; or
- the new primary was added, and the old one has a single workspace, not
  counting an empty trailing spare that
  [D5.2(i)](../decisions/workspaces.md#workspace-scope-vocabulary) removes.

The physical workspace count and order must still match. Hold automatic
workspace writes on that first capture, as for any other primary change.

See the [field-by-field retain/retire inventory](lock-retention.md) for model
continuity and the handling of unresolved native writes.

## Revisioned settings

- Each adapter chooses which settings to expose on its own surfaces, using the
  shared catalog for field semantics. Exposure does not enter the handshake or
  settings messages: the handshake declares hard runtime capabilities, and the
  settings request carries raw values, not a UI field list.

- Send one complete raw settings snapshot at startup and on change. Core
  validates each field, applies valid siblings, and keeps last-good/default for
  invalid fields. Missing required known fields use defaults at startup and
  last-good later. Optional fields may be omitted without a diagnostic;
  unknown setting names receive per-field diagnostics, not startup refusal.
  Direct `values` keys (raw setting names) are UTF-8 <=4096 bytes inclusive,
  including `""`; longer direct names refuse decoding before field processing.
  Nested JSON object keys inside setting values are opaque to the wire
  key-length check. The optional `appRules` leaf has its own field validation
  below. Accepted unknown direct names are echoed verbatim in
  `SettingsDiagnostic.key`.
  Duplicate revision/content is idempotent; older revision returns `stale`
  without replacing state; equal revision with different content returns
  `revision-reused` without replacing state. Receipt order does not change a
  setting's catalog timing; `mode` (`workspace.mode`) is restart-only. A changed
  valid later value returns `restart-required` and takes effect only in a new lifetime.
  [Validation](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-103-122),
  [catalog/timing](../../crates/tiler-core/src/settings_catalog.rs).
- A checked settings revision installs its requested and effective settings,
  initial-settings readiness and layout settings only after preparing its
  exact reply within the reply byte bound. If the reply is oversized, refuse
  the whole revision with the existing transport size failure; a fitting
  snapshot can still use that revision. Diagnostics are not truncated.

| Record | Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- | --- |
| `Settings` | `type` | `settings` | no | New message family. |
| | `v,adapter,gen,req` | 4, Id, generation, Id | no | Current lifetime and correlation. |
| | `rev` | Counter | no | Independent settings revision. |
| | `values` | object of catalog values | no | Raw values, no adapter clamp/default. |
| `SettingsReply` | `type` | `settings-reply` | no | Settings acknowledgement only; no world authority. |
| | `v,adapter,gen,req,rev` | same envelope types | no | Exact settings input correlation. |
| | `status` | `accepted/stale/revision-reused` | no | Revision disposition. |
| | `diagnostics` | SettingsDiagnostic[] | no | At most one per supplied/missing catalog key. |
| `SettingsDiagnostic` | `key` | catalog name or bounded text | no | Affected field, not raw supplied value. |
| | `kind` | `missing/unknown-field/wrong-type/out-of-range/unknown-value/restart-required/unsupported-mode/unsupported-capability` | no | Closed typed diagnostic. |

- A valid requested separate-output `mode` with native all-output selectors
  receives `unsupported-mode`; core uses effective shared behavior without
  replacing the raw setting. With host-owned `primary-only`, a requested
  `shared` or `global-unique` mode similarly receives `unsupported-mode` and
  uses effective `per-output-local` ([D5.2](../decisions/workspaces.md#workspace-scope-vocabulary)).
  `cursorWarp:true` with `warp:false` receives
  `unsupported-capability`; retain the setting but authorize no warp. These
  diagnostics do not refuse startup or valid siblings. Existing validation and
  restart-required diagnostics take precedence for the same field, so there
  is still at most one diagnostic per key. Reevaluate support at new handshake.

### Settings values

| Key | Type/range or tokens | Default | Application timing |
| --- | --- | --- | --- |
| `gap`, `outer` | integer 0..64 logical px | 8 each | Next plan (`gaps.inner/outer`). |
| `defaultTiled` | bool | true | Subsequent new workspaces (`workspace.default-tiled`). |
| `mode` | `per-output-local/global-unique/shared` | per-output-local | Restart (`workspace.mode`). |
| `sameAxis` | `group-with-neighbor/swap-with-neighbor` | group-with-neighbor | Subsequent move (`move.same-axis`). |
| `bornMaximized` | `tile-on-launch/keep-maximized-overlay` | tile-on-launch | Post-startup first appearance only; startup native maximize is adopted as an overlay (`admission.born-maximized`). |
| `predicate` | `both-axes-fixed/either-axis-fixed` | both-axes-fixed | Subsequent admissions only; retained classifications unchanged (`admission.fixed-size`). |
| `refill` | `last-remaining-workspace/most-recently-used-workspace` | last-remaining-workspace | Subsequent migration (`migration.refill`). |
| `switchTarget` | `active-output/focused-output` | active-output | Subsequent selection (`output.switch-target`). |
| `freshPlacement` | `active-output-last-focused/active-output-cursor-closest/focused-output-last-focused` | active-output-last-focused | Subsequent admission (`output.fresh-placement`). |
| `focusFollowsCursor`, `cursorWarp` | bool | false each | Live; next applicable input/plan (`output.focus-follows-cursor/cursor-warp`). |
| `borderEnabled`, `underlayEnabled` | bool | true each | Next presentation (`border.enabled/underlay.enabled`). |
| `borderWidth` | finite number 0..32 logical px | 3.0 | Next presentation (`border.width`). |
| `borderGap` | finite number 0..64 logical px | 0.0 | Next presentation (`border.gap`). |
| `borderRadius` | finite number 0..64 logical px | 6.0 | Next presentation (`border.radius`). |
| `underlayExtension` | finite number -1..32 logical px | -1.0 | Next presentation; negative sentinel follows border width (`underlay.extension`). |
| `appRules` (optional) | array of typed rules below | `[]` | Live; applies to existing and newly observed windows on the next report (`apps.rules`). |

- Table keys preserve existing short wire names; catalog ids appear in the
  timing column (`sameAxis` and `borderRadius` are newly conveyed settings).
  Values/defaults/ranges are from [settings_catalog.rs](../../crates/tiler-core/src/settings_catalog.rs).
  This table covers computational wire settings only; the catalog also
  describes appearance preferences (such as drag-preview and pager highlight
  colors) that adapters do not send on this wire. Style values remain
  fractional numbers, not integerized ingress echoes. Per-output gaps are
  computed from these logical values, no longer supplied on screen rows.
- Optional `appRules` (User 2026-12-11): each entry has exactly `key` and
  `action`; `key` has exactly `kind` (`app-id`, `class`, `executable`) and
  `value` (nonempty UTF-8, at most 4096 bytes, no NUL), and `action` is
  `exclude` or `float`. For example,
  `[{"key":{"kind":"class","value":"Chrome_WidgetWin_1"},"action":"float"}]`.
  No separate rule-count limit beyond the request byte bound. Rule order does
  not affect evaluation; identical entries are idempotent and any matching
  `exclude` wins over `float`. The same-revision raw-content rule is unchanged.
  Omission keeps last-good (empty at startup) without `missing`; `[]` clears.
  A non-array, malformed rule/key object, non-string kind/action/value, or
  unknown or duplicate nested field receives `wrong-type`. An invalid kind or
  action token receives `unknown-value`. An empty, overlong or NUL-containing
  value receives `out-of-range`. Any invalid entry retains the entire last-good
  leaf; valid sibling settings still apply. Report one diagnostic using
  `key: "appRules"` and the closed kind; never log or echo rule text.
  Removing a `Float` rule falls back to core classification, including an
  independent core float. `Exclude` does not hide the active border; revisit
  if users want to hide the border for excluded apps.
- User 2026-11-12 removed `anchorFallback` from Settings: ordinary anchor first,
  then fixed largest-splittable fallback under [D2](../decisions/layout-and-admission.md#best-effort-admission-fallback).
  A supplied removed key receives `unknown-field`; its value is not adopted and
  valid siblings still apply. No replacement setting or compatibility alias.
- User 2026-11-13 additionally removed `noSpaceResult`: geometric capacity
  exhaustion always floats under [D3/D7](../decisions/layout-and-admission.md#best-effort-d3-d4-no-space-result-and-focus).
  Supplied retired values receive `unknown-field` without adoption or loss of
  valid siblings. There is no compatibility alias or capacity-overlap selection
  or retained-overlap authority. Ordinary anchoring, fixed-largest fallback and
  B6 minimum handling remain; Apply alone never reflows, retries or evicts.
  Subsequent admissions and actual changed-bounds/gaps repairs use fixed float.
  The `noSpace` result provenance remains distinct from the removed setting.

### Scale and rounding

- `scale` is a finite positive JSON number: adapter units per logical pixel on
  every screen report. In KWin's logical coordinate space it is `1`, not the
  output's physical/logical device-pixel ratio. In Windows PMv2 physical-pixel
  space it is the target output's effective DPI divided by 96, not raw EDID DPI
  or the DPI of an arbitrary foreign window. In macOS CG/AX logical-point space
  it is `1`, not NSScreen.backingScaleFactor. Core retains no scale;
  scale/resolution changes invalidate the report and replan. Multiply each
  logical setting/constant once by the current target output scale, then round
  to nearest integer, exact halves toward positive infinity (`floor(x+0.5)`),
  using checked arithmetic. Adapters normalize native fractional coordinates
  consistently using their existing topology rule; native details are in the
  [KDE](kde-port-notes.md#v4-native-coordinate-normalization) and
  [macOS](macos-port-notes.md#v4-native-coordinate-normalization) port notes.
  Resolve the negative underlay sentinel to border width before
  scaling. No silent saturation or tolerance: a nonfinite/unrepresentable
  result holds the affected output as
  unreadable. Apply existing geometry/style bounds after scaling, not the
  logical settings range as a physical-pixel clamp.
  [R10](../decisions/contract.md#size-units-and-scaling-r10),
  [quantization](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-187-193).
- Boundary examples: 8*1.25 = 10; 3*1.5 = 4.5 -> 5; 0.49 -> 0;
  0.5 -> 1; 0 remains 0.
  A scaled style of 1024 is valid, 1024.5 rounds to 1025 and holds; a rectangle
  whose rounded width is 0 or 16385 is unreadable, not inflated/clamped. Scale applies to
  gaps, border/underlay, drop zones, resize minima and keyboard steps, not
  already-normalized native coordinates a second time.

## Report facts

### WorldReport

- Every report is a full factual snapshot, not a patch. `null` means unknown
  where declared, never false; neither absent/held rows nor unreadability imply
  closure. Explicit `closed` always closes that lifetime; implicit missing =
  closed only with complete inventory. A bad identifiable row holds its
  narrowest affected scope as unreadable and emits a diagnostic; invalid
  identity/envelope/structural bounds refuse the whole report before mutation.
  [Facts](../decisions/contract.md#facts-versus-classification),
  [row resilience](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-103-122).
- Core retains at most 10,000 lifetime membership records, independently of
  the window-row limit on a single report. The prepared transition checks
  the final count after applying existing authoritative retirements and
  staged admissions, including commands. An over-cap candidate refuses as
  `snapshot-invalid` / `membership-over-cap`: no membership is evicted to
  make room, no staged world or command results are adopted, and the
  broker preserves its ordered FIFO. A fresh fitting capture can succeed
  in the same generation.

| Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- |
| `v` | integer 4 | no | Version. |
| `adapter,gen` | Id, generation | no | Handshake lifetime. |
| `obs,reqSeq` | Counter | no | Observation watermark; ordered request sequence. |
| `req` | Id | no | Request correlation. |
| `cmdSeq` | Counter | yes | Paired with command. |
| `command` | WorldCommand | yes | Both it and cmdSeq null, or both non-null. |
| `screens` | ScreenReport[] | no | Stable output order also supplies primary fallback. |
| `windows` | WindowFact[] | no | Managed candidates and retained/native facts, not classified roster. |
| `closed` | WindowId[] | no | Positive lifetime closures. |
| `native` | NativeObservation[] | no | Empty without hostOwned. |
| `focused` | WindowId | empty | Adapter-observed foreground lifetime across outputs; empty when no lifetime is observed/bound, never a membership or focus-success verdict. |
| `foregroundKnown` | bool | no | True with nonempty focused proves bound foreground; true with empty focused proves no client; false requires empty focused and means unknown/unreadable/unbound/foreign. |
| `focusChanges` | FocusChanges | required nullable | Ordered foreground and native selector changes not positively proved own, or snapshot-only. |
| `complete` | bool | no | Inventory completeness, not a hard capability. |
| `gesture` | bool | no | Existing gesture write barrier. |
| `cursor` | Point | yes | Native cursor in common coordinate space. |
| `pointerActivity` | Counter | yes | Quoted-decimal `u64` cumulative hardware-origin pointer-activity generation; null when unknown. |
| `warpSpent` | Id | yes | Bounded opaque id of the warp the adapter spent (accepted or no-call); null when none spent. |
| `actionForeground,actionCached` | OutputId | yes | Observed frozen action context, not chosen source. |
| `actionOutputs` | OutputId[] | no | Ordered known-output registry (<=16; refused as `snapshot-invalid` / `section-over-cap` above cap). |
| `presentation` | PresentationIngress | no | Native foreground/render facts. |
| `cursorHit` | WindowId | omit/null/empty | Native hit-test, never rectangle guess; empty when the hit is unreported/foreign/unbound. |
| `monotonicMs` | Counter | omit -> 0 | Arbitrary-epoch milliseconds, not wall-clock. |
| `creationAttempts` | NativeCreationAttempt[] | omit -> [] | Existing native-create lane. |
| `gestureIngress` | GestureIngress | omit/null | Existing native gesture lifecycle. |
| `primary` | OutputId | omit | Host-designated primary, unknown if absent. |
| `intentRecords` | IntentRecord[] | no | Opaque host storage return. |
| `propertyAttempts` | PropertyAttempt[] | no | Required even when empty. Closed tagged union: `frame`, `member`, `view`, `state`, `visibility`. Caps count all carried rows, including held rows: 1,024 per kind except 10,000 for `visibility`, 14,096 total. |
| `focusFeedback` | FocusFeedback[] | no | Correlated native evidence for the retained focus request. |
| `rendererInput` | RendererInput | yes | One exact core-drawn target per command. |
| `rosterFeedback` | SharedRosterFeedback | omit, never null | Exact native setter evidence for the retained shared-roster plan; absent on all other routes. |

- Removed report keys: `owner,mode,views,hostOwned,equalCount,birthClear,predicate,refill,defaultTiled,switchTarget,freshPlacement,focusFollowsCursor,cursorWarp,anchorFallback,noSpaceResult,bornMaximized`.
  Capability/settings keys move, not alias. `ScreenView` is removed. Logical
  view echo cannot prove native-free completion; visibility/focus facts do.
  [Visibility removal](../decisions/windows.md#state-centric-v4-visibility),
  [G1 reconciliation](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-migration.md#b-reconciliations-and-open-points).
- `pointerActivity` and `warpSpent` are observations, never core commands: a
  cumulative hardware-origin generation (null means unknown, never zero) and
  the bounded opaque id of a spent warp (accepted or no-call, null for none).
  Neither authorizes a core action; core retirement requires exact `warpSpent`
  id equality with the retained request.

- The pre-release v4 attempt cutover has no dual spelling: the old five
  attempt arrays and `WindowFact.lastWrite` are not accepted.

- Report-codec hard refusal precedence (applies to the `WorldReportV4` codec
  only; it does not alter pre-decode endpoint checks or post-decode engine
  checks, and decoding order does not reorder wire replay): after the
  preceding envelope, inventory, and `monotonicMs` checks, `propertyAttempts`
  is validated as one section -- array shape, total cap, and row `kind` tags
  in producer order first, then per-lane caps and rows in
  `frame -> member -> view -> state -> visibility` order (producer order
  within each lane). Any hard `propertyAttempts` error beats
  `creationAttempts` and later sections; a hard `creationAttempts` error beats
  `focusFeedback` and later report decode. Identifiable held rows do not
  themselves refuse.

- `foregroundKnown:false` with nonempty `focused` refuses as
  `snapshot-invalid` / `focused-unknown-mismatch`. Inventory completeness or
  absence of a managed focus match cannot prove no-client foreground. Preserve
  fresh native read outcomes: foreign/unbound focus, failure, unsupported or
  stale reads remain unknown. On macOS only coherent frontmost/process evidence
  with genuine AX NoValue on both focused and main legs proves windowless;
  main-window fallback is not no-client evidence. Do not fabricate foreground
  from desired focus, setter success or retained membership absence.
- A `FocusChange::View` event has exactly `kind:"view"`, `out` and non-null
  `native:ViewRef` with matching `native.out`. Malformed ordered events reject;
  detached ordered events also reject when the capability is false.

- `focusChanges:null` is snapshot-only, for hosts without continuous
  capture. Otherwise use the closed object `{after,events}`. `after` is
  the quoted-decimal `rev` of the previous fully incorporated reply in
  this generation, or null if none. `events` is an array of at most 64
  records in platform capture order, or null for a gap. An empty array
  asserts continuous coverage and no unproved change; a gap asserts
  neither. Overflow or interrupted tracking produces a gap, not
  snapshot-only. The cap bounds memory and bytes, not host transitions.
- Event objects are closed: `{kind:"foreground",win}` uses a bound
  WindowId, `""` for positively known no-client, or null for an observed
  unbound/unreadable activation. `{kind:"view",out,native}` uses an
  OutputId and native desktop Id. All keys are required; recurring
  activations or selectors are allowed. Cover changes after the anchor
  through the snapshot capture cut. Omit a transition only if native
  evidence establishes that our call applying a core decision caused
  it; setter return, matching readback alone and timing are not proof.
  If the snapshot exposes a change the interval cannot account for, send
  a gap. A later proved-own change does not erase earlier unproved events.
  An empty array does not permit merging cuts across proved-own transitions.
- Freeze the interval with the capture. Only its exact bound
  incorporation acknowledgement retires that prefix, even when apply is
  skipped; a rejection or bootstrap reply does not. Events received
  during flight remain. Exact replay uses identical bytes and never
  consumes the prefix twice. A mismatched predecessor is adjudicated as
  a gap; the next acknowledged incorporation re-anchors capture. Reset
  on generation change. Malformed shapes and over-cap arrays are codec
  errors; a producer that overflows sends `events:null`.

### ScreenReport

| Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- |
| `out` | OutputId | no | Live output handle, distinct from reconnect identity. |
| `full,work` | Rect | yes | FULL output and work area; both valid for complete row. |
| `complete` | bool | no | Truthful topology/native-read completeness. |
| `scale` | finite positive number | no | Units per logical pixel. |
| `identity` | OutputIdentity | no | Native metadata, no adapter identity policy. |

| OutputIdentity key | Type | Null/absence | Meaning |
| --- | --- | --- | --- |
| `manufacturer,model,serial,connector` | text <=256 bytes each | yes | Null unknown; connector is native connection identity. |

- `gap,outer,primary` leave screen rows. Core derives physical reconnect identity
  from manufacturer/model/serial, using connector if unreadable or duplicated;
  no persistent platform-id map. Host primary is the report's one optional
  `primary`; core falls back to first stable screen order, never active screen.
  A readable host priority order can supply screen order without proving a
  separate primary designation; omit `primary` when that designation is unknown.
  macOS vendor/model/serial unknown or disconnected sentinels normalize to null;
  a readable value is neutral metadata, not a stability guarantee. Connector stays
  null unless its physical-connection normalization is proved: never substitute
  CG display id, UUID or ordinal; a unit number alone does not prove connector
  identity. Ambiguous reconnect holds rather than picking a candidate or inventing
  a connector.
  OPEN: phase 0b confirms API readability/notifications and truthful connector
  fallback on each host. [R11/primary evidence](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-migration.md#b-reconciliations-and-open-points).

### WindowFact

| Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- |
| `win` | WindowId | no | Native lifetime, no second lifetime-id namespace. |
| `out` | OutputId | yes | Observed output affinity, unknown never current-output guess. |
| `rect` | Rect | yes | Actual normalized native frame. |
| `fullscreen,maximized,sticky,minimized` | bool | yes | Native state, unknown preserved. |
| `hints` | WindowSizeHints | yes | Existing sanitized min/max frame constraints. |
| `nativeWs` | NativeWorkspaceId | omit/null/empty | User Desktop membership under hostOwned; see the detached membership rules below. |
| `hostHidden,privileged,managed,acceptsInput,activationInhibited,toolWindow,owned,transient,modal,resizable,above,below` | bool | yes | Raw native facts; applicability is specified below, never adapter membership verdicts. |
| `owner,parent` | WindowId | yes | Known live relationship, null if unavailable/unmanaged binding unknown. |
| `role,appId` | bounded text | yes | Native role/application values without policy verdicts. |
| `executable` | executable identity | yes | Neutral native executable identity, not an appId alias or eligibility verdict. |
| `processId` | Id or `pid-absent` | yes | Known identity (comparable only to this connection's own processId), `pid-absent` (known absent or incomparable), or null (unreadable if supported; otherwise unavailable). |
| `class,title` | bounded text | yes | Native class/title values without policy verdicts. |
| `type` | WindowType | yes | Mechanically normalized native kind, not admission or eligibility. |
| `activationPolicy` | `regular/accessory/prohibited` | yes | Native application activation policy, not inferred from acceptsInput. |
| `layer` | signed 32-bit integer | yes | Native window layer, not a tiling or above verdict. |
| `shellSurface` | bool | required nullable | Native shell surface without an admission consequence; affects only border eligibility. |
| `fullscreenOwner` | `tiler/app` | yes | Unknown does not mean app-owned or exitable. |
| `fullscreenExitable` | bool | yes | Whether neutral core-authorized exit can be performed. |
| `suppressionAvailable` | bool | yes | Per-window recoverable hide support/readability. |
| `visibility` | VisibilityFact | no | Current native visibility and recovery ownership. |
| `detachedSurface` | DetachedRef | required nullable | Exact detached fullscreen membership, null on capability-false hosts. |
| `homeSeed` | native workspace index | required nullable | read only on a window's first admission with no stored intent. It creates the logical rows, the carry rule gathers the windows onto the active native workspace, relative order is kept and numbers may compact when gaps are pruned, and secondary windows under primary-only have no native history and join the current view. Seeds are not carried on the handshake. Amendment (User 2026-12-24). |

- `hostHidden` reports independent host hiding, not effective hiding
  caused solely by minimisation. A minimised window remains invisible
  (`visibility.visible` must not be true). Live safety checks continue to
  use raw host state.
- With `detachedSurface:null`, an omitted or empty `nativeWs` is a read gap,
  explicit null is known neither, and a bounded nonempty ID is Desktop
  membership. Known neither does not prove a Desktop receipt; non-sticky
  membership fences its scope, with the existing all-Desktop sticky exemption.
- A non-null detached ref requires `nativeWs:null`, `fullscreen:true`, a
  matching `out` and the enabled capability. A missing detached key or a
  contradiction holds the identifiable row without membership or fallback
  authority. Several windows may share a surface; this proves neither logical
  home nor foreground.

- Remove `floating,fitExcluded,fixedAuto,fixedSuppress,observedWs,shell,tool,ownedDialog,dialog,noActivate,cannotControl`; core derives these and
  owns explicit overrides, born latches and last-known frames. Native role/type,
  safety booleans, ownership and hints must be grounded before normalization;
  do not infer Windows owned-dialog/no-activate merely from a parent or missing
  input preference. Unknown necessary facts hold narrowly.
  [Classification](../decisions/engine.md#classification-and-convergence-ownership).
- Tiler-owned completion truth is retained core intent plus raw native
  visibility/focus/frame facts, not an adapter's logical membership echo.
  Native-owned domains still report nativeWs for core translation. Restart
  intent retains the existing explicit float/tile/sticky classifications;
  it does not restore a logical workspace/output map except `home`; a
  record's `home` is restored and no other logical workspace/output map is
  restored. Amendment (User 2026-12-24). Source checks and the
  distinction from native adoption are recorded in the
  [correction evidence](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-migration.md#milestone-3-source-checked-corrections).
  [Intent ownership](../decisions/contract.md#intent-ownership-and-persistence).
- Core adopts startup native maximize without a clear: the first accepted usable
  complete inventory after settings/screen readiness defines startup presence,
  including held identities. Earlier incomplete/unready reports do not finish
  startup. Delayed held/minimized/unreadable/unhomed admission retains that
  exemption until lifetime end; no maximized fact is invented. Ordinary tiled
  bases reserve slots; imported float/sticky and fixed-size classification keep
  their existing precedence. Only later first appearances use `bornMaximized`.
  Re-handshake resets the model and adopts its initial roster; transport recovery
  without reset preserves known-window state. No wire field or adapter policy is
  added. Fullscreen and the composed `maximize:false` route are unchanged.
  [Born-maximized decision](../decisions/window-state.md#born-maximized-policy-and-tile-overlays).
- Minimized/host-hidden membership and eligibility remain distinct; no implicit
  unminimize/app-unhide. Existing workspace migration/output displacement and
  pre-hide transfers may relocate membership without geometry or activation.
  OPEN: phase 0b verifies raw native fact coverage and lifetime reuse, including
  unmanaged fullscreen foreground capture, rather than inventing negative facts.
  [Evidence gaps](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-migration.md#b-reconciliations-and-open-points).

- macOS declares maximize=false and reports native maximized=null in WindowFact
  and PresentationIngress; core-composed maximize is the selected 0.1 route.
  The core-owned overlay bit is not a native fact. A non-null maximized fact on
  this route is a conflicting-fact row hold. FactName/unavailableFacts covers
  classification inputs, not maximized, so no fixed-unavailable enum arm is added.
  Do not substitute a false constant or engine-placement/border-geometry zoom
  heuristic. User-invoked Window-menu Zoom has no readable maximize state and
  is ordinary frame drift, not a native maximize/restore command for this route.
  [M4 amendment](../decisions/contract.md#window-state-commands-r14).
- Amendment (User 2026-12-24; amended User 2026-12-25): Where OmniTiler owns
  the workspaces, a modal dialog takes the home of the window it blocks, moves
  with it, and follows it for visibility. Sending the dialog sends that window,
  and both move together. With follow, focus stays on the dialog that was sent
  (User 2026-12-25). If that window cannot be moved, the send is refused and
  neither moves. Any other window with a parent is an ordinary window with its
  own home, and is sent individually. `focus` on a window with owned suppression
  selects its workspace. Focusing a minimised window should unminimise it,
  switch to its workspace and focus it. When the host unminimises the window
  itself, core receives the focus command after that and handles it normally.
  Core can't yet ask a host to unminimise a window, so until it can, it refuses
  the command while the window is still minimised (User 2026-12-25). A modal
  dialog whose root owner is unreadable or
  unmanaged is not homed from that root, core publishes no controlled hide for
  it, and its family stays shown.

### Neutral classification vocabulary and applicability

- `WindowType` is closed: `normal,dialog,sheet,utility,desktop,dock,menu,tooltip,notification,splash,other`.
  Native-kind conversion is adapter-owned mechanics: NETWM normal/dialog/utility
  (including toolbar)/desktop/dock/menu variants/tooltip/notification variants/
  splash map to those arms; remaining known kinds map to other. AXSheet maps to
  sheet; AXWindow with AXStandardWindow/AXDialog or AXSystemDialog/AXFloatingWindow
  maps to normal/dialog/utility; other known AX kinds map to other. Win32
  generic dialog class `#32770` maps to `dialog` when a row is supplied;
  Windows withholds unowned generic dialogs in ordinary window capture.
  Other ordinary top-level Win32 windows map to `normal`;
  WS_POPUP/WS_EX_TOOLWINDOW/ownership alone do not manufacture a
  dialog/utility verdict. Native text stays in role/class. Adapters normalize
  native shell kinds; admission remains core policy. Unreadable kind is null,
  not `other`.
- `managed` is the native host's management flag (KWin isClient), not whether
  OmniTiler controls the window. `acceptsInput` is a native keyboard-input
  preference/capability (KWin wantsInput); it does not imply activation safety.
  `activationInhibited` is an independently observed native nonactivation flag
  (Windows WS_EX_NOACTIVATE); never derive it from !acceptsInput.
  `toolWindow` is an independent native tool-window flag (WS_EX_TOOLWINDOW),
  not the utility type. `owned` is an independent native owner-window flag
  (GW_OWNER non-null), even when the owner cannot be bound to a WindowId;
  transientFor alone does not produce it. `owner` may bind transientFor,
  and `transient`/`modal` remain independent native facts. `above,below` are
  native stacking flags/bands, never inferred from float/sticky intent.
  Windows WS_EX_TOPMOST supplies above, not below=false: HWND_BOTTOM is a
  placement, not a persistent below flag. GetParent can return a popup's owner;
  do not publish that as a parent relationship without distinguishing the arms.
- `FactName` is closed, in order:
  `privileged,managed,acceptsInput,activationInhibited,toolWindow,owned,transient,modal,resizable,above,below,owner,parent,role,appId,executable,processId,class,title,activationPolicy,layer,shellSurface`.
  A listed unavailable fact must be null in every window row; a non-null
  contradiction holds that row as conflicting-fact. Unknown names, duplicates,
  wrong ordering/types or missing unavailableFacts refuse the handshake.
  Unavailable means the connection cannot supply that native input, not an
  eligible default. Never add a fact to the list because one read failed.
  An unlisted required input that is null is unknown now and holds only the
  classification/action that needs it, not unrelated windows or properties.
- Utility (including normalized toolbar) and splash are ordinary float origins,
  like dialog/sheet; independent safety gates still win. PiP has no universal
  kind or title-derived policy; use ordinary reported facts. See
  [admission decision](../decisions/window-state.md#splash-utility-and-picture-in-picture-admission).
- Unreadable `hints` do not erase independently proven dialog/sheet/utility/splash,
  transient/modal or retained explicit/automatic-fixed float membership.
  Preserve unknown hints; ordinary hint-dependent admission and explicit tile
  override remain held. Refuse float-to-tile convergence and constrained float
  placement while hints are unreadable, before authorizing a prerequisite
  maximize-clear. Withhold outstanding dependent frame operations and
  float-route maximize-false targets across a hint-read gap without cancelling
  their bindings or rearming spent attempts; readable recovery resumes the
  same operation identity.
- Core applicability: evaluate only predicates whose native inputs are supplied
  by the connection; skip unsupported predicates, never turn null into false.
  Available managed=false excludes host-unmanaged candidates. Available native
  privileged/toolWindow/owned/activationInhibited facts feed their existing
  safety gates; owned is not inferred from a KDE transient relationship.
  A reported `dialog` uses the same core float rule on all platforms;
  independent safety gates still win. Existing transient/modal and
  fixed-size predicates remain core-owned; resizable is carried without a new
  admission rule. acceptsInput is carried separately, not a replacement for the
  no-activate safety gate. Existing application activation-policy/layer gates
  use activationPolicy/layer where provided, with recognized float exceptions
  preceding the nonordinary-layer gate. No native policy verdict is needed.
- W4 shell classification (D1.1 approved by User 2026-12-02; W4 amended
  by User 2026-12-11): `desktop` and `dock` exclude the window from
  management and suppress its foreground border. For other kinds,
  `shellSurface:true` suppresses the border; supported-but-null also
  suppresses it, while `false` or declared unavailable has no effect.
  `shellSurface` is strictly a border-presentation signal: it never affects
  membership, floating, fit exclusion or hold. Adapters normalize recognizable
  desktops and docks to those kinds and other recognizable shell surfaces
  (such as a shell-hosted popup) to `shellSurface`. Core does not interpret
  class or executable text for this policy. Ordinary file browsers and
  non-shell windows reusing a native class are not shell surfaces by
  resemblance. Adapters never encode Settings or own-process identity in
  `shellSurface`; the separate `processId` rule is authoritative for identity.
- Initial source-fit declarations: KDE lacks independent privileged,
  activationInhibited/toolWindow/owned flags and activationPolicy/layer/
  shellSurface; the reviewed Windows Win32 route lacks managed/acceptsInput/
  transient/modal/below/role/activationPolicy/layer inputs. Its appId/title
  readers are also absent; API-readable metadata needs producers or an
  unavailable declaration, not fabricated negatives. This is route support,
  not proof of OS impossibility; macOS lacks privileged/managed/acceptsInput/
  activationInhibited/toolWindow/owned/transient/above/below/owner/parent/
  shellSurface producers. These are source-fit inputs for
  platform review, not fabricated negatives or live acceptance. The
  [Windows review](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-migration.md#phase-0b-windows-platform-fit-review)
  records the W2-W4 technical resolutions approved 2026-11-02.
  Metadata availability follows actual capture support; all other unreadable
  observations stay nullable. Core rules requiring unavailable optional metadata
  do not apply; required identity/geometry/type are never waived by this list.

### Executable identity

- `executable` is required nullable; handshake `applicationIdentity` is a required
  object with required nullable `appId,executable,processId`, in that order. Its non-null
  appId is nonempty text <=4096 UTF-8 bytes without NUL, in the same native encoding
  as WindowFact.appId; absence is null, not an invented own-bundle value.
  A non-null executable is nonempty text <=4096 UTF-8 bytes, with no NUL. It is a
  native executable identity in the host's normalized encoding, never a title,
  display name, shell/own-settings boolean or substituted application id. Hosts
  without this input list executable in unavailableFacts, use null for window
  executable and applicationIdentity.executable and skip only predicates requiring
  it. Supported-but-unreadable window identity stays null and holds only the
  dependent predicate. Supplying self executable while declaring executable
  unavailable, or omitting readable self executable when declaring support,
  refuses the handshake.
- Windows uses the full executable path: replace `/` with `\`, then ASCII
  lowercase, exactly the existing executable comparison. Do not canonicalize
  dot segments, resolve relative paths, consult the filesystem or Unicode-fold.
  Executable equality alone does not identify an own-process or Settings
  window.
- Per-app executable rules (User 2026-12-11): if the reported executable
  contains `/`, core takes the text after its last `/`; otherwise it takes the
  text after its last `\`. Compare that basename with the rule value as exact
  UTF-8 without case folding, trimming, or extension stripping. A trailing
  separator yields an empty basename, which never matches.
- Windows recognizes its shell-hosted generic-XAML surfaces in the adapter
  using both the native class and executable basename. When the class
  is unreadable, or the class is generic XAML and the executable cannot be
  read, `shellSurface` is null.
- KDE/macOS may supply native executable identity when available; otherwise
  declare it unavailable. Identity stays on the local wire only: do not add it
  to logs, telemetry or persisted intent. Fixtures use synthetic identities.
  The W4 technical resolution dates to 2026-11-02; the D1.1 amendment above
  supersedes its raw-metadata classification rule, not the identity encoding.

### Process identity and own-process exclusion

- `WindowFact.processId` is required nullable immediately after `executable`.
  It is the native owning process identity, using the existing opaque Id grammar,
  not a JSON number, executable, bundle id, class, window id or policy verdict.
  Host values share one process namespace with `applicationIdentity.processId`;
  compare exactly within the handshake lifetime only. Native PID encodings may
  use decimal Id text; fixtures use synthetic identities. Do not infer process
  identity from metadata or persist it across handshakes.
- `pid-absent` is reserved for window facts whose native PID is known absent or
  incomparable (for example KWin's native zero). It is not a process identity:
  it neither excludes as own nor holds the row by itself, and is invalid as
  the handshake's own processId. Do not use it for failed or uncertain reads.
- Declaring `processId` unavailable requires null own and window processIds;
  support requires a non-null own processId at handshake. A supported-but-unreadable
  window processId remains null and holds only dependent classification/actions.
  A non-null window value contradicting unavailableFacts holds that row as
  conflicting-fact. Executable and processId availability are independent.
- Core excludes only windows whose known processId equals the connection's known
  own processId: internal overlays, borders, pager, carriers and proof/control UI.
  A separate process of the same executable or bundle is not excluded by identity
  alone. Settings is ordinary on every platform: resizable ordinary windows tile;
  fixed-size/dialog windows follow the same admission rules as any application.
  There is no Settings-class exception or appId/executable self-exclusion.
  [User decision 2026-11-02](../decisions/contract.md#own-process-ui-and-ordinary-settings)
  supersedes the Windows Settings-class exemption and amends M1/W4. Windows
  Settings resizability and macOS Settings process separation or a neutral marker
  are separate product follow-ups, not phase-1 adapter work.

### Native observation

- `NativeObservation` has `out,order,current,occupancy,currentKnown,detachedCurrent`.
  `current` is a required nullable Desktop ID; `detachedCurrent` is a required
  nullable `DetachedRef`. `order` and `NativeOccupancy {native,count}` remain
  Desktop-only. Null count is unknown; count all native occupants.

  | `currentKnown` | `current` | `detachedCurrent` | Meaning |
  | --- | --- | --- | --- |
  | false | null | null | Read gap: retain logical view; no physical proof. |
  | true | null | null | Known neither. |
  | true | Desktop ID | null | Readable Desktop in `order`. |
  | true | null | DetachedRef | Readable detached current, with matching `out` and enabled capability. |

  Both arms non-null, a non-null arm with `currentKnown:false`, an invalid or
  missing required current field, or a detached ref with mismatched output or
  false capability holds the identifiable row without physical authority.
  Structural duplicate/output/order/occupancy violations still reject; a
  detached ref in `order` or `occupancy` is a structural violation.
  Native facts without hostOwned refuse. Complete order needs both screen and
  inventory completeness; partial/missing rows never delete backing. Core
  translates bindings; adapters retain native lookups, not a logical map.
- Fresh core adopts observed native order/membership without launch workspace
  moves; outside changes remain facts. Linked views share compatible order;
  contradictory order holds, not adapter merging. Stable logical ids survive
  migration; only positive arrival/close/newer off-output proof releases source
  binding. Existing native creation/ambiguity/released-source rules remain.
  With `nativeDynamicRoster:false`, core is the sole native-removal authority:
  `exist:false` under the [existing retirement rules](#native-only-retirement-with-per-output-rings),
  explicit removals on the [slot route](#shared-native-roster-slot-plans).
  Unknown occupancy is not zero; incomplete evidence holds. On those routes,
  adapters never delete autonomously, from omitted desires, or from local
  creation ownership. Fresh occupancy, visibility, pin, minimum and
  completeness vetoes apply on both routes. With `nativeDynamicRoster:true`,
  [the host owns native removal](#host-owned-dynamic-native-roster).
   [R19](../decisions/layout-and-admission.md#native-workspace-adoption-and-r19),
   [G2](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-migration.md#b-reconciliations-and-open-points).

#### Host-owned adoption and native creation baseline

- Under `hostOwned`, adapters supply only native membership (`nativeWs`) and
  native desktop order/current; core derives logical bindings and adapters keep
  only live native-id/handle lookups, never their own native-to-logical table.
  Non-desktop current surfaces keep the retained logical view while desktop
  order is still used; fullscreen/system surfaces omitted from `order` are
  never adopted, and unknown membership holds its retained home rather than
  defaulting to the current desktop. Unlisted, unmapped ids yield unknown,
  never adoption; a still-retained binding resolves on a partial snapshot until
  complete removal prunes it.
- Native order wins after host-owned creation or reorder. Identical spanning
  lists form one logical workspace set (shared mode fully supported;
  separate-view modes degrade with an adapter warning). Missing/partial lists
  never prove deletion; complete vanished ids are removals, never renames.
  Generations re-adopt from fresh observation. Sticky stays float-only over all
  managed workspaces of its owning output, never all outputs.
- Outside slot plans, `WorldReply.nativeCreations` (`NativeCreationDesire`:
  `{op, ws, out}`) alone authorizes native creation, at most once per stable
  operation id; an unbound row or ordinary trailing spare requests no creation.
  `WorldReport.creationAttempts` (`NativeCreationAttempt`:
  `{op, ws, out, setter, before, after, created, attemptMs}`) carries raw
  execution evidence, not a binding. `before` is sampled immediately before the
  write and `after` is the first successfully observed full post-call order
  (keep locally until readable without inventing an empty order). Hybrid
  correlation: a host-correlated `created` binds that fresh native id once;
  without causal proof (e.g. macOS where `created` stays null), an ambiguous
  addition or multiple outstanding creations hold `AmbiguousCreation` with no
  blind re-create. An attempt withdraws execution work; unchanged redelivery is
  idempotent and changed evidence, refusal, or invalid timing holds.
- Released-source migration: release the source binding after positive arrival
  or explicit close/newer off-output proof (never an absent-occupant guess;
  refusal rollback retains backing) and adopt the unbound source desktop as a
  fresh empty logical workspace at authoritative native-order position.
  Incomplete native lists or pending creations defer cleanup independently.
- Host-hidden windows (e.g. KDE inactive Activity, macOS `Cmd+H`, native
  `hidden`) project through `minimized=true` (or `hostHidden` where carried):
  they retain workspace occupancy (preventing trailing/native desktop removal)
  and are excluded from frame/clear writes, ordinary focus/send, and
  close-reflow, while whole-workspace migration, output removal, and
  already-pending transfers may still relocate membership without unminimizing
  or writing geometry.

#### Native-only retirement with per-output rings

With `nativeDynamicRoster:false` outside the slot route below, keep existing
backing and `exist:false` retirement authority, including for linked `shared` on
a native shared roster and effective `shared` with an all-output-only selector.
For independent host-owned rosters, logical ring removal and native deletion
are separate operations. A native desktop can remain on the host after its
empty, unshown logical workspace leaves the ring. `equalCount` keeps equal
logical ring lengths as an ordinary-empty pruning exception; eligible padding
prunes when the longest ring shrinks. This says nothing about shared native
identity or the adapter's native minimum-count floor.

KDE declares true in both native selector modes. Output-local macOS Spaces and
the tiler-owned Windows workspace route declare false. This required connection
shape must be adopted by every adapter; old strict readers reject an amended
handshake until updated. These declaration updates do not establish native port
acceptance or adopt the separate close-focus amendment.

- Core continues publishing an existing workspace row with `exist:false` and
  `bind` naming that native desktop for each locally retired output/native pair.
  The removed logical `id` identifies the absence record, not a live binding or
  ring member. These records follow live ring rows, are never trailing spares,
  and do not contribute to logical ring count or occupancy. No new wire key,
  format, version or platform selector is introduced.
- Core retains the absence record until complete native deletion evidence or
  positive evidence on that output clears it: native current selection or an
  observed window on that output/native pair. Ordinary adoption then supplies a
  fresh logical identity at its position among the output's live native-backed
  ring rows. Global occupancy counts alone are not output-local arrival evidence.
  Existing settled migration source-release adoption remains operation-scoped:
  only the migrated workspace's vacated source bindings clear before fresh adoption.
- Retirement records retain existing scope, freshness, readability and hold
  fences. Core does not retire displaced or held units. A native still backing a
  live workspace on another output is protected from deletion; a retirement
  record does not authorize destruction of that live backing.
- The adapter rechecks all native occupants, any-output visibility, protection,
  completeness and its minimum-count veto before deleting. Native floor padding
  is adapter-owned: bootstrap may create native desktops up to its minimum,
  which core adopts from ordinary native observations. This is distinct from
  ordinary spare backing, which still requires explicit core creation desires.
- Surviving native IDs, not host ordinal numbers, identify backing. Native
  renumbering never authorizes relocating occupants to compact gaps. Existing
  migration-release adoption and displaced-workspace handling are unchanged.

[User decision 2026-11-10](../decisions/contract.md#native-only-retirement-intent).

#### Host-owned dynamic native roster

With `nativeDynamicRoster:true`, the host is the sole creator and pruner of
native workspaces. Core adopts observed additions. An empty native that is
still present stays in applicable logical navigation; core does not hide it
locally or record a native retirement tombstone. Core publishes no native
creation, append or `exist:false` desires on this route.

- Complete, non-empty native order evidence can remove an unbound logical row
  that has lost its backing, including an unbacked bootstrap fallback once the
  native roster is adopted. Partial evidence does not prove disappearance.
  Occupancy, holds and static-secondary projection fences still apply.
  Removed views fall back to an eligible surviving row. Retained view and
  window transfers targeting vanished backing retire along with dependent
  selection and focus work; incomplete evidence cannot retire them for absence.
- `SelectTrailing` and `SendNumbered(0)` can reuse an eligible observed spare
  with the existing adjacent-spare guard. If the command would need unobserved
  backing, refuse only that command with `selection-unknown` or
  `send-target-unknown`, respectively. Do not create a row or retain the command
  to replay or retarget later. Selection preview treats the same target as
  unknown. Explicit static-secondary selection still refuses with
  `view-output-unknown` first.
- Roster authority is fixed by the handshake. GNOME reflects the stock
  `dynamic-workspaces` setting and leaves it unchanged. A toggle requires a
  fresh handshake, replacing the engine and generation; old attempts cannot
  cross into the new lifetime. There is no per-report toggle.

[GN4 amendment, User 2026-12-19](../decisions/gnome.md#gnome-workspace-strategy-01-vs-post-01).

#### Shared native roster slot plans

Applies only with `hostOwned:true`, `sharedNativeRoster:true`, an independently
writable per-output selector and effective `per-output-local` or
`global-unique`. Linked `shared` and all-output selectors do not run this plan;
see [scope and portability](../decisions/workspaces.md#workspace-scope-vocabulary).

- Core retains a settled epoch with the ordered native IDs and each output's
  real-row or tail-padding projections. A desired plan is separate until proved.
  Padding is not a `WorkspaceDesire` logical row, spare or occupancy owner.
  Core computes the plan before publication using accepted projected membership
  and views for lifecycle; unproved native facts remain preconditions, not
  predicted arrivals. The [slot decision](../decisions/workspaces.md#dynamic-workspace-lifecycle-and-kde-pager-backing)
  governs the count, append-only growth and order-preserving shrink.
- A retained plan binds a stable operation and stable step identities to its
  settled epoch and issuing generation/revision. It names the exact baseline
  roster/order and selector currents, desired projections, explicit append slots
  and removal IDs, exact window lifetimes and native membership/view preimages
  and targets, and the dependencies between steps. A dependent target in a
  newly appended slot resolves only from exact correlated creation proof,
  never a guessed ID by number or name. No per-output tombstones or spare
  fan-out authorize native mutations on this route.
- Preflight requires complete, exact raw occupancy evidence on affected
  source, target and removal slots, including unmanaged occupants. Counts
  alone do not identify the windows. Require a complete native occupant
  witness or readable, deduplicated memberships that reconcile exactly with
  the occupancy totals; residual or unknown occupancy holds.
  Apply the [occupancy fences](../decisions/workspaces.md#dynamic-workspace-lifecycle-and-kde-pager-backing)
  to affected steps, not to a proven unchanged sibling occupant. Recheck
  generation, freshness, lifetime, writable scopes and native preconditions
  before setters; remove only above the floor with live global emptiness,
  no current selector showing that desktop and no protection.
- One publication and one apply is the clean synchronous target: append any
  required slots with exact creation proof, perform the authorized final member
  changes and verify arrival, switch only planned selectors and verify current
  before authorized focus, then remove proved-safe surplus and verify absence.
  Frame writes keep their independent authority and arrival gate. Separate
  setters are not a compositor transaction; final visibility and focus are
  the guarantee, not uninterrupted visibility. No dual-membership bridge.
  Arm correlated feedback and spend each step before native dispatch.
  Expected echoes do not waive freshness or external-input fences.
- Async arrival, refusal, ambiguity or external input stops dependent work.
  The adapter reports the actual prefix and readbacks, without substitution,
  rollback or autonomous recovery. Core matches each receipt's readbacks to
  the exact pending step, including kind, preimage, target and dependencies,
  before retaining it. It independently requires fresh native order,
  occupancy, same-lifetime membership and view proof before settling the plan.
  A refusal ends that operation's write authority. Replan only from fresh
  observation establishing the actual state, including any applied prefix;
  refusal is not evidence that the original roster is intact. When the
  refusal arrives with sufficient recovery evidence, do not immediately
  issue equivalent native work against the same state. An unproved step
  does not release a migration source or reinterpret a window through the
  desired mapping. A settled replay emits no mutations; unchanged publications
  never renew spent or possibly executed steps.

The optional v4 `rosterPlan` and `rosterFeedback` envelope keys are absent
when unused. A present value is a strict object, not `null`. All objects
below have exactly the indicated keys; counters are canonical quoted u64
decimals. `op` and `step` identify correlated authority; other IDs use
the usual v4 scalar validators.

| DTO | Exact shape |
| --- | --- |
| Plan | `{op,gen,rev,obs,baseline,currents,occupants,projections,slots,members,views,removals,focus}` |
| Baseline | `{epoch,order,projections}` |
| Projection | `{out,rows}`; `rows` contains logical IDs in a real-row prefix. |
| Current / home | `{out,native}` |
| Occupants | `{native,windows:[{win,out}]}` |
| Slot | `{kind:"existing",native}` or `{kind:"append",step}` |
| Member step | `{step,win,before:{out,native},out,target:Slot,deps:[step]}` |
| View step | `{step,out,before:native,target:Slot,deps:[step]}` |
| Removal step | `{step,native,deps:[step]}` |
| Focus | The existing `FocusRequest` object or `null`. |
| Feedback | `{op,gen,rev,steps:[{step,status,before,after}]}` |
| Readback (`before` / `after`) | `null`, `{kind:"order",order:[native]}`, `{kind:"home",out,native}`, or `{kind:"current",native}` |

`currents`, `occupants`, `projections`, `slots`, `members`, `views` and
`removals` are arrays. Native orders and slots cap at 25; output arrays
cap at 16, member steps and total occupant lifetimes at 10,000, and step
ID arrays at 10,066. Existing request/reply byte bounds also apply.
Readbacks preserve the setter's actual pre/post snapshots. `appended`
requires two orders whose only change is one fresh tail ID. `applied`
requires matching non-null readback kinds and either a changed home, a
changed current, or an order with exactly one deletion and preserved
survivor order. `refused` may carry `null` for an unavailable readback;
it ends the correlated plan, but its readbacks are not success receipts.
Core receives the typed status and both readbacks. It checks success
readbacks against the exact plan step, deriving an appended ID only from
that step's ordered proof and requiring the exact planned ID for removal.

## Commands and results

- The standalone JSON report carries at most one user command; the
  [Linux broker capture](#linux-broker-inline-command-batches) has a separate
  optional batch lane. Payloads carry only user choice or
  input-carried identity/coordinates; core resolves policy at execution. The
  experimental same-user scripting surface uses these same verbs on every
  platform, not a second engine route. [Payloads](../decisions/contract.md#command-payloads),
  [R18](../decisions/contract.md#scripting-command-surface-r18).

### Ordered command ingress

- Every platform uses one mandatory prepared core transition
  (`WorldEngine::handle_report_with_gate_and_prepare`), taking a fresh report
  plus an ordered list of `(command sequence, command)` pairs, empty when there
  are no queued commands. Wire inline `command` + `cmdSeq` normalizes to a
  proof-bearing first entry followed by the caller FIFO (128-entry total cap
  including inline).
- Structural invalidity on any batch entry (v4 vocabulary, subject/ID, or
  renderer-proof rules) refuses the whole batch before incorporation as
  `snapshot-invalid` / `command-invalid`. Duplicate or descending sequence
  numbers in a fresh ready batch refuse before incorporation as
  `snapshot-invalid` / `command-order-invalid` without sorting. Both
  whole-batch refusals emit no per-sequence dispositions and advance no
  high-water mark.
- Only the first submitted entry (normalized inline entry when present,
  otherwise the first queued command) may use the frozen pre-observation
  send/migration source; any later command resolves against post-incorporation
  state after prior commands, even if the first entry is consumed or refused.
- Report incorporation is reported explicitly via `ReportIncorporation`:
  `Incorporated` (fresh ready report adopted), `BootstrapIntentOnly` (valid
  report before readiness with no ready world authority), `Replay` (cached
  publication for an exact report retry, not a refusal, returning the cached
  reply and `NotRun` for any resubmitted batch), `NotAdmitted` (whole-capture
  pre-inspection refusal before queue inspection --
  owner/correlation/adapter/generation/capability/arrival/size/report-structure
  and stale/reused request fences -- returning empty dispositions without
  enumerating per-sequence receipts), and `Rejected` (inspected whole-report
  or batch refusal with no adoption or execution). Invalid or disordered
  inspected batches emit empty dispositions (`snapshot-invalid` with
  `command-invalid` / `command-order-invalid`); valid inspected post-inspection
  refusals (observation stale, preflight, row/operation caps, revision
  exhaustion, or later staged/bootstrap outbound gates) retain `NotRun`
  dispositions because queue validation already established the supplied
  identities.
  A stale inline entry reports `AlreadyConsumed` without suppressing fresh
  queued commands; a per-command refusal returns `Refused(kind)`, consumes its
  sequence, and rolls back only that command's partial changes.
- Mandatory outbound semantic and host-capability validation runs at final
  prepare on both ready and bootstrap paths before candidate adoption. Late
  semantic failures return unremembered `InvalidReply` (`reply-invalid`), and
  actual bound overruns return unremembered `Unavailable`; both leave authority,
  watermark, and parked FIFO untouched.
- User commands do not wait for batching. A ready command preempts any armed
  native-event debounce; the 120 ms debounce applies only to native-event
  bursts. An outstanding capture or filing acknowledgement still fences the
  next command capture to preserve ordering.

- The queued transport's command envelope is
  `{"v":4,"gen":G,"client":C,"clientCmd":"N","command":{...}}`, with optional
  `rendererInput` alongside `command` for a [rendered target](#presentation-and-renderer-input).
  When supplied it must be a `RendererInput` object, not null. Omit it for
  ordinary commands; existing command bytes remain unchanged. The broker
  carries the proof with its command and does not synthesise or restamp it.
- Queueing parks each command in FIFO order and fires the existing wake. For
  KDE shortcut ingress, KWin takes a native cut as it handles the shortcut,
  before filing. Commands may share an unsent cut only with continuous
  subject-relevant native state. Foreground or selector transitions, including
  proved-own ones, and gaps split the cut. Commands do not wait for batching.
- From the first filing of a shortcut segment until ready incorporation, the
  actuator sends only that segment's frozen cut or its exact replay, and
  files no later segment. Exact replay acknowledges the original cut without
  draining again. A coherent cut with a gap uses the conservative focus rule;
  an unprovable cut never falls back to later native focus. An irrecoverable
  filed cut requires generation reset, which also drops parked external work.
- The broker still drains the whole parked FIFO on fresh incorporation;
  external senders have no physical-key ordering promise. Commands arriving
  during capture park for the next batch. There is no queue-time execution
  or restamping of old evidence, and no wait for native application.
- KDE keys issuer command high-water marks and results by the authenticated
  unique D-Bus sender and client in the serving generation. At most 1,024
  live sender/client namespaces are retained; result eviction does not
  lower a live issuer's sequence floor. Only proved loss of that exact
  unique name on the serving bus retires its namespaces and results.
  Already-filed commands stay in FIFO order and execute without publishing
  results to the departed issuer. Authorization in flight for a departing
  sender cannot recreate its retired namespace; unrelated issuers are
  unaffected.
- For every window-targeting command below, `win:{"currentFocus":true}` selects
  core's current focus at execution, after preceding actions. An explicit id
  keeps its existing subject meaning. Empty `win` is allowed only on
  directional focus and still means genuinely no focused subject; missing or
  null `win` remains invalid. The object has exactly one key with boolean
  `true`; extra keys, false and other types refuse. Implicit maximize uses core-resolved focus instead of
  a settled-native-focus equality check; explicit maximize keeps its gate.
- The capture returns one final full actuator publication for the batch, while
  `handle_report_with_gate_and_prepare` returns `TransitionResult` (incorporation,
  deliverable `WorldReplyV4`, and sequence-keyed `Vec<BatchDisposition>`), and
  the broker retains queued command results on the requester-only
  `TakeCommandResult` lane (`MAX_SETTLED_RESULTS = 1024`). Native
  application keeps only the newest pending publication and follows the
  [normative apply rule](#normative-apply-rule).
  Superseding native work never discards incoming `closed` or attempt evidence.
  [Rapid-input decision](../decisions/commands.md#kde-rapid-input).

### Linux broker inline command batches

`DescribeWorld` accepts optional `inlineCommands` alongside `report` in
the outer v4 capture envelope:

```jsonc
{"v":4,"adapter":"actuator-1","gen":"gen-seq-1","source":"src-2","sourceSeq":"2","nativeInvalid":"2","report":{...},"inlineCommands":[{"op":"focus","win":"win-b"},{"op":"toggle-maximize","win":{"currentFocus":true}}]}
```

- Only the authenticated same-UID owner of the selected compositor name
  can call `DescribeWorld`. The array carries existing [v4 command objects](#worldcommand-payloads),
  not queue envelopes or producer command counters. Each entry may add
  `rendererInput` to that same object; it must be a `RendererInput` object,
  not null. Omission leaves that entry unproved as before. The broker keeps
  the proof paired with the command and does not synthesise or restamp it.
  Null and non-array `inlineCommands` refuse. Omitting the array or sending
  `[]` preserves the existing reply shape and encoding. There is no version
  bump. KWin sends shortcut
  segments inline; external senders keep the queue lane. An irrecoverable
  inline cut the broker never admitted drops alone without generation
  reset ([KDE rapid input](../decisions/commands.md#kde-rapid-input)).
- The broker validates every entry before dispatch. If the parked FIFO and
  inline array together exceed 128 entries, the whole capture refuses as
  `queue-full`. Invalid inline input refuses in-band without rotating the
  generation. Neither case runs or parks any inline command, advances the
  capture sequence floor, nor drains the external FIFO.
- A fresh ready capture incorporates native facts once, then executes the
  parked FIFO followed by inline commands in array order, publishing one
  final desired world. A semantic refusal of one command does not stop
  siblings. Inline work has no external queue entry, wake, or take result.
- A nonempty inline array adds `inlineResults` to the bound capture reply,
  with one closed object per input position: `{"outcome":"ready","result":R}`
  (`R` is a command result or null), `{"outcome":"failed","kind":K,"message":M}`,
  or `{"outcome":"not-run"}`. A valid pre-ready bootstrap incorporates its
  bootstrap intent and returns `not-run` for every entry without retaining
  any of them. There is no top-level `result`. The actual reply, including
  inline outcomes, must fit 4 MiB before the transition can commit.
- A whole-capture refusal does not execute or retain inline work or drain the
  parked FIFO. Exact remembered source replay returns the same bound bytes,
  including `inlineResults`, without executing again. Reused sources with
  different bytes, stale sources, and generation or adapter mismatches refuse
  under the existing capture binding rules.

### WorldCommand payloads

| `op` | Other keys and types | Null/absence | Meaning/source |
| --- | --- | --- | --- |
| `focus` | `win`: WindowId or current-focus object | no | Explicit-id or execution-time focus; ignored direction removed (R6). |
| `send` | `win`: WindowId or current-focus object; `out`: OutputId; `ws`: WorkspaceId; `follow`: bool | no | Explicit destination on the window's own output; a different-output `ws` is refused (`operation-refused`). Cross-output moves use `send-directional`. |
| `select-workspace` | `out`: OutputId; `ws`: WorkspaceId | no | Explicit logical selection, unchanged. |
| `select-detached` | `surface`: DetachedRef; `renderedGeneration`: `gen`; `renderedRevision,renderedObservationSeq`: Counter | no | Explicit selection of an unhomed detached pager slot. Requires `detachedFullscreenView`. Core checks the exact rendered publication, physical source and member lifetime against fresh evidence; it does not select a logical workspace. |
| `select-numbered` | `out`: OutputId; `index`: integer 1..9 | out nullable | Core resolves implicit output. |
| `select-relative` | `out`: OutputId; `delta`: integer -1 or 1 | out nullable | Relative ring selection. |
| `select-previous`, `select-trailing` | `out`: OutputId | out nullable | Existing planner selection. |
| `send-relative` | `win`: WindowId or current-focus object; `source`: SendSource; `delta`: -1 or 1; `follow`: bool | no | Core resolves retained source. |
| `send-numbered` | `win`: WindowId or current-focus object; `source`: SendSource; `index`: integer 0..9; `follow`: bool | no | 0 retains trailing-send meaning. |
| `set-workspace-tiling` | `out`: OutputId; `ws`: WorkspaceId; `tiled`: bool | no | Explicit requested state. |
| `toggle-workspace-tiling` | `out`: OutputId; `ws`: WorkspaceId | both or neither | Toggle retained core state. `out` and `ws` are given together or both left out. When both are left out, core uses the active output and the workspace it's showing. Giving only one is refused. |
| `migrate-workspace` | `from,to`: OutputId; `ws`: WorkspaceId | no | Distinct outputs, stable logical id. |
| `focus-directional` | `win`: WindowId or current-focus object; `direction`: Direction | win may be empty, never null/missing | Empty means genuinely no focused subject; object selects core focus. |
| `move-directional` | `win`: WindowId or current-focus object; `direction`: Direction; `sameAxis`: SameAxisMove | no | Shared core route including macOS. |
| `send-directional` | `win`: WindowId or current-focus object; `direction`: Direction; `follow`: bool | no | Core resolves destination. |
| `migrate-directional` | `direction`: Direction | no | Action source, no retained-window-home source. |
| `toggle-maximize` | `win`: WindowId or current-focus object | no | Existing command and result kept. |
| `toggle-float` | `win`: WindowId or current-focus object; `rect`: Rect | rect nullable | Explicit placement stays input-carried. KDE sealed implicit toggles carry `rect:null`; ordinary unfloat can save only the resolved lifetime's eligible cut frame (already settled floating, known nonfullscreen, and unchanged by earlier batch commands), otherwise retaining the saved placement. |
| `toggle-orientation` | `win`: WindowId or current-focus object | no | Promoted live operation. |
| `resize` | `win`: WindowId or current-focus object; `direction`: Direction; `mode`: resize token; `press`: integer | no | Existing promoted payload, no resize-policy change. |
| `set-fullscreen`, `set-sticky` | `win`: WindowId or current-focus object; `value`: bool | no | New neutral on/off state intent. |
| `toggle-fullscreen`, `toggle-sticky` | `win`: WindowId or current-focus object | no | Core resolves toggle. |

- `Direction = left/right/up/down`; `SameAxisMove = group-with-neighbor/swap-with-neighbor`;
  resize tokens remain `inwards/outwards/horizontal/vertical`, with the existing
  integer `press` validation. [Command codec baseline](../../crates/tiler-protocol/src/world_protocol.rs),
  [R6](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-159-186).
- `SendSource` keeps its existing object encoding below, exactly one arm.
  Remove `home-then-cached-live`. Implicit source resolves
  frozen pre-observation retained home first, then action foreground, pointer,
  cache, known-registry order; migration uses action context only. Stale chosen
  source refuses, never retargets. [Send source](../decisions/contract.md#send-source-fallback).
- Remove `switch-view` and `operation`. Do not promote direct nested
  drag-preview/drag-drop/pointer-resize or maintenance/duplicate move/focus/send
  routes. Native gesture lifecycle remains unchanged; live drag preview rides
  the retained nullable wire `dragPreview` slot (Rust `WorldReplyV4.drag_preview`) rather than
  `CommandResult`.
  [R6](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-159-186).

| SendSource key (exclusive arms) | Type | Null/absence | Meaning |
| --- | --- | --- | --- |
| `explicit` | OutputId | no; implicit absent | Genuinely semantic source output. |
| `implicit` | `home-then-action` | no; explicit absent | Sole retained fallback chain. |

### Window-state policy

- Maximize/fullscreen/sticky go through core on every host. Sticky is float-only
  across managed workspaces of the owning output, never all outputs. Sticky-off
  preserves previous float/tile intent; float-on while sticky always tiles; both
  land on current workspace. Neutral fullscreen exit requires known exitability,
  not only tiler ownership. Unknown fullscreen state stays untouched. Windows
  app-owned exits remain refused until each [baseline case](../changes/windows-fullscreen-exit-baseline.md)
  is accepted. Bindings do not change; Alt+Enter stays app-owned. macOS sticky
  native-Spaces behavior remains unsupported until its route is proven.
  [R14](../decisions/contract.md#window-state-commands-r14).
- Fullscreen-on from maximized enters immediately: maximize and fullscreen are
  independent overlays. Ordinary fullscreen exit returns to retained maximize.
  For settled maximize, the native route issues no unmaximize on entry or extra
  maximize on exit; host flag retention remains a native acceptance gate. A pending,
  unattempted native maximize-on/off target is retained but held while a newer
  fullscreen-on is pending or active, even before raw facts change, then applied
  after exit. The latest maximize command's requested state is the exit destination;
  no unordered same-reply Fullscreen=true plus Maximized write authority is allowed.
  The composed route keeps its owned maximize bit and recomputes the work-area
  frame on exit. Explicit R-MAX-11 clear-before-maximize replacement is separate.
- Sticky command support is semantic: nativeSticky permits native sticky
  StateTarget/StateAttempt actuation. Without nativeSticky, windowSuppression
  permits core to compose visibility across its managed workspaces from retained
  sticky intent, persisting stickyPrior in the opaque record. No native sticky
  target, attempt or projected fact is fabricated: WindowFact.sticky must be
  null when nativeSticky=false (non-null is a conflicting-fact row hold).
  Core emits no sticky StateTarget on that route (a reply containing one is
  invalid); unsolicited sticky attempts
  are conflicting-fact attempt rows, not completion. Commands reject with
  state-unsupported only when both routes are absent; per-window suppression
  unreadability/recovery gates still hold the affected visibility lane. This
  retains Windows sticky behavior without native actuation. W3 is a technical
  resolution approved 2026-11-02, not an all-Spaces or implementation claim.
- Maximize has the same native/core-composed ownership split: maximize=true
  retains the existing native overlay route unchanged (KDE/Windows); maximize=false
  with frame writes available selects core composition (macOS). Core owns a
  lifetime-local overlay bit, retains slot/share/allocation without sibling reflow,
  and publishes frame=output work area under frame authority. Clear restores the
  retained tile allocation or retained float placement; the overlay frame never
  becomes the saved float placement. Core emits no maximized StateTarget on this
  route (a reply containing one is invalid); unsolicited native maximize attempts
  are conflicting-fact attempt rows, not completion. WindowFact and
  PresentationIngress maximized remain null; a non-null value holds the conflicting
  row. No adapter-owned maximize path is permitted on any host.
- A composed maximize request with unavailable frame authority is refused using
  the existing applicable refusal gate; overlay intent stays unchanged. The
  request is not deferred or automatically composed when authority returns: a
  fresh press is required. This applies existing refusal precedent, with no new kind.
- External user move/resize clears composed maximize; do not infer a user action
  merely from delayed/clamped frame readback. macOS Window-menu Zoom is ordinary
  frame drift, a host limit rather than a synthetic native maximize fact.
  Born-maximized is undetectable on the composed route, so admission is ordinary.
  Orderly restart drops the bit and returns the window to base; it is not persisted
  in opaque intent and adds no M3 storage/recovery dependency.
- Composed maximize follows the same overlay directional-focus/move policy:
  directional focus skips same-output siblings, and directional move clears the
  core bit locally before ordinary move policy, without native clear/readback.
  For a composed-maximized float directional move when the screen or work area
  is missing, or half-snap geometry is unavailable: retain the bit, emit the
  existing directional refusal, mint no placement token and perform no deferred
  clear on recovery; a fresh move may clear. Once geometry resolves, the local
  clear precedes ordinary constraints; a constraint refusal restores the
  retained base with one authorized token. Exact native/reference timing
  remains TBD. B9 intentional unfloat clears the bit locally before fresh
  admission, with no observe-clear wait. R-MAX-11 first exits native fullscreen under existing
  exitability/observation rules, then composes; unconfirmed exit grants no frame
  write. Fullscreen precedence and all safety/arrival gates remain unchanged.
  Sends/output transfers preserve the bit and recompute the destination work-area
  frame under destination authority; work-area changes recompute it in place.
  [Overlay decision](../decisions/window-state.md#fullscreen-and-maximize-overlays),
  approved 2026-11-03. Reassess after the full contract rearchitecture and platform
  ports if jank/issues appear; this specifies intent, not implementation/native proof.

### CommandResult and diagnostics

- An accepted report always incorporates its trustworthy observations, even if
  its command is rejected. `WorldReplyV4` carries no `result` field;
  per-command outcomes are returned only on the issuing
  `TransitionResult.dispositions` (`Vec<BatchDisposition>`) and retained per
  requester on the broker `TakeCommandResult` lane (`MAX_SETTLED_RESULTS = 1024`).
  `CommandResult` keeps `Float`, `Migration`, `Directional`, `Maximize`, and
  `Rejected {kind}` (`CommandResult::DragPreview` is removed; no Applied/NoOp
  wrapper). `null` in a settlement/take payload is permitted for successful
  snapshot-only commands, not a universal no-op label.
  [Outcome decision](../decisions/contract.md#command-outcome-in-reply).

| Changed/new record | Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- | --- |
| `CommandResult::Rejected` | `op` | `rejected` | no | Accepted-report command rejection. |
| | `kind` | CommandRejectKind | no | Closed reason, no adapter fallback. |
| `CommandResult::Directional` | `op,outcome` | `directional`, DirectionalOutcome | no | Existing variant/tokens. |
| | `win,rect,cause` | WindowId, Rect, DirectionalCause | yes | Existing nullable fields; cause now closed. |
| `OperationEvent` | `win,kind,op,outcome` | WindowId, `clear/float`, Id, OperationOutcome | no | Latest completed phase, unique by `(win,kind)`; kind must agree with outcome. |
| | `cause` | OperationCause | empty | Existing empty sentinel, closed nonempty values. |
| `RowDiagnostic` | `scope` | AuthorityScope | no | Narrow held scope. |
| | `row` | `screen/window/native/attempt/presentation` | no | Affected lane. |
| | `id` | Id | yes | Identifiable row; invalid identity refuses envelope. |
| | `kind` | `unreadable/invalid-fact/conflicting-fact` | no | Typed diagnostic, not a policy verdict supplied by adapter. |

- `CommandRejectKind` retains command failures:
  `focus-unknown,send-target-unknown,send-window-unknown,send-refused,view-output-unknown,view-target-unknown,transfer-in-flight,direction-invalid,scope-held,selection-unknown,migration-refused,operation-refused,tiling-target-unknown`;
  R14/input adds `state-unsupported,state-unknown,fullscreen-not-exitable,stale-render-target`.
  Envelope failures are not command outcomes.
  [Existing kinds](../../crates/tiler-core/src/world_engine.rs), [R13](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-103-122).
- `DirectionalCause` is `no-target,unknown-window,focus-present,no-source,no-adjacent-output`.
  `OperationCause` is `CommandRejectKind` plus
  `baseline-non-subject,closed,constraints,early-verdict,external,fixed,floating,homing-loss,invalid-direction,invalid-geometry,non-subject-focus,refused-with-unmaximized,sticky,tiling-changed,topology-unreadable,unknown-output,unknown-window`.
  These are typed diagnostics, never behavior inferred by parsing ids.
  [Directional producers](../../crates/tiler-core/src/world_operations.rs),
  [clear](../../crates/tiler-core/src/world_clear.rs), [born](../../crates/tiler-core/src/world_born.rs),
  [float](../../crates/tiler-core/src/world_settle.rs).
- The new typed effect-cause spelling `focus-follows-cursor` names the existing
  ffc producer, not a new focus route. `focus-unknown` is the existing by-id
  rejection; `focus-present/no-source/no-adjacent-output` are existing no-focus
  directional result causes. [Source checks](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-migration.md#milestone-3-source-checked-corrections).

## Desired world and intent

### WorldReply

| Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- |
| `v,adapter,gen,req` | 4, Id, generation, Id | no | Exact issuing request/lifetime. |
| `obs,rev` | Counter | no | Based-on observation; globally monotonic desired revision. |
| `ready,consumed` | bool | no | World readiness; repeated command incorporated, not re-executed. |
| `scopes` | ScopeStatus[] | no | Every known scope's authority. |
| `workspaces,outputs,windows` | WorkspaceDesire[], OutputDesire[], WindowDesire[] | no | Full desired snapshot, not a diff. |
| `transfers` | TransferTarget[] | no | Retained transfer correlations. |
| `focusRequest` | FocusRequest | yes | Required nullable retained request for every cause. |
| `dragPreview` | DragPreviewV4 | yes | Required nullable retained identity-bound drag-preview overlay state (`{id,rev,domainOut,domainWs,sourceOut,sourceWs,rect,hover,win}` on the wire; Rust `WorldReplyV4.drag_preview`). |
| `gestureSettled` | GestureSettled | yes | Retained latest core mutation outcome, not native completion. |
| `operationSettled` | OperationEvent[] | no | Complete retained latest clear/float outcomes keyed by `(win,kind)`. |
| `nativeCreations` | NativeCreationDesire[] | no | Explicit native creation authority on the existing route; the approved slot route authorizes appends through its retained plan. |
| `warpRequest` | WarpRequest | yes | Required nullable retained cursor-warp request, frozen at mint; at most one per reply. |
| `presentation` | WorldPresentation | no | Full accepted rendering publication. |
| `intentDesired` | IntentDesire[] | no | Complete retained per-window storage targets, including explicit clears. |
| `switchSettled` | SwitchEvent[] | no | Complete retained latest transfer/view parent outcomes keyed by `out`. |
| `diagnostics` | RowDiagnostic[] | no | Narrow held-row errors. |
| `rosterPlan` | SharedRosterPlan | omit, never null | Retained authority to mutate the shared native roster, only on the slot route. |

- Within each projected tiled `(out, ws)` domain, rows are in bytewise `win`
  order. Domain traversal and the interleaving of other lanes are unchanged.
  Consumers must match rows by `win`, never by index; deterministic ordering
  keeps the KWin application prefix the same across routes when freshness
  changes stop application.

- Only controlled property authority authorizes that property's writes. Held,
  untouched, missing rows and retained geometry authorize nothing. Floating
  rows never imply frame writes: ordinary floats retain native frames; explicit
  `frame_op` names one-shot float placement. Core-composed maximize and its base
  restore instead use explicit `frame/frame_auth` authority, including for a
  floating subject; no native-state target or extra wire bit is needed. The
  floating diagnostic never substitutes for or vetoes that explicit authority.
  `float_origin:capacity` is diagnostic only. Create, member, frame and state
  authority stay distinct.
  [Desired-state authorization baseline](#desired-state-authorization-baseline),
  [state-centric decision](../decisions/contract.md#state-centric-contract).

### Desired-state authorization baseline

- Core publishes one full desired-state snapshot per accepted report
  ([`world_publish.rs`](../../crates/tiler-core/src/world_publish.rs)). Omission
  inside a held scope authorizes nothing; every known scope carries an explicit
  `ScopeStatus` (`Controlled`, `Untouched`, or `Hold` with a `HoldReason`:
  unreadable, incomplete-inventory, gesture-barrier, refused-target,
  ambiguous-creation, occupied-removal, constraint-clamp, minimized).
- `WindowDesire` keeps frame and membership authority independent so float,
  excluded, and game rows can authorize membership without authorizing frame
  writes. `frame_op` (`op-<cmdSeq>`) authorizes at most one explicit
  float-placement write (`None` on a float row authorizes no float write);
  repeatable tiled reconcile is separate (a `Controlled` tiled scope with an
  allocation actuates mismatch corrections under the clamp/suppression lane in
  `world_frames.rs`). A correlated float-placement attempt spends the token
  even if the retained target is still awaiting settlement. One-shot
  frame/state/clear tokens clear on confirmation, proven refusal,
  supersession, close, newer intent, or generation reset and are never
  re-actuated.
- `WorkspaceDesire` publishes stable logical id, owning output, scope, order,
  planner-owned tiling mode, and removal eligibility (`exist:false` is removal
  eligibility only after re-checking occupants, pins, and minimum count;
  unknown occupancy keeps). `native_binding` carries an adopted native id only
  under `hostOwned` for that observed output; unbound spares and default
  native-free rows carry empty/`None`.
- `OutputDesire` publishes the retained logical view target (informational
  retained view, never a focus command) and the current view's tiling mode.
- `TransferTarget` rows stay outstanding until confirmed by observation,
  superseded by newer external input, or settled by proven refusal;
  possibly-executed evidence holds without re-actuation.
- Reconnect receives the current accepted presentation with no replay of
  transient command dispositions; presentation/query/command authorization
  remains separate from exclusive report/actuator authority.

- The approved [slot-plan authority](#shared-native-roster-slot-plans) is
  retained with the desired publication, not derived from workspace rows or
  a reply omission. This section specifies its semantics, not a new wire key
  or an implemented codec shape.

- Occupants of a floating-mode workspace, including minimized occupants,
  publish `floating:true` with empty `float_origin`. This describes the scope's
  classification, not per-window float intent or frame/membership write
  authority; minimized holds remain. Retiling must not feed this classification
  back as retained explicit float intent. See the
  [workspace-mode decision](../decisions/workspaces.md#per-workspace-tiling-floating-and-bindings).

### Changed desired rows

| Record | Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- | --- |
| `ScopeStatus` | `scope` | AuthorityScope | no | Typed authority target. |
| | `auth,reason` | ScopeAuthority token, HoldReason | reason empty outside hold | Existing flattened encoding. |
| `WorkspaceDesire` | `id,out` | WorkspaceId, OutputId | no | Logical identity and owner. |
| | `bind` | NativeWorkspaceId | empty | Existing unbound sentinel. On the slot route, a published target binding is descriptive only, not settled evidence or setter authority. |
| | `scope` | AuthorityScope | no | Typed owning scope. |
| | `order,mode,exist,hold` | integer, TilingMode, bool, HoldReason | hold empty if none | Existing ring order/mode/removal eligibility. |
| | `trailing` | true | omit unless true | Existing explicit spare designation. |
| `WindowDesire` | `win,out,ws` | WindowId, OutputId, WorkspaceId | no | Exact lifetime and core home. |
| | `alloc,frame` | Rect | yes | Existing allocation/effective frame. |
| | `frame_auth,frame_hold,member_auth,member_hold` | authority/reason pairs | hold strings empty if none | Existing independent geometry/membership authority. |
| | `frame_op` | Id | empty | One-shot explicit float placement. |
| | `floating,float_origin` | bool, FloatOrigin | origin empty if none | Existing classification diagnostic. |
| | `cmdSeq` | Counter | yes | Explicit command correlation for the frame target. |
| | `visibility` | VisibilityTarget | yes | Composed visibility target, not row-presence permission. |
| | `visibility_auth,visibility_hold` | authority/reason pair | reason empty if none | Independent visibility lane. |
| | `state` | StateTarget[] | no | Independent native-state targets. |
| `VisibilityTarget` | `shown` | bool | no | Desired shown state; never native unminimize. |
| | `rev` | Counter | no | Existing world revision at target authorization; retained across observation-only replies. |
| | `fallback` | bool | no | Core permission for hide-only fallback after failed/unproven focus, false for shows. |
| `StateTarget` | `property` | `fullscreen/maximized/sticky/above` | no | Independent native property; above is persistent project stacking. |
| | `value` | bool | no | Core-resolved target. |
| | `auth,reason` | authority/reason pair | reason empty if none | This property only. |
| | `cmdSeq` | Counter | yes | Command correlation, not parsed operation text. |
| | `automaticClear` | literal `true` | omit otherwise | Allowed only on `maximized` with `value:false`. Selects the directional/born clear actuation guards; no operation ID. |
| `TransferTarget` | `op,kind,win,out,ws,follow,held` | Id, TransferKind, WindowId, OutputId, WorkspaceId, bool, bool | win empty except window kind | Existing window/view/migration target shape. |
| | `cmdSeq` | Counter | yes | Original command sequence, null for commandless work. |
| | `parent` | Id | yes | Explicit parent operation id for a paired migration source-refill view; null everywhere else. Both `op` and `parent` are bounded opaque ids with no spelling guarantee; never parse or infer the relation from `op`. |
| | `detachedDestination` | `{surface:DetachedRef,member:WindowId}` | required nullable | Permitted only for an explicit standalone `view` with `follow:false`, `parent:null`, non-null `cmdSeq` and matching `surface.out`. Any malformed grant rejects without actuation. |

- Retained View identity is `(op,out)`; repeating its operation on distinct
  outputs is not a duplicate. Other transfer kinds keep operation identity.
  Detached destinations may be minted by ordinary `SelectWorkspace`,
  `SelectNumbered`, `SelectRelative`, `SelectPrevious` and `SelectTrailing`
  for retained homes, or by `SelectDetached` for an unhomed pager slot.
  For the unhomed selection, the transfer's logical `ws` is only a
  correlation anchor; it does not grant a Home or change the Desktop view.
  An already-current exact detached selection emits a redundant batch
  disposition identifying the frozen destination, not a transfer or focus
  request. No GlobalUnique swap-plan view (even an empty swap plan) is
  eligible. Adapters validate the grant shape, not infer command provenance.

- V4 `WorkspaceDesire` row uniqueness is keyed by `(out,id)` in both
  reply codecs. Shared mode may repeat one logical id on different outputs;
  repeating the same pair refuses with `duplicate-workspace`. This preserves
  the shared ring without relabel/dedup; reference/native external row-identity
  counterparts remain TBD. [Decision](../decisions/workspaces.md#workspace-scope-vocabulary).

- On the slot route, native member and view steps require explicit plan/step
  correlation and exact native preimages and targets. Existing transfer
  correlations still identify the logical command, when there is one; a
  membership step relocating an existing occupant for backing alone is
  commandless, not a fabricated logical send or `cmdSeq`. A selector step can
  change native target even when its logical view is unchanged.

- StateTarget is native actuation only: maximized requires maximize=true, and
  sticky requires nativeSticky=true. Core-composed maximize uses the existing
  controlled frame lane, never a maximized target, attempt or projected native
  fact. `CommandResult::Maximize` remains the existing shape and describes the
  core-resolved toggle, not native completion or independent write permission.

- Directional and born maximize clears publish `state` targets with
  `property:"maximized"`, `value:false`, and `automaticClear:true`. The
  target's `cmdSeq` is the originating requester sequence for directional
  clear and null for commandless born clear. KDE uses the synchronous
  automatic-clear setter with fresh safety, homing and frame checks and no
  preimage write; ordinary explicit maximize targets omit the marker and
  keep the durable preimage executor. Native feedback does not echo the
  marker. Renderer projections omit the automatic state target entirely.
  Core retains the continuation and requester provenance; the
  `operationSettled` kind and operation identity are unchanged.

- Scope authority (`ScopeStatus`) and row authority (`WindowDesire`) are
  independent: scope authority gates scope-level actuation (including
  migration view/refill follow), while per-row `frame_auth,frame_hold` and
  `member_auth,member_hold` govern geometry and membership writes separately.
  A carried float or minimized member under an active retained
  transfer with `kind: "migration"` targeting its published `(out,ws)` carries
  `member_auth: controlled` (unless narrowly held) while preserving
  `frame_auth: untouched` (or `hold/minimized`). Actuators must require
  row-level `member_auth: controlled` with empty `member_hold` before either
  output or membership writes; already-homed live readback still proves arrival
  without a setter, and an unhomed unauthorized row must neither disappear
  from membership proof nor release follow/refill view switches or premature
  operation dispatch.

### Retained settlement outcomes

- User 2026-11-14: the required `gestureSettled`, `operationSettled` and
  `switchSettled` fields project complete current outcome state without draining.
  Bootstrap is null/empty. Gesture is one nullable `{id,committed}` slot per
  `(adapter,gen)`; only a newly incorporated terminal replaces it. Consumed/stale
  replay cannot regress identity or change its original verdict; preserve genuine
  first unbound terminals and existing active-gesture cancellation predicates.
- Operation rows are `{win,kind,op,outcome,cause}`, unique by `(win,kind)`,
  with closed `kind:"clear"|"float"` agreeing with the existing outcome vocabulary.
  Clear and resumed float can share an `op` and retain both phase outcomes.
  Switch rows are `{out,op,outcome,failed,focus,fallback}`, unique by the existing
  terminal stager's owning output, not a claim that only one output is affected.
  No id parsing, new operation identity or synthetic superseded-success outcome.
- Q1 A: starting pending successor work leaves the preceding completion readable;
  only the successor's terminal replaces it. Match `id/op`, never infer completion
  of pending work from an older outcome. Different keys cannot erase one another.
  Repeated/consumed commands and commandless publications retain outcomes in stable
  key order; latest-wins is not a guarantee of every historical terminal.
- Q2 A: retain through holds, minimize and incomplete omission; remove operation
  outcomes with proven window lifetime end and switch outcomes with output departure.
  Close/departure terminals may never be visible: that part of the previous
  terminal-delivery contract is explicitly retired. Core emits trace-level
  diagnostics carrying final dropped outcomes without eager disabled-trace
  formatting. No departed summaries. Absence proves no verdict and grants no
  authority over replacement lifetimes. Gesture survives subject close within its
  generation. Fresh handshake/new generation clears all outcomes.
- The existing 1,024 operation-row and 1,024 switch-row section caps and independent
  4 MiB reply bound cover whole retained projections, failed lists and pending
  reservations. Both operation phases share the cap. Reserve before admission,
  refuse overflow transactionally, never truncate or evict unrelated outcomes.
  Reservations budget accepted obligations, not another delivery owner.
- Outcomes describe completed core accounting only. They never authorize setters,
  unspend dispatches, release arrival barriers, replace raw attempt receipts or
  strengthen existing native-completion predicates.
- KDE broker accepted envelopes require nullable
  `gestureSettledAssoc:{instance,serial,coreId}`, distinct from current-ingress
  `gestureAssoc`; rejected/connection-error envelopes require it null. Core payloads
  contain no native identity. Broker pins the verified active gesture association
  and latest terminal association independently of normalization-cache eviction,
  reconciles only accepted transitions and preserves them on transport reconnect.
  Fresh handshake resets both. Missing originating identity stays null, never
  recovered from id prefixes or unrelated ingress.
- Every KDE settlement consumer matches retained terminal/association against the
  currently pending native FIFO head, not the issuing flight. Keep exact current
  adapter/generation/request/source/nativeInvalid binding. The acknowledgement-only
  stale-snapshot path may retire that exact head but applies no desires or paint.
  Redelivery and late callbacks are exact-identity/idempotent; idle capture cannot
  clear an unrelated unresolved terminal-capture retry. Existing native FIFO
  acknowledgement remains, with no publication-delivery acknowledgement or sequence.
- This is a coordinated in-place pre-release v4 amendment across core, protocol,
  broker and KDE, without alias, fallback or version bump. Other ports must adopt
  retained identity matching before claiming compatibility; offline KDE proofs
  establish no native acceptance.

### Retained dragPreview

- The wire `dragPreview` field (`DragPreviewV4 | null`, Rust
  `WorldReplyV4.drag_preview: Option<DragPreviewV4>`) is a required nullable
  slot per `(adapter, gen)`. On the wire it encodes the flattened keys
  `{id, rev, domainOut, domainWs, sourceOut, sourceWs, rect, hover, win}`
  (`id` and `rev` as bounded quoted decimals), corresponding to the conceptual
  `DragPreviewV4` members `{id, revision, domain, source, rect, hover, target}`.
  `id` (`u64` from `retained.id`) binds the preview to the active gesture so a
  stale preview cannot repaint a replacement gesture and redelivery is inert.
- Omitted/commandless ingress while a gesture is active preserves the latest
  `dragPreview` across omitted ingress and skipped replies, unless
  `prune_drag_preview` invalidates it against current-session safety, scope,
  domain, or neighbor fences (`gesture_continue_fences`, `gesture_game_paused`,
  `is_owned_composed_float`, non-`Move`, unreadable/held `domain`, or
  departed/closed/held/hidden/floating/sticky/overlay `target` neighbor).
- Genuine current-session active `Held` no-preview outcomes (bind-only
  `Started`, safety/pause/composed-float/non-`Move` gates, missing cursor, zero
  movement, `gesture_pair_preview`/`gesture_local_event` `None`, and engine
  refusals) clear `dragPreview` to `null`. Mismatched ignored newcomers cannot
  relabel an old `id` or authorize a newcomer preview. Explicit `Released`,
  `Cancelled`, proven owner departure (`staged.closes`), or fresh
  handshake/new generation also clears `dragPreview` to `null`.
- Broker `CarriedPreview` keeps the output-level suspension gate
  (`domain.output == presentation.suspended_output`) and matches `dragPreview.id`
  against the existing `kde_gesture::active_assoc` pin via the read-only
  exact-id `active_assoc_for` accessor (reconciled before projection). Missing
  or mismatched association stays unproven (`producer: null`), never guessed.

### Renderer read projection

`ReadWorldPresentation` returns an exact object with
`v,outcome,gen,req,rev,obs,coveredInstance,coveredInvalid,windows,presentation,preview`.
`outcome` is `"presentation"`; `gen` is the serving generation and `req` echoes
the read request. The cached `rev` and `obs` identify the accepted publication
for freshness. The coverage pair identifies the native invalidation it covered,
or both fields are null if coverage is unproven. The broker binds these read
fields to the cached canonical projection without reparsing it.

`windows` preserves the published window rows, including identity, membership,
and allocation for scenario oracles, but omits `frame_op` and automatic-clear
state targets. `presentation` has exactly `foreground,border,underlay`, with
their full-reply shapes. `preview` is null or contains
`rect,sourceOut,sourceWs,win,producerInstance,producerSerial`; both producer
fields are null when unproven. Preview geometry uses the carried-rectangle
bounds. The broker still uses the full reply's suspension verdict to suppress
the preview for its resolution output, but does not expose that verdict on reads.

`scopes`, `workspaces`, `outputs`, `presentation.pager`,
`presentation.suspendedOutput` and `presentation.rev` do not appear on this
route. The projection confers no setter authority; the full reply and native
v2 presentation relay are unchanged.

<a id="retained-positive-close-focus"></a>

### One retained focus request

| Record | Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- | --- |
| `FocusRequest` | `id` | Id | no | Opaque request identity. |
| | `kind` | `window/clear` | no | Required explicit focus target arm. |
| | `target` | WindowId | omit for `clear` | Frozen window lifetime; required for `window`. |
| | `rev` | Counter | no | Immutable issuing revision. |
| | `cause` | `explicit-command/automatic-admission/focus-follows-cursor/positive-close` | no | Closed focus-request vocabulary. |
| | `out,ws` | OutputId, WorkspaceId | no | Frozen activation scope; close and minimisation retain their frozen source domain. |
| | `cmdSeq` | Counter | yes | Originating explicit command only; null for every other cause. |
| | `afterShown` | AfterShown | yes | Frozen issuing selection dependencies, defined below. |

| Record | Required keys | Types / nullability |
| --- | --- | --- |
| `AfterShown` | `op,obs,members,views,selected,departing` | Parent operation Id; issuing observation Counter; four non-null arrays. |
| `members[]` | `win,out,ws` | WindowId lifetime, OutputId, WorkspaceId. |
| `views[]`, `selected[]`, `departing[]` | `out,ws` | OutputId, WorkspaceId; non-null. |

- All keys are required unless explicitly omitted, and objects are closed.
  Reject duplicate keys, member lifetimes, scope pairs and native-view outputs.
  View targets must occur in `selected`; the view target output is its own `out`.
  Arrays may be empty. Existing Id and quoted-decimal Counter grammars apply.
  Only `afterShown` itself may be null. Arrival requires a readable live frame,
  which need not match the layout. A non-null dependency requires
  `explicit-command`, and `cmdSeq` is non-null exactly for that cause.
- `members` has at most 10,000 rows (the existing window-inventory cap);
  `views`, `selected` and `departing` each have at most 16 rows (the output cap).
  Exact and conservative upper-bound sizing include every frozen dependency
  within the unchanged independent 4 MiB reply limit. Overflow refuses before
  mutation; never truncate. Parent transfer presence and later window-row presence
  are not validity requirements. Operation-id prefixes grant no authority.

- `kind:"window"` without a valid window ID is an error and can never clear
  focus. `kind:"clear"` has no `target` and is valid only when the host
  declares `clearFocus`. `focusRequest:null` means leave focus alone.
  An empty-workspace selection can issue an `explicit-command` clear for its
  chosen scope, with its command sequence and no window arrival dependency.
  A clear after closing or positively minimising the sole focused window
  uses `positive-close` and the frozen source scope. A visible source
  window can withhold clear even when it is ineligible for survivor focus.
  Apply
  only while the intended view is shown and native foreground is readable;
  a newer independent focus choice, lock or unknown foreground prevents
  spending the request. A pending clear owns the implicit shortcut subject
  until settled or superseded; it does not fall back to the old foreground.
- Zero or one global request for every cause. This lane is approved
  2026-11-11 ([design and implementation status](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/retained-focus-requests.md)).
  Core and protocol implement this shape; coordinated adapter adoption and
  verification remain incomplete. `closeFocus` and any `effects` key
  (empty or non-empty) are rejected as unknown, not alternate accepted shapes.
  Explicit-command
  requests originate from direct/directional focus, remembered selection,
  send-follow and operation focus producers under existing execution-time
  subject gates. Automatic-admission requests originate from the
  complete-inventory newcomer selection, keeping the last non-withheld newcomer
  per batch and spending withheld automatic-fixed newcomers, with no repair,
  eviction or alternate-anchor focus. Focus-follows-cursor requests originate
  only when the pointer enters a window while the setting is on: the pointer
  has moved and the window under it differs from the previous accepted report.
  Movement within one window, or a window appearing under a resting pointer,
  never originates a request. The
  `positive-close` cause also covers proven minimisation of the previously
  focused window. Both departures freeze the source-domain survivor before
  ingesting native fallback, excluding the close cohort and minimised
  windows. Eligible tiled and ordinary floating windows share one recency
  order; sticky and fullscreen windows are ineligible. A minimise origin
  requires complete inventory, a positive unminimised-to-minimised
  transition, and the same shown source workspace; independent hiding and
  owned suppression do not qualify. Bare absence, incomplete inventory and
  off-current omission never originate a request. Survivor reflow is
  independent of activation or observed focus.
- Same-report candidates resolve explicit-command, then automatic-admission,
  then positive-close, then focus-follows-cursor: a positive close selecting
  MRU survivor C plus an ordinary newcomer N in one report retains N only.
- For a new `positive-close` request, native fallback already at the
  target satisfies immediately with no setter. A different eligible
  same-display tiled or ordinary floating fallback, a fallback on another
  display, or positively known no-client can permit one correction,
  subject to user-intent and safety guards. Unknown or foreign foreground
  does not permit it. The same-report correction determines the origin of
  a request, not attribution of a setter. Once issued, the request uses
  the shared later supersession and pre-setter rules. If the issuing
  report still named the minimised window as foreground, a later proven
  restore of that same, still-foreground window can supersede the pending
  correction when eligible and when focus adjudication has no decisive
  result or evidence gap.
- Only evidence after the issuing report can supersede. Before running
  segment commands, adjudicate the cut's ordered interval against the older
  request and core-retained state. Resolve each implicit subject after prior
  commands from retained execution state, using eligible native foreground
  at the cut when there is no applicable retained choice. A later cut cannot
  retarget an earlier command. Proved-own transitions do not supersede or
  resurrect retired requests. An eligible unproved activation supersedes;
  an ineligible activation on a departing workspace cannot. Unproved
  no-client or unbound activation conservatively supersedes without
  inventing a target. A positive unproved native selector event
  supersedes if its destination hides the target, even if foreground
  is unchanged. Same-desired-view confirmation and unrelated-output
  drift do not supersede. In snapshot-only mode, an observed foreground
  change is unknown-cause intent: judge a bound client against retained
  eligibility and use positive native observations for relevant selector
  changes. A gap conservatively retires the older unspent request
  without inventing a replacement.
- A retained selection's own view write may activate a destination
  fallback before `afterShown` is ready. This is not new intent when a
  scoped native call and matching readback prove the activation on that
  operation's output and destination. A simultaneous view readback and
  changed foreground snapshot alone are not proof. Keep the original
  request and its dependencies; newer independent foreground evidence
  still takes precedence.
- A newer accepted focus decision can replace an older one; executing
  or refusing a non-focus command does not itself supersede. Superseded
  requests cannot resurrect or grant a compensating setter. Target
  equality satisfies without a setter but cannot erase earlier eligible
  intent. Preserve terminal refusal, target loss and cause-specific
  safety and arrival gates: close and ordinary automatic focus get no
  alternate target, unhide, unminimize, Space switch or retry. Explicit
  focus and send-follow keep their existing exemptions and view
  authority, subject to native identity, session and game safety.
  For a request with `afterShown`, foreground equality alone does not retire
  the request while its target is still at the source. Equality retirement
  requires a fresh known foreground, the destination views satisfied, and
  the target readably visible at its frozen destination home.
- Every publication retains the identical id/target/issuing revision/cause
  until satisfied, superseded, ineligible or refused. Core ingests reports even
  when adapters skip publications. Adapters need only apply the latest
  publication, never intermediate replies: an issuing reply may be skipped and
  its request acted on from a later retained snapshot. No fabricated command,
  awaitShown, transfer or raise/stack authority is attached; only an explicit
  command carries its originating cmdSeq, never the currently applying ticket.
- After nonactivating geometry, revalidate the latest eligible bound
  reply, target lifetime, frozen home and shown native view, visibility,
  foreground and existing safety fences. Compare live evidence to the
  incorporated capture that produced the reply. A foreground difference
  may pass only with causal proof of our own effect and no outstanding
  unproved evidence. Equality means zero setters, not adjudication of
  newer intent. After the last potentially reentrant read, recheck the
  reply, native invalidation and evidence cut; no reentrant work may
  intervene before spending and calling the setter.
- Fresh unproved evidence needing core adjudication defers unspent in
  both ordinary apply and stopped-mid-apply. Obtain a later eligible
  publication by observation, never polling. Spend exactly once per
  `(adapter,gen,id)` on a native attempt or terminal safety no-call,
  even if feedback is lost; never retry a spend. Null or newer requests
  cancel unstarted work; stale envelopes and late callbacks cannot
  reactivate it. Keep bounded current and retired-revision accounting.
  Transport loss retaining context retains accounting; losing accounting
  requires a fresh handshake, which cannot replay old intent.
- Core keeps an execution-time logical focus cursor separate from observed
  foreground and per-workspace history. Same-capture admission enters the
  ordering before commands. Within a batch each accepted focus choice advances
  the cursor immediately in FIFO order, even though only the final winner
  publishes; the final winner follows same-report cause precedence and owns
  the cursor too. A losing candidate cannot overwrite the published winner:
  close choosing C while hover enters D retains C as the implicit subject.
  A new
  implicit command resolves its subject from the cursor before the older
  request is retired for a newer focus decision. A still-live eligible
  request owns the cursor through own-caused or ineligible changes,
  keeping its id, target, issuing revision and dependencies. The cursor
  may differ from eligible native foreground only while core has its
  own unsettled focus choice, including an earlier accepted choice in
  the current batch. After retirement use eligible observed foreground;
  never invent an execution subject from an ineligible observation.
- User decision 2026-11-12, amended 2026-11-13: when the execution cursor is empty and no
  pending retained request owns the subject, an implicit command uses the
  host-reported foreground if core knows it as a live, bound window of the
  current generation. Resolve this in the same execution-subject owner without
  writing canonical focus memory or changing session eligibility, and without
  minting a focus request. Unknown or unbound foreground remains `focus-unknown`;
  stale-generation ingress rejects before command execution and cannot supply a
  subject. The sole pending-request exception: when its target is unavailable,
  a newer accepted report still showing another live, bound, known window focused
  permits that observed subject without retiring or changing the request. The
  request may complete later; an already executed command stays on its resolved
  window. Same-batch focus decisions cannot use this exception without a newer
  report. Core compares accepted report order with the request's issuing revision,
  not elapsed time or an assumed host apply order. Otherwise the rule never
  overrides or outlives a logical focus decision or a pending retained request.
  A nonempty logical cursor from an unsettled focus decision takes
  precedence over a different observed foreground. The separate macOS
  suppressed-admission outcome is not amended; automatic guard withholding
  stays spent, not retried.
- The winning request is frozen once per accepted publication with a
  generation-scoped revision-derived opaque id. Re-emission never changes
  id/target/issuing revision/cause/command correlation/frozen dependencies.
  Each fresh qualifying hover entry after leaving the live target and returning
  mints a new id; unchanged reports or pointer movement over the already-pending
  target keep the id and never retry. This replaces lifetime `ffc-<token>` spent
  identity.
- `afterShown:null` replaces ordinary `awaitShown:false`. Explicit selections
  and eligible follow/migration requests carry the existing parent operation
  and frozen application dependencies instead of `awaitShown:true`: issuing
  observation, required members with their lifetimes and homes, native-view targets
  and affected selected/departing scopes. This is a projection of existing
  selection state, using the focus prerequisites in the Normative apply rule,
  not a new work id or wire field; a later snapshot
  carries these dependencies even if the parent transfer has settled. Freeze the
  projection above at the existing post-layout selection snapshot, including its
  issuing departing scopes; keep terminal/evidence bookkeeping separate. Never
  recover dependencies from an
  old ticket or reconstruct them from later window rows.
- Reuse `focusFeedback` by exact opaque `(id,target,rev)` equality, with rev the
  immutable issuing revision, not the later applied publication revision. Latch
  the first correlated raw row/stamp only, in the single pending request;
  no parallel historical-grant settlement ledger runs underneath it.
  Proven refusal or informative safety
  no-call retires; accepted dispatch without target equality is unproven and
  retains an inert request, never authorizing another call. Current observed
  equality satisfies independently of setter evidence. For a clear, the
  correlation target is `null`, and known windowless foreground satisfies
  independently of feedback. Proven clear feedback has `foregroundProven:true`
  and `post:null`; unknown foreground is not proof. Feedback for a retired
  request grants nothing. No adapter verdict ingress is added. Freeze the issuing
  report's truthful foreground baseline for later comparison; the issuing
  baseline itself is never a newer focus event.
- Sole close keeps the source output's shown empty workspace and no focused
  member, with no other-domain activation. After a sole close, core sends a focus request of kind `clear` when the host declares `clearFocus`, otherwise `focusRequest:null`.
  Observed native desktop/app foreground remains truthful. Same-report
  attribution can override a click before the first close report once; entirely
  between-capture A->B->A changes remain invisible. No causal input guard or new
  interception is implied.
- All required keys participate in strict validation, canonical codecs and
  exact/upper-bound byte sizing; frozen dependencies must fit the existing
  whole-message bounds, never silently truncate. The foreground bit
  participates in report digest/replay equality. Bootstrap/not-ready replies
  carry `focusRequest:null`. Bounds remain 4 MiB independently per
  report/reply and at most one focus row.

### One retained cursor-warp request

| Record | Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- | --- |
| `WarpRequest` | `id` | Id | no | Bounded opaque warp identity, nonempty, frozen at mint. |
| | `target` | WindowId | no | Frozen destination window lifetime. |
| | `rev` | Counter | no | Quoted-decimal `u64` focus-decision revision that minted the request. |
| | `out,ws` | OutputId, WorkspaceId | no | Frozen destination output and workspace. |
| | `point` | Point | no | Frozen carried `[x,y]` destination point; never fabricated. |
| | `pointerBaseline` | Counter | yes | Quoted-decimal `u64` pointer-activity generation frozen at mint; null when unknown. |

- At most one request per reply; `warpRequest` is required nullable and
  replaces the old point-only `warpCursor` field. All keys are required and the
  object is closed. Mint from the winning cross-output focus decision, freezing
  every tuple at its issuing revision: the same `id` never retargets or
  recenters on relayout, and an unchanged request re-emits with identical
  bytes. Never mint a same-output target or a fabricated point.
- Core retains the request across observation-only replies, unresolved focus,
  applied-but-unverified focus feedback and delayed foreground verification.
  Exact `warpSpent` id equality retires it. A newer focus decision targeting
  another lifetime cancels it; a newer decision for the same target keeps it
  (Q1). A report `pointerActivity` newer than the frozen `pointerBaseline`, or
  an unknown activity or baseline, cancels it (Q2); an own adapter warp must
  not advance the hardware-origin generation. Target departure or recycle, an
  unreadable frame, incomplete inventory, a disabled `cursorWarp` setting,
  `warp:false`, a gesture or a paused game also clear it.
- Spending is adapter-local and reported as `warpSpent`; it never removes a
  core request by itself. Neither report observation grants write authority.
- `warp:false` rejects any non-null `warpRequest` with `warp-capability-false`.
  KDE and macOS declare `warp:false` and therefore emit and accept only
  `null`. Windows declares `warp:true` after its clean-HEAD ignored live
  receipt at `fdead7d45e`: the exact-once adapter lane, the report
  `pointerActivity`/`warpSpent` plumbing, the `SetCursorPos` non-increment
  property, and witness liveness (a delivered mouse record advances the
  generation). Windows Raw Input cannot distinguish physical from injected
  input, so this adapter's witness is raw-input-origin, with injected motion
  conservatively treated as user activity; the shared hardware-origin design
  authority is implemented there as "any raw input except our own setter".
  [Decision record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/retained-cursor-warp.md).

### Persistent stacking

- `above` targets use independent StateTarget authority and StateAttempt
  pre/post evidence, gated by the above capability. No one-shot raise/stack
  action exists; floating/sticky=true is not write authority.
- Core acquires persistent above for every float: qualified automatic floats,
  explicit float/sticky intent and capacity-fallback floats use one policy.
  Workspace-floating-mode floats use the same rule even with no tiles present;
  there is no origin-specific branch. Require supported above and durable
  preimages, readable live facts, no suppression/minimize/native overlay safety
  veto, no preexisting above/below and no external-clear latch. Pre-existing
  below gets zero stacking writes; pre-existing above stays untouched.
  Suspend project-owned above for focused fullscreen on its scope;
  fullscreen-game safety wins. Release when the window is no longer floating,
  and discard ownership when the native lifetime ends.
  External below or external above-clear relinquishes ownership and prevents
  reacquisition for every float origin until lifetime end or the existing reset
  when native preowned-above is observed. Sticky transitions retain this same
  ownership/latch; sticky-off releases only if core returns the window to tiled.
  No second sticky stacking owner or adapter toggle is introduced.
- Core emits above=true for acquisition and above=false for release/suspension
  of its owned change. Adapter persist-before-write preimages cover every coupled
  native property (KWin keepAbove can clear keepBelow); release restores only
  the owned preimage, with raw resulting facts returned. Failed preimage storage
  disables that window/property; no adapter reacquisition/release policy runs.
  Native overlay refusal holds the affected target, not a local replan.
  [W1 union and capacity follow-up](../decisions/contract.md#persistent-above-float-policy)
  were approved 2026-11-02. Support is a capability, not a host policy opt-in;
  macOS above=false authorizes no persistent stacking writes.

### Opaque intent storage

- Core defines/validates and decides save/restore. Adapters store/return `data`
  unchanged in a lifetime-bound native per-window slot or adapter-owned atomic
  external slot; they never interpret it as policy. Both storage routes have
  identical obligations: <=8192 opaque UTF-8 bytes, atomic publication before
  dependent writes, and a restart-verifiable exact native-window lifetime binding.
  Independent native property preimages must also be persisted atomically before
  dependent property writes; a failed preimage disables only that property.
  No new storage capability is introduced.
  The core record is a compact JSON string <=8192 UTF-8 bytes with internal
  fields tabulated below.
  No geometry, layout tree, workspace ring or MRU/history is persisted. Invalid
  version/shape or unverified storage lifetime ownership returns no intent and no
  write authority. The outer win binds the verified live storage subject, not
  an old adapter id embedded in the record. A returned
  record is not proof of native state. Cross-login persistence is not promised.
  Discard only genuinely unverifiable bindings, never recover by title/PID/CG id
  guesses. macOS must retain intentional-float intent across orderly tiler restart
  within a session. Prove within-session re-identification, exploring Apple's
  session-unique CGWindowID plus process/launch-date fencing and a KDE-style
  atomic private store; this is not proof by id alone or reuse of old wire tokens.
  macOS re-identification and host-storage-survival remain OPEN port work, not
  permission to drop restart intent. An external file/property key alone is not
  ownership proof. [M3 amendment](../decisions/persistence.md#orderly-restart-adoption).
  OPEN: phase 0b verifies storage survival and exact lifetime ownership, not
  restart matching by title/process heuristic.
  [Intent](../decisions/contract.md#intent-ownership-and-persistence),
  [evidence](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-migration.md#b-reconciliations-and-open-points).

- Amendment (User 2026-12-24): A record may carry the window's `home`:
  workspace ordinal and output identity (manufacturer, model, serial and
  connector), and the record bound is raised from 1024 to 8192 bytes to fit the worst case. `home`
  is restored from the record. Core stores and restores `home`, and reads
  `homeSeed`, only where `levelTriggeredVisibility` is true. Geometry, layout tree, ring and history are
  still not persisted.
- Amendment (User 2026-12-24): A stored home whose display is missing when the
  window is first admitted is treated as if that display had just been
  unplugged. The window is homed to a separate workspace on a surviving
  display, that display's current view does not change, and the stored home is
  kept. When the missing display returns, the window returns to its stored
  workspace under the ordinary return rules. If a connected display might be
  the stored one but cannot be matched with certainty, the window joins the
  current view and its home is replaced.
- Import closes at the window's first successful admission. Core retains pending
  records through held/unreadable observations; after admission it ignores late
  records and never overwrites newer runtime intent. An adapter must return a
  stored record in or before the report where its window is first observed
  admissible. A later return is ignored (diagnostic only, no write authority).
  This is an ordering obligation, not a new storage capability: per-window native
  slots and pre-loaded atomic stores both satisfy it. Native delivery of that
  ordering remains a port acceptance check, not proof from offline import tests.

- `intentDesired` is required and unique by `win`, replacing the one-time storage
  lane in place in v4. No alias, version bump or compatibility path exists.
  Core retains one typed target per `(adapter,gen,win)` lifetime, independent of
  visible `WindowDesire` rows. Publications project the complete retained map,
  never drain it, including observation-only and consumed-command replies.
  Accepted mutations replace the target in command order; rejected mutations
  leave it unchanged. Proven native sticky refusal restores the prior record or
  explicit null clear under the existing rollback rule; storage failure is not
  native refusal. Null remains retained after a successful clear; a missing row
  carries no storage authority and never means deletion.
- Accepted valid imports initialize desired storage before admission. Late imports
  never overwrite runtime intent. Protocol encoding is canonical, so an accepted
  noncanonical record may be rewritten once per window; no byte-preserving import
  special case exists. Retain targets through holds, minimize and incomplete
  omission; forget on proven lifetime end or complete departure. Old-generation
  replies and old-window identifiers never authorize writes to replacements.
- Durability is adapter-local, with no new report field. Reconcile latest accepted
  desire against verified storage or the last successfully persisted snapshot,
  not pending data. Equal targets cause zero disk writes. Unknown/different values
  require atomic save/clear before that reply's dependent native application;
  preserve the whole-reply hold on failure. Retry on every later accepted reply
  while unequal, with no timer or recovery signal. Serialize storage calls and
  correlate their actual success; completion records the captured persisted
  snapshot, compares it with the latest desire and never resumes an obsolete
  issuing-reply continuation or proves a newer target durable.
- Reconnect preserves verified storage knowledge; lost knowledge requires storage
  and lifetime verification. Restart preloads lifetime-bound imports before first
  admission. The entire retained map, including clears, must fit the 10,000-row,
  1024-byte-per-value and 4 MiB whole-reply bounds: refuse overbound candidates
  transactionally, never truncate. No sequence, acknowledgement or attempt lane
  is added for repeatable storage replacement.

- Composed maximize is runtime-only: orderly restart drops it and restores base,
  with no maximize field or base-geometry extension in this record. This adds no
  M3 persistence dependency; intentional-float/sticky restart obligations remain.

| Record | Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- | --- |
| `IntentRecord` | `win` | WindowId | no | Storage's verified live subject. |
| | `data` | opaque bounded string | no | Exact core record, no adapter edits. |
| `IntentDesire` | `win` | WindowId | no | Exact retained lifetime subject. |
| | `data` | opaque bounded string | yes | Save value; null explicitly clears the lifetime-bound slot. |
| Core intent data (inside string) | `v` | integer 1 | no | Storage format version, independent of wire v. |
| | `float` | bool | yes | Explicit float/tile override; null means no override. |
| | `stickyPrior` | bool | yes | Non-null means retained sticky intent and prior float/tile intent for sticky-off; null means not sticky, independent of native fact availability. |

- Sticky is float-only: sticky-on saves `float:true` and records the previous
  float/tile mode in `stickyPrior`. Sticky-off saves `float:<prior mode>` and
  `stickyPrior:null`. This is the core's current-mode encoding, not a new
  product behavior. All six sticky-bearing input combinations remain accepted:
  non-null `stickyPrior` restores sticky-float intent and determines sticky-off
  membership, even when the returned `float` lane is null or false.
  The live owner has one exception (User 2026-12-11): sticky-on from a window
  floated only by a rule saves the existing `stickyPrior:true`. While that
  owner still knows the prior came only from a rule, sticky-off clears the
  intent slot (`IntentDesire.data:null`) and re-evaluates the current rules
  rather than creating an explicit override. This applies to both
  command-driven and native-observed sticky changes. The provenance does not
  survive restarting while sticky: after restart, unstick keeps the window
  floating, and removing the `Float` rule later does not tile it until the user
  toggles it.

## Raw attempts and settlement

- The adapter writes, re-reads, and reports; core owns every verdict
  ([`world_settle.rs`](../../crates/tiler-core/src/world_settle.rs),
  [`world_frames.rs`](../../crates/tiler-core/src/world_frames.rs)). Attempt
  rows are mechanical facts only, at most one latest-wins entry per
  window/operation/phase.
- A native setter outcome is `accepted`, `refused`, or `threw`.
  Acceptance alone never proves completion;
  explicit refusal needs readable unchanged preimage. Anything possibly executed
  remains ambiguous/spent, never blind retry. Repeatable tiled-sweep retries are
  governed by the clamp/suppression lane, not by the one-shot float refusal
  latch. Carry completed dispatch attempts into a freshly
  captured report whose observations do not predate immediate readbacks; later
  asynchronous observation is not itself a completion signal, and core prefers
  later readable facts for ordinary frame suppression and learned minima. Lost
  acknowledgements redeliver the original rows without reissuing the native
  call; acknowledgement never copies desires into observations, and logical
  receipts do not prove native hide/reveal (fresh native readback is required,
  and awaiting native proof is a hold, not a failure).
  [Rename/consolidation](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-159-186).

- Active v4 uses exact tagged `disposition` and frame `purpose` objects
  with no legacy aliases. Frame, state and view accept only `called`;
  membership also accepts `already-at-target` and `refused-before-call`;
  visibility and focus also accept `not-called` with lane-specific reasons.
  Nested members not specified for the selected arm are invalid. An invalid
  row never supplies typed evidence; existing identity-bound row holds and
  hard refusals still apply. Attempt disposition, old rows and matching
  property readback are not foreground attribution. Attribution does not
  prove property settlement or focus arrival.

| Former active row | Active v4 representation | Meaning retained |
| --- | --- | --- |
| `setter:"accepted"`, `"refused"` or `"threw"` (frame, member, view, state, visibility, focus) | `disposition:{kind:"called",setter}` with the same setter token | Native call outcome; any former visibility or focus `reason` stays at row level on this arm, with exactly its former vocabulary and meaning. |
| Member `setter:"already-at-target"` | `disposition:{kind:"already-at-target"}` | Exact operation consumed without a native call. Only membership has this arm. |
| Visibility `setter:"not-called"` with `reason` | `disposition:{kind:"not-called",reason}` with the same reason, no row-level `reason` | Visibility safety evidence, not a native call. All former reason values in the table below remain valid here. |
| Focus `setter:"not-called"` with former visibility-vocabulary `reason` | `disposition:{kind:"not-called",reason}` with the focus token in the table below, no row-level `reason` | Focus safety evidence, not a native call. Empty old reason was not itself equality; independent foreground evidence still proves equality. |
| Frame `op:"",pre:null` | `purpose:{kind:"layout"}` | Regular layout frame; no float operation or prewrite fact. |
| Frame nonempty opaque `op` with `pre` a rectangle or null | `purpose:{kind:"float-placement",op,pre}` | Exact float operation and original nullable prewrite fact. |

| Former row-level reason (visibility or focus) | Visibility reason (called or not called) and focus called reason | Focus not-called reason |
| --- | --- | --- |
| `""` | `""` | `focus-no-reason` |
| `identity-stale` | `identity-stale` | `focus-identity-stale` |
| `scope-held` | `scope-held` | `focus-scope-held` |
| `unreadable` | `unreadable` | `focus-unreadable` |
| `unsupported` | `unsupported` | `focus-unsupported` |
| `preimage-unavailable` | `preimage-unavailable` | `focus-preimage-unavailable` |
| `foreground-changed` | `foreground-changed` | `focus-foreground-changed` |
| `fullscreen` | `fullscreen` | `focus-fullscreen` |
| `game` | `game` | `focus-game` |
| `show-blocked` | `show-blocked` | `focus-show-blocked` |
| `focus-unproven` | `focus-unproven` | `focus-foreground-unproven` |
| `superseded` | `superseded` | `focus-superseded` |
| `native-refused` | `native-refused` | `focus-native-refused` |

| Record | Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- | --- |
| `FrameAttempt` | `kind,win,target,disposition` | `"frame"`, WindowId, Rect, called disposition | no | Exact window and attempted frame target. |
| | `readback` | Rect | yes | Immediate frame readback. Null when unreadable, or when the host applies a resize asynchronously and the immediate frame cannot yet show its result. |
| | `dpiBefore,dpiAfter` | integer | yes | Native DPI observations around the call. |
| | `attemptId` | Counter | no | Producer-assigned frame attempt identity, independent of clock. |
| | `attemptMs` | Counter | yes | Original monotonic call stamp, or null when unavailable. |
| | `purpose` | layout or float-placement purpose | no | Layout has only `kind`; float-placement also requires opaque nonempty `op` and nullable Rect `pre`. |
| `MemberAttempt` | `kind,op,win,out,ws,disposition` | `"member"`, Id, WindowId, OutputId, WorkspaceId, called, already-at-target or refused-before-call disposition | no | Operation, subject, target and call or no-call disposition. |
| | `pre,post` | WorkspaceRef | yes | Live before/after for called and already-at-target; null `pre` and one fresh native home read in `post` for refused-before-call. |
| | `attemptMs` | Counter | no | Original monotonic call or no-call consumption stamp. |
| `ViewAttempt` | `kind,op,out,ws,disposition` | `"view"`, Id, OutputId, WorkspaceId, called disposition | no | Output-scoped native selector evidence for existing parent/phase. |
| | `pre,post,base` | ViewRef | required nullable | Typed physical view before/after and observation baseline. Only refs for `out` contribute proof; detached refs for a different output hold the row. |
| | `attemptMs` | Counter | no | Original stamp. |
| | `postMember` | WindowId | required nullable | Non-null only after an accepted call with detached `post` and a grounded membership read bracketed by samples of that exact detached surface. Null withholds proof. |
| `StateAttempt` | `kind,win,property,target,rev` | `"state"`, WindowId, state property, bool, Counter | no | Exact core native-state target. |
| | `disposition` | called disposition | no | Actual native call outcome. |
| | `pre,post` | bool | yes | Observed property immediately around call. |
| | `attemptMs` | Counter | no | Original stamp. |

- Frame rows require both `attemptId` and `attemptMs`; only the stamp may
  be null. Allocate frame attempt IDs in strictly increasing order within
  the bound producer generation. Assign one ID to each new native frame
  attempt and retain it unchanged, with all original evidence, on retries
  and resends. A new attempt gets a new ID even if its stamp and readbacks
  match. Frame replay compares IDs at the consumed watermark for the exact
  window lifetime; equal and older IDs are inert, even with a null stamp.
  A new producer generation starts a new identity scope. Timing is not an
  identity and other attempt lanes do not carry `attemptId`.

- Duplicate keys by kind: frame by `win`, membership by `(op,win)`, view by
  `op`, native state by `(win,property)`, visibility by
  `win`. Identifiable held rows count toward the same uniqueness checks.
  Ingress uniqueness applies even if the window is absent or close-only.
  A visibility duplicate refuses as `snapshot-invalid` with
  `duplicate-visibility-attempt`. After structural checks, ignore visibility
  rows without a live or held window, with no authority or diagnostic.
  Identifiable malformed visibility evidence for a live or held window
  holds only that scope. Native state malformed or duplicate rows refuse
  rather than holding.
  A frame with valid call evidence but malformed purpose is held; a frame
  without valid called disposition refuses. Malformed focus feedback refuses.
  Neither the retired flat attempt fields nor a held frame can settle a write.
- Decode `propertyAttempts` in this order: frame, membership, view, native
  state, visibility. Decode the separate creation section next and focus
  feedback after it. Use producer order within each kind; the first hard
  error wins. The input ordinal is for wire reconstruction, not settlement.
  The retired `kind:"clear"` attempt refuses.
- On the bound broker capture path, compare the original `attemptMs` on
  frame, membership, view, native state (including automatic maximize
  clears), and creation evidence with the authoritative dispatch clock.
  Stamps at or below the clock are eligible for settlement, subject to
  each lane's other rules. A null frame stamp is skipped; frame `attemptId`
  is not a clock, and visibility has no stamp. Ignore identifiable typed
  evidence stamped above the clock: it cannot settle a write, but valid
  siblings still apply. An already-held codec row stays held. Hard shape
  and identity errors refuse the capture before clock filtering. The
  broker does not adjust stamps or the clock, or change exact capture
  replay identity. The separate focus-feedback lane is unchanged.

- StateAttempt `rev` is the acted-on WorldReply publication's `rev`, not the later
  report's `obs` or `reqSeq`, nor the write's `attemptMs`. The adapter acts only
  on that reply's Controlled property row. Settlement correlates raw evidence of
  an already-performed write: match exact window, property, target and capability,
  with `binding.target.revision <= attempt.revision <= latest published revision`.
  Capture the first matching evidence as spent even under Hold; this creates no
  authority or publication, and observation-only replies never reauthorize a
  spent write. Preserve the original evidence and stamp on redelivery. The
  immutable `window-state` scenario pairs
  `native-sticky-target` at revision 2 with `native-sticky-observed` at observation
  3 carrying attempt revision 2. See the
  [correlation discriminator](../spec/reference-outcomes.md#native-state-attempt-correlation).
- Member evidence uses the namespace allowed by hard capability; core alone
  translates native bindings. Remove parallel `nativePre/nativePost/nativeBase`.
  View attempt identity is `(op,out)`; a duplicate pair rejects. Malformed
  values on identifiable attempts hold and never retry, including non-null
  detached values on capability-false hosts or a detached ref in a member
  attempt. Native-free selection still completes via visibility/focus, not a
  logical arm in `ViewAttempt`.
- Detached destinations freeze the exact output, surface and intended live
  member. The selection is focusless: fresh coherent current plus exact
  membership proves it, or an accepted exact detached post with
  `postMember` equal to the frozen member proves it once, without consulting
  later membership. A gap, Desktop echo or wrong surface/member is not proof.
  Refusal requires an unchanged readable preimage. One output's verdict
  neither settles nor cancels a sibling's obligation.
- A detached view never makes the covered Desktop visible, moves a member,
  grants a focus setter, or seeds an implicit focus subject from historical
  post evidence. After proof, only newer coherent current and trustworthy
  actual foreground can ground a host-derived subject on that output.
  See the [detached fullscreen return decision](../decisions/contract.md#detached-fullscreen-return).
- View attempts carry only `called`; there is no view `refused-before-call`
  arm. A host whose pre-dispatch guard prevents its native selector call
  emits no view receipt and keeps the latest View parked until a host event
  changes the guard; it does not self-schedule retries. While an issued
  native select still owes its receipt, the producer must not report that
  output's current as known. Core correlates called receipts of superseded
  published Views per output; see
  [View supersession correlation](../decisions/contract.md#state-centric-contract).
- Core plans detached destinations, detached pager slots and
  `select-detached` only in per-output workspace modes; in `shared` mode
  selection uses ordinary native Desktops on every output.
- Membership disposition carries `called` for native calls and
  `already-at-target` for consumption of a transfer operation without a call
  (User 2026-11-17). The latter reports the exact operation, window and desired
  target with live `pre`/`post` membership readbacks; it is not setter success.
  Spend that operation before the no-call, preserve the original evidence on
  redelivery, and never renew a native call from unchanged reemission.
  Core derives settlement using this evidence and current facts, preserving
  lifetime, visibility and output fences and at-most-once ambiguous effects.
  A target fact alone does not prove that an operation was consumed.
  This is not a world-applied or delivery acknowledgement and adds no sequence
  lane, retries or adapter policy; retained settlement outcomes are unchanged.
  KDE emits the row on its already-at-target transfer branch; macOS and Windows
  adopt the same row later.
- The member-only `disposition:{kind:"refused-before-call"}` has no `setter`.
  It reports that a pre-dispatch fence refused the operation without any native
  membership call. Report the exact live operation, window lifetime and intended
  target output and workspace, null `pre`, and one fresh native `post` for the
  pinned window's observed home, including its output. Withhold the receipt
  when that home is unknown. Do not use this arm if the move may have been
  issued or if a stay operation's forward leg ran. Preserve the original
  evidence on redelivery; this receipt neither requests a retry nor reports
  a view change.
- Core uses this receipt to settle an ordinary host-owned window transfer,
  not a slot-plan step or a policy transfer. Outstanding member predecessors,
  including overflowed history, prevent this settlement. The native post
  must translate to the retained non-target source and agree
  with staged homing and the readable window's exact native output and
  workspace. Source and target outputs and inventory must be complete,
  with no gesture barrier; the window must not be observed minimized or
  closed. The receipt alone never restores home. On proved refusal, core
  retires only follow selections issued by that operation, including
  focusless bindings, without revoking newer selections. View recovery uses
  independently observed native current, not the window's native workspace
  membership.
- Core retains at most eight published predecessors per window transfer.
  It prunes proven non-writes and deduplicates equivalent destinations.
  A correlated host-owned predecessor with `refused-before-call`, null
  `pre`, and a native `post` proves no write even without staged home proof.
  If history overflows, bare target equality still cannot settle a move with
  an unconsumed predecessor (including an A-to-B-to-A cycle). Proof that
  consumes the latest move and establishes call source or arrival clears
  both predecessor history and the overflow fence.
- Frame and maximized-false state rows retain their kind-specific readback
  facts (frame target, readback, DPI and float prewrite; state target and
  pre/post-maximized) in `propertyAttempts`. Native creation remains separate,
  retaining its before/after and correlated-created identity fields.
  Outside slot plans, ordinary creation needs explicit `nativeCreations`
  authorization, spent before call; an unbound spare is not permission.
  Unknown/ambiguous created identity holds without recreation. Without causal
  proof, macOS `created` stays null and binding holds even if same-call or
  later native-list deltas contain one new id. Preserve the original spent
  attempt; no later-delta attribution or retry.
  [Creation rules](#host-owned-adoption-and-native-creation-baseline).

- Slot-plan feedback identifies the plan operation, epoch and exact step.
  Member/view attempts report raw native before/after facts and call or
  no-call disposition, tied to the exact lifetime or selector; append/remove
  feedback carries correlated native roster readback. Attempt reports do not
  commit desired bindings or infer success for the rest of a partial apply.
  Preserve original evidence on redelivery without reissuing writes.

## Visibility and focus ordering

### Raw visibility evidence

| Record | Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- | --- |
| `VisibilityFact` | `visible,suppressionOwned` | bool | yes | Native shown state and project-owned suppression. |
| `VisibilitySample` | `obs` | Counter | no | Invalidation watermark at the read; subject comes from the enclosing attempt row or bracket. |
| | `lifetimeMatched` | bool | yes | Full native lifetime and any applicable stored suppression/recovery tag match, not handle equality. |
| | `visibility` | VisibilityFact | no | Native state at this read. |
| | `minimized,hostHidden` | bool | yes | Separate native ineligibility facts. |
| `VisibilityAttempt` | `kind,win` | `"visibility"`, WindowId | no | Closed `propertyAttempts` row for visibility writes; one row per window lifetime. |
| | `target,revision` | bool, Counter | no | Existing desired-state target and revision; no visibility id. |
| | `path` | `staged/fallback/independent` | no | Actual execution route. |
| | `disposition` | called or visibility not-called disposition | no | Actual call or bounded visibility no-call reason. |
| | `reason` | visibility reason | required on called (may be empty); omitted on not-called | Bounded mechanical fact about the call. |
| | `pre,post` | VisibilitySample | yes | Identity-bound reads immediately around action/no-call. |
| `ArrivalBracket` | `win,obs` | WindowId, Counter | no | Required arrival subject and common source watermark. |
| | `before` | VisibilitySample | no | First lifetime/visibility read. |
| | `kind` | `native/output` | no | Native-home arm only with hostOwned; observed-output arm only without hostOwned. |
| | `home` | WorkspaceRef | null; omit in output arm | Native membership read BETWEEN before/after; non-null must have kind=native. |
| | `out` | OutputId | null; omit in native arm | Observed native output affinity BETWEEN before/after, never copied from desired home. |
| | `frame` | Rect | yes | Native frame read BETWEEN before/after; null cannot prove readiness. |
| | `after` | VisibilitySample | no | Final lifetime/visibility read with no intervening invalidation. |
| `FocusFeedback` | `id,target,rev` | Id, WindowId or null, Counter | `target` only | Exact retained-request correlation by opaque id, window lifetime (or null for clear) and issuing revision. |
| | `disposition` | called or focus not-called disposition | no | At-most-once call or bounded focus no-call reason. |
| | `reason` | focus called reason | required on called (may be empty); omitted on not-called | Bounded mechanical fact about the call. |
| | `pre,post` | WindowId | yes | Live foreground before/after. Null is not by itself evidence of cleared focus. |
| | `foregroundProven` | bool | no | Actual foreground equality proof, never setter success; for a clear, true means `post:null` is known windowless. |
| | `arrival` | ArrivalBracket[] | no | Readiness brackets; blocked subjects use their visibility attempt no-call evidence, not a different array arm. |
| | `attemptMs` | Counter | no | Original dispatch/no-call stamp. |
| `SwitchEvent` | `out,op` | OutputId, Id | no | Retained owner key and existing parent transfer/view operation. |
| | `outcome` | `complete/completed-with-failures` | no | Core terminal accounting, not native per-entry verdict ingress. |
| | `failed` | WindowId[] | no | Frozen switch target failures. |
| | `focus` | `proven/refused/unproven` | no | Core-derived foreground outcome. |
| | `fallback` | bool | no | Whether separately authorized fallback hides ran. |

- A selection with no required focus target uses `focus:"unproven"` and
  `outcome:"complete"` once all visibility obligations are satisfied, with
  `failed:[]` when nothing failed. This includes empty-to-empty selections with
  zero visibility members and native-owned focusless selections. An explicit
  selection whose resolved focus target fails route eligibility freezes a
  binding with no required focus target; visibility completes through this same
   path and focus reports `unproven`. Independent focus authority uses only the
   global retained request, never a parallel direct effect; eligibility gates
   are unchanged. Focus-bearing
  switches still require proven focus for complete. Empty/minimized-only
  workspaces retain no focused client. This is the same completion rule, not a
  new token, wire shape, fake focus, fallback, retry or second completion path.
  [Focusless completion](../decisions/workspaces.md#focusless-switch-completion).
- Commandless disconnect/return policy views bind as focusless selections under
  their existing `op-dpv-*` parent, without an invented `cmdSeq` or focus effect,
  and retire through the same completion. Native focus stays untouched. Internal
  parent/correlation carriers do not add a wire identity or receipt predicate.
  [Disconnect](../decisions/workspaces.md#kde-common-model-output-disconnection),
  [return](../decisions/workspaces.md#kde-common-model-output-reconnection).
- Cross-output follow-send and same-output follow-send take the same frozen
  selection binding as an ordinary explicit selection. Window membership
  settles the transfer independently; the binding owns destination visibility
  and focus through the existing selection completion, with no follow-specific
  predicate or second completion path. The `{op}-follow` child is removed;
  retained follow focus waits until the destination is shown, carrying the
  frozen issuing dependencies. Existing
  refusal/safety fences are unchanged.
  [Follow settlement](../decisions/workspaces.md#workspace-send-follow-settlement).
- Native-free workspace migration takes one frozen selection binding covering
  both outputs. Member arrival settles membership; the binding owns target and
  source-refill visibility and focus through the existing selection completion,
  and the refill child is removed. Empty migration uses the zero-member
  completion rule. Native-owned migration keeps its native proof.
  [Migration settlement](../decisions/workspaces.md#workspace-migration-d6-focus-settlement).
- Superseding the global focus slot cancels its unstarted focus authorization
  only: frozen parent/member visibility and terminal obligations persist under
  their own rules, and a fulfilled slot never fabricates missing arrival
  evidence or a SwitchEvent. A later snapshot carries the frozen original
  dependency set even when the parent transfer has settled.

- `VisibilityReason` is `""` or
  `identity-stale,scope-held,unreadable,unsupported,preimage-unavailable,foreground-changed,fullscreen,game,show-blocked,focus-unproven,superseded,native-refused`.
  Samples are facts, never a copied target. Arrival requires the same live
  subject, matched lifetime/applicable tag and watermark, visible/non-minimized/non-hidden
  before/after, and coherent native-home or observed-output/frame inside that
  bracket. With hostOwned, translate the observed native home and compare it
  to the frozen core target. Without hostOwned, core compares its retained logical
  home and the bracket's observed output to that frozen target; no logical home
  is returned by the adapter. A mismatched retained home/output, tag/lifetime
  or watermark cannot prove readiness. Arrival requires a readable live frame;
  layout frame convergence is independent and does not gate focus readiness.
  Unknown never proves readiness. Suppression is unavailable without
  both handshake support and
  per-window recoverable preimage support; never use native minimize/app-hide
  as a suppression substitute. [Evidence design](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-workspace-return-focus.md#state-centric-visibility-direction-2026-10-30).
- Native-owned selection/membership uses native desktop targets and attempts;
  it does not require independent per-window hides. A host without suppression
  reports `windowSuppression:false`, per-window `suppressionAvailable:false`,
  null visibility targets and no visibility writes. Readable native visibility,
  lifetime, home and frame can still prove arrival for focus; no suppression
  recovery tag is required for a window that has never been project-suppressed.
- ArrivalBracket is an exclusive union: missing, mixed or wrong-host arms and
  logical home in the native arm refuse the wire message. Readable-shape null
  home/output/frame is valid evidence but cannot prove readiness. Core retains
  the frozen target set and compares facts; no applied-homing receipt, logical
  workspace echo or ScreenView is restored. W2 is a technical resolution approved
  2026-11-02; static fixtures do not establish native arrival or focus success.

### Normative apply rule

1. Latest desired state wins; drop superseded unissued targets.
2. Apply shows first, batched and nonactivating.
3. A retained request with frozen selection dependencies runs once only after
   every controlled desired-shown window on its output in the issuing
   revision's snapshot has a fresh arrival bracket or reported no-call reason.
   Any failed/blocked required show withholds focus. Spend before native dispatch.
   Exception (User 2026-12-28): on a host declaring `levelTriggeredVisibility`,
   an explicit pick that reveals a window waits only for the destination view,
   the picked window and its known modal relatives that meet the existing arrival
   eligibility rules. An ineligible relative doesn't withhold focus. If the
   picked window can't be frozen as a required member, or its known owner chain
   is broken, the switch completes without a focus request. Switch completion
   still requires every window in the switch.
4. Across outputs, hides wait for every outstanding retained request with
   frozen dependencies from the same or an earlier revision. After proven
   foreground they run staged.
   After refused/unproven focus, only separately approved fallback hides run
   under fresh identity/desktop/foreground/game/fullscreen/visibility/property
   gates and `visibility.fallback:true`, reported as fallback; otherwise report
   not-called and keep visible.
5. Amendment (User 2026-12-24): A `stateNeutralSuppression` host may hide
   after it has cleared native focus from every departing window, including
   for focusless selections.
   Amendment (User 2026-12-29): If a retained `afterShown` focus request does not become ready within the host's approved readiness deadline, a `stateNeutralSuppression` host may spend it as a terminal `focus-show-blocked` not-called feedback, complete departing hides under rule 5, and ignore later readiness for that request id.
6. At most one write per lifetime/revision/target. A disagreeing fact never
   rewrites that same target at that revision; only new intent grants a new
   authorization stamped with its existing world revision in `visibility.rev`.
   Ordinary observation revisions do not renew it; `VisibilityAttempt.revision`
   names that authorization revision, not the later report's revision.
7. Issued writes stay spent across supersession/reset; report late visibility
   attempt evidence without letting an old target override the new desired target.

- Core freezes switch target sets internally. An exact correlated visibility
  verdict takes precedence, and a latched failure is not overwritten by
  observation. Without a verdict, a newer complete, unbarred observation can
  confirm a member still readably at its frozen home: shown for a show, or
  hidden with project-owned suppression for a hide. Minimized, host-hidden,
  excluded, held, and closed windows cannot supply this proof. Held scopes
  and unresolved membership or roster transfers cannot prove convergence.
  Ordinary native Desktop views converge on newer complete current-view
  observations; detached views still require either observed detached
  current proof or an accepted post with its matching member proof.
  Without correlated focus feedback, a focus-bearing switch can complete
  when the views and visibility obligations are satisfied and the same fresh
  observation proves arrival and known, unsuperseded target foreground.
  Arrival needs frozen destination homing, readable visible facts, and a
  readable frame for each arrival member. Exact frame equality is not required
  for selection or focus completion. A correlated focus refusal still produces
  `completed-with-failures`; observed target foreground does not grant another setter.
  [Per-member decision](../decisions/workspaces.md#selection-visibility-accounting).
  Later admissions enter the next target revision,
  not the old switch silently. There are no visibility work/group ids,
  visibilityResults/selectionProofs/visibilitySettled rows, timers or polling.
  [Ordering and accounting](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-workspace-return-focus.md#normative-apply-rule-contract-text),
  [cross-output barrier](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-workspace-return-focus.md#phase-0-questions).
- Amendment (User 2026-12-24): Under `stateNeutralSuppression`, a hide is
  confirmed by a member hidden with project-owned suppression whatever its
  minimised state or its host-hidden state on that owned hide. Excluded, held
  and closed windows still cannot supply this proof.

## Freshness and recovery

- One logical adapter/broker per platform holds sole report identity (`owner`,
  `adapter_incarnation`), one monotonic clock, and one request/observation
  namespace; fold cursor, gesture, and presentation facts from any auxiliary
  client into the single coherent report without colliding counters.
- Advance `obs` synchronously on every invalidating native event, even while a
  request is in flight. `reqSeq` is monotonic per lifetime/generation; exact
  latest duplicate input returns cached identical reply/revision with no new
  effect, changed reused input refuses, older requests are superseded.
  Apply only a reply paired to the exact lifetime/generation/request and current
  observation watermark. Repeated/consumed `cmdSeq` still incorporates fresh
  observations and sets `consumed`, never re-executes. Commandless reports do
  not move command watermark. Transport timeout is not an engine verdict or
  permission to mint a new duplicate command; lost acknowledgements redeliver
  the original attempt stamps idempotently. Command-driven retained operations
  use `op-<cmdSeq>` identities and opt-in commandless birth clears use
  core-minted `op-born-<serial>`.
- `WorldReplyV4` omits the retired `effects` key (any `effects` key is rejected
  as unknown); retained transfers remain until observed,
  externally superseded or proven refused. `WorldReplyV4` carries no `result`
  field (command outcomes ride only the issuing
  `TransitionResult.dispositions` (`Vec<BatchDisposition>`) and the broker's
  requester-only `TakeCommandResult`
  lane within `MAX_SETTLED_RESULTS = 1024`);
  [settlement outcomes](#retained-settlement-outcomes) are latest-completed state,
  not issuing-only delivery or native-write authority.
  The separate retained `focusRequest` lane follows its
  [latest-only, once-per-id rules](#one-retained-focus-request), not one-shot
  delivery: skipping its issuing publication cannot drop or renew the request.
  [Desired-state baseline](#desired-state-authorization-baseline).
- Native lifetime, replacement, and last-moment freshness checks stay
  adapter-mechanical before every native effect: recheck fresh native identity,
  foreground, visibility, band, and fullscreen facts at dispatch and refuse
  narrowly on mismatch without touching the rest of the reply. Held scopes
  (unreadable frames, incomplete topology/inventory, gesture barriers,
  minimized departures, held properties) authorize no writes through that held
  authority even when retained allocations remain as context. Generation and
  incarnation resets clear all retained flights, ordering, and desired caches
  so old effects never leak across replacement; the adapter re-discovers and
  re-observes. These vetoes and same-turn application of a core decision are
  the only adapter-side decisions allowed ([G4](../decisions/engine.md#host-synchronous-adapter-exception-g4)).
- Transient faults clear on evidence, not time. Newer complete, readable
  observations can settle possibly-executed state, frame or move targets
  once the host agrees, preserving the strict proof fences for unsafe
  effects. A proven external change can abandon stale bindings. A complete,
  readable observation can retire an inert explicit state refusal (sticky
  only after its follow-up is done). On a topology/work-area/scale change
  or a transition from held to readable, recovery can reconcile a held
  ambiguous move to truthful observed homing without replaying its command.
  Policy keep-above and identical refused shared-roster baselines can
  re-evaluate at most once per eligible recovery edge and at most three
  times per window lifetime or baseline, respectively. User relinquishment
  is preserved. Recovery never replays explicit commands or ambiguous
  native creation.
  This does not prevent an in-progress shared-roster command from continuing
  on an ordinary observation that proves both the applied prefix and the
  preimage of the remaining steps; the settled lookup stays frozen until
  the [slot plan proof](#shared-native-roster-slot-plans) completes.
- Before hide, stripped fullscreen chrome, project keep-above or sticky stacking
  writes, persist original native state atomically in a lifetime-bound native or
  adapter-owned external slot outliving the tiler, under the storage obligations
  above. Restore only verified leftovers at next startup; Windows watcher also
  restores stripped chrome. Unreadable/failed preimage disables only that
  window/property. Never mutate untouched state, nor infer restoration authority
  from a stale lifetime.
  OPEN: phase 0b verifies each host slot/recovery mechanism.
  [R12](../decisions/contract.md#native-writes-difficult-to-undo-r12),
  [evidence](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-migration.md#b-reconciliations-and-open-points).
- Fail open narrowly: show project-hidden windows, release intercepted input,
  undo recoverable mutations, stop uncertain writes. Fail closed only when
  release causes harm, breaks system function, leaves worse state or the host
  requires it; state the reason at the implementation point. Freshness is causal,
  never an elapsed-time guess; unsolicited outside changes remain observations,
  not discarded as application side effects. [Resilience](../principles.md#resilience),
  [causality](../decisions/contract.md#transient-side-effects).

### Bounded errors

| Record | Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- | --- |
| `WorldProtocolError` | `v` | integer 4 | no | Existing error envelope version. |
| | `outcome` | `rejected` | no | No applicable world reply. |
| | `kind` | ProtocolKind or GN5 lifecycle kind | no | Closed report/transport rejection; GN5 adds route-specific kinds only. |
| | `message` | fixed bounded token/text | no | Non-echoing diagnostic, never payload bytes. |
| | `gen` | generation | empty if unavailable | Existing generation sentinel. |

- In-band connection setup failures on `DiscoverWorld` (handshake,
  settings and GNOME lifecycle arms, including codec and authorization rejections) use exactly
  these five keys. They carry no capture source, watermark, clock or
  gesture associations. Transport failures without an in-band reply are
  unchanged.
  Authorization failures use the transport reasons `unauthorized`,
  `namespace-unavailable`, and `not-compositor-owner`.
  A `generation-mismatch` settings rejection causes KDE to start a fresh
  handshake and then send settings for the newly granted generation, not
  retry the rejected generation's settings. Capture-path rejections keep
  their broker binding; the raw error envelope is unchanged.

- `ProtocolKind` retains `malformed,oversized,snapshot-invalid,unknown-field,unknown-value,unsupported-version`
  and core envelope/fencing kinds `owner-invalid,correlation-invalid,generation-mismatch,observation-stale,request-superseded,request-reused,reply-oversize,revision-exhausted,creation-exhausted`.
  `owner-invalid` describes unauthorized connection ownership, not a revived
  owner field. Envelope/size/identity failures mutate nothing. Identifiable row
  invalidity uses RowDiagnostic instead of a whole-report snapshot error.
  [Existing errors](../../crates/tiler-protocol/src/world_protocol.rs),
  [core kinds](../../crates/tiler-core/src/world_engine.rs).

- The [GNOME lock lifecycle](#gnome-lock-lifecycle) adds
  `lifecycle-unavailable` on phase-blocked routes, `resume-unavailable`
  on setup only and `resume-proof-failed` on bound captures only. These
  are not additional core protocol kinds.

- The capture envelope rejects duplicate object keys as `malformed`,
  including keys nested in its report. The protocol checks raw request
  length before decoding and owns the 4 MiB byte policy; core owns structural
  limits. Retain the conservative early reply bound. At staged admission,
  exact canonical inner bytes plus future terminal headroom can cause a
  remembered `reply-oversize`. Independently, actual broker-bound bytes
  above 4 MiB give the unremembered transport error
  `reply exceeds size bound` before installing candidate state, publishing
  coverage or settling queued commands. The next fitting capture requires
  a fresh broker source.
- KDE retains at most 1,024 exact capture request/reply pairs and at most
  32 MiB of their combined payload bytes per generation. Eviction is oldest
  first, not refreshed on replay. Exact remembered bytes replay before any
  drain and changed bytes for a remembered source refuse as `source-reused`.
  Eviction does not lower the sequence floor: a previously dispatched
  sequence that has fallen out of retention refuses as `stale-source`.
- The broker checks a capture in this order: strict envelope parse; exact
  replay of a remembered source (changed bytes refuse as `source-reused`);
  `generation-mismatch`; `unknown-adapter` for anything but the bound
  capture lifetime; the per-adapter native watermark floor (`nativeInvalid`
  below it refuses as `stale-watermark`); the source-sequence floor
  (`stale-source`); then inline validation (`queue-full`, invalid entries).
  In-band refusals are remembered and replay like accepted replies.
  On GNOME during suspension, proof or proof sealing, the broker checks
  generation, adapter and phase before replay. No prior binding's reply
  can publish into the retained session.
- The watermark floor rises to `nativeInvalid` on every accepted capture,
  including `ready:false` bootstraps and replies whose snapshot the adapter
  then discards as stale. A cut frozen at an older watermark cannot be sent
  under a fresh source at that watermark: the adapter reproves its subject
  against current native state first. KWin marks every held seal below a
  bound acceptance for reproof (`markParkedSealsAbove`).
- For a fresh source, any bound refusal proves the capture was not admitted.
  For a resend of an earlier attempt's exact bytes, only a refusal from the
  inline-validation step proves the earlier attempt was not admitted: an
  admitted attempt would have replayed while remembered, or refused at a
  floor once evicted. `stale-watermark`, `stale-source`, transport errors
  and refusals outside capture binding (`busy`, `unavailable`, auth) leave
  it ambiguous. This split decides between dropping a cut alone and
  generation reset ([KDE rapid input](../decisions/commands.md#kde-rapid-input)).

## Presentation and renderer input

### PresentationIngress

| Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- |
| `foreground` | WindowId | empty | Observed foreground token, including unmanaged subject. |
| `minimized,maximized,fullscreen,hostHidden,hiddenWorkspace` | bool | yes | Actual foreground facts, not renderer eligibility. |
| `frame` | Rect | yes | Live foreground frame. |
| `chordHeld` | bool | no | Actual chord level, not underlay verdict. |
| `moveWindow` | WindowId | empty | Native move subject, not adapter classification. |
| `pagerOrder` | WindowId[] | no | Native top-to-bottom snapshot. |
| `pagerFrames` | PresentationPagerFrame[] | no | Fresh frame sources only. |
| `witness` | FrameWitness | yes | Causal identity/frame/foreground observation, unknown disables border. |
| `foregroundOut` | OutputId | yes | Observed output even for unmanaged fullscreen foreground. |

| PresentationPagerFrame key | Type | Null/absence | Meaning |
| --- | --- | --- | --- |
| `win` | WindowId | no | Live source subject. |
| `live` | Rect | yes | Keep live source; remove retained float/tile. |

- Remove `borderEnabled,underlayEnabled,borderGap,borderWidth,underlayExtension,paused,shell`;
  settings are unscaled and independent. Rename cloaked to hostHidden.
  Foreground shell/eligibility comes from its neutral WindowFact/type/class,
  even if it is not a managed member; missing classification facts stay unknown.
  Core retains last-known pager frame; unknown live source never fabricates
  geometry or membership. Focused-fullscreen presentation suspension is
  unconditional, including truthful unmanaged fullscreen foregrounds; no
  adapter opt-in or paused verdict decides whether suspension activates.
  `suspendedOutput` hides that output's border, underlay, overlay, drop preview
  and pager miniatures while preserving other outputs and gesture lifecycle/results.
  Core omits that output from `pager` unless the connection declared
  `HostCapabilities.nonOverlayPager: true`, in which case core retains its logical
  workspace ring with `windows: []`, `containsFocused: false`, and `current: false`
  on all rows when `detachedCurrent` is active. A detached current suppresses the
  Desktop ring's miniatures even when focus is on another output. Windows with
  a `detachedSurface` never supply pager miniatures.
  [R5](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md#original-backlog-lines-132-158),
  [fullscreen suspension](../decisions/world-rendering.md#focused-fullscreen-presentation-suspension).

### WorldPresentation and anchored border

| Record | Key | Type | Null/absence | Meaning |
| --- | --- | --- | --- | --- |
| `WorldPresentation` | `foreground` | WindowId | empty | Existing foreground token. |
| | `rev` | Counter | no | One common rendered presentation revision. |
| | `suspendedOutput` | OutputId | omit | Existing inactive omission. |
| | `border,underlay,pager` | BorderPresentation, PresentationUnderlay, PagerScreen[] | no | Existing named typed fields. |
| `PagerScreen` | `out,workspaces` | OutputId, PagerWorkspace[] | no | Logical Desktop ring. |
| | `detached` | PagerDetachedSlot[] | omit when no slots | Non-empty array on capable connections only. KDE and Windows declare `detachedFullscreenView:false` and never receive this lane. |
| `PagerDetachedSlot` | `surface,current` | DetachedRef, bool | no | Proven unhomed physical surface and whether it is exactly current. No workspace, member, or miniature is projected. |
| `BorderPresentation` | `visible` | bool | no | Core eligibility verdict. |
| | `reason` | BorderHideReason | empty if visible | Existing tokens, host-hidden replaces cloaked. |
| | `subject` | WindowId | yes | Anchored lifetime, not absolute inner/outer rectangles. |
| | `outsets` | [left,top,right,bottom] integers | yes | Core-computed adapter-unit outsets. |
| | `width,radius` | nonnegative integer | yes | Core-scaled style, null without descriptor. |
| | `witness` | FrameWitness | yes | Exact causal observation on which eligibility was based. |
| `FrameWitness` | `win` | WindowId | no | Verified same native lifetime. |
| | `obs` | Counter | no | Captured invalidation watermark. |
| | `frame` | Rect | no | Native frame from that capture/event. |
| | `foreground` | WindowId | no | Verified foreground at same causal capture. |
| `RendererInput` | `rev` | Counter | no | Revision actually drawn, not latest cached reply. |
| | `target` | RenderTarget | no | Exact core row selected by native hit mapping. |
| `RenderTarget` | `kind` | `workspace/window/group` | no | Typed decoration target. |
| | `out` | OutputId | no | Owning output. |
| | `ws` | WorkspaceId | no | Logical row. |
| | `win` | WindowId | only window arm | Exact lifetime. |
| | `group` | NodeId | only group arm | Exact core group. |

- Renderer input must accompany its corresponding world command. Core compares
  the target's identity and home with current core state: workspace on `out`,
  exact window lifetime in `ws` on `out`, or exact group in `ws` on `out`.
  A changed identity/home refuses the command with `stale-render-target`, not a
  publication hold. Ordinal, trailing, native binding, label, occupied and group
  members are not compared; no rendered-row history is retained. Group ids draw
  from one generation-scoped monotonic counter, including trial and rolled-back
  placements; a removed group's id is never minted again within that generation.
  A rendered revision above the latest published presentation revision also
  refuses with `stale-render-target`; every published revision, however old,
  proceeds to the identity/home check. Selected commands retain their normal
  gates. Adapter only maps hit position to target; no local click-freshness
  policy. Named border/underlay/pager share this rule.
  [Decorations](../decisions/contract.md#decorations).
- Apply an accepted border descriptor to the live native frame through existing
  native frame events, not stale absolute rectangles. Scale `width` and
  `radius` once by the foreground output scale with the existing nearest,
  halves-upward rule; `outsets` is `[g+w, g+w, g+w, g+w]` from the scaled
  border gap plus width. An unknown or absent witness, or a witness whose
  subject or foreground does not join the observed foreground, hides the
  border with empty reason and null subject, outsets, width, radius and
  witness under the existing carried hidden geometry-veto spelling; no hide
  token is added. A witness must be joined
  to the subject and native capture/invalidation chain; later frame events may
  move that same accepted anchor only while foreground/lifetime/eligibility
  facts remain causally valid. A constant event-name string, elapsed delay or
  guessed frame is not a witness. Unknown/stale witness suppresses paint
  narrowly, never polls or adds a settling marker. `obs` identifies the capture;
  it is not interchangeable with a native renderer's source-instance/counter.
  The adapter must preserve the exact join between those chains. OPEN: phase 0b must verify
  native witness joins/events on each port; macOS smoothness evidence is not a
  shape gate. As for K5, the local causal join is the phase-2 port proof gate;
  native-witness-join-evidence remains OPEN. macOS suppresses paint for unwatched
  subjects beyond its watch cap and for stale/unknown eligibility, until causal
  coverage is established; a reread or timestamp is not a substitute.
  A native renderer may keep an **already visible, causally current** border
  across only these unrelated native events: another window's frame change,
  desktop roster addition/removal, or another window's desktop membership
  change. The native effect must prove at the event that the same foreground
  lifetime remains eligible and visible, its native desktop membership and
  output's current desktop are unchanged, and its output identity and scale
  still match the accepted anchor. It must compare with retained proven
  anchor facts and advance only across the exact next native invalidation.
  Core still owns eligibility and the descriptor; the effect neither
  reclassifies a window nor arms, retargets, or replaces a descriptor here.
  A foreground/lifetime, eligibility, view, home, output or scale change,
  a fullscreen/maximize transition of any window on the anchor's output
  (even without a focus change), or unknown, divergent or missed evidence
  breaks continuity and requires a fresh covering core projection. Retention
  lasts only until the next covering core projection; it remains authoritative
  and hides the border if it says `bvis=0`. An unrelated event cannot restore
  a hidden border. This exception is border-only; new paint acceptance and
  underlay/preview freshness retain their existing rules.
  Underlay remains group-defined absolute; its baseRev is projection
  provenance, not another input freshness rule. When the computed underlay
  `outer` rect overflows or fails `bounds::valid_carried_rect` (such as an
  expanded underlay on an output at `-32768`), underlay publication hides with
  `status: "hidden"`, `reason: "unrepresentable"`, and retained `baseRev`
  rather than clamping or failing reply validation.
  [R20](../decisions/contract.md#anchored-border-r20),
  [evidence](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/v4-migration.md#b-reconciliations-and-open-points).

### Presentation styling and delivery baseline

- Core publishes uniform per-reply presentation
  ([`world_presentation.rs`](../../crates/tiler-core/src/world_presentation.rs)):
  `WorldPresentation` (`foreground`, `rev`, optional `suspendedOutput`,
  `border`, `underlay`, `pager`). Core owns eligibility, reasons, and complete
  bounds; renderers consume published bounds only, revalidate live foreground
  against the reply token, and apply immediate hide-only freshness vetoes
  without deriving policy or geometry locally.
- Host styling uses two independent colors on every platform, never
  ring-coupled: the active-window ring keeps its own border color/theme tokens
  (default: live system accent with `#2a82da` fallback) and the pager
  focused-window highlight keeps independent highlight color/theme tokens
  (default: live system accent with the same fallback). Overriding one never
  touches the other. The focused miniature paints a full-strength accent border
  over a dimmer accent fill of the same color; unfocused miniatures are
  unchanged; the pager active workspace cell keeps the system accent with no
  theme switch.
- Drop preview and group highlight ride the same reply; the adapter reports
  gesture lifecycle (`started`/`updated`/`released`/`cancelled` with stable
  gesture id) and applies the commit. External pagers/plasmoids consume cached
  presentation plus notifications under their own client ids and never invent
  authority.
- `PresentationUnderlay::Found` carries `(base_revision, home, group,
  focused_leaf, focused_window, members, union_rect, outer_rect)` (keeping
  `ActiveGroupMember.leaf`); `PresentationUnderlay::Hidden` carries
  `(base_revision, reason)`.
  `PagerWorkspace(id, ordinal, label, current, occupied, contains_focused,
  trailing, windows)`, and `PagerWindow(window, frame)` retain their shapes.
  A pager screen may also carry at most 256 detached slots. `surface.out`
  must match `out`, surfaces may not repeat, and at most one slot is current.
  An explicitly empty or null lane, extra slot keys, and missing slot keys
  are invalid. The adapter may interleave the slots using its exact native
  order; it cannot create a slot from native order alone.

## Unchanged vocabulary and carry-forward

- The records/enums below retain their names, keys, nullability, omission, and
  semantics across v4 except where specifically replaced above. Rust is a shape
  reference only through the handwritten codec; do not derive JSON from serde.

| Unchanged record/enum by name | Shape and behavior source |
| --- | --- |
| `OutputDesire`, `TilingMode`, `FloatOrigin`, `TransferKind`, `ScopeAuthority`, `HoldReason` | [Desired-state baseline](#desired-state-authorization-baseline), [world_report.rs](../../crates/tiler-core/src/world_report.rs) |
| `NativeObservation`, `NativeOccupancy`, `NativeCreationDesire`, `NativeCreationAttempt` | [Host-owned adoption baseline](#host-owned-adoption-and-native-creation-baseline), [world_report.rs](../../crates/tiler-core/src/world_report.rs) |
| `FrameAttempt`, `OperationOutcome` | [Raw attempts and settlement](#raw-attempts-and-settlement), [world_report.rs](../../crates/tiler-core/src/world_report.rs) |
| `WindowSizeHints` (`min_w, min_h, max_w, max_h`), `FixedSizePredicate` | [size_hints.rs](../../crates/tiler-core/src/size_hints.rs) |
| `WorkspaceMode`, `MigrationSourceRefill`, `SwitchTarget`, `FreshPlacement`, `BornMaximized` | [Settings values](#settings-values), [catalog](../../crates/tiler-core/src/settings_catalog.rs) |
| `CommandResult::Float` (`window, rect, no_space`), `CommandResult::Migration` (`direction, source, target, members, floats`), `CommandResult::Maximize` (`window, maximized, clear_fullscreen, was_maximized`), `DirectionalOutcome` | [CommandResult and diagnostics](#commandresult-and-diagnostics), [world_report.rs](../../crates/tiler-core/src/world_report.rs), [world_directional.rs](../../crates/tiler-core/src/world_directional.rs) |
| `GestureIngress` (`id, window, kind, cursor, start_cursor, phase, esc, modal_move, start_frame`), `GestureSettled` (`id, committed`), `DragHoverPrior`, `PriorGroupEdge`, `DragSide`, `Direction`, `SameAxisMove` | [gesture.rs](../../crates/tiler-core/src/gesture.rs), [world_protocol.rs](../../crates/tiler-protocol/src/world_protocol.rs) |
| `PresentationUnderlay`, `PresentationUnderlayFound`, `GroupHideReason` (adds `Unrepresentable` / `unrepresentable`), `ActiveGroupMember`, `PagerScreen`, `PagerWorkspace`, `PagerWindow` | [Presentation styling baseline](#presentation-styling-and-delivery-baseline), [world_presentation.rs](../../crates/tiler-core/src/world_presentation.rs) |
| `BorderHideReason` except `HostHidden` spelling | [visual.rs](../../crates/tiler-core/src/visual.rs) |
| `DomainKey`, `OutputId`, `WorkspaceId`, `NativeWorkspaceId` string representation, `WindowId`, `NodeId`, `Rect` | [Baseline codec](../../crates/tiler-protocol/src/world_protocol.rs), [session.rs](../../crates/tiler-core/src/session.rs) |

## Equivalent typed and bound-broker examples

Both routes evaluate the same noncommuting sequence (`focus win-b`, then
`toggle-maximize currentFocus`, then refusal control `focus win-missing`) from
an identical initial world (`win-a` focused on `DP-1`) and keep host evidence,
logical world state, native actuation, and per-command settlement separate.

### Typed prepared route

```rust
// 1. Bind lifetime and settings, then incorporate initial host evidence:
let mut engine = WorldEngine::new("gen-seq-1").expect("valid gen");
engine.handshake(&handshake_req);
engine.handle_settings(&settings_req);
handle_report_checked(&mut engine, &initial_report_focused_on_a, &[]);

// 2. Evaluate ordered batch through the checked prepared transition:
//    report carries host evidence only (WorldReportV4), no wire JSON stamps.
let batch = [
    (1, WorldCommand::Focus { window: WindowSubject::Window(WindowId("win-b".into())), direction: None }),
    (2, WorldCommand::ToggleMaximize { window: WindowSubject::CurrentFocus }),
    (3, WorldCommand::Focus { window: WindowSubject::Window(WindowId("win-missing".into())), direction: None }),
];
let result = handle_report_checked(&mut engine, &followup_report, &batch);

// 3. Separate outputs:
//    - result.incorporation == ReportIncorporation::Incorporated
//    - result.outcome == WorldOutcome::Accepted(reply): logical world + native actuation
//      (`reply.focus_request` targets "win-b"; "win-b" has Maximized=true, "win-a" unchanged)
//    - result.dispositions: caller-owned per-sequence settlement
//      [
//        1 => Executed(None),
//        2 => Executed(Some(CommandResult::Maximize { window: WindowId("win-b".into()), maximized: true, clear_fullscreen: false, was_maximized: false })),
//        3 => Refused(CommandRejectKind::FocusUnknown),
//      ]
```

### Bound-broker route

```jsonc
// Abbreviated wire snippets ({...} stands for full required fields; "gen-seq-1" is an illustrative bound generation).
// 1. Handshake + settings on DiscoverWorld, then initial capture on EvaluateCapture:
{"type":"handshake","v":4,"adapter":"kwin-actuator-1","req":"req-0","applicationIdentity":{...},"capabilities":{...}}
{"type":"settings","v":4,"adapter":"kwin-actuator-1","gen":"gen-seq-1","req":"settings-0","rev":"1","values":{...}}

// 2. Park ordered commands on QueueWorldCommand (ACK is filing only, outcome: "queued"):
{"v":4,"gen":"gen-seq-1","client":"seq-client","clientCmd":"1","command":{"op":"focus","win":"win-b"}}
{"v":4,"gen":"gen-seq-1","client":"seq-client","clientCmd":"2","command":{"op":"toggle-maximize","win":{"currentFocus":true}}}
{"v":4,"gen":"gen-seq-1","client":"seq-client","clientCmd":"3","command":{"op":"focus","win":"win-missing"}}

// 3. EvaluateCapture carries capture facts only (outer envelope alone carries v; report omits v and broker-owned stamps such as cmdSeq/command, while carrying required propertyAttempts):
{"v":4,"adapter":"kwin-actuator-1","gen":"gen-seq-1","source":"src-2","sourceSeq":"2","nativeInvalid":"2","report":{"screens":[...],"windows":[...],...,"propertyAttempts":[]}}
// Broker sets the standalone report's v from the outer discriminant, stamps correlation, clock and sequences, and dispatches.
// Reply authorizes native actuation (focusRequest -> "win-b", win-b state maximized=true, win-a unchanged);
// exact source redelivery returns the remembered reply without re-executing commands.

// 4. Separate requester-only settlement via TakeCommandResult:
//    clientCmd "1" -> {"outcome":"ready","result":null,...}
//    clientCmd "2" -> {"outcome":"ready","result":{"op":"maximize","win":"win-b","maximized":true,"clearFullscreen":false,"wasMaximized":false},...}
//    clientCmd "3" -> {"outcome":"failed","kind":"focus-unknown",...}
```

## Linux planner diagnostics control

User decision (2026-12-04): on `com.omnitiler.Planner1` at
`/com/omnitiler/Planner` (bus name `com.omnitiler.Planner`), diagnostics control
uses the existing fail-closed same-UID check without requiring the selected
compositor owner. Authentication failure returns
`com.omnitiler.Planner1.Unauthorized`.

- `SetLogLevel(s: level) -> s`: accepts exactly `info` or `debug` and returns
  the applied level. An unknown level returns `org.freedesktop.DBus.Error.InvalidArgs`.
  The change is immediate and in memory only: the next service starts at `info`
  unless `--debug`, `OMNITILER_LOG=debug`, or the transitional `OMNITILER_TRACE=1`
  opts into `debug`. This changes broker logging, not compositor logging.
- `GetSanitizedWorldSummary() -> s`: returns a versioned JSON object for
  diagnostics export; it never changes the world. Before the first accepted
  snapshot, `outputs` and `windows` are empty. An unavailable snapshot returns
  a bounded `com.omnitiler.Planner1.Unavailable` error.

Summary v1 has `schema_version: 1`, `outputs`, and `windows`. Identifiers are
opaque and local to the snapshot; they do not grant authority.

| Row | Fields |
| --- | --- |
| Output | `opaque_id` (`out-N`), `workspace_count`, `workspace_mode` (`host-owned` or `virtualised`), nullable zero-based `active_workspace_index`, `workspaces` |
| Workspace | Zero-based `index` and `tiled`, `floating`, `fullscreen`, `sticky`, and `held` counts |
| Window | `opaque_id` (`w-N`), nullable opaque `output` and zero-based `workspace_index`, nullable `app_class_or_hash`, `state`, nullable `rect` (`[x, y, width, height]`), nullable closed `hold_or_refusal_reason` |

Window `state` has `tiled` and `floating` booleans and nullable `minimized`,
`maximized`, `fullscreen`, and `sticky` booleans (`null` means unknown).
`app_class_or_hash` contains only a validated observed class or app ID; it is
`null` otherwise. Hashing is left to the exporter. Titles, URLs, paths, bus
IDs, unique names, native handles, and raw request/reply payloads are never
included.

## Conformance

- Active connection, protocol, and production-route conformance uses
  `test-fixtures/world-wire/v4-active`, `test-fixtures/stage5-v4-active`, and
  `test-fixtures/kde-v4-active`. Frozen `test-fixtures/world-wire/v4`,
  `test-fixtures/stage5`, `test-fixtures/stage5-v4`, and `test-fixtures/kde-v4`
  are historical only and are explicitly refused by the active codec and broker.
  Fixture ids/assertions/metadata are not wire fields.
- Offline conformance covers both typed prepared (`handle_report_checked`) and
  real checked broker (`WorldService`) routes, including sequence equivalence
  across combined/split/skipped-apply deliveries and legacy `v3` / missing-`propertyAttempts`
  refusals. Native desktop settlement, visibility-attempt emission, and live
  paint evidence remain separate from offline conformance.
  [Testing](../principles.md#testing),
  [migration gates](../decisions/contract.md#contract-authority-and-v4-migration).
