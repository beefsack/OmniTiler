---
name: omnitiler-review-request
description: >-
  Prepare a self-contained implementation and decision review packet for an
  external OmniTiler reviewer, and judge when to pause for review. Use after
  foundational, large, complex, risky, or policy-touching changes, coherent
  multi-commit milestones, prior-review remediations, or when open/tentative
  decisions accumulate or block upcoming work.
---

# OmniTiler Review Request

Prepare a concise, self-contained handoff packet so an independent reviewer
(with no prior conversation history) can audit the work and all decisions in
one pass using [omnitiler-review](../omnitiler-review/SKILL.md).

## 1. When to Stop and Request a Review

Use engineering judgement to pause for an external review before stacking more
work when any of the following apply:
- **Foundational / load-bearing work:** changes to `tiler-core`, the v4
  contract or wire shape, shared broker/protocol logic, or invariants that
  downstream work depends on.
- **High complexity or risk:** large diffs, subtle concurrency/ordering races,
  `unsafe` or FFI changes, or anything touching gaming/anti-cheat safety.
- **Coherent milestone:** a group of smaller commits that together complete a
  wave lane, bug cluster, or meaningful vertical slice.
- **Subjective or policy-touching trade-offs:** competing design options,
  `VISION.md` / `docs/principles.md` trade-offs, or non-obvious implicit
  choices embedded in code.
- **Decision accumulation or blockers:** multiple tentative/implicit choices
  have accumulated, or open user decisions would steer or unblock upcoming
  work.
- **Prior-review closure:** blocking findings and agreed notes from an earlier
  review are resolved and ready for re-check.
- **Avoid churn:** do not stop for tiny, mechanical, low-risk commits unless
  they complete a milestone or close a prior review.

## 2. Delivery Rule

- External reviews are typically run by a separate reviewer outside the
  implementing session.
- Present the completed review packet directly to the user unless the user has
  explicitly provided a command, tool, or instructions for sending it to a
  reviewer directly.

## 3. Pre-Report Verification

Before writing the packet, ground every claim in the live repository state:
1. Run `git status -sb` and `git log --oneline <baseline>..HEAD` to establish
   the exact commit range and confirm whether `main` is in sync with
   `origin/main` or has uncommitted WIP.
2. Separate commits belonging to the work under review from unrelated parallel
   platform-track commits in the same range.
3. Verify test provenance honestly: distinguish checks you ran directly on
   `HEAD` from checks reported earlier or by another step and not re-run.
4. Check repository record hygiene per `AGENTS.md` and
   `docs/principles.md#project-records`:
   - No `docs/changes/archive/` files.
   - No local filesystem paths, hostnames, hardware/resource details, or
     session controls in committed files or commit messages.
   - No undocumented `.skip`, `.only`, or `.todo`, and no unapproved contract,
     spec, or active-decision edits.

## 4. Review Packet Structure

Keep the report structured (tables and bullets), ASCII-only, and anchored to
exact `path:line` references so the reviewer can jump straight to the code:

1. **Scope & Git State**
   - Baseline commit -> `HEAD` commit and `origin/main` sync state.
   - Commit table (`Commit`, `Scope`) covering only the commits under review,
     plus a separate list of any parallel-track commits in the range or
     uncommitted WIP files (explicitly marked as in-flight).

2. **Prior Review Summary (if applicable)**
   - Prior review identifier/baseline SHA and verdict.
   - Compact table mapping each prior blocking finding and non-blocking note to
     its disposition: `Fixed in <sha>`, `Declined` (with technical rationale),
     `Deferred` (with `docs/backlog.md` reference), or `Still open`.

3. **Change Walkthrough & Invariants**
   - Group changes into coherent passes (prior-finding fixes -> core/contract
     -> platform adapter -> tests/docs).
   - For each change: root cause or intent, key `path:line` references,
     invariants relied on (broker/host ordering, capability gates, bounds),
     and any call-site audits or edge-case checks performed.
   - Cross-host impact: for any behaviour fix or user-visible change, name the
     other hosts with the same code path or failure mode, and say whether they
     were fixed or where the gap is tracked in `docs/backlog.md`.

4. **Decisions Inventory (All Statuses)**
   List every decision touched, relied on, or raised in this pass across all
   buckets so the reviewer can evaluate each and recommend choices on open
   items:
   - **Made / ratified:** Active decisions and contract/spec updates with
     document links and dates. Entries are updated in place, so quote the old
     and new text of any that changed.
   - **Implicit / implementation choices:** Non-obvious design choices made in
     code (retry caps, fallbacks, declined review notes) even if not recorded
     in `docs/decisions/`.
   - **Tentative:** Unchanged or newly introduced tentative entries and what
     evidence gates ratification or retirement.
   - **Deferred / scheduled:** Items deferred to `docs/backlog.md` with their
     exact backlog location and open questions to settle.
   - **Open user decisions:** Each unresolved question with concrete options,
     trade-offs, and your recommended choice (or explicitly state `None`).

   For every decision, name the Vision or principle it follows and any it strains.
   For every functional decision, also give what COSMIC, Hyprland, i3 and sway do,
   with source and tag. If that hasn't been checked, check it before sending the
   packet.

5. **Verification & Evidence Honesty**
   - Exact commands run, pass/fail/skip counts, and provenance (run directly on
     `HEAD` vs inherited/not re-run).
   - Real-broker/fixture vs mock boundaries, and any live/physical checks that
     remain deferred.
   - Explicit list of any existing test assertions modified and why (or confirm
     none changed).
   - Confirmation of anti-cheat (`node scripts/check-anti-cheat.mjs`), archive,
     and record-hygiene checks.

6. **Risk Hotspots & Focus Areas**
   - 1-3 specific areas where subtle races, layering boundaries, contract edge
     cases, or uncertainty deserve the deepest reviewer scrutiny.

## 5. Honesty Rules

- Never hide failed or skipped tests, weaken assertions silently, or present
  offline tests as live host proof.
- Never omit declined review notes or unresolved doubts; surface them plainly
  so the reviewer can verify them.
- Keep the packet lean: link to files and commits rather than pasting large
  diffs.
