# macOS burst responsiveness and input accounting

Measure tap-to-receipt latency for focus and move separately, using the
signed fixture-only directional burst on an isolated owned Desktop at
nominal 0 and 25 ms gaps. Compare with the earlier ordinary-app captures;
distinguish engine dispatch, worker wait, native attempts, engine receipt
and readback. Neither a receipt nor a readback proves painted latency.

Split consumed chord refusals by the first failed admission predicate.
Keep the aggregate, report tap-channel drops separately, and preserve
the matched-edge partition. Do not change interception, admission, or
effect authority. Change worker scheduling only if joined fixture
evidence proves a macOS adapter cause; keep shared core and protocol
unchanged.

Acceptance: verified fixture isolation and restoration, stage joins
with missing completions counted explicitly, a regression for the
stop-summary split, and the locked macOS library and Clippy gates.

For move, treat post-batch readback as part of the path to an engine receipt
when the owner pairs fresh facts with frame-attempt feedback. Do not add this
readback to the receipt total a second time. A single move can emit several
frame commands, and latest-only slot updates can leave some without a call.
Report the joined receipt population rather than imputing zeros to those
commands. Focus uses a separate result path and a native call can precede a
stale engine receipt.

Durations are median/max milliseconds, rounded; `n` counts joined
actions for the relevant endpoint. Worker wait uses the runtime
bind-to-worker-dispatch timestamps for the same PID, generation and
command/request (millisecond resolution), taking the largest joined
wait when an action has several commands. It is not the residual after
subtracting engine and native time from the receipt. Readback is the
attributed post-batch observation duration, not an exclusive per-chord
cost or proof of convergence. A focus receipt can report no native call.
In the focus rows, batch readback is for frame work attributed to the
focus action's trace, not the duration of the selected-focus oracle.

| Capture | Tap → engine | Engine / core | Worker wait | Native attempt | Batch readback | Tap → receipt |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Move fixture, 0 ms | 219/454 (24) | 5.6/12.3 · 4.0/9.0 (24) | 11/29 (13) | 34/46 (13) | 17/22 (15) | 295/573 (13) |
| Move fixture, 25 ms | 13/22 (24) | 6.3/8.2 · 4.6/6.3 (24) | 30/102 (14) | 29/98 (14) | 18/38 (15) | 140/216 (14) |
| Focus fixture, 0 ms | 260/500 (24) | 5.1/10.1 · 3.7/7.7 (24) | 33/45 (6) | 18/20 (5) | 16/37 (12) | 350/534 (10) |
| Focus fixture, 25 ms (partial) | 11/21 (22) | 5.6/9.3 · 3.9/7.0 (22) | 21/47 (7) | 12/20 (7) | 23/39 (18) | 71/104 (13) |
| Unscoped, instrumented focus | 14/45 (59) | 4.2/11.0 · 2.7/6.8 (59) | 27/72 (38) | 30/84 (38) | 28/57 (59) | 96/137 (39) |
| Unscoped, instrumented move | 14/45 (99) | 3.8/11.9 · 2.1/7.8 (99) | 36/170 (82) | 37/109 (82) | 20/51 (95) | 136/217 (82) |

The earlier unscoped trace (no forwarded stage timing) reported 4–8 ms
core replies, 74/153 ms focus and 139/195 ms move receipts, and seven stale
focus receipts after native calls. In the fixture, the zero-gap backlog
is chiefly before engine dequeue. At 25 ms worker wait and native work
remain material, but the measurements do not isolate a missing wake or
justify changing scheduling. No wake fix was made. The 25 ms isolated
move and mixed ordinary-app samples are not a before/after comparison.

Across the two move series, 27 of 48 traces joined to native apply;
the other 21 are not zero-latency samples. Across focus, 12 of 46 joined
to native apply. The engine logged 22 stale focus results (11 per
cadence); ten joined to a native apply, five per cadence. Only two
focus results applied at the engine. A successful attempt or a stale
receipt is not a painted result. The second unscoped trace recorded five
stale focus results.

