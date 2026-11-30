# macOS detached fullscreen acceptance

## Goal and boundary

Prove the [detached fullscreen contract](../macos-fullscreen-return-core-proposal.md) in one signed Authentic run before advertising the capability. Keep the existing product guards and native routes. Split View, another display already in fullscreen, indicator support while detached, and native fullscreen send are not part of this gate.

## Approach and acceptance

1. Log each product native window setter at the invocation boundary with exact PID and window ID; distinguish a fence that withheld the call.
2. Prove startup Home tiling complete before requesting fullscreen. Wait for retained context and transient native observations without weakening the topology, membership, or focus proofs. Quiesce and prove clean product shutdown before auditing to EOF and exiting fullscreen.
3. Replay the captured startup and switch traces offline. Then require one signed run with redundant refusal and zero dispatches, Away and Return each with one exact native dispatch, original fullscreen membership and native Return focus, no member setter call from request through quiesce, clean fullscreen retirement, and independent restoration readbacks. A fence proves no call but remains visible in the audit.
4. Enable the gate in a separate commit only after that evidence.

## Outcome

The [signed review-3 run](../macos-fullscreen-probe.md#signed-review-3-acceptance) passed Redundant, Away, and Return with zero, one, and one native dispatch respectively. It proved native Return focus, no member setter call through clean shutdown and exact log EOF, fullscreen retirement, and independent restoration. The production capability is enabled for this scope.

For a new signed run, use the [consolidated `detached-fullscreen` procedure](../../live-macos-testing.md#detached-fullscreen-regression). This record is evidence for the predecessor, not the paired arm.
