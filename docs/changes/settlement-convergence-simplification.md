# `SettlementState` Convergence Simplification & Transient-Fault Recovery Clearing

Technical design specification for Deep-Dive C (`D1.2`, `D2.2`): complete audit
of `SettlementState` and adjacent settlement substates in `tiler-core`,
observed-state convergence rules for visibility, workspace selection, and
follow-switch `switchSettled`, bounded `member_predecessors` retention,
anti-loop transient-fault recovery clearing, and a phased Wave 1 implementation
and test migration plan.

Authority and related records:
- [VISION.md](../../VISION.md) (`Simplicity`, `Performance And Responsiveness`, `Reliability`, `One Core`)
- [docs/principles.md](../principles.md) (`Simplicity`, `Layering`, `Ordering and Races`, `Resilience`, `Efficiency`)
- [docs/decisions/engine.md](../decisions/engine.md#core-derived-native-settlement) (`D1.2`)
- [docs/decisions/workspaces.md](../decisions/workspaces.md#selection-visibility-accounting) (`D2.2`)
- [docs/decisions/contract.md](../decisions/contract.md#state-centric-contract)
- [docs/porting/world-contract.md](../porting/world-contract.md)
- Live KDE send-follow stall evidence: [docs/changes/protocol-wire-live-smoke.md](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/protocol-wire-live-smoke.md#open-finding-no-terminal-for-a-successful-sendfollow)

## Implementation evidence

- Before the fix, the rapid-send regression retained a ninth predecessor.
  The post-fix tests also exercise overflow across distinct destinations,
  the fence with an empty retained list, reset on latest consumption, and
  proven non-write pruning.
- In private KWin, three fixture windows joined one-to-one by sentinel and
  PID. Numbered selections in both directions produced `complete/proven`
  for their exact operations. The fixture-only `dev-skip-world-reply`
  control dropped the send-follow issuing publication; a later publication
  applied its member write. Native readback showed the mover arrived and
  was visible/foreground, but no `complete/proven` terminal arrived for
  that send-follow operation. This is separate from offline fault-latch
  proofs; no synthetic capture entered the live broker.
- With the fix, the same private KWin fixture dropped the send-follow
  issuing publication at revision 11. Revision 12 applied one correlated
  member move; the next capture at revision 13 published `complete` with
  focus `proven`, no failed members, and no fallback. Native membership,
  visibility, and foreground readbacks joined the same fixture lifetimes.
- The KDE capture row has `visibility.visible:null` for an unminimized,
  unhidden window absent a shown witness. The companion capture change must
  obtain positive shown proof for frozen `afterShown` members without
  mistaking membership or a false `hidden` flag for native visibility.

---

## 1. Complete Field-by-Field Audit of `SettlementState`

Every field is classified into one of three categories per
[docs/principles.md](../principles.md#simplicity) and
[Ordering and Races](../principles.md#ordering-and-races):
- **Keep Strict Correlation**: genuinely unsafe/non-idempotent one-shot effects
  (focus grants, cursor warp, native workspace create/delete, ambiguous
  cross-workspace moves, two-phase continuations, replay watermarks).
- **Simplify to Observed-State Convergence**: idempotent lanes where observed
  host state matching desired state on a fresh, complete, readable observation
  is sufficient to settle without waiting on a correlated attempt receipt.
- **Bound or Delete**: unbounded collections, dead/write-only fields, redundant
  struct payload, or ephemeral single-report scratch stored on persistent state
  (cloned on every `WorldState::clone()` in `world_admit_v4.rs:817`).

### 1.1 Top-Level `SettlementState` Fields (`crates/tiler-core/src/world_settlement_state.rs:119-156`)

Total top-level fields audited: **31**.

| # | Field (`world_settlement_state.rs`) | Type | Classification | Concrete Action & Rationale |
| ---: | --- | --- | --- | --- |
| 1 | `retained` (`:120`) | `Vec<RetainedTransfer>` | **Keep Strict Correlation** (`Window`, `Migration`); **Simplify** (`View`) | Window moves and whole-workspace migrations are non-idempotent and retain strict correlation (with `member_predecessors` bounded per Sec 3). Ordinary Desktop `View` flights already settle on observed echo (`world_settle.rs:727`); keep detached-fullscreen exact `ViewRef` proof. |
| 2 | `retained_floats` (`:121`) | `Vec<RetainedFloat>` | **Simplify to Observed-State Convergence** | Already settles when `fact.rect == target` (`world_settle.rs:2490`). Fix `ambiguous` short-circuit (`world_settle.rs:2536`) so external user move/resize clears stale ambiguous float targets (Sec 4, R2). |
| 3 | `retained_states` (`:122`) | `BTreeMap<(WindowId, StateProperty), RetainedStateBinding>` | **Keep Strict Correlation** (`Sticky`, `Clear`); **Simplify** (`Fullscreen`, `Maximize`, `Above`) | Sticky two-phase intent/rollback and directional/born maximize-clear continuations need strict correlation. Idempotent state targets settle `Applied` on observed target equality (Sec 4, R1) and gain anti-loop recovery clearing (Sec 4, R2-R3). Collapse 5 `Option<*_meta>` fields into 1 enum (Sec 1.2). |
| 4 | `born_seq` (`:123`) | `u64` | **Keep Strict Correlation** | Monotonic generation-scoped counter for `op-born-<n>` (`world_born.rs:70-74`); prevents adapter spent-map id reuse. |
| 5 | `born_attempted` (`:124`) | `BTreeSet<WindowId>` | **Keep Strict Correlation** | Once-per-lifetime anti-fighting guard for born maximize-clear (`world_born.rs:364,732`). |
| 6 | `born_held_fullscreen` (`:125`) | `BTreeSet<WindowId>` | **Keep Strict Correlation** | Tracks fullscreen-born lifetimes until first exit (`world_born.rs:404,444`). |
| 7 | `born_floating_first` (`:126`) | `BTreeSet<WindowId>` | **Keep Strict Correlation** | Prevents floating-first births from born-clearing (`world_born.rs:377,517`). |
| 8 | `born_seen_nonfullscreen` (`:127`) | `BTreeSet<WindowId>` | **Keep Strict Correlation** | Distinguishes fullscreen-at-birth from later fullscreen (`world_born.rs:338,400`). |
| 9 | `born_keep_overlay` (`:128`) | `BTreeSet<WindowId>` | **Keep Strict Correlation** | Latches startup/keep-overlay birth decision across setting flips (`world_born.rs:266,535`). *(Optional cleanup: fold fields 5-9 into one `BTreeMap<WindowId, BornFlags>` to cut 5 tree clones/prunes to 1.)* |
| 10 | `frames` (`:129`) | `BTreeMap<WindowId, FrameMemory>` | **Simplify to Observed-State Convergence** | Already observed-convergent (`world_frames.rs:189`: `observed == target` clears immediately); retains clamp suppression and 500ms-5s transient backoff. |
| 11 | `consumed_frames` (`:132`) | `BTreeMap<WindowId, ConsumedFrameWatermark>` | **Keep Strict Correlation** | Exact per-window `attempt_id` replay watermark (`world_attempts.rs:224-227`) preventing lost-ack redeliveries from re-spending burst/clamp state. |
| 12 | `frame_bursts` (`:133`) | `BTreeMap<WindowId, FrameBurst>` | **Keep Strict Correlation** | Anti-fighting guard capping layout retries to 2 per 500ms observed-change burst (`world_frames.rs:123-139`). |
| 13 | `learned_mins` (`:134`) | `BTreeMap<WindowId, LearnedMin>` | **Simplify to Observed-State Convergence** | Observed-state constraint learning (`world_frames.rs:261-264`); auto-cleared by smaller readable observations. |
| 14 | `native_creation_seq` (`:135`) | `u64` | **Keep Strict Correlation** | Monotonic generation-scoped id for `RetainedNativeCreation`. |
| 15 | `retained_creations` (`:136`) | `Vec<RetainedNativeCreation>` | **Keep Strict Correlation** | Native desktop creation is destructive/non-idempotent (`world_native.rs:1730-1967`); blind retry creates duplicate desktops. |
| 16 | `pending_source_releases` (`:137`) | `Vec<(String, String)>` | **Keep Strict Correlation** | Defers migrated source-desktop release until native list complete and creations settled (`world_settle.rs:241-256`, `world_native.rs:2202`); bounded by live outputs x workspaces. |
| 17 | `last_views` (`:142`) | `BTreeMap<OutputId, ViewRef>` | **Keep Strict Correlation** | Last coherent physical view baseline per output for external selector-change detection (`world_close_focus.rs:673-682`, `world_settle.rs:844`). |
| 18 | `native_map` (`:143`) | `BTreeMap<(String, String), String>` | **Keep Strict Correlation** | Core's authoritative `(output, native_id) -> logical_id` mapping on independent-roster host-owned platforms (`world_native.rs:64-106`). |
| 19 | `retired_natives` (`:144`) | `BTreeMap<(String, String), String>` | **Keep Strict Correlation** | Locally retired `(output, native_id)` tombstones (`world_native.rs:112-275`), cleared automatically on native deletion or positive output-local evidence. |
| 20 | `shared_roster` (`:145`) | `RosterState` | **Keep Strict Correlation** (plan steps); **Simplify/Recover** (`last_refused`) | Native append/remove/move steps require strict causal proof (`world_roster.rs:279-284`). Add recovery-epoch clearing for `last_refused` (Sec 4, R3). |
| 21 | `pending_forget` (`:146`) | `Vec<(DomainKey, WindowId)>` | **Bound or Delete (Move to Tx Scratch)** | Populated in `settle_rest` (`world_settle.rs:1208`) and drained in `world_run_v4.rs:541` within the same report; always empty across reports. Move off persistent `SettlementState` onto transaction-local scratch. |
| 22 | `operation_settled` (`:147`) | `BTreeMap<(WindowId, OperationKind), OperationEvent>` | **Keep Strict Correlation** | Retained latest-completed projection for `WorldReplyV4.operation_settled`, pruned on window departure (`world_lifetime.rs:224-303`). |
| 23 | `staged_dropped_operations` (`:148`) | `BTreeMap<(WindowId, OperationKind), OperationEvent>` | **Bound or Delete (Move to Tx Scratch)** | Cleared at start of every run (`world_run_v4.rs:157-159`) and drained at adoption (`world_admit_v4.rs:1078`); never persists across reports. Move off persistent `SettlementState`. |
| 24 | `switch_settled` (`:149`) | `BTreeMap<OutputId, SwitchEvent>` | **Keep Strict Correlation** | Retained latest-completed projection for `WorldReplyV4.switch_settled`, pruned on output departure (`world_lifetime.rs:304-334`). |
| 25 | `staged_dropped_switches` (`:150`) | `BTreeMap<OutputId, SwitchEvent>` | **Bound or Delete (Move to Tx Scratch)** | Same as #23 (`world_run_v4.rs:160-162`, `world_admit_v4.rs:1078`). Move off persistent `SettlementState`. |
| 26 | `pending_selection` (`:151`) | `Option<PendingSelection>` | **Bound or Delete (Move to Tx Scratch)** | Ephemeral command->publish carrier consumed in `freeze_selection_arrival` (`world_selection.rs:1359`) before commit; always `None` between reports. Move to transaction-local scratch. |
| 27 | `pending_policy_selections` (`:152`) | `Vec<PendingSelection>` | **Bound or Delete (Move to Tx Scratch)** | Ephemeral policy->publish carrier consumed in `freeze_selection_arrival` (`world_selection.rs:1362`) before commit; always empty between reports. Move to transaction-local scratch. |
| 28 | `selection_targets` (`:153`) | `BTreeMap<WindowId, SelectionTarget>` | **Simplify to Observed-State Convergence** | Retains desired shown/hidden polarity per window for suppression-capable hosts (`world_selection.rs:129-133`), but switch completion no longer stalls awaiting correlated `VisibilityAttempt` when observed host visibility matches (Sec 2, Rule 1). |
| 29 | `retained_selection` (`:154`) | `BTreeMap<OutputId, RetainedSelection>` | **Simplify to Observed-State Convergence** | Retains frozen switch obligation (`world_selection.rs:276-301`); settles from observed host view + visibility + arrival + foreground without stalling on dropped `VisibilityAttempt` or `already-target` focus retirement (Sec 2, Rules 1-3). Delete dead fields inside `RetainedSelection` (Sec 1.2). |
| 30 | `selection_scopes` (`:155`) | `BTreeMap<OutputId, SelectionScope>` | **Simplify to Observed-State Convergence** | Tracks active selected/departing homes per output (`world_selection.rs:176-180`) for late-admission visibility decoration and `AfterShown.departing` projection; simplified alongside `retained_selection` convergence. |

*(Count note: `SettlementState` has 30 distinct semantic fields listed above; field #30 `selection_scopes` brings the exact count to **30** -- lines `:120-155` in `world_settlement_state.rs` contain exactly 30 fields: 1 `retained`, 2 `retained_floats`, 3 `retained_states`, 4 `born_seq`, 5-9 five `born_*` sets, 10 `frames`, 11 `consumed_frames`, 12 `frame_bursts`, 13 `learned_mins`, 14 `native_creation_seq`, 15 `retained_creations`, 16 `pending_source_releases`, 17 `last_views`, 18 `native_map`, 19 `retired_natives`, 20 `shared_roster`, 21 `pending_forget`, 22 `operation_settled`, 23 `staged_dropped_operations`, 24 `switch_settled`, 25 `staged_dropped_switches`, 26 `pending_selection`, 27 `pending_policy_selections`, 28 `selection_targets`, 29 `retained_selection`, 30 `selection_scopes`.)*

### 1.2 Nested & Adjacent Settlement Structs Audit

| Struct & Location | Audited Fields | Classification | Concrete Action & Exact Source Evidence |
| --- | --- | --- | --- |
| `RetainedTransfer` (`world_settlement_state.rs:32-86`, 19 fields) | `member_predecessors` (`:75`) | **Bound or Delete** | Unbounded `Vec<(TransferTarget, Option<PropertyAttempt>)>` appended at `world_operations.rs:2357-2365`. Cap at `MAX_MEMBER_PREDECESSORS = 8` + `predecessor_overflowed: bool` + eager non-executing prune (Sec 3). |
| `RetainedTransfer` (remaining 18 fields) | `target`, `command_seq`, `policy`, `source_output`, `source_workspace`, `members`, `migration_refill`, `migration_parent_op`, `migration_initial_empty`, `migration_source_index`, `migration_source_view`, `migration_target_view`, `migration_terminal`, `migration_selection_rev`, `pending_member`, `pending_members`, `pending_view`, `detached_destination` | **Keep Strict Correlation** | Required for non-idempotent window moves, whole-workspace migration rollback (`world_settle.rs:1760-1934`), and detached-fullscreen typed proof (`world_settle.rs:681-718`). *(Optional structural cleanup: extract the 9 `migration_*` fields into `Option<MigrationState>` so non-migration `Window`/`View` transfers carry 1 `Option<Box<MigrationState>>` instead of 9 empty fields.)* |
| `RetainedStateBinding` (`world_state.rs:41-51`, 9 fields) | `sticky_meta`, `fullscreen_meta`, `maximize_meta`, `above_meta`, `clear_meta` (`:46-50`) | **Bound or Delete (Collapse to 1 Enum)** | The 5 `Option<*_meta>` fields are mutually exclusive by `target.property`. Replace with one `meta: StateBindingMeta` enum (`Sticky`, `Fullscreen`, `Maximize`, `Above`, `Clear`), making illegal multi-meta states unrepresentable and reducing clone footprint. |
| `RetainedStateBinding` (core fields `:42-45`) | `target`, `pending`, `spent`, `disposition` | **Keep Strict Correlation** (`Sticky`, `Clear`); **Simplify + Recover** (`Fullscreen`, `Maximize`, `Above`) | Add `recovery_attempts: u8` (or track per-window policy recovery cap) for Rule R3; settle `PossiblyExecuted -> Applied` on observed target match (Rule R1). |
| `RetainedSelection` (`world_selection.rs:276-301`, 15 fields) | `foreground_proven: bool` (`:286`) | **Bound or Delete (Delete Dead Field)** | **Verified write-only dead code**: set at `world_selection.rs:1601` and `:1760`, NEVER read in production (`selection_terminal` at `:2619` re-evaluates `classify_focus_feedback(&effect.target, feedback)` directly). Delete field and migrate white-box test assertions in `world_selection_await_tests.rs`. |
| `LatchedSwitchEvidence` (`world_selection.rs:199-203`, 3 fields) | `attempt: PropertyAttempt` (`:200`), `receipt_obs: u64` (`:201`), `confirmed: bool` (`:202`) | **Bound or Delete (Collapse to Enum)** | **Verified dead payload**: `attempt` and `receipt_obs` are written at `world_selection.rs:1957-1958` and NEVER read in production (`selection_terminal` at `:2610-2613` only reads `evidence.confirmed`). Replace `LatchedSwitchEvidence` with a compact `SwitchMemberVerdict { Confirmed, Failed }` enum (zero `PropertyAttempt` cloning per frozen member!). |
| `RetainedSelection` (remaining 13 fields) | `effect`, `parent_op`, `home`, `rev`, `obs`, `members`, `switch_members`, `switch_evidence`, `feedback`, `arrival_ready`, `view_targets`, `view_raw`, `selected`, `affected` | **Simplify to Observed-State Convergence** | Keep frozen target/scope/view obligations; add observed-state convergence for `switch_evidence`, `arrival_ready`, and focus satisfaction (`D1.2`, `D2.2`, Sec 2). |
| `RetainedFloat` (`world_settlement_state.rs:92-102`, 9 fields) | `operation_id`, `command_seq`, `window`, `target`, `source`, `output`, `workspace`, `ambiguous`, `pending` | **Simplify to Observed-State Convergence** | Keep for float-frame completion/refusal accounting; fix `ambiguous` short-circuit (`world_settle.rs:2536`) so external host changes clear it (Sec 4, R2). |
| `RetainedNativeCreation` (`world_settlement_state.rs:108-116`, 7 fields) | `operation_id`, `logical_workspace`, `target_output`, `order_before`, `minted_ms`, `pending`, `ambiguous` | **Keep Strict Correlation** | Destructive native desktop creation; never blind-retry. |
| `FrameMemory` (`world_frames.rs:78-84`), `ConsumedFrameWatermark` (`world_attempts.rs:224-227`), `FrameBurst` (`world_frames.rs:134-139`), `LearnedMin` (`world_frames.rs:261-264`) | All fields | **Keep / Already Observed-Convergent** | Compact, bounded by live window inventory, already observed-convergent (`FrameMemory`, `LearnedMin`) or strict anti-fighting/replay fences (`ConsumedFrameWatermark`, `FrameBurst`). |
| `RosterState` (`world_roster.rs:279-284`, 4 fields) | `settled`, `pending`, `last_refused`, `padding_views` | **Keep Strict Correlation** + **Recover** `last_refused` | Destructive shared-roster plan execution stays strictly correlated; clear `last_refused` on recovery-epoch edges (Sec 4, R3). |
| **Adjacent `FocusState`**: `pending_focus` (`world_close_focus.rs:29-40`), `pending_warp` (`world_cursor.rs:25-33`) | `PendingFocus` (9 fields), `PendingWarp` (7 fields) | **Keep Strict Correlation** | Focus grants and cursor warps are genuinely non-idempotent one-shot user-visible effects. Add destination-arrived guard to `retire_pending_focus` equality retirement for `after_shown.is_some()` (Sec 2.3). |

### 1.3 Audit Summary Counts

- **Top-level `SettlementState` fields (30 total)**:
  - Keep Strict Correlation: **19** (`retained` [Window/Migration], `born_seq`, 5 `born_*` sets, `consumed_frames`, `frame_bursts`, `native_creation_seq`, `retained_creations`, `pending_source_releases`, `last_views`, `native_map`, `retired_natives`, `shared_roster` [steps], `operation_settled`, `switch_settled`, plus `retained_states` [Sticky/Clear]).
  - Simplify to Observed-State Convergence: **6** (`retained_floats`, `frames`, `learned_mins`, `selection_targets`, `retained_selection`, `selection_scopes` -- plus `retained` [View] and `retained_states` [Fullscreen/Maximize/Above] and `shared_roster.last_refused` recovery).
  - Bound or Delete / Move to Transaction Scratch: **5** top-level ephemeral scratch fields (`pending_forget`, `staged_dropped_operations`, `staged_dropped_switches`, `pending_selection`, `pending_policy_selections`) + **3** nested field cleanups (`RetainedTransfer::member_predecessors` bounded, `RetainedSelection::foreground_proven` deleted, `LatchedSwitchEvidence::{attempt, receipt_obs}` deleted) + **1** struct collapse (5 `RetainedStateBinding::*_meta` -> 1 enum).

---

## 2. Exact Observed-State Convergence Rules for Visibility, Workspace Selection & Follow-Switch `switchSettled` (`D1.2`, `D2.2`)

### 2.1 Root Causes Closed

1. **Dropped visibility attempt stall (`D1.2`)**: Today `selection_terminal`
   (`world_selection.rs:2601-2607`) returns `None` until every frozen
   `SwitchMember` receives a correlated `VisibilityAttempt` row matching
   `(window, shown, rev)`. Under latest-only publication dropping, if an
   adapter skips an intermediate publication or omits a `NotCalled` row for an
   already-visible/already-hidden window, `RetainedSelection` stalls
   indefinitely even when observed `WindowFact.visibility` matches desired
   state.
2. **KDE send-follow `already-target` stall (`D2.2`)**: Reproduced live in
   [protocol-wire-live-smoke.md](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/protocol-wire-live-smoke.md#open-finding-no-terminal-for-a-successful-sendfollow)
   (`rev 4 -> rev 5 -> rev 6`):
   - At `rev 4`, send-follow mints `RetainedSelection` (with `effect = Some(focus-4 -> A)`,
     `view_targets = {out -> ws-1}`, `members = [A]`) and `PendingFocus(focus-4 -> A)`.
   - KWin moves A to D1, switches to D1, and defers focus (`decision=deferred reason=not-ready`)
     because A is already active on D1.
   - At `rev 5`, the fresh capture reports D1 current, A homed at D1, and
     `focused_global == A`. `retire_pending_focus` (`world_close_focus.rs:703-704`)
     retires `PendingFocus` immediately via `("equality", "already-target")`.
   - Because `focusRequest` becomes `null`, KWin never emits `FocusFeedback` for
     `focus-4`. Meanwhile `selection_terminal` (`world_selection.rs:2618`) still
     blocks forever on `binding.feedback.as_ref()?`, so `switchSettled` is never
     published.

### 2.2 Shared Fresh Complete Observation Gate

Define one helper predicate `selection_obs_fresh_and_complete(&self, binding: &RetainedSelection, held_scopes: &BTreeSet<DomainKey>) -> bool`:

1. **Causal freshness**: `self.world.staged.observation.observation_seq > binding.obs`
   (strictly newer observation than the issuing report; never self-confirms from
   the pre-switch issuing snapshot).
2. **Complete, unbarred capture**:
   `self.world.staged.observation.inventory_complete == true` AND
   `!self.world.staged.gesture_barrier`.
3. **Complete unaffected screens/scopes**: Every `output` in `binding.affected`
   has `self.screen_complete(output) == Some(true)` AND no `home` in
   `binding.selected` is in `held_scopes`.
4. **No in-flight membership/roster transfer blocking arrival**:
   - No retained `TransferKind::Window` or `TransferKind::Migration` in
     `self.world.settlement.retained` owns `binding.parent_op` or any window in
     `binding.members` or `binding.switch_members`.
   - On `shared_roster_slots()` hosts, `self.world.settlement.shared_roster.pending_plan()`
     does not cover `binding.parent_op` or any window in `binding.members`.

### 2.3 Exact Per-Lane Convergence Rules

#### Rule 1: Per-Member Visibility Convergence (Native-Free `windowSuppression` Hosts)

In `settle_selection_switch` (`world_selection.rs:1880-1980`), for each
`member` in `binding.switch_members` not yet present in `binding.switch_evidence`:

- **Path A (Correlated `VisibilityAttempt` -- highest precedence, unchanged)**:
  If a correlated `(member.window, member.shown, member.rev)` `VisibilityAttempt`
  is staged on this report, evaluate `switch_confirms_target(...)` (`world_selection.rs:2663`)
  and latch `SwitchMemberVerdict::Confirmed` or `SwitchMemberVerdict::Failed`.
  A latched `Failed` verdict is terminal for that binding and is NEVER upgraded
  by Path B.
- **Path B (Observed-State Convergence -- new)**:
  If no correlated `VisibilityAttempt` arrived for `member`, AND
  `selection_obs_fresh_and_complete(binding, held_scopes)` is true, check the
  member's current staged `WindowFact`:
  - `fact` exists, `!self.is_held_window(&member.window)`,
    `!self.is_excluded_window(&member.window)`,
    `!closed.contains(&member.window)`.
  - `self.staged_homing(&member.window).as_ref() == Some(&member.home)` (proves
    the window still belongs to the frozen home).
  - `fact.minimized == Some(false)` AND `fact.host_hidden == Some(false)`.
  - Polarity proof:
    - If `member.shown == true`: `fact.visibility.visible == Some(true)`.
    - If `member.shown == false`: `fact.visibility.visible == Some(false)` AND
      `fact.visibility.suppression_owned == Some(true)` (prevents unrelated
      host hiding or unreadable suppression from falsely satisfying a hide).
  - If all hold, latch `SwitchMemberVerdict::Confirmed`.

#### Rule 2: Per-Output View Convergence (Host-Owned Hosts)

- **Ordinary Desktop views (`detached_destination.is_none()`)**: Keep
  `native_view_verdict` (`world_selection.rs:2128-2131`), which already latches
  `ViewTargetVerdict::Settled` when `self.native_echo_for(output) == Some(workspace)`
  on a complete native list. Require `report_obs > binding.obs` (already
  guaranteed because `settle_selection_switch` runs only on reports after the
  issuing freeze). Correlated `ViewAttempt` refusal with unchanged readable
  preimage still latches `ViewTargetVerdict::Refused(pre)` (`world_selection.rs:2157-2180`).
- **Detached fullscreen views (`detached_destination.is_some()`)**: Unchanged.
  `detached_view_verdict` (`world_selection.rs:2080-2112`) already supports
  observed Branch A (`detached_current_proves`) and historical Branch B
  (`Accepted` post + `post_member`).

#### Rule 3: Focus & Arrival Convergence for `switchSettled` (`D2.2`) + Pre-Switch Equality Race Fix

Two coupled rules close both the live KDE stall and a latent pre-switch race:

1. **Destination-arrived guard on `retire_pending_focus` equality (`world_close_focus.rs:698-705`)**:
   - Today, `report.focused_global == pending.target.0` unconditionally retires
     `PendingFocus` with `("equality", "already-target")` even if `pending.after_shown.is_some()`
     and the mover is STILL on its source desktop on an intermediate report!
   - **New guard**: When `pending.after_shown.is_some()`, equality retirement
     (`FocusEvidenceVerdict::Arrival` or `report.focused_global == pending.target.0`)
     is permitted ONLY when the associated `RetainedSelection` (matching
     `parent_op == after_shown.op`) has:
     - `report.observation_seq > binding.obs` AND `report.foreground_known`,
     - every `view_targets` entry already satisfied (`native_echo_for(out) == Some(ws)` or `ViewTargetVerdict::Settled`),
     - `pending.target` observed at its frozen destination home
       (`staged_homing == Some(destination_home)` and, on host-owned,
       `effective_logical_receipt == Some(destination_ws)` and `fact.output == Some(destination_out)`),
     - `fact.minimized == Some(false)`, `fact.host_hidden == Some(false)`,
       `fact.visibility.visible == Some(true)`.
   - If the destination has NOT yet arrived (e.g., mover A is still focused on
     source desktop D2 before KWin executes the move to D1), `PendingFocus`
     stays pending so KWin retains activation authority if D1's fallback steals
     focus on arrival!
   - *(Note on pipeline order in `world_run_v4.rs:326-336`: `freeze_close_focus`
     -> `retire_pending_focus` runs at `:326`, BEFORE `settle_views_pre` `:328`
     and `settle_rest` `:331`. To evaluate destination arrival accurately against
     settled views/homing, `retire_pending_focus` checks raw staged `native_echo_for`
     / `effective_logical_receipt` directly, OR defers equality retirement of
     `after_shown.is_some()` slots until `settle_selection_switch` at `:335` --
     deferring equality retirement of `after_shown.is_some()` to immediately
     after `settle_selection_switch` is strictly cleaner because `settle_views_pre`,
     `settle_rest`, and `settle_selection_switch` have already run! Supersession
     and close/exclusion checks still run at `:326` so newer user intent ALWAYS
     wins first.)*

2. **Observed Arrival + Foreground Satisfaction in `settle_selection_switch` / `selection_terminal` (`world_selection.rs:1880-1980, 2600-2651`)**:
   - For a focus-bearing binding (`binding.effect == Some(effect)`):
     - **Path A (Correlated `FocusFeedback` -- highest precedence, unchanged)**:
       If `binding.feedback.is_some()`, evaluate `classify_focus_feedback` +
       `binding.arrival_ready` as before. Explicit `FocusVerdict::Refused` still
       produces `SwitchFocus::Refused` and `SwitchOutcome::CompletedWithFailures`.
     - **Path B (Observed Arrival + Foreground Convergence -- new, `D2.2`)**:
       When `binding.feedback.is_none()`, set `binding.observed_focus_proven = true`
       and `binding.arrival_ready = true` iff ALL of the following hold on the
       **same** report:
       1. `selection_obs_fresh_and_complete(binding, held_scopes)` is true.
       2. Every entry in `binding.view_targets` has `ViewTargetVerdict::Settled`.
       3. Every entry in `binding.switch_members` has `SwitchMemberVerdict::Confirmed`.
       4. `self.world.staged.observation.foreground_known == true` AND
          `self.world.staged.observation.focused_global == effect.target.0`.
       5. No superseding focus event occurred in `report.focus_changes`
          (verified by `adjudicate_focus_changes` not returning `Superseded`).
       6. **Observed arrival predicate** (`observed_selection_arrival_ready(binding)`):
          - `!binding.members.is_empty()` AND (on host-owned) `binding.members`
            contains `effect.target`.
          - For every `member` in `binding.members`:
            - `self.staged_homing(&member.window).as_ref() == Some(&member.home)`.
            - `fact` exists, `!is_held_window`, `!is_excluded_window`, `!closed`.
            - `fact.minimized == Some(false)`, `fact.host_hidden == Some(false)`,
              `fact.visibility.visible == Some(true)`.
            - On host-owned: `fact.output.as_ref() == Some(&member.home.output)`
              AND `self.effective_logical_receipt(fact).as_deref() == Some(member.home.workspace.0.as_str())`.
            - On native-free: `fact.output.as_ref() == Some(&member.home.output)`.
            - Readable live frame `let Some(live) = fact.rect else { return false }`.
            - Frame equality gate (approved `DC.1`): if `member.frame == Some(desired)`,
              require `live == desired` OR `self.world.settlement.frames.get(&member.window).is_some_and(|m| m.clamped && m.desired == desired && m.observed == live)`. If `member.frame.is_none()`, readable `live` is sufficient.
     - When `binding.observed_focus_proven && binding.arrival_ready`:
       - `selection_terminal` emits `SwitchEvent { outcome: Complete, focus: Proven, failed: [], fallback: false }`.
       - If `PendingFocus` still holds the matching `(effect.id, effect.target, effect.issued_revision)`, retire it with `("equality", "already-target")` (preserving `pending_warp` exactly like `world_close_focus.rs:753`).

### 2.4 Race-Safety Proof Matrix

| Race / Failure Scenario | Behavior Under Rules 1-3 | Why It Is Safe |
| --- | --- | --- |
| **Stale pre-switch observation** (capture taken before host applied move/switch) | Blocked by `observation_seq > binding.obs` AND destination view/homing checks. | Pre-switch report has `obs <= binding.obs` or still shows old desktop/homing; cannot self-confirm. |
| **Send-follow where mover A is still focused on source desktop D2** | Blocked by destination-arrived guard on `retire_pending_focus` AND `effective_logical_receipt == Some(D1)` + `view_targets` Settled. | Neither `PendingFocus` nor `RetainedSelection` retires prematurely while A is still on D2. |
| **KDE send-follow where KWin defers focus `not-ready` because A is active on D1** | At rev 5 (`obs 5 > 4`), D1 current, A homed at D1, visible, `focused_global == A` -> Rule 3 Path B fires -> `switchSettled` emits `complete, focus: proven` and `PendingFocus` retires `already-target`. | Closes `D2.2` stall without synthetic timeouts or receipt fabrication. |
| **Out-of-order / dropped intermediate publications** (adapter skips `rev 5`, applies `rev 6`, never emits `VisibilityAttempt` / `NotCalled`) | On fresh complete observation where windows are shown/hidden as desired, Rule 1 Path B latches `Confirmed` per member -> `switchSettled` completes. | Aligns with `VISION.md#one-core` latest-only publication dropping. |
| **Genuinely stuck hidden/un-shown window** (host failed to show or hide window) | `fact.visibility.visible != Some(member.shown)` (or `suppression_owned != Some(true)` for hides). Path B returns false; member stays pending (or `Failed` if correlated refusal arrives). | Never falsely reports `complete` for a window stuck in the wrong visibility state. |
| **Wrong-desktop landing** (window landed on D3 instead of D1) | `staged_homing` and `effective_logical_receipt` read D3 != D1. Path B returns false; `reconcile_selection_scopes` / `settle_rest` handles mismatch normally. | Cannot mask a wrong-desktop landing. |
| **Active cross-workspace move / unsettled shared-roster plan** | Gate #4 in `selection_obs_fresh_and_complete` blocks Path B while any transfer or shared-roster plan still owns `binding.parent_op` or `binding.members`. | Preserves follow ordering: arrival proof before switch, switch proof before focus. |
| **Explicit native refusal** (correlated `VisibilityAttempt` refusal, `ViewAttempt` refusal, or `FocusFeedback` refusal) | Path A runs before Path B and latches `Failed` / `Refused` permanently for that binding. | Refusals still report `CompletedWithFailures` truthfully. |
| **User switches away / clicks another window mid-switch** | Superseding focus or third-location view drops `PendingFocus` and `RetainedSelection` before Path B runs (`world_close_focus.rs:688`, `world_settle.rs:854`, `world_selection.rs:616`). | Never fights newer user input or emits false `Proven` after supersession. |

---

## 3. Exact Bound & Eviction Rule for `member_predecessors` (`world_settlement_state.rs:75`)

### 3.1 Why `member_predecessors` Exists and Why It Was Unbounded

When a published `TransferKind::Window` for window `W` is superseded by a newer
command transfer before settling, `retain_latest_window_transfer`
(`world_operations.rs:2336-2369`) appends `(old.target, old.pending_member)` to
`next.member_predecessors`. It serves two exact safety roles in
`world_settle.rs`:
1. **Own-write disambiguation (`world_settle.rs:1250-1297`)**: If `W` is later
   observed at a predecessor's target that had possibly-executed own evidence
   (`Called(Accepted | Threw | unproved Refused)`), core treats it as our own
   delayed write rather than external supersession, updating `source` and
   keeping the latest transfer alive.
2. **A->B->A cycle fence (`world_settle.rs:1078-1083, 1157-1158`)**: If `W` was
   sent `ws-1 -> ws-2` (`op-1`) and then back `ws-2 -> ws-1` (`op-2`) before
   `op-2` is consumed, bare observation of `W` still at `ws-1` must not retire
   `op-2` while `op-1` may still execute on the host.

Under sustained rapid sends where the host lags or drops intermediate replies,
`member_predecessors` currently grows without bound and is deep-cloned on every
`WorldState::clone()` (`world_admit_v4.rs:817`).

### 3.2 Exact Bounded Invariant & Eviction Rules

Add alongside `member_predecessors` in `crates/tiler-core/src/world_settlement_state.rs`:

```rust
/// Maximum superseded published predecessors retained per in-flight window
/// transfer (`docs/principles.md#simplicity` explicit bound rationale):
/// prevents unbounded memory and `WorldState::clone()` growth under rapid
/// cross-workspace sends when host consumption lags. 8 exceeds the maximum
/// concurrent in-flight window moves any single-flight or synchronous adapter
/// (KDE, GNOME, Windows, macOS) can have live simultaneously, while keeping
/// clone and correlation cost O(1) per window transfer.
pub(crate) const MAX_MEMBER_PREDECESSORS: usize = 8;
```

Add one boolean field on `RetainedTransfer`:
- `pub(crate) predecessor_overflowed: bool` (initialized `false`; inherited via
  `next.predecessor_overflowed |= old.predecessor_overflowed` on supersession).

**Four deterministic rules**:

1. **Eager pruning of proven non-executing predecessors** (in `settle_rest`,
   `world_settle.rs:1075`, AND before push in `retain_latest_window_transfer`):
   - Remove any `(pred_target, Some(attempt))` whose `MemberAttemptEvidence`
     proves the predecessor did **not** write:
     `MemberAttemptDisposition::AlreadyAtTarget` OR
     `self.member_refused(attempt, source_output, &pred_target.target_output, &pred_target.target_workspace, host_owned)`.
   - Rationale: `world_settle.rs:1258-1287` already evaluates these to `false`
     for own-write disambiguation; retaining them carries zero information.
2. **Target-keyed deduplication on push** (in `retain_latest_window_transfer`,
   `world_operations.rs:2357-2365`):
   - If `next.member_predecessors` already contains an entry for the same
     `(target_output, target_workspace)` whose `pending_member` is `None` (no
     possibly-executed evidence yet), replace that older entry with the newer
     published predecessor for the same target rather than storing duplicates.
   - If the older entry already carries possibly-executed evidence (`Some(...)`),
     keep the entry with evidence (updating only if the newer also carries
     evidence) so Role 1 never loses own-write proof for that target.
3. **Hard FIFO cap (`len <= MAX_MEMBER_PREDECESSORS`) with overflow latch**:
   - While `next.member_predecessors.len() >= MAX_MEMBER_PREDECESSORS`:
     - First evict the oldest entry with `pending_member.is_none()` (lowest
       disambiguation value).
     - If all entries carry `Some(...)`, evict index `0` (oldest published
       predecessor).
     - Set `next.predecessor_overflowed = true`.
4. **Full fence preservation & clean reset**:
   - In `world_settle.rs:1078`:
     `let outstanding_predecessors = !retained.member_predecessors.is_empty() || retained.predecessor_overflowed;`
   - In `world_settle.rs:1075-1077`: when
     `latest_consumed && (call_source.is_some() || raw_arrival_proves)`, execute
     BOTH `retained.member_predecessors.clear()` AND
     `retained.predecessor_overflowed = false`.

### 3.3 Safety Proof Across KDE, GNOME, Windows, and macOS

- **Memory & CPU**: Strictly `<= 8` entries per active window transfer; worst-case
  correlation scan in `correlate_retain_member_attempts` (`world_attempts.rs:701`)
  and `WorldState::clone()` cost are O(1) per transfer regardless of send rate.
- **Role 2 (A->B->A cycle fence)**: **Zero regression** even past 8 sends,
  because `predecessor_overflowed` keeps `independent_blocked_by_predecessors == true`
  until `latest_consumed` arrives.
- **Role 1 (own-write disambiguation)**: Single-flight D-Bus adapters
  (KDE/GNOME) and synchronous in-process adapters (Windows/macOS) apply only
  the latest publication and never have > 8 distinct live OS move calls in
  flight for one window at once. Even in a theoretical > 8 deep lag, evicting
  the oldest unconsumed entry degrades conservatively to external-supersession
  adoption (never double-moves, never fights the user, never panics).

---

## 4. Transient-Fault Recovery Clearing for Latched `PossiblyExecuted` / `RefusedProven` Bindings

Per [VISION.md](../../VISION.md#reliability) ("Failing open is a safe holding
state, not permanent abandonment") and [Resilience](../principles.md#resilience)
("Never give up permanently... Actively recover failed windows, scopes or
components back to normal management once conditions allow"), we audit every
latched fault site in `tiler-core` and define exact, zero-timer, anti-loop
recovery clearing rules.

### 4.1 Complete Inventory of Latched Fault Sites

| Site & File:Line | Latch Condition | Current Stuck Failure Mode |
| --- | --- | --- |
| `RetainedStateBinding` (`world_state.rs:44-45,256-296`, `world_attempts.rs:620-625`) | `spent = true`, `disposition = PossiblyExecuted \| RefusedProven` | 1) If `StateAttempt.post` was `None` during a transient blip, stays `PossiblyExecuted` forever even after host converges to `target.value`. 2) Commandless `NativeAboveMeta` loses keep-above permanently after a sleep/wake or permission blip because the user has no re-issue command. 3) Inert `RefusedProven` explicit bindings remain in `retained_states` holding the row until next command. |
| `RetainedFloat` (`world_settle.rs:2451,2485,2532-2539`) | `retained.ambiguous = true` | Line `2536` (`if retained.ambiguous { keep; continue; }`) short-circuits BEFORE the external move/resize check at line `2568`. Even after the user manually drags the window elsewhere, the ambiguous float target never retires! |
| `RetainedTransfer` (`world_settle.rs:1162,1183,1222,1295,1372-1386,1532,1641`) | `retained.target.held = true` | Ambiguous `Window` transfer stays held forever, blocking `SetFullscreen`/`ToggleMaximize`/`ToggleSticky` with `KIND_IN_FLIGHT` (`world_fullscreen.rs:57`, `world_sticky.rs:1596`) even after host recovers or user moves window to a third workspace on the same output (`world_settle.rs:1367-1375`). |
| `RosterState::last_refused` (`world_roster.rs:282,1127-1148`) | Identical plan refused once | Suppresses re-issuing identical `SharedRosterPlan` until baseline/currents/transfers change; a transient refusal during sleep/wake or screen-lock leaves compaction/pruning stalled until next unrelated workspace action. |
| `RetainedNativeCreation` (`world_native.rs:1765,1801,1852,1958,1964`) | `slot.ambiguous = true` | Destructive native desktop creation; stays held until generation reset (intentionally never auto-retried to prevent duplicate desktop creation). |
| `DirectionalClearMeta` / `BornClearMeta` (`world_clear.rs:271-763`, `world_born.rs:663-899`) | `retained.ambiguous = true` / `born_attempted` | `DirectionalClearMeta` retires on external unmaximize or next same-window command; `BornClearMeta` intentionally attempts at most once per window lifetime. |

### 4.2 Four Anti-Loop Recovery Clearing Rules (R1-R4)

#### Rule R1: Observed-Target Convergence Always Clears `PossiblyExecuted` (Zero Writes)

- Applies to: `RetainedStateBinding` (`Fullscreen`, `Maximize`, `Above`, `Sticky`),
  `RetainedTransfer`, `RetainedFloat`.
- Trigger: Complete inventory (`inventory_complete == true`), `!gesture_barrier`,
  readable non-minimized non-held non-excluded window fact, `report_obs > binding_issue_obs`,
  and observed property equals `target.value` (for `RetainedStateBinding`:
  `state_readable_value(window, property) == Some(binding.target.value)`).
- Action:
  - `RetainedStateBinding`: Promote `PossiblyExecuted -> AttemptOutcome::Applied`
    regardless of whether the historical `StateAttempt.post` was `None` or
    mismatched during an async lag. For `Fullscreen`/`Maximize`, the settled
    binding is complete and may retire cleanly; for `Sticky`, `run_native_sticky_followups`
    runs its normal `Applied` followup and sets `followup_done = true`; for
    `Above`, `NativeAboveMeta` transitions cleanly into owned-`Applied` state.
  - `RetainedTransfer` / `RetainedFloat`: Observed target arrival already
    settles before any `held`/`ambiguous` guard.
- Anti-loop guarantee: Issues **zero** native writes.

#### Rule R2: External Host State Change Clears Stale `PossiblyExecuted` / `RefusedProven` / `ambiguous`

- Applies to: `RetainedFloat`, `RetainedStateBinding`, `RetainedTransfer`.
- Trigger & Action (only on complete, readable, non-gesture-barred observations):
  1. **`RetainedFloat` (fixes `world_settle.rs:2536` bug)**: Move the external
     host-change check (`current != target && source.is_some_and(|s| current != s) && Some(current) != echo_target && pending_readback != Some(current)`)
     **above** `if retained.ambiguous { keep; continue; }`. If the user or app
     genuinely moved/resized the window away from both `source` and the
     clamped/attempted readback, retire the stale `RetainedFloat` as
     `FloatAbandoned(Some("external"))`.
  2. **`RetainedStateBinding` (`Fullscreen`, `Maximize`, `Sticky`)**: If a spent
     `RefusedProven` or `PossiblyExecuted` binding observes the host property
     change away from its preimage (or match target via R1), remove the stale
     binding (for `Sticky` with `RefusedProven`, only after `followup_done == true`).
     `NativeAboveMeta` preserves its explicit user-relinquish latch
     (`meta.latched = true` on external `below == Some(true)` or `above == Some(false)`
     after `Applied`), so core never fights a user who manually cleared Keep Above.
  3. **`RetainedTransfer` (`Window` with `target.held == true`)**: If the window
     is observed homed at a known workspace distinct from BOTH `source_key` and
     `target_key` (including a third workspace on the same output when
     `effective_logical_receipt` proves it!) and not matching a possibly-executed
     predecessor in `member_predecessors`, retire the held transfer as external
     supersession so `KIND_IN_FLIGHT` clears.

#### Rule R3: Event-Driven Recovery-Epoch Clearing (Bounded Anti-Loop Re-Acquisition)

Define a **Recovery Epoch** (`recovery_epoch: u64` on `SettlementState`,
incremented strictly on discrete host-recovery edges -- zero timers):
- **Edge 1 (Topology / display change)**: Set of live output IDs changes, OR any
  live output's work-area rectangle or scale factor changes (covers sleep/wake,
  monitor hotplug, resolution/DPI change per [VISION.md](../../VISION.md#reliability)).
- **Edge 2 (Hold-to-healthy transition)**: `inventory_complete` transitions
  `false -> true`, OR any screen transitions `complete: false -> true`, OR a
  window transitions from `held_windows` / unreadable fact back to readable fact
  (covers transient permission restore, compositor hiccup, unreadable-fact recovery).
- **Edge 3 (Fresh handshake / generation rotation)**: Already resets all
  `SettlementState` cleanly.

Define explicit bounded policy constant (`docs/principles.md#simplicity`):
```rust
/// Maximum automatic recovery re-attempts per window lifetime (or identical
/// shared-roster baseline) across distinct recovery-epoch transitions.
/// Prevents fighting a permanently-refusing window or host constraint while
/// allowing clean recovery across sleep/wake, hotplug, and permission restore.
pub(crate) const MAX_LIFETIME_RECOVERY_RETRIES: u8 = 3;
```

**Exact actions when `recovery_epoch` advances** (at most **1** action per
epoch edge, bounded by `MAX_LIFETIME_RECOVERY_RETRIES = 3`):

1. **Policy-driven idempotent lane (`NativeAboveMeta` on `StateProperty::Above`)**:
   - If a `(window, Above)` binding is latched `PossiblyExecuted` or
     `RefusedProven`, AND `!meta.latched` (NOT user-relinquished), AND
     `recovery_retries_used < MAX_LIFETIME_RECOVERY_RETRIES`, AND the window
     currently passes `above_publish_healthy`:
     - Increment `recovery_retries_used` (stored in a tiny per-window counter
       pruned on window close/departure) and remove the failed binding from
       `retained_states`.
     - `reconcile_and_decorate_native_above_state` immediately re-acquires
       keep-above once on that recovery transition.
     - If the host STILL refuses after recovery, the new binding latches and
       will NOT retry again until a *later* distinct recovery-epoch edge, and
       stops permanently after 3 lifetime recovery attempts.
2. **Shared-roster plan suppression (`RosterState::last_refused`)**:
   - On Edge 1 (topology change) or `inventory_complete: false -> true`:
     if `last_refused.recovery_retries < MAX_LIFETIME_RECOVERY_RETRIES`, allow
     one fresh plan re-evaluation on the new recovery epoch (carrying forward
     `recovery_retries + 1` if the exact same baseline/plan refuses again).
   - Never loops on steady-state reports; recovers automatically after KWin
     reconfigures or monitor hotplug resolves a transient fence.
3. **Explicit user-command lanes (`Fullscreen`, `Maximize`, `Sticky`, `RetainedTransfer`, `RetainedFloat`, `DirectionalClearMeta`, `RetainedNativeCreation`)**:
   - **NEVER auto-re-dispatch** an explicit user command on a recovery transition
     (violating this would cause surprise delayed window moves/fullscreen flips
     minutes later when plugging in a monitor).
   - **Inert refusal retirement (zero native writes)**:
     - `RetainedStateBinding` (`Fullscreen`, `Maximize`, and `Sticky` once
       `followup_done == true`): when `disposition == AttemptOutcome::RefusedProven`
       and the current report is complete/readable, retire the inert binding
       from `retained_states` (zero writes!) so the row is no longer held in
       `Hold` / `Untouched` forever.
     - `RetainedTransfer` (`Window` with `target.held == true`, approved `DC.2`):
       on a recovery-epoch transition where the window is stably readable at its
       truthful observed workspace, reconcile core's logical home back to that
       observed workspace (`pending_forget` target slot + adopt observed home,
       zero host writes) and drop the held transfer, immediately clearing
       `KIND_IN_FLIGHT`.
     - `RetainedNativeCreation`: if the logical workspace is no longer in the
       output's ring or the output departed, prune immediately; never auto-retry
       creation.

#### Rule R4: Zero Timers & Zero Steady-State Retries

- No timers, no polling, and no per-report retry counters exist anywhere in
  R1-R3 ([Ordering and Races](../principles.md#ordering-and-races),
  [Efficiency](../principles.md#efficiency)).
- On a permanently-refusing window during steady-state operation, `recovery_epoch`
  does not advance -> **0 retries**. Across repeated sleep/wake or hotplug
  cycles, `MAX_LIFETIME_RECOVERY_RETRIES = 3` caps lifetime policy retries to 3.

---

## 5. Contract, Decision & Wave 1 Implementation Plan

### 5.1 Required Documentation Updates

1. **[docs/porting/world-contract.md](../porting/world-contract.md)**:
   - `#one-retained-focus-request` (`:1532-1537`, `:1616-1626`): Document the
     destination-arrived guard on `already-target` equality retirement for
     `afterShown != null` focus requests.
   - `#raw-attempts-and-settlement` (`:1940-1952`): Document bounded
     `member_predecessors` retention (`MAX_MEMBER_PREDECESSORS = 8` +
     `predecessor_overflowed` A->B->A fence preservation).
   - `#visibility-and-focus-ordering` & `#normative-apply-rule` (`:2009-2048`,
     `:2100-2109`): Replace the strict receipt-only completion rule with the
     observed-state convergence rules (Rules 1-3): correlated refusal/failure
     attempts still report `completed-with-failures`, while a fresh complete
     observation (`obs > issuing_obs`) where observed view, homing, visibility,
     and foreground match desired state settles `switchSettled` (`complete`,
     `focus: proven`) cleanly -- including when focus retires via `already-target`
     (`D2.2`).
   - `#freshness-and-recovery` (`:2111-2152`): Add concise Transient-Fault
     Recovery Clearing rules (R1 observed-target convergence, R2 external-change
     abandonment, R3 bounded recovery-epoch clearing with zero auto-replay of
     explicit commands).
2. **[docs/decisions/workspaces.md](../decisions/workspaces.md)**:
   - `#selection-visibility-accounting` (`:34-41`): Update the 2026-11-06
     strict receipt-only clause to reflect its 2026-12-02 `D1.2`/`D2.2`
     supersession by observed-state convergence (retaining correlated-refusal
     truthfulness and stuck-window non-completion).
   - `#transfer-and-view-settlement` (`:10-16`): Cross-link bounded predecessor
     retention and R1-R3 transient-fault recovery clearing.
3. **[docs/decisions/contract.md](../decisions/contract.md)**:
   - `#state-centric-contract` (`:3-16`): Record `MAX_MEMBER_PREDECESSORS = 8`
     + `predecessor_overflowed` and observed-state visibility/switch settlement.

### 5.2 Wave 1 Small-PR Implementation & Test Migration Plan

Each PR is small, self-contained, compiles cleanly across the workspace, and
runs `cargo test -p tiler-core -p tiler-protocol -p omnitiler` plus
`scripts/check-report-cost.sh` where relevant:

| PR | Scope & Exact Files | Behavior Change | Test Migration & Verification |
| --- | --- | --- | --- |
| **PR 1: Dead/Scratch Cleanup & `StateBindingMeta` Collapse** | `world_settlement_state.rs`, `world_state.rs`, `world_selection.rs`, `world_transaction.rs`, `world_run_v4.rs`, `world_admit_v4.rs`, `world_lifetime.rs`, `world_sticky.rs`, `world_fullscreen.rs`, `world_maximize.rs`, `world_above.rs`, `world_clear.rs`, `world_born.rs` | Pure refactor (0 wire/product semantics change): delete write-only `RetainedSelection::foreground_proven`; replace `LatchedSwitchEvidence` with `SwitchMemberVerdict { Confirmed, Failed }`; collapse 5 `RetainedStateBinding::*_meta` fields into `StateBindingMeta` enum; move 5 ephemeral scratch fields (`pending_forget`, `staged_dropped_operations`, `staged_dropped_switches`, `pending_selection`, `pending_policy_selections`) off persistent `SettlementState` onto `WorldTransaction` scratch. | Update white-box assertions in `world_selection_await_tests.rs` that read `binding.foreground_proven` directly (replace with `SwitchEvent.focus` or `classify_focus_feedback` assertions). Verify `scripts/check-report-cost.sh` shows equal or lower Ir/report. |
| **PR 2: Bounded `member_predecessors` (`D1.2`)** | `world_settlement_state.rs`, `world_operations.rs:2336-2369`, `world_settle.rs:1070-1085,1250-1297` | Add `MAX_MEMBER_PREDECESSORS = 8`, `predecessor_overflowed: bool`, eager non-executing predecessor prune, target deduplication, and FIFO cap. | Add unit tests: (a) 100 rapid cross-workspace sends keep `member_predecessors.len() <= 8`; (b) A->B->A cycle beyond 8 sends still blocks bare-target self-confirmation via `predecessor_overflowed`; (c) `latest_consumed` clears both `member_predecessors` and `predecessor_overflowed`; (d) proven `AlreadyAtTarget`/`member_refused` predecessors prune eagerly. |
| **PR 3: Observed-State Convergence for Visibility, Selection & `switchSettled` (`D1.2`, `D2.2`)** | `world_selection.rs`, `world_close_focus.rs:688-756`, `world_run_v4.rs:326-336` | Implement `selection_obs_fresh_and_complete`, Rule 1 Path B observed visibility convergence, destination-arrived guard on `retire_pending_focus` equality for `after_shown.is_some()`, and Rule 3 Path B joint observed arrival + foreground `switchSettled` completion. | Migrate strict receipt-only tests in `world_selection_await_tests.rs` where tests expected missing `VisibilityAttempt` on already-converged facts to stall indefinitely. Add dedicated regression tests for: (a) KDE send-follow `not-ready` -> `already-target` emitting `switchSettled { complete, proven }`; (b) pre-switch source-desktop foreground NOT prematurely retiring `PendingFocus`; (c) stuck hidden/un-shown window NOT completing; (d) correlated refusal still reporting `completed-with-failures`; (e) dropped intermediate publication still converging. Re-verify live KDE leg R (`protocol-wire-live-smoke.md`). |
| **PR 4: Transient-Fault Recovery Clearing (R1-R3)** | `world_settlement_state.rs`, `world_state.rs`, `world_attempts.rs`, `world_settle.rs:2536-2582`, `world_above.rs`, `world_roster.rs`, `world_fullscreen.rs`, `world_maximize.rs`, `world_sticky.rs`, `world_run_v4.rs` | Implement `recovery_epoch` edge detection, Rule R1 (`PossiblyExecuted -> Applied` on observed target match), Rule R2 (`RetainedFloat` external-change bugfix, `RetainedStateBinding`/`RetainedTransfer` external abandonment), and Rule R3 (`MAX_LIFETIME_RECOVERY_RETRIES = 3` for `NativeAboveMeta` & `RosterState::last_refused`; inert `RefusedProven` retirement without re-dispatch). | Add tests for: (a) `RetainedStateBinding` `PossiblyExecuted` promoting to `Applied` on subsequent healthy target read; (b) `RetainedFloat` `ambiguous=true` retiring on external drag; (c) `NativeAboveMeta` recovering keep-above after simulated sleep/wake or hold-to-healthy transition, and stopping after 3 lifetime failures on a permanent refuser; (d) `RosterState::last_refused` clearing on topology change without tight-looping; (e) explicit `Fullscreen`/`Maximize`/`Window` transfer NEVER auto-re-dispatching on recovery edge. |
| **PR 5: Contract & Decision Docs Sync** | `docs/porting/world-contract.md`, `docs/decisions/workspaces.md`, `docs/decisions/contract.md` | Sync normative contract and decision records with PRs 1-4; update active conformance fixtures only if any fixture asserted pre-D1.2/D2.2 stall behavior (preserve frozen fixtures untouched). | Full workspace `cargo test` + `scripts/check-report-cost.sh` + ASCII check. |

---

## 6. Approved Decisions (2026-12-02)

All design trade-offs for Deep-Dive C are approved and ready for Wave 1 PRs 1-5:

1. **`DC.1` -- Observed Arrival Frame Match Strictness for `switchSettled` (`D2.2`) -- Approved Option A (2026-12-02)**:
   - Require readable `fact.rect == Some(live)` AND (`live == desired` OR
     `FrameMemory` records `(desired, live)` as `clamped` OR `member.frame.is_none()`)
     for observed-arrival `switchSettled` (Rule 3 Path B).
   - Preserves `AfterShown` frame fidelity on normal switches while never
     hanging on min-size-clamped windows or `member.frame == None` shared-roster
     send-follow flights (such as KDE rev 4 -> rev 5).
2. **`DC.2` -- Recovery Clearing of Ambiguous `RetainedTransfer` (`target.held == true`) -- Approved Option A (2026-12-02)**:
   - On a recovery-epoch transition (topology/display change or hold-to-healthy)
     with an ambiguous `TransferKind::Window` (`target.held == true`), reconcile
     core's logical home back to the truthful observed workspace
     (`pending_forget` target slot + adopt observed workspace) and drop the held
     transfer with zero host writes, immediately clearing `KIND_IN_FLIGHT`.
3. **`DC.3` -- Explicit Policy Bounds (`MAX_MEMBER_PREDECESSORS` & `MAX_LIFETIME_RECOVERY_RETRIES`) -- Approved Option A (2026-12-02)**:
   - `MAX_MEMBER_PREDECESSORS = 8` (with `predecessor_overflowed: bool`
     preserving the A->B->A cycle fence until `latest_consumed`) and
     `MAX_LIFETIME_RECOVERY_RETRIES = 3` (at most 1 retry per distinct
     recovery-epoch edge for policy lanes `Above` and `shared_roster.last_refused`).
