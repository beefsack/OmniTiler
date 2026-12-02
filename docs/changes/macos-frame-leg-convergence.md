# macOS frame-setter convergence

- **Status:** the adapter fix passed offline tests and the signed directional burst converged at both cadences. The depth-one feedback repair passed offline regression tests. The shared-core fix for the remaining main-only 25 ms socket churn miss is verified offline; see [diagnosis and outcome](#review-8-shared-core-diagnosis).
- **Goal:** prevent unrelated replies from aborting a still-authorized frame transaction and deliver its attempt feedback with fresh owner facts. No stale setter replay, fence weakening, application-specific timing, or retry loop. Explicit float placement and fullscreen policies are unchanged.
- **Companion:** [diagnostic implementation and offline evidence](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/macos-fenced-frame-convergence.md).

## Problem and evidence

In an unscoped two-display development trace, a startup Firefox window received the size setter but stayed at its old origin underneath a Ghostty tile for about **67 seconds**. A Ghostty window showed the same later-leg refusal. A TextEdit window launched on the secondary display stayed off target for about **5 seconds**, and converged only after a user move. The trace showed, for the same opaque window identity, `kind=frame-size outcome=called`, followed by `kind=frame-position outcome=fenced-no-call` and `kind=frame-size outcome=fenced-no-call`. The resulting `frame-set` was `outcome=partial-applied exact=false`; the startup case retained the old origin even when the size matched the requested tile. The startup and launch cases each repeated the partial result before unchanged backstop reads stopped producing observations. A subsequent notification produced a fresh observation, new command, and an exact readback. These are native geometry observations, not proof of pixel presentation.

## Mechanics before the adapter fix

1. **Native actuation.** [`native_tile_backend.rs:234-313`](../../crates/tiler-macos/src/native_tile_backend.rs#L234) checks worker/session safety, exact process identity and scope, CG ownership, topology revision, singleton current user-Space membership, and minimized/hidden/fullscreen state. [`apply_scoped_frame`, :334-555](../../crates/tiler-macos/src/native_tile_backend.rs#L334) runs SIZE -> POSITION -> SIZE, rechecking the fence before each later leg and retaining bounded per-leg AX readback. A fresh exact read can skip a redundant leg, but never bypasses a fence. A native setter also re-joins its exact AX element before making the native call ([`:2674-2765`](../../crates/tiler-macos/src/native_tile_backend.rs#L2674)). The entry fence yields `FencedNoCall`; a later-leg safety skip yields `PartialApplied` after the first setter path has run. The audit record, not `PartialApplied` alone, proves that a native call actually occurred in these traces.
2. **Desired-state supersession.** [`FrameSlot::set_latest`, `runtime_thread.rs:724-777`](../../crates/tiler-macos/src/runtime_thread.rs#L724) advances the slot revision on every accepted handoff. [`world_dispatch.rs:3429-3486`](../../crates/tiler-macos/src/world_dispatch.rs#L3429) installs a whole desired set, including empty sets for live apps omitted by the reply. The native transaction pins the revision at entry ([`native_tile_backend.rs:1527`](../../crates/tiler-macos/src/native_tile_backend.rs#L1527)); `effect_alive` refuses on drift ([`:2553-2563`](../../crates/tiler-macos/src/native_tile_backend.rs#L2553)). This is stricter than checking only whether the rectangle changed.
3. **Observation and feedback.** The owner performs a bounded silence backstop at about one second ([`native_tile_backend.rs:1135-1178`](../../crates/tiler-macos/src/native_tile_backend.rs#L1135), owner loop [`:2045-2111`](../../crates/tiler-macos/src/native_tile_backend.rs#L2045)). The worker stages polled and post-batch snapshots against the last sent state ([`runtime_worker.rs:194-211`](../../crates/tiler-macos/src/runtime_worker.rs#L194), [`:1344-1359`](../../crates/tiler-macos/src/runtime_worker.rs#L1344), [`:1909-1928`](../../crates/tiler-macos/src/runtime_worker.rs#L1909)); equal observations are dropped. A published scoped observation goes through normal lifetime, topology and coverage checks and can dispatch reconcile ([`runtime_native.rs:496`](../../crates/tiler-macos/src/runtime_native.rs#L496), [`world_dispatch.rs:568`](../../crates/tiler-macos/src/world_dispatch.rs#L568)). `AxResult` instead stages feedback for a later report and invalidates the report watermark, but does not immediately reconcile ([`runtime_thread.rs:2431-2473`](../../crates/tiler-macos/src/runtime_thread.rs#L2431)). [`world_runtime.rs:1933-1973, 2049-2117`](../../crates/tiler-macos/src/world_runtime.rs#L1933) correlates against the emitted command/current app generation and maps `PartialApplied` to `FrameSetter::Threw`, with readback only when safely carriable. A pre-call no-op stages no attempt.
4. **Shared authority.** [`world_frames.rs:68-125`](../../crates/tiler-core/src/world_frames.rs#L68) retains `FrameMemory` keyed by the desired/observed pair. Transient suppression starts at **500 ms**, doubles on consecutive same-pair failures, and caps at **5 s**; stable clamp holds for the same pair, changed pairs are not suppressed by that memory, and clockless attempts do not prove a timed hold. [`consume_attempt`, :183-252](../../crates/tiler-core/src/world_frames.rs#L183) derives memory from accepted/refused/ambiguous setter evidence, readback and current observation; exact settlement clears suppression, not durable learned minima. [`settle_frames`, :654-762](../../crates/tiler-core/src/world_frames.rs#L654) skips stale attempt IDs, spends eligible tiled burst budget, updates learned minima only from qualified evidence, and prunes dead lifetimes. The test-only [`is_stale_replay`, `world_attempts.rs:205-215`](../../crates/tiler-core/src/world_attempts.rs#L205) describes the same ID ordering checked by the production consumed watermark: equal/older attempt IDs cannot respend even if the clock or facts differ. [`world_frames.rs:561-640, 765-784`](../../crates/tiler-core/src/world_frames.rs#L561) also gates two consumed attempts per observed burst with existing quiet/continuity rules. The publish gate combines suppression and burst limits with ordinary eligibility ([`world_publish.rs:880-930`](../../crates/tiler-core/src/world_publish.rs#L880)). Neither expiry itself nor staging feedback wakes the owner or authorizes a write.

## Cause: demonstrated vs inferred

- **Demonstrated:** native size was called, later writes did not call, and the window stayed off target. Unchanged reads were deduplicated; no fresh reconcile occurred until an unrelated notification. This is a missing wake, not proof that the app clamped the position or that shared policy should permit unlimited attempts.
- **Leading hypothesis:** an accepted whole desired set superseded a live transaction between size and position. Startup replies overlapped the writes and adjacent pending commands were explicitly superseded. At launch, accepted observation replies also overlapped the transaction, including a reply emitting zero frames; the slot still advances. The archived trace lacks the refusal predicate. Native membership/homing, topology, show-state reads, and the setter's own AX rejoin remain alternatives. Similar requested rectangles and topology revisions do not refute slot supersession.
- **Why a naive one-shot is insufficient:** an equal observation force-published on the first one-second backstop can reach shared policy inside the backoff window after repeated partials. A reconcile can legitimately emit no frame; an adapter spending its only wake on that report then has nothing left when backoff expires. That is a design failure mode, not a claim that the old trace already contained a forced wake. Burst or coverage holds can also independently withhold authority.
- **Next discriminator:** [`native_tile_backend.rs:1059-1078`](../../crates/tiler-macos/src/native_tile_backend.rs#L1059) adds fixed `position_fence=<token> size_fence=<token>` fields to the existing unconditional `frame-set` line. Examples: `frame-superseded`, `revision-drift`, `membership-unreadable`, `fullscreen-withheld`, `wid-not-joined`, and `none` (not fenced). Existing opt-in frame details use `leg1=safety:<cause>` / `leg2=safety:<cause>` for inter-leg safety skips. Correlate the new fields with accepted replies, reread triggers, and the next exact frame. This distinguishes slot invalidation from native refusal without extra native queries or titles.

The diagnosis, options and verification plan above and below are historical;
the [Review 7 outcome](#review-7-outcome-and-adapter-fix) supersedes them.

## Options

| Option | Mechanism, invariants and failure modes | Cross-platform impact and tests |
| --- | --- | --- |
| **A. Core-owned eligibility/deadline (recommended)** | Ask core which time gate still applies to the exact settled pair. Use that result only to schedule one fresh observation/reconcile; retain feedback and all live gates. Risk: stale hint or unconsumed feedback could permit an early wake; return `Unverified` and require exact correlation, not speculative authority. A time hint cannot make an incomplete scope eligible. | Add an opt-in in-process query if feasible; Windows and KDE neither schedule wakes nor change writes, and their current wire contract stays unchanged. Core tests cover query/publish parity and unchanged normal replies; macOS tests cover promotion, cancellation and boundedness. |
| **B. Mirror backoff in macOS** | Duplicate pair keys, failure counts, clocks and burst timing, then request one report at an estimated expiry. Keeps feedback/native fences but drifts on attempt redelivery, accepted clamp, pair changes, incomplete inventory or future policy changes. A coarse 5 s wait is still a policy copy, adds latency and cannot satisfy non-time holds. | No immediate Windows/KDE runtime changes; shared policy changes would have to update a macOS mirror and its parity fixtures. Test counter reset, caps, all settlement classes and stale/out-of-order rows; even passing parity does not eliminate future drift. |
| **C. Force one or repeatedly republish unchanged reads - reject** | One forced report can be too early. Repeated whole reports advance unrelated app slots, can create the same later-leg refusals, and can produce a report storm when a target never becomes writable. Setter fences remain but are not a rate limit for reports. | macOS-only origin, shared report/settlement load; copying the pattern to Windows/KDE would create equivalent churn. Fake time should reproduce a forced report inside backoff and show repeated accepted replies superseding siblings without progress. |
| **D. Suppress attempt feedback for fenced partials - reject** | Would avoid a backoff only by hiding a real size-first call; ordinary AX failure may coexist with fencing. Changes what shared attempt, replay and burst budgets see and can erase evidence needed to distinguish benign and persistent failure. Pre-call no-call treatment is not valid for the whole partial transaction. | A macOS-only producer change still breaks shared evidence semantics; generic adoption would affect Windows/KDE settlement. Tests must distinguish actual native calls, no-call, partial and mixed refusal cases and prove that real calls still count. |
| **E. Diagnostics only; defer** | No policy or scheduling change. Isolates the refused predicate and may support a narrower native scheduling fix, but leaves windows wrong until a genuine observation change. | Windows/KDE/core unchanged. Offline tests pin finite cause tokens and redaction; later macOS trace identifies the predicate and compares time to exact geometry. |

## Proposed design for review (not implemented)

**API sketch.** Prefer one read-only query on the engine-thread-owned `WorldEngine`, called via macOS `WorldSession`. Keep `WorldReplyV4` ([`world_report.rs:2836`](../../crates/tiler-core/src/world_report.rs#L2836)) and the wire codec unchanged. The query would take an exact current window/lifetime binding, controlled scope, target/observed `Rect` pair, the correlated `FrameAttempt.attempt_id`, and a sample of the same monotonic clock used in reports. Proposed value: `FrameReconcileWake::{Unverified, NoWake, AtMonotonicMs(u64), ReadyToObserve}`. `Unverified` includes clocks or coverage that cannot prove a decision and feedback not yet consumed. `NoWake` includes an exact match, lost control, obsolete pair/lifetime, stable clamp, or a hold without a reliable time edge. `AtMonotonicMs` is the earliest time at which the existing time predicates cease withholding for the unchanged evidence (including any provable burst quiet boundary), not a lock or a write lease. No core timer, mutation, reset, or setter is implied. Factor from the existing memory and burst predicates rather than reproducing them in the query. If exact, current desired geometry cannot be checked without changing publish semantics, make the hint an opt-in result of the existing publish calculation (bounded to queried windows) and review that interface explicitly; do not infer authority from a previous desired vector.

**Bind the episode to evidence.** On macOS, arm only for a controlled layout command for which at least one native frame setter was actually called and a later leg was fenced; a non-fenced partial, pure no-call, and explicit placement token never arm. Carry the typed native facts independently of the diagnostic strings. Keep ordinary `FrameAttempt` staging and correlate to the actual attempt ID used by core. Track at most one opportunity per exact window lifetime and continuous desired target (including its domain); unrelated reports and a fence on the recovery transaction do not replenish it. On proven exact placement, close/lifetime reuse, target replacement, loss of control, or invalid scope binding, retire the pending opportunity. To prevent repeated arm/recover cycles on the same unchanged target, retain its spent state until true lifetime replacement or target supersession, not merely an exact observation or another partial. Keep state bounded by tracked lifetimes, kill it on owner teardown, and do not carry a `FrameCommand` or an AX handle forward.

**Wake, prove, and plan.** Use existing backstop notifications and report plumbing. A due probe is read-only and must obtain a new, complete observation of the same exact live owner/domain, still off target, and a current positive native eligibility check, including session, process/CG identity, topology, membership and show-state. Do not substitute stale slot authority or pin the probe to an old slot revision. Core must still confirm control/target and authorize any newly emitted command; the owner must run all existing fences again before writing. If feedback is still staged because the unchanged snapshot has never been sent, core cannot give its deadline yet. Prototype that bootstrap explicitly: allow **at most one** fresh, normal observation to deliver the staged feedback without spending the recovery opportunity, then use the accepted state to schedule at most one proof-bearing recovery observation. The bootstrap itself is a normal reconcile and can emit a current matching frame (e.g. if policy is already clear); if it does, debit that opportunity rather than force a second. This exception must not generate a frame before the native eligibility proof; if that cannot be achieved with the ordinary observation path, review a narrow non-actuating feedback ingest seam rather than silently adding one. Keep the currently accepted reply/observation as the only source of command authority. Handle engine-inbox backpressure without consuming the wake on failed admission; handle a stale queued proof by retiring it or replacing it only with fresh proof under the same unspent opportunity, never by replaying a write.

**Failure and containment.** If a fence persists, ordinary backstop reads may notice it later, but do not send repeated reports, dispatch setters, or poll faster than the existing cadence. Prefer proving eligibility from facts already read; if a read-only native probe is needed, only run it for an armed, due subject, coalesced to the backstop and canceled on invalid binding. Review the worst-case added read cost for a permanently blocked subject; a finite expiry would bound the cost but explicitly relinquishes recovery for fences clearing after that horizon. An eligibility race after admission can still cause a no-call/partial; never re-arm on that recovery result. This is bounded recovery, not a guarantee against persistent fences, real app clamps, or changes that concurrently remove control. Fullscreen must remain zero-write at proof, plan and effect boundaries; neither the hint nor expiry provides any fullscreen exemption. Replay checks, transient suppression, learning and burst settlement are unchanged; a real new write has a new command and attempt ID and spends current budget normally. **Windows and KDE opt out by default**; no adapter is required to wake on a hint.

## Questions for the independent reviewer

1. Can the exact controlled target and consumed attempt be queried from the engine's accepted state without retaining a second desired map or changing v4 wire semantics? If not, which minimal typed result belongs at the publish gate, and how will an opt-out preserve other adapters' replies?
2. Does one bounded feedback-delivery observation solve the bootstrap when the attempt is staged but unconsumed? Can it remain safe if it performs a normal reconcile, or must feedback ingestion be split from actuation? In either case, show that an early no-frame reply cannot consume the one recovery opportunity and that a matching intervening command does consume it.
3. Are pair identity, exact lifetime, coverage watermark, report-time clock, and attempt ID sufficient to invalidate the hint under stale reply order, topology drift, recycled WIDs/PIDs, user moves and newer target publication? Which predicate is authoritative at the last pre-effect boundary?
4. Does the proposed lifetime/continuous-target bound prevent re-arming on fault and still accept a genuinely new target? Does a persistent fence impose acceptable read-only overhead at the current cadence, or should the product explicitly accept a finite recovery horizon?
5. Prove no successful or partial attempt escapes settlement, no policy gate is reset manually, and no fullscreen/hidden/minimized/unhomed window can receive an automatic recovery write. Check whether supersession-only diagnostics justify a narrower producer fix without relaxing stale-effect fences.

## Proposed verification

- **Core unit:** fake monotonic time for exact vs wrong pairs; initial 500 ms, doubled and capped deadlines, just-before/at/after bounds, stable clamp, missing clock, consumed/unconsumed and replayed attempt IDs, and burst/quiet/coverage vetoes. Verify the query does not mutate budgets, settlement, attempt counters or publication; compare hints against normal publish outcomes. Test lost control, target change, and reused lifetime. Keep existing shared core and protocol tests unchanged where practical.
- **macOS unit/integration, offline:** reproduce SIZE called, later legs fenced, identical off-target complete reads before/after clear. Assert no extra command before clearance and exactly one newly authorized command afterward, with a new command and attempt ID. Exercise a queued/staged receipt, an early empty reply, a matching intervening plan, queue pressure and stale observation rejection. Cover persistent fence, second fenced recovery, fullscreen, minimized/hidden, incomplete/moved-domain observations, termination/WID reuse, pre-call no-call, non-fenced partial, explicit float placement, and a sibling whose unrelated work must not churn. Verify diagnostic output separately from recovery decisions.
- **Compatibility:** shared core/protocol frame-policy and wire tests, macOS library/targeted tests, and Windows/KDE offline adapter suites. If no reply shape changes, existing wire and accepted-plan fixtures should remain unchanged. If a wire change is proposed, review old-reader compatibility and default-disabled behavior before adoption.
- **Later native acceptance:** rerun the startup overlap and secondary-display launch trace. Confirm the refusing predicate and correlate clearance with a fresh complete observation, accepted new command and first exact frame without touching the window. Negative control: hold a fence and observe no repeated reconciliation, and verify zero native frame writes to a fullscreen subject across the same trace.

## Offline evidence so far

- Locked macOS library suite: **2,020 passed, 3 ignored** before the diagnostic was extended to the setter's final AX rejoin. All **3** targeted formatter tests passed on the final implementation, covering independent leg causes, sanitization, and the difference between a pre-call rejoin refusal and a setter failure after a call.
- The Clippy command (`cargo clippy --locked -p tiler-core -p tiler-protocol -p tiler-macos --all-targets -- -D warnings --force-warn dead_code --force-warn clippy::type_complexity`) returned 0 because those two categories were forced to warnings. It reported **48 unique warnings**, of which **10** matched the known baseline (nine Windows log-sink dead-code findings and one macOS restart-test type-complexity finding). The other 38 were in files outside the diagnostic patch; their historical baseline was not established, so this is not a clean strict-Clippy pass. No findings in the diagnostic files. No recovery tests or native/desktop tests were run.

## Review 7 outcome and adapter fix

Review 7 rejected a macOS-only core wake query and recovery sidecar. The
confirmed adapter failures are app-wide revision churn that fences unchanged
in-flight targets, and staged attempt feedback that can wait behind
unchanged-observation deduplication.

The adapter fix compares authority for the exact in-flight window, including
real target changes, holds and withdrawals, and logs a bounded change witness.
One ordinary observation report carries coalesced attempt feedback with fresh
owner facts. Shared core, the protocol, native safety fences and one-shot
authority stay unchanged. The adapter neither replays setters nor schedules
backoff expiry. If traces show genuine timed holds still stalling, a shared
wake deadline and finite core retry cap would need their own review.

The adapter's nine focused checks passed, covering exact republish, sparse
and unrelated updates, changed target or topology, hold and withdrawal,
the exact explicit token, the title-free witness, and coalesced feedback
with equal owner facts. The locked macOS library suite passed 2,045 tests
with three ignored. Strict Clippy (`-D warnings -W dead_code -W
clippy::type_complexity`, without `--force-warn`) exited 101 on the nine
existing Windows log-sink dead-code errors; it is not a clean Clippy pass.

Both signed bundles rebuilt and verified. The directional and main-only
socket arms completed at both cadences using the [failing fixture baseline](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/macos-frame-burst-baseline.md#failing-live-baseline)
and the same geometry oracle. Both proved owned-Desktop isolation, shell
presentation and clean restoration, reaped the product and awake companion,
and cleared their receipts. The directional wrapper exited 1 solely for the
known owned-fixture focus trace, as in the baseline; its completed JSON
and reconciled 48 dispatches establish the run outcome. The two-display
socket arm was not retried.

All columns compare baseline -> adapter fix. Exact settle is rounded to
the nearest millisecond; `-` means not exact within the observation window.

| Burst | Frame sets | Superseded partials | Stale replies | Off-target / overlaps | Exact settle (ms) | Bounce |
| --- | ---: | ---: | ---: | --- | --- | ---: |
| Directional, 0 ms | 15 -> 16 | 13 -> 11 | 1 -> 2 | 1 / 1 -> 0 / 0 | - -> 863 | 1 -> 2 |
| Directional, 25 ms | 16 -> 15 | 12 -> 9 | 1 -> 2 | 0 / 0 -> 0 / 0 | 121 -> 103 | 4 -> 11 |
| Main-only socket, 0 ms startup | 6 -> 6 | 0 -> 0 | 0 -> 0 | 0 / 0 -> 0 / 0 | 560 -> 638 | 0 -> 0 |
| Main-only socket, 0 ms churn | 6 -> 6 | 0 -> 0 | 0 -> 0 | 0 / 0 -> 0 / 0 | 427 -> 466 | 12 -> 12 |
| Main-only socket, 25 ms startup | 6 -> 6 | 0 -> 0 | 0 -> 0 | 0 / 0 -> 0 / 0 | 682 -> 1,772 | 0 -> 0 |
| Main-only socket, 25 ms churn | 14 -> 9 | 0 -> 0 | 0 -> 0 | 1 / 0 -> 3 / 0 | - -> - | 13 -> 12 |

The 20 remaining directional superseded partials all have a witness:
13 changed rects and seven controlled-to-held withdrawals. Neither
directional run ended off target, but bounce and stale replies increased.
The three socket misses were stable small rectangles at their tile origins,
with exact setter readbacks earlier and no subsequent frame write after
the resize. This is a post-resize convergence miss, not a later-leg fence;
the trace does not establish why no new write was emitted. The socket
startup slowdown at 25 ms likewise had no setter fences or partials.

Independent review found no native authority blocker. At queue depth one,
a real completion can now enter alongside its fresh owner read in one
FIFO admission. When the inbox or worker buffer overflows, it keeps the
newest correlated attempts per window and settlement lane. Pre-call
refusals and tokenless reveals cannot displace correlated feedback. A
failed owner read still leaves feedback waiting for fresh facts; it does
not arm a retry or replay a setter.

All six focused offline tests passed, including a depth-one core clamp
settlement with post-write facts and newest-attempt overflow at both
queue boundaries. The locked macOS library suite passed 2,049 tests
with three ignored. Strict Clippy again stopped on the nine existing
Windows log-sink dead-code errors. Live fixtures were not rerun.

## Review 8 shared-core diagnosis

Review 8 traced the three undersized tiles to exact setter readbacks
followed by owner snapshots taken after the fixture shrank the windows.
Core treated those later frames as permanent clamps. Neither transient
backoff expiry nor the burst cap explains the lack of correction: the
setters were accepted, only one burst attempt was spent per affected
window, and later reconciles ran. A timed wake would not have helped.

The [shared frame evidence rule](../porting/world-contract.md#coordinates-and-safety)
distinguishes this drift from a real synchronous clamp. The existing burst
budget bounds repeated fighting. The native socket churn arm has not been
rerun with the core fix.

Before the core fix, the offline reproduction returned
`Hold(ConstraintClamp)` instead of `Controlled` after the first size
mismatch. The final core tests distinguish that recovery from a second
drift within the burst (held until quiet) and a corroborated synchronous
clamp (still held after quiet). A correlated explicit float attempt also
withholds the spent operation token while keeping the target: a repeat
write must not depend on the adapter retaining its bounded duplicate
guard. The exact-readback float regression proves this independently
of clamp memory.

`cargo test -p tiler-core --quiet`: 2,918 passed.
`cargo clippy -p tiler-core --all-targets -- -D warnings`: passed.
