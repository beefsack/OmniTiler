---
name: omnitiler-review
description: >-
  Project-specific read-only implementation and governance review for OmniTiler.
  Use when reviewing commits, in-flight changes, remediations, or decisions
  (made, deferred, tentative, or open) against OmniTiler's Vision, Principles,
  v4 world contract, gaming safety guarantees, jank-free playbook, and
  repository record rules.
---

# OmniTiler Implementation Review

Read-only review procedure for OmniTiler commits, in-flight working-tree changes,
and decisions (made, deferred, tentative, or open).

## 1. Grounding & Scope Intake

1. Read the project's authoritative documents before judging changes:
   - `VISION.md`
   - `docs/principles.md`
   - `AGENTS.md`
   - `docs/backlog.md`
   - `docs/decisions.md` (and topic files under `docs/decisions/` touched by the work)
   - `docs/porting/world-contract.md` and `docs/spec/functional-spec.md` / `docs/spec/reference-outcomes.md` when reviewing contract or behavioral changes
2. Establish the exact review range:
   - Run `git status -sb` and `git log --oneline <baseline>..HEAD`.
   - Separate commits belonging to the host/track under review from parallel commits landed by other platform tracks.
   - Note any uncommitted WIP files separately and evaluate them explicitly as in-flight rather than landed.
3. Group commits into coherent passes (for example: prior-finding remediation -> core/contract -> platform adapter -> docs/CI -> WIP).
4. Inspect actual diffs and surrounding implementation code (`git show`, file reads) rather than relying on commit messages or summary notes.
5. Verify host compositor or reference WM claims locally against sibling reference clones (for example `../kwin`) using `git show <pin>:<path>` or `git grep <pattern> <pin>`.

## 2. Review Rubric

`VISION.md` and `docs/principles.md` are project-critical: check every change
for alignment with them (weighing trade-offs with `docs/principles.md#priorities`,
keeping the `absolute` parts of Gaming Compatibility non-negotiable).

Treat the six lenses below as a high-signal guide rather than a rigid checklist.
Proportion review depth to risk, skip checks that do not apply to a commit, and
follow leads into surrounding code, tests, or sibling reference sources whenever
something looks subtle or surprising.

### A. One Core & Layering (`VISION.md`, `docs/principles.md#layering`)
- `tiler-core` contains zero OS-specific strings, platform checks, or wire-format details; host differences enter only as platform-neutral capabilities, flags, or options.
- Check for conceptual single-host leakage, not just literal OS strings: flag new core tracking tables, parallel legacy-fallthrough fields, or asymmetric wire arms motivated by one host's actuator fragility (`docs/principles.md#layering`, `#simplicity`).
- Adapters stay thin: capture input, report host facts truthfully, converge to the latest published world state, and render core-described presentation geometry.
- **Cross-platform consistency:** Flag user-visible differences with no documented host limitation or approved decision (`docs/principles.md#consistency`). Flag policy, layout maths or bug fixes in one adapter that duplicate another adapter, or that leave the same bug untracked on another host.
- Explicit user commands always reach core regardless of window state (fullscreen, game, floating, focus); adapters never drop chords on local policy vetoes.
- **Execution-time `CurrentFocus` batch parity:** When an adapter batches commands with `CurrentFocus`, verify that neither prepare-time local policy vetoes / sampled payloads (`float_rect`, mutable window/workspace state checks, `origin: None` rejections) nor post-apply finish/continuation checks (`snap_advance`, arrival/frame checks, cached rects, settle labels) key on the pre-cut stamped window instead of the command's actual execution-time subject.
- Latest-state convergence governs drift correction; superseded publications are dropped rather than replayed.

