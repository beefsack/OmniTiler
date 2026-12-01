# macOS dogfood responsiveness diagnostics

The earlier dogfood trace measured core replies in 4–8 ms, but chord-to-receipt medians of 74 ms for focus and 139 ms for move. LaunchServices did not receive the stage timing switch. Runtime accounting left 17 matched tap edges unexplained, and 38 of 41 startup process binding attempts failed without a recorded reason.

- Forward the nonempty opt-in stage timing switch through `just dev`, with no change when unset or empty. Assert both cases and the opt-in in the offline opener harness using the same argument assembly as LaunchServices.
- Reconcile matched input edges from tap delivery to their terminal input decisions, including refusals and drops, without changing input policy or scheduling.
- Record bounded startup binding refusal reasons and counts without modifying identity or lifetime proof.

Verify launch argument assembly and the input and binding diagnostics offline. Measure a short focus/move burst with stage timing enabled and the log follower outside a managed terminal before considering owner wake-up changes. Startup binding evidence and fresh timestamps are needed before drawing conclusions about Finder or optimizing latency.

## Startup identity binding

The production factory records `tiler-macos: identity binding refused
pid=<pid> reason=<token>` at the refusal, before the worker registers.
Only the numeric PID and a fixed token are logged; the bundle, executable,
and launch date are not. The terminal `identity_refusals` array counts
each observed reason, including attempts for a replaced or exited PID.
`identity_refusals_complete: false` marks an unclean stop's tally as a
lower bound. This is separate from `launch_refused` and the current
tracked workers' `workers_failed` count.

Finder is not excluded by the unscoped selection rule. After discovery, the
worker independently reads the bundle identifier, executable and launch date;
any missing proof is an expected refusal, but the old trace does not identify
which predicate fired or show whether an ordinary Finder window was missed.
If a fresh trace shows a persistent gap for ordinary Finder windows, keep the
refusal or separately evaluate a kernel-backed start token with the same
exact lifetime revalidation. Do not special-case Finder or bind by PID and
executable alone.

## Input stop accounting

`tap_report` continues to distinguish delivered key edges, exact matches,
and suppression decisions. A matched edge then has exactly one destination:
accepted by the runtime control lane (`input_dispatched`), ignored by
runtime mapping (`input_ignored`), suppressed and refused by the owner
(`input_consumed_refused`), lost at the tap channel (`input_tap_dropped`),
left queued at guard retirement or stop (`input_tap_unhandled`), or refused
by a closed control lane (`input_dispatch_closed`). The stop summary checks
this partition as `input_reconciled`. `input_forwarded` remains the count of
processed engine actions and can include non-keyboard routes. Neither
suppression nor control-lane acceptance is proof that an action ran or that
a native change arrived.

The completed input owner publishes its final counts before the stop
summary reads them; a retained owner in an unclean stop can leave a
partial snapshot. The original trace's 17 unexplained edges cannot be
assigned retrospectively to a particular bucket.

## Offline evidence

The launcher harness passed 109 checks, including absent, empty, and
enabled timing arguments. It used only the mock opener.
The Rust gate passed 26 targeted tests and the locked macOS library suite
(2,029 passed, three ignored). The factory test emitted exactly one
fixed-reason line per failed attempt, including repeated PIDs. Strict
Clippy stopped at nine pre-existing Windows `dead_code` findings; it did
not reach the known macOS restart-test `type_complexity` diagnostic.

No native results are established by these checks. In the next dogfood
run, join tap receipt through dispatch, worker and settlement timing;
measure visible paint separately. Check Finder's reason against its PID,
reconcile the stop counters, and inspect stale focus receipts before
changing scheduling.