A post hoc join of the partial capture found that measured same-owner
frame/readback work overlapped bind-to-dispatch by more than 2 ms
for seven of the ten stale receipts with a native attempt (four at
0 ms, three at 25 ms), but overlapped native-end-to-receipt for
only one. Neither of the two applied receipts had that overlap.
One stale receipt did not join to a measured action. The timestamps
are millisecond-resolution; co-occurrence does not show that the owner
caused stale reception or missed a wake.

The move arm completed both cadences. The focus arm completed the zero-gap
series and posted 22 chords at the 25 ms gap. The next post refused before
key-down: the fixture's fresh selected-window oracle saw a different
owned window than the one selected at the start of the post. The guard
was not bypassed. Teardown proved presentation and current Desktop
restoration, reaped the product and awake companion, and found no owned
residue. The controller kept the failed-run receipt; no native leg was
retried.

Both arms reused the same guarded six-window directional burst and
product stage timing, alternating horizontal chords. The temporary
focus-only driver routing was removed after capture.

The preceding chord's joined request called native focus and raised the
same owned window that the next guard observed. SLPS, Workspace, AX PID
and CG ownership still agreed. This is evidence of a race between fixture
target sampling and the exact selected-window proof, not evidence of a
wrong product target or an ownership failure. The fixed-target guard
correctly drops the post: `fixture_burst.rs:372` resolves the target
before `FixtureDriver::post`, which performs full authentication,
`prove_selected` and final commit in order (`fixture_post.rs:1975–1995`).
The existing
`selected_loss_after_full_refuses_before_any_post` regression pins that
behavior.

The receipt was archived under the live macOS guide's diagnosed-cause
rule. No product or fixture controller was active, both advisory locks
were available, and both originals matched their checksummed evidence
copies. The failed run proved presentation and current-Desktop restoration,
reaped the product and awake companion, and left no owned residue or
non-benign mismatch. The residue was moved first and the blocking
baseline last; both archived originals were verified.

The signed `focus-burst` arm allows one pre-edge reselection. A typed
selected-window mismatch must name a different joined owned window, and a
fresh read must corroborate that exact WID and the bound foreground
lifetime. The driver reruns full authentication, exact selection and final
commit on the new window. A further disagreement, lock, unknown ownership
or any other failure refuses the post. Fixed-target callers cannot
reselect, and no key edge is retried. The focus report records down-edge
dispatch time and reselection cost separately from the interval schedule.

| Arm | Matched | Dispatched | Ignored | Consumed refused | Tap-channel dropped | Unhandled | Dispatch closed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Move | 96 | 48 | 48 | 0 | 0 | 0 | 0 |
| Focus (partial) | 92 | 46 | 46 | 0 | 0 | 0 | 0 |

Both stops reported `input_reconciled:true`. The focus controller's refused
post did not enter the tap ledger. The first unscoped trace had 196
matches, 98 ignored, and 81 forwarded actions (not the dispatched edge
count); its reported 17-edge gap cannot be assigned retrospectively.
The second unscoped trace reconciled 388 = 164 dispatched + 194 ignored +
30 consumed/refused, with no channel drops, unhandled edges, or closed
dispatches. Its aggregate cannot identify why those 30 edges refused.
That run also tallied 46 identity binding refusals for a missing launch
date. The retained trace does not join those numeric PIDs to Finder, and
the fixture scope cannot answer which Finder lifetime predicate failed.

## Consumed refusal split

`input_consumed_refused_by_reason` reports nonzero `{reason, count}` rows
in fixed order. A consumed owned key-down contributes once, to the first
failed cached-attestation or receipt-bind predicate. Initial absence and
grant expiry are separate, as are unreadable live foreground, foreground
change and loss of typed topology at receipt. `input_consumed_refused`
is the sum of that same snapshot; `input_tap_dropped` stays a separate
edge bucket. The owner records the reasons after suppression, not in the
tap callback. Admission, gesture handling and native fences are unchanged.

The measured runs preceded the split and prove reconciliation, not live
nonzero reason counts. Offline regression exercises an out-of-scope
cache denial, a fresh grant whose foreground changed, and separate
channel loss through the same tally and partition.

## Verification

The focused suites passed 22 input-owner and eight eligibility tests,
including the split/partition regression. The locked macOS library
suite passed 2,057 tests with three ignored. Strict Clippy reached the
nine known Windows `log_sink.rs` dead-code errors and stopped before a
clean macOS Clippy result.