### B. Core State-Machine Invariants & Resilience (`docs/principles.md#ordering-and-races`, `#resilience`)
- **Guaranteed retirement:** Every retained/pending object (`PendingFocus`, `TransferKind::View`, `RetainedSelection`, `RetainedFloat`, `RetainedNativeCreation`, `StateBinding`, and adapter-side retained queues/claims) must retire or reconcile on every exit path per `docs/principles.md#simplicity` (including unproven feedback, sibling close, and cross-report/cross-event cases where the owning flight or job retires before the proving receipt, event, or observed host state arrives). Never hide a stale transfer only at publication while leaving retained state stuck.
- **Fail closed on missing/held authority:** Do not guess mutable targets (such as falling back to `screens.first()`) when required authority facts (such as `primary` under `PrimaryOnly`) are absent or held.
- **Narrowest-scope isolation:** Bad or conflicting rows hold/refuse only the affected row, window, command, or domain - never reject a whole report for one bad row.
- **Bounded state & anti-oscillation:** Verify bounds and cleanup on maps, predecessor lists, and retry budgets; verify transient observation gaps (unreadable hints, missing work area) do not silently reset burst/clamp guards or wedge future recovery; never replay refused explicit user intent on recovery edges.
- **No timing guesses:** Reject settle sleeps or timing-based causality; require host events or causal readback proofs.
- **Compositor signal vs deferred visibility pass:** When normalising hidden state only on inactive workspaces, check compositor source for synchronous switch, membership-move, or unminimise signals and post-apply captures that can precede the deferred show pass. Require a bounded fallback if the settle hook is unavailable.
- **Idle-adoption suppression vs flight retirement:** When idle native adoption depends on a flight retiring its retained view target (such as `follow_departing_view`), audit every non-arrival drop, including held external adoption and third-output supersession, not just explicit refusal.
- **Timer-removal wake audit:** When a change removes a periodic polling deadline, audit every consumer that runs after an early idle/skip gate (such as `if !woke { return Idle }`) and confirm each event-driven wake producer targeting it promotes the wake flag before that gate, rather than relying on the removed timer to reach the consumer.
- **Deferred gate waiter re-arm:** When a deferred gate makes a one-shot waiter return early, verify the path that opens the gate explicitly re-arms the waiter.
- **Preimage-ledger recovery reachability:** Verify every Restore-first blocker can clear via Plan Restore then Restore: preserved external drift must not wedge unrelated Apply changes, and an empty ledger with blocking saved re-apply approvals must preview their revocation.
- **Token reissue after post-enumeration retirement:** When an adapter retirement path runs after enumeration has stamped opaque window tokens into per-tick `observed`/`retained` slices, check that the retired token is evicted or reissued in the token map and patched in both slices (admitted and unadmitted rows) before capture builds its `live` set; otherwise a recycled handle can suppress the close and inherit the dead window's identity.
- **Fallback gate & cancel parity:** Zero-post fallback routes triggered by a primary refusal must preserve every safety gate (Secure Input, lock screen, fixture/scope fences) and cancellation check of the primary route, rather than routing a generic `Refused` catch-all into a secondary actuator with narrower internal gates.
- **D-Bus post-build dispatch readiness:** Whenever a `zbus` service registers objects via post-build `connection.object_server().at(...)` before claiming a well-known name or issuing one-shot startup seeds, verify it proves object-server dispatch readiness causally (for example a bounded self-addressed `org.freedesktop.DBus.Peer.Ping` reply) before name acquisition.
- **Early-return retirement and hide-path audit:** Audit early-return guards on retirement loops (such as skipping secondary cleanup when a primary retained set is empty) and hide/invalidation handlers (such as returning early on null last-rendered state or skipping suppression when a live output/subject lookup returns null or throws) to ensure secondary retained state still retires, in-flight replies cannot paint after termination, and fullscreen suppression fails closed without re-arming renderer-hidden surfaces.
- **Cached hidden-actor re-show parity:** When style updates only touch visible actors, check that re-show and fast-path fallthrough apply the current style before painting and fail closed on errors, including on reuse after failed first-time styling.

### C. Gaming Compatibility (`absolute`) & 10-Point Jank-Free Playbook (`docs/principles.md#gaming-compatibility`, `#efficiency`)
- **Fullscreen protection:** Exclusive and borderless fullscreen windows receive zero unasked tiling, resizing, refocusing, borders, underlays, or panels; explicit user chords still reach core.
- **Direct scanout (`unredirect`):** Verify compositor overlays cannot abort fullscreen direct scanout (for example, KWin scene-item effects override both `isActive()` and `blocksDirectScanout()` to `false`; GNOME uses `.hide()` / `visible = false`, never `opacity = 0`).
- **Anti-cheat safety:** Check changes against `docs/decisions/gaming.md#anti-cheat-mechanism-limits` and `scripts/check-anti-cheat.mjs` (zero unauthorized `OpenProcess`, `SendInput`, memory reads, or input injection; verify scanner lexical coverage stays tight).
- **Gate metric validity:** For any `absolute` gate metric or measurement method, check existing evidence in `docs/changes/` and the instrumentation source to confirm the chosen metric actually captures the target workload and detects the defect.
- **10-Point Jank-Free Playbook:**
  1. Never block UI, compositor, or hook threads.
  2. 0 ms user input and terminal drag preemption.
  3. Core FIFO press-order batching; drop superseded publications.
  4. 0 ms capture on proven async arrival.
  5. Issue independent host writes concurrently/asynchronously; no serial telemetry blocking apply.
  6. Live-anchored visual overlays.
  7. Zero per-tick pointer/frame hook waste (`<= 2/s` idle wakeups).
  8. No redundant full captures or `O(W^2)` scans.
  9. Cache immutable IPC/session auth with fail-closed invalidation on disconnect/owner-change; avoid hot-path JSON re-parse.
  10. Every bootstrap handshake and long-held wait self-heals on every failure branch.

