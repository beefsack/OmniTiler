# macOS convergence after a later frame-setter fence

A two-display dev trace showed size-first writes leaving startup windows and a newly opened window off target. Later legs were fenced; the windows converged only after unrelated AX notifications. Unchanged backstop observations did not trigger a new plan. The uninstrumented trace does not identify the refusing predicate.

- Record a bounded, title-free cause for each fenced later leg in existing frame-write/trace records.
- After a fresh observation and current eligibility prove the target is still wrong, request one newly authorized reconcile. Do not replay the old setter or weaken any live fence, change fullscreen zero-write behavior, or turn repeated fence refusals into a write loop.
- Identify the authority and observation boundaries before implementation. Verify the exact diagnostic tokens and the recovery path with offline tests for unchanged wrong geometry, refusal, supersession, and non-rearming.

The native fence checks desired-slot liveness first. A whole accepted reply bumps the slot even when it emits no frames. At startup and at launch, accepted observation replies interleaved with the initial native writes; nearby taken commands were explicitly superseded. This makes desired-slot supersession a strong candidate, without ruling out transient native membership, homing, show-state reads, or a setter's own final AX rejoin. A recovery must not alter any fence ordering or authority.

The unconditional `frame-set` summary carries `size_first_fence`, `position_fence`, and `size_fence` using the existing fixed diagnostic tokens (`none` when that leg was not fenced). The first-size field identifies a pre-call AX rejoin refusal; the later fields cover both that rejoin and the inter-leg safety fence. The existing `tiler-diag stage=frame` remains opt-in. The fullscreen write-audit grammar is unchanged.

## Convergence decision

An unchanged complete owner backstop read is deduplicated, so it never sends a new reconcile. A fenced partial still has a real size-first setter attempt; raw feedback is staged as ambiguous and the shared plan may suppress its unchanged target/readback pair for 0.5–5 s. Simply bypassing equality once at the one-second backstop can spend the wake before that backoff ends. Dropping feedback would hide a setter that actually ran and alter the shared attempt budget. Repeated whole reports would also replace live desired slots, not just observe the affected window.

Keep the diagnostics and leave recovery pending a decision on authority. Prefer a core-owned eligibility/deadline signal that preserves attempt feedback and shared policy, so the adapter can use a fresh complete observation to request one plan for a still-eligible wrong target without reusing the old command. Alternatively, keep current behavior and use the cause tokens to narrow the native scheduling problem in the next trace. Do not duplicate shared backoff timing in the adapter.

## Offline evidence

The locked macOS library suite passed before the diagnostic was extended to include the final AX rejoin (2,020 passed, three ignored). The three final formatter tests passed, covering separate later-leg causes, title-free fallback, and pre-call rejoin versus a setter's ordinary refusal. Strict Clippy exited zero with the two baseline lint categories forced to warnings; it emitted 48 warnings (including the ten known baseline findings), none in the changed files. No native verification was performed.

In the next startup and launch trace, capture the per-leg cause tokens and correlate them with accepted desired sets and the first exact frame. Once recovery is implemented, verify exact placement without unrelated input and no repeated recovery or fullscreen writes when authority does not clear.
