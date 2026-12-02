# KWin discovery recovery

## Goal and scope

Keep discovery recoverable when an attempted handshake does not bind the world. Preserve one live host-deadline chain, stale-round fencing and the existing bound wait behavior. No new retry mechanism, core or wire changes, or live KDE claims.

## Failure and approach

The [KDE recovery notes](../porting/kde-port-notes.md#v4-connection-and-recovery) point to earlier wake/discovery stalls and the host-deadline recovery obligation. A native selector change clears the bound generation, holds and cancels the world wait, and sends a replacement handshake. A bounded rejection cancelled its discovery watchdog, but the unbound adapter could neither arm a wait nor dispatch a capture. No ordinary native event could recover that state.

Restore the existing watchdog's ownership of each sent handshake until a valid grant or teardown. Do not change the independent watchdog for a healthy bound wait.

## Evidence

- Fixture-first: the fake selector, D-Bus replies and cancellable deadlines reproduced the lost chain before the production edit. The red assertion, “host-deadline watchdog retries discovery after the bounded rejection,” reported `2 !== 3` handshakes after firing the live deadlines.
- Fixed: the same deadline fired one fresh handshake; the accepted reply and settings restored captures under the replacement generation. There was no immediate retry or wait re-arm after the refusal.
- Green: the focused Node regression passed. The CI-equivalent Rust `world_eval` fixture build and `npm test --prefix kwin` passed (1,486 passed, 1 skipped); the suite also built and exercised the KWin bundle. `npm run typecheck --prefix kwin` and `sha256sum --check --strict --quiet test-fixtures/frozen.sha256` passed.

## Acceptance

Observe the new offline regression fail against unchanged production, then pass after the fix. It must show a watchdog retry binding a generation after discovery loses its previous binding. Verify the KWin Node suite (including its bundle build), KWin typecheck and frozen fixture hashes.