### D. Rust First, Memory Safety & Simplicity (`docs/principles.md#simplicity`, `#rust-and-memory-safety`, `#file-size`)
- Safe Rust crates preserve `#![forbid(unsafe_code)]`; any unavoidable `unsafe` stays minimal and isolated behind safe APIs.
- Flag any `unsafe impl Send`/`Sync` in Windows FFI (forbidden by `docs/decisions/windows.md#rust-unsafe-guardrail`) and verify condvar wait loops check a mutex-guarded arrival flag/sequence rather than relying on an unlocked external poll.
- For manually `dlsym`'d / `transmute`'d FFI function pointers, verify every parameter and return width against the host SDK C header (especially `unsigned long` / `size_t` / `UniCharCount` vs `u32` on 64-bit targets), particularly when the call site lacks live execution coverage.
- Required C++ uses RAII (no owning raw `new` pointers) and runs under ASan/UBSan in CI.
- Replaced code, shims, and compatibility paths are deleted in the same change (or tracked in `docs/backlog.md`).
- No unjustified timeouts, expiry windows, or retry caps without a stated reason at definition.
- Note production files exceeding ~1,500 LOC or test files exceeding ~3,000 LOC when a split improves readability.

### E. Test Honesty & Verification (`docs/principles.md#testing`)
- Fixtures match real producer wire shapes (sentinel values, native types, object disappearance).
- Regression tests drive production entry points (reports, commands, adapter events) rather than hand-seeding internal state or calling internal helpers directly, except where the real path cannot run in tests with the reason stated in the test (`docs/principles.md#testing`).
- When an offline regression changes internal state before calling a production dispatcher, check whether an intermediate preamble (such as `ensure_workspace_assignments` or observation sync) repairs the change or re-admits the subject before the code under test runs.
- When offline tests guard a new state flag behind a trait seam (such as `NativeOps::read_view`), verify that production checks the flag before deriving the same fact from raw OS state; a map-backed fake can mask the bypass.
- For a wall-clock test that fails under load, check whether its budget starts before preparation or its predicate polls a producer counter that moves before the consumer state lands. Require a virtual clock or a wait on the consumed state, an audit of sibling tests with the same shape, and unchanged active-budget coverage; rerun-until-pass is never a fix.
- When one regression exercises several retirement paths in sequence, check that each starts armed or live; an earlier irreversible retirement must not make later assertions pass vacuously.
- For string-parsed log or trace assertions in unit tests, cross-check the test fixture string against the producer's exact `format!`/`Debug` implementation (including newtype `Debug` formatting) so synthetic fixtures cannot mask a real-output mismatch.
- **Capped stream ordering:** When a log or journal collector reads newest-first, verify downstream line and byte trimming order and normalise to the expected order at the collector boundary.
- Whenever a commit modifies existing test assertions, confirm the change reflects intended spec/contract semantics rather than hiding a regression.
- Verify offline vs live evidence honesty: live-untested items must not be marked fully closed without keeping deferred live verification tracked in `docs/backlog.md` or port notes.
- Run fast read-only checks when the working tree is not contending with active builds (for example `git ls-files docs/changes/archive`, `node scripts/check-anti-cheat.mjs`, `node --test scripts/*.test.mjs`, or targeted read-only linters/tests).
- **Cross-OS wire-shape audit:** When reviewing a v4 wire-format change from a host that skips OS-specific workspace crates (such as Linux-only `tiler-broker`/`omnitiler` on Windows/macOS), sweep inline JSON window/handshake literals and `WindowFact`/`FactName` struct literals/patterns across the uncompiled crates, and verify host TS codecs (such as `kwin/src/world-report.ts` and its tests) plus active v4 conformance fixtures (`test-fixtures/world-wire/v4-active/manifest.json`) stay in parity before pushing to CI.
- **Settings UI without a visual pass:** When a `tiler-settings-ui` change is reviewed without screenshots or a visual check, verify every `iced` `Border` builder sets an explicit `.width(...)` (`Border::default()` has `width: 0.0`, so focus rings and outlines silently render nothing), and that pure view-mapping helpers (channel order, step and arrow direction) have unit tests.
- **Adapter ID-namespace parity:** When an adapter command builder resolves a workspace, window, or output target from native host state, verify the ID namespace matches what core validates (core logical ID vs native lifetime ID) and require at least one end-to-end test through the real core or broker evaluator rather than a stubbed target callback. Apply the same check to adapter-side readiness or receipt predicates (for example selection-arrival or focus-ready checks): they must not accept states that core's receipt verifier (such as `prove_selection_arrival`) rejects, which adapter-only tests cannot reveal.

### F. Repository Records & Governance (`AGENTS.md`, `docs/principles.md#project-records`)
- **No `docs/changes/archive/`:** Completed `docs/changes/` files are deleted, never archived; Git is the only archive. Cited deleted evidence keeps a one-line summary plus a GitHub permalink pinned to the last commit containing the file.
- **Decision governance:** Principles, spec behavior, contract shape, and active decisions (`docs/decisions/*.md`) change only with explicit user approval; inspect contract and decision diffs line-by-line even when a summary calls them "status-only". Check `Status:` amendment dates, reject retroactive edits that fold newer unratified changes into an earlier dated decision entry, and check for stale contradictions across topic files and `docs/spec/functional-spec.md`, plus tentative entries in `docs/decisions.md`. When a docs-only commit uses past tense in a decision index ("gated", "fixed"), grep the code at `HEAD` to verify landing; when a decision changes connection or lifetime semantics, search other active decisions' `Rejected:` lines and `docs/porting/world-contract.md`; when introducing new short decision IDs, check for collisions with existing ID families (for example gaming legs `G1`-`G4`).
- **No leaked local/session data:** Reject local filesystem paths, hostnames, hardware/resource details, or session controls in committed files or commit messages.
- **Backlog hygiene:** `docs/backlog.md` holds pending work only (one line per item, accurate host-environment tags).
- **New workspace crates:** Verify notice-enabled targets and non-product roles are declared in `[package.metadata.omnitiler]` per [third-party notices](../../../docs/decisions/development.md#third-party-notices).

## 3. Decision Review & Recommendations

Every code review must also review all decisions in scope of the report or diff
- made/ratified, deferred/scheduled, tentative, open, and any implicit or
unrecorded product, contract, or architectural decisions introduced by the code
(even when no decision list is submitted):
1. Evaluate each decision against `VISION.md`, `docs/principles.md` (weighing
   trade-offs with `docs/principles.md#priorities`), existing records, good
   engineering, and the actual code diff.
2. Provide explicit feedback and a concise recommendation with rationale for
   every decision across all statuses - confirming sound made decisions or
   flagging revisit triggers/blind spots, advising on deferred and tentative
   decisions, and recommending a concrete choice for every open decision.
3. Never ratify product policy, contract changes, or active-decision edits on
   the user's behalf.

## 4. Review Output Structure

Format the review cleanly for direct handoff:
1. **Line 1 Verdict:** `APPROVE`, `APPROVE WITH NOTES`, or `REQUEST CHANGES` with a one-sentence summary of counts.
2. **Prior-Finding Closure:** Confirm each previously reported blocking issue and record violation is closed (or flag regressions).
3. **Blocking Findings:** Group into committed code bugs, in-flight WIP issues, and repo-record/governance violations. Include clickable `file://` links with line numbers, root cause, and concrete fix direction.
4. **Non-Blocking Notes:** Concise items with file links and line numbers.
5. **Per-Commit Verdict Table:** Commit hash, scope, and `PASS` / `PASS WITH NOTES` / `ISSUE`.
6. **Decision Review & Recommendations:** Table covering every decision in scope (made/ratified, deferred/scheduled, tentative, open, and any implicit decisions in the diff) with its status, feedback, recommended choice/action, and rationale (any change or ratification remains pending user approval).

## 5. Skill & Guidance Maintenance

At the end of a review, if you hit a recurring failure mode, blind spot, or
rubric gap worth capturing, propose a concise, durable update for user approval
(keep reviews read-only by default). Place each rule once and link from
elsewhere (`docs/principles.md#project-records`):
- Review-only verification tactics or audit blind spots belong in
  `.agents/skills/omnitiler-review/SKILL.md`.
- Rules that both implementers and reviewers must follow belong in
  point-of-use documentation, code comments, `AGENTS.md`, or
  `docs/principles.md` (with `SKILL.md` linking instead of duplicating).
- Keep the skill lean: record reusable guidance only, never one-off commit
  history, local paths, or generic learnings lists.
